//! Redstone, water, TNT, arrows and rain, as clients see them.

mod common;

use std::time::Duration;

use azalea::core::direction::Direction;
use azalea::core::position::BlockPos;
use azalea::protocol::packets::game::c_game_event::EventType;
use azalea::protocol::packets::game::s_interact::InteractionHand;
use azalea::protocol::packets::game::s_player_action::{Action, ServerboundPlayerAction};
use azalea::protocol::packets::game::s_use_item::ServerboundUseItem;
use azalea::protocol::packets::game::{ClientboundAddEntity, ClientboundGamePacket};
use azalea::registry::builtin::{BlockKind, EntityKind, ItemKind};
use common::bot::Bot;
use common::{TestServer, test_config, test_world};
use tokio::time::sleep;

/// A spot on the ground next to the spawn.
const FLOOR: BlockPos = BlockPos {
    x: 1562,
    y: -61,
    z: 2304,
};

async fn expect_entity(bot: &mut Bot, kind: EntityKind) -> ClientboundAddEntity {
    let is_wanted = |packet: &ClientboundGamePacket| matches!(packet, ClientboundGamePacket::AddEntity(p) if p.entity_type == kind);
    let what = format!("a {kind}");
    let event = bot.expect(
        &what,
        |event| matches!(event, azalea::Event::Packet(packet) if is_wanted(packet)),
    );
    let azalea::Event::Packet(packet) = event.await else {
        unreachable!("it is a packet");
    };
    let ClientboundGamePacket::AddEntity(entity) = &*packet else {
        unreachable!("it adds an entity");
    };
    entity.clone()
}

async fn expect_gone(bot: &mut Bot, entity: &ClientboundAddEntity) {
    bot.expect_packet("the entity to vanish", |packet| {
        matches!(packet, ClientboundGamePacket::RemoveEntities(p) if p.entity_ids.contains(&entity.id))
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn redstone_lights_tnt_which_leaves_a_crater() {
    let server = TestServer::start(test_config()).await;
    let mut bot = Bot::join(&server, "Alice").await;
    let at = |dx: i32| BlockPos::new(FLOOR.x + dx, FLOOR.y, FLOOR.z);
    bot.place_on(at(0), ItemKind::Redstone, 1);
    bot.place_on(at(1), ItemKind::Tnt, 2);
    bot.wait_until("TNT", |bot| {
        bot.block(FLOOR.x + 1, -60, FLOOR.z) == Some(BlockKind::Tnt)
    })
    .await;

    bot.place_on(
        BlockPos::new(FLOOR.x, -61, FLOOR.z + 1),
        ItemKind::RedstoneBlock,
        3,
    );
    let primed = expect_entity(&mut bot, EntityKind::Tnt).await;
    assert_eq!(bot.block(FLOOR.x + 1, -60, FLOOR.z), Some(BlockKind::Air));
    expect_gone(&mut bot, &primed).await;
    bot.wait_until("a crater", |bot| {
        bot.block(FLOOR.x + 1, -61, FLOOR.z) == Some(BlockKind::Air)
    })
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn water_flows_and_a_lighter_burns() {
    let server = TestServer::start(test_config()).await;
    let bot = Bot::join(&server, "Alice").await;
    bot.place_on(FLOOR, ItemKind::WaterBucket, 1);
    bot.wait_until("flowing water", |bot| {
        bot.block(FLOOR.x, -60, FLOOR.z + 3) == Some(BlockKind::Water)
    })
    .await;
    bot.place_on(FLOOR, ItemKind::Stone, 3);
    bot.wait_until("stone in the water", |bot| {
        bot.block(FLOOR.x, -60, FLOOR.z) == Some(BlockKind::Stone)
    })
    .await;
    let dry = BlockPos::new(FLOOR.x - 5, -61, FLOOR.z);
    bot.place_on(dry, ItemKind::FlintAndSteel, 4);
    bot.wait_until("fire", |bot| {
        bot.block(dry.x, -60, dry.z) == Some(BlockKind::Fire)
    })
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn sand_falls() {
    let server = TestServer::start(test_config()).await;
    let mut bot = Bot::join(&server, "Alice").await;
    bot.place_on(FLOOR, ItemKind::Stone, 1);
    let above = BlockPos::new(FLOOR.x, -60, FLOOR.z);
    bot.place_on(above, ItemKind::Sand, 2);
    bot.wait_until("sand", |bot| {
        bot.block(FLOOR.x, -59, FLOOR.z) == Some(BlockKind::Sand)
    })
    .await;
    bot.break_block(above, 3);
    let falling = expect_entity(&mut bot, EntityKind::FallingBlock).await;
    expect_gone(&mut bot, &falling).await;
    bot.wait_until("sand on the ground", |bot| {
        bot.block(FLOOR.x, -60, FLOOR.z) == Some(BlockKind::Sand)
    })
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn others_see_an_arrow_fly() {
    let server = TestServer::start(test_config()).await;
    let alice = Bot::join(&server, "Alice").await;
    let mut bob = Bot::join(&server, "Bob").await;
    // This only puts the bow into the hand.
    alice.place_on(FLOOR, ItemKind::Bow, 1);
    alice.client.write_packet(ServerboundUseItem {
        hand: InteractionHand::MainHand,
        seq: 2,
        y_rot: 0.0,
        x_rot: 0.0,
    });
    sleep(Duration::from_millis(1100)).await;
    alice.client.write_packet(ServerboundPlayerAction {
        action: Action::ReleaseUseItem,
        pos: BlockPos::new(0, 0, 0),
        direction: Direction::Down,
        seq: 0,
    });
    let arrow = expect_entity(&mut bob, EntityKind::Arrow).await;
    bob.expect_packet(
        "the arrow to fly",
        |packet| matches!(packet, ClientboundGamePacket::EntityPositionSync(p) if p.id == arrow.id),
    )
    .await;
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn it_rains() {
    let mut world = test_world();
    // With this seed, it rains at the spawn from the start.
    world.run.seed = 3;
    let server = TestServer::start_with(test_config(), world).await;
    let mut bot = Bot::join(&server, "Alice").await;
    let is_event = |packet: &ClientboundGamePacket, wanted: EventType| matches!(packet, ClientboundGamePacket::GameEvent(p) if p.event == wanted);
    bot.expect_packet("rain", |p| is_event(p, EventType::StartRaining))
        .await;
    bot.expect_packet("the strength of the rain", |p| {
        is_event(p, EventType::RainLevelChange)
    })
    .await;
    server.stop().await;
}
