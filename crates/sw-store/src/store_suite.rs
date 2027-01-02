use std::collections::BTreeMap;
use std::path::Path;

use proptest::prelude::*;
use sw_core::{ChunkPos, ChunkRect, MortonKey, Tick};

use crate::{ChunkStore, StoreKind, open_store};

fn store_suite(make: impl Fn(&Path) -> Box<dyn ChunkStore>) {
    round_trip(&make);
    versions(&make);
    scan_rect_at_equals_brute(&make);
    scan_of_empty_rect_visits_nothing(&make);
    gc_before_equals_brute(&make);
    gc_before_keeps_expected(&make);
    meta_round_trip(&make);
    reopen_keeps_data(&make);
    scan_all_ordered(&make);
    size_grows_with_data(&make);
}

type Item = (MortonKey, Tick, Vec<u8>);

fn item(x: i32, z: i32, tick: u64, bytes: &[u8]) -> Item {
    (ChunkPos::new(x, z).morton(), Tick(tick), bytes.to_vec())
}

fn all_items(store: &dyn ChunkStore) -> Vec<Item> {
    let mut out = Vec::new();
    store
        .scan_all(&mut |key, tick, bytes| out.push((key, tick, bytes.to_vec())))
        .unwrap();
    out
}

fn round_trip(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = make(dir.path());
    let key = ChunkPos::new(3, -2).morton();
    store.put_batch(&[item(3, -2, 5, &[1, 2, 3, 4])]).unwrap();
    assert_eq!(
        store.get_latest(key).unwrap(),
        Some((Tick(5), vec![1, 2, 3, 4]))
    );
    store.put_batch(&[item(3, -2, 5, &[9])]).unwrap();
    assert_eq!(store.get_latest(key).unwrap(), Some((Tick(5), vec![9])));
}

fn versions(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = make(dir.path());
    let key = ChunkPos::new(0, 0).morton();
    store
        .put_batch(&[
            item(0, 0, 1, b"v1"),
            item(0, 0, 3, b"v3"),
            item(0, 0, 5, b"v5"),
        ])
        .unwrap();
    for (max_tick, expected) in [
        (0, None),
        (1, Some(1)),
        (2, Some(1)),
        (3, Some(3)),
        (4, Some(3)),
        (5, Some(5)),
        (u64::MAX, Some(5)),
    ] {
        let expected = expected.map(|t| (Tick(t), format!("v{t}").into_bytes()));
        assert_eq!(store.get_at(key, Tick(max_tick)).unwrap(), expected);
    }
    for (x, z) in [(1, 0), (0, 1), (-1, -1)] {
        let absent = ChunkPos::new(x, z).morton();
        assert_eq!(store.get_latest(absent).unwrap(), None);
    }
}

fn scan_rect_at_equals_brute(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    proptest!(|(rect in rect_strategy(), max_tick in 0u64..20, items in chunk_items_strategy())| {
        let dir = tempfile::tempdir().unwrap();
        let store = make(dir.path());
        store.put_batch(&items).unwrap();
        let mut scanned = Vec::new();
        store.scan_rect_at(rect, Tick(max_tick), &mut |pos, tick, bytes| {
            scanned.push((pos.morton(), tick, bytes.to_vec()));
        }).unwrap();
        let mut brute = BTreeMap::new();
        for ((key, tick), bytes) in deduplicated(&items) {
            if rect.contains(key.decode()) && tick.0 <= max_tick {
                brute.insert(key, (tick, bytes));
            }
        }
        let brute: Vec<Item> = brute.into_iter().map(|(k, (t, b))| (k, t, b)).collect();
        prop_assert_eq!(scanned, brute);
    });
}

fn scan_of_empty_rect_visits_nothing(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = make(dir.path());
    store.put_batch(&[item(0, 0, 0, b"a")]).unwrap();
    for rect in [
        ChunkRect::new(0, 0, 0, 5),
        ChunkRect::new(3, 3, 1, 1),
        ChunkRect::new(i32::MIN, i32::MIN, i32::MIN, i32::MIN),
    ] {
        store
            .scan_rect_at(rect, Tick(9), &mut |pos, _, _| panic!("visited {pos:?}"))
            .unwrap();
    }
}

fn gc_before_equals_brute(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let config = ProptestConfig::with_cases(64);
    proptest!(config, |(keep_from in 0u64..22, items in chunk_items_strategy())| {
        let dir = tempfile::tempdir().unwrap();
        let store = make(dir.path());
        store.put_batch(&items).unwrap();
        let before = deduplicated(&items);
        let mut kept = before.clone();
        kept.retain(|(key, tick), _| {
            !before
                .keys()
                .any(|(k, newer)| k == key && newer > tick && newer.0 < keep_from)
        });
        let removed = store.gc_before(Tick(keep_from)).unwrap();
        prop_assert_eq!(removed as usize, before.len() - kept.len());
        let kept: Vec<Item> = kept.into_iter().map(|((k, t), b)| (k, t, b)).collect();
        prop_assert_eq!(all_items(store.as_ref()), kept);
    });
}

fn gc_before_keeps_expected(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = make(dir.path());
    let key = ChunkPos::new(7, 7).morton();
    store
        .put_batch(&[
            item(7, 7, 1, b"a"),
            item(7, 7, 2, b"b"),
            item(7, 7, 10, b"c"),
            item(7, 7, 11, b"d"),
        ])
        .unwrap();
    assert_eq!(store.gc_before(Tick(10)).unwrap(), 1);
    assert_eq!(store.get_at(key, Tick(1)).unwrap(), None);
    assert_eq!(store.get_at(key, Tick(9)).unwrap().unwrap().1, b"b");
    assert_eq!(store.get_at(key, Tick(10)).unwrap().unwrap().1, b"c");
    assert_eq!(store.get_at(key, Tick(11)).unwrap().unwrap().1, b"d");
    assert_eq!(store.gc_before(Tick(10)).unwrap(), 0);
}

fn meta_round_trip(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = make(dir.path());
    store.put_meta("shard", Tick(9), b"nine").unwrap();
    store.put_meta("shard", Tick(10), b"ten").unwrap();
    store.put_meta("shards", Tick(9), b"other").unwrap();
    let get = |name: &str, tick: u64| store.get_meta(name, Tick(tick)).unwrap();
    assert_eq!(get("shard", 9).as_deref(), Some(&b"nine"[..]));
    assert_eq!(get("shard", 10).as_deref(), Some(&b"ten"[..]));
    assert_eq!(get("shards", 9).as_deref(), Some(&b"other"[..]));
    assert_eq!(get("shard", 11), None);
    assert_eq!(get("shar", 9), None);
    assert!(all_items(store.as_ref()).is_empty());
}

fn reopen_keeps_data(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    {
        let store = make(dir.path());
        store.put_batch(&[item(1, 1, 0, b"keep")]).unwrap();
        store.put_meta("shard", Tick(4), b"meta").unwrap();
        store.flush().unwrap();
    }
    let store = make(dir.path());
    assert_eq!(all_items(store.as_ref()), [item(1, 1, 0, b"keep")]);
    assert_eq!(
        store.get_meta("shard", Tick(4)).unwrap().as_deref(),
        Some(&b"meta"[..])
    );
}

/// Opens a copy of the files of a flushed but still open store, as a restart after a kill would.
fn flushed_data_survives_kill(kind: StoreKind) {
    let live = tempfile::tempdir().unwrap();
    let copy = tempfile::tempdir().unwrap();
    let store = open_store(kind, live.path()).unwrap();
    store.put_batch(&[item(1, 1, 0, b"keep")]).unwrap();
    store.put_meta("shard", Tick(4), b"meta").unwrap();
    store.flush().unwrap();
    for entry in std::fs::read_dir(live.path()).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), copy.path().join(entry.file_name())).unwrap();
    }
    let restarted = open_store(kind, copy.path()).unwrap();
    assert_eq!(all_items(restarted.as_ref()), [item(1, 1, 0, b"keep")]);
    assert!(restarted.get_meta("shard", Tick(4)).unwrap().is_some());
}

fn scan_all_ordered(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = make(dir.path());
    let mut items = vec![
        item(1, 0, 300, b"d"),
        item(0, 0, 2, b"b"),
        item(-1, 5, 0, b"e"),
        item(1, 0, 2, b"c"),
        item(0, 0, 0, b"a"),
    ];
    store.put_batch(&items).unwrap();
    items.sort();
    assert_eq!(all_items(store.as_ref()), items);
}

fn size_grows_with_data(make: &impl Fn(&Path) -> Box<dyn ChunkStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = make(dir.path());
    let items: Vec<Item> = (0..64)
        .map(|x| item(x, 0, 0, &[x as u8; 64 << 10]))
        .collect();
    store.put_batch(&items).unwrap();
    store.flush().unwrap();
    assert!(store.approx_size_bytes() >= 4 << 20);
}

fn deduplicated(items: &[Item]) -> BTreeMap<(MortonKey, Tick), Vec<u8>> {
    items
        .iter()
        .map(|(key, tick, bytes)| ((*key, *tick), bytes.clone()))
        .collect()
}

fn rect_strategy() -> impl Strategy<Value = ChunkRect> {
    (-10i32..10, -10i32..10, 1i32..20, 1i32..20)
        .prop_map(|(x0, z0, w, h)| ChunkRect::new(x0, z0, x0 + w, z0 + h))
}

fn chunk_items_strategy() -> impl Strategy<Value = Vec<Item>> {
    let bytes = proptest::collection::vec(any::<u8>(), 0..32);
    proptest::collection::vec((-8i32..8, -8i32..8, 0u64..20, bytes), 0..80).prop_map(|rows| {
        rows.iter()
            .map(|(x, z, tick, bytes)| item(*x, *z, *tick, bytes))
            .collect()
    })
}

#[test]
fn mem_store_suite() {
    store_suite(|path| open_store(StoreKind::Memory, path).unwrap());
}

#[test]
#[cfg(feature = "redb")]
fn redb_store_suite() {
    store_suite(|path| open_store(StoreKind::Redb, path).unwrap());
    flushed_data_survives_kill(StoreKind::Redb);
}

#[test]
#[cfg(feature = "rocksdb")]
fn rocksdb_store_suite() {
    store_suite(|path| open_store(StoreKind::RocksDb, path).unwrap());
    flushed_data_survives_kill(StoreKind::RocksDb);
}
