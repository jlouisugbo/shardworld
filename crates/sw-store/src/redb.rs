use std::path::{Path, PathBuf};

use redb::{Database, ReadableTable, TableDefinition};
use sw_core::{ChunkPos, ChunkRect, MortonKey, Tick};

use crate::ChunkStore;
use crate::error::StoreError;
use crate::key::{
    ChunkKey, chunk_key, rect_key_range, split_chunk_key, superseded_keys, visit_latest_in_rect,
};

const CHUNKS: TableDefinition<&ChunkKey, &[u8]> = TableDefinition::new("chunks");
const META: TableDefinition<(&str, u64), &[u8]> = TableDefinition::new("meta");

fn backend(error: impl Into<redb::Error>) -> StoreError {
    StoreError::Backend(error.into().to_string())
}

pub struct RedbStore {
    db: Database,
    file: PathBuf,
}

impl ChunkStore for RedbStore {
    fn get_at(
        &self,
        key: MortonKey,
        max_tick: Tick,
    ) -> Result<Option<(Tick, Vec<u8>)>, StoreError> {
        let read = self.db.begin_read().map_err(backend)?;
        let table = read.open_table(CHUNKS).map_err(backend)?;
        let (oldest, newest) = (chunk_key(key, Tick::ZERO), chunk_key(key, max_tick));
        let mut versions = table
            .range::<&ChunkKey>(&oldest..=&newest)
            .map_err(backend)?;
        let newest = versions.next_back().transpose().map_err(backend)?;
        Ok(newest.map(|(k, v)| (split_chunk_key(k.value()).1, v.value().to_vec())))
    }

    fn put_batch(&self, items: &[(MortonKey, Tick, Vec<u8>)]) -> Result<(), StoreError> {
        let write = self.db.begin_write().map_err(backend)?;
        {
            let mut table = write.open_table(CHUNKS).map_err(backend)?;
            for (morton, tick, bytes) in items {
                table
                    .insert(&chunk_key(*morton, *tick), bytes.as_slice())
                    .map_err(backend)?;
            }
        }
        write.commit().map_err(backend)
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
        let read = self.db.begin_read().map_err(backend)?;
        let table = read.open_table(CHUNKS).map_err(backend)?;
        let entries = table
            .range::<&ChunkKey>(range.start()..=range.end())
            .map_err(backend)?
            .map(|entry| {
                let (k, v) = entry.map_err(backend)?;
                Ok((*k.value(), v.value().to_vec()))
            });
        visit_latest_in_rect(entries, rect, max_tick, f)
    }

    fn scan_all(&self, f: &mut dyn FnMut(MortonKey, Tick, &[u8])) -> Result<(), StoreError> {
        let read = self.db.begin_read().map_err(backend)?;
        let table = read.open_table(CHUNKS).map_err(backend)?;
        for entry in table.iter().map_err(backend)? {
            let (k, v) = entry.map_err(backend)?;
            let (morton, tick) = split_chunk_key(k.value());
            f(morton, tick, v.value());
        }
        Ok(())
    }

    fn gc_before(&self, keep_from: Tick) -> Result<u64, StoreError> {
        let write = self.db.begin_write().map_err(backend)?;
        let superseded = {
            let mut table = write.open_table(CHUNKS).map_err(backend)?;
            let keys = table
                .iter()
                .map_err(backend)?
                .map(|entry| entry.map(|(k, _)| *k.value()).map_err(backend));
            let superseded = superseded_keys(keys, keep_from)?;
            for key in &superseded {
                table.remove(key).map_err(backend)?;
            }
            superseded
        };
        write.commit().map_err(backend)?;
        Ok(superseded.len() as u64)
    }

    fn put_meta(&self, name: &str, tick: Tick, bytes: &[u8]) -> Result<(), StoreError> {
        let write = self.db.begin_write().map_err(backend)?;
        {
            let mut table = write.open_table(META).map_err(backend)?;
            table.insert((name, tick.0), bytes).map_err(backend)?;
        }
        write.commit().map_err(backend)
    }

    fn get_meta(&self, name: &str, tick: Tick) -> Result<Option<Vec<u8>>, StoreError> {
        let read = self.db.begin_read().map_err(backend)?;
        let table = read.open_table(META).map_err(backend)?;
        let value = table.get((name, tick.0)).map_err(backend)?;
        Ok(value.map(|v| v.value().to_vec()))
    }

    /// Every commit is already synced to disk (redb's default `Durability::Immediate`).
    fn flush(&self) -> Result<(), StoreError> {
        Ok(())
    }

    fn approx_size_bytes(&self) -> u64 {
        std::fs::metadata(&self.file).map_or(0, |m| m.len())
    }
}

/// Opens `<path>/chunks.redb`, creating the directory and file if missing.
pub fn open_redb(path: &Path) -> Result<RedbStore, StoreError> {
    std::fs::create_dir_all(path).map_err(|source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let file = path.join("chunks.redb");
    let db = Database::create(&file).map_err(backend)?;
    let write = db.begin_write().map_err(backend)?;
    write.open_table(CHUNKS).map_err(backend)?;
    write.open_table(META).map_err(backend)?;
    write.commit().map_err(backend)?;
    Ok(RedbStore { db, file })
}
