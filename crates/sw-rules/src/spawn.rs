use sw_core::{BlockPos, ChunkPos, EntityId, StreamKind, WorldRng, rng};
use sw_world::{Aabb, BlockState, DVec3, Entity, EntityKind};

use crate::ai::nearest_player;
use crate::combat::UNASSIGNED;
use crate::config::RulesConfig;
use crate::geom::{block_floor_center, range_draw, unit_draw};
use crate::view::IslandView;

/// The two populations with their own cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MobGroup {
    Hostile,
    Passive,
}

impl MobGroup {
    fn of(kind: EntityKind) -> Option<Self> {
        match kind {
            EntityKind::Zombie | EntityKind::Skeleton => Some(Self::Hostile),
            EntityKind::Cow | EntityKind::Sheep => Some(Self::Passive),
            EntityKind::Player
            | EntityKind::Item
            | EntityKind::Arrow
            | EntityKind::Pearl
            | EntityKind::PrimedTnt
            | EntityKind::Minecart
            | EntityKind::FallingBlock => None,
        }
    }

    fn kinds(self) -> [EntityKind; 2] {
        match self {
            Self::Hostile => [EntityKind::Zombie, EntityKind::Skeleton],
            Self::Passive => [EntityKind::Cow, EntityKind::Sheep],
        }
    }
}

/// A mob spawned this tick, which queries cannot see yet.
#[derive(Clone, Copy)]
pub(crate) struct QueuedMob {
    group: MobGroup,
    chunk: ChunkPos,
}

/// The square of chunks around a player that its mob caps apply to.
#[derive(Clone, Copy)]
struct SpawnArea {
    center: ChunkPos,
    radius: i32,
}

impl SpawnArea {
    fn contains(self, chunk: ChunkPos) -> bool {
        self.center.chebyshev(chunk) <= self.radius
    }

    fn bounds(self) -> Aabb {
        let min = self.center.offset(-self.radius, -self.radius);
        let end = self.center.offset(self.radius + 1, self.radius + 1);
        Aabb::new(
            DVec3::new(
                f64::from(min.min_block_x()),
                f64::NEG_INFINITY,
                f64::from(min.min_block_z()),
            ),
            DVec3::new(
                f64::from(end.min_block_x()),
                f64::INFINITY,
                f64::from(end.min_block_z()),
            ),
        )
    }
}

pub(crate) fn run<V: IslandView>(v: &mut V, rules: &RulesConfig) {
    if !v.tick().is_multiple_of(rules.spawn_interval_ticks) {
        return;
    }
    let spawns_passives = v.tick().is_multiple_of(rules.passive_spawn_interval_ticks);
    let mut ids = std::mem::take(&mut v.scratch().ids);
    v.tickable_entities(&mut ids);
    for &id in &ids {
        let Some(pos) = v
            .entity(id)
            .filter(|e| e.kind == EntityKind::Player)
            .map(|e| e.pos)
        else {
            continue;
        };
        let mut r = rng(v.world_seed(), v.tick(), StreamKind::Spawner, id.0);
        spawn_group(v, rules, pos, MobGroup::Hostile, &mut r);
        if spawns_passives {
            spawn_group(v, rules, pos, MobGroup::Passive, &mut r);
        }
    }
    v.scratch().ids = ids;
}

fn spawn_group<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    player: DVec3,
    group: MobGroup,
    r: &mut WorldRng,
) {
    let cap = match group {
        MobGroup::Hostile => v.ctx().cfg.content.hostile_mob_cap,
        MobGroup::Passive => v.ctx().cfg.content.passive_mob_cap,
    } as usize;
    let area = SpawnArea {
        center: ChunkPos::containing(player.x, player.z),
        radius: rules.spawn_area_radius_chunks,
    };
    let mut count = count_group(v, area, group);
    for _ in 0..rules.spawn_attempts_per_player {
        if count >= cap {
            return;
        }
        if let Some(feet) = pick_spot(v, rules, player, area, group, r) {
            let kind = group.kinds()[usize::from(unit_draw(r) >= 0.5)];
            let mob = Entity::new(UNASSIGNED, kind, block_floor_center(feet), &v.ctx().kinds);
            v.spawn(mob);
            let chunk = feet.chunk();
            v.scratch().queued_mobs.push(QueuedMob { group, chunk });
            count += 1;
        }
    }
}

/// Mobs of the group in the area: owned, ghosts (their owner spawns for the same area, so both
/// sides of a seam must count them) and those queued this tick.
fn count_group<V: IslandView>(v: &mut V, area: SpawnArea, group: MobGroup) -> usize {
    let mut nearby = std::mem::take(&mut v.scratch().nearby);
    v.query_entities(&area.bounds(), &mut nearby);
    let present = nearby
        .iter()
        .filter(|n| MobGroup::of(n.kind) == Some(group))
        .filter(|n| area.contains(ChunkPos::containing(n.pos.x, n.pos.z)))
        .count();
    v.scratch().nearby = nearby;
    let queued = v
        .scratch()
        .queued_mobs
        .iter()
        .filter(|m| m.group == group && area.contains(m.chunk))
        .count();
    present + queued
}

/// One spawn attempt: a random column of the area, if it is owned and suitable.
fn pick_spot<V: IslandView>(
    v: &V,
    rules: &RulesConfig,
    player: DVec3,
    area: SpawnArea,
    group: MobGroup,
    r: &mut WorldRng,
) -> Option<BlockPos> {
    let dx = range_draw(r, -area.radius, area.radius);
    let dz = range_draw(r, -area.radius, area.radius);
    let chunk = area.center.offset(dx, dz);
    if !v.is_owned(chunk) {
        return None;
    }
    let x = chunk.min_block_x() + range_draw(r, 0, 15);
    let z = chunk.min_block_z() + range_draw(r, 0, 15);
    let feet = BlockPos::new(x, v.height_at(x, z)?, z);
    let dist = (block_floor_center(feet) - player).length();
    if !(rules.spawn_min_distance..=rules.spawn_max_distance).contains(&dist) {
        return None;
    }
    let ground = v.block(BlockPos::new(x, feet.y - 1, z))?;
    let is_ground_ok = match group {
        MobGroup::Hostile => ground.info().solid,
        MobGroup::Passive => ground == BlockState::GRASS_BLOCK,
    };
    let is_clear = v.block(feet)?.is_air() && v.block(BlockPos::new(x, feet.y + 1, z))?.is_air();
    (is_ground_ok && is_clear).then_some(feet)
}

/// Hostile mobs vanish far from every player, and at random at medium distance.
pub(crate) fn should_despawn_hostile<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    id: EntityId,
    pos: DVec3,
) -> bool {
    match nearest_player(v, pos, rules.despawn_far) {
        None => true,
        Some((_, dist)) if dist > rules.despawn_random_min => {
            let mut r = rng(v.world_seed(), v.tick(), StreamKind::Entity, id.0);
            unit_draw(&mut r) < rules.despawn_random_chance
        }
        Some(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sw_core::{ShardId, Tick};
    use sw_world::Equipment;

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, config, config_with, of_kind, override_rules, rules, stand};
    use crate::view::Ghost;

    fn hostiles(w: &SimpleWorld) -> usize {
        w.entities().filter(|e| e.kind.is_hostile()).count()
    }

    /// Four idle players far apart on a flat 64×64-chunk world. Returns after checking the
    /// hostile population on every tick of `settled`.
    fn check_population(cap: u32, settled: std::ops::Range<u64>) {
        let cfg = config_with(|c| c.content.hostile_mob_cap = cap);
        let mut w = SimpleWorld::flat(cfg, 64, 64);
        for (n, x, z) in [
            (1, 256.0, 256.0),
            (2, 768.0, 256.0),
            (3, 256.0, 768.0),
            (4, 768.0, 768.0),
        ] {
            stand(&mut w, n, EntityKind::Player, x, z);
        }
        w.run_ticks(settled.start);
        let full = f64::from(cap) * 4.0;
        for tick in settled {
            w.run_ticks(1);
            let count = hostiles(&w) as f64;
            assert!(
                (0.7 * full..=1.05 * full).contains(&count),
                "{count} hostiles at tick {tick}, cap total {full}"
            );
        }
        assert!(w.counters().removed > 0, "mobs also despawn");
    }

    #[test]
    fn population_stabilizes_near_cap() {
        check_population(5, 1_000..2_000);
    }

    #[test]
    #[ignore = "10 simulated minutes; run in release"]
    fn population_stabilizes_near_cap_full() {
        check_population(20, 10_000..12_000);
    }

    fn zombie_ghost(n: u64, x: f64) -> Ghost {
        Ghost {
            id: EntityId::new(ShardId(1), n).unwrap(),
            kind: EntityKind::Zombie,
            pos: DVec3::new(x, GROUND, 64.0),
            vel: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            health: 20.0,
            equipment: Equipment::default(),
            tick: Tick::ZERO,
            owner: ShardId(1),
        }
    }

    #[test]
    fn ghost_counts_toward_cap() {
        for (ghosts, expected) in [(0, 3), (2, 1), (3, 0)] {
            let cfg = config_with(|c| c.content.hostile_mob_cap = 3);
            let mut w = SimpleWorld::flat(cfg, 8, 64);
            override_rules(&mut w, |r| r.despawn_random_chance = 0.0);
            stand(&mut w, 1, EntityKind::Player, 64.0, 64.0);
            for n in 0..ghosts {
                w.add_ghost(zombie_ghost(n, 100.0 + n as f64));
            }
            w.run_ticks(100);
            assert_eq!(w.counters().spawned, expected, "{ghosts} ghosts");
        }
    }

    #[test]
    fn players_sharing_an_area_share_the_cap() {
        let cfg = config_with(|c| c.content.hostile_mob_cap = 3);
        let mut w = SimpleWorld::flat(cfg, 8, 64);
        for n in 1..=4 {
            stand(&mut w, n, EntityKind::Player, 60.0 + n as f64, 64.0);
        }
        override_rules(&mut w, |r| r.despawn_random_chance = 0.0);
        w.run_ticks(1);
        assert!(hostiles(&w) <= 3, "{} spawned in one tick", hostiles(&w));
        w.run_ticks(100);
        assert_eq!(w.counters().spawned, 3);
    }

    #[test]
    fn spawns_keep_their_distance_and_use_both_kinds() {
        let mut w = SimpleWorld::flat(config(), 16, 64);
        let r = rules(&w);
        stand(&mut w, 1, EntityKind::Player, 128.0, 128.0);
        let mut kinds = BTreeSet::new();
        for _ in 0..200 {
            w.run_ticks(1);
            for e in w.entities().filter(|e| e.kind.is_hostile() && e.age == 0) {
                let dist = (e.pos - DVec3::new(128.0, GROUND, 128.0)).length();
                assert!((r.spawn_min_distance..=r.spawn_max_distance).contains(&dist));
                assert_eq!(e.pos.y, GROUND);
                kinds.insert(e.kind);
            }
        }
        assert_eq!(kinds.len(), 2);
    }

    #[test]
    fn passives_need_grass() {
        let mut w = SimpleWorld::flat(config_with(|c| c.content.hostile_mob_cap = 0), 8, 64);
        stand(&mut w, 1, EntityKind::Player, 64.0, 64.0);
        w.run_ticks(1000);
        assert_eq!(w.counters().spawned, 0);
        for x in 0..128 {
            for z in 0..128 {
                w.set_block(BlockPos::new(x, 64, z), BlockState::GRASS_BLOCK);
            }
        }
        w.run_ticks(16_000);
        let cap = w.ctx.cfg.content.passive_mob_cap as usize;
        let count = of_kind(&w, EntityKind::Cow).len() + of_kind(&w, EntityKind::Sheep).len();
        assert_eq!(count, cap);
    }

    #[test]
    fn hostiles_despawn_far_from_players() {
        let mut w = SimpleWorld::flat(config_with(|c| c.content.hostile_mob_cap = 0), 16, 64);
        stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        stand(&mut w, 2, EntityKind::Zombie, 200.0, 10.0);
        let near = stand(&mut w, 3, EntityKind::Zombie, 40.0, 10.0);
        stand(&mut w, 4, EntityKind::Cow, 200.0, 12.0);
        w.run_ticks(1);
        assert_eq!(hostiles(&w), 1);
        w.run_ticks(2000);
        assert!(w.entity(near).is_some(), "within the random despawn range");
        assert_eq!(of_kind(&w, EntityKind::Cow).len(), 1);
    }
}
