mod config;
mod error;
mod key;
mod mem;
mod players;
mod slow;

#[cfg(feature = "redb")]
mod redb;
#[cfg(feature = "rocksdb")]
mod rocksdb;

use std::path::Path;

pub use config::{StoreConfig, StoreKind, StoreKindName};
pub use error::StoreError;
pub use mem::{MemStore, open_mem};
#[cfg(feature = "postgres")]
pub use players::PgPlayerStore;
pub use players::{MemPlayerStore, PlayerRecord, PlayerStore};
pub use slow::SlowStore;

#[cfg(feature = "redb")]
pub use redb::{RedbStore, open_redb};
#[cfg(feature = "rocksdb")]
pub use rocksdb::{RocksDbStore, open_rocksdb};

use sw_core::{ChunkPos, ChunkRect, MortonKey, Tick};

/// Chunk values stored under (Morton key, version tick).
///
/// The scan callbacks must not call back into the same store: a backend may hold its lock.
pub trait ChunkStore: Send + Sync {
    /// Newest version that is not after `max_tick`.
    fn get_at(&self, key: MortonKey, max_tick: Tick)
    -> Result<Option<(Tick, Vec<u8>)>, StoreError>;

    fn get_latest(&self, key: MortonKey) -> Result<Option<(Tick, Vec<u8>)>, StoreError> {
        self.get_at(key, Tick(u64::MAX))
    }

    /// Writes all items or none. An existing (key, tick) version is replaced.
    fn put_batch(&self, items: &[(MortonKey, Tick, Vec<u8>)]) -> Result<(), StoreError>;

    /// Visits every chunk in `rect` once, as of `max_tick`, in ascending Morton order.
    fn scan_rect_at(
        &self,
        rect: ChunkRect,
        max_tick: Tick,
        f: &mut dyn FnMut(ChunkPos, Tick, &[u8]),
    ) -> Result<(), StoreError>;

    /// Visits every version in (key, tick) order.
    fn scan_all(&self, f: &mut dyn FnMut(MortonKey, Tick, &[u8])) -> Result<(), StoreError>;

    /// For each chunk, deletes the versions older than its newest version before `keep_from`.
    /// Returns the number of deleted versions.
    fn gc_before(&self, keep_from: Tick) -> Result<u64, StoreError>;

    fn put_meta(&self, name: &str, tick: Tick, bytes: &[u8]) -> Result<(), StoreError>;

    fn get_meta(&self, name: &str, tick: Tick) -> Result<Option<Vec<u8>>, StoreError>;

    /// When this returns, every earlier write survives a machine crash.
    fn flush(&self) -> Result<(), StoreError>;

    fn approx_size_bytes(&self) -> u64;
}

pub fn open_store(kind: StoreKind, path: &Path) -> Result<Box<dyn ChunkStore>, StoreError> {
    match kind {
        StoreKind::Memory => Ok(Box::new(open_mem(path)?)),
        #[cfg(feature = "redb")]
        StoreKind::Redb => Ok(Box::new(open_redb(path)?)),
        #[cfg(not(feature = "redb"))]
        StoreKind::Redb => Err(StoreError::Backend("redb feature disabled".to_string())),
        #[cfg(feature = "rocksdb")]
        StoreKind::RocksDb => Ok(Box::new(open_rocksdb(path)?)),
        #[cfg(not(feature = "rocksdb"))]
        StoreKind::RocksDb => Err(StoreError::Backend("rocksdb feature disabled".to_string())),
    }
}

#[cfg(test)]
mod store_suite;
