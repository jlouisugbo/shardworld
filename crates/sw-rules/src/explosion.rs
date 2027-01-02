use rand_chacha::ChaCha8Rng;
use rand_core::{RngCore, SeedableRng};
use sw_core::{BlockPos, CHUNK_SIZE, ChunkPos, EntityId, LimitsConfig, StreamKind, stream_seed};
use sw_world::{Aabb, BlockState, DVec3, EntityKind};

use crate::blocks::{prime_tnt, set_block_notify};
use crate::combat::apply_damage;
use crate::config::RulesConfig;
use crate::geom::{block_at, center, cube, segment_is_clear, unit_draw};
use crate::links;
use crate::view::{DamageKind, IslandView, NearbyEntity, OutboxEntry};

/// In one island. Keeps a large pile of TNT from stopping the world.
const MAX_EXPLOSIONS_PER_TICK: usize = 8;

/// Rays start on the surface of a cube of this many points per edge.
const RAY_GRID: u32 = 16;

pub struct ExplosionInput {
    pub center: DVec3,
    pub power: f64,
    pub seed: u64,
    pub source: Option<EntityId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntityHit {
    pub id: EntityId,
    pub damage: f64,
    pub knockback: DVec3,
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct ExplosionEffects {
    /// Ascending position, with the old state. Excludes TNT.
    pub destroyed: Vec<(BlockPos, BlockState)>,
    /// TNT blocks to prime with their fuse, ascending position.
    pub primed: Vec<(BlockPos, u32)>,
    /// Ascending id.
    pub entity_hits: Vec<EntityHit>,
}

/// Pure and deterministic. `block` reads the world as it was before this explosion; unreadable
/// blocks count as air. `owned` filters the blocks and entities the caller may affect and never
/// changes the outcome for the others, so the results of disjoint owners add up to the
/// unfiltered result.
pub fn compute_explosion(
    input: &ExplosionInput,
    block: &dyn Fn(BlockPos) -> Option<BlockState>,
    entities: &[NearbyEntity],
    owned: &dyn Fn(ChunkPos) -> bool,
    rules: &RulesConfig,
    limits: &LimitsConfig,
    out: &mut ExplosionEffects,
) {
    out.destroyed.clear();
    out.primed.clear();
    out.entity_hits.clear();

    let mut rng = ChaCha8Rng::seed_from_u64(input.seed);
    for i in 0..RAY_GRID {
        for j in 0..RAY_GRID {
            for k in 0..RAY_GRID {
                if ![i, j, k].iter().any(|&c| c == 0 || c == RAY_GRID - 1) {
                    continue;
                }
                let axis = |c: u32| f64::from(c) / f64::from(RAY_GRID - 1) * 2.0 - 1.0;
                let dir = DVec3::new(axis(i), axis(j), axis(k)).normalized();
                let intensity = input.power * (0.7 + 0.6 * unit_draw(&mut rng));
                cast_ray(
                    input.center,
                    dir * rules.explosion_ray_step,
                    intensity,
                    block,
                    rules,
                    limits,
                    &mut |pos, state| {
                        if owned(pos.chunk()) {
                            out.destroyed.push((pos, state));
                        }
                    },
                );
            }
        }
    }
    out.destroyed.sort_unstable_by_key(|&(pos, _)| pos);
    out.destroyed.dedup_by_key(|&mut (pos, _)| pos);
    out.destroyed.retain(|&(pos, state)| {
        let is_tnt = state == BlockState::TNT;
        if is_tnt {
            out.primed.push((pos, chain_fuse(input.seed, pos, rules)));
        }
        !is_tnt
    });

    let hits = entities
        .iter()
        .filter(|n| owned(ChunkPos::containing(n.pos.x, n.pos.z)))
        .filter_map(|n| entity_hit(input, block, n, rules));
    out.entity_hits.extend(hits);
    out.entity_hits.sort_unstable_by_key(|h| h.id);
}

/// Reports every non-air block the ray breaks.
fn cast_ray(
    center: DVec3,
    step: DVec3,
    mut intensity: f64,
    block: &dyn Fn(BlockPos) -> Option<BlockState>,
    rules: &RulesConfig,
    limits: &LimitsConfig,
    on_break: &mut dyn FnMut(BlockPos, BlockState),
) {
    let mut p = center;
    let mut last = None;
    while intensity > 0.0 && (p - center).length() <= limits.max_explosion_radius {
        let pos = block_at(p);
        let state = block(pos).unwrap_or(BlockState::AIR);
        if !state.is_air() {
            intensity -= (state.info().blast_resistance + 0.3) * rules.explosion_ray_step;
            if intensity > 0.0 && last != Some(pos) {
                on_break(pos, state);
                last = Some(pos);
            }
        }
        p = p + step;
        intensity -= rules.explosion_step_decay;
    }
}

/// Depends only on the event seed and the position, so every side of a seam agrees.
fn chain_fuse(seed: u64, pos: BlockPos, rules: &RulesConfig) -> u32 {
    let seed = seed ^ pos.chunk().morton().0 ^ ((pos.y as u64) << 1);
    let span = u64::from(rules.chain_fuse_max - rules.chain_fuse_min) + 1;
    rules.chain_fuse_min + (ChaCha8Rng::seed_from_u64(seed).next_u64() % span) as u32
}

fn entity_hit(
    input: &ExplosionInput,
    block: &dyn Fn(BlockPos) -> Option<BlockState>,
    n: &NearbyEntity,
    rules: &RulesConfig,
) -> Option<EntityHit> {
    let away = center(n.aabb) - input.center;
    let reach = 2.0 * input.power;
    let dist = away.length() / reach;
    if dist > 1.0 {
        return None;
    }
    // Nothing hurts primed TNT, which is only pushed. A pile of it has thousands of them next to each
    // explosion, too many to trace rays to.
    let seen = match n.kind {
        EntityKind::PrimedTnt => 1.0,
        _ => exposure(input.center, block, n.aabb, rules),
    };
    let impact = (1.0 - dist) * seen;
    let damage = ((impact * impact + impact) / 2.0 * 7.0 * reach + 1.0).floor();
    (damage > 0.0).then(|| EntityHit {
        id: n.id,
        damage,
        knockback: away.normalized() * impact,
    })
}

/// Share of sample points inside `b` that see the explosion center.
fn exposure(
    center: DVec3,
    block: &dyn Fn(BlockPos) -> Option<BlockState>,
    b: Aabb,
    rules: &RulesConfig,
) -> f64 {
    let n = rules.explosion_exposure_samples;
    let at = |min: f64, max: f64, i: u32| min + (max - min) * (f64::from(i) + 0.5) / f64::from(n);
    let is_solid = |p: BlockPos| block(p).is_some_and(|s| s.info().solid);
    let mut exposed = 0_u32;
    for x in 0..n {
        for y in 0..n {
            for z in 0..n {
                let point = DVec3::new(
                    at(b.min.x, b.max.x, x),
                    at(b.min.y, b.max.y, y),
                    at(b.min.z, b.max.z, z),
                );
                exposed += u32::from(segment_is_clear(point, center, is_solid));
            }
        }
    }
    f64::from(exposed) / f64::from(n * n * n)
}

/// Blows up the TNT entities whose fuse ran out, in ascending id order. Those beyond the limit keep
/// their fuse of 0 and are here again in the next tick.
pub(crate) fn resolve_explosions<V: IslandView>(v: &mut V, rules: &RulesConfig) {
    let mut sources = std::mem::take(&mut v.scratch().pending_explosions);
    sources.sort_unstable();
    sources.truncate(MAX_EXPLOSIONS_PER_TICK);
    for source in sources.drain(..) {
        if let Some(e) = links::remove(v, source) {
            let seed = stream_seed(v.world_seed(), v.tick(), StreamKind::Explosion, source.0);
            let input = ExplosionInput {
                center: center(e.aabb(&v.ctx().kinds)),
                power: rules.tnt_power,
                seed,
                source: Some(source),
            };
            explode(v, rules, &input);
        }
    }
    v.scratch().pending_explosions = sources;
}

fn explode<V: IslandView>(v: &mut V, rules: &RulesConfig, input: &ExplosionInput) {
    let mut effects = std::mem::take(&mut v.scratch().explosion);
    let mut nearby = std::mem::take(&mut v.scratch().nearby);
    v.query_entities(&cube(input.center, 2.0 * input.power), &mut nearby);
    nearby.retain(|n| !n.ghost);
    compute_explosion(
        input,
        &|p| v.block(p),
        &nearby,
        &|c| v.is_owned(c),
        rules,
        &v.ctx().cfg.limits,
        &mut effects,
    );
    apply_effects(v, rules, &effects);
    if reaches_foreign_chunk(v, input.center) {
        let mut overlay = effects.destroyed.clone();
        overlay.extend(
            effects
                .primed
                .iter()
                .map(|&(pos, _)| (pos, BlockState::TNT)),
        );
        overlay.sort_unstable_by_key(|&(pos, _)| pos);
        v.push_outbox(OutboxEntry::Explosion {
            center: input.center,
            power: input.power,
            seed: input.seed,
            source: input.source,
            overlay,
        });
    }
    v.counters().explosions += 1;
    v.scratch().explosion = effects;
    v.scratch().nearby = nearby;
}

/// Applies computed effects to the owned side of the world. Used by the side where the
/// explosion happened and by sides replaying it.
pub fn apply_effects<V: IslandView>(v: &mut V, rules: &RulesConfig, effects: &ExplosionEffects) {
    for &(pos, _) in &effects.destroyed {
        set_block_notify(v, pos, BlockState::AIR);
    }
    for &(pos, fuse) in &effects.primed {
        prime_tnt(v, pos, fuse);
    }
    for hit in &effects.entity_hits {
        if let Some(e) = v.entity_mut(hit.id) {
            apply_damage(e, hit.damage, DamageKind::Explosion, hit.knockback, rules);
        }
    }
}

/// Whether the blast sphere touches a chunk inside the world that this view does not own.
fn reaches_foreign_chunk<V: IslandView>(v: &V, center: DVec3) -> bool {
    let radius = v.ctx().cfg.limits.max_explosion_radius;
    let last = v.ctx().cfg.world.size_blocks / CHUNK_SIZE - 1;
    let min = ChunkPos::containing(center.x - radius, center.z - radius);
    let max = ChunkPos::containing(center.x + radius, center.z + radius);
    let gap = |p: f64, min_block: i32| {
        let lo = f64::from(min_block);
        p - p.clamp(lo, lo + f64::from(CHUNK_SIZE))
    };
    (min.x.max(0)..=max.x.min(last)).any(|x| {
        (min.z.max(0)..=max.z.min(last)).any(|z| {
            let c = ChunkPos::new(x, z);
            let nearest = DVec3::new(
                gap(center.x, c.min_block_x()),
                0.0,
                gap(center.z, c.min_block_z()),
            );
            nearest.length() <= radius && !v.is_owned(c)
        })
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use sw_core::ShardId;

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, config, entity, flat, get, id, of_kind, rules, stand};

    /// Hills of mixed blocks with TNT pockets, a pure function of position.
    fn terrain(p: BlockPos) -> Option<BlockState> {
        let surface = 64 + (p.x.rem_euclid(7) + p.z.rem_euclid(5)) / 3;
        let mix = (p.x * 31 + p.y * 17 + p.z * 13).rem_euclid(11);
        Some(match mix {
            _ if p.y > surface => BlockState::AIR,
            0 => BlockState::TNT,
            1..=3 => BlockState::STONE,
            4..=6 => BlockState::SAND,
            _ => BlockState::DIRT,
        })
    }

    fn compute(
        input: &ExplosionInput,
        block: &dyn Fn(BlockPos) -> Option<BlockState>,
        entities: &[NearbyEntity],
        owned: &dyn Fn(ChunkPos) -> bool,
    ) -> ExplosionEffects {
        let cfg = config();
        let rules = RulesConfig::from_validated(&cfg).unwrap();
        let mut out = ExplosionEffects::default();
        compute_explosion(input, block, entities, owned, &rules, &cfg.limits, &mut out);
        out
    }

    fn union(mut a: ExplosionEffects, b: ExplosionEffects) -> ExplosionEffects {
        a.destroyed.extend(b.destroyed);
        a.primed.extend(b.primed);
        a.entity_hits.extend(b.entity_hits);
        a.destroyed.sort_by_key(|&(p, _)| p);
        a.primed.sort_by_key(|&(p, _)| p);
        a.entity_hits.sort_by_key(|h| h.id);
        a
    }

    /// Zombies on a grid around `c`, in descending id order.
    fn crowd(c: DVec3) -> Vec<NearbyEntity> {
        (0..36_u32)
            .rev()
            .map(|i| {
                let pos = c + DVec3::new(
                    f64::from(i % 6) * 3.1 - 8.0,
                    f64::from(i % 3),
                    f64::from(i / 6) * 3.1 - 8.0,
                );
                NearbyEntity {
                    id: EntityId::new(ShardId(0), u64::from(i) + 1).unwrap(),
                    kind: EntityKind::Zombie,
                    pos,
                    aabb: Aabb::from_center_bottom(pos, 0.6, 1.95),
                    health: 20.0,
                    ghost: false,
                }
            })
            .collect()
    }

    fn blast(center: DVec3, power: f64, seed: u64) -> ExplosionInput {
        ExplosionInput {
            center,
            power,
            seed,
            source: None,
        }
    }

    #[test]
    fn same_inputs_same_crater() {
        let c = DVec3::new(32.5, 65.5, 32.5);
        let a = compute(&blast(c, 4.0, 12345), &terrain, &crowd(c), &|_| true);
        let b = compute(&blast(c, 4.0, 12345), &terrain, &crowd(c), &|_| true);
        assert_eq!(a, b);
        assert!(a.destroyed.len() > 50 && !a.primed.is_empty() && !a.entity_hits.is_empty());
        assert!(a.destroyed.is_sorted_by(|x, y| x.0 < y.0));
        assert!(a.destroyed.iter().all(|&(_, s)| s != BlockState::TNT));
        assert!(a.entity_hits.is_sorted_by(|x, y| x.id < y.id));
        let other = compute(&blast(c, 4.0, 54321), &terrain, &[], &|_| true);
        assert_ne!(a.destroyed, other.destroyed);
    }

    #[test]
    fn walls_shield_entities() {
        let c = DVec3::new(0.5, 65.5, 0.5);
        let pos = DVec3::new(4.5, 65.0, 0.5);
        let target = [NearbyEntity {
            pos,
            aabb: Aabb::from_center_bottom(pos, 0.6, 1.95),
            ..crowd(c)[0]
        }];
        let open = |_| Some(BlockState::AIR);
        let wall = |p: BlockPos| {
            Some(if p.x == 2 {
                BlockState::OBSIDIAN
            } else {
                BlockState::AIR
            })
        };
        let exposed = &compute(&blast(c, 4.0, 1), &open, &target, &|_| true).entity_hits[0];
        let shielded = &compute(&blast(c, 4.0, 1), &wall, &target, &|_| true).entity_hits[0];
        assert!(exposed.damage > 10.0);
        assert_eq!((shielded.damage, shielded.knockback), (1.0, DVec3::ZERO));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]
        #[test]
        fn ownership_filter_union_equals_unfiltered(
            x in 0.0f64..64.0,
            y in 62.0f64..70.0,
            z in 0.0f64..64.0,
            power in 1.0f64..8.0,
            seed in any::<u64>(),
            split in -1i32..5,
        ) {
            let c = DVec3::new(x, y, z);
            let input = blast(c, power, seed);
            let mobs = crowd(c);
            let all = compute(&input, &terrain, &mobs, &|_| true);
            let west = compute(&input, &terrain, &mobs, &|c| c.x < split);
            let east = compute(&input, &terrain, &mobs, &|c| c.x >= split);
            prop_assert_eq!(union(west, east), all);
        }
    }

    #[test]
    fn tnt_chain_reaction() {
        let mut w = flat();
        let r = rules(&w);
        for x in 10..13 {
            w.place_block(BlockPos::new(x, 65, 10), BlockState::TNT);
        }
        prime_tnt(&mut w, BlockPos::new(10, 65, 10), 5);
        w.finish_tick();
        w.run_ticks(4);
        assert_eq!(w.counters().explosions, 0);
        assert_eq!(w.block(BlockPos::new(11, 65, 10)), Some(BlockState::TNT));
        w.run_ticks(1);
        assert_eq!(w.counters().explosions, 1);
        let primed = of_kind(&w, EntityKind::PrimedTnt);
        assert_eq!(
            primed.len(),
            2,
            "the exploded TNT is gone, two more are primed"
        );
        for e in primed {
            assert!((r.chain_fuse_min..=r.chain_fuse_max).contains(&e.fuse));
            assert_eq!(w.block(block_at(e.pos)), Some(BlockState::AIR));
        }
        w.run_ticks(u64::from(r.chain_fuse_max) + 1);
        assert_eq!(w.counters().explosions, 3);
        assert!(of_kind(&w, EntityKind::PrimedTnt).is_empty());
    }

    #[test]
    fn explosion_damages_and_knocks_back() {
        let mut w = flat();
        let r = rules(&w);
        let zombie = stand(&mut w, 1, EntityKind::Zombie, 13.5, 10.5);
        w.entity_mut(zombie).unwrap().health = 100.0;
        // Keeps the zombie from despawning without being seen by it.
        stand(&mut w, 2, EntityKind::Player, 13.5, 35.0);
        let mut tnt = entity(&w, 3, EntityKind::PrimedTnt, DVec3::new(10.5, GROUND, 10.5));
        tnt.fuse = 1;
        tnt.on_ground = true;
        w.add_entity(tnt.clone());
        w.run_ticks(1);
        // Open ground: exposure is 1, so the damage follows from the distance alone.
        let from = center(tnt.aabb(&w.ctx.kinds));
        let e = get(&w, zombie);
        let to = center(e.aabb(&w.ctx.kinds));
        let impact = 1.0 - (to - from).length() / (2.0 * r.tnt_power);
        let damage = ((impact * impact + impact) / 2.0 * 7.0 * 2.0 * r.tnt_power + 1.0).floor();
        assert_eq!(e.health, 100.0 - damage);
        // The blast is resolved after movement, so the push is still untouched by drag.
        let push = (to - from).normalized() * impact;
        assert!((e.vel - push).length() < 1e-9 && push.x > 0.3);
        w.run_ticks(3);
        assert!(get(&w, zombie).pos.x > 13.5);
    }

    #[test]
    fn blast_far_from_owned_border_sends_no_event() {
        let mut w = flat();
        let mut tnt = entity(&w, 1, EntityKind::PrimedTnt, DVec3::new(64.5, GROUND, 64.5));
        tnt.fuse = 1;
        w.add_entity(tnt);
        w.run_ticks(1);
        assert!(w.outbox().is_empty());

        // Corner of the world: chunks beyond the border are nobody's.
        let mut tnt = entity(&w, 2, EntityKind::PrimedTnt, DVec3::new(2.5, GROUND, 2.5));
        tnt.fuse = 1;
        w.add_entity(tnt);
        w.run_ticks(1);
        assert!(w.outbox().is_empty());
    }

    /// Open ground of soft blocks with TNT in it and on it.
    fn minefield(p: BlockPos) -> Option<BlockState> {
        let mix = (p.x * 31 + p.y * 17 + p.z * 13).rem_euclid(11);
        Some(match (p.y, mix) {
            (..=65, 0) => BlockState::TNT,
            (..=64, 1..=5) => BlockState::SAND,
            (..=64, _) => BlockState::DIRT,
            _ => BlockState::AIR,
        })
    }

    #[test]
    fn overlay_replay_matches() {
        // The seam is the chunk border at x = 112, 3.5 blocks east of the center.
        let is_west = |c: ChunkPos| c.x < 7;
        let mut w = SimpleWorld::flat(config(), 9, 64);
        for x in 96..128 {
            for z in 0..24 {
                for y in 58..68 {
                    let pos = BlockPos::new(x, y, z);
                    w.set_block(pos, minefield(pos).unwrap());
                }
            }
        }
        let center = DVec3::new(108.5, 65.5, 10.5);
        let input = blast(center, 4.0, 777);
        let mobs = crowd(center);
        let full = compute(&input, &|p| w.block(p), &mobs, &|_| true);
        let west = compute(&input, &|p| w.block(p), &mobs, &is_west);
        assert!(!west.primed.is_empty());

        let mut overlay = west.destroyed.clone();
        overlay.extend(west.primed.iter().map(|&(p, _)| (p, BlockState::TNT)));
        let rules = rules(&w);
        apply_effects(&mut w, &rules, &west);
        let replay = |block: &dyn Fn(BlockPos) -> Option<BlockState>| {
            compute(&input, block, &mobs, &|c| !is_west(c))
        };
        let east = replay(&|p| {
            let old = overlay.iter().find(|&&(q, _)| q == p).map(|&(_, s)| s);
            old.or_else(|| w.block(p))
        });
        assert!(!east.destroyed.is_empty() && !east.primed.is_empty());
        assert_ne!(east, replay(&|p| w.block(p)), "the overlay matters");
        assert_eq!(union(west, east), full);
    }

    #[test]
    fn event_at_a_seam_carries_every_removed_block() {
        let mut w = flat();
        w.mark_unreadable(ChunkPos::new(2, 0));
        w.place_block(BlockPos::new(29, 65, 8), BlockState::TNT);
        w.place_block(BlockPos::new(27, 65, 8), BlockState::SAND);
        let mut tnt = entity(&w, 1, EntityKind::PrimedTnt, DVec3::new(28.5, GROUND, 8.5));
        tnt.fuse = 1;
        tnt.on_ground = true;
        w.add_entity(tnt);
        w.run_ticks(1);
        let [
            OutboxEntry::Explosion {
                overlay,
                source,
                power,
                ..
            },
        ] = w.outbox()
        else {
            panic!("expected one explosion event, got {:?}", w.outbox());
        };
        assert_eq!((*source, *power), (Some(id(1)), 4.0));
        assert!(overlay.is_sorted_by(|a, b| a.0 < b.0));
        assert!(overlay.contains(&(BlockPos::new(29, 65, 8), BlockState::TNT)));
        assert!(overlay.contains(&(BlockPos::new(27, 65, 8), BlockState::SAND)));
    }
}
