//! What a cluster needs for its world to outlive it. Reading and writing files is up to the caller.

use sw_core::{BlockPos, CHUNK_SIZE, LocalBlockPos, SECTION_HEIGHT};
use sw_world::{BlockState, Chunk, DVec3, Entity, EntityKind, UpdateKind};

use super::Cluster;
use crate::flat;
use crate::gameplay::Mail;
use crate::shard::ChunkSnapshot;

/// In each chunk.
const WIRES_RESUMED_PER_TICK: u64 = 8;

impl Cluster {
    /// Puts changed chunks from an earlier run into the shards that own them now.
    ///
    /// # Panics
    /// If a chunk is outside the world or there twice.
    pub fn load(&mut self, chunks: impl IntoIterator<Item = Chunk>) {
        for mut chunk in chunks {
            self.resume(&mut chunk);
            let pos = chunk.pos;
            let owner = self.cfg.layout().shard_of(pos);
            let owner = owner.unwrap_or_else(|| panic!("{pos:?} is outside the world"));
            let previous = self.shards[owner.index()].chunks.insert(pos, chunk.into());
            assert!(previous.is_ok(), "{pos:?} is there already");
        }
        self.update_spawn();
    }

    /// Files do not say what was going on, so lets every fluid, wire and falling block go on by itself.
    /// Wires take turns, since each looks at those around it.
    fn resume(&self, chunk: &mut Chunk) {
        let start = self.now.next();
        let mut wires = 0;
        for (section, blocks) in (0..).zip(chunk.shared_sections().iter()) {
            let reaction = |state: BlockState| {
                let is_wire = state.wire_power().is_some() && state != BlockState::SIGNAL_SOURCE;
                let fluid = state.fluid().map(|_| UpdateKind::Fluid);
                let falls = state.info().falls.then_some(UpdateKind::FallCheck);
                fluid.or(falls).or(is_wire.then_some(UpdateKind::Signal))
            };
            if !blocks
                .palette()
                .iter()
                .any(|&state| reaction(state).is_some())
            {
                continue;
            }
            for (x, height, z) in cells() {
                let Some(kind) = reaction(blocks.get(x, height, z)) else {
                    continue;
                };
                let y = chunk.min_y() + section * SECTION_HEIGHT + i32::from(height);
                let pos = BlockPos::from_chunk_local(chunk.pos, LocalBlockPos { x, y, z });
                let wait = wires / WIRES_RESUMED_PER_TICK;
                wires += u64::from(kind == UpdateKind::Signal);
                chunk.schedule(start.plus(wait), pos, kind);
            }
        }
    }

    /// Turns falling blocks and primed TNT back into blocks, since entities are not saved. Only for
    /// when the world stops. They are lost where there is no room.
    pub fn settle_entities(&mut self) {
        let mailed = self.mail.iter().flatten().filter_map(|mail| match mail {
            Mail::Entity(entity) => Some(&**entity),
            _ => None,
        });
        let chunks = self.shards.iter().flat_map(|shard| {
            let positions = shard.chunks.positions();
            positions.filter_map(|pos| shard.chunks.get(pos))
        });
        let stored = chunks.flat_map(|chunk| chunk.entities.values());
        let settled: Vec<_> = stored.chain(mailed).filter_map(as_block).collect();
        for (pos, block) in settled {
            self.fill(pos, block);
        }
    }

    /// Sets the block if it is in the world and replaceable, without any reaction to it.
    fn fill(&mut self, pos: BlockPos, block: BlockState) {
        let world = &self.cfg.world;
        let at = pos.chunk();
        let Some(owner) = self.cfg.layout().shard_of(at) else {
            return;
        };
        if !(world.min_y..world.min_y + world.height_blocks).contains(&pos.y) {
            return;
        }
        let shard = &mut self.shards[owner.index()];
        let mut chunk = shard
            .chunks
            .remove(at)
            .unwrap_or_else(|| Box::new(self.untouched.chunk(at, &self.cfg)));
        if chunk.get(pos).info().replaceable {
            chunk.set(pos, block);
            shard.unsaved.insert(at);
        }
        shard.borrowed.remove(&at);
        let previous = shard.chunks.insert(at, chunk);
        assert!(previous.is_ok(), "it was just taken out");
    }

    /// Up to `limit` chunks that changed since they were last returned from here.
    pub fn take_unsaved(&mut self, limit: usize) -> Vec<ChunkSnapshot> {
        let mut taken = Vec::new();
        for shard in &mut self.shards {
            while taken.len() < limit
                && let Some(pos) = shard.unsaved.pop_first()
            {
                let chunk = shard.chunks.get(pos).expect("changed chunks stay loaded");
                let sections = chunk.shared_sections();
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

/// The block that an entity was or will be, and where.
fn as_block(entity: &Entity) -> Option<(BlockPos, BlockState)> {
    let block = match entity.kind {
        EntityKind::FallingBlock => entity.block?,
        EntityKind::PrimedTnt => BlockState::TNT,
        _ => return None,
    };
    let DVec3 { x, y, z } = entity.pos;
    let pos = BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32);
    Some((pos, block))
}

/// Every position in a section, as x, y and z.
fn cells() -> impl Iterator<Item = (u8, u8, u8)> {
    let side = CHUNK_SIZE as u8;
    (0..SECTION_HEIGHT as u8)
        .flat_map(move |y| (0..side).flat_map(move |x| (0..side).map(move |z| (x, y, z))))
}
