//! One shard and the three steps of its tick. The cluster runs each step on all shards before the
//! next one starts, and carries messages between them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sw_core::EntityId;
use sw_core::{BlockPos, ChunkPos, ChunkRect, HandoffDecision, HandoffRoot, HandoffRules};
use sw_core::{ShardId, Tick, ValidatedConfig};
use sw_islands::{BuilderScratch, ChunkMap, IslandPanic, IslandPlan, Mode};
use sw_rules::RulesCtx;
use sw_verified::handoff::Owned;
use sw_weather::WeatherModel;
use sw_world::{Chunk, DVec3, Entity, EntityKind, Section};

use crate::cluster::{Handoff, Input};
use crate::flat;
use crate::gameplay::{Change, Changed, Edit, Halo, Mail, PublicEntity};
use crate::movement::{MoveChecker, MoveError, Pose};
use crate::player::{Action, News, Player, PlayerId, PublicPlayer, Seen, SeenEntity, Update};
use crate::player::{Weather, view_radius};

/// How far a creative player's eyes may be from the center of a block they change.
const BLOCK_REACH: f64 = 7.0;
const EYE_HEIGHT: f64 = 1.62;
/// A client may ask for chunks this much further away than it can need.
const VIEW_MARGIN: i32 = 1;
/// A client holding a button changes a block every four or five ticks, and a person who clicks fast
/// about one per tick. This is a second of that with both mouse buttons, since a network stall delivers
/// it all at once.
pub(crate) const MAX_EDITS_PER_TICK: usize = 40;

/// Drawing a bow far enough to shoot takes about this long.
const TICKS_BETWEEN_SHOTS: u64 = 3;
/// How often a player's weather is worked out again, in ticks.
const WEATHER_INTERVAL: u64 = 20;
/// Smaller changes of the weather are not worth telling.
const WEATHER_STEP: f32 = 0.005;
/// Players' entity ids come from no shard. Only arrows refer to them.
const PLAYERS: ShardId = ShardId(255);

#[derive(Debug, PartialEq, Eq)]
pub struct ChunkSnapshot {
    pub pos: ChunkPos,
    /// From the bottom of the world up. Chunks with the same blocks may share them.
    pub sections: Arc<[Section]>,
}

pub(crate) struct Shard {
    pub id: ShardId,
    pub rect: ChunkRect,
    /// Chunks that changed, and those in `borrowed`. The others are generated when needed.
    pub chunks: ChunkMap<Box<Chunk>>,
    /// Those that changed since [`crate::Cluster::take_unsaved`] last returned them.
    pub unsaved: BTreeSet<ChunkPos>,
    /// Loaded although their blocks never changed, because something is in them or is due there.
    pub borrowed: BTreeSet<ChunkPos>,
    pub players: Owned<Player>,
    /// The number of the last entity made here.
    pub next_entity: u64,
    pub plan: IslandPlan,
    pub scratch: BuilderScratch,
}

/// What all shards share during a tick.
pub(crate) struct Context<'a> {
    pub cfg: &'a ValidatedConfig,
    pub untouched: &'a flat::Untouched,
    pub rules: &'a HandoffRules,
    pub gameplay: &'a RulesCtx,
    pub weather: &'a WeatherModel,
    pub now: Tick,
    pub view_distance: u8,
    pub spawn: Pose,
    pub mode: Mode,
}

/// An input for a player of this shard. `order` is its position among all inputs of the tick.
pub(crate) struct Command {
    pub order: usize,
    pub player: PlayerId,
    pub input: Input,
}

/// A request for a chunk, for the shard that owns it.
pub(crate) struct Watch {
    pub order: usize,
    pub player: PlayerId,
    pub home: ShardId,
    pub chunk: ChunkPos,
}

#[derive(Default)]
pub(crate) struct Applied {
    pub edits: Vec<Edit>,
    pub mail: Vec<(ShardId, Mail)>,
    /// Blocks that neighbors may look at.
    pub border: Halo,
    pub watches: Vec<Watch>,
    pub players: Vec<PublicPlayer>,
}

/// What a shard has to do in step 2.
#[derive(Default)]
pub(crate) struct Work {
    /// In the order of the inputs.
    pub edits: Vec<Edit>,
    /// What was sent in the last tick, then what was shot in this one.
    pub mail: Vec<Mail>,
    pub watches: Vec<Watch>,
}

pub(crate) struct Served {
    /// At most one for each position.
    pub changes: Vec<Changed>,
    /// For other shards, in the next tick.
    pub mail: Vec<(ShardId, Mail)>,
    /// Includes those on the way to another shard.
    pub entities: Vec<PublicEntity>,
    pub snapshots: Vec<(Watch, ChunkSnapshot)>,
}

/// What happened in step 2, on all shards.
pub(crate) struct Scene<'a> {
    pub players: &'a [PublicPlayer],
    /// By chunk, and there by id.
    pub entities: &'a BTreeMap<ChunkPos, Vec<PublicEntity>>,
    /// In order.
    pub changes: &'a [Changed],
}

#[derive(Default)]
pub(crate) struct Shown {
    /// Only players with any, each once.
    pub updates: Vec<(PlayerId, Vec<Update>)>,
    pub transfers: Vec<Transfer>,
}

/// A player between two shards.
#[derive(Debug, PartialEq)]
pub(crate) struct Transfer {
    pub handoff: Handoff,
    pub group: Vec<(u64, Player)>,
}

impl Shard {
    pub fn new(id: ShardId, rect: ChunkRect) -> Self {
        Self {
            id,
            rect,
            chunks: ChunkMap::new(),
            unsaved: BTreeSet::new(),
            borrowed: BTreeSet::new(),
            next_entity: 0,
            players: Owned::new(),
            plan: IslandPlan::default(),
            scratch: BuilderScratch::default(),
        }
    }

    pub fn receive(&mut self, transfer: Transfer) {
        if let Err((error, _)) = self.players.receive(transfer.group) {
            unreachable!("{} got {:?}: {error:?}", self.id, transfer.handoff);
        }
    }

    /// Step 1: applies the inputs of this shard's players, and collects what other shards must do.
    pub fn apply(&mut self, commands: Vec<Command>, ctx: &Context) -> Applied {
        let mut applied = Applied {
            border: self.border_chunks().collect(),
            ..Applied::default()
        };
        let mut shots = Vec::new();
        for Command {
            order,
            player: id,
            input,
        } in commands
        {
            match input {
                Input::Join(profile) => {
                    let player = Player {
                        profile: Arc::new(profile),
                        pose: ctx.spawn,
                        moves: MoveChecker::new(ctx.cfg, ctx.now),
                        watched: BTreeSet::new(),
                        visible: BTreeMap::new(),
                        entities: BTreeMap::new(),
                        weather: Weather::default(),
                        next_shot: ctx.now,
                        corrections: 0,
                        last_transfer: None,
                        announced: None,
                        news: News::default(),
                    };
                    let spawned = self.players.spawn(id.key(), player);
                    assert!(spawned.is_ok(), "{id:?} is new");
                }
                Input::Leave => {
                    let removed = self.players.remove(id.key());
                    assert!(removed.is_some(), "{id:?} belongs to {}", self.id);
                }
                Input::Act(action) => update(&mut self.players, id, |player| match action {
                    Action::Move { pose, corrections } => {
                        if corrections == player.corrections {
                            move_to(player, pose, ctx);
                        }
                    }
                    Action::Watch(chunk) => {
                        if !can_watch(&player.pose, chunk, ctx) {
                            player.news.refused.push(chunk);
                            return;
                        }
                        player.watched.insert(chunk);
                        applied.watches.push(Watch {
                            order,
                            player: id,
                            home: self.id,
                            chunk,
                        });
                    }
                    Action::Unwatch(chunk) => {
                        player.watched.remove(&chunk);
                    }
                    Action::SetBlock {
                        pos,
                        state,
                        sequence,
                    } => {
                        if may_edit(player, pos, sequence, ctx) {
                            let change = Change::Set(state);
                            applied.edits.push(Edit { order, pos, change });
                        }
                    }
                    Action::Ignite {
                        pos,
                        beside,
                        sequence,
                    } => {
                        if may_edit(player, pos, sequence, ctx) && can_reach(&player.pose, beside) {
                            let change = Change::Ignite { beside };
                            applied.edits.push(Edit { order, pos, change });
                        }
                    }
                    Action::Shoot { power } => {
                        if ctx.now >= player.next_shot
                            && let Some(arrow) = arrow(id, &player.pose, power, ctx)
                        {
                            player.next_shot = ctx.now.plus(TICKS_BETWEEN_SHOTS);
                            shots.push(arrow);
                        }
                    }
                }),
            }
        }
        for mut arrow in shots {
            arrow.id = self.new_entity_id();
            if let Some(owner) = ctx.cfg.layout().shard_of(arrow.chunk()) {
                applied.mail.push((owner, Mail::Entity(Box::new(arrow))));
            }
        }
        applied.players = self
            .players
            .ids()
            .into_iter()
            .filter_map(|key| {
                let player = self.players.get(key)?;
                Some(PublicPlayer {
                    id: PlayerId::from_key(key),
                    profile: Arc::clone(&player.profile),
                    pose: player.pose,
                })
            })
            .collect();
        applied
    }

    /// Step 2: changes the blocks and entities of this shard, then answers requests for its chunks.
    /// `players` are those of all shards.
    pub fn serve(
        &mut self,
        work: Work,
        players: &[PublicPlayer],
        halo: &Halo,
        ctx: &Context,
    ) -> Result<Served, IslandPanic> {
        let outcome = self.play(work.edits, work.mail, players, halo, ctx)?;
        let snapshots = work
            .watches
            .into_iter()
            .map(|watch| {
                let pos = watch.chunk;
                let sections = match self.chunks.get(pos) {
                    Some(chunk) => chunk.shared_sections(),
                    None => ctx.untouched.sections(pos, ctx.cfg),
                };
                (watch, ChunkSnapshot { pos, sections })
            })
            .collect();
        Ok(Served {
            changes: outcome.changes,
            mail: outcome.mail,
            entities: outcome.entities,
            snapshots,
        })
    }

    /// Step 3: tells this shard's players what happened, and then lets go of those who have to
    /// change shard. The players of the scene are ascending.
    pub fn show(
        &mut self,
        mut snapshots: BTreeMap<PlayerId, Vec<ChunkSnapshot>>,
        scene: &Scene,
        ctx: &Context,
    ) -> Shown {
        let mut shown = Shown::default();
        for key in self.players.ids() {
            let id = PlayerId::from_key(key);
            let mut handoff = None;
            update(&mut self.players, id, |player| {
                let news = std::mem::take(&mut player.news);
                let chunks = snapshots.remove(&id).unwrap_or_default();
                let mut updates = Vec::new();
                let mut send = |update| updates.push(update);
                if player.announced.is_none() {
                    send(Update::Joined {
                        pose: player.pose,
                        bounds: ctx.cfg.layout().world_rect(),
                        view_distance: ctx.view_distance,
                    });
                }
                if player.announced != Some(self.id) {
                    player.announced = Some(self.id);
                    send(Update::Shard(self.id));
                }
                if news.corrected {
                    send(Update::Corrected(player.pose));
                }
                show_weather(player, ctx, &mut send);
                show_blocks(player, chunks, scene.changes, &mut send);
                for chunk in news.refused {
                    send(Update::ChunkRefused(chunk));
                }
                for sequence in news.requests {
                    send(Update::BlockRequestDone { sequence });
                }
                show_players(id, player, scene.players, &mut send);
                show_entities(player, scene.entities, &mut send);
                if !updates.is_empty() {
                    shown.updates.push((id, updates));
                }

                handoff = self::handoff(id, player, self.id, news.teleported, ctx);
                if handoff.is_some() {
                    player.last_transfer = Some(ctx.now);
                }
            });
            if let Some(handoff) = handoff {
                let group = self.players.detach(&[key]).expect("the player is here");
                shown.transfers.push(Transfer { handoff, group });
            }
        }
        shown
    }
}

/// `Owned` gives no mutable access to what it holds, so a player is taken out and put back.
///
/// # Panics
/// If the player does not belong here.
fn update(players: &mut Owned<Player>, id: PlayerId, change: impl FnOnce(&mut Player)) {
    let mut player = players
        .remove(id.key())
        .unwrap_or_else(|| panic!("{id:?} belongs to another shard"));
    change(&mut player);
    assert!(players.spawn(id.key(), player).is_ok(), "it was taken out");
}

fn move_to(player: &mut Player, to: Pose, ctx: &Context) {
    let before = player.pose.chunk();
    match player.moves.check(&player.pose, &to, ctx.now, ctx.cfg) {
        Ok(()) => player.pose = to,
        Err(MoveError::FellOut) => {
            player.pose = ctx.spawn;
            player.corrections += 1;
            player.news.corrected = true;
            player.news.teleported = true;
        }
        Err(MoveError::NotFinite | MoveError::OutsideWorld | MoveError::TooFast) => {
            player.corrections += 1;
            player.news.corrected = true;
        }
    }
    let Player { pose, watched, .. } = player;
    if pose.chunk() != before {
        watched.retain(|&chunk| can_watch(pose, chunk, ctx));
    }
}

/// Where the client says it looks does not matter, only where the player is.
fn can_watch(player: &Pose, chunk: ChunkPos, ctx: &Context) -> bool {
    let ChunkPos { x, z } = player.chunk();
    ChunkRect::new(x, z, x + 1, z + 1)
        .expand(view_radius(ctx.view_distance) + VIEW_MARGIN)
        .contains(chunk)
}

fn can_reach(player: &Pose, pos: BlockPos) -> bool {
    let center = DVec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    let mut eyes = player.pos;
    eyes.y += EYE_HEIGHT;
    center.sub(eyes).length() <= BLOCK_REACH
}

/// Counts the request, which is answered either way.
fn may_edit(player: &mut Player, pos: BlockPos, sequence: u32, ctx: &Context) -> bool {
    player.news.requests.push(sequence);
    player.news.requests.len() <= MAX_EDITS_PER_TICK
        && can_reach(&player.pose, pos)
        && is_in_world(pos, ctx.cfg)
}

/// An arrow without an id that leaves the player's eyes, with `power` from 0 to 1.
fn arrow(shooter: PlayerId, from: &Pose, power: f64, ctx: &Context) -> Option<Entity> {
    if !(power > 0.0 && power <= 1.0) {
        return None;
    }
    let (yaw, pitch) = (
        f64::from(from.yaw).to_radians(),
        f64::from(from.pitch).to_radians(),
    );
    let direction = DVec3::new(
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    );
    let mut eyes = from.pos;
    eyes.y += EYE_HEIGHT;
    let gameplay = ctx.gameplay;
    let mut arrow = Entity::new(EntityId(0), EntityKind::Arrow, eyes, &gameplay.kinds);
    arrow.vel = direction * (power * gameplay.rules.arrow_speed);
    arrow.owner = EntityId::new(PLAYERS, shooter.key());
    Some(arrow)
}

fn is_in_world(pos: BlockPos, cfg: &ValidatedConfig) -> bool {
    (cfg.world.min_y..cfg.derived.max_y).contains(&pos.y)
        && cfg.layout().world_rect().contains(pos.chunk())
}

fn show_blocks(
    player: &Player,
    chunks: Vec<ChunkSnapshot>,
    changes: &[Changed],
    send: &mut impl FnMut(Update),
) {
    for &Changed { pos, state, .. } in changes {
        let chunk = pos.chunk();
        // A snapshot from this tick has the change already.
        if player.watched.contains(&chunk) && chunks.iter().all(|new| new.pos != chunk) {
            send(Update::BlockChanged { pos, state });
        }
    }
    for chunk in chunks {
        send(Update::Chunk(chunk));
    }
}

fn show_weather(player: &mut Player, ctx: &Context, send: &mut impl FnMut(Update)) {
    if !ctx.now.0.is_multiple_of(WEATHER_INTERVAL) {
        return;
    }
    let DVec3 { x, z, .. } = player.pose.pos;
    let sample = ctx.weather.sample_exact(x, z, ctx.now);
    let weather = Weather {
        rain: sample.rain as f32,
        thunder: sample.thunder as f32,
    };
    let differs = |before: f32, now: f32| {
        (before - now).abs() >= WEATHER_STEP || (before > 0.0) != (now > 0.0)
    };
    let told = player.weather;
    if differs(told.rain, weather.rain) || differs(told.thunder, weather.thunder) {
        player.weather = weather;
        send(Update::Weather(weather));
    }
}

fn show_entities(
    player: &mut Player,
    entities: &BTreeMap<ChunkPos, Vec<PublicEntity>>,
    send: &mut impl FnMut(Update),
) {
    let Player {
        watched,
        entities: known,
        ..
    } = player;
    let in_view = entities
        .iter()
        .filter(|(chunk, _)| watched.contains(chunk))
        .flat_map(|(_, entities)| entities);
    let mut seen = BTreeMap::new();
    for entity in in_view {
        let now = SeenEntity {
            pos: entity.pos,
            vel: entity.vel,
        };
        match known.remove(&entity.id) {
            None => send(Update::EntityAppeared(entity.clone())),
            Some(before) if before != now => send(Update::EntityMoved {
                id: entity.id,
                pos: entity.pos,
                vel: entity.vel,
                on_ground: entity.on_ground,
            }),
            Some(_) => {}
        }
        seen.insert(entity.id, now);
    }
    for &id in known.keys() {
        send(Update::EntityVanished(id));
    }
    *known = seen;
}

fn show_players(
    id: PlayerId,
    player: &mut Player,
    players: &[PublicPlayer],
    send: &mut impl FnMut(Update),
) {
    let in_view: Vec<&PublicPlayer> = players
        .iter()
        .filter(|other| other.id != id && player.watched.contains(&other.pose.chunk()))
        .collect();
    // First, because a person who rejoined vanishes and appears in the same tick, and the client
    // forgets people by uuid.
    player.visible.retain(|&id, seen| {
        let stays = in_view.binary_search_by_key(&id, |other| other.id).is_ok();
        if !stays {
            send(Update::PlayerVanished {
                id,
                uuid: seen.uuid,
            });
        }
        stays
    });
    for &PublicPlayer {
        id,
        ref profile,
        pose,
    } in in_view
    {
        let seen = Seen {
            uuid: profile.uuid,
            pose,
        };
        match player.visible.insert(id, seen) {
            None => send(Update::PlayerAppeared {
                id,
                profile: Arc::clone(profile),
                pose,
            }),
            Some(before) if before.pose != pose => send(Update::PlayerMoved { id, pose }),
            Some(_) => {}
        }
    }
}

fn handoff(
    id: PlayerId,
    player: &Player,
    from: ShardId,
    teleported: bool,
    ctx: &Context,
) -> Option<Handoff> {
    let root = HandoffRoot {
        shard: from,
        x: player.pose.pos.x,
        z: player.pose.pos.z,
        last_transfer: player.last_transfer,
        forced: teleported,
    };
    let decision = ctx
        .cfg
        .layout()
        .handoff(ctx.rules, &root, ctx.now)
        .expect("the shard exists and poses are finite");
    match decision {
        HandoffDecision::Stay => None,
        HandoffDecision::OutsideWorld => unreachable!("such moves are refused"),
        HandoffDecision::HandOff { target, forced } => Some(Handoff {
            player: id,
            from,
            to: target,
            forced,
        }),
    }
}
