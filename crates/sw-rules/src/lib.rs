//! Gameplay rules. They see the world only through [`IslandView`] and are deterministic:
//! equal inputs give bit-equal outputs.

mod ai;
pub mod blocks;
pub mod combat;
mod config;
pub mod explosion;
mod geom;
mod items;
mod links;
mod physics;
mod projectile;
mod random_tick;
mod scratch;
pub mod seam;
mod spawn;
pub mod testing;
mod view;

#[cfg(feature = "lint-probe")]
mod lint_probe;
#[cfg(test)]
mod testutil;

use sw_world::{Entity, EntityKind};

pub use config::RulesConfig;
pub use explosion::{EntityHit, ExplosionEffects, ExplosionInput, compute_explosion};
pub use scratch::Scratch;
pub use sw_world::PlayerAction;
pub use view::{
    DamageKind, Ghost, IntentCause, IslandView, NearbyEntity, NoWeather, OutboxEntry, RuleCounters,
    RulesCtx, WeatherHook, WeatherValues,
};

/// Runs one tick of `v` in the fixed order of DESIGN section 7 "Inside one island".
///
/// The view's owner must afterwards apply queued chunk crossings and assign ids to queued
/// spawns.
pub fn tick_island(v: &mut impl IslandView) {
    let rules = v.ctx().rules.clone();
    v.scratch().begin_tick();
    blocks::run_scheduled_updates(v, &rules);
    random_tick::run(v, &rules);
    entities_pass(v, &rules);
    interactions_pass(v, &rules);
    cleanup_pass(v, &rules);
    spawn::run(v, &rules);
}

fn entities_pass(v: &mut impl IslandView, rules: &RulesConfig) {
    let mut ids = std::mem::take(&mut v.scratch().turn_ids);
    v.tickable_entities(&mut ids);
    for &id in &ids {
        if let Some(e) = v.take_entity(id) {
            entity_turn(v, rules, e);
        }
    }
    v.scratch().turn_ids = ids;
}

fn entity_turn(v: &mut impl IslandView, rules: &RulesConfig, mut e: Entity) {
    if e.kind.is_mob() {
        ai::tick(v, rules, &mut e);
    }
    tick_cooldowns(&mut e);
    match e.kind {
        EntityKind::Player => {
            combat::process_player_actions(v, rules, &mut e);
            physics::tick(v, rules, &mut e);
        }
        EntityKind::PrimedTnt => {
            e.fuse = e.fuse.saturating_sub(1);
            if e.fuse == 0 {
                v.scratch().pending_explosions.push(e.id);
            }
            physics::tick(v, rules, &mut e);
        }
        EntityKind::Arrow | EntityKind::Pearl => projectile::tick(v, rules, &mut e),
        EntityKind::Zombie
        | EntityKind::Skeleton
        | EntityKind::Cow
        | EntityKind::Sheep
        | EntityKind::Item
        | EntityKind::Minecart
        | EntityKind::FallingBlock => {
            physics::tick(v, rules, &mut e);
        }
    }
    let id = e.id;
    let landed = e.kind == EntityKind::FallingBlock && e.on_ground;
    let has_passengers = !e.passengers.is_empty();
    v.put_entity(e);
    if has_passengers {
        links::carry_passengers(v, id);
    }
    if landed {
        blocks::land_falling_block(v, rules, id);
    }
}

fn tick_cooldowns(e: &mut Entity) {
    let c = &mut e.cooldowns;
    for ticks in [
        &mut c.melee,
        &mut c.bow,
        &mut c.pearl,
        &mut c.pickup_delay,
        &mut c.hurt,
        &mut e.ai.goal_ticks,
    ] {
        *ticks = ticks.saturating_sub(1);
    }
}

fn interactions_pass(v: &mut impl IslandView, rules: &RulesConfig) {
    combat::resolve_melee(v, rules);
    projectile::resolve_hits(v, rules);
    items::pickup(v, rules);
    explosion::resolve_explosions(v, rules);
}

fn cleanup_pass(v: &mut impl IslandView, rules: &RulesConfig) {
    let ids = std::mem::take(&mut v.scratch().turn_ids);
    for &id in &ids {
        if v.entity(id).is_some_and(|e| e.health <= 0.0) {
            combat::handle_death(v, rules, id);
        }
    }
    for &id in &ids {
        despawn_expired(v, rules, id);
    }
    items::merge(v, &ids);
    for &id in &ids {
        if let Some(e) = v.entity_mut(id) {
            e.age += 1;
        }
    }
    v.scratch().turn_ids = ids;
}

fn despawn_expired(v: &mut impl IslandView, rules: &RulesConfig, id: sw_core::EntityId) {
    let Some(e) = v.entity(id) else {
        return;
    };
    let expired = match e.kind {
        EntityKind::Item => e.age >= v.ctx().cfg.content.item_lifetime_ticks,
        EntityKind::Arrow => e.age >= rules.arrow_stuck_lifetime,
        EntityKind::Zombie | EntityKind::Skeleton => {
            let pos = e.pos;
            spawn::should_despawn_hostile(v, rules, id, pos)
        }
        EntityKind::Player
        | EntityKind::Cow
        | EntityKind::Sheep
        | EntityKind::Pearl
        | EntityKind::PrimedTnt
        | EntityKind::Minecart
        | EntityKind::FallingBlock => false,
    };
    if expired {
        links::remove(v, id);
    }
}

#[cfg(test)]
mod tests {
    use sw_core::{BlockPos, StreamKind, Tick, rng};
    use sw_world::{BlockState, EntityKind, PlayerInputState};

    use super::*;
    use crate::geom::unit_draw;
    use crate::testing::SimpleWorld;
    use crate::testutil::{config, id, stand};

    /// Players driven by a seeded generator among mobs, TNT, water, sand and signals.
    fn busy_world_hashes(ticks: u64) -> Vec<u128> {
        let mut w = SimpleWorld::flat(config(), 8, 64);
        for (n, x, z) in [(1, 40.0, 40.0), (2, 60.0, 50.0), (3, 90.0, 80.0)] {
            stand(&mut w, n, EntityKind::Player, x, z);
        }
        for n in 10..20 {
            let at = 20.0 + n as f64 * 4.0;
            stand(&mut w, n, EntityKind::Zombie, at, 100.0);
            stand(&mut w, n + 10, EntityKind::Cow, at, 30.0);
        }
        w.place_block(BlockPos::new(45, 65, 45), BlockState::water(0));
        let mut hashes = Vec::new();
        for tick in 0..ticks {
            for n in 1..=3 {
                drive_player(&mut w, tick, n);
            }
            if tick % 500 == 0 {
                w.place_block(BlockPos::new(70, 80, 60), BlockState::SAND);
                w.place_block(BlockPos::new(50, 65, 60), BlockState::TNT);
                w.place_block(BlockPos::new(51, 65, 60), BlockState::wire(0));
                w.place_block(BlockPos::new(52, 65, 60), BlockState::SIGNAL_SOURCE);
            }
            w.run_ticks(1);
            if tick % 100 == 99 {
                hashes.push(w.hash());
            }
        }
        let c = w.counters();
        assert!(c.explosions > 0 && c.spawned > 0 && c.removed > 0);
        hashes
    }

    fn drive_player(w: &mut SimpleWorld, tick: u64, n: u64) {
        let mut r = rng(99, Tick(tick), StreamKind::Bot, n);
        // Hold each direction for a second.
        let mut heading = rng(99, Tick(tick / 20), StreamKind::Bot, n + 100);
        w.set_input(
            id(n),
            PlayerInputState {
                move_x: unit_draw(&mut heading) - 0.5,
                move_z: unit_draw(&mut heading) - 0.5,
                jump: unit_draw(&mut r) < 0.1,
                sprint: unit_draw(&mut r) < 0.5,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        let yaw = unit_draw(&mut r) * std::f64::consts::TAU;
        let action = match (unit_draw(&mut r) * 100.0) as u32 {
            0 => PlayerAction::Shoot { yaw, pitch: -0.1 },
            1 => PlayerAction::ThrowPearl { yaw, pitch: -0.3 },
            2..=20 => PlayerAction::Attack(id(10 + tick % 20)),
            _ => return,
        };
        w.set_actions(id(n), vec![action]);
    }

    #[test]
    fn rules_deterministic_10k_ticks() {
        let first = busy_world_hashes(10_000);
        assert_eq!(first.len(), 100);
        assert_eq!(first, busy_world_hashes(10_000));
    }

    #[test]
    fn census_matches_the_counters() {
        let mut w = SimpleWorld::flat(config(), 8, 64);
        for n in 1..=3 {
            stand(&mut w, n, EntityKind::Player, 40.0 + 10.0 * n as f64, 60.0);
        }
        let mut expected = 3;
        for tick in 0..1_500 {
            for n in 1..=3 {
                drive_player(&mut w, tick, n);
            }
            if tick % 100 == 0 {
                w.place_block(BlockPos::new(50, 65, 60), BlockState::TNT);
                blocks::prime_tnt(&mut w, BlockPos::new(50, 65, 60), 30);
            }
            let before = w.counters().removed;
            let spawned = w.counters().spawned;
            w.run_ticks(1);
            expected += w.counters().spawned - spawned;
            expected -= w.counters().removed - before;
            if tick % 100 == 0 {
                expected += 1; // primed between ticks
            }
            assert_eq!(w.entities().count() as u64, expected, "tick {tick}");
        }
    }
}
