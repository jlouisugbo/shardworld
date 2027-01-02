use std::collections::BTreeMap;
use std::mem;

use sw_core::{BlockPos, ChunkPos, ChunkRect, EntityId, SECTION_HEIGHT, Tick};
use sw_islands::{IslandChunks, IslandSpec};
use sw_rules::{
    Ghost, IslandView, NearbyEntity, NoWeather, OutboxEntry, PlayerAction, RuleCounters, RulesCtx,
    Scratch, WeatherHook,
};
use sw_world::{Aabb, BlockState, Chunk, Entity, ScheduledUpdate, UpdateKind};

use super::{Changed, Halo, IslandOutput, Mail};
use crate::shard::Context;

/// What the rules see of an island: its own chunks, which they can change, and those of other
/// shards as they were at the end of the last tick.
///
/// Chunks of the same shard outside the island are unreadable. The rules never look that far.
pub(super) struct View<'a, 'b> {
    /// Given to the changes made from now on.
    pub order: usize,
    island: &'a IslandSpec,
    chunks: &'a mut IslandChunks<'b, Box<Chunk>>,
    /// The chunks of this shard.
    rect: ChunkRect,
    halo: &'a Halo,
    ctx: &'a Context<'a>,
    /// The chunk storing each entity that is not currently taken.
    homes: BTreeMap<EntityId, ChunkPos>,
    taken: BTreeMap<EntityId, ChunkPos>,
    /// Entities whose position is no longer in the chunk that stores them, possibly repeated.
    crossings: Vec<EntityId>,
    changed: BTreeMap<BlockPos, (usize, BlockState)>,
    spawned: Vec<Entity>,
    outbox: Vec<OutboxEntry>,
    remote_updates: Vec<Mail>,
    counters: RuleCounters,
    scratch: Scratch,
}

impl<'a, 'b> View<'a, 'b> {
    pub fn new(
        island: &'a IslandSpec,
        chunks: &'a mut IslandChunks<'b, Box<Chunk>>,
        rect: ChunkRect,
        halo: &'a Halo,
        ctx: &'a Context<'a>,
    ) -> Self {
        let homes = chunks
            .iter()
            .flat_map(|(pos, chunk)| chunk.entities.keys().map(move |&id| (id, pos)))
            .collect();
        Self {
            order: usize::MAX,
            island,
            chunks,
            rect,
            halo,
            ctx,
            homes,
            taken: BTreeMap::new(),
            crossings: Vec::new(),
            changed: BTreeMap::new(),
            spawned: Vec::new(),
            outbox: Vec::new(),
            remote_updates: Vec::new(),
            counters: RuleCounters::default(),
            scratch: Scratch::default(),
        }
    }

    /// Does nothing if the block is not in the island.
    pub fn schedule_at(&mut self, pos: BlockPos, due: Tick, kind: UpdateKind) {
        if let Some(chunk) = self.chunks.get_mut(pos.chunk()) {
            chunk.schedule(due, pos, kind);
        }
    }

    /// Takes out what left its chunk, and drops what left the world or fell below `lowest`.
    pub fn finish(mut self, lowest: f64) -> IslandOutput {
        for entry in &self.outbox {
            // Everything but the edge of the world is readable from here.
            if let OutboxEntry::ReadableEdge { id } = *entry {
                take(self.chunks, &mut self.homes, id);
            }
        }
        let mut moved = Vec::new();
        for id in mem::take(&mut self.crossings) {
            let Some(&home) = self.homes.get(&id) else {
                continue;
            };
            let entity = self.entity(id).expect("its home is known");
            if entity.chunk() != home {
                moved.extend(take(self.chunks, &mut self.homes, id));
            }
        }
        let fallen: Vec<EntityId> = self
            .homes
            .keys()
            .copied()
            .filter(|&id| self.entity(id).is_some_and(|e| e.pos.y < lowest))
            .collect();
        for id in fallen {
            take(self.chunks, &mut self.homes, id);
        }
        moved.retain(|entity| entity.pos.y >= lowest);
        IslandOutput {
            changes: self
                .changed
                .into_iter()
                .map(|(pos, (order, state))| Changed { order, pos, state })
                .collect(),
            moved,
            spawned: self.spawned,
            outbox: self.outbox,
            remote_updates: self.remote_updates,
        }
    }

    fn is_foreign(&self, c: ChunkPos) -> bool {
        !self.rect.contains(c) && self.ctx.cfg.layout().world_rect().contains(c)
    }

    fn foreign_block(&self, p: BlockPos) -> Option<BlockState> {
        let c = p.chunk();
        if !self.is_foreign(c) {
            return None;
        }
        let y = p.y - self.ctx.cfg.world.min_y;
        if !(0..self.ctx.cfg.world.height_blocks).contains(&y) {
            return Some(BlockState::AIR);
        }
        let generated;
        let sections = match self.halo.get(&c) {
            Some(sections) => sections,
            None => {
                generated = self.ctx.untouched.sections(c, self.ctx.cfg);
                &generated
            }
        };
        let section = &sections[(y / SECTION_HEIGHT) as usize];
        let local = p.local();
        Some(section.get(local.x, (y % SECTION_HEIGHT) as u8, local.z))
    }

    fn query_chunk(&self, pos: ChunkPos, area: &Aabb, out: &mut Vec<NearbyEntity>) {
        let Some(chunk) = self.chunks.get(pos).filter(|c| !c.entities.is_empty()) else {
            return;
        };
        let kinds = &self.ctx.gameplay.kinds;
        let mut ids = Vec::new();
        let margin = kinds.max_half_width();
        chunk.grid.query(pos, area, margin, &mut ids);
        for e in ids.iter().filter_map(|id| chunk.entities.get(id)) {
            let aabb = e.aabb(kinds);
            if aabb.intersects(*area) {
                out.push(NearbyEntity {
                    id: e.id,
                    kind: e.kind,
                    pos: e.pos,
                    aabb,
                    health: e.health,
                    ghost: false,
                });
            }
        }
    }
}

fn take(
    chunks: &mut IslandChunks<'_, Box<Chunk>>,
    homes: &mut BTreeMap<EntityId, ChunkPos>,
    id: EntityId,
) -> Option<Entity> {
    chunks.get_mut(homes.remove(&id)?)?.remove_entity(id)
}

impl IslandView for View<'_, '_> {
    fn tick(&self) -> Tick {
        self.ctx.now
    }

    fn world_seed(&self) -> u64 {
        self.ctx.cfg.run.seed
    }

    fn ctx(&self) -> &RulesCtx {
        self.ctx.gameplay
    }

    fn block(&self, p: BlockPos) -> Option<BlockState> {
        match self.chunks.get(p.chunk()) {
            Some(chunk) => Some(chunk.get(p)),
            None => self.foreign_block(p),
        }
    }

    fn is_owned(&self, c: ChunkPos) -> bool {
        self.chunks.get(c).is_some()
    }

    fn is_readable(&self, c: ChunkPos) -> bool {
        self.is_owned(c) || self.is_foreign(c)
    }

    fn set_block(&mut self, p: BlockPos, s: BlockState) -> bool {
        let world = &self.ctx.cfg.world;
        if !(world.min_y..world.min_y + world.height_blocks).contains(&p.y) {
            return false;
        }
        let Some(chunk) = self.chunks.get_mut(p.chunk()) else {
            return false;
        };
        if chunk.get(p) != s {
            chunk.set(p, s);
            self.changed.insert(p, (self.order, s));
        }
        true
    }

    fn schedule(&mut self, p: BlockPos, delay: u64, kind: UpdateKind) -> bool {
        let due = self.ctx.now.plus(delay);
        if self.is_owned(p.chunk()) {
            self.schedule_at(p, due, kind);
            return true;
        }
        if self.is_foreign(p.chunk()) {
            let pos = p;
            self.remote_updates.push(Mail::Schedule { pos, due, kind });
        }
        false
    }

    fn active_chunks(&self) -> &[ChunkPos] {
        &self.island.active
    }

    fn pop_due_updates(&mut self, c: ChunkPos, out: &mut Vec<ScheduledUpdate>) {
        out.clear();
        if let Some(chunk) = self.chunks.get_mut(c) {
            chunk.pop_due(self.ctx.now, out);
        }
    }

    fn height_at(&self, x: i32, z: i32) -> Option<i32> {
        let p = BlockPos::new(x, 0, z);
        let local = p.local();
        Some(self.chunks.get(p.chunk())?.height_at(local.x, local.z))
    }

    fn sections_per_chunk(&self) -> i32 {
        self.ctx.cfg.derived.sections_per_chunk
    }

    fn tickable_entities(&self, out: &mut Vec<EntityId>) {
        out.clear();
        let active = self.island.active.iter();
        for chunk in active.filter_map(|&pos| self.chunks.get(pos)) {
            out.extend(chunk.entities.keys());
        }
        out.sort_unstable();
    }

    fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.chunks.get(*self.homes.get(&id)?)?.entities.get(&id)
    }

    fn entity_mut(&mut self, id: EntityId) -> Option<&mut Entity> {
        let chunk = self.chunks.get_mut(*self.homes.get(&id)?)?;
        chunk.entities.get_mut(&id)
    }

    fn take_entity(&mut self, id: EntityId) -> Option<Entity> {
        let home = *self.homes.get(&id)?;
        let entity = take(self.chunks, &mut self.homes, id)?;
        self.taken.insert(id, home);
        Some(entity)
    }

    fn put_entity(&mut self, e: Entity) {
        let id = e.id;
        let home = self.taken.remove(&id).expect("it was taken from here");
        if e.chunk() != home {
            self.crossings.push(id);
        }
        self.homes.insert(id, home);
        let chunk = self.chunks.get_mut(home);
        chunk.expect("islands keep their chunks").insert_entity(e);
    }

    fn remove_entity(&mut self, id: EntityId) -> Option<Entity> {
        let entity = take(self.chunks, &mut self.homes, id)?;
        self.counters.removed += 1;
        Some(entity)
    }

    fn ghost(&self, _id: EntityId) -> Option<&Ghost> {
        None
    }

    fn query_entities(&self, area: &Aabb, out: &mut Vec<NearbyEntity>) {
        out.clear();
        let reach = area.expand(self.ctx.gameplay.kinds.max_half_width());
        let min = ChunkPos::containing(reach.min.x, reach.min.z);
        let max = ChunkPos::containing(reach.max.x, reach.max.z);
        for pos in ChunkRect::new(min.x, min.z, max.x + 1, max.z + 1).iter() {
            self.query_chunk(pos, area, out);
        }
        for home in self.crossings.iter().filter_map(|id| self.homes.get(id)) {
            self.query_chunk(*home, area, out);
        }
        out.sort_unstable_by_key(|n| n.id);
        out.dedup_by_key(|n| n.id);
    }

    fn spawn(&mut self, e: Entity) {
        self.counters.spawned += 1;
        self.spawned.push(e);
    }

    fn player_actions(&self, _player: EntityId) -> &[PlayerAction] {
        &[]
    }

    fn push_outbox(&mut self, o: OutboxEntry) {
        self.outbox.push(o);
    }

    fn counters(&mut self) -> &mut RuleCounters {
        &mut self.counters
    }

    fn scratch(&mut self) -> &mut Scratch {
        &mut self.scratch
    }

    fn weather(&self) -> &dyn WeatherHook {
        &NoWeather
    }
}
