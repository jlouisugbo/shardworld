//! An azalea client to play with.

use std::net::SocketAddr;
use std::time::Duration;

use azalea::core::direction::Direction;
use azalea::core::position::{BlockPos, Vec3};
use azalea::ecs::change_detection::Mut;
use azalea::entity::Position;
use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use azalea::protocol::packets::game::s_interact::InteractionHand;
use azalea::protocol::packets::game::s_player_action::{Action, ServerboundPlayerAction};
use azalea::protocol::packets::game::s_set_creative_mode_slot::{
    ServerboundSetCreativeModeSlot, UntrustedItemStack,
};
use azalea::protocol::packets::game::s_use_item_on::{BlockHit, ServerboundUseItemOn};
use azalea::registry::item::ItemStackData;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep, timeout};

use super::TestServer;

pub const GROUND: f64 = -60.0;
pub const SPAWN: Vec3 = Vec3 {
    x: 1560.5,
    y: GROUND,
    z: 2304.5,
};

pub struct Bot {
    pub client: Client,
    pub events: UnboundedReceiver<Event>,
}

impl Bot {
    pub async fn join(server: &TestServer, name: &str) -> Self {
        Self::join_at(server.address, name).await
    }

    pub async fn join_at(address: SocketAddr, name: &str) -> Self {
        let (client, events) = Client::join(Account::offline(name), address.to_string())
            .await
            .unwrap();
        let mut bot = Self { client, events };
        bot.expect("spawning", |event| matches!(event, Event::Spawn))
            .await;
        bot.wait_until("the chunk around the spawn", |bot| {
            let at = bot.position();
            bot.block(at.x as i32, -61, at.z as i32).is_some()
        })
        .await;
        bot
    }

    pub async fn expect(&mut self, what: &str, wanted: impl Fn(&Event) -> bool) -> Event {
        let search = async {
            loop {
                let event = self.events.recv().await.expect("the bot should be running");
                if wanted(&event) {
                    return event;
                }
                if let Event::Disconnect(reason) = event {
                    panic!("disconnected while waiting for {what}: {reason:?}");
                }
            }
        };
        timeout(Duration::from_secs(10), search)
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
    }

    pub async fn expect_packet(
        &mut self,
        what: &str,
        wanted: impl Fn(&ClientboundGamePacket) -> bool,
    ) {
        self.expect(
            what,
            |event| matches!(event, Event::Packet(packet) if wanted(packet)),
        )
        .await;
    }

    pub async fn wait_until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "timed out waiting for {what}, at {:?}",
                self.position()
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    pub fn position(&self) -> Vec3 {
        self.client.entity().position().unwrap()
    }

    /// Puts the client's own player somewhere else, as far as it knows. It then tells the server, like
    /// it does when walking.
    pub fn glide_to(&self, pos: Vec3) {
        let set = |mut at: Mut<Position>| **at = pos;
        self.client.query_self::<&mut Position, _>(set).unwrap();
    }

    /// The position of another player, if this bot can see them.
    pub fn position_of(&self, other: &Self) -> Option<Vec3> {
        let other = self.client.entity_by_uuid(other.client.uuid())?;
        Some(other.position().unwrap())
    }

    pub fn block(&self, x: i32, y: i32, z: i32) -> Option<BlockKind> {
        let world = self.client.world().ok()?;
        let state = world.read().get_block_state(BlockPos::new(x, y, z))?;
        Some(state.into())
    }

    /// Whether the client has every chunk it needs, for a view distance of 2.
    pub fn sees_all_around(&self) -> bool {
        let at = self.position();
        let steps = -3..=3;
        steps.clone().all(|dx| {
            let x = at.x as i32 + 16 * dx;
            let mut row = steps.clone().map(|dz| at.z as i32 + 16 * dz);
            row.all(|z| self.block(x, -61, z).is_some())
        })
    }

    pub fn break_block(&self, pos: BlockPos, seq: u32) {
        self.client.write_packet(ServerboundPlayerAction {
            action: Action::StartDestroyBlock,
            pos,
            direction: Direction::Up,
            seq,
        });
    }

    pub fn place_on(&self, pos: BlockPos, item: ItemKind, seq: u32) {
        self.client.write_packet(ServerboundSetCreativeModeSlot {
            slot_num: 36,
            item_stack: UntrustedItemStack::Present(ItemStackData::from(item)),
        });
        self.client.write_packet(ServerboundUseItemOn {
            hand: InteractionHand::MainHand,
            block_hit: BlockHit {
                block_pos: pos,
                direction: Direction::Up,
                location: pos.center(),
                inside: false,
                world_border: false,
            },
            seq,
        });
    }
}
