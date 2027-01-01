use std::collections::BTreeSet;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use sw_core::{ChunkPos, ChunkRect};
use sw_islands::{BuilderScratch, ChunkMap, IslandPlan, Mode, build_islands, tick_islands};

/// `count` chunks of a `side`x`side` area, in full 8x8 squares spread evenly over it.
fn squares(count: usize, side: i32) -> Vec<ChunkPos> {
    let gap = 12;
    let chunks: BTreeSet<_> = (0..side / gap)
        .flat_map(|x| (0..side / gap).map(move |z| (x * gap, z * gap)))
        .flat_map(|(x, z)| (0..64).map(move |i| ChunkPos::new(x + i / 8, z + i % 8)))
        .collect();
    assert!(chunks.len() >= count);
    chunks.into_iter().take(count).collect()
}

/// The cost of splitting and merging: the tick itself does nothing. Chunks are boxed, as in sw-shard.
fn empty_tick(c: &mut Criterion) {
    let mut group = c.benchmark_group("empty_tick");
    for (count, side) in [(1_000, 96), (10_000, 192)] {
        let active = squares(count, side);
        let mut world = ChunkMap::new();
        for x in 0..side {
            for z in 0..side {
                assert!(world.insert(ChunkPos::new(x, z), Box::new(0u64)).is_ok());
            }
        }
        let mut plan = IslandPlan::default();
        build_islands(
            &active,
            1,
            ChunkRect::new(0, 0, side, side),
            world.positions(),
            &|_| 1,
            &mut BuilderScratch::default(),
            &mut plan,
        )
        .expect("valid input");
        let moved: usize = plan.islands.iter().map(|i| i.footprint.len()).sum();
        println!(
            "{count} active, {} islands, {moved} chunks moved of {}",
            plan.islands.len(),
            world.len(),
        );
        for mode in [Mode::Sequential, Mode::Parallel] {
            group.bench_function(BenchmarkId::new(format!("{mode:?}"), count), |bench| {
                bench.iter(|| {
                    tick_islands(&mut world, &plan, mode, |_, chunks| chunks.iter().count())
                        .expect("the plan fits")
                });
            });
        }
    }
    group.finish();
}

criterion_group!(benches, empty_tick);
criterion_main!(benches);
