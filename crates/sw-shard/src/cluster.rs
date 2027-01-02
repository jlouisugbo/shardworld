//! All shards of a world, ticked together.
//!
//! A tick has three steps, and every shard finishes one before any starts the next:
//!
//! 1. Shards take in the players sent to them at the end of the last tick, and apply the inputs of
//!    their players.
//! 2. Shards change their blocks and entities, first in the order of the inputs and then by the rules
//!    of the game, and answer requests for chunks.
//! 3. Shards tell their players what they can see, and let go of players who have to leave.
//!
//! So nobody is between shards while inputs, blocks or views are handled. Every block change of a
//! tick comes after every move of that tick, on all shards. When several players change the same
//! block in one tick, their inputs take effect in the order given to [`Cluster::tick`], and everyone
//! is told only the last state. None of this depends on where the borders are, so players cannot tell.
//!
//! Entities and the rules do notice borders a little: what one shard does to the next takes effect one
//! tick later than it would inside a shard.

mod saving;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::Arc;

use rayon::iter::{IndexedParallelIterator, IntoParallelRefMutIterator, ParallelIterator};
use sw_core::{BlockPos, ChunkPos, HandoffError, HandoffRules, ShardId, Tick, ValidatedConfig};
use sw_islands::{IslandPanic, Mode};
use sw_rules::RulesCtx;
use sw_weather::{WeatherConfig, WeatherModel};
use thiserror::Error;

use crate::flat;
use crate::gameplay::{Halo, Mail, PublicEntity};
use crate::movement::Pose;
use crate::player::{Action, PlayerId, Profile, Update};
use crate::shard::{Command, Context, Scene, Shard, Transfer, Work};

const MAX_SHARDS: u32 = 255;

#[derive(Clone, Debug)]
pub enum Input {
    /// Puts a new player at the spawn. The id must never have been used before.
    Join(Profile),
    Leave,
    Act(Action),
}

/// A player changes shard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub player: PlayerId,
    pub from: ShardId,
    pub to: ShardId,
    /// The player was teleported, or had already changed shard a moment ago.
    pub forced: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct TickReport {
    /// Only players with any, each once. Their updates are in order.
    pub updates: Vec<(PlayerId, Vec<Update>)>,
    /// Sent in this tick. The new shard takes over at the start of the next one.
    pub handoffs: Vec<Handoff>,
}

/// Where a player is between two ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Shard(ShardId),
    InTransit,
}

#[derive(Debug, Error, PartialEq)]
pub enum ClusterError {
    #[error("{0} shards are more than the {MAX_SHARDS} a cluster can have")]
    TooManyShards(u32),
    #[error("view_distance_chunks = {0} is more than 255")]
    ViewDistance(i32),
    #[error(transparent)]
    Seams(#[from] HandoffError),
    #[error("the settings of the game: {0}")]
    Gameplay(String),
}

/// A shard may be left with half-ticked chunks, so the whole cluster has to stop.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("{shard} failed in {tick}: {panic}")]
pub struct ShardFailed {
    pub shard: ShardId,
    pub tick: Tick,
    pub panic: IslandPanic,
}

pub struct Cluster {
    cfg: ValidatedConfig,
    untouched: flat::Untouched,
    rules: HandoffRules,
    gameplay: Arc<RulesCtx>,
    weather: WeatherModel,
    mode: Mode,
    view_distance: u8,
    /// The last tick that ran.
    now: Tick,
    shards: Vec<Shard>,
    in_transit: Vec<Transfer>,
    /// What shards sent each other in the last tick, by receiver.
    mail: Vec<Vec<Mail>>,
    /// The shard of every player in the world, or the one they are leaving.
    homes: BTreeMap<PlayerId, ShardId>,
    spawn_column: BlockPos,
    spawn_shard: ShardId,
    spawn: Pose,
}

impl Cluster {
    pub fn new(cfg: ValidatedConfig, mode: Mode) -> Result<Self, ClusterError> {
        let layout = cfg.layout();
        if layout.shard_count() > MAX_SHARDS {
            return Err(ClusterError::TooManyShards(layout.shard_count()));
        }
        let view_distance = cfg.world.view_distance_chunks;
        let spawn_column = flat::spawn_column(layout);
        let spawn_chunk = spawn_column.chunk();
        Ok(Self {
            untouched: flat::Untouched::default(),
            rules: HandoffRules::new(&cfg.seams)?,
            gameplay: gameplay(&cfg)?,
            weather: weather(&cfg)?,
            mode,
            view_distance: u8::try_from(view_distance)
                .map_err(|_| ClusterError::ViewDistance(view_distance))?,
            now: Tick::ZERO,
            shards: layout
                .shards()
                .map(|id| Shard::new(id, layout.rect(id)))
                .collect(),
            in_transit: Vec::new(),
            mail: layout.shards().map(|_| Vec::new()).collect(),
            homes: BTreeMap::new(),
            spawn_column,
            spawn_shard: layout
                .shard_of(spawn_chunk)
                .expect("the spawn is inside the world"),
            spawn: flat::spawn_pose(&flat::chunk(spawn_chunk, &cfg), spawn_column),
            cfg,
        })
    }

    /// Runs one tick. Inputs of players who are not in the world are ignored.
    ///
    /// The result depends only on the inputs of this and earlier ticks, not on [`Mode`] or threads.
    /// Consumes the cluster, so that it cannot go on after a failure.
    ///
    /// # Panics
    /// If a player joins with an id that is in use.
    pub fn tick(
        mut self,
        inputs: impl IntoIterator<Item = (PlayerId, Input)>,
    ) -> Result<(Self, TickReport), ShardFailed> {
        self.now = self.now.next();
        for transfer in mem::take(&mut self.in_transit) {
            let Handoff { player, to, .. } = transfer.handoff;
            self.homes.insert(player, to);
            self.shards[to.index()].receive(transfer);
        }
        let commands = self.route(inputs);

        let layout = self.cfg.layout();
        let ctx = Context {
            cfg: &self.cfg,
            untouched: &self.untouched,
            rules: &self.rules,
            gameplay: &self.gameplay,
            weather: &self.weather,
            now: self.now,
            view_distance: self.view_distance,
            spawn: self.spawn,
            mode: self.mode,
        };
        let applied = on_each(&mut self.shards, commands, self.mode, |shard, commands| {
            shard.apply(commands, &ctx)
        });

        let mut players = Vec::new();
        let mut halo = Halo::new();
        let mut requests: Vec<Work> = mem::take(&mut self.mail)
            .into_iter()
            .map(|mail| Work {
                mail,
                ..Work::default()
            })
            .collect();
        for shard in applied {
            players.extend(shard.players);
            halo.extend(shard.border);
            for (to, mail) in shard.mail {
                requests[to.index()].mail.push(mail);
            }
            for edit in shard.edits {
                let owner = layout.shard_of(edit.pos.chunk()).expect("edits are inside");
                requests[owner.index()].edits.push(edit);
            }
            for watch in shard.watches {
                // Chunks outside the world are empty, which any shard can tell.
                let owner = layout.shard_of(watch.chunk).unwrap_or(watch.home);
                requests[owner.index()].watches.push(watch);
            }
        }
        players.sort_unstable_by_key(|player| player.id);
        let served = on_each(&mut self.shards, requests, self.mode, |shard, mut work| {
            work.edits.sort_unstable_by_key(|edit| edit.order);
            shard.serve(work, &players, &halo, &ctx)
        });

        let (mut changes, mut snapshots) = (Vec::new(), Vec::new());
        let mut entities: BTreeMap<ChunkPos, Vec<PublicEntity>> = BTreeMap::new();
        self.mail = layout.shards().map(|_| Vec::new()).collect();
        for (shard, served) in layout.shards().zip(served) {
            let served = served.map_err(|panic| ShardFailed {
                shard,
                tick: self.now,
                panic,
            })?;
            changes.extend(served.changes);
            for entity in served.entities {
                entities.entry(entity.chunk()).or_default().push(entity);
            }
            for (to, mail) in served.mail {
                self.mail[to.index()].push(mail);
            }
            snapshots.extend(served.snapshots);
        }
        changes.sort_unstable_by_key(|change| (change.order, change.pos));
        for entities in entities.values_mut() {
            entities.sort_unstable_by_key(|entity| entity.id);
        }
        snapshots.sort_unstable_by_key(|(watch, _)| watch.order);
        let mut answers: Vec<BTreeMap<_, Vec<_>>> =
            layout.shards().map(|_| BTreeMap::new()).collect();
        for (watch, snapshot) in snapshots {
            let of_player = answers[watch.home.index()].entry(watch.player);
            of_player.or_default().push(snapshot);
        }
        let scene = Scene {
            players: &players,
            entities: &entities,
            changes: &changes,
        };
        let shown = on_each(&mut self.shards, answers, self.mode, |shard, answers| {
            shard.show(answers, &scene, &ctx)
        });

        let mut report = TickReport::default();
        for shard in shown {
            report.updates.extend(shard.updates);
            self.in_transit.extend(shard.transfers);
        }
        report.handoffs = self.in_transit.iter().map(|t| t.handoff).collect();
        self.update_spawn();
        if cfg!(debug_assertions) {
            self.check_census();
        }
        Ok((self, report))
    }

    /// Gives every input to the shard that owns its player.
    fn route(&mut self, inputs: impl IntoIterator<Item = (PlayerId, Input)>) -> Vec<Vec<Command>> {
        let mut commands: Vec<Vec<Command>> = self.shards.iter().map(|_| Vec::new()).collect();
        for (order, (player, input)) in inputs.into_iter().enumerate() {
            let owner = match input {
                Input::Join(_) => {
                    let previous = self.homes.insert(player, self.spawn_shard);
                    assert!(previous.is_none(), "{player:?} is in the world already");
                    Some(self.spawn_shard)
                }
                Input::Leave => self.homes.remove(&player),
                Input::Act(_) => self.homes.get(&player).copied(),
            };
            if let Some(owner) = owner {
                commands[owner.index()].push(Command {
                    order,
                    player,
                    input,
                });
            }
        }
        commands
    }

    /// Everywhere a player is. Someone in two places is listed twice.
    pub fn whereabouts(&self) -> Vec<(PlayerId, Place)> {
        let owned = self.shards.iter().flat_map(|shard| {
            let keys = shard.players.ids().into_iter();
            keys.map(|key| (key, Place::Shard(shard.id)))
        });
        let moving = self.in_transit.iter().flat_map(|transfer| &transfer.group);
        owned
            .chain(moving.map(|&(key, _)| (key, Place::InTransit)))
            .map(|(key, place)| (PlayerId::from_key(key), place))
            .collect()
    }

    /// Every player who joined and did not leave is in exactly one place, and nobody else is.
    fn check_census(&self) {
        let found = self.whereabouts();
        let ids: BTreeSet<PlayerId> = found.iter().map(|&(id, _)| id).collect();
        assert_eq!(ids.len(), found.len(), "a player is in two places");
        assert!(ids.iter().eq(self.homes.keys()), "a player is lost");
    }
}

fn gameplay(cfg: &ValidatedConfig) -> Result<Arc<RulesCtx>, ClusterError> {
    let cfg = cfg.cfg.clone().validate();
    cfg.and_then(RulesCtx::new)
        .map_err(|error| ClusterError::Gameplay(error.to_string()))
}

fn weather(cfg: &ValidatedConfig) -> Result<WeatherModel, ClusterError> {
    let settings: Option<WeatherConfig> = cfg
        .ext_section("weather")
        .map_err(|error| ClusterError::Gameplay(error.to_string()))?;
    let settings =
        settings.ok_or_else(|| ClusterError::Gameplay("[weather] is missing".to_owned()))?;
    Ok(WeatherModel::new(cfg.run.seed, settings))
}

fn on_each<W: Send, R: Send>(
    shards: &mut [Shard],
    work: Vec<W>,
    mode: Mode,
    run: impl Fn(&mut Shard, W) -> R + Sync,
) -> Vec<R> {
    match mode {
        Mode::Parallel => shards
            .par_iter_mut()
            .zip(work)
            .map(|(shard, work)| run(shard, work))
            .collect(),
        Mode::Sequential => shards
            .iter_mut()
            .zip(work)
            .map(|(shard, work)| run(shard, work))
            .collect(),
    }
}
