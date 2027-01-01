//! What the project is for: players cross shard borders and nobody can tell.

mod common;

use azalea::core::position::{BlockPos, Vec3};
use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use common::bot::{Bot, GROUND, SPAWN};
use common::{TestServer, test_config, test_world};

const BORDER: f64 = 1536.0;
/// A player changes shard 8 blocks past the border.
const JUST_PAST: f64 = 8.5;
const ROUND_TRIPS: usize = 100;
/// Blocks per tick. The server allows 4.
const SPEED: f64 = 3.4;
const WEST: u8 = 3;
const EAST: u8 = 4;

/// What happened to a bot since it joined.
#[derive(Default)]
struct Log {
    shards: Vec<String>,
    corrections: usize,
    appeared: usize,
    vanished: usize,
}

impl Log {
    fn read(&mut self, bot: &mut Bot) {
        while let Ok(event) = bot.events.try_recv() {
            match event {
                Event::Disconnect(reason) => panic!("disconnected: {reason:?}"),
                Event::Packet(packet) => match &*packet {
                    ClientboundGamePacket::SetActionBarText(packet) => {
                        let text = packet.text.to_string();
                        // It is repeated when the loading screen closes.
                        if self.shards.last() != Some(&text) {
                            self.shards.push(text);
                        }
                    }
                    ClientboundGamePacket::PlayerPosition(_) => self.corrections += 1,
                    ClientboundGamePacket::AddEntity(_) => self.appeared += 1,
                    ClientboundGamePacket::RemoveEntities(_) => self.vanished += 1,
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn is_in(&self, shard: u8) -> bool {
        self.shards.last() == Some(&name(shard))
    }
}

fn name(shard: u8) -> String {
    format!("Shard {shard}")
}

async fn glide(bot: &Bot, x: f64) {
    while (bot.position().x - x).abs() > 1e-6 {
        let at = bot.position();
        let step = (x - at.x).clamp(-SPEED, SPEED);
        bot.glide_to(Vec3::new(at.x + step, at.y, at.z));
        bot.client.wait_ticks(1).await;
    }
}

async fn until_in(bot: &mut Bot, log: &mut Log, shard: u8) {
    for _ in 0..40 {
        log.read(bot);
        if log.is_in(shard) {
            return;
        }
        bot.client.wait_ticks(1).await;
    }
    panic!("not handed to shard {shard}, at {:?}", bot.position());
}

#[tokio::test(flavor = "local")]
async fn crossing_a_border_a_hundred_times_each_way_goes_unnoticed() {
    let mut world = test_world();
    // By default a player stays in a shard for 5 seconds, which would take over 15 minutes.
    world.seams.handoff_cooldown_ticks = 1;
    let server = TestServer::start_with(test_config(), world).await;
    let mut watcher = Bot::join(&server, "Watcher").await;
    let mut bot = Bot::join(&server, "Crosser").await;
    let (mut log, mut watched) = (Log::default(), Log::default());

    for _ in 0..ROUND_TRIPS {
        for (x, shard) in [(BORDER - JUST_PAST, WEST), (BORDER + JUST_PAST, EAST)] {
            glide(&bot, x).await;
            until_in(&mut bot, &mut log, shard).await;
        }
        watched.read(&mut watcher);
    }
    // Inside the 8 blocks nothing happens.
    glide(&bot, BORDER - JUST_PAST + 1.0).await;
    bot.client.wait_ticks(10).await;
    log.read(&mut bot);
    watched.read(&mut watcher);

    let owners: Vec<&str> = log.shards.iter().map(String::as_str).collect();
    let (west, east) = (name(WEST), name(EAST));
    // The bot may have read its first shard while joining.
    let crossings = owners.strip_prefix(&[east.as_str()]).unwrap_or(&owners);
    assert_eq!(crossings, [west.as_str(), &east].repeat(ROUND_TRIPS));
    assert_eq!(log.corrections, 0, "the bot was put back");
    bot.wait_until("everything in view", Bot::sees_all_around)
        .await;
    // In two shards it would appear twice, and in none it would vanish.
    assert_eq!((watched.appeared, watched.vanished), (1, 0));
    assert_eq!(watcher.position_of(&bot), Some(bot.position()));
    assert_eq!(watched.corrections, 0);
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn players_in_different_shards_see_each_other_and_each_others_blocks() {
    let server = TestServer::start(test_config()).await;
    let mut alice = Bot::join(&server, "Alice").await;
    let mut bob = Bot::join(&server, "Bob").await;
    let (mut alices, mut bobs) = (Log::default(), Log::default());

    // Alice belongs to the west from now on, also when she comes back to the border.
    glide(&alice, BORDER - JUST_PAST).await;
    until_in(&mut alice, &mut alices, WEST).await;
    glide(&alice, BORDER - 1.5).await;
    glide(&bob, BORDER + 1.5).await;
    for (bot, other) in [(&alice, &bob), (&bob, &alice)] {
        bot.wait_until("the other player at the border", |bot| {
            bot.position_of(other) == Some(other.position())
        })
        .await;
    }

    for (mover, watcher, z) in [(&alice, &bob, 3.0), (&bob, &alice, -3.0)] {
        let goal = Vec3::new(mover.position().x, GROUND, SPAWN.z + z);
        mover.glide_to(goal);
        watcher
            .wait_until("the other player to move", |watcher| {
                watcher.position_of(mover) == Some(goal)
            })
            .await;
    }

    // Each breaks a block in the other's shard and builds in their own.
    let broken_by_alice = BlockPos::new(1537, -61, 2307);
    let broken_by_bob = BlockPos::new(1534, -61, 2301);
    alice.break_block(broken_by_alice, 1);
    bob.break_block(broken_by_bob, 1);
    alice.place_on(BlockPos::new(1532, -61, 2307), ItemKind::Stone, 2);
    bob.place_on(BlockPos::new(1539, -61, 2301), ItemKind::Stone, 2);
    for bot in [&alice, &bob] {
        bot.wait_until("all four block changes", |bot| {
            bot.block(1537, -61, 2307) == Some(BlockKind::Air)
                && bot.block(1534, -61, 2301) == Some(BlockKind::Air)
                && bot.block(1532, -60, 2307) == Some(BlockKind::Stone)
                && bot.block(1539, -60, 2301) == Some(BlockKind::Stone)
        })
        .await;
    }

    alices.read(&mut alice);
    bobs.read(&mut bob);
    assert!(alices.is_in(WEST), "{:?}", alices.shards);
    assert!(!bobs.shards.contains(&name(WEST)), "{:?}", bobs.shards);
    assert_eq!((alices.corrections, bobs.corrections), (0, 0));
    server.stop().await;
}
