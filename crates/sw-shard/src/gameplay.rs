//! What happens to a shard's blocks and entities in a tick.
//!
//! Everything that changes a block goes through here: the edits of players, what other shards
//! asked for, and the rules of `sw_rules` (fluids, signals, falling blocks, fire, TNT, arrows).
//! Only chunks where something can happen are ticked, in islands that never share a chunk.
//!
//! A shard changes only its own chunks. It reads its neighbors' as they were at the end of the last
//! tick, and sends them [`Mail`] for what it cannot do itself, which they get in the next tick.

mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sw_core::{BlockPos, ChunkPos, ChunkRect, EntityId, ShardId, Tick};
use sw_islands::{IslandChunks, IslandPanic, IslandSpec, build_islands, tick_islands};
use sw_rules::blocks::set_block_notify;
use sw_rules::{IntentCause, OutboxEntry, seam, tick_island};
use sw_world::{BlockState, Chunk, DVec3, Entity, EntityKind, ItemStack, Section, UpdateKind};

use self::view::View;
use crate::player::PublicPlayer;
use crate::shard::{Context, Shard};

/// The rules look at most one chunk past a chunk that they tick.
const ISLAND_BUFFER_CHUNKS: i32 = 1;
/// How deep into its neighbors a shard looks. Signals reach furthest, 16 blocks.
const HALO_CHUNKS: i32 = 2;
/// How far below the world something falls before it is gone.
const VOID_DEPTH: f64 = 16.0;

/// A change that its player may request, for the shard that owns the block.
pub(crate) struct Edit {
    /// Its position among all inputs of the tick.
    pub order: usize,
    pub pos: BlockPos,
    pub change: Change,
}

#[derive(Clone, Copy)]
pub(crate) enum Change {
    Set(BlockState),
    /// Uses a lighter on the block, which sets fire to `beside` unless the block reacts.
    Ignite {
        beside: BlockPos,
    },
}

/// A block that changed in this tick, with its state at the end.
pub(crate) struct Changed {
    /// That of the last edit, or the highest number if a rule changed the block.
    pub order: usize,
    pub pos: BlockPos,
    pub state: BlockState,
}

/// What one shard sends another.
#[derive(Debug, PartialEq)]
pub(crate) enum Mail {
    /// It belongs to the receiver from now on.
    Entity(Box<Entity>),
    SetBlock {
        pos: BlockPos,
        expected: BlockState,
        new: BlockState,
        cause: IntentCause,
    },
    /// A change next to the border may matter to a block behind it.
    Schedule {
        pos: BlockPos,
        due: Tick,
        kind: UpdateKind,
    },
    Explosion {
        center: DVec3,
        power: f64,
        seed: u64,
        source: Option<EntityId>,
        overlay: Arc<[(BlockPos, BlockState)]>,
    },
}

/// What everyone may know about an entity that is not a player.
#[derive(Clone, Debug, PartialEq)]
pub struct PublicEntity {
    pub id: EntityId,
    pub kind: EntityKind,
    pub pos: DVec3,
    /// In blocks per tick.
    pub vel: DVec3,
    pub on_ground: bool,
    /// Of a falling block.
    pub block: Option<BlockState>,
    /// Of a dropped item.
    pub item: Option<ItemStack>,
}

impl PublicEntity {
    fn new(entity: &Entity) -> Self {
        Self {
            id: entity.id,
            kind: entity.kind,
            pos: entity.pos,
            vel: entity.vel,
            on_ground: entity.on_ground,
            block: entity.block,
            item: entity.item,
        }
    }

    pub(crate) fn chunk(&self) -> ChunkPos {
        ChunkPos::containing(self.pos.x, self.pos.z)
    }
}

/// The changed chunks near the borders of all shards, as of the end of the last tick.
pub(crate) type Halo = BTreeMap<ChunkPos, Arc<[Section]>>;

#[derive(Default)]
pub(crate) struct Outcome {
    pub changes: Vec<Changed>,
    pub mail: Vec<(ShardId, Mail)>,
    pub entities: Vec<PublicEntity>,
}

/// What has to be done in a chunk before the rules run.
#[derive(Default)]
struct Jobs {
    mail: Vec<Mail>,
    edits: Vec<Edit>,
}

/// What an island leaves for the shard to do.
struct IslandOutput {
    changes: Vec<Changed>,
    /// Entities that left the chunk they were in.
    moved: Vec<Entity>,
    /// Entities without an id.
    spawned: Vec<Entity>,
    outbox: Vec<OutboxEntry>,
    remote_updates: Vec<Mail>,
}

impl Shard {
    /// The chunks that neighbors may look at.
    pub fn border_chunks(&self) -> impl Iterator<Item = (ChunkPos, Arc<[Section]>)> {
        let inner = self.rect.expand(-HALO_CHUNKS);
        self.chunks
            .positions()
            .filter(move |&pos| !inner.contains(pos) && !self.borrowed.contains(&pos))
            .filter_map(|pos| Some((pos, self.chunks.get(pos)?.shared_sections())))
    }

    /// Runs one tick of everything but players. `edits` must be in order, and `players` are those of
    /// all shards.
    pub fn play(
        &mut self,
        edits: Vec<Edit>,
        mail: Vec<Mail>,
        players: &[PublicPlayer],
        halo: &Halo,
        ctx: &Context,
    ) -> Result<Outcome, IslandPanic> {
        let jobs = self.sort_jobs(edits, mail, ctx);
        let mut active: BTreeSet<ChunkPos> = jobs.keys().copied().collect();
        active.extend(self.busy_chunks(players, ctx));
        if active.is_empty() {
            return Ok(Outcome::default());
        }
        for &pos in &active {
            let around = ChunkRect::new(pos.x, pos.z, pos.x + 1, pos.z + 1);
            for near in around
                .expand(ISLAND_BUFFER_CHUNKS)
                .intersect(self.rect)
                .iter()
            {
                self.borrow_chunk(near, ctx);
            }
        }

        let active: Vec<ChunkPos> = active.into_iter().collect();
        build_islands(
            &active,
            ISLAND_BUFFER_CHUNKS,
            self.rect,
            self.chunks.positions(),
            &|chunk| {
                let entities = self.chunks.get(chunk).map_or(0, |c| c.entity_count());
                1 + entities as u64
            },
            &mut self.scratch,
            &mut self.plan,
        )
        .expect("both chunk lists come from sorted sets");
        let rect = self.rect;
        let outputs = tick_islands(&mut self.chunks, &self.plan, ctx.mode, |island, chunks| {
            tick_one(island, chunks, &jobs, players, rect, halo, ctx)
        })
        .expect("the plan was just built for these chunks");

        let mut outcome = Outcome::default();
        for output in outputs {
            let output = output?;
            outcome.changes.extend(output.changes);
            for mail in output.remote_updates {
                if let Mail::Schedule { pos, .. } = mail {
                    send(&mut outcome.mail, pos.chunk(), mail, ctx);
                }
            }
            for entry in output.outbox {
                self.post(entry, &mut outcome.mail, ctx);
            }
            for entity in output.moved {
                self.place(entity, &mut outcome, ctx);
            }
            for mut entity in output.spawned {
                entity.id = self.new_entity_id();
                self.place(entity, &mut outcome, ctx);
            }
        }
        self.settle(&mut outcome);
        Ok(outcome)
    }

    pub fn new_entity_id(&mut self) -> EntityId {
        self.next_entity += 1;
        EntityId::new(self.id, self.next_entity).expect("a shard never runs out of entity ids")
    }

    /// Puts new entities into their chunks, and everything else with the chunk it is about.
    fn sort_jobs(
        &mut self,
        edits: Vec<Edit>,
        mail: Vec<Mail>,
        ctx: &Context,
    ) -> BTreeMap<ChunkPos, Jobs> {
        let mut jobs: BTreeMap<ChunkPos, Jobs> = BTreeMap::new();
        for mail in mail {
            let chunk = match &mail {
                Mail::SetBlock { pos, .. } | Mail::Schedule { pos, .. } => pos.chunk(),
                Mail::Explosion { center, .. } => {
                    // All chunks in reach end up in one island, since they are neighbors.
                    let mut reached = blast_area(*center, ctx).intersect(self.rect).iter();
                    let Some(first) = reached.next() else {
                        continue;
                    };
                    for chunk in reached {
                        jobs.entry(chunk).or_default();
                    }
                    first
                }
                Mail::Entity(_) => {
                    let Mail::Entity(entity) = mail else {
                        unreachable!("it was just matched");
                    };
                    let chunk = entity.chunk();
                    self.borrow_chunk(chunk, ctx);
                    self.insert_entity(*entity);
                    continue;
                }
            };
            jobs.entry(chunk).or_default().mail.push(mail);
        }
        for edit in edits {
            jobs.entry(edit.pos.chunk()).or_default().edits.push(edit);
        }
        jobs
    }

    /// Loaded chunks where a rule can change something in this tick. In all others only random ticks
    /// would be due, and there is nothing in them that reacts to those.
    fn busy_chunks(&self, players: &[PublicPlayer], ctx: &Context) -> Vec<ChunkPos> {
        let reach = ctx.cfg.world.simulation_distance_chunks;
        let is_near_player = |pos: ChunkPos| {
            let mut centers = players.iter().map(|player| player.pose.chunk());
            centers.any(|center| center.chebyshev(pos) <= reach)
        };
        self.chunks
            .positions()
            .filter(|&pos| {
                let Some(chunk) = self.chunks.get(pos) else {
                    return false;
                };
                let is_due = chunk.scheduled.first().is_some_and(|u| u.due <= ctx.now);
                is_due
                    || !chunk.entities.is_empty()
                    || (reacts_to_random_ticks(chunk) && is_near_player(pos))
            })
            .collect()
    }

    /// Generates the chunk if it is not loaded.
    fn borrow_chunk(&mut self, pos: ChunkPos, ctx: &Context) {
        if self.chunks.get(pos).is_none() {
            let chunk = Box::new(ctx.untouched.chunk(pos, ctx.cfg));
            assert!(self.chunks.insert(pos, chunk).is_ok(), "it was not loaded");
            self.borrowed.insert(pos);
        }
    }

    /// # Panics
    /// If its chunk is not loaded.
    fn insert_entity(&mut self, entity: Entity) {
        let pos = entity.chunk();
        let mut chunk = self.chunks.remove(pos).expect("its chunk is loaded");
        chunk.insert_entity(entity);
        assert!(self.chunks.insert(pos, chunk).is_ok(), "it was taken out");
    }

    /// Keeps an entity, or sends it to the shard where it is now. Outside the world it is gone.
    fn place(&mut self, entity: Entity, outcome: &mut Outcome, ctx: &Context) {
        let chunk = entity.chunk();
        match ctx.cfg.layout().shard_of(chunk) {
            Some(owner) if owner == self.id => {
                self.borrow_chunk(chunk, ctx);
                self.insert_entity(entity);
            }
            Some(owner) => {
                outcome.entities.push(PublicEntity::new(&entity));
                outcome.mail.push((owner, Mail::Entity(Box::new(entity))));
            }
            None => {}
        }
    }

    fn post(&self, entry: OutboxEntry, mail: &mut Vec<(ShardId, Mail)>, ctx: &Context) {
        match entry {
            OutboxEntry::BlockIntent {
                pos,
                expected,
                new,
                cause,
            } => {
                let change = Mail::SetBlock {
                    pos,
                    expected,
                    new,
                    cause,
                };
                send(mail, pos.chunk(), change, ctx);
            }
            OutboxEntry::Explosion {
                center,
                power,
                seed,
                source,
                overlay,
            } => {
                let layout = ctx.cfg.layout();
                let area = blast_area(center, ctx);
                let reached: BTreeSet<ShardId> = area
                    .iter()
                    .filter_map(|chunk| layout.shard_of(chunk))
                    .filter(|&shard| shard != self.id)
                    .collect();
                let overlay: Arc<[_]> = overlay.into();
                mail.extend(reached.into_iter().map(|shard| {
                    let explosion = Mail::Explosion {
                        center,
                        power,
                        seed,
                        source,
                        overlay: Arc::clone(&overlay),
                    };
                    (shard, explosion)
                }));
            }
            // `tick_one` has dealt with the first. The others are about players and mobs, which the
            // rules do not see yet.
            OutboxEntry::ReadableEdge { .. }
            | OutboxEntry::Damage { .. }
            | OutboxEntry::Teleport { .. }
            | OutboxEntry::PickupByGhost { .. }
            | OutboxEntry::GiveItem { .. }
            | OutboxEntry::Cosmetic { .. }
            | OutboxEntry::Alarm { .. } => {}
        }
    }

    /// Lists the entities, and forgets generated chunks that nothing happened to.
    fn settle(&mut self, outcome: &mut Outcome) {
        for change in &outcome.changes {
            self.borrowed.remove(&change.pos.chunk());
            self.unsaved.insert(change.pos.chunk());
        }
        let positions: Vec<ChunkPos> = self.chunks.positions().collect();
        for pos in positions {
            let chunk = self.chunks.get(pos).expect("it was just listed");
            let entities = chunk.entities.values().map(PublicEntity::new);
            outcome.entities.extend(entities);
            let is_idle = chunk.entities.is_empty() && chunk.scheduled.is_empty();
            if is_idle && self.borrowed.remove(&pos) {
                self.chunks.remove(pos);
            }
        }
    }
}

fn send(mail: &mut Vec<(ShardId, Mail)>, to: ChunkPos, what: Mail, ctx: &Context) {
    if let Some(owner) = ctx.cfg.layout().shard_of(to) {
        mail.push((owner, what));
    }
}

/// The chunks that an explosion can reach.
fn blast_area(center: DVec3, ctx: &Context) -> ChunkRect {
    let radius = ctx.cfg.limits.max_explosion_radius;
    let min = ChunkPos::containing(center.x - radius, center.z - radius);
    let max = ChunkPos::containing(center.x + radius, center.z + radius);
    ChunkRect::new(min.x, min.z, max.x + 1, max.z + 1)
}

fn reacts_to_random_ticks(chunk: &Chunk) -> bool {
    let mut states = chunk.sections().iter().flat_map(Section::palette);
    states.any(|&state| {
        state == BlockState::FIRE || state == BlockState::OAK_LEAVES || state.wheat_age().is_some()
    })
}

fn tick_one(
    island: &IslandSpec,
    chunks: &mut IslandChunks<'_, Box<Chunk>>,
    jobs: &BTreeMap<ChunkPos, Jobs>,
    players: &[PublicPlayer],
    rect: ChunkRect,
    halo: &Halo,
    ctx: &Context,
) -> IslandOutput {
    let mut view = View::new(island, chunks, rect, halo, ctx);
    let of_island = || island.active.iter().filter_map(|pos| jobs.get(pos));
    for mail in of_island().flat_map(|jobs| &jobs.mail) {
        open(mail, &mut view);
    }
    for edit in of_island().flat_map(|jobs| &jobs.edits) {
        view.order = edit.order;
        apply(edit, players, &mut view);
    }
    view.order = usize::MAX;
    tick_island(&mut view);
    view.finish(f64::from(ctx.cfg.world.min_y) - VOID_DEPTH)
}

fn open(mail: &Mail, view: &mut View) {
    match *mail {
        Mail::SetBlock {
            pos,
            expected,
            new,
            cause,
        } => {
            seam::apply_block_intent(view, pos, expected, new, cause);
        }
        Mail::Schedule { pos, due, kind } => view.schedule_at(pos, due, kind),
        Mail::Explosion {
            center,
            power,
            seed,
            source,
            ref overlay,
        } => seam::replay_explosion(view, center, power, seed, source, overlay),
        Mail::Entity(_) => unreachable!("`sort_jobs` has put it into its chunk"),
    }
}

fn apply(edit: &Edit, players: &[PublicPlayer], view: &mut View) {
    use sw_rules::IslandView;

    let pos = edit.pos;
    let state = match edit.change {
        Change::Ignite { beside } => return seam::ignite(view, pos, beside),
        Change::Set(state) => state,
    };
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let Some(before) = view.block(pos).filter(|&before| before != state) else {
        return;
    };
    if state.is_air() {
        set_block_notify(view, pos, state);
        if view.block(above).is_some_and(needs_ground) {
            set_block_notify(view, above, BlockState::AIR);
        }
        return;
    }
    let is_blocked = state.info().solid && players.iter().any(|player| player.pose.touches(pos));
    let has_ground = !needs_ground(state) || view.block(below).is_some_and(|s| s.info().solid);
    let has_room = before.info().replaceable || before.fluid().is_some();
    if !is_blocked && has_ground && has_room {
        set_block_notify(view, pos, state);
    }
}

/// Whether the block breaks when the one below it does.
fn needs_ground(state: BlockState) -> bool {
    let is_wire = state.wire_power().is_some() && state != BlockState::SIGNAL_SOURCE;
    is_wire
        || state == BlockState::SNOW_LAYER
        || state.rail_shape().is_some()
        || state.wheat_age().is_some()
}
