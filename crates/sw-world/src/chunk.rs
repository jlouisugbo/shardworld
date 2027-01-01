use std::sync::Arc;

use sw_core::{BlockPos, ChunkPos, LocalBlockPos, ValidatedConfig};

use crate::block::BlockState;
use crate::section::Section;

#[derive(Debug, PartialEq, Eq)]
pub struct Chunk {
    pub pos: ChunkPos,
    min_y: i32,
    /// Copied on the next change if someone else holds them too.
    sections: Arc<[Section]>,
    heightmap: Box<[i16; 256]>,
}

impl Chunk {
    pub fn new_empty(pos: ChunkPos, cfg: &ValidatedConfig) -> Self {
        let min_y = cfg.world.min_y;
        Self {
            pos,
            min_y,
            sections: vec![Section::new_filled(BlockState::AIR); cfg.derived.sections_per_chunk]
                .into(),
            heightmap: Box::new([min_y as i16; 256]),
        }
    }

    pub fn get(&self, p: BlockPos) -> BlockState {
        debug_assert!(p.chunk() == self.pos);
        let max_y = self.min_y + self.sections.len() as i32 * 16;
        if p.y < self.min_y || p.y >= max_y {
            return BlockState::AIR;
        }
        let section_idx = ((p.y - self.min_y) / 16) as usize;
        let y_in_section = ((p.y - self.min_y) % 16) as u8;
        let local = p.local();
        self.sections[section_idx].get(local.x, y_in_section, local.z)
    }

    pub fn set(&mut self, p: BlockPos, state: BlockState) -> BlockState {
        debug_assert!(p.chunk() == self.pos);
        let max_y = self.min_y + self.sections.len() as i32 * 16;
        if p.y < self.min_y || p.y >= max_y {
            return BlockState::AIR;
        }
        let section_idx = ((p.y - self.min_y) / 16) as usize;
        let y_in_section = ((p.y - self.min_y) % 16) as u8;
        let local = p.local();
        let sections = Arc::make_mut(&mut self.sections);
        let old = sections[section_idx].set(local.x, y_in_section, local.z, state);
        self.update_heightmap(local.x, local.z, p.y, old, state);
        old
    }

    fn update_heightmap(&mut self, lx: u8, lz: u8, y: i32, old: BlockState, new: BlockState) {
        let idx = (lx as usize) * 16 + lz as usize;
        let old_solid = old.info().solid;
        let new_solid = new.info().solid;
        if !old_solid && !new_solid {
            return;
        }

        let current = self.heightmap[idx] as i32;
        if new_solid && y + 1 > current {
            self.heightmap[idx] = (y + 1) as i16;
            return;
        }

        if old_solid && current == y + 1 && !new_solid {
            let mut height = self.min_y;
            let max_y = self.min_y + self.sections.len() as i32 * 16;
            for scan_y in (self.min_y..max_y).rev() {
                let block = self.get(BlockPos::from_chunk_local(
                    self.pos,
                    LocalBlockPos {
                        x: lx,
                        y: scan_y,
                        z: lz,
                    },
                ));
                if block.info().solid {
                    height = scan_y + 1;
                    break;
                }
            }
            self.heightmap[idx] = height as i16;
        }
    }

    pub fn height_at(&self, lx: u8, lz: u8) -> i32 {
        let idx = (lx as usize) * 16 + lz as usize;
        self.heightmap[idx] as i32
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// The blocks as they are now. Later changes to the chunk do not show in them, and until there
    /// is one, every call returns the same allocation.
    pub fn shared_sections(&self) -> Arc<[Section]> {
        Arc::clone(&self.sections)
    }
}

#[cfg(test)]
fn recompute_heightmap(chunk: &Chunk, lx: u8, lz: u8) -> i32 {
    let max_y = chunk.min_y + chunk.sections.len() as i32 * 16;
    for y in (chunk.min_y..max_y).rev() {
        let block = chunk.get(BlockPos::from_chunk_local(
            chunk.pos,
            LocalBlockPos { x: lx, y, z: lz },
        ));
        if block.info().solid {
            return y + 1;
        }
    }
    chunk.min_y
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use proptest::prelude::*;
    use sw_core::Config;

    fn test_cfg() -> ValidatedConfig {
        Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap()
    }

    fn chunk_block_pos(chunk: ChunkPos, lx: u8, y: i32, lz: u8) -> BlockPos {
        BlockPos::from_chunk_local(chunk, LocalBlockPos { x: lx, y, z: lz })
    }

    #[test]
    fn shared_sections_keep_what_they_had() {
        let pos = BlockPos::new(3, 70, 5);
        let mut chunk = Chunk::new_empty(pos.chunk(), &test_cfg());
        let before = chunk.shared_sections();
        assert!(Arc::ptr_eq(&before, &chunk.shared_sections()));
        chunk.set(pos, BlockState::STONE);
        assert!(before.iter().all(|section| section.non_air() == 0));
        assert_eq!(chunk.get(pos), BlockState::STONE);
        assert!(!Arc::ptr_eq(&before, &chunk.shared_sections()));
    }

    proptest! {
        #[test]
        fn chunk_set_get_matches_model(
            ops in proptest::collection::vec((0u8..16, -64i32..320, 0u8..16, 0u16..74), 0..100)
        ) {
            let cfg = test_cfg();
            let pos = ChunkPos::new(0, 0);
            let mut chunk = Chunk::new_empty(pos, &cfg);
            let mut model = BTreeMap::new();
            for (lx, y, lz, id) in ops {
                let p = chunk_block_pos(pos, lx, y, lz);
                if p.chunk() != pos {
                    continue;
                }
                let state = BlockState(id);
                model.insert((lx, y, lz), state);
                chunk.set(p, state);
                prop_assert_eq!(chunk.get(p), state);
                prop_assert_eq!(chunk.height_at(lx, lz), recompute_heightmap(&chunk, lx, lz));
            }
            for ((x, y, z), expected) in &model {
                prop_assert_eq!(chunk.get(chunk_block_pos(pos, *x, *y, *z)), *expected);
            }
            for x in 0..16 {
                for z in 0..16 {
                    prop_assert_eq!(chunk.height_at(x, z), recompute_heightmap(&chunk, x, z));
                }
            }
        }
    }
}
