use sw_core::{BlockPos, ChunkPos};
use sw_world::{Aabb, BlockState, DVec3, Entity, EntityKind, FluidKind, RailShape};

use crate::combat::apply_damage;
use crate::config::RulesConfig;
use crate::geom::block_at;
use crate::view::{DamageKind, IslandView, OutboxEntry};

const WORLD_BORDER_EPS: f64 = 1e-6;
/// Boxes closer than this touch but do not overlap.
const CONTACT_EPS: f64 = 1e-9;

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    fn of(self, v: DVec3) -> f64 {
        match self {
            Self::X => v.x,
            Self::Y => v.y,
            Self::Z => v.z,
        }
    }

    fn of_mut(self, v: &mut DVec3) -> &mut f64 {
        match self {
            Self::X => &mut v.x,
            Self::Y => &mut v.y,
            Self::Z => &mut v.z,
        }
    }

    fn others(self) -> [Self; 2] {
        match self {
            Self::X => [Self::Y, Self::Z],
            Self::Y => [Self::X, Self::Z],
            Self::Z => [Self::X, Self::Y],
        }
    }
}

/// Collision box size; the box stands on the entity position.
#[derive(Clone, Copy)]
struct BoxSize {
    width: f64,
    height: f64,
}

impl BoxSize {
    fn at(self, pos: DVec3) -> Aabb {
        Aabb::from_center_bottom(pos, self.width, self.height)
    }
}

/// Moves one entity for one tick. Returns whether a block stopped it on any axis.
/// Passengers do not move by themselves.
pub(crate) fn tick<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity) -> bool {
    if e.vehicle.is_some() {
        return false;
    }
    let start_y = e.pos.y;
    let rail = rail_under(v, e);
    apply_forces(v, rules, e, rail);
    clamp_velocity(v, e);
    let blocked = swept_move(v, rules, e);
    apply_world_border(v, e);
    apply_drag(rules, e, rail.is_some());
    track_fall(v, rules, e, start_y);
    blocked
}

fn rail_under<V: IslandView>(v: &V, e: &Entity) -> Option<RailShape> {
    if e.kind != EntityKind::Minecart {
        return None;
    }
    v.block(block_at(e.pos))?.rail_shape()
}

/// Unit vector of the horizontal input, zero for no (or non-finite) input.
fn input_dir(e: &Entity) -> DVec3 {
    let dir = DVec3::new(e.input.move_x, 0.0, e.input.move_z);
    let len = dir.length();
    if len.is_finite() && len > 0.0 {
        dir * (1.0 / len)
    } else {
        DVec3::ZERO
    }
}

fn apply_forces<V: IslandView>(
    v: &V,
    rules: &RulesConfig,
    e: &mut Entity,
    rail: Option<RailShape>,
) {
    e.vel.y -= rules.gravity_for(e.kind);
    if e.kind == EntityKind::Player {
        let dir = input_dir(e);
        if e.on_ground {
            let speed = if e.input.sprint {
                rules.sprint_speed
            } else {
                rules.walk_speed
            };
            e.vel.x = dir.x * speed;
            e.vel.z = dir.z * speed;
            if e.input.jump {
                e.vel.y = rules.jump_velocity;
            }
        } else {
            e.vel = e.vel + dir * rules.air_control;
        }
    }
    if let Some(shape) = rail {
        apply_rail_forces(v, rules, e, shape);
    }
}

fn apply_rail_forces<V: IslandView>(v: &V, rules: &RulesConfig, e: &mut Entity, shape: RailShape) {
    for &rider in &e.passengers {
        if let Some(rider) = v.entity(rider)
            && rider.kind == EntityKind::Player
        {
            e.vel = e.vel + input_dir(rider) * rules.rail_push_accel;
        }
    }
    let center_x = e.pos.x.floor() + 0.5;
    let center_z = e.pos.z.floor() + 0.5;
    // Slopes pull the cart downhill: an ascending rail rises toward its named direction.
    let slope = match shape {
        RailShape::NorthSouth | RailShape::EastWest => DVec3::ZERO,
        RailShape::AscendingEast => DVec3::new(-rules.rail_slope_accel, 0.0, 0.0),
        RailShape::AscendingWest => DVec3::new(rules.rail_slope_accel, 0.0, 0.0),
        RailShape::AscendingNorth => DVec3::new(0.0, 0.0, rules.rail_slope_accel),
        RailShape::AscendingSouth => DVec3::new(0.0, 0.0, -rules.rail_slope_accel),
        RailShape::SouthEast
        | RailShape::SouthWest
        | RailShape::NorthWest
        | RailShape::NorthEast => DVec3::ZERO,
    };
    match shape {
        RailShape::NorthSouth | RailShape::AscendingNorth | RailShape::AscendingSouth => {
            e.pos.x = center_x;
            e.vel.x = 0.0;
        }
        RailShape::EastWest | RailShape::AscendingEast | RailShape::AscendingWest => {
            e.pos.z = center_z;
            e.vel.z = 0.0;
        }
        RailShape::SouthEast
        | RailShape::SouthWest
        | RailShape::NorthWest
        | RailShape::NorthEast => {}
    }
    e.vel = e.vel + slope;
    let speed = DVec3::new(e.vel.x, 0.0, e.vel.z).length();
    if speed > rules.rail_max_speed {
        let scale = rules.rail_max_speed / speed;
        e.vel.x *= scale;
        e.vel.z *= scale;
    }
}

fn clamp_velocity<V: IslandView>(v: &mut V, e: &mut Entity) {
    let max_speed = v.ctx().cfg.limits.max_entity_speed;
    let speed = e.vel.length();
    if speed > max_speed {
        e.vel = e.vel * (max_speed / speed);
        v.counters().velocity_clamped += 1;
    }
}

fn swept_move<V: IslandView>(v: &mut V, rules: &RulesConfig, e: &mut Entity) -> bool {
    let size = collision_size(v, e.kind);
    let steps = (e.vel.length() / rules.sweep_step).ceil().max(1.0);
    let step = e.vel * (1.0 / steps);
    let mut solids = std::mem::take(&mut v.scratch().solids);
    let mut blocked_any = false;
    for _ in 0..steps as u32 {
        let target = clamp_to_world(v, e.pos + step);
        if !v.is_readable(ChunkPos::containing(target.x, target.z)) {
            v.push_outbox(OutboxEntry::ReadableEdge { id: e.id });
            break;
        }
        let here = size.at(e.pos);
        let mut reach = here.union(here.offset(step));
        reach.max.y += rules.step_height;
        collect_solids(v, reach, &mut solids);

        let blocked_y = slide(&mut e.pos, size, Axis::Y, step.y, &solids);
        e.on_ground = blocked_y && step.y < 0.0;
        let before = e.pos;
        let mut blocked_x = slide(&mut e.pos, size, Axis::X, step.x, &solids);
        let mut blocked_z = slide(&mut e.pos, size, Axis::Z, step.z, &solids);
        if e.on_ground
            && (blocked_x || blocked_z)
            && let Some(up) = step_up(before, size, step, rules.step_height, &solids)
            && horizontal_distance(before, up.pos)
                > horizontal_distance(before, e.pos) + CONTACT_EPS
        {
            e.pos = up.pos;
            blocked_x = up.blocked_x;
            blocked_z = up.blocked_z;
        }
        if blocked_x {
            e.vel.x = 0.0;
        }
        if blocked_y {
            e.vel.y = 0.0;
        }
        if blocked_z {
            e.vel.z = 0.0;
        }
        blocked_any |= blocked_x || blocked_y || blocked_z;
    }
    v.scratch().solids = solids;
    blocked_any
}

/// Projectiles collide as points, like the hit-detection ray that runs before their movement.
fn collision_size<V: IslandView>(v: &V, kind: EntityKind) -> BoxSize {
    if kind.is_projectile() {
        return BoxSize {
            width: 0.0,
            height: 0.0,
        };
    }
    let info = v.ctx().kinds.info(kind);
    BoxSize {
        width: info.width,
        height: info.height,
    }
}

fn horizontal_distance(a: DVec3, b: DVec3) -> f64 {
    DVec3::new(b.x - a.x, 0.0, b.z - a.z).length()
}

fn collect_solids<V: IslandView>(v: &V, area: Aabb, out: &mut Vec<Aabb>) {
    out.clear();
    let min = block_at(area.min);
    let max = block_at(area.max);
    for x in min.x..=max.x {
        for y in min.y..=max.y {
            for z in min.z..=max.z {
                if v.block(BlockPos::new(x, y, z))
                    .is_none_or(|s| s.info().solid)
                {
                    let corner = DVec3::new(f64::from(x), f64::from(y), f64::from(z));
                    out.push(Aabb::new(corner, corner + DVec3::new(1.0, 1.0, 1.0)));
                }
            }
        }
    }
}

fn overlaps_on(axis: Axis, a: Aabb, b: Aabb) -> bool {
    axis.of(a.min) < axis.of(b.max) - CONTACT_EPS && axis.of(a.max) > axis.of(b.min) + CONTACT_EPS
}

/// Moves `pos` by up to `delta` along `axis`, stopping at the first solid ahead. Returns
/// whether it was stopped.
fn slide(pos: &mut DVec3, size: BoxSize, axis: Axis, delta: f64, solids: &[Aabb]) -> bool {
    let body = size.at(*pos);
    let mut allowed = delta;
    let mut contact = None;
    for &solid in solids {
        if !axis.others().iter().all(|&o| overlaps_on(o, body, solid)) {
            continue;
        }
        if delta > 0.0 {
            let gap = axis.of(solid.min) - axis.of(body.max);
            if gap >= -CONTACT_EPS && gap < allowed {
                allowed = gap.max(0.0);
                contact = Some(axis.of(solid.min));
            }
        } else if delta < 0.0 {
            let gap = axis.of(solid.max) - axis.of(body.min);
            if gap <= CONTACT_EPS && gap > allowed {
                allowed = gap.min(0.0);
                contact = Some(axis.of(solid.max));
            }
        }
    }
    match (axis, contact) {
        // Landing must be exact, or the box would sink into the floor by a rounding error.
        (Axis::Y, Some(floor)) if delta < 0.0 => pos.y = floor,
        (Axis::X | Axis::Y | Axis::Z, _) => *axis.of_mut(pos) += allowed,
    }
    contact.is_some()
}

struct StepUp {
    pos: DVec3,
    blocked_x: bool,
    blocked_z: bool,
}

/// Retries a horizontal move raised by `height`, then settles back down onto the step.
/// `None` if there is no head room.
fn step_up(
    from: DVec3,
    size: BoxSize,
    step: DVec3,
    height: f64,
    solids: &[Aabb],
) -> Option<StepUp> {
    let mut pos = from + DVec3::new(0.0, height, 0.0);
    let raised = size.at(pos);
    let is_free = |solid: &Aabb| {
        ![Axis::X, Axis::Y, Axis::Z]
            .iter()
            .all(|&axis| overlaps_on(axis, raised, *solid))
    };
    if !solids.iter().all(is_free) {
        return None;
    }
    let blocked_x = slide(&mut pos, size, Axis::X, step.x, solids);
    let blocked_z = slide(&mut pos, size, Axis::Z, step.z, solids);
    slide(&mut pos, size, Axis::Y, -height, solids);
    Some(StepUp {
        pos,
        blocked_x,
        blocked_z,
    })
}

fn clamp_to_world<V: IslandView>(v: &V, pos: DVec3) -> DVec3 {
    let max = f64::from(v.ctx().cfg.world.size_blocks) - WORLD_BORDER_EPS;
    DVec3::new(pos.x.clamp(0.0, max), pos.y, pos.z.clamp(0.0, max))
}

fn apply_world_border<V: IslandView>(v: &V, e: &mut Entity) {
    let inside = clamp_to_world(v, e.pos);
    if inside.x != e.pos.x {
        e.vel.x = 0.0;
    }
    if inside.z != e.pos.z {
        e.vel.z = 0.0;
    }
    e.pos = inside;
}

fn apply_drag(rules: &RulesConfig, e: &mut Entity, on_rail: bool) {
    if e.kind.is_projectile() {
        e.vel = e.vel * rules.drag_projectile;
        return;
    }
    e.vel.y *= rules.drag_vertical;
    if on_rail {
        return;
    }
    let mut drag = rules.drag_horizontal_air;
    if e.on_ground {
        drag *= rules.ground_friction;
    }
    e.vel.x *= drag;
    e.vel.z *= drag;
}

fn track_fall<V: IslandView>(v: &V, rules: &RulesConfig, e: &mut Entity, start_y: f64) {
    let in_water = v
        .block(block_at(e.pos))
        .and_then(BlockState::fluid)
        .is_some_and(|(kind, _)| kind == FluidKind::Water);
    if in_water {
        e.fall_distance = 0.0;
        return;
    }
    e.fall_distance += (start_y - e.pos.y).max(0.0);
    if !e.on_ground {
        return;
    }
    if e.kind == EntityKind::Player || e.kind.is_mob() {
        // The epsilon keeps a drop of a whole number of blocks from losing a point to rounding.
        let excess = (e.fall_distance - rules.safe_fall_distance).max(0.0) + CONTACT_EPS;
        let damage = (excess * rules.fall_damage_per_block).floor();
        apply_damage(e, damage, DamageKind::Fall, DVec3::ZERO, rules);
    }
    e.fall_distance = 0.0;
}

#[cfg(test)]
mod tests {
    use sw_core::EntityId;
    use sw_world::{PlayerAction, PlayerInputState};

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, entity, flat, get, id, rules, stand};
    use crate::tick_island;

    const WALK_EAST: PlayerInputState = PlayerInputState {
        move_x: 1.0,
        move_z: 0.0,
        jump: false,
        sprint: false,
        yaw: 0.0,
        pitch: 0.0,
    };

    fn max_x(w: &SimpleWorld, id: EntityId) -> f64 {
        get(w, id).aabb(&w.ctx.kinds).max.x
    }

    #[test]
    fn falling_lands_and_takes_damage() {
        let mut w = flat();
        let r = rules(&w);
        w.add_entity(entity(
            &w,
            1,
            EntityKind::Player,
            DVec3::new(8.5, GROUND + 20.0, 8.5),
        ));
        let mut fallen = 0.0;
        for _ in 0..60 {
            fallen = get(&w, id(1)).fall_distance.max(fallen);
            w.run_ticks(1);
            if get(&w, id(1)).on_ground {
                break;
            }
        }
        let p = get(&w, id(1));
        assert!(fallen > 15.0 && fallen < 20.0);
        assert!(p.on_ground);
        assert_eq!(p.pos.y, GROUND);
        assert_eq!(p.fall_distance, 0.0);
        assert_eq!(p.health, 20.0 - (20.0 - r.safe_fall_distance).floor());
    }

    #[test]
    fn short_falls_and_water_landings_do_no_damage() {
        let mut w = flat();
        w.add_entity(entity(
            &w,
            1,
            EntityKind::Cow,
            DVec3::new(8.5, GROUND + 3.0, 8.5),
        ));
        w.place_block(BlockPos::new(20, 65, 20), BlockState::water(0));
        w.add_entity(entity(
            &w,
            2,
            EntityKind::Cow,
            DVec3::new(20.5, GROUND + 20.0, 20.5),
        ));
        w.run_ticks(60);
        assert_eq!(get(&w, id(1)).health, 10.0);
        assert_eq!(get(&w, id(2)).health, 10.0);
        assert!(get(&w, id(2)).on_ground);
    }

    #[test]
    fn walking_into_wall_stops_at_contact() {
        let mut w = flat();
        for y in 65..67 {
            w.place_block(BlockPos::new(10, y, 8), BlockState::STONE);
        }
        let p = stand(&mut w, 1, EntityKind::Player, 8.5, 8.5);
        w.set_input(p, WALK_EAST);
        w.run_ticks(50);
        assert!((max_x(&w, p) - 10.0).abs() < 1e-9);
        assert_eq!(get(&w, p).vel.x, 0.0);
    }

    #[test]
    fn walking_and_sprinting_move_at_configured_speed() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 8.5, 8.5);
        w.set_input(p, WALK_EAST);
        w.run_ticks(10);
        assert!((get(&w, p).pos.x - (8.5 + 10.0 * r.walk_speed)).abs() < 1e-9);
        w.set_input(
            p,
            PlayerInputState {
                sprint: true,
                ..WALK_EAST
            },
        );
        w.run_ticks(10);
        let expected = 8.5 + 10.0 * (r.walk_speed + r.sprint_speed);
        assert!((get(&w, p).pos.x - expected).abs() < 1e-9);
    }

    #[test]
    fn step_up_rules() {
        let mut w = flat();
        for x in 10..14 {
            w.place_block(BlockPos::new(x, 65, 8), BlockState::STONE);
        }
        let p = stand(&mut w, 1, EntityKind::Player, 8.5, 8.5);
        w.set_input(p, WALK_EAST);
        w.run_ticks(30);
        assert!((max_x(&w, p) - 10.0).abs() < 1e-9);
        assert_eq!(get(&w, p).pos.y, GROUND);

        w.set_input(
            p,
            PlayerInputState {
                jump: true,
                ..WALK_EAST
            },
        );
        w.run_ticks(8);
        w.set_input(p, WALK_EAST);
        w.run_ticks(8);
        assert!(get(&w, p).pos.x > 10.0);
        assert_eq!(get(&w, p).pos.y, GROUND + 1.0);
    }

    #[test]
    fn step_up_climbs_a_half_high_box_only() {
        let size = BoxSize {
            width: 0.6,
            height: 1.8,
        };
        let floor = Aabb::new(DVec3::new(-5.0, -1.0, -5.0), DVec3::new(5.0, 0.0, 5.0));
        let obstacle = |top: f64| Aabb::new(DVec3::new(0.5, 0.0, -1.0), DVec3::new(1.5, top, 1.0));
        let step = DVec3::new(0.4, 0.0, 0.0);

        let up = step_up(DVec3::ZERO, size, step, 0.6, &[floor, obstacle(0.5)]).unwrap();
        assert!(!up.blocked_x);
        assert_eq!(up.pos, DVec3::new(0.4, 0.5, 0.0));

        let up = step_up(DVec3::ZERO, size, step, 0.6, &[floor, obstacle(1.0)]).unwrap();
        assert!(up.blocked_x);
        assert!((up.pos.x - 0.2).abs() < 1e-9);

        let ceiling = Aabb::new(DVec3::new(-1.0, 2.0, -1.0), DVec3::new(1.0, 3.0, 1.0));
        assert!(
            step_up(
                DVec3::ZERO,
                size,
                step,
                0.6,
                &[floor, obstacle(0.5), ceiling]
            )
            .is_none()
        );
    }

    #[test]
    fn velocity_clamp_counts() {
        let mut w = flat();
        let mut e = entity(&w, 1, EntityKind::Item, DVec3::new(8.5, 80.0, 8.5));
        e.vel = DVec3::new(10.0, 0.0, 0.0);
        clamp_velocity(&mut w, &mut e);
        assert!((e.vel.length() - 4.0).abs() < 1e-12);
        assert_eq!(w.counters().velocity_clamped, 1);

        e.vel = DVec3::new(10.0, 0.0, 0.0);
        w.add_entity(e);
        w.run_ticks(1);
        assert_eq!(w.counters().velocity_clamped, 2);
        let moved = get(&w, id(1)).pos - DVec3::new(8.5, 80.0, 8.5);
        assert!((moved.length() - 4.0).abs() < 1e-9);
        w.run_ticks(1);
        assert_eq!(w.counters().velocity_clamped, 2);
    }

    #[test]
    fn swept_movement_no_tunnelling() {
        let mut w = flat();
        w.place_block(BlockPos::new(10, 70, 8), BlockState::STONE);
        let mut e = entity(&w, 1, EntityKind::Item, DVec3::new(7.875, 70.5, 8.5));
        e.vel = DVec3::new(4.0, 0.0, 0.0);
        w.add_entity(e);
        w.run_ticks(1);
        assert!((max_x(&w, id(1)) - 10.0).abs() < 1e-9);
        assert_eq!(get(&w, id(1)).vel.x, 0.0);
    }

    #[test]
    fn readable_edge_stops_and_reports() {
        let mut w = flat();
        w.mark_unreadable(ChunkPos::new(1, 0));
        let mut e = entity(&w, 1, EntityKind::Arrow, DVec3::new(14.5, 80.0, 8.5));
        e.vel = DVec3::new(3.0, 0.0, 0.0);
        w.add_entity(e);
        w.run_ticks(1);
        let e = get(&w, id(1));
        assert!(e.pos.x > 15.0 && e.pos.x < 16.0);
        assert!(e.vel.x > 2.9, "velocity is kept for the handoff");
        assert_eq!(w.outbox(), [OutboxEntry::ReadableEdge { id: id(1) }]);
    }

    #[test]
    fn chunk_crossing_applied_at_end() {
        let mut w = flat();
        let p = stand(&mut w, 1, EntityKind::Player, 15.9, 8.5);
        w.set_input(p, WALK_EAST);
        tick_island(&mut w);
        assert!(get(&w, p).pos.x >= 16.0);
        assert_eq!(w.entity_chunk(p), Some(ChunkPos::new(0, 0)));
        let mut seen = Vec::new();
        w.query_entities(&get(&w, p).aabb(&w.ctx.kinds), &mut seen);
        assert_eq!(seen.len(), 1, "queries find an entity between chunks");
        w.finish_tick();
        assert_eq!(w.entity_chunk(p), Some(ChunkPos::new(1, 0)));
        assert_eq!(
            get(&w, p).age,
            1,
            "changes after the move survive the crossing"
        );
    }

    #[test]
    fn world_border_clamp() {
        let mut w = flat();
        let mut e = entity(&w, 1, EntityKind::Pearl, DVec3::new(0.5, 80.0, 8.5));
        e.vel = DVec3::new(-3.0, 0.0, 0.0);
        w.add_entity(e.clone());
        apply_world_border(&w, &mut e);
        assert_eq!(e.vel.x, -3.0, "inside the border nothing changes");
        e.pos.x = -1.0;
        apply_world_border(&w, &mut e);
        assert_eq!((e.pos.x, e.vel.x), (0.0, 0.0));
        let size = f64::from(w.ctx.cfg.world.size_blocks);
        e.pos.z = size + 2.0;
        apply_world_border(&w, &mut e);
        assert!(e.pos.z < size);

        let walker = stand(&mut w, 2, EntityKind::Player, 1.0, 20.5);
        w.set_input(
            walker,
            PlayerInputState {
                move_x: -1.0,
                ..WALK_EAST
            },
        );
        w.run_ticks(20);
        let x = get(&w, walker).pos.x;
        assert!((0.0..1.0).contains(&x));
        assert!(w.outbox().is_empty(), "the border is not a readable edge");
    }

    #[test]
    fn passenger_follows_cart_and_pushes_it_on_rails() {
        let mut w = flat();
        let r = rules(&w);
        for x in 5..30 {
            w.place_block(
                BlockPos::new(x, 65, 10),
                BlockState::rail(RailShape::EastWest),
            );
        }
        let cart = stand(&mut w, 1, EntityKind::Minecart, 6.5, 10.3);
        let p = stand(&mut w, 2, EntityKind::Player, 6.5, 11.5);
        w.set_actions(p, vec![PlayerAction::Mount(cart)]);
        w.run_ticks(1);
        w.set_input(p, WALK_EAST);
        w.run_ticks(1);
        assert!((get(&w, cart).vel.x - r.rail_push_accel).abs() < 1e-12);
        w.run_ticks(40);
        let (c, rider) = (get(&w, cart), get(&w, p));
        assert_eq!(c.pos.z, 10.5);
        assert!((c.vel.x - r.rail_max_speed).abs() < 1e-9);
        let height = w.ctx.kinds.info(EntityKind::Minecart).height;
        assert_eq!(rider.pos, c.pos + DVec3::new(0.0, height, 0.0));
        assert_eq!(rider.vehicle, Some(cart));
        w.set_actions(p, vec![PlayerAction::Dismount]);
        w.run_ticks(1);
        assert_eq!(get(&w, p).vehicle, None);
        assert!(get(&w, cart).passengers.is_empty());
    }

    #[test]
    fn cart_rolls_downhill() {
        let mut w = flat();
        let r = rules(&w);
        w.place_block(
            BlockPos::new(10, 65, 10),
            BlockState::rail(RailShape::AscendingEast),
        );
        let cart = stand(&mut w, 1, EntityKind::Minecart, 10.5, 10.5);
        w.run_ticks(1);
        assert!((get(&w, cart).vel.x + r.rail_slope_accel).abs() < 1e-12);
    }
}
