use serde::{Deserialize, Serialize};

use crate::coords::{ChunkPos, ChunkRect};
use crate::ids::ShardId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Grid,
    Brick,
}

pub struct Layout {
    kind: LayoutKind,
    world_chunks: i32,
    shard_chunks: i32,
    grid_w: i32,
    grid_h: i32,
    brick_offset: i32,
    shard_count: u32,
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
    ) -> Self {
        let shard_count = match kind {
            LayoutKind::Grid => (grid_w * grid_h) as u32,
            LayoutKind::Brick => (grid_w * grid_h + grid_h.div_euclid(2)) as u32,
        };

        let mut layout = Self {
            kind,
            world_chunks,
            shard_chunks,
            grid_w,
            grid_h,
            brick_offset,
            shard_count,
            neighbors: Vec::with_capacity(shard_count as usize),
        };

        for id in 0..shard_count {
            layout.neighbors.push(Vec::new());
            let rect = layout.rect(ShardId(id as u8));
            for other_id in 0..shard_count {
                if id != other_id {
                    let other_rect = layout.rect(ShardId(other_id as u8));
                    if rect.touches(other_rect) {
                        layout.neighbors[id as usize].push(ShardId(other_id as u8));
                    }
                }
            }
            layout.neighbors[id as usize].sort();
        }

        layout
    }

    pub fn kind(&self) -> LayoutKind {
        self.kind
    }

    pub fn grid(&self) -> (i32, i32) {
        (self.grid_w, self.grid_h)
    }

    pub fn shard_count(&self) -> u32 {
        self.shard_count
    }

    pub fn world_rect(&self) -> ChunkRect {
        ChunkRect::new(0, 0, self.world_chunks, self.world_chunks)
    }

    pub fn shards(&self) -> impl Iterator<Item = ShardId> + '_ {
        (0..self.shard_count).map(|i| ShardId(i as u8))
    }

    pub fn shard_of(&self, chunk: ChunkPos) -> Option<ShardId> {
        if chunk.x < 0
            || chunk.z < 0
            || chunk.x >= self.world_chunks
            || chunk.z >= self.world_chunks
        {
            return None;
        }

        match self.kind {
            LayoutKind::Grid => {
                let col = chunk.x.div_euclid(self.shard_chunks);
                let row = chunk.z.div_euclid(self.shard_chunks);
                Some(ShardId((row * self.grid_w + col) as u8))
            }
            LayoutKind::Brick => {
                let row = chunk.z.div_euclid(self.shard_chunks);
                let base = row_shard_base(self, row);
                if row.rem_euclid(2) == 0 {
                    let col = chunk.x.div_euclid(self.shard_chunks);
                    Some(ShardId((base + col) as u8))
                } else {
                    let col = (chunk.x - self.brick_offset).div_euclid(self.shard_chunks) + 1;
                    Some(ShardId((base + col) as u8))
                }
            }
        }
    }

    pub fn rect(&self, shard: ShardId) -> ChunkRect {
        let id = shard.0 as i32;
        match self.kind {
            LayoutKind::Grid => {
                let col = id.rem_euclid(self.grid_w);
                let row = id.div_euclid(self.grid_w);
                let x0 = col * self.shard_chunks;
                let z0 = row * self.shard_chunks;
                ChunkRect::new(x0, z0, x0 + self.shard_chunks, z0 + self.shard_chunks)
            }
            LayoutKind::Brick => {
                let mut current = 0_i32;
                for row in 0..self.grid_h {
                    let z0 = row * self.shard_chunks;
                    let z1 = (z0 + self.shard_chunks).min(self.world_chunks);
                    if row.rem_euclid(2) == 0 {
                        for col in 0..self.grid_w {
                            if current == id {
                                let x0 = col * self.shard_chunks;
                                return ChunkRect::new(x0, z0, x0 + self.shard_chunks, z1);
                            }
                            current += 1;
                        }
                    } else {
                        for (x0, x1) in odd_row_ranges(self) {
                            if current == id {
                                return ChunkRect::new(x0, z0, x1, z1);
                            }
                            current += 1;
                        }
                    }
                }
                ChunkRect::new(0, 0, 0, 0)
            }
        }
    }

    pub fn neighbors(&self, shard: ShardId) -> &[ShardId] {
        &self.neighbors[shard.index()]
    }
}

fn row_shard_base(layout: &Layout, row: i32) -> i32 {
    let mut base = 0;
    for r in 0..row {
        base += if r.rem_euclid(2) == 0 {
            layout.grid_w
        } else {
            layout.grid_w + 1
        };
    }
    base
}

fn odd_row_ranges(layout: &Layout) -> Vec<(i32, i32)> {
    let mut ranges = Vec::with_capacity((layout.grid_w + 1) as usize);
    ranges.push((0, layout.brick_offset));
    for k in 0..layout.grid_w {
        let x0 = layout.brick_offset + k * layout.shard_chunks;
        let x1 = (x0 + layout.shard_chunks).min(layout.world_chunks);
        ranges.push((x0, x1));
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid_3x3() -> Layout {
        Layout::new(LayoutKind::Grid, 288, 96, 3, 3, 0)
    }

    fn brick_3x3() -> Layout {
        Layout::new(LayoutKind::Brick, 288, 96, 3, 3, 32)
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
