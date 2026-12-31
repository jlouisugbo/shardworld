use serde::{Deserialize, Serialize};
use sw_verified::layout::{Partition, Pattern};
use thiserror::Error;

use crate::coords::{ChunkPos, ChunkRect};
use crate::ids::ShardId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Grid,
    Brick,
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error(
    "no valid {kind:?} layout: {grid_w}x{grid_h} shards of {shard_chunks} chunks in a world of {world_chunks} chunks (brick offset {brick_offset})"
)]
pub struct LayoutError {
    kind: LayoutKind,
    world_chunks: i32,
    shard_chunks: i32,
    grid_w: i32,
    grid_h: i32,
    brick_offset: i32,
}

pub struct Layout {
    kind: LayoutKind,
    world_chunks: i32,
    grid: i32,
    pub(crate) partition: Partition,
    neighbors: Vec<Vec<ShardId>>,
}

impl Layout {
    pub fn new(
        kind: LayoutKind,
        world_chunks: i32,
        shard_chunks: i32,
        grid_w: i32,
        grid_h: i32,
        brick_offset: i32,
    ) -> Result<Self, LayoutError> {
        let pattern = match kind {
            LayoutKind::Grid => Pattern::Grid,
            LayoutKind::Brick => Pattern::Brick {
                offset: brick_offset,
            },
        };
        let partition = (grid_w == grid_h)
            .then(|| Partition::new(pattern, world_chunks, shard_chunks, grid_w))
            .flatten()
            .ok_or(LayoutError {
                kind,
                world_chunks,
                shard_chunks,
                grid_w,
                grid_h,
                brick_offset,
            })?;

        let mut layout = Self {
            kind,
            world_chunks,
            grid: grid_w,
            partition,
            neighbors: Vec::new(),
        };
        layout.neighbors = layout
            .shards()
            .map(|shard| {
                let rect = layout.rect(shard);
                layout
                    .shards()
                    .filter(|&other| other != shard && rect.touches(layout.rect(other)))
                    .collect()
            })
            .collect();
        Ok(layout)
    }

    pub fn kind(&self) -> LayoutKind {
        self.kind
    }

    pub fn grid(&self) -> (i32, i32) {
        (self.grid, self.grid)
    }

    pub fn shard_count(&self) -> u32 {
        self.partition.shard_count()
    }

    pub fn world_rect(&self) -> ChunkRect {
        ChunkRect::new(0, 0, self.world_chunks, self.world_chunks)
    }

    pub fn shards(&self) -> impl Iterator<Item = ShardId> + '_ {
        (0..self.shard_count()).map(|i| ShardId(i as u8))
    }

    /// `None` outside the world. Inside it, every chunk has exactly one owner.
    pub fn shard_of(&self, chunk: ChunkPos) -> Option<ShardId> {
        self.partition
            .shard_at(chunk.x, chunk.z)
            .map(|id| ShardId(id as u8))
    }

    /// # Panics
    /// If `shard` is not part of this layout.
    pub fn rect(&self, shard: ShardId) -> ChunkRect {
        let r = self
            .partition
            .rect(u32::from(shard.0))
            .unwrap_or_else(|| panic!("{shard} is not in this layout"));
        ChunkRect::new(r.x0, r.z0, r.x1, r.z1)
    }

    /// # Panics
    /// If `shard` is not part of this layout.
    pub fn neighbors(&self, shard: ShardId) -> &[ShardId] {
        &self.neighbors[shard.index()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_3x3() -> Layout {
        Layout::new(LayoutKind::Grid, 288, 96, 3, 3, 0).unwrap()
    }

    fn brick_3x3() -> Layout {
        Layout::new(LayoutKind::Brick, 288, 96, 3, 3, 32).unwrap()
    }

    #[test]
    fn grid_neighbor_counts() {
        let layout = grid_3x3();
        let expected = [3, 5, 3, 5, 8, 5, 3, 5, 3];
        for (id, &count) in expected.iter().enumerate() {
            assert_eq!(layout.neighbors(ShardId(id as u8)).len(), count);
        }
    }

    #[test]
    fn grid_shard_of_96_0_is_s1() {
        let layout = grid_3x3();
        assert_eq!(layout.shard_of(ChunkPos::new(96, 0)), Some(ShardId(1)));
    }

    #[test]
    fn brick_has_10_shards() {
        assert_eq!(brick_3x3().shard_count(), 10);
    }

    #[test]
    fn brick_rects_s3_and_s6() {
        let layout = brick_3x3();
        assert_eq!(layout.rect(ShardId(3)), ChunkRect::new(0, 96, 32, 192));
        assert_eq!(layout.rect(ShardId(6)), ChunkRect::new(224, 96, 288, 192));
    }

    #[test]
    fn brick_interior_odd_row_has_6_neighbors() {
        let layout = brick_3x3();
        assert_eq!(layout.neighbors(ShardId(4)).len(), 6);
    }

    #[test]
    fn every_chunk_has_one_owner() {
        for layout in [grid_3x3(), brick_3x3()] {
            let world = layout.world_rect();
            for chunk in world.iter() {
                let owner = layout.shard_of(chunk);
                assert!(owner.is_some(), "chunk {chunk:?} unowned");
                assert!(layout.rect(owner.unwrap()).contains(chunk));
            }
        }
    }

    #[test]
    fn rejects_sizes_that_do_not_tile_the_world() {
        let cases = [
            (LayoutKind::Grid, 288, 96, 3, 2, 0),
            (LayoutKind::Grid, 289, 96, 3, 3, 0),
            (LayoutKind::Grid, 17 * 32, 32, 17, 17, 0),
            (LayoutKind::Grid, 0, 0, 3, 3, 0),
            (LayoutKind::Brick, 288, 96, 3, 3, 0),
            (LayoutKind::Brick, 288, 96, 3, 3, 96),
        ];
        for (kind, world, shard, w, h, offset) in cases {
            assert!(Layout::new(kind, world, shard, w, h, offset).is_err());
        }
    }

    #[test]
    fn neighbor_relation_symmetric() {
        for layout in [grid_3x3(), brick_3x3()] {
            for shard in layout.shards() {
                for &n in layout.neighbors(shard) {
                    assert!(layout.neighbors(n).contains(&shard));
                }
            }
        }
    }
}
