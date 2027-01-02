use std::sync::Arc;

use sw_core::{BlockPos, ChunkPos, EntityId, ShardId, Tick, ValidatedConfig};
use sw_world::{
    Aabb, BlockState, DVec3, Entity, EntityKind, EntityKindTable, Equipment, ItemStack,
    PlayerAction, ScheduledUpdate, UpdateKind,
};

use crate::config::RulesConfig;
use crate::scratch::Scratch;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WeatherValues {
    /// 0 clear, 1 overcast, 2 rain, 3 snow, 4 thunder.
    pub kind: u8,
    pub rain: f64,
    pub thunder: f64,
    pub temperature: f64,
}

pub trait WeatherHook: Sync {
    fn sample(&self, x: i32, z: i32) -> WeatherValues;
}

pub struct NoWeather;

impl WeatherHook for NoWeather {
    fn sample(&self, _x: i32, _z: i32) -> WeatherValues {
        WeatherValues::default()
    }
}

pub struct RulesCtx {
    pub cfg: ValidatedConfig,
    pub rules: RulesConfig,
    pub kinds: EntityKindTable,
}

impl RulesCtx {
    pub fn new(cfg: ValidatedConfig) -> Result<Arc<Self>, sw_core::ConfigError> {
        let rules = RulesConfig::from_validated(&cfg)?;
        rules.validate(&cfg)?;
        let kinds = EntityKindTable::from_config(&cfg)?;
        Ok(Arc::new(Self { cfg, rules, kinds }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearbyEntity {
    pub id: EntityId,
    pub kind: EntityKind,
    pub pos: DVec3,
    pub aabb: Aabb,
    pub health: f64,
    pub ghost: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ghost {
    pub id: EntityId,
    pub kind: EntityKind,
    pub pos: DVec3,
    pub vel: DVec3,
    pub yaw: f64,
    pub pitch: f64,
    pub health: f64,
    pub equipment: Equipment,
    pub tick: Tick,
    pub owner: ShardId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntentCause {
    Fluid,
    Signal,
    Fire,
    PlayerEdit,
    Rail,
    Teleport,
    Pickup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DamageKind {
    Melee,
    Projectile,
    Explosion,
    Fall,
    Pearl,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OutboxEntry {
    BlockIntent {
        pos: BlockPos,
        expected: BlockState,
        new: BlockState,
        cause: IntentCause,
    },
    Damage {
        target: EntityId,
        amount: f64,
        kind: DamageKind,
        knockback: DVec3,
        source: Option<EntityId>,
    },
    Teleport {
        target: EntityId,
        dest: DVec3,
        damage: f64,
        cause: IntentCause,
    },
    Explosion {
        center: DVec3,
        power: f64,
        seed: u64,
        source: Option<EntityId>,
        /// Pre-explosion states of every block this side removed, ascending position.
        overlay: Vec<(BlockPos, BlockState)>,
    },
    /// The entity stopped at the edge of the readable area and needs a forced handoff.
    ReadableEdge {
        id: EntityId,
    },
    /// An owned item is in reach of a ghost player.
    PickupByGhost {
        item: EntityId,
        player: EntityId,
    },
    GiveItem {
        player: EntityId,
        stack: ItemStack,
    },
    Cosmetic {
        pos: DVec3,
        kind: u16,
    },
    Alarm {
        what: &'static str,
        id: Option<EntityId>,
    },
}

#[derive(Default, Clone, Debug)]
pub struct RuleCounters {
    pub velocity_clamped: u64,
    pub spawned: u64,
    pub removed: u64,
    pub intent_dropped: u64,
    pub pathfind_budget_hits: u64,
    pub explosions: u64,
    pub scheduled_updates_run: u64,
    pub random_ticks: u64,
}

/// The only way rules see the world. Later projects implement it for islands and shards.
///
/// Implementations own the entity counters: `spawn` adds to `counters().spawned` and
/// `remove_entity` adds to `counters().removed`. Rules never touch those two.
pub trait IslandView {
    fn tick(&self) -> Tick;
    fn world_seed(&self) -> u64;
    fn ctx(&self) -> &RulesCtx;

    /// Owned or halo block. `None` = unreadable (outside owned ∪ halo, or chunk not loaded).
    /// Above and below the world height of a readable chunk this is AIR.
    fn block(&self, p: BlockPos) -> Option<BlockState>;
    /// Writable by this view this tick.
    fn is_owned(&self, c: ChunkPos) -> bool;
    /// Owned ∪ halo.
    fn is_readable(&self, c: ChunkPos) -> bool;
    /// Writes an owned block. Returns false and changes nothing if the chunk is not owned or
    /// `p.y` is outside the world height.
    fn set_block(&mut self, p: BlockPos, s: BlockState) -> bool;
    /// Schedules an update in the owning chunk at `tick() + delay`. False if not owned.
    fn schedule(&mut self, p: BlockPos, delay: u64, kind: UpdateKind) -> bool;
    /// Active (ticked) chunks of this view, ascending. Constant during a tick.
    fn active_chunks(&self) -> &[ChunkPos];
    /// Clears `out`, then moves updates due at <= `tick()` into it in (due, pos, seq) order.
    fn pop_due_updates(&mut self, c: ChunkPos, out: &mut Vec<ScheduledUpdate>);
    /// 1 + highest solid y at (x, z), `None` if unreadable.
    fn height_at(&self, x: i32, z: i32) -> Option<i32>;
    fn sections_per_chunk(&self) -> i32;

    /// Clears `out`, then lists owned entities stored in active chunks, ascending id.
    fn tickable_entities(&self, out: &mut Vec<EntityId>);
    /// Owned entities only.
    fn entity(&self, id: EntityId) -> Option<&Entity>;
    /// Must not be used to change `pos`: the spatial grid and chunk crossings are only updated
    /// by `take_entity` + `put_entity`.
    fn entity_mut(&mut self, id: EntityId) -> Option<&mut Entity>;
    /// Takes an owned entity out for exclusive mutation. While taken, queries don't see it.
    fn take_entity(&mut self, id: EntityId) -> Option<Entity>;
    /// Puts it back into the chunk it was taken from. If its position now belongs to another
    /// chunk, a crossing is queued and applied after the tick. An entity can be put several
    /// times per tick, so crossings must use the entity's state at the end of the tick.
    fn put_entity(&mut self, e: Entity);
    /// The entity must not be currently taken.
    fn remove_entity(&mut self, id: EntityId) -> Option<Entity>;
    fn ghost(&self, id: EntityId) -> Option<&Ghost>;
    /// Clears `out`, then lists owned + ghost entities whose AABB intersects `area`, ascending
    /// id. Must also find entities that already moved out of the chunk still storing them.
    fn query_entities(&self, area: &Aabb, out: &mut Vec<NearbyEntity>);
    /// Queues a new entity; its `id` is ignored. Ids are assigned after the tick, in queue order.
    fn spawn(&mut self, e: Entity);
    /// Actions submitted this tick for an owned player, in submission order.
    fn player_actions(&self, player: EntityId) -> &[PlayerAction];

    fn push_outbox(&mut self, o: OutboxEntry);
    fn counters(&mut self) -> &mut RuleCounters;
    fn scratch(&mut self) -> &mut Scratch;
    fn weather(&self) -> &dyn WeatherHook;
}
