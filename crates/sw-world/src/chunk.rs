use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sw_core::{BlockPos, ChunkPos, EntityId, LocalBlockPos, Tick, ValidatedConfig};

use crate::block::BlockState;
use crate::entity::Entity;
use crate::grid::SpatialGrid;
use crate::section::Section;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyFlags {
    pub blocks_this_tick: bool,
    pub entities_this_tick: bool,
    pub unsaved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ScheduledUpdate {
    pub due: Tick,
    pub pos: BlockPos,
    pub seq: u64,
    pub kind: UpdateKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum UpdateKind {
    Fluid,
    FallCheck,
    Signal,
    NeighborChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockEntity {
    pub kind: u16,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub struct Chunk {
    pub pos: ChunkPos,
    min_y: i32,
    /// Copied on the next change if someone else holds them too.
    sections: Arc<[Section]>,
    heightmap: Box<[i16; 256]>,
    pub block_entities: BTreeMap<LocalBlockPos, BlockEntity>,
    pub scheduled: BTreeSet<ScheduledUpdate>,
    next_seq: u64,
    pub entities: BTreeMap<EntityId, Entity>,
    pub grid: SpatialGrid,
    pub owner_tag: u32,
    pub dirty: DirtyFlags,
}

impl Chunk {
    pub fn new_empty(pos: ChunkPos, cfg: &ValidatedConfig) -> Self {
        let min_y = cfg.world.min_y;
        let section_count = cfg.derived.sections_per_chunk as usize;
        let sections = (0..section_count)
            .map(|_| Section::new_filled(BlockState::AIR))
            .collect();
        let heightmap = Box::new([min_y as i16; 256]);
        Self {
            pos,
            min_y,
            sections,
            heightmap,
            block_entities: BTreeMap::new(),
            scheduled: BTreeSet::new(),
            next_seq: 0,
            entities: BTreeMap::new(),
            grid: SpatialGrid::new(),
            owner_tag: u32::MAX,
            dirty: DirtyFlags::default(),
        }
    }

    /// A chunk at `pos` with the same blocks and nothing else. Shares them until either changes.
    pub fn copy_blocks_to(&self, pos: ChunkPos) -> Self {
        Self {
            pos,
            min_y: self.min_y,
            sections: Arc::clone(&self.sections),
            heightmap: self.heightmap.clone(),
            block_entities: BTreeMap::new(),
            scheduled: BTreeSet::new(),
            next_seq: 0,
            entities: BTreeMap::new(),
            grid: SpatialGrid::new(),
            owner_tag: u32::MAX,
            dirty: DirtyFlags::default(),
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

        self.dirty.blocks_this_tick = true;
        self.dirty.unsaved = true;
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

    /// Does nothing if the same update is due at that tick already.
    pub fn schedule(&mut self, due: Tick, pos: BlockPos, kind: UpdateKind) {
        let first = ScheduledUpdate {
            due,
            pos,
            seq: 0,
            kind: UpdateKind::Fluid,
        };
        let mut same = self.scheduled.range(first..);
        let is_there = same
            .by_ref()
            .take_while(|u| u.due == due && u.pos == pos)
            .any(|u| u.kind == kind);
        if is_there {
            return;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.scheduled.insert(ScheduledUpdate {
            due,
            pos,
            seq,
            kind,
        });
    }

    pub fn pop_due(&mut self, tick: Tick, out: &mut Vec<ScheduledUpdate>) {
        let due: Vec<ScheduledUpdate> = self
            .scheduled
            .iter()
            .filter(|u| u.due.0 <= tick.0)
            .copied()
            .collect();
        for update in due {
            self.scheduled.remove(&update);
            out.push(update);
        }
    }

    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// The blocks as they are now. Later changes to the chunk do not show in them, and until there
    /// is one, every call returns the same allocation.
    pub fn shared_sections(&self) -> Arc<[Section]> {
        Arc::clone(&self.sections)
    }

    pub fn min_y(&self) -> i32 {
        self.min_y
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        pos: ChunkPos,
        min_y: i32,
        sections: Vec<Section>,
        heightmap: Box<[i16; 256]>,
        block_entities: BTreeMap<LocalBlockPos, BlockEntity>,
        scheduled: BTreeSet<ScheduledUpdate>,
        next_seq: u64,
        entities: BTreeMap<EntityId, Entity>,
        owner_tag: u32,
    ) -> Self {
        let mut chunk = Self {
            pos,
            min_y,
            sections: sections.into(),
            heightmap,
            block_entities,
            scheduled,
            next_seq,
            entities,
            grid: SpatialGrid::new(),
            owner_tag,
            dirty: DirtyFlags::default(),
        };
        for entity in chunk.entities.values() {
            chunk.grid.insert(chunk.pos, entity.id, entity.pos);
        }
        chunk
    }

    pub fn insert_entity(&mut self, e: Entity) {
        self.grid.insert(self.pos, e.id, e.pos);
        self.entities.insert(e.id, e);
        self.dirty.entities_this_tick = true;
        self.dirty.unsaved = true;
    }

    pub fn remove_entity(&mut self, id: EntityId) -> Option<Entity> {
        if let Some(e) = self.entities.remove(&id) {
            self.grid.remove(self.pos, id, e.pos);
            self.dirty.entities_this_tick = true;
            self.dirty.unsaved = true;
            Some(e)
        } else {
            None
        }
    }

    pub fn move_entity_within(&mut self, id: EntityId, new_pos: crate::math::DVec3) {
        if let Some(e) = self.entities.get_mut(&id) {
            let old = e.pos;
            e.pos = new_pos;
            self.grid.moved(self.pos, id, old, new_pos);
            self.dirty.entities_this_tick = true;
        }
    }

    pub(crate) fn rebuild_heightmap(&mut self) {
        let max_y = self.min_y + self.sections.len() as i32 * 16;
        for lx in 0..16u8 {
            for lz in 0..16u8 {
                let mut height = self.min_y;
                for y in (self.min_y..max_y).rev() {
                    let block = self.get(BlockPos::from_chunk_local(
                        self.pos,
                        LocalBlockPos { x: lx, y, z: lz },
                    ));
                    if block.info().solid {
                        height = y + 1;
                        break;
                    }
                }
                self.heightmap[(lx as usize) * 16 + lz as usize] = height as i16;
            }
        }
    }

    pub fn entity_count(&self) -> usize {
        self.entities.len()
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
    fn scheduled_updates_ordered() {
        let cfg = test_cfg();
        let mut chunk = Chunk::new_empty(ChunkPos::new(0, 0), &cfg);
        chunk.schedule(Tick(10), BlockPos::new(0, 64, 0), UpdateKind::Fluid);
        chunk.schedule(Tick(5), BlockPos::new(1, 64, 0), UpdateKind::Signal);
        chunk.schedule(Tick(10), BlockPos::new(0, 64, 0), UpdateKind::FallCheck);
        let mut out = Vec::new();
        chunk.pop_due(Tick(10), &mut out);
        assert_eq!(out.len(), 3);
        assert!(out[0].due <= out[1].due);
        assert!(out[1].due <= out[2].due);
        for i in 1..out.len() {
            assert!(out[i - 1] <= out[i]);
        }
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
                for ((mx, my, mz), expected) in &model {
                    let mp = chunk_block_pos(pos, *mx, *my, *mz);
                    prop_assert_eq!(chunk.get(mp), *expected);
                }
                for lx2 in 0..16u8 {
                    for lz2 in 0..16u8 {
                        let expected = recompute_heightmap(&chunk, lx2, lz2);
                        prop_assert_eq!(chunk.height_at(lx2, lz2), expected);
                    }
                }
            }
        }
    }
}
