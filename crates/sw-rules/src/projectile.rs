use sw_core::{BlockPos, EntityId};
use sw_world::{Aabb, DVec3, Entity, EntityKind};

use crate::combat::{UNASSIGNED, apply_damage, eye_pos, hit};
use crate::config::RulesConfig;
use crate::geom::block_at;
use crate::links;
use crate::physics;
use crate::view::{DamageKind, IntentCause, IslandView, NearbyEntity, OutboxEntry};

/// Sampling distance of the block ray, in blocks (P2 spec constant).
const BLOCK_RAY_STEP: f64 = 0.1;
/// Margin around the flight segment when collecting candidate targets (P2 spec constant).
const TARGET_MARGIN: f64 = 0.3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitTarget {
    Entity(EntityId),
    Block,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ProjectileHit {
    projectile: EntityId,
    target: HitTarget,
}

/// Queues an arrow or pearl leaving the shooter's eye.
pub(crate) fn launch<V: IslandView>(v: &mut V, shooter: &Entity, kind: EntityKind, vel: DVec3) {
    let kinds = &v.ctx().kinds;
    let mut e = Entity::new(UNASSIGNED, kind, eye_pos(shooter, kinds), kinds);
    e.vel = vel;
    e.owner = Some(shooter.id);
    e.yaw = shooter.yaw;
    e.pitch = shooter.pitch;
    v.spawn(e);
}

/// One flight step. A hit moves the projectile to the hit point and queues the hit; its
/// velocity is kept until the hit is resolved because damage depends on it.
pub(crate) fn tick<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity) {
    let is_stuck = e.kind == EntityKind::Arrow && e.vel == DVec3::ZERO;
    if is_stuck {
        return;
    }
    let target = if let Some((pos, target)) = first_hit(v, rules, e) {
        e.pos = pos;
        target
    } else {
        let flight = e.vel;
        // Gravity bends the path a little below the ray, so movement can still find a block.
        if !physics::tick(v, rules, e) {
            return;
        }
        e.vel = flight;
        HitTarget::Block
    };
    v.scratch().projectile_hits.push(ProjectileHit {
        projectile: e.id,
        target,
    });
}

/// Earliest hit on the segment `pos → pos + vel`, with the point where the projectile stops.
fn first_hit<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    e: &Entity,
) -> Option<(DVec3, HitTarget)> {
    let len = e.vel.length();
    let dir = e.vel.normalized();
    let mut nearby = std::mem::take(&mut v.scratch().nearby);
    let segment = Aabb::new(e.pos, e.pos).union(Aabb::new(e.pos + e.vel, e.pos + e.vel));
    v.query_entities(&segment.expand(TARGET_MARGIN), &mut nearby);
    let spared = e.owner.filter(|_| e.age < rules.arrow_owner_grace_ticks);
    let entity = first_entity(&nearby, e, spared, dir, len);
    v.scratch().nearby = nearby;
    let is_solid = |p: BlockPos| v.block(p).is_some_and(|s| s.info().solid);
    let block = first_block(e.pos, dir, len, is_solid);
    match (entity, block) {
        (Some((dist, id)), block) if block.is_none_or(|b| dist <= b.hit) => {
            Some((e.pos + dir * dist, HitTarget::Entity(id)))
        }
        (_, Some(b)) => Some((e.pos + dir * b.last_free, HitTarget::Block)),
        (_, None) => None,
    }
}

/// Nearest target by (distance, id). Items, other projectiles, primed TNT and falling blocks do not
/// stop a projectile. `nearby` is in ascending id order.
fn first_entity(
    nearby: &[NearbyEntity],
    e: &Entity,
    spared: Option<EntityId>,
    dir: DVec3,
    len: f64,
) -> Option<(f64, EntityId)> {
    let mut best: Option<(f64, EntityId)> = None;
    for n in nearby {
        let is_target =
            n.kind.is_mob() || matches!(n.kind, EntityKind::Player | EntityKind::Minecart);
        if !is_target || Some(n.id) == spared {
            continue;
        }
        if let Some(dist) = ray_entry(e.pos, dir, n.aabb)
            && dist <= len
            && best.is_none_or(|(b, _)| dist < b)
        {
            best = Some((dist, n.id));
        }
    }
    best
}

#[derive(Clone, Copy)]
struct BlockHit {
    /// Distance of the first sample inside a solid block.
    hit: f64,
    /// Distance of the sample before it.
    last_free: f64,
}

fn first_block(
    from: DVec3,
    dir: DVec3,
    len: f64,
    is_solid: impl Fn(BlockPos) -> bool,
) -> Option<BlockHit> {
    let mut last_free = 0.0;
    for i in 1..=(len / BLOCK_RAY_STEP).ceil() as u32 {
        let dist = (f64::from(i) * BLOCK_RAY_STEP).min(len);
        if is_solid(block_at(from + dir * dist)) {
            return Some(BlockHit {
                hit: dist,
                last_free,
            });
        }
        last_free = dist;
    }
    None
}

/// Slab test: distance along the unit vector `dir` at which the ray enters `b`, 0 if it
/// starts inside.
fn ray_entry(from: DVec3, dir: DVec3, b: Aabb) -> Option<f64> {
    let mut enter = 0.0_f64;
    let mut exit = f64::INFINITY;
    for (o, d, min, max) in [
        (from.x, dir.x, b.min.x, b.max.x),
        (from.y, dir.y, b.min.y, b.max.y),
        (from.z, dir.z, b.min.z, b.max.z),
    ] {
        if d == 0.0 {
            if o < min || o > max {
                return None;
            }
            continue;
        }
        let (a, b) = ((min - o) / d, (max - o) / d);
        enter = enter.max(a.min(b));
        exit = exit.min(a.max(b));
    }
    (enter <= exit).then_some(enter)
}

pub(crate) fn resolve_hits<V: IslandView>(v: &mut V, rules: &RulesConfig) {
    let mut hits = std::mem::take(&mut v.scratch().projectile_hits);
    hits.sort_unstable_by_key(|h| h.projectile);
    for h in hits.drain(..) {
        let Some(p) = v.entity_mut(h.projectile) else {
            continue;
        };
        match (p.kind, h.target) {
            (EntityKind::Pearl, _) => {
                let (dest, owner) = (p.pos, p.owner);
                links::remove(v, h.projectile);
                land_pearl(v, rules, dest, owner);
            }
            (_, HitTarget::Block) => p.vel = DVec3::ZERO,
            (_, HitTarget::Entity(target)) => {
                let (speed, owner) = (p.vel.length(), p.owner);
                links::remove(v, h.projectile);
                // The epsilon keeps rounding in `length` from adding a point of damage.
                let damage = (speed * rules.arrow_damage_factor - 1e-9).ceil();
                hit(
                    v,
                    rules,
                    target,
                    damage,
                    DamageKind::Projectile,
                    DVec3::ZERO,
                    owner,
                );
            }
        }
    }
    v.scratch().projectile_hits = hits;
}

fn land_pearl<V: IslandView>(v: &mut V, rules: &RulesConfig, dest: DVec3, owner: Option<EntityId>) {
    let Some(owner) = owner else {
        v.counters().intent_dropped += 1;
        return;
    };
    if v.entity(owner).is_some_and(|e| e.health > 0.0)
        && let Some(mut e) = v.take_entity(owner)
    {
        links::dismount(v, &mut e);
        e.pos = dest;
        e.vel = DVec3::ZERO;
        e.fall_distance = 0.0;
        apply_damage(
            &mut e,
            rules.pearl_damage,
            DamageKind::Pearl,
            DVec3::ZERO,
            rules,
        );
        v.put_entity(e);
        return;
    }
    v.push_outbox(OutboxEntry::Teleport {
        target: owner,
        dest,
        damage: rules.pearl_damage,
        cause: IntentCause::Teleport,
    });
}

#[cfg(test)]
mod tests {
    use sw_world::{BlockState, PlayerAction};

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, entity, flat, get, id, of_kind, rules, stand};

    fn arrow(w: &SimpleWorld, n: u64, pos: DVec3, vel: DVec3) -> Entity {
        let mut e = entity(w, n, EntityKind::Arrow, pos);
        e.vel = vel;
        e
    }

    #[test]
    fn arrow_hits_mob() {
        let mut w = flat();
        let r = rules(&w);
        let zombie = stand(&mut w, 1, EntityKind::Zombie, 20.0, 10.0);
        // Keeps the zombie from despawning without being seen by it.
        stand(&mut w, 2, EntityKind::Player, 20.0, 35.0);
        let east = DVec3::new(r.arrow_speed, 0.0, 0.0);
        w.add_entity(arrow(&w, 3, DVec3::new(10.0, 66.5, 10.0), east));
        let expected = (r.arrow_speed * r.arrow_damage_factor).ceil();
        for t in 1..=4 {
            assert_eq!(get(&w, zombie).health, 20.0, "before tick {t}");
            w.run_ticks(1);
        }
        assert_eq!(get(&w, zombie).health, 20.0 - expected);
        assert!(w.entity(id(3)).is_none());
    }

    #[test]
    fn nearest_target_wins_and_blocks_shield() {
        let mut w = flat();
        let near = stand(&mut w, 5, EntityKind::Cow, 12.0, 10.0);
        let far = stand(&mut w, 4, EntityKind::Cow, 13.0, 10.0);
        let east = DVec3::new(3.0, 0.0, 0.0);
        w.add_entity(arrow(&w, 6, DVec3::new(10.5, 65.8, 10.0), east));
        w.run_ticks(1);
        assert_eq!(get(&w, near).health, 4.0);
        assert_eq!(get(&w, far).health, 10.0);

        let shielded = stand(&mut w, 7, EntityKind::Cow, 32.5, 30.5);
        w.place_block(BlockPos::new(31, 65, 30), BlockState::STONE);
        w.add_entity(arrow(&w, 8, DVec3::new(30.0, 65.8, 30.5), east));
        w.run_ticks(1);
        assert_eq!(get(&w, shielded).health, 10.0);
        let stuck = get(&w, id(8));
        assert_eq!(stuck.vel, DVec3::ZERO);
        assert!(stuck.pos.x < 31.0 && stuck.pos.x > 30.85);
    }

    #[test]
    fn stuck_arrow_stays_until_its_lifetime_ends() {
        let mut w = flat();
        let r = rules(&w);
        let down = DVec3::new(0.5, -1.0, 0.0);
        w.add_entity(arrow(&w, 1, DVec3::new(10.0, 66.0, 10.0), down));
        w.run_ticks(3);
        let pos = get(&w, id(1)).pos;
        w.run_ticks(r.arrow_stuck_lifetime - 3);
        assert_eq!(get(&w, id(1)).pos, pos);
        w.run_ticks(1);
        assert!(w.entity(id(1)).is_none());
    }

    #[test]
    fn owner_is_spared_during_the_grace_period_only() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        let mut e = arrow(
            &w,
            2,
            DVec3::new(9.0, 66.0, 10.0),
            DVec3::new(1.5, 0.0, 0.0),
        );
        e.owner = Some(p);
        w.add_entity(e.clone());
        w.run_ticks(1);
        assert_eq!(get(&w, p).health, 20.0);
        e.id = id(3);
        e.age = r.arrow_owner_grace_ticks;
        w.add_entity(e);
        w.run_ticks(1);
        assert_eq!(get(&w, p).health, 17.0);
    }

    #[test]
    fn slab_test_reports_distance() {
        let b = Aabb::new(DVec3::new(2.0, -1.0, -1.0), DVec3::new(3.0, 1.0, 1.0));
        let x = DVec3::new(1.0, 0.0, 0.0);
        assert_eq!(ray_entry(DVec3::ZERO, x, b), Some(2.0));
        assert_eq!(ray_entry(DVec3::new(2.5, 0.0, 0.0), x, b), Some(0.0));
        assert_eq!(ray_entry(DVec3::new(4.0, 0.0, 0.0), x, b), None);
        assert_eq!(ray_entry(DVec3::new(0.0, 2.0, 0.0), x, b), None);
    }

    #[test]
    fn pearl_teleports_owner() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        w.set_actions(
            p,
            vec![PlayerAction::ThrowPearl {
                yaw: 0.0,
                pitch: -0.5,
            }],
        );
        w.run_ticks(1);
        let pearl = of_kind(&w, EntityKind::Pearl)[0].id;
        assert_eq!(get(&w, p).cooldowns.pearl, r.pearl_cooldown);
        let mut last = get(&w, pearl).clone();
        for _ in 0..200 {
            w.run_ticks(1);
            let Some(e) = w.entity(pearl) else {
                break;
            };
            assert_eq!(get(&w, p).pos, DVec3::new(10.0, GROUND, 10.0));
            last = e.clone();
        }
        assert!(w.entity(pearl).is_none(), "the pearl landed");
        // The landing spot lies on the pearl's last flight segment, just above the ground.
        let e = get(&w, p);
        let t = (e.pos.y - last.pos.y) / last.vel.y;
        assert!((0.0..=1.0).contains(&t));
        assert!((e.pos.x - 10.0).abs() < 1e-9);
        assert!((e.pos.z - (last.pos.z + last.vel.z * t)).abs() < 1e-9);
        assert!(e.pos.y >= GROUND && e.pos.y < GROUND + BLOCK_RAY_STEP);
        assert!(e.pos.z > 20.0);
        assert_eq!(e.vel, DVec3::ZERO);
        assert_eq!(e.fall_distance, 0.0);
        assert_eq!(e.health, 20.0 - r.pearl_damage);
    }

    #[test]
    fn pearl_without_reachable_owner_is_dropped_and_counted() {
        let mut w = flat();
        let mut e = entity(&w, 2, EntityKind::Pearl, DVec3::new(10.0, 65.5, 10.0));
        e.vel = DVec3::new(0.0, -1.0, 0.0);
        e.owner = Some(id(99));
        w.add_entity(e);
        w.run_ticks(2);
        assert!(w.entity(id(2)).is_none());
        assert_eq!(w.counters().intent_dropped, 1);
        assert!(w.outbox().is_empty());
    }
}
