//! Flying straight ahead, as fast as the world allows and over several borders.

mod common;

use std::collections::{BTreeSet, VecDeque};
use std::time::Duration;

use azalea::core::position::Vec3;
use azalea::prelude::*;
use azalea_protocol::common::movements::MoveFlags;
use azalea_protocol::packets::common::s_keep_alive::ServerboundKeepAlive;
use azalea_protocol::packets::game::ClientboundGamePacket;
use azalea_protocol::packets::game::s_accept_teleportation::ServerboundAcceptTeleportation;
use azalea_protocol::packets::game::s_chunk_batch_received::ServerboundChunkBatchReceived;
use azalea_protocol::packets::game::s_move_player_pos::ServerboundMovePlayerPos;
use common::bot::{Bot, SPAWN};
use common::{TestServer, decode, join_by_hand, put, read_packet, test_config, test_world};
use sw_core::Config;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until, timeout};

const TICK: Duration = Duration::from_millis(50);
/// Blocks per tick, all that `limits.max_entity_speed` allows.
const TOP_SPEED: f64 = 4.0;
/// 10 seconds and 800 blocks, over two borders.
const FLIGHT_TICKS: usize = 200;

/// The full view distance, and shards of 384 blocks, so that there are borders to cross.
fn world() -> Config {
    let mut world = test_world();
    world.world.view_distance_chunks = 10;
    world.shard.size_chunks = 24;
    world.world.region_size_chunks = 24;
    (world.shard.grid_w, world.shard.grid_h) = (12, 12);
    world
}

fn chunk_at(pos: Vec3) -> (i32, i32) {
    (pos.x.floor() as i32 >> 4, pos.z.floor() as i32 >> 4)
}

/// How many rings of chunks around the player are complete, or -1 without the chunk they are in.
fn complete_rings(loaded: &BTreeSet<(i32, i32)>, at: Vec3) -> i32 {
    let (x, z) = chunk_at(at);
    let is_complete = |ring: i32| {
        let has_row = |x| (z - ring..=z + ring).all(|z| loaded.contains(&(x, z)));
        (x - ring..=x + ring).all(has_row)
    };
    (0..=11).take_while(|&ring| is_complete(ring)).count() as i32 - 1
}

/// What a client saw while it flew.
#[derive(Debug)]
struct Flight {
    /// The fewest complete rings of chunks around the player at any moment.
    rings: i32,
    corrections: usize,
    shards: BTreeSet<String>,
}

/// A client that answers each batch of chunks after `delay`, which stands for the way there and back
/// and for its own work, and then asks for `rate` chunks per tick.
async fn fly(server: &TestServer, delay: Duration, rate: f32) -> Flight {
    let stream = join_by_hand(server, "Flyer").await;
    let (mut reading, mut writing) = stream.into_split();
    let (sender, mut frames) = mpsc::unbounded_channel();
    let reader =
        tokio::spawn(async move { while sender.send(read_packet(&mut reading).await).is_ok() {} });

    let (mut at, mut loaded, mut ticks) = (SPAWN, BTreeSet::new(), 0);
    let mut acknowledgements = VecDeque::new();
    let mut flight = Flight {
        rings: i32::MAX,
        corrections: 0,
        shards: BTreeSet::new(),
    };
    let mut clock = interval(TICK);
    clock.set_missed_tick_behavior(MissedTickBehavior::Burst);
    while ticks < FLIGHT_TICKS {
        let next_answer = acknowledgements.front().copied();
        let mut answer = Vec::new();
        tokio::select! {
            frame = frames.recv() => match decode(&frame.expect("still connected")) {
                ClientboundGamePacket::PlayerPosition(packet) => {
                    flight.corrections += 1;
                    at = packet.change.pos;
                    let direction = packet.change.look_direction;
                    let accept = ServerboundAcceptTeleportation {
                        id: packet.id,
                        position: at,
                        direction,
                    };
                    put(&mut answer, accept);
                }
                ClientboundGamePacket::ChunkBatchFinished(_) => {
                    acknowledgements.push_back(Instant::now() + delay);
                }
                ClientboundGamePacket::LevelChunkWithLight(packet) => {
                    loaded.insert((packet.x, packet.z));
                }
                ClientboundGamePacket::ForgetLevelChunk(packet) => {
                    loaded.remove(&(packet.pos.x, packet.pos.z));
                }
                ClientboundGamePacket::SetActionBarText(packet) => {
                    flight.shards.insert(packet.text.to_string());
                }
                ClientboundGamePacket::KeepAlive(packet) => {
                    put(&mut answer, ServerboundKeepAlive { id: packet.id });
                }
                ClientboundGamePacket::Disconnect(packet) => panic!("{packet:?}"),
                _ => {}
            },
            () = sleep_until(next_answer.unwrap_or_else(Instant::now)), if next_answer.is_some() => {
                acknowledgements.pop_front();
                let desired_chunks_per_tick = rate;
                put(&mut answer, ServerboundChunkBatchReceived { desired_chunks_per_tick });
            }
            // It sets off as soon as it sees everything.
            _ = clock.tick() => if ticks > 0 || complete_rings(&loaded, at) == 11 {
                flight.rings = flight.rings.min(complete_rings(&loaded, at));
                ticks += 1;
                at.x -= TOP_SPEED;
                let flags = MoveFlags::default();
                put(&mut answer, ServerboundMovePlayerPos { pos: at, flags });
            },
        }
        writing.write_all(&answer).await.unwrap();
    }
    reader.abort();
    flight
}

/// The rates are what the official client reports before it has measured anything, and a moderate one.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_connection_does_not_leave_holes_near_a_fast_player() {
    for (rate, rings) in [(3.5, 2), (10.0, 7)] {
        let server = TestServer::start_with(test_config(), world()).await;
        let flying = fly(&server, Duration::from_millis(150), rate);
        let flight = timeout(Duration::from_secs(60), flying).await.unwrap();
        println!("{rate} chunks per tick: {flight:?}");
        // The first is where the server puts everyone who joins.
        assert_eq!(flight.corrections, 1);
        assert!(flight.shards.len() >= 3, "{:?}", flight.shards);
        assert!(flight.rings >= rings, "{rate} per tick: {flight:?}");
        server.stop().await;
    }
}

#[tokio::test(flavor = "local")]
async fn a_bot_at_top_speed_is_never_put_back_and_keeps_its_surroundings() {
    let server = TestServer::start_with(test_config(), world()).await;
    let mut bot = Bot::join(&server, "Flyer").await;
    bot.wait_until("everything nearby", Bot::sees_all_around)
        .await;
    while bot.events.try_recv().is_ok() {}

    let mut shards = BTreeSet::new();
    for _ in 0..FLIGHT_TICKS {
        let at = bot.position();
        bot.glide_to(Vec3::new(at.x - TOP_SPEED, at.y, at.z));
        bot.client.wait_ticks(1).await;
        assert!(bot.sees_all_around(), "a hole at {:?}", bot.position());
        while let Ok(event) = bot.events.try_recv() {
            match event {
                Event::Disconnect(reason) => panic!("disconnected: {reason:?}"),
                Event::Packet(packet) => match &*packet {
                    ClientboundGamePacket::SetActionBarText(packet) => {
                        shards.insert(packet.text.to_string());
                    }
                    ClientboundGamePacket::PlayerPosition(_) => panic!("put back"),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    assert!(shards.len() >= 2, "{shards:?}");
    server.stop().await;
}
