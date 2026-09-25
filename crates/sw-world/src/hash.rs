use serde::{Deserialize, Serialize};
use sw_core::{BlockPos, ChunkPos, EntityId, ShardId, Tick};
use xxhash_rust::xxh3::Xxh3;

use crate::block::BlockState;
use crate::chunk::UpdateKind;
use crate::chunk::{BlockEntity, Chunk, ScheduledUpdate};
use crate::entity::{
    AiState, Cooldowns, Entity, EntityFlags, EntityKind, Equipment, Goal, PlayerInputState,
    StatusEffect,
};
use crate::item::{ItemKind, ItemStack};
use crate::math::DVec3;

pub trait Canon {
    fn canon(&self, h: &mut Xxh3);
}

fn canon_u8(h: &mut Xxh3, v: u8) {
    h.update(&[v]);
}

fn canon_u16(h: &mut Xxh3, v: u16) {
    h.update(&v.to_le_bytes());
}

fn canon_u32(h: &mut Xxh3, v: u32) {
    h.update(&v.to_le_bytes());
}

fn canon_u64(h: &mut Xxh3, v: u64) {
    h.update(&v.to_le_bytes());
}

fn canon_i32(h: &mut Xxh3, v: i32) {
    h.update(&v.to_le_bytes());
}

fn canon_f64(h: &mut Xxh3, v: f64) {
    h.update(&v.to_bits().to_le_bytes());
}

fn canon_bool(h: &mut Xxh3, v: bool) {
    canon_u8(h, if v { 1 } else { 0 });
}

impl<T: Canon> Canon for Option<T> {
    fn canon(&self, h: &mut Xxh3) {
        match self {
            None => canon_u8(h, 0),
            Some(v) => {
                canon_u8(h, 1);
                v.canon(h);
            }
        }
    }
}

impl<T: Canon> Canon for [T] {
    fn canon(&self, h: &mut Xxh3) {
        canon_u64(h, self.len() as u64);
        for item in self {
            item.canon(h);
        }
    }
}

impl<T: Canon> Canon for Vec<T> {
    fn canon(&self, h: &mut Xxh3) {
        self.as_slice().canon(h);
    }
}

impl Canon for Vec<u8> {
    fn canon(&self, h: &mut Xxh3) {
        canon_u64(h, self.len() as u64);
        h.update(self);
    }
}

impl Canon for DVec3 {
    fn canon(&self, h: &mut Xxh3) {
        canon_f64(h, self.x);
        canon_f64(h, self.y);
        canon_f64(h, self.z);
    }
}

impl Canon for BlockPos {
    fn canon(&self, h: &mut Xxh3) {
        canon_i32(h, self.x);
        canon_i32(h, self.y);
        canon_i32(h, self.z);
    }
}

impl Canon for ChunkPos {
    fn canon(&self, h: &mut Xxh3) {
        canon_i32(h, self.x);
        canon_i32(h, self.z);
    }
}

impl Canon for EntityId {
    fn canon(&self, h: &mut Xxh3) {
        canon_u64(h, self.0);
    }
}

impl Canon for Tick {
    fn canon(&self, h: &mut Xxh3) {
        canon_u64(h, self.0);
    }
}

impl Canon for BlockState {
    fn canon(&self, h: &mut Xxh3) {
        canon_u16(h, self.0);
    }
}

impl Canon for ItemKind {
    fn canon(&self, h: &mut Xxh3) {
        canon_u16(h, self.0);
    }
}

impl Canon for ItemStack {
    fn canon(&self, h: &mut Xxh3) {
        self.kind.canon(h);
        canon_u8(h, self.count);
    }
}

impl Canon for StatusEffect {
    fn canon(&self, h: &mut Xxh3) {
        canon_u8(h, self.kind);
        canon_u8(h, self.amplifier);
        canon_u32(h, self.remaining);
    }
}

impl Canon for Goal {
    fn canon(&self, h: &mut Xxh3) {
        let tag = match self {
            Goal::Idle => 0u8,
            Goal::Wander => 1,
            Goal::Chase => 2,
            Goal::Attack => 3,
            Goal::Flee => 4,
        };
        canon_u8(h, tag);
    }
}

impl Canon for AiState {
    fn canon(&self, h: &mut Xxh3) {
        self.goal.canon(h);
        self.target.canon(h);
        self.path.canon(h);
        canon_u32(h, self.goal_ticks);
        self.home.canon(h);
    }
}

impl Canon for Cooldowns {
    fn canon(&self, h: &mut Xxh3) {
        canon_u32(h, self.melee);
        canon_u32(h, self.bow);
        canon_u32(h, self.pearl);
        canon_u32(h, self.pickup_delay);
        canon_u32(h, self.hurt);
    }
}

impl Canon for Equipment {
    fn canon(&self, h: &mut Xxh3) {
        self.main_hand.canon(h);
        for slot in &self.armor {
            slot.canon(h);
        }
    }
}

impl Canon for PlayerInputState {
    fn canon(&self, h: &mut Xxh3) {
        canon_f64(h, self.move_x);
        canon_f64(h, self.move_z);
        canon_bool(h, self.jump);
        canon_bool(h, self.sprint);
        canon_f64(h, self.yaw);
        canon_f64(h, self.pitch);
    }
}

impl Canon for EntityFlags {
    fn canon(&self, h: &mut Xxh3) {
        canon_bool(h, self.sprinting);
        canon_bool(h, self.sneaking);
        canon_bool(h, self.dead);
    }
}

impl Canon for EntityKind {
    fn canon(&self, h: &mut Xxh3) {
        let tag = match self {
            EntityKind::Player => 0u8,
            EntityKind::Zombie => 1,
            EntityKind::Skeleton => 2,
            EntityKind::Cow => 3,
            EntityKind::Sheep => 4,
            EntityKind::Item => 5,
            EntityKind::Arrow => 6,
            EntityKind::Pearl => 7,
            EntityKind::PrimedTnt => 8,
            EntityKind::Minecart => 9,
            EntityKind::FallingBlock => 10,
        };
        canon_u8(h, tag);
    }
}

impl Canon for Entity {
    fn canon(&self, h: &mut Xxh3) {
        self.id.canon(h);
        self.kind.canon(h);
        self.pos.canon(h);
        self.vel.canon(h);
        canon_f64(h, self.yaw);
        canon_f64(h, self.pitch);
        canon_bool(h, self.on_ground);
        canon_f64(h, self.fall_distance);
        canon_f64(h, self.health);
        canon_f64(h, self.absorption);
        self.effects.canon(h);
        self.ai.canon(h);
        self.inventory.canon(h);
        self.equipment.canon(h);
        self.cooldowns.canon(h);
        self.vehicle.canon(h);
        self.passengers.canon(h);
        self.leash_holder.canon(h);
        self.leashed.canon(h);
        self.owner.canon(h);
        canon_u64(h, self.age);
        canon_u32(h, self.fuse);
        self.item.canon(h);
        self.block.canon(h);
        self.input.canon(h);
        canon_u64(h, self.last_input_seq);
        self.last_transfer.canon(h);
        self.flags.canon(h);
    }
}

impl Canon for UpdateKind {
    fn canon(&self, h: &mut Xxh3) {
        let tag = match self {
            UpdateKind::Fluid => 0u8,
            UpdateKind::FallCheck => 1,
            UpdateKind::Signal => 2,
            UpdateKind::NeighborChanged => 3,
        };
        canon_u8(h, tag);
    }
}

impl Canon for ScheduledUpdate {
    fn canon(&self, h: &mut Xxh3) {
        self.due.canon(h);
        self.pos.canon(h);
        canon_u64(h, self.seq);
        self.kind.canon(h);
    }
}

impl Canon for BlockEntity {
    fn canon(&self, h: &mut Xxh3) {
        canon_u16(h, self.kind);
        self.data.canon(h);
    }
}

fn digest_canon<T: Canon>(value: &T) -> u128 {
    let mut h = Xxh3::new();
    value.canon(&mut h);
    h.digest128()
}

pub fn hash_entity(e: &Entity) -> u128 {
    digest_canon(e)
}

pub fn hash_chunk(c: &Chunk) -> u128 {
    let mut h = Xxh3::new();
    c.pos.canon(&mut h);
    canon_i32(&mut h, c.min_y());
    for section in c.sections() {
        canon_u8(&mut h, section.bits());
        let palette = section.palette();
        canon_u64(&mut h, palette.len() as u64);
        for state in palette {
            state.canon(&mut h);
        }
        let data = section.data();
        canon_u64(&mut h, data.len() as u64);
        for word in data {
            canon_u64(&mut h, *word);
        }
    }
    for (pos, be) in &c.block_entities {
        canon_u8(&mut h, pos.x);
        canon_i32(&mut h, pos.y);
        canon_u8(&mut h, pos.z);
        be.canon(&mut h);
    }
    for update in &c.scheduled {
        update.canon(&mut h);
    }
    canon_u64(&mut h, c.next_seq());
    for (id, entity) in &c.entities {
        id.canon(&mut h);
        entity.canon(&mut h);
    }
    h.digest128()
}

pub fn hash_shard<'a>(chunks: impl IntoIterator<Item = &'a Chunk>) -> u128 {
    let mut h = Xxh3::new();
    let mut prev: Option<ChunkPos> = None;
    for chunk in chunks {
        if let Some(p) = prev {
            debug_assert!(chunk.pos > p);
        }
        prev = Some(chunk.pos);
        chunk.pos.canon(&mut h);
        canon_u128(&mut h, hash_chunk(chunk));
    }
    h.digest128()
}

fn canon_u128(h: &mut Xxh3, v: u128) {
    h.update(&v.to_le_bytes());
}

pub fn combine_world(shards: &[(ShardId, u128)]) -> u128 {
    let mut h = Xxh3::new();
    let mut prev: Option<ShardId> = None;
    for (shard, hash) in shards {
        if let Some(p) = prev {
            debug_assert!(*shard > p);
        }
        prev = Some(*shard);
        canon_u8(&mut h, shard.0);
        canon_u128(&mut h, *hash);
    }
    h.digest128()
}

pub fn hash_hex(v: u128) -> String {
    format!("{v:032x}")
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct HashDump {
    pub tick: u64,
    pub world: String,
    pub shards: Vec<ShardDump>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ShardDump {
    pub shard: u8,
    pub hash: String,
    pub chunks: Vec<ChunkDump>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChunkDump {
    pub x: i32,
    pub z: i32,
    pub hash: String,
    pub entities: Vec<(u64, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Divergence {
    pub tick: u64,
    pub chunk: Option<ChunkPos>,
    pub entity: Option<EntityId>,
    pub detail: String,
}

pub fn dump_shard<'a>(shard: ShardId, chunks: impl IntoIterator<Item = &'a Chunk>) -> ShardDump {
    let chunk_list: Vec<&Chunk> = chunks.into_iter().collect();
    let hash = hash_hex(hash_shard(chunk_list.iter().copied()));
    let chunks_dump = chunk_list
        .iter()
        .map(|c| {
            let entities = c
                .entities
                .iter()
                .map(|(id, e)| (id.0, hash_hex(hash_entity(e))))
                .collect();
            ChunkDump {
                x: c.pos.x,
                z: c.pos.z,
                hash: hash_hex(hash_chunk(c)),
                entities,
            }
        })
        .collect();
    ShardDump {
        shard: shard.0,
        hash,
        chunks: chunks_dump,
    }
}

pub fn diff(a: &HashDump, b: &HashDump) -> Option<Divergence> {
    if a == b {
        return None;
    }
    let tick = a.tick;
    let all_chunks: Vec<ChunkPos> = {
        let mut set = std::collections::BTreeSet::new();
        for sd in &a.shards {
            for c in &sd.chunks {
                set.insert(ChunkPos::new(c.x, c.z));
            }
        }
        for sd in &b.shards {
            for c in &sd.chunks {
                set.insert(ChunkPos::new(c.x, c.z));
            }
        }
        set.into_iter().collect()
    };

    for pos in all_chunks {
        let ca = find_chunk(a, pos);
        let cb = find_chunk(b, pos);
        match (ca, cb) {
            (None, Some(_c)) => {
                return Some(Divergence {
                    tick,
                    chunk: Some(pos),
                    entity: None,
                    detail: format!("chunk ({},{}) only in b", pos.x, pos.z),
                });
            }
            (Some(_c), None) => {
                return Some(Divergence {
                    tick,
                    chunk: Some(pos),
                    entity: None,
                    detail: format!("chunk ({},{}) only in a", pos.x, pos.z),
                });
            }
            (Some(ca), Some(cb)) => {
                if ca.hash != cb.hash {
                    let entity_div = diff_entities(ca, cb);
                    if let Some((id, detail)) = entity_div {
                        return Some(Divergence {
                            tick,
                            chunk: Some(pos),
                            entity: EntityId::new(ShardId((id >> 56) as u8), id & ((1 << 56) - 1)),
                            detail,
                        });
                    }
                    return Some(Divergence {
                        tick,
                        chunk: Some(pos),
                        entity: None,
                        detail: format!("chunk hash differs: {} vs {}", ca.hash, cb.hash),
                    });
                }
            }
            (None, None) => {}
        }
    }

    if a.world != b.world {
        return Some(Divergence {
            tick,
            chunk: None,
            entity: None,
            detail: format!("world hash differs: {} vs {}", a.world, b.world),
        });
    }
    Some(Divergence {
        tick,
        chunk: None,
        entity: None,
        detail: "dumps differ".into(),
    })
}

fn find_chunk(dump: &HashDump, pos: ChunkPos) -> Option<&ChunkDump> {
    for sd in &dump.shards {
        for c in &sd.chunks {
            if c.x == pos.x && c.z == pos.z {
                return Some(c);
            }
        }
    }
    None
}

fn diff_entities(a: &ChunkDump, b: &ChunkDump) -> Option<(u64, String)> {
    let mut ids: std::collections::BTreeSet<u64> = a.entities.iter().map(|(id, _)| *id).collect();
    ids.extend(b.entities.iter().map(|(id, _)| *id));
    for id in ids {
        let ha = a
            .entities
            .iter()
            .find(|(eid, _)| *eid == id)
            .map(|(_, h)| h);
        let hb = b
            .entities
            .iter()
            .find(|(eid, _)| *eid == id)
            .map(|(_, h)| h);
        match (ha, hb) {
            (None, Some(h)) => {
                return Some((id, format!("entity only in b: {h}")));
            }
            (Some(h), None) => {
                return Some((id, format!("entity only in a: {h}")));
            }
            (Some(ha), Some(hb)) if ha != hb => {
                return Some((id, format!("entity hash differs: {ha} vs {hb}")));
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::{Config, ShardId};

    use crate::block::BlockState;
    use crate::chunk::{Chunk, UpdateKind};
    use crate::entity::{Entity, EntityKind, StatusEffect};
    use crate::kinds::EntityKindTable;
    use crate::math::DVec3;

    fn test_cfg() -> sw_core::ValidatedConfig {
        Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap()
    }

    fn kind_table() -> EntityKindTable {
        EntityKindTable::from_config(&test_cfg()).unwrap()
    }

    fn golden_chunk() -> Chunk {
        let cfg = test_cfg();
        let kinds = kind_table();
        let pos = ChunkPos::new(1, 2);
        let mut chunk = Chunk::new_empty(pos, &cfg);
        chunk.set(BlockPos::new(20, 64, 35), BlockState::STONE);
        chunk.set(BlockPos::new(21, 64, 35), BlockState::DIRT);
        chunk.schedule(Tick(5), BlockPos::new(20, 64, 35), UpdateKind::Fluid);

        let e1 = Entity::new(
            EntityId::new(ShardId(1), 10).unwrap(),
            EntityKind::Cow,
            DVec3::new(20.5, 64.0, 35.5),
            &kinds,
        );
        let mut e2 = Entity::new(
            EntityId::new(ShardId(1), 11).unwrap(),
            EntityKind::Player,
            DVec3::new(21.5, 64.0, 35.5),
            &kinds,
        );
        e2.yaw = 45.0;
        e2.effects.push(StatusEffect {
            kind: 1,
            amplifier: 0,
            remaining: 100,
        });
        chunk.insert_entity(e1);
        chunk.insert_entity(e2);
        chunk
    }

    #[test]
    fn hash_stable_golden() {
        let chunk = golden_chunk();
        let hash = hash_hex(hash_chunk(&chunk));
        // pinned after first computation
        assert_eq!(hash, "0e5d86c39057b708c5cc3d822f9ecb4e");
    }

    #[test]
    fn order_independence_of_construction() {
        let cfg = test_cfg();
        let kinds = kind_table();
        let pos = ChunkPos::new(0, 0);
        let ids = [
            EntityId::new(ShardId(0), 3).unwrap(),
            EntityId::new(ShardId(0), 1).unwrap(),
            EntityId::new(ShardId(0), 2).unwrap(),
        ];
        let mut c1 = Chunk::new_empty(pos, &cfg);
        let mut c2 = Chunk::new_empty(pos, &cfg);
        for id in ids {
            let e = Entity::new(id, EntityKind::Sheep, DVec3::new(1.0, 64.0, 1.0), &kinds);
            c1.insert_entity(e.clone());
        }
        for id in ids.iter().rev() {
            let e = Entity::new(*id, EntityKind::Sheep, DVec3::new(1.0, 64.0, 1.0), &kinds);
            c2.insert_entity(e);
        }
        assert_eq!(hash_chunk(&c1), hash_chunk(&c2));
    }

    #[test]
    fn diff_finds_first_divergence() {
        let chunk = golden_chunk();
        let dump_a = HashDump {
            tick: 10,
            world: hash_hex(1),
            shards: vec![dump_shard(ShardId(0), [&chunk])],
        };
        let mut chunk_b = golden_chunk();
        let _kinds = kind_table();
        let mut e = chunk_b
            .entities
            .get(&EntityId::new(ShardId(1), 10).unwrap())
            .unwrap()
            .clone();
        e.health = 1.0;
        chunk_b.insert_entity(e);
        let dump_b = HashDump {
            tick: 10,
            world: hash_hex(2),
            shards: vec![dump_shard(ShardId(0), [&chunk_b])],
        };
        let div = diff(&dump_a, &dump_b).expect("should diverge");
        assert_eq!(div.tick, 10);
        assert_eq!(div.chunk, Some(ChunkPos::new(1, 2)));
        assert!(div.entity.is_some());
    }

    #[test]
    fn every_field_changes_hash() {
        let kinds = kind_table();
        let base = Entity::new(
            EntityId::new(ShardId(1), 1).unwrap(),
            EntityKind::Player,
            DVec3::new(1.0, 64.0, 2.0),
            &kinds,
        );
        let base_hash = hash_entity(&base);

        #[allow(clippy::type_complexity)]
        let mutators: Vec<(&str, fn(Entity) -> Entity)> = vec![
            ("kind", |mut e| {
                e.kind = EntityKind::Cow;
                e
            }),
            ("pos.x", |mut e| {
                e.pos.x += 1.0;
                e
            }),
            ("vel.z", |mut e| {
                e.vel.z = 1.0;
                e
            }),
            ("yaw", |mut e| {
                e.yaw = 90.0;
                e
            }),
            ("pitch", |mut e| {
                e.pitch = -10.0;
                e
            }),
            ("on_ground", |mut e| {
                e.on_ground = true;
                e
            }),
            ("fall_distance", |mut e| {
                e.fall_distance = 3.0;
                e
            }),
            ("health", |mut e| {
                e.health = 1.0;
                e
            }),
            ("absorption", |mut e| {
                e.absorption = 2.0;
                e
            }),
            ("effects", |mut e| {
                e.effects.push(StatusEffect {
                    kind: 1,
                    amplifier: 0,
                    remaining: 5,
                });
                e
            }),
            ("ai.goal", |mut e| {
                e.ai.goal = crate::entity::Goal::Chase;
                e
            }),
            ("ai.target", |mut e| {
                e.ai.target = Some(EntityId::new(ShardId(0), 9).unwrap());
                e
            }),
            ("ai.path", |mut e| {
                e.ai.path.push(BlockPos::new(0, 64, 0));
                e
            }),
            ("inventory", |mut e| {
                e.inventory[0] = Some(crate::item::ItemStack::new(crate::item::ItemKind::BEEF, 1));
                e
            }),
            ("equipment.main", |mut e| {
                e.equipment.main_hand =
                    Some(crate::item::ItemStack::new(crate::item::ItemKind::BEEF, 1));
                e
            }),
            ("cooldowns.melee", |mut e| {
                e.cooldowns.melee = 5;
                e
            }),
            ("vehicle", |mut e| {
                e.vehicle = Some(EntityId::new(ShardId(0), 2).unwrap());
                e
            }),
            ("passengers", |mut e| {
                e.passengers.push(EntityId::new(ShardId(0), 3).unwrap());
                e
            }),
            ("leash_holder", |mut e| {
                e.leash_holder = Some(EntityId::new(ShardId(0), 4).unwrap());
                e
            }),
            ("leashed", |mut e| {
                e.leashed.push(EntityId::new(ShardId(0), 5).unwrap());
                e
            }),
            ("owner", |mut e| {
                e.owner = Some(EntityId::new(ShardId(0), 6).unwrap());
                e
            }),
            ("age", |mut e| {
                e.age = 10;
                e
            }),
            ("fuse", |mut e| {
                e.fuse = 40;
                e
            }),
            ("item", |mut e| {
                e.item = Some(crate::item::ItemStack::new(crate::item::ItemKind::BEEF, 1));
                e
            }),
            ("block", |mut e| {
                e.block = Some(BlockState::SAND);
                e
            }),
            ("input.move_x", |mut e| {
                e.input.move_x = 1.0;
                e
            }),
            ("flags.sprinting", |mut e| {
                e.flags.sprinting = true;
                e
            }),
            ("last_input_seq", |mut e| {
                e.last_input_seq = 7;
                e
            }),
            ("last_transfer", |mut e| {
                e.last_transfer = Some(Tick(3));
                e
            }),
        ];

        for (name, mutate) in mutators {
            let changed = mutate(base.clone());
            assert_ne!(
                hash_entity(&changed),
                base_hash,
                "field {name} did not change hash"
            );
        }

        let _cfg = test_cfg();
        let chunk_base = golden_chunk();
        let chunk_hash = hash_chunk(&chunk_base);
        let mut c_block = golden_chunk();
        c_block.set(BlockPos::new(22, 64, 35), BlockState::GRAVEL);
        assert_ne!(hash_chunk(&c_block), chunk_hash, "block change");
        let mut c_sched = golden_chunk();
        c_sched.schedule(Tick(9), BlockPos::new(20, 64, 35), UpdateKind::Signal);
        assert_ne!(hash_chunk(&c_sched), chunk_hash, "scheduled update");
        let mut c_be = golden_chunk();
        c_be.block_entities.insert(
            sw_core::LocalBlockPos { x: 1, y: 64, z: 1 },
            BlockEntity {
                kind: 1,
                data: vec![1, 2],
            },
        );
        assert_ne!(hash_chunk(&c_be), chunk_hash, "block entity");
        let mut c_ent = golden_chunk();
        let mut e = c_ent.entities.values().next().unwrap().clone();
        e.health = 0.5;
        c_ent.insert_entity(e);
        assert_ne!(hash_chunk(&c_ent), chunk_hash, "entity");
    }
}
