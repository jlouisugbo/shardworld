use sw_core::{BlockPos, LookupSet};
use sw_world::{BlockState, DVec3, Entity, EntityKind, FluidKind, ItemKind, ItemStack, UpdateKind};

use crate::combat::{UNASSIGNED, drop_item};
use crate::config::RulesConfig;
use crate::geom::{block_at, block_floor_center, face_neighbors, horizontal_neighbors};
use crate::links;
use crate::view::{IntentCause, IslandView, OutboxEntry};

const MAX_WATER_LEVEL: u8 = 7;
const MAX_LAVA_LEVEL: u8 = 3;
/// A falling fluid restarts at this level.
const FALLING_FLUID_LEVEL: u8 = 1;
const FULL_POWER: u8 = 15;

pub(crate) fn run_scheduled_updates<V: IslandView>(v: &mut V, rules: &RulesConfig) {
    let mut due = std::mem::take(&mut v.scratch().due_updates);
    let mut next = 0;
    while let Some(&chunk) = v.active_chunks().get(next) {
        next += 1;
        v.pop_due_updates(chunk, &mut due);
        for update in &due {
            match update.kind {
                UpdateKind::Fluid => fluid_step(v, update.pos),
                UpdateKind::FallCheck => fall_check(v, update.pos),
                UpdateKind::Signal => signal_update(v, rules, update.pos),
                UpdateKind::NeighborChanged => schedule_reaction(v, update.pos),
            }
            v.counters().scheduled_updates_run += 1;
        }
    }
    v.scratch().due_updates = due;
}

/// Sets an owned block and schedules the reactions of it and its 6 neighbors. Every rule that
/// changes a block uses this. Returns false and changes nothing if the block is not writable.
pub fn set_block_notify<V: IslandView>(v: &mut V, pos: BlockPos, state: BlockState) -> bool {
    if !v.set_block(pos, state) {
        return false;
    }
    schedule_reaction(v, pos);
    for n in face_neighbors(pos) {
        schedule_reaction(v, n);
    }
    true
}

fn schedule_reaction<V: IslandView>(v: &mut V, pos: BlockPos) {
    let Some(state) = v.block(pos) else {
        return;
    };
    if state.info().falls {
        let delay = v.ctx().rules.falling_check_delay;
        v.schedule(pos, delay, UpdateKind::FallCheck);
    }
    // Covers signal sources too, which report full wire power.
    if state.wire_power().is_some() {
        v.schedule(pos, 1, UpdateKind::Signal);
    }
    if state == BlockState::TNT && is_powered(v, pos) {
        v.schedule(pos, 1, UpdateKind::Signal);
    }
    if let Some((kind, _)) = state.fluid() {
        let limits = &v.ctx().cfg.limits;
        let cadence = match kind {
            FluidKind::Water => limits.water_step_ticks,
            FluidKind::Lava => limits.lava_step_ticks,
        };
        v.schedule(pos, u64::from(cadence), UpdateKind::Fluid);
    }
}

/// Whether a powered wire touches the block. A source alone does not ignite TNT.
fn is_powered<V: IslandView>(v: &V, pos: BlockPos) -> bool {
    face_neighbors(pos)
        .into_iter()
        .filter_map(|n| {
            v.block(n)
                .filter(|&s| s != BlockState::SIGNAL_SOURCE)?
                .wire_power()
        })
        .any(|power| power > 0)
}

fn below(pos: BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y - 1, pos.z)
}

/// The block at `pos` unless it is unreadable or below the bottom of the world.
fn block_in_world<V: IslandView>(v: &V, pos: BlockPos) -> Option<BlockState> {
    if pos.y < v.ctx().cfg.world.min_y {
        return None;
    }
    v.block(pos)
}

// ---- fluids

fn fluid_state(kind: FluidKind, level: u8) -> BlockState {
    match kind {
        FluidKind::Water => BlockState::water(level),
        FluidKind::Lava => BlockState::lava(level),
    }
}

fn can_flow_into(target: BlockState, kind: FluidKind, level: u8) -> bool {
    match target.fluid() {
        Some((other, other_level)) => other == kind && other_level > level,
        None => target.info().replaceable,
    }
}

fn fluid_step<V: IslandView>(v: &mut V, pos: BlockPos) {
    let Some((kind, level)) = v.block(pos).and_then(BlockState::fluid) else {
        return;
    };
    if flow_into(v, below(pos), kind, FALLING_FLUID_LEVEL) {
        return;
    }
    // Otherwise every block of a waterfall would spread, and each of those would fall and spread.
    let lies_on_itself = v.block(below(pos)).and_then(BlockState::fluid);
    if level > 0 && lies_on_itself.is_some_and(|(other, _)| other == kind) {
        return;
    }
    let max_level = match kind {
        FluidKind::Water => MAX_WATER_LEVEL,
        FluidKind::Lava => MAX_LAVA_LEVEL,
    };
    if level < max_level {
        for n in horizontal_neighbors(pos) {
            flow_into(v, n, kind, level + 1);
        }
    }
}

/// Writes the fluid, or asks the block's owner to. Returns false if the target is blocked.
fn flow_into<V: IslandView>(v: &mut V, pos: BlockPos, kind: FluidKind, level: u8) -> bool {
    let Some(expected) = block_in_world(v, pos).filter(|&s| can_flow_into(s, kind, level)) else {
        return false;
    };
    let new = fluid_state(kind, level);
    if v.is_owned(pos.chunk()) {
        set_block_notify(v, pos, new);
    } else {
        v.push_outbox(OutboxEntry::BlockIntent {
            pos,
            expected,
            new,
            cause: IntentCause::Fluid,
        });
    }
    true
}

// ---- falling blocks

fn fall_check<V: IslandView>(v: &mut V, pos: BlockPos) {
    let Some(state) = v.block(pos).filter(|s| s.info().falls) else {
        return;
    };
    let has_room =
        block_in_world(v, below(pos)).is_some_and(|s| s.info().replaceable || s.fluid().is_some());
    if has_room && set_block_notify(v, pos, BlockState::AIR) {
        let kinds = &v.ctx().kinds;
        let at = block_floor_center(pos);
        let mut e = Entity::new(UNASSIGNED, EntityKind::FallingBlock, at, kinds);
        e.block = Some(state);
        v.spawn(e);
    }
}

/// Turns a landed falling block back into a block, or into an item if its spot is taken.
pub(crate) fn land_falling_block<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    id: sw_core::EntityId,
) {
    let Some(e) = links::remove(v, id) else {
        return;
    };
    let Some(state) = e.block else {
        return;
    };
    let target = block_at(e.pos);
    let is_free = v.block(target).is_some_and(|s| s.info().replaceable);
    if !(is_free && set_block_notify(v, target, state)) {
        let stack = ItemStack::new(ItemKind::from_block(state), 1);
        drop_item(v, rules, e.pos, stack, DVec3::ZERO);
    }
}

/// Replaces an owned TNT block with a primed TNT entity.
pub(crate) fn prime_tnt<V: IslandView>(v: &mut V, pos: BlockPos, fuse: u32) {
    if set_block_notify(v, pos, BlockState::AIR) {
        let kinds = &v.ctx().kinds;
        let at = block_floor_center(pos);
        let mut e = Entity::new(UNASSIGNED, EntityKind::PrimedTnt, at, kinds);
        e.fuse = fuse;
        v.spawn(e);
    }
}

// ---- signals

#[derive(Clone, Copy)]
struct Wire {
    pos: BlockPos,
    old: u8,
    new: u8,
    /// Highest power this wire gets from outside the region.
    input: u8,
    steps: i32,
}

#[derive(Default)]
pub(crate) struct SignalScratch {
    region: Vec<Wire>,
    seen: LookupSet<BlockPos>,
}

/// Power of a wire. Sources are not wires, although they report a wire power.
fn wire_level(state: BlockState) -> Option<u8> {
    (state != BlockState::SIGNAL_SOURCE)
        .then(|| state.wire_power())
        .flatten()
}

fn signal_update<V: IslandView>(v: &mut V, rules: &RulesConfig, pos: BlockPos) {
    if v.block(pos) == Some(BlockState::TNT) {
        if is_powered(v, pos) {
            prime_tnt(v, pos, rules.tnt_fuse);
        }
        return;
    }
    let max_steps = v.ctx().cfg.limits.signal_propagation_blocks;
    let mut scratch = std::mem::take(&mut v.scratch().signal);
    collect_region(v, pos, max_steps, &mut scratch);
    let region = &mut scratch.region;
    relax(region);
    for w in region.iter().filter(|w| w.new != w.old) {
        let new = BlockState::wire(w.new);
        if v.is_owned(w.pos.chunk()) {
            v.set_block(w.pos, new);
        } else {
            v.push_outbox(OutboxEntry::BlockIntent {
                pos: w.pos,
                expected: BlockState::wire(w.old),
                new,
                cause: IntentCause::Signal,
            });
        }
        if w.steps == max_steps {
            v.schedule(w.pos, 1, UpdateKind::Signal);
        }
    }
    for w in region.iter().filter(|w| w.new > 0) {
        if !v.is_owned(w.pos.chunk()) {
            continue;
        }
        for n in face_neighbors(w.pos) {
            if v.block(n) != Some(BlockState::TNT) {
                continue;
            }
            if v.is_owned(n.chunk()) {
                prime_tnt(v, n, rules.tnt_fuse);
            } else {
                // Its owner sees the power by then.
                v.schedule(n, 1, UpdateKind::Signal);
            }
        }
    }
    v.scratch().signal = scratch;
}

/// Wires within `max_steps` of `start` in ascending position, with the power entering from
/// sources and from wires beyond the region.
fn collect_region<V: IslandView>(
    v: &V,
    start: BlockPos,
    max_steps: i32,
    scratch: &mut SignalScratch,
) {
    let SignalScratch { region, seen } = scratch;
    region.clear();
    seen.clear();
    let mut visit = |region: &mut Vec<Wire>, pos: BlockPos, steps: i32| {
        if let Some(old) = v.block(pos).and_then(wire_level)
            && seen.insert(pos)
        {
            region.push(Wire {
                pos,
                old,
                new: 0,
                input: 0,
                steps,
            });
        }
    };
    visit(region, start, 0);
    let mut next = 0;
    while let Some(&wire) = region.get(next) {
        next += 1;
        if wire.steps < max_steps {
            for n in horizontal_neighbors(wire.pos) {
                visit(region, n, wire.steps + 1);
            }
        }
    }
    for w in region.iter_mut() {
        let is_source = |n: &BlockPos| v.block(*n) == Some(BlockState::SIGNAL_SOURCE);
        w.input = if face_neighbors(w.pos).iter().any(is_source) {
            FULL_POWER
        } else {
            horizontal_neighbors(w.pos)
                .into_iter()
                .filter(|n| !seen.contains(n))
                .filter_map(|n| v.block(n).and_then(wire_level))
                .max()
                .map_or(0, |p| p.saturating_sub(1))
        };
        w.new = w.input;
    }
    region.sort_unstable_by_key(|w| w.pos);
}

/// Raises powers until each wire has its input or its best neighbor's power minus one.
fn relax(region: &mut [Wire]) {
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..region.len() {
            let best = horizontal_neighbors(region[i].pos)
                .into_iter()
                .filter_map(|n| region.binary_search_by_key(&n, |w| w.pos).ok())
                .map(|at| region[at].new.saturating_sub(1))
                .fold(region[i].input, u8::max);
            if best > region[i].new {
                region[i].new = best;
                changed = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use sw_core::ChunkPos;

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, flat, get, of_kind, rules, stand};

    fn at(w: &SimpleWorld, x: i32, y: i32, z: i32) -> BlockState {
        w.block(BlockPos::new(x, y, z)).unwrap()
    }

    /// Water levels at y = 65 in the 9×9 window around (24, 24); `.` is air.
    fn water_window(w: &SimpleWorld) -> Vec<String> {
        (20..=28)
            .map(|z| {
                (20..=28)
                    .map(|x| match at(w, x, 65, z).fluid() {
                        Some((FluidKind::Water, level)) => char::from(b'0' + level),
                        _ => '.',
                    })
                    .collect()
            })
            .collect()
    }

    /// The diamond of levels around a source that has spread `radius` blocks.
    fn diamond(radius: i32) -> Vec<String> {
        (-4..=4_i32)
            .map(|z| {
                (-4..=4_i32)
                    .map(|x| match x.abs() + z.abs() {
                        d if d <= radius => char::from(b'0' + d as u8),
                        _ => '.',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn flood_fill_water() {
        // A walled 20×20 basin, source in the middle.
        let mut w = flat();
        for i in 14..=35 {
            for (x, z) in [(i, 14), (i, 35), (14, i), (35, i)] {
                w.place_block(BlockPos::new(x, 65, z), BlockState::STONE);
            }
        }
        w.place_block(BlockPos::new(24, 65, 24), BlockState::water(0));
        // Ticks 0..=t have run after t + 1 calls.
        w.run_ticks(5);
        assert_eq!(water_window(&w), diamond(0), "nothing moves before tick 5");
        w.run_ticks(1);
        assert_eq!(
            water_window(&w),
            [
                ".........",
                ".........",
                ".........",
                "....1....",
                "...101...",
                "....1....",
                ".........",
                ".........",
                ".........",
            ]
        );
        w.run_ticks(5);
        assert_eq!(
            water_window(&w),
            [
                ".........",
                ".........",
                "....2....",
                "...212...",
                "..21012..",
                "...212...",
                "....2....",
                ".........",
                ".........",
            ]
        );
        w.run_ticks(25);
        assert_eq!(
            water_window(&w),
            [
                ".7654567.",
                "765434567",
                "654323456",
                "543212345",
                "432101234",
                "543212345",
                "654323456",
                "765434567",
                ".7654567.",
            ]
        );
        w.run_ticks(60);
        assert_eq!(at(&w, 31, 65, 24), BlockState::water(7));
        assert_eq!(at(&w, 32, 65, 24), BlockState::AIR);
        let quiet = w.counters().scheduled_updates_run;
        w.run_ticks(50);
        assert_eq!(
            w.counters().scheduled_updates_run,
            quiet,
            "settled water is idle"
        );
    }

    #[test]
    fn water_falls_then_spreads() {
        let mut w = flat();
        // Source on a pillar top next to a drop.
        w.place_block(BlockPos::new(10, 67, 10), BlockState::water(0));
        w.run_ticks(6);
        assert_eq!(at(&w, 10, 66, 10), BlockState::water(1));
        assert_eq!(at(&w, 11, 67, 10), BlockState::AIR, "falling comes first");
        w.run_ticks(5);
        assert_eq!(at(&w, 10, 65, 10), BlockState::water(1));
        assert_eq!(at(&w, 11, 65, 10), BlockState::AIR);
        w.run_ticks(5);
        assert_eq!(at(&w, 11, 65, 10), BlockState::water(2));
        assert_eq!(at(&w, 10, 65, 9), BlockState::water(2));
    }

    #[test]
    fn a_waterfall_spreads_only_at_its_foot() {
        let mut w = flat();
        w.place_block(BlockPos::new(24, 95, 24), BlockState::water(0));
        w.run_ticks(400);
        let count = |y: i32| {
            let columns = (0..48).flat_map(|x| (0..48).map(move |z| (x, z)));
            columns
                .filter(|&(x, z)| at(&w, x, y, z).fluid().is_some())
                .count()
        };
        // The source spreads to its sides once it lies on water, and those fall too.
        assert_eq!(count(95), 5);
        for y in 66..95 {
            assert_eq!(count(y), 5, "at {y}");
        }
        assert!((100..200).contains(&count(65)), "{}", count(65));
    }

    #[test]
    fn fluids_do_not_mix_and_stop_at_the_world_floor() {
        let mut w = flat();
        w.place_block(BlockPos::new(11, 65, 10), BlockState::lava(2));
        w.place_block(BlockPos::new(10, 65, 10), BlockState::water(0));
        w.run_ticks(20);
        assert_eq!(at(&w, 11, 65, 10), BlockState::lava(2));

        let floor = w.ctx.cfg.world.min_y;
        w.place_block(BlockPos::new(40, floor, 40), BlockState::water(7));
        w.place_block(BlockPos::new(50, floor, 40), BlockState::SAND);
        w.run_ticks(200);
        let settled = w.counters().scheduled_updates_run;
        w.run_ticks(200);
        assert_eq!(w.counters().scheduled_updates_run, settled);
        assert_eq!(at(&w, 50, floor, 40), BlockState::SAND);
    }

    #[test]
    fn lava_cadence_30() {
        let mut w = flat();
        w.place_block(BlockPos::new(10, 65, 10), BlockState::lava(0));
        let mut radius = 0;
        for tick in 0..150 {
            w.run_ticks(1);
            if tick % 30 == 0 && tick > 0 {
                radius = (tick / 30).min(i32::from(MAX_LAVA_LEVEL));
            }
            for d in 1..=4 {
                let expected = if d <= radius {
                    BlockState::lava(d as u8)
                } else {
                    BlockState::AIR
                };
                assert_eq!(
                    at(&w, 10 + d, 65, 10),
                    expected,
                    "tick {tick}, distance {d}"
                );
            }
        }
    }

    #[test]
    fn sand_falls_and_lands() {
        let mut w = flat();
        w.place_block(BlockPos::new(10, 69, 10), BlockState::SAND);
        w.place_block(BlockPos::new(10, 70, 10), BlockState::GRAVEL);
        w.run_ticks(3);
        assert_eq!(at(&w, 10, 69, 10), BlockState::AIR);
        assert_eq!(
            of_kind(&w, EntityKind::FallingBlock)[0].block,
            Some(BlockState::SAND)
        );
        w.run_ticks(60);
        assert_eq!(at(&w, 10, 65, 10), BlockState::SAND);
        assert_eq!(at(&w, 10, 66, 10), BlockState::GRAVEL);
        assert_eq!(at(&w, 10, 67, 10), BlockState::AIR);
        assert!(w.entities().next().is_none());
        assert_eq!((w.counters().spawned, w.counters().removed), (2, 2));
    }

    #[test]
    fn falling_block_with_no_room_becomes_an_item() {
        let mut w = flat();
        // The block lands inside a full water source, which it cannot replace.
        w.place_block(BlockPos::new(10, 65, 10), BlockState::water(0));
        w.place_block(BlockPos::new(10, 67, 10), BlockState::SAND);
        w.run_ticks(40);
        assert_eq!(at(&w, 10, 65, 10), BlockState::water(0));
        let item = of_kind(&w, EntityKind::Item)[0].item.unwrap();
        assert_eq!(item.kind, ItemKind::from_block(BlockState::SAND));
    }

    /// Wires at x = 11..=10 + `n`, settled.
    fn wire_line(n: i32) -> SimpleWorld {
        let mut w = flat();
        for x in 11..=10 + n {
            w.place_block(BlockPos::new(x, 65, 10), BlockState::wire(0));
        }
        w.run_ticks(5);
        w
    }

    fn powers(w: &SimpleWorld, n: i32) -> Vec<u8> {
        (11..=10 + n)
            .map(|x| at(w, x, 65, 10).wire_power().unwrap())
            .collect()
    }

    fn line_power(n: i32) -> Vec<u8> {
        (0..n).map(|k| (15 - k).max(0) as u8).collect()
    }

    #[test]
    fn signal_line_20_blocks() {
        let mut w = wire_line(20);
        let source = BlockPos::new(10, 65, 10);
        w.place_block(source, BlockState::SIGNAL_SOURCE);
        w.run_ticks(1);
        assert_eq!(powers(&w, 20), vec![0; 20], "tick N only schedules");
        w.run_ticks(1);
        assert_eq!(powers(&w, 20), line_power(20), "tick N+1 powers 15 blocks");
        w.run_ticks(1);
        assert_eq!(powers(&w, 20), line_power(20));

        w.place_block(source, BlockState::AIR);
        w.run_ticks(2);
        assert_eq!(powers(&w, 20), vec![0; 20]);
    }

    #[test]
    fn wires_beyond_the_step_limit_update_next_tick() {
        let mut w = SimpleWorld::flat(
            crate::testutil::config_with(|c| c.limits.signal_propagation_blocks = 5),
            8,
            64,
        );
        for x in 11..=20 {
            w.place_block(BlockPos::new(x, 65, 10), BlockState::wire(0));
        }
        w.run_ticks(5);
        w.place_block(BlockPos::new(10, 65, 10), BlockState::SIGNAL_SOURCE);
        w.run_ticks(2);
        assert_eq!(powers(&w, 10), [15, 14, 13, 12, 11, 10, 0, 0, 0, 0]);
        w.run_ticks(1);
        assert_eq!(powers(&w, 10), line_power(10));
    }

    #[test]
    fn two_sources_on_one_line_settle() {
        // Each source is out of the region of updates near the other one.
        let mut w = wire_line(24);
        w.place_block(BlockPos::new(10, 65, 10), BlockState::SIGNAL_SOURCE);
        w.place_block(BlockPos::new(35, 65, 10), BlockState::SIGNAL_SOURCE);
        w.run_ticks(3);
        let expected: Vec<u8> = (1..=24).map(|k: u8| (16 - k.min(25 - k)).max(1)).collect();
        assert_eq!(powers(&w, 24), expected);
        w.place_block(BlockPos::new(30, 66, 10), BlockState::STONE);
        w.place_block(BlockPos::new(22, 66, 10), BlockState::STONE);
        for _ in 0..5 {
            w.run_ticks(1);
            assert_eq!(powers(&w, 24), expected);
        }
        let quiet = w.counters().scheduled_updates_run;
        w.run_ticks(20);
        assert_eq!(w.counters().scheduled_updates_run, quiet);
    }

    #[test]
    fn signal_ignites_tnt() {
        let mut w = wire_line(3);
        let r = rules(&w);
        w.place_block(BlockPos::new(13, 65, 11), BlockState::TNT);
        w.place_block(BlockPos::new(10, 65, 11), BlockState::TNT);
        w.run_ticks(3);
        assert_eq!(at(&w, 13, 65, 11), BlockState::TNT, "unpowered wire");
        w.place_block(BlockPos::new(10, 65, 10), BlockState::SIGNAL_SOURCE);
        w.run_ticks(2);
        assert_eq!(at(&w, 13, 65, 11), BlockState::AIR);
        assert_eq!(at(&w, 10, 65, 11), BlockState::TNT, "only wires ignite TNT");
        let primed = of_kind(&w, EntityKind::PrimedTnt);
        assert_eq!(primed.len(), 1);
        assert_eq!(primed[0].fuse, r.tnt_fuse);
        assert_eq!(primed[0].pos, DVec3::new(13.5, GROUND, 11.5));
    }

    #[test]
    fn updates_at_an_unreadable_seam_change_nothing_there() {
        let mut w = flat();
        w.mark_unreadable(ChunkPos::new(1, 0));
        w.place_block(BlockPos::new(15, 65, 8), BlockState::water(0));
        w.run_ticks(12);
        assert_eq!(at(&w, 14, 65, 8), BlockState::water(1));
        assert!(w.outbox().is_empty());
        let p = stand(&mut w, 1, EntityKind::Player, 8.0, 20.0);
        assert_eq!(get(&w, p).pos.y, GROUND);
    }
}
