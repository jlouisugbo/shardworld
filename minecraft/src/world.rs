//! The boundary between connections and the world.
//!
//! One thread owns the [`Cluster`] and ticks it. Connections send it [`PlayerEvent`]s, and each gets
//! its own bounded channel back, with one message of [`WorldUpdate`]s per tick. The world never waits
//! for a connection: a player whose channel is full is removed, which closes the channel. Since it
//! counts ticks, nothing that others do in a tick can fill it.

use std::collections::BTreeMap;
use std::mem;
use std::thread;
use std::time::{Duration, Instant};

use sw_core::ValidatedConfig;
use sw_shard::{Cluster, ClusterError, Input, Mode, ShardFailed};
use thiserror::Error;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{info, warn};

pub use sw_shard::{Action, ChunkSnapshot, PlayerId, Pose, Profile, Update as WorldUpdate};

#[derive(Debug)]
pub enum PlayerEvent {
    /// Answered with [`WorldUpdate::Joined`]. A player with the same uuid is removed first.
    Join {
        profile: Profile,
        updates: mpsc::Sender<Vec<WorldUpdate>>,
    },
    Leave,
    Act(Action),
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("the world has stopped")]
pub struct WorldStopped;

#[derive(Clone, Debug)]
pub struct WorldHandle {
    events: mpsc::Sender<(PlayerId, PlayerEvent)>,
    tick_length: Duration,
}

impl WorldHandle {
    pub async fn send(&self, player: PlayerId, event: PlayerEvent) -> Result<(), WorldStopped> {
        self.events
            .send((player, event))
            .await
            .map_err(|_| WorldStopped)
    }

    pub fn tick_length(&self) -> Duration {
        self.tick_length
    }

    /// How many messages a player gets within `time`, at most.
    pub fn ticks_in(&self, time: Duration) -> usize {
        time.div_duration_f64(self.tick_length).ceil() as usize
    }
}

const EVENT_QUEUE: usize = 1024;
/// Keeps a flood of events from making a tick endless. The rest waits for the next tick.
///
/// Players get fair shares of this without counting: a connection waits until its event is in the
/// queue before it reads on, and those who wait take turns.
const MAX_EVENTS_PER_TICK: usize = 4 * EVENT_QUEUE;
/// Ticks that are late by more than this are skipped rather than made up for.
const MAX_LAG: Duration = Duration::from_secs(1);

pub struct World {
    cluster: Cluster,
    tick_length: Duration,
    sessions: BTreeMap<PlayerId, Session>,
    /// Players who could not keep up, to be taken out of the world in the next tick.
    lost: Vec<PlayerId>,
}

struct Session {
    profile: Profile,
    updates: mpsc::Sender<Vec<WorldUpdate>>,
}

/// The thread that runs a world. The world stops if this is dropped.
pub struct WorldTask {
    stop: oneshot::Sender<()>,
    thread: JoinHandle<Result<(), ShardFailed>>,
}

impl WorldTask {
    /// Waits until the world stops because of an error.
    pub async fn failed(&mut self) -> anyhow::Error {
        match (&mut self.thread).await {
            Ok(Ok(())) => anyhow::anyhow!("nobody can reach the world any more"),
            Ok(Err(error)) => error.into(),
            Err(error) => error.into(),
        }
    }

    /// Makes the world stop after the current tick.
    pub fn stop(self) {
        // An error means that it has stopped already.
        let _ = self.stop.send(());
    }
}

impl World {
    pub fn new(cfg: ValidatedConfig) -> Result<Self, ClusterError> {
        Ok(Self {
            tick_length: Duration::from_micros(cfg.derived.tick_budget_us),
            cluster: Cluster::new(cfg, Mode::Parallel)?,
            sessions: BTreeMap::new(),
            lost: Vec::new(),
        })
    }

    pub fn spawn(self) -> (WorldHandle, WorldTask) {
        let (events, inbox) = mpsc::channel(EVENT_QUEUE);
        let (stop, stopped) = oneshot::channel();
        let handle = WorldHandle {
            events,
            tick_length: self.tick_length,
        };
        let thread = tokio::task::spawn_blocking(move || self.run(inbox, stopped));
        (handle, WorldTask { stop, thread })
    }

    fn run(
        mut self,
        mut inbox: mpsc::Receiver<(PlayerId, PlayerEvent)>,
        mut stopped: oneshot::Receiver<()>,
    ) -> Result<(), ShardFailed> {
        let mut next = Instant::now();
        while stopped.try_recv() == Err(oneshot::error::TryRecvError::Empty) {
            let mut events = Vec::new();
            while events.len() < MAX_EVENTS_PER_TICK {
                match inbox.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            self = self.tick(events)?;

            next += self.tick_length;
            let now = Instant::now();
            if now > next + MAX_LAG {
                warn!(behind = ?(now - next), "skipping ticks, the world cannot keep up");
                next = now;
            }
            thread::sleep(next.saturating_duration_since(now));
        }
        Ok(())
    }

    fn tick(
        mut self,
        events: impl IntoIterator<Item = (PlayerId, PlayerEvent)>,
    ) -> Result<Self, ShardFailed> {
        let lost = mem::take(&mut self.lost);
        let mut inputs: Vec<_> = lost.into_iter().map(|id| (id, Input::Leave)).collect();
        for (id, event) in events {
            let input = match event {
                PlayerEvent::Join { profile, updates } => {
                    let previous = self.sessions.iter();
                    let previous = previous
                        .filter(|(_, session)| session.profile.uuid == profile.uuid)
                        .map(|(&id, _)| id)
                        .next();
                    if let Some(previous) = previous {
                        self.sessions.remove(&previous);
                        inputs.push((previous, Input::Leave));
                    }
                    let session = Session {
                        profile: profile.clone(),
                        updates,
                    };
                    self.sessions.insert(id, session);
                    Input::Join(profile)
                }
                PlayerEvent::Leave => {
                    self.sessions.remove(&id);
                    Input::Leave
                }
                PlayerEvent::Act(action) => Input::Act(action),
            };
            inputs.push((id, input));
        }

        let (cluster, report) = self.cluster.tick(inputs)?;
        self.cluster = cluster;
        for (id, updates) in report.updates {
            if let Some(session) = self.sessions.get(&id)
                && session.updates.try_send(updates).is_err()
            {
                self.sessions.remove(&id);
                self.lost.push(id);
            }
        }
        for handoff in report.handoffs {
            let session = self.sessions.get(&handoff.player);
            info!(
                name = session.map(|session| session.profile.name.as_str()),
                id = handoff.player.0,
                from = handoff.from.0,
                to = handoff.to.0,
                forced = handoff.forced,
                "handed a player to another shard"
            );
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::{BlockPos, ChunkPos, Config};
    use sw_world::BlockState;
    use uuid::Uuid;

    const ALICE: PlayerId = PlayerId(1);
    const BOB: PlayerId = PlayerId(2);
    const SPAWN: ChunkPos = ChunkPos::new(97, 144);

    struct TestWorld(Option<World>);

    impl TestWorld {
        fn new() -> Self {
            let config = Config::from_toml_str(include_str!("../../config/default.toml")).unwrap();
            Self(Some(World::new(config.validate().unwrap()).unwrap()))
        }

        fn tick(&mut self, events: Vec<(PlayerId, PlayerEvent)>) {
            self.0 = Some(self.0.take().unwrap().tick(events).unwrap());
        }

        fn send(&mut self, id: PlayerId, event: PlayerEvent) {
            self.tick(vec![(id, event)]);
        }

        fn act(&mut self, id: PlayerId, action: Action) {
            self.send(id, PlayerEvent::Act(action));
        }

        fn join(&mut self, id: PlayerId, queue: usize) -> mpsc::Receiver<Vec<WorldUpdate>> {
            self.join_as(id, id.0.into(), queue)
        }

        fn join_as(
            &mut self,
            id: PlayerId,
            uuid: u128,
            queue: usize,
        ) -> mpsc::Receiver<Vec<WorldUpdate>> {
            let (updates, receiver) = mpsc::channel(queue);
            let profile = Profile {
                uuid: Uuid::from_u128(uuid),
                name: format!("Player{}", id.0),
            };
            self.send(id, PlayerEvent::Join { profile, updates });
            receiver
        }

        fn set_block(&mut self, x: i32, y: i32, state: BlockState) {
            let pos = BlockPos::new(x, y, 2304);
            let action = Action::SetBlock {
                pos,
                state,
                sequence: 5,
            };
            self.act(ALICE, action);
        }
    }

    fn drain(updates: &mut mpsc::Receiver<Vec<WorldUpdate>>) -> Vec<WorldUpdate> {
        std::iter::from_fn(|| updates.try_recv().ok())
            .flatten()
            .collect()
    }

    #[test]
    fn a_player_who_does_not_keep_up_is_removed() {
        let mut world = TestWorld::new();
        let mut alice = world.join(ALICE, 100);
        let mut bob = world.join(BOB, 1);
        world.act(ALICE, Action::Watch(SPAWN));
        world.act(BOB, Action::Watch(SPAWN));
        world.tick(Vec::new());

        // Bob's queue held the tick in which he joined, but not the one that answered him.
        assert!(matches!(
            drain(&mut bob)[..],
            [WorldUpdate::Joined { .. }, WorldUpdate::Shard(_)]
        ));
        assert!(bob.is_closed());
        assert!(matches!(
            drain(&mut alice)[..],
            [
                WorldUpdate::Joined { .. },
                WorldUpdate::Shard(_),
                WorldUpdate::Chunk(_),
                WorldUpdate::PlayerAppeared { id: BOB, .. },
                WorldUpdate::PlayerVanished { id: BOB, .. },
            ]
        ));
    }

    #[test]
    fn the_same_person_cannot_be_in_the_world_twice() {
        let mut world = TestWorld::new();
        let mut first = world.join_as(ALICE, 7, 100);
        let mut second = world.join_as(BOB, 7, 100);
        world.act(BOB, Action::Watch(SPAWN));
        drain(&mut first);
        assert!(first.is_closed());
        assert!(matches!(
            drain(&mut second)[..],
            [
                WorldUpdate::Joined { .. },
                WorldUpdate::Shard(_),
                WorldUpdate::Chunk(_)
            ]
        ));
    }

    #[test]
    fn block_changes_are_answered_after_they_are_shown() {
        let mut world = TestWorld::new();
        let mut alice = world.join(ALICE, 100);
        world.act(ALICE, Action::Watch(SPAWN));
        drain(&mut alice);

        world.set_block(1562, -60, BlockState::STONE);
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
        let mut world = TestWorld::new();
        let mut alice = world.join(ALICE, 100);
        world.act(ALICE, Action::Watch(SPAWN));
        drain(&mut alice);

        for (x, y, state) in [
            (1575, -60, BlockState::STONE), // out of reach
            (1562, -61, BlockState::STONE), // not free
            (1560, -65, BlockState::STONE), // below the world
            (1560, -59, BlockState::STONE), // in the player's head
            (i32::MAX, 0, BlockState::AIR),
        ] {
            world.set_block(x, y, state);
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
    fn block_spam_does_not_remove_anyone_else() {
        let mut world = TestWorld::new();
        let mut honest = world.join(ALICE, 16);
        world.act(ALICE, Action::Watch(SPAWN));
        let spammers: Vec<_> = (2..10).map(PlayerId).collect();
        let _channels: Vec<_> = spammers.iter().map(|&id| world.join(id, 16)).collect();
        drain(&mut honest);

        let edit = |x, sequence, state| {
            let pos = BlockPos::new(x, -60, 2304);
            PlayerEvent::Act(Action::SetBlock {
                pos,
                state,
                sequence,
            })
        };
        let mut events = Vec::new();
        for sequence in 0..480 {
            let state = [BlockState::STONE, BlockState::AIR][sequence as usize % 2];
            events.extend(spammers.iter().map(|&id| (id, edit(1562, sequence, state))));
        }
        events.push((ALICE, edit(1558, 7, BlockState::STONE)));
        world.tick(events);

        let told = drain(&mut honest);
        assert!(!honest.is_closed());
        let changes = told.iter();
        let changes = changes.filter(|update| matches!(update, WorldUpdate::BlockChanged { .. }));
        assert_eq!(changes.count(), 2);
        let done = WorldUpdate::BlockRequestDone { sequence: 7 };
        assert!(told.contains(&done));
    }

    #[test]
    fn events_from_players_who_left_are_ignored() {
        let mut world = TestWorld::new();
        let mut alice = world.join(ALICE, 100);
        world.send(ALICE, PlayerEvent::Leave);
        world.act(ALICE, Action::Watch(SPAWN));
        world.send(ALICE, PlayerEvent::Leave);
        assert_eq!(drain(&mut alice).len(), 2);
    }

    #[tokio::test]
    async fn a_failing_shard_stops_the_world_and_tells_everyone() {
        let config = Config::from_toml_str(include_str!("../../config/default.toml")).unwrap();
        let (world, mut task) = World::new(config.validate().unwrap()).unwrap().spawn();
        let (updates, mut receiver) = mpsc::channel(100);
        let profile = Profile {
            uuid: Uuid::nil(),
            name: "Alice".to_owned(),
        };
        let join = PlayerEvent::Join { profile, updates };
        world.send(ALICE, join).await.unwrap();
        let no_such_block = Action::SetBlock {
            pos: BlockPos::new(1562, -60, 2304),
            state: BlockState(BlockState::COUNT),
            sequence: 1,
        };
        world
            .send(ALICE, PlayerEvent::Act(no_such_block))
            .await
            .unwrap();
        let error = task.failed().await.to_string();
        assert!(error.contains("S4 failed in t"), "{error}");
        while receiver.recv().await.is_some() {}
        assert_eq!(
            world.send(ALICE, PlayerEvent::Leave).await,
            Err(WorldStopped)
        );
    }
}
