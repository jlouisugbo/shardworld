//! What a cluster needs for its world to outlive it. Reading and writing files is up to the caller.

use sw_world::Chunk;

use super::Cluster;
use crate::flat;
use crate::shard::ChunkSnapshot;

impl Cluster {
    /// Puts changed chunks from an earlier run into the shards that own them now.
    ///
    /// # Panics
    /// If a chunk is outside the world or there twice.
    pub fn load(&mut self, chunks: impl IntoIterator<Item = Chunk>) {
        for chunk in chunks {
            let pos = chunk.pos;
            let owner = self.cfg.layout().shard_of(pos);
            let owner = owner.unwrap_or_else(|| panic!("{pos:?} is outside the world"));
            let previous = self.shards[owner.index()].chunks.insert(pos, chunk.into());
            assert!(previous.is_ok(), "{pos:?} is there already");
        }
        self.update_spawn();
    }

    /// Up to `limit` chunks that changed since they were last returned from here.
    pub fn take_unsaved(&mut self, limit: usize) -> Vec<ChunkSnapshot> {
        let mut taken = Vec::new();
        for shard in &mut self.shards {
            while taken.len() < limit
                && let Some(pos) = shard.unsaved.pop_first()
            {
                let chunk = shard.chunks.get(pos).expect("changed chunks stay loaded");
                let sections = chunk.sections().to_vec();
                taken.push(ChunkSnapshot { pos, sections });
            }
        }
        taken
    }

    pub(super) fn update_spawn(&mut self) {
        let spawn_shard = &self.shards[self.spawn_shard.index()];
        if let Some(chunk) = spawn_shard.chunks.get(self.spawn_column.chunk()) {
            self.spawn = flat::spawn_pose(chunk, self.spawn_column);
        }
    }
}
