//! The boundary between connections and the world, and the fixed world behind it.
//!
//! One task owns the world. Connections send it [`PlayerEvent`]s and each gets its own bounded
//! channel of [`WorldUpdate`]s back. The world never waits for a connection: a player whose channel
//! is full is removed, which closes the channel.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use sw_core::{BlockPos, ChunkPos, ChunkRect, ValidatedConfig};
use sw_world::{BlockState, Chunk, DVec3, Section};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::flat;
use crate::movement::{MoveChecker, MoveError, Pose};

/// Identifies one stay in the world. Never reused, even when the same person rejoins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PlayerId(pub i32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub uuid: Uuid,
    pub name: String,
}

#[derive(Debug)]
pub enum PlayerEvent {
    /// Answered with [`WorldUpdate::Joined`]. A player with the same uuid is removed first.
    Join {
        profile: Profile,
        updates: mpsc::Sender<WorldUpdate>,
    },
    Leave,
    Move(Pose),
    /// Asks for a chunk, and then for changes to it and players in it until `Unwatch`.
    Watch(ChunkPos),
    Unwatch(ChunkPos),
    /// Breaks a block by setting air, or places one where a replaceable block and no player is.
    /// Answered with [`WorldUpdate::BlockRequestDone`], whether or not the block changed.
    SetBlock {
        pos: BlockPos,
        state: BlockState,
        sequence: u32,
    },
}

#[derive(Debug)]
pub enum WorldUpdate {
    Joined {
        pose: Pose,
        bounds: ChunkRect,
    },
    /// The last move was rejected. The player is here.
    Corrected(Pose),
    Chunk(ChunkSnapshot),
    BlockChanged {
        pos: BlockPos,
        state: BlockState,
    },
    BlockRequestDone {
        sequence: u32,
    },
    PlayerAppeared {
        id: PlayerId,
        profile: Profile,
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

#[derive(Debug)]
pub struct ChunkSnapshot {
    pub pos: ChunkPos,
    /// From the bottom of the world up.
    pub sections: Vec<Section>,
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("the world has stopped")]
pub struct WorldStopped;

#[derive(Clone, Debug)]
pub struct WorldHandle {
    events: mpsc::Sender<(PlayerId, PlayerEvent)>,
}

impl WorldHandle {
    pub async fn send(&self, player: PlayerId, event: PlayerEvent) -> Result<(), WorldStopped> {
        self.events
            .send((player, event))
            .await
            .map_err(|_| WorldStopped)
    }
}

const EVENT_QUEUE: usize = 1024;
/// How far a creative player's eyes may be from the center of a block they change.
const BLOCK_REACH: f64 = 7.0;
const EYE_HEIGHT: f64 = 1.62;
const PLAYER_HEIGHT: f64 = 1.8;
const PLAYER_HALF_WIDTH: f64 = 0.3;

/// A flat world without shards. Only chunks that players changed are kept in memory.
pub struct FixedWorld {
    cfg: ValidatedConfig,
    changed: BTreeMap<ChunkPos, Chunk>,
    players: BTreeMap<PlayerId, Player>,
    /// Players that could not keep up, to be removed once the current event is handled.
    lost: Vec<PlayerId>,
}

struct Player {
    profile: Profile,
    updates: mpsc::Sender<WorldUpdate>,
    pose: Pose,
    moves: MoveChecker,
    watched: BTreeSet<ChunkPos>,
    visible: BTreeSet<PlayerId>,
}

impl FixedWorld {
    pub fn new(cfg: ValidatedConfig) -> Self {
        Self {
            cfg,
            changed: BTreeMap::new(),
            players: BTreeMap::new(),
            lost: Vec::new(),
        }
    }

    /// Runs the world until the task is aborted or every handle is dropped.
    pub fn spawn(mut self) -> (WorldHandle, JoinHandle<()>) {
        let (events, mut inbox) = mpsc::channel(EVENT_QUEUE);
        let task = tokio::spawn(async move {
            while let Some((player, event)) = inbox.recv().await {
                self.handle(player, event, Instant::now());
            }
        });
        (WorldHandle { events }, task)
    }

    fn handle(&mut self, id: PlayerId, event: PlayerEvent, now: Instant) {
        match event {
            PlayerEvent::Join { profile, updates } => self.join(id, profile, updates, now),
            PlayerEvent::Leave => self.remove(id),
            PlayerEvent::Move(pose) => self.move_player(id, pose, now),
            PlayerEvent::Watch(chunk) => self.watch(id, chunk),
            PlayerEvent::Unwatch(chunk) => self.unwatch(id, chunk),
            PlayerEvent::SetBlock {
                pos,
                state,
                sequence,
            } => {
                self.set_block(id, pos, state);
                self.send(id, WorldUpdate::BlockRequestDone { sequence });
            }
        }
        while let Some(id) = self.lost.pop() {
            self.remove(id);
        }
    }

    fn join(
        &mut self,
        id: PlayerId,
        profile: Profile,
        updates: mpsc::Sender<WorldUpdate>,
        now: Instant,
    ) {
        let previous = self
            .players
            .iter()
            .find(|(_, player)| player.profile.uuid == profile.uuid)
            .map(|(&id, _)| id);
        if let Some(previous) = previous {
            self.remove(previous);
        }
        let pose = self.spawn_pose();
        self.players.insert(
            id,
            Player {
                profile,
                updates,
                pose,
                moves: MoveChecker::new(&self.cfg, now),
                watched: BTreeSet::new(),
                visible: BTreeSet::new(),
            },
        );
        let bounds = self.cfg.layout().world_rect();
        self.send(id, WorldUpdate::Joined { pose, bounds });
        self.show_to_watchers(id);
    }

    fn remove(&mut self, id: PlayerId) {
        let Some(removed) = self.players.remove(&id) else {
            return;
        };
        for watcher in self.others(id) {
            self.hide(watcher, id, removed.profile.uuid);
        }
    }

    fn move_player(&mut self, id: PlayerId, to: Pose, now: Instant) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        match player.moves.check(&player.pose, &to, now, &self.cfg) {
            Ok(()) => player.pose = to,
            Err(error) => {
                tracing::debug!(name = player.profile.name, %error, "rejected a move");
                let pose = match error {
                    MoveError::FellOut => self.spawn_pose(),
                    MoveError::NotFinite | MoveError::OutsideWorld | MoveError::TooFast => {
                        player.pose
                    }
                };
                if let Some(player) = self.players.get_mut(&id) {
                    player.pose = pose;
                }
                self.send(id, WorldUpdate::Corrected(pose));
            }
        }
        self.show_to_watchers(id);
    }

    fn watch(&mut self, id: PlayerId, chunk: ChunkPos) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.watched.insert(chunk);
        let sections = match self.changed.get(&chunk) {
            Some(chunk) => chunk.sections().to_vec(),
            None => flat::chunk(chunk, &self.cfg).sections().to_vec(),
        };
        self.send(
            id,
            WorldUpdate::Chunk(ChunkSnapshot {
                pos: chunk,
                sections,
            }),
        );
        for other in self.others(id) {
            if self.players[&other].pose.chunk() == chunk {
                self.show(id, other);
            }
        }
    }

    fn unwatch(&mut self, id: PlayerId, chunk: ChunkPos) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        player.watched.remove(&chunk);
        for other in self.others(id) {
            let other_player = &self.players[&other];
            if other_player.pose.chunk() == chunk {
                self.hide(id, other, other_player.profile.uuid);
            }
        }
    }

    fn set_block(&mut self, id: PlayerId, pos: BlockPos, state: BlockState) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let world = &self.cfg.world;
        let center = DVec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        );
        let mut eyes = player.pose.pos;
        eyes.y += EYE_HEIGHT;
        let chunk = pos.chunk();
        if center.sub(eyes).length() > BLOCK_REACH
            || !(world.min_y..world.min_y + world.height_blocks).contains(&pos.y)
            || !self.cfg.layout().world_rect().contains(chunk)
        {
            return;
        }
        let is_occupied = self
            .players
            .values()
            .any(|player| touches(&player.pose, pos));
        if state.info().solid && is_occupied {
            return;
        }
        let blocks = self
            .changed
            .entry(chunk)
            .or_insert_with(|| flat::chunk(chunk, &self.cfg));
        if !state.is_air() && !blocks.get(pos).info().replaceable {
            return;
        }
        blocks.set(pos, state);
        let watchers: Vec<PlayerId> = self
            .players
            .iter()
            .filter(|(_, player)| player.watched.contains(&chunk))
            .map(|(&id, _)| id)
            .collect();
        for watcher in watchers {
            self.send(watcher, WorldUpdate::BlockChanged { pos, state });
        }
    }

    /// Brings every other player's view of `id` up to date with where `id` is now.
    fn show_to_watchers(&mut self, id: PlayerId) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let (chunk, uuid) = (player.pose.chunk(), player.profile.uuid);
        for watcher in self.others(id) {
            if self.players[&watcher].watched.contains(&chunk) {
                self.show(watcher, id);
            } else {
                self.hide(watcher, id, uuid);
            }
        }
    }

    fn show(&mut self, watcher: PlayerId, id: PlayerId) {
        let Player { profile, pose, .. } = &self.players[&id];
        let (profile, pose) = (profile.clone(), *pose);
        let is_new = self
            .players
            .get_mut(&watcher)
            .is_some_and(|watcher| watcher.visible.insert(id));
        let update = if is_new {
            WorldUpdate::PlayerAppeared { id, profile, pose }
        } else {
            WorldUpdate::PlayerMoved { id, pose }
        };
        self.send(watcher, update);
    }

    fn hide(&mut self, watcher: PlayerId, id: PlayerId, uuid: Uuid) {
        let was_visible = self
            .players
            .get_mut(&watcher)
            .is_some_and(|watcher| watcher.visible.remove(&id));
        if was_visible {
            self.send(watcher, WorldUpdate::PlayerVanished { id, uuid });
        }
    }

    fn others(&self, id: PlayerId) -> Vec<PlayerId> {
        self.players
            .keys()
            .copied()
            .filter(|&other| other != id)
            .collect()
    }

    fn send(&mut self, to: PlayerId, update: WorldUpdate) {
        if let Some(player) = self.players.get(&to)
            && player.updates.try_send(update).is_err()
        {
            self.lost.push(to);
        }
    }

    fn spawn_pose(&self) -> Pose {
        let column = flat::spawn_column(self.cfg.layout());
        let pos = match self.changed.get(&column.chunk()) {
            Some(chunk) => flat::standing_on(chunk, column),
            None => flat::standing_on(&flat::chunk(column.chunk(), &self.cfg), column),
        };
        Pose {
            pos,
            // Facing west, towards the border.
            yaw: 90.0,
            pitch: 0.0,
            on_ground: true,
        }
    }
}

/// Whether a standing player's body is partly inside a block.
fn touches(player: &Pose, block: BlockPos) -> bool {
    let overlaps =
        |low: f64, high: f64, block: i32| low < f64::from(block) + 1.0 && high > f64::from(block);
    let DVec3 { x, y, z } = player.pos;
    overlaps(x - PLAYER_HALF_WIDTH, x + PLAYER_HALF_WIDTH, block.x)
        && overlaps(y, y + PLAYER_HEIGHT, block.y)
        && overlaps(z - PLAYER_HALF_WIDTH, z + PLAYER_HALF_WIDTH, block.z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::Config;

    const ALICE: PlayerId = PlayerId(1);
    const BOB: PlayerId = PlayerId(2);
    const SPAWN: ChunkPos = ChunkPos::new(97, 144);

    fn world() -> FixedWorld {
        let config = Config::from_toml_str(include_str!("../../config/default.toml")).unwrap();
        FixedWorld::new(config.validate().unwrap())
    }

    fn join(world: &mut FixedWorld, id: PlayerId, queue: usize) -> mpsc::Receiver<WorldUpdate> {
        let (updates, receiver) = mpsc::channel(queue);
        let profile = Profile {
            uuid: Uuid::from_u128(id.0 as u128),
            name: format!("Player{}", id.0),
        };
        send(world, id, PlayerEvent::Join { profile, updates });
        receiver
    }

    fn send(world: &mut FixedWorld, id: PlayerId, event: PlayerEvent) {
        world.handle(id, event, Instant::now());
    }

    fn drain(updates: &mut mpsc::Receiver<WorldUpdate>) -> Vec<WorldUpdate> {
        std::iter::from_fn(|| updates.try_recv().ok()).collect()
    }

    fn set_block(world: &mut FixedWorld, x: i32, y: i32, state: BlockState) {
        let pos = BlockPos::new(x, y, 2304);
        let event = PlayerEvent::SetBlock {
            pos,
            state,
            sequence: 5,
        };
        send(world, ALICE, event);
    }

    #[test]
    fn a_player_who_does_not_keep_up_is_removed() {
        let mut world = world();
        let mut alice = join(&mut world, ALICE, 100);
        let mut bob = join(&mut world, BOB, 2);
        send(&mut world, ALICE, PlayerEvent::Watch(SPAWN));
        send(&mut world, BOB, PlayerEvent::Watch(SPAWN));

        // Bob's queue held his joining and the chunk, but not the news that Alice is there.
        assert_eq!(drain(&mut bob).len(), 2);
        assert!(bob.is_closed());
        assert!(matches!(
            drain(&mut alice)[..],
            [
                WorldUpdate::Joined { .. },
                WorldUpdate::Chunk(_),
                WorldUpdate::PlayerAppeared { id: BOB, .. },
                WorldUpdate::PlayerVanished { id: BOB, .. },
            ]
        ));
    }

    #[test]
    fn block_changes_are_answered_after_they_are_shown() {
        let mut world = world();
        let mut alice = join(&mut world, ALICE, 100);
        send(&mut world, ALICE, PlayerEvent::Watch(SPAWN));
        drain(&mut alice);

        set_block(&mut world, 1562, -60, BlockState::STONE);
        assert!(matches!(
            drain(&mut alice)[..],
            [
                WorldUpdate::BlockChanged {
                    state: BlockState::STONE,
                    ..
                },
                WorldUpdate::BlockRequestDone { sequence: 5 },
            ]
        ));
    }

    #[test]
    fn refused_block_changes_are_answered_too() {
        let mut world = world();
        let mut alice = join(&mut world, ALICE, 100);
        send(&mut world, ALICE, PlayerEvent::Watch(SPAWN));
        drain(&mut alice);

        for (x, y, state) in [
            (1575, -60, BlockState::STONE), // out of reach
            (1562, -61, BlockState::STONE), // not free
            (1560, -65, BlockState::STONE), // below the world
            (1560, -59, BlockState::STONE), // in the player's head
            (i32::MAX, 0, BlockState::AIR),
        ] {
            set_block(&mut world, x, y, state);
            assert!(
                matches!(
                    drain(&mut alice)[..],
                    [WorldUpdate::BlockRequestDone { sequence: 5 }]
                ),
                "{x} {y}"
            );
        }
    }

    #[test]
    fn events_from_players_who_left_are_ignored() {
        let mut world = world();
        let mut alice = join(&mut world, ALICE, 100);
        send(&mut world, ALICE, PlayerEvent::Leave);
        send(&mut world, ALICE, PlayerEvent::Watch(SPAWN));
        send(&mut world, ALICE, PlayerEvent::Leave);
        assert_eq!(drain(&mut alice).len(), 1);
    }
}
