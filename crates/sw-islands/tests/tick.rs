use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::time::Duration;

use proptest::collection::btree_set;
use proptest::prelude::*;
use proptest::sample::Index;
use rayon::{ThreadPool, ThreadPoolBuilder};
use sw_core::{ChunkPos, ChunkRect};
use sw_islands::{
    BuilderScratch, ChunkMap, IslandChunks, IslandPanic, IslandPlan, IslandSpec, Mode, TickError,
    build_islands, tick_islands,
};

/// A chunk that cannot be cloned by accident.
#[derive(Debug, PartialEq, Eq)]
struct Cell {
    blocks: u64,
    entities: Vec<u64>,
}

type Cells = BTreeMap<ChunkPos, (u64, Vec<u64>)>;

fn pos(x: i32, z: i32) -> ChunkPos {
    ChunkPos::new(x, z)
}

fn mix(a: u64, b: u64) -> u64 {
    let x = (a ^ b.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^ (x >> 31)
}

fn seeded(c: ChunkPos) -> Cell {
    let blocks = mix(c.x as u64, c.z as u64);
    Cell {
        blocks,
        entities: (0..blocks % 3).map(|i| mix(blocks, i)).collect(),
    }
}

fn world_of(positions: impl IntoIterator<Item = ChunkPos>) -> ChunkMap<Cell> {
    let mut world = ChunkMap::new();
    for c in positions {
        world.insert(c, seeded(c)).expect("distinct positions");
    }
    world
}

fn cells(world: &ChunkMap<Cell>) -> Cells {
    let cells: Cells = world
        .positions()
        .map(|c| {
            let cell = world.get(c).expect("listed");
            (c, (cell.blocks, cell.entities.clone()))
        })
        .collect();
    assert_eq!(cells.len(), world.len());
    cells
}

/// Chunk access, so that the same tick can run on an island's piece and on a plain map.
trait Chunks {
    fn at(&mut self, c: ChunkPos) -> Option<&mut Cell>;
}

impl Chunks for IslandChunks<'_, Cell> {
    fn at(&mut self, c: ChunkPos) -> Option<&mut Cell> {
        self.get_mut(c)
    }
}

/// The reference: the whole world, with access limited to one footprint.
struct InPlace<'a> {
    world: &'a mut BTreeMap<ChunkPos, Cell>,
    footprint: &'a [ChunkPos],
}

impl Chunks for InPlace<'_> {
    fn at(&mut self, c: ChunkPos) -> Option<&mut Cell> {
        self.footprint
            .contains(&c)
            .then(|| self.world.get_mut(&c))?
    }
}

/// Every active chunk reads and writes all chunks within `b`, in an order that matters, and sends
/// its entities to one of them. Returns a digest of everything read.
fn churn(tick: u64, b: i32, island: &IslandSpec, chunks: &mut impl Chunks) -> u64 {
    let mut random = mix(tick, u64::from(island.number));
    for c in &island.active {
        let mut leaving = chunks
            .at(*c)
            .map(|cell| std::mem::take(&mut cell.entities))
            .unwrap_or_default();
        for dx in -b..=b {
            for dz in -b..=b {
                if let Some(near) = chunks.at(c.offset(dx, dz)) {
                    random = mix(random, near.blocks);
                    near.blocks = mix(near.blocks, random);
                    if random.is_multiple_of(4) {
                        near.entities.append(&mut leaving);
                    }
                }
            }
        }
        if let Some(home) = chunks.at(*c) {
            home.entities.append(&mut leaving);
        }
    }
    random
}

fn entities(cells: &Cells) -> Vec<u64> {
    let mut all: Vec<u64> = cells.values().flat_map(|(_, e)| e.clone()).collect();
    all.sort_unstable();
    all
}

#[derive(Clone, Debug)]
struct Setup {
    loaded: Vec<ChunkPos>,
    b: i32,
    plan: IslandPlan,
}

/// Random active chunks in an area that sticks out of the owned rectangle and has gaps, planned
/// by the real `build_islands`.
fn setup() -> impl Strategy<Value = Setup> {
    let chunk = || (-30..30, -30..30).prop_map(|(x, z)| pos(x, z));
    (
        btree_set(chunk(), 0..250),
        1..=2,
        (-35..-10, -35..-10, 10..35, 10..35),
        btree_set(chunk(), 0..300),
    )
        .prop_map(|(active, b, (x0, z0, x1, z1), missing)| {
            let loaded: Vec<_> = (-32..32)
                .flat_map(|x| (-32..32).map(move |z| pos(x, z)))
                .filter(|c| !missing.contains(c))
                .collect();
            let active: Vec<_> = active.into_iter().collect();
            let owned = ChunkRect::new(x0, z0, x1, z1);
            let plan = plan_of(&active, b, owned, &loaded);
            Setup { loaded, b, plan }
        })
}

fn plan_of(active: &[ChunkPos], b: i32, owned: ChunkRect, loaded: &[ChunkPos]) -> IslandPlan {
    let mut plan = IslandPlan::default();
    build_islands(
        active,
        b,
        owned,
        loaded.iter().copied(),
        &|c| mix(c.x as u64, c.z as u64) % 100,
        &mut BuilderScratch::default(),
        &mut plan,
    )
    .expect("valid input");
    plan
}

fn pool(threads: usize) -> ThreadPool {
    ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .expect("thread pool")
}

fn shuffled(numbers: &[u32], picks: &[Index]) -> Vec<u32> {
    let mut left = numbers.to_vec();
    (0..left.len())
        .map(|i| left.swap_remove(picks[i % picks.len()].index(left.len())))
        .collect()
}

const TICKS: u64 = 3;

fn run(setup: &Setup, plan: &IslandPlan, mode: Mode) -> (Cells, Vec<Vec<u64>>) {
    let mut world = world_of(setup.loaded.iter().copied());
    let outputs = (0..TICKS)
        .map(|t| {
            tick_islands(&mut world, plan, mode, |island, chunks| {
                churn(t, setup.b, island, chunks)
            })
            .expect("the plan fits")
            .into_iter()
            .map(|output| output.expect("no panic"))
            .collect()
        })
        .collect();
    (cells(&world), outputs)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn parallel_equals_in_place_in_any_order(
        setup in setup(),
        picks in proptest::collection::vec(any::<Index>(), 16),
    ) {
        let order = shuffled(&setup.plan.schedule, &picks);
        let mut world: BTreeMap<_, _> = setup.loaded.iter().map(|c| (*c, seeded(*c))).collect();
        let mut expected_outputs = Vec::new();
        for t in 0..TICKS {
            let mut outputs = vec![0; order.len()];
            for n in &order {
                let island = &setup.plan.islands[*n as usize];
                let mut chunks = InPlace { world: &mut world, footprint: &island.footprint };
                outputs[*n as usize] = churn(t, setup.b, island, &mut chunks);
            }
            expected_outputs.push(outputs);
        }
        let expected: Cells =
            world.into_iter().map(|(c, cell)| (c, (cell.blocks, cell.entities))).collect();
        let start = cells(&world_of(setup.loaded.iter().copied()));
        prop_assert_eq!(entities(&expected), entities(&start));

        let sequential = run(&setup, &setup.plan, Mode::Sequential);
        prop_assert_eq!(&sequential, &(expected, expected_outputs));

        let shuffled_plan = IslandPlan { schedule: order, ..setup.plan.clone() };
        for threads in [1, 2, 3, 8, 32] {
            let pool = pool(threads);
            for plan in [&setup.plan, &shuffled_plan] {
                let parallel = pool.install(|| run(&setup, plan, Mode::Parallel));
                prop_assert_eq!(&parallel, &sequential, "{} threads", threads);
            }
        }
    }

    #[test]
    fn chunks_outside_every_footprint_are_untouched(setup in setup()) {
        let (after, _) = run(&setup, &setup.plan, Mode::Parallel);
        let before = cells(&world_of(setup.loaded.iter().copied()));
        prop_assert!(after.keys().eq(before.keys()));
        let named: Vec<_> = setup.plan.islands.iter().flat_map(|i| &i.footprint).collect();
        for (c, cell) in &before {
            if !named.contains(&c) {
                prop_assert_eq!(&after[c], cell);
            }
        }
    }

    #[test]
    fn a_panic_loses_no_chunk(setup in setup(), pick in any::<Index>()) {
        prop_assume!(!setup.plan.islands.is_empty());
        let bad = pick.index(setup.plan.islands.len());
        let tick = |island: &IslandSpec, chunks: &mut IslandChunks<'_, Cell>| {
            let output = churn(0, setup.b, island, chunks);
            assert!(island.number as usize != bad, "island {bad} is broken");
            output
        };
        let mut results = Vec::new();
        for mode in [Mode::Sequential, Mode::Parallel] {
            let mut world = world_of(setup.loaded.iter().copied());
            let outputs = tick_islands(&mut world, &setup.plan, mode, tick).expect("the plan fits");
            for (n, output) in outputs.iter().enumerate() {
                let expected = IslandPanic {
                    island: bad as u32,
                    message: format!("island {bad} is broken"),
                };
                prop_assert_eq!(output.as_ref().err(), (n == bad).then_some(&expected));
            }
            results.push((cells(&world), outputs));
        }
        prop_assert_eq!(&results[0], &results[1]);
        // The panic came after the last write, so this is also the world of a clean tick.
        let mut world = world_of(setup.loaded.iter().copied());
        tick_islands(&mut world, &setup.plan, Mode::Sequential, |island, chunks| {
            churn(0, setup.b, island, chunks)
        })
        .expect("the plan fits");
        prop_assert_eq!(&results[0].0, &cells(&world));
    }
}

/// 64 groups of players that never meet, for 200 ticks.
#[test]
fn many_islands_stay_equal_over_many_ticks() {
    let square = |side: i32| (0..side).flat_map(move |x| (0..side).map(move |z| pos(x, z)));
    let loaded: Vec<_> = square(48).collect();
    let active: Vec<_> = square(48).filter(|c| c.x % 6 < 3 && c.z % 6 < 3).collect();
    let plan = plan_of(&active, 1, ChunkRect::new(0, 0, 48, 48), &loaded);
    assert_eq!(plan.islands.len(), 64);
    let run = |mode| {
        let mut world = world_of(loaded.iter().copied());
        let outputs: Vec<_> = (0..200)
            .map(|t| tick_islands(&mut world, &plan, mode, |i, chunks| churn(t, 1, i, chunks)))
            .collect();
        (cells(&world), outputs)
    };
    let sequential = run(Mode::Sequential);
    for threads in [2, 8, 32] {
        assert!(pool(threads).install(|| run(Mode::Parallel)) == sequential);
    }
}

fn island(number: u32, footprint: &[ChunkPos]) -> IslandSpec {
    IslandSpec {
        number,
        active: footprint.to_vec(),
        footprint: footprint.to_vec(),
        weight: 1,
    }
}

fn hand_made(footprints: &[&[ChunkPos]]) -> IslandPlan {
    IslandPlan {
        islands: (0..).zip(footprints).map(|(n, f)| island(n, f)).collect(),
        schedule: (0..footprints.len() as u32).collect(),
    }
}

#[test]
fn a_bad_plan_is_refused_and_changes_nothing() {
    let (a, b, c) = (pos(-1, 0), pos(0, -1), pos(0, 0));
    let missing = pos(5, 5);
    let good = hand_made(&[&[a], &[b, c]]);
    let with_schedule = |schedule: &[u32]| IslandPlan {
        schedule: schedule.to_vec(),
        ..good.clone()
    };
    let mut renumbered = good.clone();
    renumbered.islands[1].number = 0;
    let cases = [
        (hand_made(&[&[a, b], &[b, c]]), TickError::Shared(b)),
        (
            hand_made(&[&[a, c], &[b, missing]]),
            TickError::NotLoaded(missing),
        ),
        (
            hand_made(&[&[a], &[b, b]]),
            TickError::FootprintNotSorted { island: 1 },
        ),
        (
            hand_made(&[&[a], &[c, b]]),
            TickError::FootprintNotSorted { island: 1 },
        ),
        (
            renumbered,
            TickError::WrongNumber {
                index: 1,
                number: 0,
            },
        ),
        (with_schedule(&[1]), TickError::BadSchedule),
        (with_schedule(&[1, 1]), TickError::BadSchedule),
        (with_schedule(&[0, 2]), TickError::BadSchedule),
        (with_schedule(&[0, 1, 0]), TickError::BadSchedule),
    ];
    for (plan, error) in cases {
        for mode in [Mode::Sequential, Mode::Parallel] {
            let mut world = world_of([a, b, c]);
            let before = cells(&world);
            let result = tick_islands(&mut world, &plan, mode, |_, chunks| {
                for (_, cell) in chunks.iter_mut() {
                    cell.blocks = 0;
                }
            });
            assert_eq!(result, Err(error));
            assert_eq!(cells(&world), before, "{error}");
        }
    }
}

#[test]
fn an_empty_plan_changes_nothing() {
    for mode in [Mode::Sequential, Mode::Parallel] {
        let mut world = world_of([pos(0, 0)]);
        let outputs = tick_islands(&mut world, &IslandPlan::default(), mode, |_, _| ());
        assert_eq!(outputs, Ok(vec![]));
        assert_eq!(cells(&world), cells(&world_of([pos(0, 0)])));
    }
}

#[test]
fn a_tick_sees_exactly_its_footprint() {
    let (a, b, c) = (pos(-1, 7), pos(0, -1), pos(0, 0));
    let mut world = world_of([a, b, c]);
    let plan = hand_made(&[&[a, b], &[c]]);
    let outputs = tick_islands(&mut world, &plan, Mode::Sequential, |_, chunks| {
        let found = [a, b, c].map(|p| chunks.get(p).is_some_and(|cell| *cell == seeded(p)));
        let listed: Vec<_> = chunks.iter().map(|(p, _)| p).collect();
        (found, listed)
    });
    assert_eq!(
        outputs,
        Ok(vec![
            Ok(([true, true, false], vec![a, b])),
            Ok(([false, false, true], vec![c])),
        ])
    );
}

/// Also shows that islands really do run at the same time.
#[test]
fn outputs_are_in_island_order_even_if_the_first_island_finishes_last() {
    let mut world = world_of([pos(0, 0), pos(9, 0)]);
    let plan = hand_made(&[&[pos(0, 0)], &[pos(9, 0)]]);
    let (done, wait) = channel();
    let wait = Mutex::new(wait);
    let outputs = pool(2).install(|| {
        tick_islands(&mut world, &plan, Mode::Parallel, |island, _| {
            if island.number == 0 {
                let wait = wait.lock().expect("one user");
                wait.recv_timeout(Duration::from_secs(60))
                    .expect("island 1 runs while island 0 waits");
            } else {
                done.send(()).expect("island 0 listens");
            }
            island.number
        })
    });
    assert_eq!(outputs, Ok(vec![Ok(0), Ok(1)]));
}

#[test]
fn islands_start_in_schedule_order() {
    let footprints: Vec<_> = (0..40).map(|i| [pos(i, 0)]).collect();
    let mut plan = hand_made(&footprints.iter().map(|f| &f[..]).collect::<Vec<_>>());
    plan.schedule = (0..40).map(|i| i * 7 % 40).collect();
    let mut world = world_of(footprints.iter().flatten().copied());
    let started = Mutex::new(Vec::new());
    pool(1)
        .install(|| {
            tick_islands(&mut world, &plan, Mode::Parallel, |island, _| {
                started.lock().expect("no panic").push(island.number);
            })
        })
        .expect("the plan fits");
    assert_eq!(started.into_inner().expect("no panic"), plan.schedule);
}
