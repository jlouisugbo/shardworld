use std::collections::BTreeSet;
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use sw_core::{ChunkPos, ChunkRect};
use sw_islands::{BuilderScratch, IslandPlan, build_islands};

/// Marsaglia's xorshift, so that every run measures the same input.
struct Random(u64);

impl Random {
    fn below(&mut self, n: i32) -> i32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as i32
    }
}

/// `count` chunks of a `side`x`side` area, in 9x9 clusters around random centres.
fn clustered(count: usize, side: i32) -> Vec<ChunkPos> {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut chunks = BTreeSet::new();
    while chunks.len() < count {
        let (x, z) = (random.below(side), random.below(side));
        for _ in 0..60 {
            let c = ChunkPos::new(x + random.below(9) - 4, z + random.below(9) - 4);
            if chunks.len() < count && (0..side).contains(&c.x) && (0..side).contains(&c.z) {
                chunks.insert(c);
            }
        }
    }
    chunks.into_iter().collect()
}

fn island_build(c: &mut Criterion) {
    let mut group = c.benchmark_group("island_build_us");
    for (count, side) in [(1_000, 96), (10_000, 192), (50_000, 288)] {
        let active = clustered(count, side);
        let loaded: Vec<_> = (0..side)
            .flat_map(|x| (0..side).map(move |z| ChunkPos::new(x, z)))
            .collect();
        let owned = ChunkRect::new(0, 0, side, side);
        let mut scratch = BuilderScratch::default();
        let mut plan = IslandPlan::default();
        group.bench_function(BenchmarkId::from_parameter(count), |bench| {
            bench.iter(|| {
                build_islands(
                    black_box(&active),
                    1,
                    owned,
                    loaded.iter().copied(),
                    &|_| 1,
                    &mut scratch,
                    &mut plan,
                )
                .expect("valid input");
                black_box(plan.islands.len())
            });
        });
        println!(
            "{count} active in {side}x{side}: {} islands",
            plan.islands.len()
        );
    }
    group.finish();
}

criterion_group!(benches, island_build);
criterion_main!(benches);
