use sw_core::{Config, EntityId, ShardId, ValidatedConfig};
use sw_world::{DVec3, Entity, EntityKind};

use crate::RulesConfig;
use crate::testing::SimpleWorld;
use crate::view::IslandView;

/// Feet height on the standard flat test world.
pub(crate) const GROUND: f64 = 65.0;

pub(crate) fn config_with(change: impl FnOnce(&mut Config)) -> ValidatedConfig {
    let mut cfg = Config::from_toml_str(include_str!("../../../config/default.toml")).unwrap();
    change(&mut cfg);
    cfg.validate().unwrap()
}

pub(crate) fn config() -> ValidatedConfig {
    config_with(|_| {})
}

/// 8×8 chunks with stone at y = 64 and no natural spawns or random despawns, so that only the
/// entities a test adds exist.
pub(crate) fn flat() -> SimpleWorld {
    let cfg = config_with(|c| {
        c.content.hostile_mob_cap = 0;
        c.content.passive_mob_cap = 0;
    });
    let mut w = SimpleWorld::flat(cfg, 8, 64);
    override_rules(&mut w, |r| r.despawn_random_chance = 0.0);
    w
}

pub(crate) fn override_rules(w: &mut SimpleWorld, change: impl FnOnce(&mut RulesConfig)) {
    let ctx = std::sync::Arc::get_mut(&mut w.ctx).expect("the world owns its rules");
    change(&mut ctx.rules);
}

pub(crate) fn rules(w: &SimpleWorld) -> RulesConfig {
    w.ctx.rules.clone()
}

pub(crate) fn id(n: u64) -> EntityId {
    EntityId::new(ShardId(0), n).unwrap()
}

pub(crate) fn entity(w: &SimpleWorld, n: u64, kind: EntityKind, pos: DVec3) -> Entity {
    Entity::new(id(n), kind, pos, &w.ctx.kinds)
}

/// Adds an entity standing on the ground at (x, z).
pub(crate) fn stand(w: &mut SimpleWorld, n: u64, kind: EntityKind, x: f64, z: f64) -> EntityId {
    let mut e = entity(w, n, kind, DVec3::new(x, GROUND, z));
    e.on_ground = true;
    w.add_entity(e);
    id(n)
}

pub(crate) fn get(w: &SimpleWorld, id: EntityId) -> &Entity {
    w.entity(id).expect("entity exists")
}

pub(crate) fn of_kind(w: &SimpleWorld, kind: EntityKind) -> Vec<&Entity> {
    w.entities().filter(|e| e.kind == kind).collect()
}
