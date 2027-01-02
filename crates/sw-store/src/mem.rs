use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use sw_core::{ChunkPos, ChunkRect, MortonKey, Tick};

use crate::ChunkStore;
use crate::error::StoreError;
use crate::key::{
    ChunkKey, chunk_key, rect_key_range, split_chunk_key, superseded_keys, visit_latest_in_rect,
};

#[derive(Default)]
struct MemStoreInner {
    chunks: BTreeMap<ChunkKey, Vec<u8>>,
    meta: BTreeMap<(String, Tick), Vec<u8>>,
}

type Registry = Mutex<BTreeMap<PathBuf, Arc<Mutex<MemStoreInner>>>>;

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Registry::default)
}

/// In-process store. Stores opened at the same path share their content, like a disk store.
pub struct MemStore {
    inner: Arc<Mutex<MemStoreInner>>,
}

impl MemStore {
    fn lock(&self) -> MutexGuard<'_, MemStoreInner> {
        self.inner.lock().expect("mem store poisoned")
    }
}

impl ChunkStore for MemStore {
    fn get_at(
        &self,
        key: MortonKey,
        max_tick: Tick,
    ) -> Result<Option<(Tick, Vec<u8>)>, StoreError> {
        let versions = chunk_key(key, Tick::ZERO)..=chunk_key(key, max_tick);
        let inner = self.lock();
        let newest = inner.chunks.range(versions).next_back();
        Ok(newest.map(|(k, v)| (split_chunk_key(k).1, v.clone())))
    }

    fn put_batch(&self, items: &[(MortonKey, Tick, Vec<u8>)]) -> Result<(), StoreError> {
        let mut inner = self.lock();
        for (morton, tick, bytes) in items {
            inner
                .chunks
                .insert(chunk_key(*morton, *tick), bytes.clone());
        }
        Ok(())
    }

    fn scan_rect_at(
        &self,
        rect: ChunkRect,
        max_tick: Tick,
        f: &mut dyn FnMut(ChunkPos, Tick, &[u8]),
    ) -> Result<(), StoreError> {
        let Some(range) = rect_key_range(rect) else {
            return Ok(());
        };
        let inner = self.lock();
        let entries = inner.chunks.range(range).map(|(k, v)| Ok((*k, v)));
        visit_latest_in_rect(entries, rect, max_tick, f)
    }

    fn scan_all(&self, f: &mut dyn FnMut(MortonKey, Tick, &[u8])) -> Result<(), StoreError> {
        for (key, value) in &self.lock().chunks {
            let (morton, tick) = split_chunk_key(key);
            f(morton, tick, value);
        }
        Ok(())
    }

    fn gc_before(&self, keep_from: Tick) -> Result<u64, StoreError> {
        let mut inner = self.lock();
        let superseded = superseded_keys(inner.chunks.keys().copied().map(Ok), keep_from)?;
        for key in &superseded {
            inner.chunks.remove(key);
        }
        Ok(superseded.len() as u64)
    }

    fn put_meta(&self, name: &str, tick: Tick, bytes: &[u8]) -> Result<(), StoreError> {
        self.lock()
            .meta
            .insert((name.to_string(), tick), bytes.to_vec());
        Ok(())
    }

    fn get_meta(&self, name: &str, tick: Tick) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.lock().meta.get(&(name.to_string(), tick)).cloned())
    }

    fn flush(&self) -> Result<(), StoreError> {
        Ok(())
    }

    fn approx_size_bytes(&self) -> u64 {
        let inner = self.lock();
        let values = inner.chunks.values().chain(inner.meta.values());
        values.map(|v| v.len() as u64).sum()
    }
}

pub fn open_mem(path: &Path) -> Result<MemStore, StoreError> {
    let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut registry = registry().lock().expect("mem store registry poisoned");
    let inner = Arc::clone(registry.entry(key).or_default());
    Ok(MemStore { inner })
}
