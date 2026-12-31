use std::fmt;

use serde::{Deserialize, Serialize};
use sw_verified::coords::{chunk_of, local_of};
use sw_verified::islands::Pos;

use crate::morton::MortonKey;

pub use sw_verified::coords::CHUNK_SIZE;
pub const SECTION_HEIGHT: i32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    pub fn containing(x: f64, y: f64, z: f64) -> Self {
        Self {
            x: x.floor() as i32,
            y: y.floor() as i32,
            z: z.floor() as i32,
        }
    }

    pub fn chunk(self) -> ChunkPos {
        ChunkPos {
            x: chunk_of(self.x),
            z: chunk_of(self.z),
        }
    }

    pub fn local(self) -> LocalBlockPos {
        LocalBlockPos {
            x: local_of(self.x),
            y: self.y,
            z: local_of(self.z),
        }
    }

    pub fn from_chunk_local(chunk: ChunkPos, local: LocalBlockPos) -> Self {
        Self {
            x: chunk.x * CHUNK_SIZE + local.x as i32,
            y: local.y,
            z: chunk.z * CHUNK_SIZE + local.z as i32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LocalBlockPos {
    pub x: u8,
    pub y: i32,
    pub z: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChunkPos {
    pub x: i32,
    pub z: i32,
}

impl From<ChunkPos> for Pos {
    fn from(c: ChunkPos) -> Self {
        Self { x: c.x, z: c.z }
    }
}

impl From<Pos> for ChunkPos {
    fn from(p: Pos) -> Self {
        Self { x: p.x, z: p.z }
    }
}

impl ChunkPos {
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    pub fn containing(x: f64, z: f64) -> Self {
        Self {
            x: chunk_of(x.floor() as i32),
            z: chunk_of(z.floor() as i32),
        }
    }

    pub fn min_block_x(self) -> i32 {
        self.x * CHUNK_SIZE
    }

    pub fn min_block_z(self) -> i32 {
        self.z * CHUNK_SIZE
    }

    pub fn region(self, region_chunks: i32) -> RegionPos {
        RegionPos {
            x: self.x.div_euclid(region_chunks),
            z: self.z.div_euclid(region_chunks),
        }
    }

    pub fn chebyshev(self, other: Self) -> i32 {
        let dx = (self.x - other.x).abs();
        let dz = (self.z - other.z).abs();
        dx.max(dz)
    }

    pub fn offset(self, dx: i32, dz: i32) -> Self {
        Self {
            x: self.x + dx,
            z: self.z + dz,
        }
    }

    pub fn morton(self) -> MortonKey {
        MortonKey::encode(self)
    }

    pub fn stream_id(self) -> u64 {
        self.morton().0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RegionPos {
    pub x: i32,
    pub z: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkRect {
    pub x0: i32,
    pub z0: i32,
    pub x1: i32,
    pub z1: i32,
}

impl ChunkRect {
    pub const fn new(x0: i32, z0: i32, x1: i32, z1: i32) -> Self {
        Self { x0, z0, x1, z1 }
    }

    pub fn contains(self, chunk: ChunkPos) -> bool {
        chunk.x >= self.x0 && chunk.x < self.x1 && chunk.z >= self.z0 && chunk.z < self.z1
    }

    pub fn width(self) -> i32 {
        self.x1 - self.x0
    }

    pub fn height(self) -> i32 {
        self.z1 - self.z0
    }

    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.z0 >= self.z1
    }

    pub fn touches(self, other: Self) -> bool {
        self.x0 <= other.x1 && other.x0 <= self.x1 && self.z0 <= other.z1 && other.z0 <= self.z1
    }

    pub fn intersect(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            z0: self.z0.max(other.z0),
            x1: self.x1.min(other.x1),
            z1: self.z1.min(other.z1),
        }
    }

    pub fn expand(self, n: i32) -> Self {
        Self {
            x0: self.x0 - n,
            z0: self.z0 - n,
            x1: self.x1 + n,
            z1: self.z1 + n,
        }
    }

    pub fn iter(self) -> ChunkRectIter {
        ChunkRectIter {
            rect: self,
            x: self.x0,
            z: self.z0,
        }
    }
}

pub struct ChunkRectIter {
    rect: ChunkRect,
    x: i32,
    z: i32,
}

impl Iterator for ChunkRectIter {
    type Item = ChunkPos;

    fn next(&mut self) -> Option<Self::Item> {
        if self.z >= self.rect.z1 {
            return None;
        }
        let pos = ChunkPos::new(self.x, self.z);
        self.x += 1;
        if self.x >= self.rect.x1 {
            self.x = self.rect.x0;
            self.z += 1;
        }
        Some(pos)
    }
}

impl fmt::Display for ChunkRect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{},{})×[{},{})", self.x0, self.x1, self.z0, self.z1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn negative_flooring_cases() {
        let pos = BlockPos::containing(-0.1, -64.0, -0.1);
        assert_eq!(pos.x, -1);
        assert_eq!(pos.z, -1);

        let chunk = ChunkPos::containing(-0.1, -0.1);
        assert_eq!(chunk.x, -1);
        assert_eq!(chunk.z, -1);

        let block = BlockPos::new(-1, 0, -1);
        assert_eq!(block.chunk(), ChunkPos::new(-1, -1));
        assert_eq!(block.local().x, 15);
        assert_eq!(block.local().z, 15);
    }

    #[test]
    fn rect_touching_edge_corner_gap() {
        let a = ChunkRect::new(0, 0, 4, 4);
        let edge = ChunkRect::new(4, 0, 8, 4);
        let corner = ChunkRect::new(4, 4, 8, 8);
        let gap = ChunkRect::new(5, 0, 8, 4);
        let overlap = ChunkRect::new(2, 2, 6, 6);

        assert!(a.touches(edge));
        assert!(a.touches(corner));
        assert!(!a.touches(gap));
        assert!(a.touches(overlap));
    }

    #[test]
    fn block_chunk_local_round_trip() {
        let block = BlockPos::new(100, 64, -33);
        let chunk = block.chunk();
        let local = block.local();
        let back = BlockPos::from_chunk_local(chunk, local);
        assert_eq!(block, back);
    }

    #[test]
    fn chunk_region_containment() {
        let chunk = ChunkPos::new(33, -1);
        let region = chunk.region(32);
        assert_eq!(region, RegionPos { x: 1, z: -1 });
        assert!(ChunkRect::new(32, -32, 64, 0).contains(chunk));
    }

    proptest! {
        #[test]
        fn continuous_position_lands_in_chunk(x: f64, z: f64) {
            let chunk = ChunkPos::containing(x, z);
            let block_x = x.floor() as i32;
            let block_z = z.floor() as i32;
            let expected = ChunkPos::new(
                block_x.div_euclid(CHUNK_SIZE),
                block_z.div_euclid(CHUNK_SIZE),
            );
            prop_assert_eq!(chunk, expected);
        }

        #[test]
        fn block_round_trip(x: i32, y: i32, z: i32) {
            let block = BlockPos::new(x, y, z);
            let round = BlockPos::from_chunk_local(block.chunk(), block.local());
            prop_assert_eq!(block, round);
        }
    }
}
