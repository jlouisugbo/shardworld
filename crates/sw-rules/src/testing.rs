//! A whole-world, single-owner [`IslandView`] for tests.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sw_core::{BlockPos, CHUNK_SIZE, ChunkPos, EntityId, ShardId, Tick, ValidatedConfig};
use sw_world::{
    Aabb, BlockState, Chunk, Entity, PlayerAction, PlayerInputState, ScheduledUpdate, UpdateKind,
    hash_shard,
};

use crate::scratch::Scratch;
use crate::view::{
    Ghost, IslandView, NearbyEntity, NoWeather, OutboxEntry, RuleCounters, RulesCtx, WeatherHook,
};

/// Every loaded chunk is owned, readable and active, unless a test says otherwise.
///
/// Test harness: methods panic on an invalid `[rules]` config or an exhausted id space.
pub struct SimpleWorld {
    pub ctx: Arc<RulesCtx>,
    tick: Tick,
    seed: u64,
    chunks: BTreeMap<ChunkPos, Chunk>,
    active: Vec<ChunkPos>,
    unreadable: BTreeSet<ChunkPos>,
    /// Chunk storing each entity that is not currently taken.
    entity_index: BTreeMap<EntityId, ChunkPos>,
    taken: Vec<(EntityId, ChunkPos)>,
    ghosts: BTreeMap<EntityId, Ghost>,
    spawn_queue: Vec<Entity>,
    crossings: Vec<EntityId>,
    outbox: Vec<OutboxEntry>,
    counters: RuleCounters,
    scratch: Scratch,
    grid_ids: RefCell<Vec<EntityId>>,
    next_entity: u64,
    actions: BTreeMap<EntityId, Vec<PlayerAction>>,
}

impl SimpleWorld {
    pub fn new(cfg: ValidatedConfig) -> Self {
        let seed = cfg.run.seed;
        Self {
            ctx: RulesCtx::new(cfg).expect("valid [rules] config"),
            tick: Tick::ZERO,
            seed,
            chunks: BTreeMap::new(),
            active: Vec::new(),
            unreadable: BTreeSet::new(),
            entity_index: BTreeMap::new(),
            taken: Vec::new(),
            ghosts: BTreeMap::new(),
            spawn_queue: Vec::new(),
            crossings: Vec::new(),
            outbox: Vec::new(),
            counters: RuleCounters::default(),
            scratch: Scratch::default(),
            grid_ids: RefCell::default(),
            next_entity: 1,
            actions: BTreeMap::new(),
        }
    }

    /// Chunks (0,0)..(size,size) with one layer of stone at `ground_y`.
    pub fn flat(cfg: ValidatedConfig, size_chunks: i32, ground_y: i32) -> Self {
        let mut w = Self::new(cfg);
        for cx in 0..size_chunks {
            for cz in 0..size_chunks {
                let pos = ChunkPos::new(cx, cz);
                let (x0, z0) = (pos.min_block_x(), pos.min_block_z());
                let chunk = w.ensure_chunk(pos);
                for x in x0..x0 + CHUNK_SIZE {
                    for z in z0..z0 + CHUNK_SIZE {
                        chunk.set(BlockPos::new(x, ground_y, z), BlockState::STONE);
                    }
                }
            }
        }
        w
    }

    fn ensure_chunk(&mut self, pos: ChunkPos) -> &mut Chunk {
        let Self {
            chunks,
            active,
            ctx,
            ..
        } = self;
        chunks.entry(pos).or_insert_with(|| {
            if let Err(at) = active.binary_search(&pos) {
                active.insert(at, pos);
            }
            Chunk::new_empty(pos, &ctx.cfg)
        })
    }

    /// Restricts ticking to `chunks`. Chunks loaded later become active as usual.
    pub fn set_active(&mut self, chunks: impl IntoIterator<Item = ChunkPos>) {
        self.active = chunks.into_iter().collect();
        self.active.sort_unstable();
        self.active.dedup();
    }

    /// Places a block and notifies its neighbors, as a rule would.
    pub fn place_block(&mut self, pos: BlockPos, state: BlockState) {
        crate::blocks::set_block_notify(self, pos, state);
    }

    /// Adds an entity under its own id, which must be unused. Later spawns get larger ids.
    pub fn add_entity(&mut self, e: Entity) {
        assert!(self.entity(e.id).is_none(), "duplicate entity id {}", e.id);
        self.next_entity = self.next_entity.max(e.id.counter() + 1);
        self.store(e);
    }

    fn store(&mut self, e: Entity) {
        let chunk = e.chunk();
        self.entity_index.insert(e.id, chunk);
        self.ensure_chunk(chunk).insert_entity(e);
    }

    /// Actions for the next tick only.
    pub fn set_actions(&mut self, player: EntityId, actions: Vec<PlayerAction>) {
        self.actions.insert(player, actions);
    }

    /// Movement input, kept until changed.
    pub fn set_input(&mut self, player: EntityId, input: PlayerInputState) {
        if let Some(e) = self.entity_mut(player) {
            e.input = input;
        }
    }

    /// Makes a chunk behave as outside owned ∪ halo.
    pub fn mark_unreadable(&mut self, pos: ChunkPos) {
        self.unreadable.insert(pos);
    }

    pub fn add_ghost(&mut self, ghost: Ghost) {
        self.ghosts.insert(ghost.id, ghost);
    }

    pub fn run_ticks(&mut self, n: u64) {
        for _ in 0..n {
            crate::tick_island(self);
            self.finish_tick();
        }
    }

    /// Applies crossings and spawns in queue order, then advances the tick.
    pub fn finish_tick(&mut self) {
        let mut crossings = std::mem::take(&mut self.crossings);
        for id in crossings.drain(..) {
            if let Some(chunk) = self.entity_index.get(&id)
                && let Some(chunk) = self.chunks.get_mut(chunk)
                && let Some(e) = chunk.remove_entity(id)
            {
                self.store(e);
            }
        }
        self.crossings = crossings;
        let mut spawns = std::mem::take(&mut self.spawn_queue);
        for mut e in spawns.drain(..) {
            e.id = EntityId::new(ShardId(0), self.next_entity).expect("entity ids left");
            self.next_entity += 1;
            self.store(e);
        }
        self.spawn_queue = spawns;
        self.actions.clear();
        self.tick = self.tick.next();
    }

    pub fn hash(&self) -> u128 {
        hash_shard(self.chunks.values())
    }

    /// Every entry pushed since the world was created.
    pub fn outbox(&self) -> &[OutboxEntry] {
        &self.outbox
    }

    pub fn counters(&self) -> &RuleCounters {
        &self.counters
    }

    /// The chunk currently storing an entity.
    pub fn entity_chunk(&self, id: EntityId) -> Option<ChunkPos> {
        self.entity_index.get(&id).copied()
    }

    pub fn entities(&self) -> impl Iterator<Item = &Entity> {
        self.entity_index
            .iter()
            .filter_map(|(id, chunk)| self.chunks.get(chunk)?.entities.get(id))
    }

    fn query_chunk(&self, pos: ChunkPos, area: &Aabb, out: &mut Vec<NearbyEntity>) {
        let Some(chunk) = self.chunks.get(&pos) else {
            return;
        };
        if chunk.entities.is_empty() {
            return;
        }
        let kinds = &self.ctx.kinds;
        let mut ids = self.grid_ids.borrow_mut();
        ids.clear();
        chunk
            .grid
            .query(pos, area, kinds.max_half_width(), &mut ids);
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

impl IslandView for SimpleWorld {
    fn tick(&self) -> Tick {
        self.tick
    }

    fn world_seed(&self) -> u64 {
        self.seed
    }

    fn ctx(&self) -> &RulesCtx {
        &self.ctx
    }

    fn block(&self, p: BlockPos) -> Option<BlockState> {
        let c = p.chunk();
        if self.unreadable.contains(&c) {
            return None;
        }
        self.chunks.get(&c).map(|chunk| chunk.get(p))
    }

    fn is_owned(&self, c: ChunkPos) -> bool {
        self.chunks.contains_key(&c) && !self.unreadable.contains(&c)
    }

    fn is_readable(&self, c: ChunkPos) -> bool {
        self.is_owned(c)
    }

    fn set_block(&mut self, p: BlockPos, s: BlockState) -> bool {
        let world = &self.ctx.cfg.world;
        if !(world.min_y..world.min_y + world.height_blocks).contains(&p.y)
            || !self.is_owned(p.chunk())
        {
            return false;
        }
        let Some(chunk) = self.chunks.get_mut(&p.chunk()) else {
            return false;
        };
        chunk.set(p, s);
        true
    }

    fn schedule(&mut self, p: BlockPos, delay: u64, kind: UpdateKind) -> bool {
        if !self.is_owned(p.chunk()) {
            return false;
        }
        let due = self.tick.plus(delay);
        let Some(chunk) = self.chunks.get_mut(&p.chunk()) else {
            return false;
        };
        chunk.schedule(due, p, kind);
        true
    }

    fn active_chunks(&self) -> &[ChunkPos] {
        &self.active
    }

    fn pop_due_updates(&mut self, c: ChunkPos, out: &mut Vec<ScheduledUpdate>) {
        out.clear();
        if let Some(chunk) = self.chunks.get_mut(&c) {
            chunk.pop_due(self.tick, out);
        }
    }

    fn height_at(&self, x: i32, z: i32) -> Option<i32> {
        let p = BlockPos::new(x, 0, z);
        if !self.is_readable(p.chunk()) {
            return None;
        }
        let local = p.local();
        Some(self.chunks.get(&p.chunk())?.height_at(local.x, local.z))
    }

    fn sections_per_chunk(&self) -> i32 {
        self.ctx.cfg.derived.sections_per_chunk
    }

    fn tickable_entities(&self, out: &mut Vec<EntityId>) {
        out.clear();
        for chunk in self.active.iter().filter_map(|pos| self.chunks.get(pos)) {
            out.extend(chunk.entities.keys());
        }
        out.sort_unstable();
    }

    fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.chunks
            .get(self.entity_index.get(&id)?)?
            .entities
            .get(&id)
    }

    fn entity_mut(&mut self, id: EntityId) -> Option<&mut Entity> {
        self.chunks
            .get_mut(self.entity_index.get(&id)?)?
            .entities
            .get_mut(&id)
    }

    fn take_entity(&mut self, id: EntityId) -> Option<Entity> {
        let chunk = self.entity_index.remove(&id)?;
        let e = self.chunks.get_mut(&chunk)?.remove_entity(id)?;
        self.taken.push((id, chunk));
        Some(e)
    }

    fn put_entity(&mut self, e: Entity) {
        let Some(at) = self.taken.iter().position(|(id, _)| *id == e.id) else {
            debug_assert!(false, "put_entity without take_entity: {}", e.id);
            return;
        };
        let (id, storage) = self.taken.swap_remove(at);
        if e.chunk() != storage {
            self.crossings.push(id);
        }
        self.entity_index.insert(id, storage);
        self.ensure_chunk(storage).insert_entity(e);
    }

    fn remove_entity(&mut self, id: EntityId) -> Option<Entity> {
        let chunk = self.entity_index.remove(&id)?;
        let e = self.chunks.get_mut(&chunk)?.remove_entity(id)?;
        self.counters.removed += 1;
        Some(e)
    }

    fn ghost(&self, id: EntityId) -> Option<&Ghost> {
        self.ghosts.get(&id)
    }

    fn query_entities(&self, area: &Aabb, out: &mut Vec<NearbyEntity>) {
        out.clear();
        let reach = area.expand(self.ctx.kinds.max_half_width());
        let min = ChunkPos::containing(reach.min.x, reach.min.z);
        let max = ChunkPos::containing(reach.max.x, reach.max.z);
        for x in min.x..=max.x {
            let column = ChunkPos::new(x, min.z)..=ChunkPos::new(x, max.z);
            for (&pos, _) in self.chunks.range(column) {
                self.query_chunk(pos, area, out);
            }
        }
        for id in &self.crossings {
            if let Some(&storage) = self.entity_index.get(id) {
                self.query_chunk(storage, area, out);
            }
        }
        for g in self.ghosts.values() {
            let info = self.ctx.kinds.info(g.kind);
            let aabb = Aabb::from_center_bottom(g.pos, info.width, info.height);
            if aabb.intersects(*area) {
                out.push(NearbyEntity {
                    id: g.id,
                    kind: g.kind,
                    pos: g.pos,
                    aabb,
                    health: g.health,
                    ghost: true,
                });
            }
        }
        out.sort_unstable_by_key(|n| n.id);
        out.dedup_by_key(|n| n.id);
    }

    fn spawn(&mut self, e: Entity) {
        self.counters.spawned += 1;
        self.spawn_queue.push(e);
    }

    fn player_actions(&self, player: EntityId) -> &[PlayerAction] {
        self.actions.get(&player).map_or(&[], Vec::as_slice)
    }

    fn push_outbox(&mut self, o: OutboxEntry) {
        // A single world has no other owner that could still hold the target.
        if let OutboxEntry::Teleport { target, .. } = &o
            && !self.ghosts.contains_key(target)
        {
            self.counters.intent_dropped += 1;
            return;
        }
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
