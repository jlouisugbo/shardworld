use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::{btree_set, vec};
use proptest::prelude::*;
use sw_core::{ChunkPos, ChunkRect};
use sw_islands::{BuildError, BuilderScratch, IslandPlan, build_islands};

const EVERYWHERE: ChunkRect = ChunkRect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);

fn pos(x: i32, z: i32) -> ChunkPos {
    ChunkPos::new(x, z)
}

fn square(from: i32, to: i32) -> Vec<ChunkPos> {
    (from..to)
        .flat_map(|x| (from..to).map(move |z| pos(x, z)))
        .collect()
}

fn plan(
    active: &[ChunkPos],
    b: i32,
    owned: ChunkRect,
    loaded: &[ChunkPos],
) -> Result<IslandPlan, BuildError> {
    let mut out = IslandPlan::default();
    build_islands(
        active,
        b,
        owned,
        loaded.iter().copied(),
        &|_| 1,
        &mut BuilderScratch::default(),
        &mut out,
    )?;
    Ok(out)
}

fn active_of(plan: &IslandPlan) -> Vec<Vec<ChunkPos>> {
    plan.islands.iter().map(|i| i.active.clone()).collect()
}

/// The chunks that `from` reaches in steps of at most `step`.
fn reachable(active: &BTreeSet<ChunkPos>, from: ChunkPos, step: i32) -> BTreeSet<ChunkPos> {
    let mut seen = BTreeSet::from([from]);
    let mut todo = vec![from];
    while let Some(c) = todo.pop() {
        for near in around(c, step) {
            if active.contains(&near) && seen.insert(near) {
                todo.push(near);
            }
        }
    }
    seen
}

fn around(c: ChunkPos, d: i32) -> impl Iterator<Item = ChunkPos> {
    (-d..=d).flat_map(move |dx| (-d..=d).map(move |dz| c.offset(dx, dz)))
}

/// A direct, slow transcription of the definition.
fn reference(
    active: &BTreeSet<ChunkPos>,
    b: i32,
    owned: ChunkRect,
    loaded: &BTreeSet<ChunkPos>,
) -> Vec<(Vec<ChunkPos>, Vec<ChunkPos>)> {
    let mut left = active.clone();
    let mut islands = Vec::new();
    while let Some(first) = left.pop_first() {
        let island = reachable(active, first, 2 * b);
        left.retain(|c| !island.contains(c));
        let footprint: BTreeSet<_> = island
            .iter()
            .flat_map(|c| around(*c, b))
            .filter(|c| owned.contains(*c) && loaded.contains(c))
            .collect();
        islands.push((
            island.into_iter().collect(),
            footprint.into_iter().collect(),
        ));
    }
    islands
}

#[derive(Clone, Debug)]
struct World {
    active: BTreeSet<ChunkPos>,
    b: i32,
    owned: ChunkRect,
    loaded: BTreeSet<ChunkPos>,
}

impl World {
    fn plan(&self) -> IslandPlan {
        let active: Vec<_> = self.active.iter().copied().collect();
        let loaded: Vec<_> = self.loaded.iter().copied().collect();
        plan(&active, self.b, self.owned, &loaded).expect("valid input")
    }
}

/// Up to 2,000 active chunks in a 200x200 area that sticks out of the owned rectangle, with some
/// chunks not loaded.
fn world() -> impl Strategy<Value = World> {
    let chunk = || (-100..100, -100..100).prop_map(|(x, z)| pos(x, z));
    (
        btree_set(chunk(), 0..2000),
        1..=2,
        (-110..0, -110..0, 0..110, 0..110),
        btree_set(chunk(), 0..2000),
    )
        .prop_map(|(active, b, (x0, z0, x1, z1), missing)| World {
            active,
            b,
            owned: ChunkRect::new(x0, z0, x1, z1),
            loaded: square(-105, 105)
                .into_iter()
                .filter(|c| !missing.contains(c))
                .collect(),
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn matches_reference(w in world()) {
        let plan = w.plan();
        let got: Vec<_> = plan.islands.into_iter().map(|i| (i.active, i.footprint)).collect();
        prop_assert_eq!(got, reference(&w.active, w.b, w.owned, &w.loaded));
    }

    #[test]
    fn no_chunk_in_two_islands(w in world()) {
        let plan = w.plan();
        let all: Vec<_> = plan.islands.iter().flat_map(|i| i.active.iter().copied()).collect();
        let distinct: BTreeSet<_> = all.iter().copied().collect();
        prop_assert_eq!(all.len(), distinct.len());
        prop_assert_eq!(distinct, w.active);
    }

    #[test]
    fn footprints_disjoint(w in world()) {
        let mut seen = BTreeSet::new();
        for island in w.plan().islands {
            for c in island.footprint {
                prop_assert!(seen.insert(c), "{:?} is in two footprints", c);
            }
        }
    }

    #[test]
    fn close_active_chunks_share_island(w in world()) {
        let plan = w.plan();
        let island_of: BTreeMap<_, _> = plan
            .islands
            .iter()
            .flat_map(|i| i.active.iter().map(|c| (*c, i.number)))
            .collect();
        for (c, number) in &island_of {
            for near in around(*c, 2 * w.b) {
                if let Some(other) = island_of.get(&near) {
                    prop_assert_eq!(number, other);
                }
            }
        }
    }

    #[test]
    fn numbering_independent_of_input_order(
        (chunks, shuffled) in vec((-100..100, -100..100), 0..2000)
            .prop_flat_map(|v| (Just(v.clone()), Just(v).prop_shuffle())),
    ) {
        let build = |chunks: Vec<(i32, i32)>| {
            let mut active: Vec<_> = chunks.into_iter().map(|(x, z)| pos(x, z)).collect();
            active.sort_unstable();
            active.dedup();
            plan(&active, 1, EVERYWHERE, &active).expect("valid input")
        };
        prop_assert_eq!(build(chunks), build(shuffled));
    }

    #[test]
    fn reused_buffers_do_not_affect_the_plan(worlds in vec(world(), 1..4)) {
        let mut scratch = BuilderScratch::default();
        let mut out = IslandPlan::default();
        for w in worlds {
            let active: Vec<_> = w.active.iter().copied().collect();
            build_islands(
                &active, w.b, w.owned, w.loaded.iter().copied(), &|_| 1, &mut scratch, &mut out,
            ).expect("valid input");
            prop_assert_eq!(&out, &w.plan());
        }
    }
}

#[test]
fn example_from_design() {
    let active = [pos(89, 18), pos(90, 18), pos(93, 18)];
    let plan = plan(&active, 1, EVERYWHERE, &square(0, 100)).expect("valid input");
    assert_eq!(
        active_of(&plan),
        [vec![pos(89, 18), pos(90, 18)], vec![pos(93, 18)]]
    );
}

#[test]
fn chunks_join_at_exactly_twice_the_buffer() {
    for b in 0..4 {
        for (dx, dz) in [(1, 0), (0, 1), (1, 1), (1, -1)] {
            let joined = |d: i32| {
                let mut active = [pos(0, 0), pos(d * dx, d * dz)];
                active.sort_unstable();
                let plan = plan(&active, b, EVERYWHERE, &[]).expect("valid input");
                plan.islands.len() == 1
            };
            assert!(b == 0 || joined(2 * b), "b={b} direction=({dx},{dz})");
            assert!(!joined(2 * b + 1), "b={b} direction=({dx},{dz})");
        }
    }
}

#[test]
fn footprint_clipped_at_owned_rect() {
    let owned = ChunkRect::new(0, 0, 4, 4);
    let plan = plan(&[pos(0, 3)], 1, owned, &square(-5, 10)).expect("valid input");
    assert_eq!(
        plan.islands[0].footprint,
        [pos(0, 2), pos(0, 3), pos(1, 2), pos(1, 3)]
    );
}

#[test]
fn footprint_leaves_out_chunks_that_are_not_loaded() {
    let plan = plan(
        &[pos(0, 0)],
        1,
        EVERYWHERE,
        &[pos(0, 0), pos(0, 1), pos(2, 0)],
    )
    .expect("valid input");
    assert_eq!(plan.islands[0].footprint, [pos(0, 0), pos(0, 1)]);
}

#[test]
fn no_active_chunks_give_no_islands() {
    let plan = plan(&[], 1, EVERYWHERE, &square(0, 3)).expect("valid input");
    assert_eq!(plan, IslandPlan::default());
}

#[test]
fn works_at_the_coordinate_limits() {
    let (lo, hi) = (i32::MIN, i32::MAX);
    let corners = [pos(lo, lo), pos(lo, hi), pos(hi, lo), pos(hi, hi)];
    let plan = plan(&corners, 2, EVERYWHERE, &corners).expect("valid input");
    assert_eq!(active_of(&plan), corners.map(|c| vec![c]));
    // The owned rectangle is half open, so it cannot reach the largest coordinate.
    let writable: Vec<_> = plan.islands.iter().map(|i| i.footprint.len()).collect();
    assert_eq!(writable, [1, 0, 0, 0]);
}

#[test]
fn schedule_is_heaviest_first_then_by_number() {
    let active = [pos(0, 0), pos(10, 0), pos(20, 0), pos(20, 1), pos(30, 0)];
    let weight = |c: ChunkPos| match c.x {
        10 => 7,
        20 => 5,
        30 => u64::MAX,
        _ => 7,
    };
    let mut out = IslandPlan::default();
    build_islands(
        &active,
        1,
        EVERYWHERE,
        active,
        &weight,
        &mut BuilderScratch::default(),
        &mut out,
    )
    .expect("valid input");
    let weights: Vec<_> = out.islands.iter().map(|i| i.weight).collect();
    assert_eq!(weights, [7, 7, 10, u64::MAX]);
    assert_eq!(out.schedule, [3, 2, 0, 1]);
}

#[test]
fn invalid_input_is_rejected_and_leaves_no_stale_plan() {
    let (a, b) = (pos(0, 0), pos(0, 1));
    let mut scratch = BuilderScratch::default();
    let mut out = IslandPlan::default();
    let mut build = |active: &[ChunkPos], buffer, loaded: &[ChunkPos]| {
        build_islands(&[a], 1, EVERYWHERE, [a], &|_| 1, &mut scratch, &mut out)
            .expect("valid input");
        let result = build_islands(
            active,
            buffer,
            EVERYWHERE,
            loaded.iter().copied(),
            &|_| 1,
            &mut scratch,
            &mut out,
        );
        (result, out.clone())
    };
    let empty = IslandPlan::default();
    for (active, buffer, loaded, error) in [
        (&[a, b][..], -1, &[a, b][..], BuildError::NegativeBuffer),
        (&[b, a], 1, &[a, b], BuildError::ActiveNotSorted),
        (&[a, a], 1, &[a, b], BuildError::ActiveNotSorted),
        (&[a, b], 1, &[b, a], BuildError::LoadedNotSorted),
        (&[a, b], 1, &[b, b], BuildError::LoadedNotSorted),
    ] {
        assert_eq!(build(active, buffer, loaded), (Err(error), empty.clone()));
    }
}

#[test]
fn a_repeated_build_reuses_its_buffers() {
    let active = [pos(0, 0), pos(10, 0), pos(20, 0), pos(20, 1)];
    let loaded = square(0, 30);
    let mut scratch = BuilderScratch::default();
    let mut out = IslandPlan::default();
    let mut build = |active: &[ChunkPos]| {
        let loaded = loaded.iter().copied();
        build_islands(
            active,
            1,
            EVERYWHERE,
            loaded,
            &|_| 1,
            &mut scratch,
            &mut out,
        )
        .expect("valid input");
        out.islands
            .iter()
            .map(|i| (i.active.as_ptr() as usize, i.footprint.as_ptr() as usize))
            .collect::<Vec<_>>()
    };
    let first = build(&active);
    assert_eq!(build(&active), first);
    // Islands that disappear for a while keep their buffers too.
    build(&active[..1]);
    assert_eq!(build(&active), first);
}
