use sw_core::ChunkPos;
use sw_verified::handoff::Owned;
use sw_verified::tick::{chunk_at, chunk_key};

/// The loaded chunks of a shard, by position. A chunk `T` is opaque here.
pub struct ChunkMap<T>(pub(crate) Owned<T>);

impl<T> ChunkMap<T> {
    pub fn new() -> Self {
        Self(Owned::new())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The loaded positions, ascending, as `build_islands` wants them.
    pub fn positions(&self) -> impl Iterator<Item = ChunkPos> {
        self.0.ids().into_iter().map(position)
    }

    pub fn get(&self, c: ChunkPos) -> Option<&T> {
        self.0.get(key(c))
    }

    /// Adds a chunk, or gives it back if one is already loaded there.
    pub fn insert(&mut self, c: ChunkPos, chunk: T) -> Result<(), T> {
        self.0.spawn(key(c), chunk)
    }

    pub fn remove(&mut self, c: ChunkPos) -> Option<T> {
        self.0.remove(key(c))
    }
}

impl<T> Default for ChunkMap<T> {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn key(c: ChunkPos) -> u64 {
    chunk_key(c.into())
}

pub(crate) fn position(key: u64) -> ChunkPos {
    chunk_at(key).into()
}
