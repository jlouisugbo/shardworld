use std::cell::Cell;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use sw_core::{BlockPos, ChunkPos, EntityId, ShardId, Tick};
use sw_world::{BlockState, DVec3, Entity, EntityKind, Equipment, PlayerAction, PlayerInputState};

use crate::ids::ActorId;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaloChunk {
    pub pos: ChunkPos,
    pub min_y: i32,
    /// Opaque encoded section payload bytes (codec owned by sw-world, P1-T4).
    pub sections: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhostState {
    pub kind: EntityKind,
    pub pos: DVec3,
    pub vel: DVec3,
    pub yaw: f64,
    pub pitch: f64,
    pub health: f64,
    pub equipment: Equipment,
    pub is_player: bool,
    pub vehicle: Option<EntityId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Msg {
    DirectoryUpdate {
        entity: EntityId,
        owner: ShardId,
        effective: Tick,
    },
    RoutingChange {
        player: EntityId,
        new_shard: ShardId,
        effective: Tick,
    },
    HaloDiff {
        chunks: Vec<HaloChunk>,
    },
    GhostUpdate {
        id: EntityId,
        state: Option<GhostState>,
    },
    EntityTransfer {
        group: Vec<Entity>,
        forced: bool,
    },
    ExplosionEvent {
        center: DVec3,
        power: f64,
        seed: u64,
        source: Option<EntityId>,
        overlay: Vec<(BlockPos, BlockState)>,
    },
    BlockIntent {
        pos: BlockPos,
        expected: BlockState,
        new: BlockState,
        cause: u8,
    },
    DamageIntent {
        target: EntityId,
        amount: f64,
        kind: u8,
        knockback: DVec3,
        source: Option<EntityId>,
        forwarded: bool,
    },
    TeleportIntent {
        target: EntityId,
        dest: DVec3,
        damage: f64,
        cause: u8,
        forwarded: bool,
    },
    PlayerInput {
        player: EntityId,
        seq: u64,
        input: PlayerInputState,
        actions: Vec<PlayerAction>,
    },
    Cosmetic {
        pos: DVec3,
        kind: u16,
    },
    Control(Control),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Control {
    TickDone(Tick),
    Checkpoint(Tick),
    CheckpointDone(Tick),
    Heartbeat {
        sent_ms: u64,
    },
    Pause,
    Resume,
    Stop,
    BarrierArrive(Tick),
    BarrierRelease(Tick),
    DirectoryNotify {
        entity: EntityId,
        owner: ShardId,
        tick: Tick,
    },
    /// `from` is the original sender (apply-order tie-break). A relayed message is never itself
    /// a `Relay`; decoding rejects one.
    Relay {
        to: ActorId,
        from: ActorId,
        #[serde(deserialize_with = "deserialize_relayed")]
        msg: Box<Msg>,
    },
    ChunkFetch {
        request: u64,
        pos: ChunkPos,
    },
    ChunkFetchReply {
        request: u64,
        pos: ChunkPos,
        sections: Option<Vec<Vec<u8>>>,
    },
    TransferAck {
        entities: Vec<EntityId>,
        tick: Tick,
    },
    Ping {
        nonce: u64,
        sent_ns: u64,
    },
    Pong {
        nonce: u64,
        sent_ns: u64,
    },
    Fault(String),
    Start {
        at_tick: Tick,
    },
    HashReport {
        tick: Tick,
        hash: u128,
    },
    Census {
        tick: Tick,
        owned: u64,
        spawned: u64,
        removed: u64,
        transfers_out: u64,
        transfers_in: u64,
    },
    NeighborSilent {
        neighbor: ShardId,
        silent_ms: u64,
    },
    Restore {
        checkpoint_tick: Tick,
    },
    RestoreDone {
        tick: Tick,
    },
    GatewayHello {
        gateway: u8,
    },
    PlayerJoin {
        player: EntityId,
        gateway: u8,
        spawn: DVec3,
    },
    PlayerLeave {
        player: EntityId,
    },
}

thread_local! {
    static INSIDE_RELAY: Cell<bool> = const { Cell::new(false) };
}

/// Hostile input could otherwise nest relays deep enough to overflow the stack.
fn deserialize_relayed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<Msg>, D::Error> {
    if INSIDE_RELAY.replace(true) {
        return Err(D::Error::custom("nested Relay"));
    }
    let msg = Box::<Msg>::deserialize(deserializer);
    INSIDE_RELAY.set(false);
    msg
}

impl Msg {
    pub fn kind_rank(&self) -> u8 {
        match self {
            Self::DirectoryUpdate { .. } => 1,
            Self::RoutingChange { .. } => 2,
            Self::HaloDiff { .. } => 3,
            Self::GhostUpdate { .. } => 4,
            Self::EntityTransfer { .. } => 5,
            Self::ExplosionEvent { .. } => 6,
            Self::BlockIntent { .. } => 7,
            Self::DamageIntent { .. } => 8,
            Self::TeleportIntent { .. } => 9,
            Self::PlayerInput { .. } => 10,
            Self::Cosmetic { .. } => 11,
            Self::Control(_) => 12,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::DirectoryUpdate { .. } => "DirectoryUpdate",
            Self::RoutingChange { .. } => "RoutingChange",
            Self::HaloDiff { .. } => "HaloDiff",
            Self::GhostUpdate { .. } => "GhostUpdate",
            Self::EntityTransfer { .. } => "EntityTransfer",
            Self::ExplosionEvent { .. } => "ExplosionEvent",
            Self::BlockIntent { .. } => "BlockIntent",
            Self::DamageIntent { .. } => "DamageIntent",
            Self::TeleportIntent { .. } => "TeleportIntent",
            Self::PlayerInput { .. } => "PlayerInput",
            Self::Cosmetic { .. } => "Cosmetic",
            Self::Control(_) => "Control",
        }
    }
}
