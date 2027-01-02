use rand_core::RngCore;
use sw_core::{BlockPos, ChunkPos, SECTION_HEIGHT, StreamKind, WorldRng, rng};
use sw_world::BlockState;

use crate::blocks::set_block_notify;
use crate::config::RulesConfig;
use crate::geom::{face_neighbors, unit_draw};
use crate::view::{IntentCause, IslandView, OutboxEntry};

const RIPE_WHEAT_AGE: u8 = 7;

pub(crate) fn run<V: IslandView>(v: &mut V, rules: &RulesConfig) {
    let sections = v.sections_per_chunk();
    let per_section = v.ctx().cfg.content.random_ticks_per_section;
    let min_y = v.ctx().cfg.world.min_y;
    let mut next = 0;
    while let Some(&chunk) = v.active_chunks().get(next) {
        next += 1;
        // One stream per chunk, because island membership changes over time.
        let kind = StreamKind::ChunkRandomTick;
        let mut r = rng(v.world_seed(), v.tick(), kind, chunk.stream_id());
        for section in 0..sections {
            for _ in 0..per_section {
                let pos = random_pos(chunk, min_y + section * SECTION_HEIGHT, r.next_u32());
                tick_block(v, rules, pos, &mut r);
            }
        }
        v.counters().random_ticks += u64::from(per_section) * sections as u64;
    }
}

fn random_pos(chunk: ChunkPos, section_y: i32, draw: u32) -> BlockPos {
    let nibble = |shift: u32| (draw >> shift & 15) as i32;
    BlockPos::new(
        chunk.min_block_x() + nibble(0),
        section_y + nibble(8),
        chunk.min_block_z() + nibble(4),
    )
}

fn tick_block<V: IslandView>(v: &mut V, rules: &RulesConfig, pos: BlockPos, r: &mut WorldRng) {
    let Some(state) = v.block(pos) else {
        return;
    };
    if let Some(age) = state.wheat_age() {
        if age < RIPE_WHEAT_AGE && unit_draw(r) < rules.crop_growth_chance {
            set_block_notify(v, pos, BlockState::wheat(age + 1));
        }
    } else if state == BlockState::FIRE {
        if unit_draw(r) < rules.fire_burnout_chance {
            set_block_notify(v, pos, BlockState::AIR);
        } else {
            spread_fire(v, rules, pos, r);
        }
    } else if state == BlockState::OAK_LEAVES
        && !has_log_nearby(v, pos, rules.leaf_decay_radius)
        && unit_draw(r) < rules.leaf_decay_chance
    {
        set_block_notify(v, pos, BlockState::AIR);
    }
}

fn spread_fire<V: IslandView>(v: &mut V, rules: &RulesConfig, pos: BlockPos, r: &mut WorldRng) {
    for n in face_neighbors(pos) {
        let Some(expected) = v.block(n).filter(|s| s.info().flammable) else {
            continue;
        };
        if unit_draw(r) >= rules.fire_spread_chance {
            continue;
        }
        if v.is_owned(n.chunk()) {
            set_block_notify(v, n, BlockState::FIRE);
        } else {
            v.push_outbox(OutboxEntry::BlockIntent {
                pos: n,
                expected,
                new: BlockState::FIRE,
                cause: IntentCause::Fire,
            });
        }
    }
}

/// Unreadable blocks count as logs, so leaves never decay on missing information.
fn has_log_nearby<V: IslandView>(v: &V, pos: BlockPos, radius: i32) -> bool {
    let range = -radius..=radius;
    range.clone().any(|dx| {
        range.clone().any(|dy| {
            range.clone().any(|dz| {
                v.block(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz))
                    .is_none_or(|s| s == BlockState::OAK_LOG)
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{config, config_with, rules};

    /// A field with wheat, a fire among planks and leaves with and without a log.
    fn garden(seed: u64) -> SimpleWorld {
        let mut w = SimpleWorld::flat(config_with(|c| c.run.seed = seed), 2, 64);
        for x in 0..16 {
            for z in 0..16 {
                w.place_block(BlockPos::new(x, 65, z), BlockState::wheat(0));
                w.place_block(BlockPos::new(x + 16, 65, z), BlockState::OAK_PLANKS);
                w.place_block(BlockPos::new(x, 70, z + 16), BlockState::OAK_LEAVES);
            }
        }
        w.place_block(BlockPos::new(24, 66, 8), BlockState::FIRE);
        w
    }

    #[test]
    fn random_ticks_deterministic() {
        let (mut a, mut b, mut other) = (garden(1), garden(1), garden(2));
        assert_eq!(
            a.hash(),
            other.hash(),
            "the start does not depend on the seed"
        );
        for _ in 0..10 {
            for w in [&mut a, &mut b, &mut other] {
                w.run_ticks(50);
            }
            assert_eq!(a.hash(), b.hash());
            assert_ne!(a.hash(), other.hash());
        }
        let per_tick = 4 * 24 * 3;
        assert_eq!(a.counters().random_ticks, 500 * per_tick);
    }

    /// Ticks one block `n` times with a fresh stream each time and counts the outcomes.
    fn outcomes(
        w: &mut SimpleWorld,
        pos: BlockPos,
        start: BlockState,
        n: u64,
        changed: impl Fn(&SimpleWorld) -> bool,
    ) -> f64 {
        let r = rules(w);
        let mut count = 0_u32;
        for i in 0..n {
            w.set_block(pos, start);
            let mut stream = rng(7, w.tick(), StreamKind::Test, i);
            tick_block(w, &r, pos, &mut stream);
            count += u32::from(changed(w));
        }
        f64::from(count) / n as f64
    }

    #[test]
    fn crops_fire_and_leaves_follow_their_chances() {
        let mut w = SimpleWorld::flat(config(), 2, 64);
        let r = rules(&w);
        let p = BlockPos::new(10, 65, 10);
        let grown = outcomes(&mut w, p, BlockState::wheat(3), 4000, |w| {
            w.block(p) == Some(BlockState::wheat(4))
        });
        assert!((grown - r.crop_growth_chance).abs() < 0.03);
        let ripe = outcomes(&mut w, p, BlockState::wheat(7), 100, |w| {
            w.block(p) != Some(BlockState::wheat(7))
        });
        assert_eq!(ripe, 0.0);
        let out = outcomes(&mut w, p, BlockState::FIRE, 4000, |w| {
            w.block(p) == Some(BlockState::AIR)
        });
        assert!((out - r.fire_burnout_chance).abs() < 0.03);
        let decayed = outcomes(&mut w, p, BlockState::OAK_LEAVES, 4000, |w| {
            w.block(p) == Some(BlockState::AIR)
        });
        assert!((decayed - r.leaf_decay_chance).abs() < 0.03);
        w.set_block(BlockPos::new(14, 69, 6), BlockState::OAK_LOG);
        let kept = outcomes(&mut w, p, BlockState::OAK_LEAVES, 100, |w| {
            w.block(p) == Some(BlockState::AIR)
        });
        assert_eq!(kept, 0.0);
    }

    #[test]
    fn fire_spreads_to_flammable_neighbors() {
        let mut w = SimpleWorld::flat(config(), 2, 64);
        let r = rules(&w);
        let (fire, planks) = (BlockPos::new(10, 65, 10), BlockPos::new(11, 65, 10));
        let n = 4000;
        let spread = outcomes(&mut w, fire, BlockState::FIRE, 1, |_| false);
        assert_eq!(spread, 0.0);
        let mut lit = 0_u32;
        for i in 0..n {
            w.set_block(fire, BlockState::FIRE);
            w.set_block(planks, BlockState::OAK_PLANKS);
            let mut stream = rng(7, w.tick(), StreamKind::Test, i);
            tick_block(&mut w, &r, fire, &mut stream);
            lit += u32::from(w.block(planks) == Some(BlockState::FIRE));
        }
        let expected = (1.0 - r.fire_burnout_chance) * r.fire_spread_chance;
        assert!((f64::from(lit) / n as f64 - expected).abs() < 0.02);
    }
}
