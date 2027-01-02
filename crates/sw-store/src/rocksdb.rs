use std::path::Path;

use rocksdb::{
    ColumnFamily, ColumnFamilyDescriptor, DB, DBCompressionType, Direction, IteratorMode, Options,
    WriteBatch,
};
use sw_core::{ChunkPos, ChunkRect, MortonKey, Tick};

use crate::ChunkStore;
use crate::error::StoreError;
use crate::key::{
    ChunkKey, chunk_key, meta_key, parse_chunk_key, rect_key_range, split_chunk_key,
    superseded_keys, visit_latest_in_rect,
};

const CF_CHUNKS: &str = "chunks";
const CF_META: &str = "meta";

type Entry = (ChunkKey, Box<[u8]>);

fn backend(error: rocksdb::Error) -> StoreError {
    StoreError::Backend(error.into_string())
}

pub struct RocksDbStore {
    db: DB,
}

impl RocksDbStore {
    fn cf(&self, name: &str) -> Result<&ColumnFamily, StoreError> {
        self.db
            .cf_handle(name)
            .ok_or_else(|| StoreError::Backend(format!("missing column family {name}")))
    }

    fn chunks_from<'a>(
        &'a self,
        mode: IteratorMode<'_>,
    ) -> Result<impl Iterator<Item = Result<Entry, StoreError>> + 'a, StoreError> {
        let entries = self.db.iterator_cf(self.cf(CF_CHUNKS)?, mode);
        Ok(entries.map(|entry| {
            let (key, value) = entry.map_err(backend)?;
            Ok((parse_chunk_key(&key)?, value))
        }))
    }
}

impl ChunkStore for RocksDbStore {
    fn get_at(
        &self,
        key: MortonKey,
        max_tick: Tick,
    ) -> Result<Option<(Tick, Vec<u8>)>, StoreError> {
        let seek = chunk_key(key, max_tick);
        let mut entries = self.chunks_from(IteratorMode::From(&seek, Direction::Reverse))?;
        let Some((found, value)) = entries.next().transpose()? else {
            return Ok(None);
        };
        let (morton, tick) = split_chunk_key(&found);
        Ok((morton == key).then(|| (tick, value.into_vec())))
    }

    fn put_batch(&self, items: &[(MortonKey, Tick, Vec<u8>)]) -> Result<(), StoreError> {
        let cf = self.cf(CF_CHUNKS)?;
        let mut batch = WriteBatch::default();
        for (morton, tick, bytes) in items {
            batch.put_cf(cf, chunk_key(*morton, *tick), bytes);
        }
        self.db.write(batch).map_err(backend)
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
        let entries = self
            .chunks_from(IteratorMode::From(range.start(), Direction::Forward))?
            .take_while(|entry| entry.as_ref().map_or(true, |(key, _)| key <= range.end()));
        visit_latest_in_rect(entries, rect, max_tick, f)
    }

    fn scan_all(&self, f: &mut dyn FnMut(MortonKey, Tick, &[u8])) -> Result<(), StoreError> {
        for entry in self.chunks_from(IteratorMode::Start)? {
            let (key, value) = entry?;
            let (morton, tick) = split_chunk_key(&key);
            f(morton, tick, &value);
        }
        Ok(())
    }

    fn gc_before(&self, keep_from: Tick) -> Result<u64, StoreError> {
        let keys = self
            .chunks_from(IteratorMode::Start)?
            .map(|entry| entry.map(|(key, _)| key));
        let superseded = superseded_keys(keys, keep_from)?;
        let cf = self.cf(CF_CHUNKS)?;
        let mut batch = WriteBatch::default();
        for key in &superseded {
            batch.delete_cf(cf, key);
        }
        self.db.write(batch).map_err(backend)?;
        Ok(superseded.len() as u64)
    }

    fn put_meta(&self, name: &str, tick: Tick, bytes: &[u8]) -> Result<(), StoreError> {
        self.db
            .put_cf(self.cf(CF_META)?, meta_key(name, tick), bytes)
            .map_err(backend)
    }

    fn get_meta(&self, name: &str, tick: Tick) -> Result<Option<Vec<u8>>, StoreError> {
        self.db
            .get_cf(self.cf(CF_META)?, meta_key(name, tick))
            .map_err(backend)
    }

    /// Syncs the write-ahead log, which holds every write of both column families.
    fn flush(&self) -> Result<(), StoreError> {
        self.db.flush_wal(true).map_err(backend)
    }

    fn approx_size_bytes(&self) -> u64 {
        [CF_CHUNKS, CF_META]
            .into_iter()
            .filter_map(|name| self.db.cf_handle(name))
            .flat_map(|cf| {
                [
                    "rocksdb.total-sst-files-size",
                    "rocksdb.cur-size-all-mem-tables",
                ]
                .map(|property| self.db.property_int_value_cf(cf, property))
            })
            .filter_map(|size| size.ok().flatten())
            .sum()
    }
}

/// Opens the RocksDB database in the directory `path`, creating it if missing.
pub fn open_rocksdb(path: &Path) -> Result<RocksDbStore, StoreError> {
    std::fs::create_dir_all(path).map_err(|source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut db_options = Options::default();
    db_options.create_if_missing(true);
    db_options.create_missing_column_families(true);
    let families = [CF_CHUNKS, CF_META].map(|name| {
        let mut options = Options::default();
        options.set_compression_type(DBCompressionType::None);
        ColumnFamilyDescriptor::new(name, options)
    });
    let db = DB::open_cf_descriptors(&db_options, path, families).map_err(backend)?;
    Ok(RocksDbStore { db })
}
