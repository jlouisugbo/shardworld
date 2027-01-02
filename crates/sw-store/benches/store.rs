use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use sw_core::{ChunkPos, ChunkRect, MortonKey, StreamKind, Tick, stream_seed};
use sw_store::{ChunkStore, StoreKind, open_store};

const CHUNKS: i32 = 10_000;
const GRID: i32 = 100;
const VALUE_BYTES: usize = 10_000;
const BATCH: usize = 256;
const READS: u64 = 1_000;

fn dataset() -> Vec<(MortonKey, Tick, Vec<u8>)> {
    (0..CHUNKS)
        .map(|i| {
            let pos = ChunkPos::new(i % GRID, i / GRID);
            (pos.morton(), Tick(0), vec![i as u8; VALUE_BYTES])
        })
        .collect()
}

fn write_all(store: &dyn ChunkStore, items: &[(MortonKey, Tick, Vec<u8>)]) {
    for batch in items.chunks(BATCH) {
        store.put_batch(batch).unwrap();
    }
    store.flush().unwrap();
}

fn random_keys() -> Vec<MortonKey> {
    (0..READS)
        .map(|i| {
            let pick = stream_seed(1, Tick(0), StreamKind::Test, i) % CHUNKS as u64;
            let pick = pick as i32;
            ChunkPos::new(pick % GRID, pick / GRID).morton()
        })
        .collect()
}

fn bench_backend(c: &mut Criterion, kind: StoreKind, name: &str) {
    let items = dataset();
    let dir = tempfile::tempdir().unwrap();
    let store = open_store(kind, dir.path()).unwrap();
    write_all(store.as_ref(), &items);

    let keys = random_keys();
    c.bench_function(&format!("{name}/random_read_1000"), |b| {
        b.iter(|| {
            for key in &keys {
                black_box(store.get_latest(*key).unwrap());
            }
        });
    });

    let rect = ChunkRect::new(40, 40, 57, 57);
    c.bench_function(&format!("{name}/scan_17x17"), |b| {
        b.iter(|| {
            let mut bytes = 0;
            store
                .scan_rect_at(rect, Tick(u64::MAX), &mut |_, _, v| bytes += v.len())
                .unwrap();
            assert_eq!(bytes, 17 * 17 * VALUE_BYTES);
        });
    });

    c.bench_function(&format!("{name}/write_10k_batches"), |b| {
        b.iter_batched(
            || {
                let dir = tempfile::tempdir().unwrap();
                let store = open_store(kind, dir.path()).unwrap();
                (dir, store)
            },
            |(dir, store)| {
                write_all(store.as_ref(), &items);
                (dir, store)
            },
            BatchSize::PerIteration,
        );
    });
}

fn benches(c: &mut Criterion) {
    bench_backend(c, StoreKind::Memory, "mem");
    bench_backend(c, StoreKind::Redb, "redb");
    bench_backend(c, StoreKind::RocksDb, "rocksdb");
}

criterion_group! {
    name = store;
    config = Criterion::default().sample_size(10);
    targets = benches
}
criterion_main!(store);
