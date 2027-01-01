use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sw_core::{BlockPos, ChunkPos, ChunkRect, ShardId, Tick};
use sw_world::BlockState;
use uuid::Uuid;

use crate::movement::{MoveChecker, Pose};
use crate::shard::ChunkSnapshot;

/// Identifies one stay in the world. Never reused, even when the same person rejoins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PlayerId(pub u32);

impl PlayerId {
    pub(crate) fn key(self) -> u64 {
        self.0.into()
    }

    pub(crate) fn from_key(key: u64) -> Self {
        Self(u32::try_from(key).expect("every key was made from a player id"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub uuid: Uuid,
    pub name: String,
}

/// What a player in the world can do.
#[derive(Clone, Debug)]
pub enum Action {
    Move(Pose),
    /// Asks for a chunk, and then for changes to it and players in it until `Unwatch`.
    Watch(ChunkPos),
    Unwatch(ChunkPos),
    /// Breaks a block by setting air, or places one where a replaceable block and no player is.
    /// Answered with [`Update::BlockRequestDone`], whether or not the block changed.
    SetBlock {
        pos: BlockPos,
        state: BlockState,
        sequence: u32,
    },
}

/// What a player's client has to be told.
#[derive(Debug, PartialEq)]
pub enum Update {
    /// Always the first.
    Joined {
        pose: Pose,
        bounds: ChunkRect,
    },
    /// The player now belongs to this shard. Sent after `Joined` and after every handoff.
    Shard(ShardId),
    /// A move was rejected. The player is here.
    Corrected(Pose),
    /// Sent once for every [`Action::Watch`].
    Chunk(ChunkSnapshot),
    BlockChanged {
        pos: BlockPos,
        state: BlockState,
    },
    /// Comes after the `BlockChanged` of the same request.
    BlockRequestDone {
        sequence: u32,
    },
    PlayerAppeared {
        id: PlayerId,
        profile: Arc<Profile>,
        pose: Pose,
    },
    PlayerMoved {
        id: PlayerId,
        pose: Pose,
    },
    PlayerVanished {
        id: PlayerId,
        uuid: Uuid,
    },
}

/// All there is to a player. A handoff moves it as a whole, and since it is not `Clone`, no shard
/// can keep a copy.
#[derive(Debug, PartialEq)]
pub(crate) struct Player {
    pub profile: Arc<Profile>,
    pub pose: Pose,
    pub moves: MoveChecker,
    pub watched: BTreeSet<ChunkPos>,
    pub visible: BTreeMap<PlayerId, Seen>,
    pub last_transfer: Option<Tick>,
    /// The shard named in the last [`Update::Shard`], or `None` before [`Update::Joined`].
    pub announced: Option<ShardId>,
    pub news: News,
}

/// What a client was last told about another player.
#[derive(Debug, PartialEq)]
pub(crate) struct Seen {
    pub uuid: Uuid,
    pub pose: Pose,
}

/// What happened to a player this tick and is dealt with at its end.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct News {
    pub corrected: bool,
    pub teleported: bool,
    /// Sequence numbers of block requests.
    pub requests: Vec<u32>,
}

/// What everyone may know about a player, as of the end of this tick's moves.
#[derive(Clone, Debug)]
pub(crate) struct PublicPlayer {
    pub id: PlayerId,
    pub profile: Arc<Profile>,
    pub pose: Pose,
}
