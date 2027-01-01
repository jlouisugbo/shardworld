//! Bad clients must not hurt the server or anyone else on it.

mod common;

use std::collections::BTreeSet;
use std::io::Cursor;
use std::time::Duration;

use azalea_buf::Ctx;
use azalea_core::position::Vec3;
use azalea_protocol::common::movements::MoveFlags;
use azalea_protocol::packets::Packet;
use azalea_protocol::packets::common::s_keep_alive::ServerboundKeepAlive;
use azalea_protocol::packets::game::s_accept_teleportation::ServerboundAcceptTeleportation;
use azalea_protocol::packets::game::s_chunk_batch_received::ServerboundChunkBatchReceived;
use azalea_protocol::packets::game::s_move_player_pos::ServerboundMovePlayerPos;
use azalea_protocol::packets::game::{ClientboundGamePacket, ServerboundGamePacket};
use azalea_protocol::read::deserialize_packet;
use azalea_protocol::write::serialize_packet;
use azalea_registry::holder::default::VANILLA_SYNCHRONIZED_REGISTRIES;

use common::{TestServer, handshake, join_by_hand, login_start, read_frame, test_config};
use sw_minecraft::config::ServerConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

/// Sends `bytes` and waits for the server to hang up.
async fn is_cut_off(server: &TestServer, bytes: &[u8]) -> bool {
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    // The server may hang up before it has read everything.
    let _ = stream.write_all(bytes).await;
    let mut rest = Vec::new();
    let read = timeout(Duration::from_secs(5), stream.read_to_end(&mut rest));
    read.await.is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn garbage_and_oversized_frames_end_only_their_own_connection() {
    let server = TestServer::start(ServerConfig {
        // Some of these look like the start of a long frame.
        login_timeout: Duration::from_secs(1),
        ..test_config()
    })
    .await;
    let after_handshake = |bytes: &[u8]| [&handshake(2), bytes].concat();
    let cases = [
        ("noise", (0..=255).cycle().take(5000).collect()),
        ("an empty frame", vec![0]),
        ("an endless length", vec![0xff; 16]),
        ("a length of 2 MB", vec![0xff, 0xff, 0x7f]),
        ("an HTTP request", b"GET / HTTP/1.1\r\n\r\n".to_vec()),
        ("an unknown packet", after_handshake(&[2, 0x7f, 0])),
        ("a bad name", after_handshake(&login_start("not a name"))),
        ("an empty name", after_handshake(&login_start(""))),
        ("a transfer", handshake(3)),
        ("a cut off string", after_handshake(&[3, 0, 200, 1])),
    ];
    for (name, bytes) in cases {
        assert!(is_cut_off(&server, &bytes).await, "{name}");
    }
    assert!(server.status().await.contains("26.4.1"));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_may_leave_at_any_point() {
    let server = TestServer::start(test_config()).await;
    let login = [handshake(2), login_start("Leaver")].concat();
    for length in 0..=login.len() {
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        stream.write_all(&login[..length]).await.unwrap();
    }
    sleep(Duration::from_millis(200)).await;
    assert!(server.status().await.contains(r#""online":0"#));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stalled_logins_are_cut_off_and_free_their_slot() {
    let server = TestServer::start(ServerConfig {
        max_connections: 2,
        login_timeout: Duration::from_millis(500),
        ..test_config()
    })
    .await;
    let mut silent = TcpStream::connect(server.address).await.unwrap();
    let mut halfway = TcpStream::connect(server.address).await.unwrap();
    let login = [handshake(2), login_start("Staller")].concat();
    halfway.write_all(&login).await.unwrap();
    assert_eq!(read_frame(&mut halfway).await[0], 2, "login finished");

    // Both slots are taken, so a third client is turned away at once.
    let mut third = TcpStream::connect(server.address).await.unwrap();
    let refused = timeout(Duration::from_millis(300), third.read_u8()).await;
    assert!(refused.expect("the server is full").is_err());

    for stream in [&mut silent, &mut halfway] {
        let mut rest = Vec::new();
        let read = timeout(Duration::from_secs(2), stream.read_to_end(&mut rest)).await;
        assert!(read.is_ok(), "a stalled login should time out");
    }
    assert!(server.status().await.contains(r#""online":0"#));
    server.stop().await;
}

fn context() -> Ctx<'static> {
    Ctx::from(&*VANILLA_SYNCHRONIZED_REGISTRIES)
}

fn put(out: &mut Vec<u8>, packet: impl Packet<ServerboundGamePacket>) {
    let body = serialize_packet(context(), &packet.into_variant()).unwrap();
    out.push(body.len() as u8);
    out.extend(body);
}

/// The client claims to run far away, each step small enough, and only then says that it is ready for
/// more chunks.
#[tokio::test(flavor = "multi_thread")]
async fn claiming_to_be_far_away_gives_chunks_around_the_real_place_only() {
    let server = TestServer::start(test_config()).await;
    let mut stream = join_by_hand(&server, "Cheater").await;
    let (mut loaded, mut at, mut corrections) = (BTreeSet::new(), Vec3::ZERO, 0);
    let mut is_ready = false;
    let in_view = |at: Vec3| {
        let (x, z) = (at.x as i32 >> 4, at.z as i32 >> 4);
        (x - 3..=x + 3).flat_map(move |x| (z - 3..=z + 3).map(move |z| (x, z)))
    };
    let play = async {
        while corrections < 2 || !in_view(at).all(|chunk| loaded.contains(&chunk)) {
            let frame = read_frame(&mut stream).await;
            let mut answer = Vec::new();
            match deserialize_packet(context(), &mut Cursor::new(&frame[..])).unwrap() {
                ClientboundGamePacket::PlayerPosition(packet) => {
                    corrections += 1;
                    at = packet.change.pos;
                    put(
                        &mut answer,
                        ServerboundAcceptTeleportation {
                            id: packet.id,
                            position: at,
                            direction: packet.change.look_direction,
                        },
                    );
                }
                ClientboundGamePacket::ChunkBatchFinished(_) => {
                    if !is_ready {
                        for step in 1..=40 {
                            let pos = Vec3::new(at.x + 9.0 * f64::from(step), at.y, at.z);
                            let flags = MoveFlags::default();
                            put(&mut answer, ServerboundMovePlayerPos { pos, flags });
                        }
                        is_ready = true;
                    }
                    let desired_chunks_per_tick = 64.0;
                    put(
                        &mut answer,
                        ServerboundChunkBatchReceived {
                            desired_chunks_per_tick,
                        },
                    );
                }
                ClientboundGamePacket::LevelChunkWithLight(packet) => {
                    loaded.insert((packet.x, packet.z));
                    assert!(packet.x <= (at.x as i32 >> 4) + 4, "{} at {at:?}", packet.x);
                }
                ClientboundGamePacket::ForgetLevelChunk(packet) => {
                    loaded.remove(&(packet.pos.x, packet.pos.z));
                }
                ClientboundGamePacket::KeepAlive(packet) => {
                    put(&mut answer, ServerboundKeepAlive { id: packet.id });
                }
                _ => {}
            }
            stream.write_all(&answer).await.unwrap();
        }
    };
    timeout(Duration::from_secs(10), play)
        .await
        .expect("no holes should stay in the view");
    server.stop().await;
}
