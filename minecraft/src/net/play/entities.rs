//! Arrows, primed TNT, falling blocks and everything else that is not a player.

use std::collections::BTreeMap;

use azalea_core::delta::LpVec3;
use azalea_core::entity_id::MinecraftEntityId;
use azalea_entity::{EntityDataItem, EntityDataValue, EntityMetadataItems, LookDirection};
use azalea_protocol::packets::game::c_add_entity::ClientboundAddEntity;
use azalea_protocol::packets::game::c_entity_position_sync::{
    ClientboundEntityPositionSync, PositionPath,
};
use azalea_protocol::packets::game::c_remove_entities::ClientboundRemoveEntities;
use azalea_protocol::packets::game::c_set_entity_data::ClientboundSetEntityData;
use azalea_protocol::packets::game::c_set_entity_motion::ClientboundSetEntityMotion;
use azalea_registry::builtin::EntityKind as McEntityKind;
use azalea_registry::item::ItemStack;
use sw_core::EntityId;
use sw_world::{DVec3, EntityKind};
use uuid::Uuid;

use super::{angle, to_mc};
use crate::blocks::{to_minecraft, to_minecraft_item};
use crate::net::connection::{Connection, ConnectionError};
use crate::world::PublicEntity;

/// Players have the numbers below.
const FIRST_ID: i32 = 1 << 30;
/// Where the client keeps the item that a dropped item shows.
const DROPPED_ITEM_INDEX: u8 = 8;

/// The entities that a client knows, and the numbers it knows them by. Ours are too long for it.
#[derive(Default)]
pub struct KnownEntities {
    known: BTreeMap<EntityId, Known>,
    appeared: i32,
}

struct Known {
    id: MinecraftEntityId,
    kind: EntityKind,
    look: LookDirection,
}

impl KnownEntities {
    pub fn appeared(
        &mut self,
        entity: &PublicEntity,
        connection: &mut Connection,
    ) -> Result<(), ConnectionError> {
        let id = MinecraftEntityId(FIRST_ID + self.appeared);
        self.appeared = (self.appeared + 1) % FIRST_ID;
        let look = look(entity.kind, entity.vel).unwrap_or_default();
        let (yaw, pitch) = (angle(look.y_rot()), angle(look.x_rot()));
        connection.queue(ClientboundAddEntity {
            id,
            uuid: Uuid::from_u64_pair(0, entity.id.0),
            entity_type: to_mc_kind(entity.kind),
            position: to_mc(entity.pos),
            movement: LpVec3::from_vec3(to_mc(entity.vel)),
            x_rot: pitch,
            y_rot: yaw,
            y_head_rot: yaw,
            data: entity
                .block
                .map_or(0, |block| to_minecraft(block).id().into()),
        })?;
        if let Some(stack) = entity.item {
            let item = ItemStack::new(to_minecraft_item(stack.kind), stack.count.into());
            connection.queue(ClientboundSetEntityData {
                id,
                packed_items: EntityMetadataItems(vec![EntityDataItem {
                    index: DROPPED_ITEM_INDEX,
                    value: EntityDataValue::ItemStack(item),
                }]),
            })?;
        }
        let kind = entity.kind;
        self.known.insert(entity.id, Known { id, kind, look });
        Ok(())
    }

    pub fn moved(
        &mut self,
        id: EntityId,
        pos: DVec3,
        vel: DVec3,
        on_ground: bool,
        connection: &mut Connection,
    ) -> Result<(), ConnectionError> {
        let Some(known) = self.known.get_mut(&id) else {
            return Ok(());
        };
        known.look = look(known.kind, vel).unwrap_or(known.look);
        connection.queue(ClientboundEntityPositionSync {
            id: known.id,
            position: PositionPath::Linear(to_mc(pos)),
            look_direction: known.look,
            y_head_rot: known.look.y_rot(),
            on_ground,
        })?;
        // The client moves it on by itself until the next packet.
        connection.queue(ClientboundSetEntityMotion {
            id: known.id,
            delta: LpVec3::from_vec3(to_mc(vel)),
        })
    }

    pub fn vanished(
        &mut self,
        id: EntityId,
        connection: &mut Connection,
    ) -> Result<(), ConnectionError> {
        let Some(known) = self.known.remove(&id) else {
            return Ok(());
        };
        connection.queue(ClientboundRemoveEntities {
            entity_ids: vec![known.id],
        })
    }
}

/// Arrows point where they fly, and keep that when they are stuck. Minecraft counts their angles the
/// other way round than those of players.
fn look(kind: EntityKind, vel: DVec3) -> Option<LookDirection> {
    if kind != EntityKind::Arrow || vel == DVec3::ZERO {
        return None;
    }
    let yaw = vel.x.atan2(vel.z).to_degrees();
    let pitch = vel.y.atan2(vel.x.hypot(vel.z)).to_degrees();
    Some(LookDirection::new(yaw as f32, pitch as f32))
}

fn to_mc_kind(kind: EntityKind) -> McEntityKind {
    match kind {
        EntityKind::Player => McEntityKind::Player,
        EntityKind::Zombie => McEntityKind::Zombie,
        EntityKind::Skeleton => McEntityKind::Skeleton,
        EntityKind::Cow => McEntityKind::Cow,
        EntityKind::Sheep => McEntityKind::Sheep,
        EntityKind::Item => McEntityKind::Item,
        EntityKind::Arrow => McEntityKind::Arrow,
        EntityKind::Pearl => McEntityKind::EnderPearl,
        EntityKind::PrimedTnt => McEntityKind::Tnt,
        EntityKind::Minecart => McEntityKind::Minecart,
        EntityKind::FallingBlock => McEntityKind::FallingBlock,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_point_where_they_fly() {
        for (vel, yaw, pitch) in [
            (DVec3::new(0.0, 0.0, 2.0), 0.0, 0.0),
            (DVec3::new(2.0, 0.0, 0.0), 90.0, 0.0),
            (DVec3::new(-1.0, 1.0, 0.0), -90.0, 45.0),
        ] {
            let look = look(EntityKind::Arrow, vel).unwrap();
            assert!((look.y_rot() - yaw).abs() < 0.01, "{vel:?}");
            assert!((look.x_rot() - pitch).abs() < 0.01, "{vel:?}");
        }
        assert!(look(EntityKind::Arrow, DVec3::ZERO).is_none());
    }
}
