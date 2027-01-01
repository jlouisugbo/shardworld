//! Bad clients must not hurt the server or anyone else on it.

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use azalea::prelude::*;
use azalea_core::direction::Direction;
use azalea_core::position::{BlockPos, Vec3};
use azalea_protocol::common::movements::MoveFlags;
use azalea_protocol::packets::common::s_keep_alive::ServerboundKeepAlive;
use azalea_protocol::packets::game::ClientboundGamePacket;
use azalea_protocol::packets::game::s_accept_teleportation::ServerboundAcceptTeleportation;
use azalea_protocol::packets::game::s_chunk_batch_received::ServerboundChunkBatchReceived;
use azalea_protocol::packets::game::s_interact::InteractionHand;
use azalea_protocol::packets::game::s_move_player_pos::ServerboundMovePlayerPos;
use azalea_protocol::packets::game::s_player_action::{Action, ServerboundPlayerAction};
use azalea_protocol::packets::game::s_set_creative_mode_slot::{
    ServerboundSetCreativeModeSlot, UntrustedItemStack,
};
use azalea_protocol::packets::game::s_use_item_on::{BlockHit, ServerboundUseItemOn};
use azalea_protocol::write::compression_encoder;
use azalea_registry::item::ItemStackData;
use common::bot::Bot;
use common::{
    TestServer, decode, handshake, join_by_hand, login_start, put, read_login, read_packet,
    test_config,
};
use sw_minecraft::config::ServerConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Runtime;
use tokio::time::{sleep, timeout};

const SPAMMERS: i32 = 28;
/// Just below the number of frames per second at which a client is cut off.
const SPAM_FRAMES: u32 = 480;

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

/// 2 MB of zeros, in a frame that is short enough.
#[tokio::test(flavor = "multi_thread")]
async fn a_compression_bomb_ends_only_its_own_connection() {
    let server = TestServer::start(test_config()).await;
    let mut bomb = compression_encoder(&vec![0; 2_000_000], 256).unwrap();
    let length = bomb.len();
    assert!((128..1 << 14).contains(&length), "{length} takes two bytes");
    bomb.splice(..0, [length as u8 | 0x80, (length >> 7) as u8]);

    let mut stream = join_by_hand(&server, "Bomber").await;
    stream.write_all(&bomb).await.unwrap();
    let mut rest = Vec::new();
    let read = timeout(Duration::from_secs(5), stream.read_to_end(&mut rest)).await;
    assert!(read.is_ok(), "the server should hang up");
    // It waits a moment for the client to hang up too.
    drop(stream);
    sleep(Duration::from_millis(200)).await;
    assert!(server.status().await.contains(r#""online":0"#));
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
    read_login(&mut halfway).await;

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
            let frame = read_packet(&mut stream).await;
            let mut answer = Vec::new();
            match decode(&frame) {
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

/// As much as a client may send, all at once: breaks and places the same few blocks.
fn block_spam(seat: i32) -> Vec<u8> {
    let mut burst = Vec::new();
    for seq in 0..SPAM_FRAMES / 2 {
        let ground = BlockPos::new(1563 + seat % 4, -61, 2303 + seat / 4);
        put(
            &mut burst,
            ServerboundPlayerAction {
                action: Action::StartDestroyBlock,
                pos: ground.up(1),
                direction: Direction::Up,
                seq,
            },
        );
        put(
            &mut burst,
            ServerboundUseItemOn {
                hand: InteractionHand::MainHand,
                block_hit: BlockHit {
                    block_pos: ground,
                    direction: Direction::Up,
                    location: ground.center(),
                    inside: false,
                    world_border: false,
                },
                seq,
            },
        );
    }
    burst
}

#[tokio::test(flavor = "local")]
async fn block_spam_does_not_disturb_an_honest_player() {
    // On several threads, as in reality: connections then refill the world's inbox while it is read.
    let threads = Runtime::new().unwrap();
    let config = ServerConfig {
        // The spammers do not answer.
        keep_alive_interval: Duration::from_secs(60),
        ..test_config()
    };
    let server = threads.spawn(TestServer::start(config)).await.unwrap();
    let mut honest = Bot::join(&server, "Honest").await;
    let mut spammers = Vec::new();
    for seat in 0..SPAMMERS {
        let stream = join_by_hand(&server, &format!("Spammer{seat}")).await;
        let (mut reading, mut writing) = stream.into_split();
        tokio::spawn(async move { tokio::io::copy(&mut reading, &mut tokio::io::sink()).await });
        let mut stone = Vec::new();
        put(
            &mut stone,
            ServerboundSetCreativeModeSlot {
                slot_num: 36,
                item_stack: UntrustedItemStack::Present(ItemStackData::from(ItemKind::Stone)),
            },
        );
        writing.write_all(&stone).await.unwrap();
        spammers.push((writing, block_spam(seat)));
    }
    sleep(Duration::from_secs(1)).await;

    for round in 1..=5 {
        for (writing, burst) in &mut spammers {
            // Whether the server hung up on one is checked at the end.
            let _ = writing.write_all(burst).await;
        }
        let next_burst = sleep(Duration::from_millis(1100));
        honest.break_block(BlockPos::new(1558, -61, 2301 + round), round as u32);
        honest
            .expect_packet("an answer amid the spam", |packet| {
                matches!(packet, ClientboundGamePacket::BlockChangedAck(ack) if ack.seq == round as u32)
            })
            .await;
        next_burst.await;
    }
    while let Ok(event) = honest.events.try_recv() {
        let Event::Disconnect(reason) = event else {
            continue;
        };
        panic!("the honest player was removed: {reason:?}");
    }
    let online = format!(r#""online":{}"#, SPAMMERS + 1);
    assert!(
        server.status().await.contains(&online),
        "nobody was removed"
    );

    // Someone who joins now is sent the blocks as they are.
    let witness = Bot::join(&server, "Witness").await;
    let blocks = |bot: &Bot| {
        let columns = (1556..1568).flat_map(|x| (2300..2308).map(move |z| (x, z)));
        columns
            .flat_map(|(x, z)| [-61, -60].map(|y| bot.block(x, y, z)))
            .collect::<Vec<_>>()
    };
    honest
        .wait_until("the right blocks", |honest| {
            blocks(honest) == blocks(&witness)
        })
        .await;
    for round in 1..=5 {
        assert_eq!(honest.block(1558, -61, 2301 + round), Some(BlockKind::Air));
    }
    server.stop().await;
    threads.shutdown_background();
}
