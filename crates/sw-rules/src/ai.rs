use std::cmp::Reverse;
use std::collections::BinaryHeap;

use sw_core::{BlockPos, EntityId, LookupMap, LookupSet, StreamKind, rng};
use sw_world::{DVec3, Entity, EntityKind, Goal};

use crate::combat::{PendingAttack, eye_pos, target_box};
use crate::config::RulesConfig;
use crate::geom::{
    block_at, block_floor_center, center, cube, horizontal_neighbors, range_draw, segment_is_clear,
    unit_draw,
};
use crate::projectile::launch;
use crate::view::IslandView;

/// A waypoint counts as reached within this horizontal distance (P2 spec constant).
const WAYPOINT_RADIUS: f64 = 0.35;
/// A path is recomputed when its end is farther than this from the goal (P2 spec constant).
const PATH_GOAL_TOLERANCE: i32 = 2;

pub(crate) fn tick<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity) {
    let is_scheduled = (v.tick().0 + e.id.counter()).is_multiple_of(rules.ai_inactive_interval);
    if !is_scheduled && nearest_player(v, e.pos, rules.activation_range).is_none() {
        return;
    }
    if follow_leash(v, rules, e) {
        return;
    }
    match e.kind {
        EntityKind::Zombie | EntityKind::Skeleton => tick_hostile(v, rules, e),
        EntityKind::Cow | EntityKind::Sheep => tick_passive(v, rules, e),
        EntityKind::Player
        | EntityKind::Item
        | EntityKind::Arrow
        | EntityKind::Pearl
        | EntityKind::PrimedTnt
        | EntityKind::Minecart
        | EntityKind::FallingBlock => {}
    }
}

/// Closest living player, owned or ghost, within `range`. Ties go to the lower id.
pub(crate) fn nearest_player<V: IslandView>(
    v: &mut V,
    pos: DVec3,
    range: f64,
) -> Option<(EntityId, f64)> {
    let mut nearby = std::mem::take(&mut v.scratch().nearby);
    v.query_entities(&cube(pos, range), &mut nearby);
    let mut best: Option<(EntityId, f64)> = None;
    for n in &nearby {
        let dist = (n.pos - pos).length();
        if n.kind == EntityKind::Player
            && n.health > 0.0
            && dist <= range
            && best.is_none_or(|(_, b)| dist < b)
        {
            best = Some((n.id, dist));
        }
    }
    v.scratch().nearby = nearby;
    best
}

fn position_of<V: IslandView>(v: &V, id: EntityId) -> Option<DVec3> {
    v.entity(id)
        .map(|e| e.pos)
        .or_else(|| v.ghost(id).map(|g| g.pos))
}

fn is_alive<V: IslandView>(v: &V, id: EntityId) -> bool {
    v.entity(id)
        .map(|e| e.health)
        .or_else(|| v.ghost(id).map(|g| g.health))
        .is_some_and(|health| health > 0.0)
}

fn steer(e: &mut Entity, dir: DVec3, speed: f64) {
    let dir = DVec3::new(dir.x, 0.0, dir.z).normalized();
    e.vel.x = dir.x * speed;
    e.vel.z = dir.z * speed;
}

/// Returns whether the leash is taut and overrides the mob's own goals.
fn follow_leash<V: IslandView>(v: &V, rules: &RulesConfig, e: &mut Entity) -> bool {
    let Some(holder) = e.leash_holder.and_then(|h| position_of(v, h)) else {
        return false;
    };
    let away = holder - e.pos;
    let dist = away.length();
    let speed = rules.mob_speed(e.kind);
    if dist > rules.leash_max_distance {
        steer(e, away, 2.0 * speed);
    } else if dist > rules.leash_follow_distance {
        steer(e, away, speed);
    } else {
        return false;
    }
    true
}

fn tick_hostile<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity) {
    let is_due = (v.tick().0 + e.id.counter()).is_multiple_of(rules.retarget_interval);
    if is_due || !e.ai.target.is_some_and(|t| is_alive(v, t)) {
        e.ai.target = nearest_player(v, e.pos, rules.hostile_sight).map(|(id, _)| id);
    }
    let Some((target, target_pos, target_center)) =
        e.ai.target
            .and_then(|t| Some((t, position_of(v, t)?, center(target_box(v, t)?))))
    else {
        e.ai.goal = Goal::Idle;
        e.ai.path.clear();
        return;
    };
    e.ai.goal = Goal::Chase;
    let dist = (target_center - center(e.aabb(&v.ctx().kinds))).length();
    if e.kind == EntityKind::Skeleton {
        if dist <= rules.skeleton_shoot_range && e.cooldowns.bow == 0 {
            shoot_at(v, rules, e, target_center);
        }
        if dist <= rules.skeleton_keep_distance {
            e.ai.path.clear();
            return;
        }
    } else if dist <= rules.zombie_attack_range && e.cooldowns.melee == 0 {
        v.scratch().pending_attacks.push(PendingAttack {
            attacker: e.id,
            target,
        });
        e.cooldowns.melee = rules.mob_attack_cooldown;
    }
    chase(v, rules, e, block_at(target_pos));
}

/// Shoots if the line of sight is clear. Unreadable blocks hide the target.
fn shoot_at<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity, target: DVec3) {
    let eye = eye_pos(e, &v.ctx().kinds);
    let hides = |p: BlockPos| v.block(p).is_none_or(|s| s.info().solid);
    if segment_is_clear(eye, target, hides) {
        let vel = (target - eye).normalized() * rules.arrow_speed;
        launch(v, e, EntityKind::Arrow, vel);
        e.cooldowns.bow = rules.bow_cooldown;
    }
}

fn tick_passive<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity) {
    let mut r = rng(v.world_seed(), v.tick(), StreamKind::Entity, e.id.0);
    if e.ai.goal != Goal::Flee && e.cooldowns.hurt > 0 {
        e.ai.goal = Goal::Flee;
        e.ai.goal_ticks = rules.flee_ticks;
        e.ai.path.clear();
    }
    if e.ai.goal == Goal::Flee {
        if e.ai.goal_ticks > 0 {
            let mut away = flee_direction(v, e);
            if away == DVec3::ZERO {
                away = DVec3::new(unit_draw(&mut r) - 0.5, 0.0, unit_draw(&mut r) - 0.5);
            }
            steer(e, away, rules.mob_speed(e.kind) * rules.flee_speed_factor);
            return;
        }
        e.ai.target = None;
        e.ai.goal = Goal::Idle;
    }
    if e.ai.path.is_empty() {
        e.ai.goal = Goal::Idle;
        if unit_draw(&mut r) < rules.wander_chance {
            let radius = rules.wander_radius;
            let x = e.pos.x.floor() as i32 + range_draw(&mut r, -radius, radius);
            let z = e.pos.z.floor() as i32 + range_draw(&mut r, -radius, radius);
            if let Some(y) = v.height_at(x, z) {
                e.ai.goal = Goal::Wander;
                let goal = BlockPos::new(x, y, z);
                find_path(v, rules, block_at(e.pos), goal, &mut e.ai.path);
            }
        }
    }
    follow_path(rules, e);
}

/// Away from the attacker if it is in view, else onward in the direction of the last push.
fn flee_direction<V: IslandView>(v: &V, e: &Entity) -> DVec3 {
    let away =
        e.ai.target
            .and_then(|t| position_of(v, t))
            .map_or(e.vel, |from| e.pos - from);
    DVec3::new(away.x, 0.0, away.z)
}

fn chase<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity, goal: BlockPos) {
    let is_due = (v.tick().0 + e.id.counter()).is_multiple_of(rules.path_recompute_interval);
    let is_stale = e.ai.path.last().is_none_or(|end| {
        let off = |a: i32, b: i32| (a - b).abs() > PATH_GOAL_TOLERANCE;
        off(end.x, goal.x) || off(end.y, goal.y) || off(end.z, goal.z)
    });
    if is_due || is_stale {
        find_path(v, rules, block_at(e.pos), goal, &mut e.ai.path);
    }
    follow_path(rules, e);
}

fn follow_path(rules: &RulesConfig, e: &mut Entity) {
    while let Some(&next) = e.ai.path.first() {
        let mut offset = block_floor_center(next) - e.pos;
        offset.y = 0.0;
        if offset.length() < WAYPOINT_RADIUS {
            e.ai.path.remove(0);
            continue;
        }
        steer(e, offset, rules.mob_speed(e.kind));
        if e.on_ground && next.y > e.pos.y.floor() as i32 {
            // Physics subtracts one tick of gravity before moving.
            e.vel.y = rules.jump_velocity + rules.gravity_mob;
        }
        return;
    }
}

// ---- A*

/// Costs are in tenths of a block so that they stay exact integers.
const COST_WALK: i32 = 10;
const COST_STEP_UP: i32 = 15;
const COST_DROP_PER_BLOCK: i32 = 1;

#[derive(Clone, Copy)]
struct PathNode {
    cost: i32,
    parent: BlockPos,
}

#[derive(Default)]
pub(crate) struct PathScratch {
    /// Min-heap on (cost + heuristic, heuristic, position).
    open: BinaryHeap<Reverse<(i32, i32, BlockPos)>>,
    closed: LookupSet<BlockPos>,
    nodes: LookupMap<BlockPos, PathNode>,
}

fn heuristic(a: BlockPos, b: BlockPos) -> i32 {
    ((a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()) * COST_WALK
}

/// Writes the waypoints from `start` (excluded) to `goal` into `out` and returns the number of
/// expanded nodes. If the goal is not reached within the node budget, or not at all, the path
/// leads to the explored node closest to it.
fn find_path<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    start: BlockPos,
    goal: BlockPos,
    out: &mut Vec<BlockPos>,
) -> u32 {
    let mut scratch = std::mem::take(&mut v.scratch().path);
    let PathScratch {
        open,
        closed,
        nodes,
    } = &mut scratch;
    open.clear();
    closed.clear();
    nodes.clear();

    let h = heuristic(start, goal);
    let mut best = (h, start);
    let mut expanded = 0;
    open.push(Reverse((h, h, start)));
    nodes.insert(
        start,
        PathNode {
            cost: 0,
            parent: start,
        },
    );
    while let Some(Reverse((_, h, pos))) = open.pop() {
        if !closed.insert(pos) {
            continue;
        }
        if pos == goal {
            best = (h, pos);
            break;
        }
        if expanded == rules.path_node_budget {
            v.counters().pathfind_budget_hits += 1;
            break;
        }
        expanded += 1;
        best = best.min((h, pos));
        let cost = nodes.get(&pos).map_or(0, |n| n.cost);
        for side in horizontal_neighbors(pos) {
            let Some((to, step)) = step_to(v, rules, pos, side) else {
                continue;
            };
            let node = PathNode {
                cost: cost + step,
                parent: pos,
            };
            if closed.contains(&to) || nodes.get(&to).is_some_and(|old| old.cost <= node.cost) {
                continue;
            }
            nodes.insert(to, node);
            let h = heuristic(to, goal);
            open.push(Reverse((node.cost + h, h, to)));
        }
    }

    out.clear();
    let mut at = best.1;
    while at != start {
        out.push(at);
        at = nodes.get(&at).map_or(start, |n| n.parent);
    }
    out.reverse();
    v.scratch().path = scratch;
    expanded
}

/// Readable and not solid.
fn is_open<V: IslandView>(v: &V, pos: BlockPos) -> bool {
    v.block(pos).is_some_and(|s| !s.info().solid)
}

fn offset_y(pos: BlockPos, dy: i32) -> BlockPos {
    BlockPos::new(pos.x, pos.y + dy, pos.z)
}

fn has_floor<V: IslandView>(v: &V, feet: BlockPos) -> bool {
    v.block(offset_y(feet, -1)).is_some_and(|s| s.info().solid)
}

/// Where a mob standing at `from` ends up when it walks into the column of `side`, and the cost.
fn step_to<V: IslandView>(
    v: &V,
    rules: &RulesConfig,
    from: BlockPos,
    side: BlockPos,
) -> Option<(BlockPos, i32)> {
    let up = offset_y(side, 1);
    if !is_open(v, up) {
        return None;
    }
    if !is_open(v, side) {
        let has_room = is_open(v, offset_y(up, 1)) && is_open(v, offset_y(from, 2));
        return (has_room && has_floor(v, up)).then_some((up, COST_STEP_UP));
    }
    for drop in 0..=rules.max_drop_height {
        let feet = offset_y(side, -drop);
        if !is_open(v, feet) {
            return None;
        }
        if has_floor(v, feet) {
            return Some((feet, COST_WALK + drop * COST_DROP_PER_BLOCK));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use sw_core::Tick;
    use sw_world::BlockState;

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, flat, get, of_kind, rules, stand};

    fn wall(w: &mut SimpleWorld, x: i32, z: std::ops::RangeInclusive<i32>) {
        for z in z {
            for y in 65..68 {
                w.place_block(BlockPos::new(x, y, z), BlockState::STONE);
            }
        }
    }

    fn path(w: &mut SimpleWorld, start: BlockPos, goal: BlockPos) -> (Vec<BlockPos>, u32) {
        let mut out = Vec::new();
        let r = rules(w);
        let expanded = find_path(w, &r, start, goal, &mut out);
        (out, expanded)
    }

    #[test]
    fn pathfinding_respects_budget() {
        let mut w = flat();
        let budget = rules(&w).path_node_budget;
        wall(&mut w, 40, 1..=126);
        let (start, goal) = (BlockPos::new(30, 65, 64), BlockPos::new(45, 65, 64));
        let (p, expanded) = path(&mut w, start, goal);
        assert_eq!(expanded, budget);
        assert_eq!(w.counters().pathfind_budget_hits, 1);
        assert_eq!(p.last(), Some(&BlockPos::new(39, 65, 64)));
        assert!(heuristic(*p.last().unwrap(), goal) < heuristic(start, goal));
        for pair in p.windows(2) {
            assert_eq!(
                heuristic(pair[0], pair[1]),
                COST_WALK,
                "waypoints are adjacent"
            );
        }
    }

    #[test]
    fn path_around_obstacle() {
        let mut w = flat();
        // The wall spans z = 9..=12, so the short way around is through z = 8.
        wall(&mut w, 12, 9..=12);
        let (start, goal) = (BlockPos::new(10, 65, 10), BlockPos::new(14, 65, 10));
        let (p, _) = path(&mut w, start, goal);
        assert_eq!(p.len(), 4 + 2 * 2, "4 east, 2 north and 2 back");
        assert_eq!(p.last(), Some(&goal));
        assert!(!p.contains(&start));
        assert!(p.contains(&BlockPos::new(12, 65, 8)));
        assert_eq!(w.counters().pathfind_budget_hits, 0);
        assert!(path(&mut w, start, start).0.is_empty());
    }

    #[test]
    fn paths_step_up_one_and_drop_three() {
        let mut w = flat();
        // A corridor along x with a step up at 12 and a platform of height 3 ending at 16.
        for x in 8..=20 {
            wall(&mut w, x, 9..=9);
            wall(&mut w, x, 11..=11);
        }
        w.place_block(BlockPos::new(12, 65, 10), BlockState::STONE);
        let (p, _) = path(&mut w, BlockPos::new(10, 65, 10), BlockPos::new(14, 65, 10));
        assert_eq!(p[1], BlockPos::new(12, 66, 10));
        assert_eq!(p[2], BlockPos::new(13, 65, 10));

        let top = BlockPos::new(16, 68, 10);
        for y in 65..68 {
            w.place_block(BlockPos::new(16, y, 10), BlockState::STONE);
        }
        let (down, _) = path(&mut w, top, BlockPos::new(17, 65, 10));
        assert_eq!(down, [BlockPos::new(17, 65, 10)]);
        let (up, _) = path(&mut w, BlockPos::new(17, 65, 10), top);
        assert!(!up.contains(&top), "three blocks are too high to climb");
    }

    #[test]
    fn mob_climbs_a_step_on_its_path() {
        let mut w = flat();
        for x in 20..=30 {
            for z in 10..=30 {
                w.place_block(BlockPos::new(x, 65, z), BlockState::STONE);
            }
        }
        let zombie = stand(&mut w, 1, EntityKind::Zombie, 16.5, 20.5);
        let mut p = crate::testutil::entity(
            &w,
            2,
            EntityKind::Player,
            DVec3::new(24.5, GROUND + 1.0, 20.5),
        );
        p.on_ground = true;
        w.add_entity(p);
        w.run_ticks(40);
        let z = get(&w, zombie);
        assert!(z.pos.x > 21.0 && z.pos.y >= GROUND + 1.0, "{:?}", z.pos);
    }

    #[test]
    fn zombie_chases_and_hits_player() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 20.0, 20.0);
        let zombie = stand(&mut w, 2, EntityKind::Zombie, 30.0, 20.0);
        w.run_ticks(1);
        assert_eq!(get(&w, zombie).ai.goal, Goal::Chase);
        assert_eq!(get(&w, zombie).ai.target, Some(p));
        let mut hits = Vec::new();
        for t in 1..100 {
            let before = get(&w, p).health;
            w.run_ticks(1);
            let lost = before - get(&w, p).health;
            if lost > 0.0 {
                assert_eq!(lost, r.zombie_melee_damage);
                hits.push(t);
            }
        }
        // About 8.5 blocks at zombie speed, then one hit per cooldown.
        let walk = 8.5 / r.zombie_speed;
        assert!((f64::from(hits[0]) - walk).abs() < 5.0, "{hits:?}");
        assert_eq!(hits[1] - hits[0], r.mob_attack_cooldown);
    }

    #[test]
    fn skeleton_shoots_from_a_distance_when_it_can_see() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 20.5, 20.5);
        let s = stand(&mut w, 2, EntityKind::Skeleton, 30.5, 20.5);
        w.run_ticks(1);
        assert_eq!(of_kind(&w, EntityKind::Arrow).len(), 1);
        assert_eq!(get(&w, s).cooldowns.bow, r.bow_cooldown - 1);
        w.run_ticks(39);
        assert!(get(&w, p).health < 20.0);
        // It may take one more step at the boundary and then slides to a stop.
        let slide = r.skeleton_speed / (1.0 - r.drag_horizontal_air * r.ground_friction);
        let gap = get(&w, s).pos.x - 20.5;
        assert!(gap <= r.skeleton_keep_distance);
        assert!(gap > r.skeleton_keep_distance - slide - 0.01, "gap {gap}");

        let mut w = flat();
        stand(&mut w, 1, EntityKind::Player, 20.5, 20.5);
        stand(&mut w, 2, EntityKind::Skeleton, 30.5, 20.5);
        wall(&mut w, 25, 0..=60);
        w.run_ticks(60);
        assert!(of_kind(&w, EntityKind::Arrow).is_empty());
    }

    #[test]
    fn passive_flees_when_hurt() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 28.5, 30.5);
        let cow = stand(&mut w, 2, EntityKind::Cow, 30.5, 30.5);
        w.set_actions(p, vec![sw_world::PlayerAction::Attack(cow)]);
        w.run_ticks(1);
        assert_eq!(get(&w, cow).health, 10.0 - r.player_melee_damage);
        w.run_ticks(1);
        let start = get(&w, cow).pos;
        assert_eq!(get(&w, cow).ai.goal, Goal::Flee);
        w.run_ticks(10);
        let moved = get(&w, cow).pos - start;
        let speed = r.cow_speed * r.flee_speed_factor;
        assert!((moved.x - 10.0 * speed).abs() < 0.05, "{moved:?}");
        assert!(moved.z.abs() < 1e-9);
        w.run_ticks(u64::from(r.flee_ticks) - 11);
        assert_eq!(get(&w, cow).ai.goal, Goal::Flee);
        w.run_ticks(1);
        assert_ne!(get(&w, cow).ai.goal, Goal::Flee);
    }

    #[test]
    fn passive_wanders_on_its_own() {
        let mut w = flat();
        stand(&mut w, 1, EntityKind::Player, 60.5, 60.5);
        let cow = stand(&mut w, 2, EntityKind::Cow, 64.5, 64.5);
        w.run_ticks(1000);
        assert!((get(&w, cow).pos - DVec3::new(64.5, GROUND, 64.5)).length() > 1.0);
    }

    #[test]
    fn leashed_mob_follows_its_holder() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 30.5, 30.5);
        for (n, dist, factor) in [(2, 8.0, 1.0), (3, 12.0, 2.0)] {
            let cow = stand(&mut w, n, EntityKind::Cow, 30.5 + dist, 30.5);
            w.entity_mut(cow).unwrap().leash_holder = Some(p);
            w.run_ticks(1);
            let moved = 30.5 + dist - get(&w, cow).pos.x;
            assert!((moved - factor * r.cow_speed).abs() < 1e-9);
        }
    }

    #[test]
    fn activation_range_ai_every_4th_tick() {
        let mut w = flat();
        let interval = rules(&w).ai_inactive_interval;
        // 40 blocks from the player: AI is throttled, but the zombie is not despawned.
        stand(&mut w, 1, EntityKind::Player, 20.5, 20.5);
        let zombie = stand(&mut w, 2, EntityKind::Zombie, 60.5, 20.5);
        let mut runs = 0;
        for _ in 0..40 {
            // The AI resets the goal of a mob without a target to Idle whenever it runs.
            w.entity_mut(zombie).unwrap().ai.goal = Goal::Wander;
            let Tick(tick) = w.tick();
            w.run_ticks(1);
            let has_run = get(&w, zombie).ai.goal == Goal::Idle;
            let is_due = (tick + zombie.counter()).is_multiple_of(interval);
            assert_eq!(has_run, is_due, "tick {tick}");
            runs += u32::from(has_run);
        }
        assert_eq!(runs, 10);

        let near = stand(&mut w, 3, EntityKind::Zombie, 50.5, 20.5);
        for _ in 0..8 {
            w.entity_mut(near).unwrap().ai.goal = Goal::Wander;
            w.run_ticks(1);
            assert_eq!(get(&w, near).ai.goal, Goal::Idle);
        }
    }
}
