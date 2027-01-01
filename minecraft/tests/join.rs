//! Real sessions, played by azalea bots.

mod common;

use std::time::Duration;

use azalea::core::position::{BlockPos, ChunkPos, Vec3};
use azalea::entity::LookDirection;
use azalea::prelude::*;
use azalea::protocol::common::movements::MoveFlags;
use azalea::protocol::packets::game::ClientboundGamePacket;
use azalea::protocol::packets::game::s_move_player_pos::ServerboundMovePlayerPos;
use azalea::{SprintDirection, WalkDirection};
use common::bot::{Bot, GROUND, SPAWN};
use common::{TestServer, join_by_hand, test_config};
use tokio::time::{Instant, sleep, timeout};

#[tokio::test(flavor = "local")]
async fn a_bot_joins_walks_through_chunks_and_leaves() {
    let server = TestServer::start(test_config()).await;
    let mut bot = Bot::join(&server, "Walker").await;
    assert!(server.status().await.contains(r#""online":1"#));

    bot.client.wait_ticks(10).await;
    assert_eq!(bot.position(), SPAWN, "it should not fall or be pushed");
    assert!(bot.client.entity().physics().unwrap().on_ground());
    assert_eq!(bot.block(1560, -61, 2304), Some(BlockKind::GrassBlock));
    assert_eq!(bot.block(1560, -64, 2304), Some(BlockKind::Bedrock));
    assert_eq!(bot.block(1535, -61, 2304), Some(BlockKind::Sand));

    // West, over the shard border.
    let start = Instant::now();
    bot.client.set_direction(90.0, 0.0);
    bot.client.sprint(SprintDirection::Forward);
    bot.wait_until("walking 70 blocks", |bot| bot.position().x < SPAWN.x - 70.0)
        .await;
    bot.client.walk(WalkDirection::None);
    bot.client.wait_ticks(20).await;
    let end = bot.position();
    assert_eq!((end.y, end.z), (GROUND, SPAWN.z));
    let x = end.x.floor() as i32;
    assert_eq!(bot.block(x, -61, 2304), Some(BlockKind::GrassBlock));
    assert!(
        start.elapsed() > Duration::from_secs(2),
        "should outlast two keep-alives"
    );

    let (mut keep_alives, mut corrections, mut unloaded) = (0, 0, false);
    while let Ok(event) = bot.events.try_recv() {
        match event {
            Event::KeepAlive(_) => keep_alives += 1,
            Event::Disconnect(reason) => panic!("disconnected: {reason:?}"),
            Event::Packet(packet) => match &*packet {
                ClientboundGamePacket::PlayerPosition(_) => corrections += 1,
                ClientboundGamePacket::ForgetLevelChunk(packet) => {
                    unloaded |= packet.pos == ChunkPos::new(97, 144);
                }
                _ => {}
            },
            _ => {}
        }
    }
    assert!(keep_alives >= 2, "got {keep_alives} keep-alives");
    assert_eq!(corrections, 0, "walking should never be corrected");
    assert!(unloaded, "the chunk at the spawn should have been unloaded");

    bot.client.disconnect();
    let left = async {
        while !server.status().await.contains(r#""online":0"#) {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(5), left)
        .await
        .expect("the server should notice that the bot left");
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn impossible_moves_are_undone() {
    let server = TestServer::start(test_config()).await;
    let mut bot = Bot::join(&server, "Cheater").await;
    for x in [SPAWN.x + 500.0, -1.0, 1e300, f64::INFINITY, f64::NAN] {
        bot.client.write_packet(ServerboundMovePlayerPos {
            pos: Vec3::new(x, GROUND, SPAWN.z),
            flags: MoveFlags::default(),
        });
        bot.expect_packet("a correction", |packet| {
            matches!(packet, ClientboundGamePacket::PlayerPosition(packet)
                if packet.change.pos == SPAWN
                    && packet.change.look_direction == LookDirection::new(90.0, 0.0))
        })
        .await;
        // Moves are ignored until the client has accepted the correction.
        bot.client.wait_ticks(3).await;
    }
    for far in [i32::MIN, i32::MAX] {
        bot.break_block(BlockPos::new(far, far, far), 1);
    }
    bot.client.wait_ticks(5).await;
    assert_eq!(bot.position(), SPAWN);
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn players_see_each_other_and_each_others_blocks() {
    let server = TestServer::start(test_config()).await;
    let mut alice = Bot::join(&server, "Alice").await;
    let bob = Bot::join(&server, "Bob").await;
    for (bot, other) in [(&alice, &bob), (&bob, &alice)] {
        let uuid = other.client.uuid();
        bot.wait_until("the other player", |bot| {
            bot.client.entity_by_uuid(uuid).is_some()
        })
        .await;
    }

    let ground = BlockPos::new(1562, -61, 2304);
    alice.break_block(ground, 1);
    alice.place_on(BlockPos::new(1560, -61, 2306), ItemKind::Stone, 2);
    for bot in [&alice, &bob] {
        bot.wait_until("both block changes", |bot| {
            bot.block(1562, -61, 2304) == Some(BlockKind::Air)
                && bot.block(1560, -60, 2306) == Some(BlockKind::Stone)
        })
        .await;
    }
    alice
        .expect_packet(
            "both acknowledgements",
            |packet| matches!(packet, ClientboundGamePacket::BlockChangedAck(ack) if ack.seq == 2),
        )
        .await;

    // Too far away, so the world refuses, but still answers.
    alice.break_block(BlockPos::new(1540, -61, 2304), 3);
    alice
        .expect_packet(
            "an acknowledgement",
            |packet| matches!(packet, ClientboundGamePacket::BlockChangedAck(ack) if ack.seq == 3),
        )
        .await;
    assert_eq!(bob.block(1540, -61, 2304), Some(BlockKind::GrassBlock));

    alice.client.set_direction(0.0, 0.0);
    alice.client.walk(WalkDirection::Backward);
    let uuid = alice.client.uuid();
    bob.wait_until("the other player to move", |bob| {
        let alice = bob.client.entity_by_uuid(uuid);
        alice.is_some_and(|alice| alice.position().unwrap().z < SPAWN.z - 3.0)
    })
    .await;

    alice.client.disconnect();
    bob.wait_until("the other player to leave", |bob| {
        bob.client.entity_by_uuid(uuid).is_none()
    })
    .await;

    // A late joiner gets the changed blocks with the chunk.
    let carol = Bot::join(&server, "Carol").await;
    assert_eq!(carol.block(1562, -61, 2304), Some(BlockKind::Air));
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn joining_twice_replaces_the_first_session() {
    let server = TestServer::start(test_config()).await;
    let mut first = Bot::join(&server, "Twin").await;
    let second = Bot::join(&server, "Twin").await;
    first
        .expect("being disconnected", |event| {
            matches!(event, Event::Disconnect(Some(reason))
                if reason.to_string().contains("joined from another client"))
        })
        .await;
    second.client.wait_ticks(5).await;
    assert_eq!(second.position(), SPAWN);
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn a_frozen_player_is_removed_without_disturbing_others() {
    let server = TestServer::start(test_config()).await;
    let mut bot = Bot::join(&server, "Watcher").await;
    let _frozen = join_by_hand(&server, "Frozen").await;
    bot.expect_packet("the frozen player", |packet| {
        matches!(packet, ClientboundGamePacket::AddEntity(_))
    })
    .await;
    bot.client.sprint(SprintDirection::Forward);
    bot.expect_packet("the frozen player to be removed", |packet| {
        matches!(packet, ClientboundGamePacket::RemoveEntities(_))
    })
    .await;
    assert!(
        bot.position().x < SPAWN.x - 3.0,
        "the bot should have kept walking"
    );
    server.stop().await;
}
