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

/// How far from the player's chunk a client needs chunks. It only draws those whose neighbors it
/// has, so that is one more ring than it shows.
pub fn view_radius(view_distance: u8) -> i32 {
    i32::from(view_distance) + 1
}

/// What a player in the world can do.
#[derive(Clone, Debug)]
pub enum Action {
    Move {
        pose: Pose,
        /// How many times the client had been told [`Update::Corrected`]. A move from before the
        /// latest correction is ignored, since it started from a place where the player never was.
        corrections: u32,
    },
    /// Asks for a chunk, and then for changes to it and players in it until `Unwatch` or until the
    /// player is too far away. Refused if it is further from the player than they can see.
    Watch(ChunkPos),
    Unwatch(ChunkPos),
    /// Breaks a block by setting air, or places one where a replaceable block and no player is.
    /// Refused beyond a number per player and tick that no real client reaches.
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
        /// How far the player may see, in chunks.
        view_distance: u8,
    },
    /// The player now belongs to this shard. Sent after `Joined` and after every handoff.
    Shard(ShardId),
    /// A move was rejected. The player is here.
    Corrected(Pose),
    /// Every [`Action::Watch`] is answered by either this or `ChunkRefused`, once.
    Chunk(ChunkSnapshot),
    /// The chunk is too far from where the player is, and is not watched.
    ChunkRefused(ChunkPos),
    /// At most one for each position and tick, with the state at its end.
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
    pub corrections: u32,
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
    pub refused: Vec<ChunkPos>,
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
