//! One shard and the three steps of its tick. The cluster runs each step on all shards before the
//! next one starts, and carries messages between them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sw_core::{BlockPos, ChunkPos, ChunkRect, HandoffDecision, HandoffRoot, HandoffRules};
use sw_core::{ShardId, Tick, ValidatedConfig};
use sw_islands::{
    BuilderScratch, ChunkMap, IslandPanic, IslandPlan, Mode, build_islands, tick_islands,
};
use sw_verified::handoff::Owned;
use sw_world::{BlockState, Chunk, DVec3, Section};

use crate::cluster::{Handoff, Input};
use crate::flat;
use crate::movement::{MoveChecker, MoveError, Pose};
use crate::player::{Action, News, Player, PlayerId, PublicPlayer, Seen, Update, view_radius};

/// How far a creative player's eyes may be from the center of a block they change.
const BLOCK_REACH: f64 = 7.0;
const EYE_HEIGHT: f64 = 1.62;
/// A client may ask for chunks this much further away than it can need.
const VIEW_MARGIN: i32 = 1;
/// A client holding a button changes a block every four or five ticks, and a person who clicks fast
/// about one per tick. This is a second of that with both mouse buttons, since a network stall delivers
/// it all at once.
pub(crate) const MAX_EDITS_PER_TICK: usize = 40;

/// Block changes stay inside their own chunk for now. This lets them reach into the next one.
const ISLAND_BUFFER_CHUNKS: i32 = 1;

#[derive(Debug, PartialEq, Eq)]
pub struct ChunkSnapshot {
    pub pos: ChunkPos,
    /// From the bottom of the world up. Chunks with the same blocks may share them.
    pub sections: Arc<[Section]>,
}

pub(crate) struct Shard {
    pub id: ShardId,
    rect: ChunkRect,
    /// Only chunks that players changed. The others are generated when needed.
    pub chunks: ChunkMap<Box<Chunk>>,
    /// Those that changed since [`crate::Cluster::take_unsaved`] last returned them.
    pub unsaved: BTreeSet<ChunkPos>,
    pub players: Owned<Player>,
    plan: IslandPlan,
    scratch: BuilderScratch,
}

/// What all shards share during a tick.
pub(crate) struct Context<'a> {
    pub cfg: &'a ValidatedConfig,
    pub untouched: &'a flat::Untouched,
    pub rules: &'a HandoffRules,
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

/// A block change that its player may request, for the shard that owns the block.
pub(crate) struct Edit {
    pub order: usize,
    pub pos: BlockPos,
    pub state: BlockState,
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
    pub watches: Vec<Watch>,
    pub players: Vec<PublicPlayer>,
}

pub(crate) struct Served {
    /// The last edit that took effect at each position.
    pub changes: Vec<Edit>,
    pub snapshots: Vec<(Watch, ChunkSnapshot)>,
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
        let mut applied = Applied::default();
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
                        player.news.requests.push(sequence);
                        if player.news.requests.len() <= MAX_EDITS_PER_TICK
                            && can_reach(&player.pose, pos)
                            && is_in_world(pos, ctx.cfg)
                        {
                            applied.edits.push(Edit { order, pos, state });
                        }
                    }
                }),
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

    /// Step 2: changes blocks of this shard, then answers requests for its chunks. `edits` must be
    /// in order. `players` are those of all shards.
    pub fn serve(
        &mut self,
        edits: Vec<Edit>,
        watches: Vec<Watch>,
        players: &[PublicPlayer],
        ctx: &Context,
    ) -> Result<Served, IslandPanic> {
        let changes = self.change_blocks(edits, players, ctx)?;
        let snapshots = watches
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
        Ok(Served { changes, snapshots })
    }

    fn change_blocks(
        &mut self,
        edits: Vec<Edit>,
        players: &[PublicPlayer],
        ctx: &Context,
    ) -> Result<Vec<Edit>, IslandPanic> {
        if edits.is_empty() {
            return Ok(Vec::new());
        }
        let mut pending: BTreeMap<ChunkPos, Vec<Edit>> = BTreeMap::new();
        for edit in edits {
            pending.entry(edit.pos.chunk()).or_default().push(edit);
        }
        let mut generated = Vec::new();
        for &pos in pending.keys() {
            if self.chunks.get(pos).is_none() {
                let chunk = Box::new(flat::chunk(pos, ctx.cfg));
                assert!(self.chunks.insert(pos, chunk).is_ok(), "it was not loaded");
                generated.push(pos);
            }
        }

        let active: Vec<ChunkPos> = pending.keys().copied().collect();
        build_islands(
            &active,
            ISLAND_BUFFER_CHUNKS,
            self.rect,
            self.chunks.positions(),
            &|chunk| pending[&chunk].len() as u64,
            &mut self.scratch,
            &mut self.plan,
        )
        .expect("both chunk lists come from sorted maps");
        let outputs = tick_islands(&mut self.chunks, &self.plan, ctx.mode, |island, chunks| {
            let mut changed = BTreeMap::new();
            for &pos in &island.active {
                let chunk = chunks.get_mut(pos).expect("active chunks are loaded");
                for &Edit { order, pos, state } in &pending[&pos] {
                    if chunk.get(pos) != state && allows(chunk, pos, state, players) {
                        chunk.set(pos, state);
                        changed.insert(pos, Edit { order, pos, state });
                    }
                }
            }
            changed
        })
        .expect("the plan was just built for these chunks");
        let mut changes = Vec::new();
        for output in outputs {
            changes.extend(output?.into_values());
        }

        let changed: BTreeSet<ChunkPos> = changes.iter().map(|edit| edit.pos.chunk()).collect();
        for pos in generated {
            if !changed.contains(&pos) {
                self.chunks.remove(pos);
            }
        }
        self.unsaved.extend(changed);
        Ok(changes)
    }

    /// Step 3: tells this shard's players what happened, and then lets go of those who have to
    /// change shard. `players` are those of all shards, ascending, and `changes` are in order.
    pub fn show(
        &mut self,
        mut snapshots: BTreeMap<PlayerId, Vec<ChunkSnapshot>>,
        players: &[PublicPlayer],
        changes: &[Edit],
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
                show_blocks(player, chunks, changes, &mut send);
                for chunk in news.refused {
                    send(Update::ChunkRefused(chunk));
                }
                for sequence in news.requests {
                    send(Update::BlockRequestDone { sequence });
                }
                show_players(id, player, players, &mut send);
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

fn is_in_world(pos: BlockPos, cfg: &ValidatedConfig) -> bool {
    (cfg.world.min_y..cfg.derived.max_y).contains(&pos.y)
        && cfg.layout().world_rect().contains(pos.chunk())
}

fn allows(chunk: &Chunk, pos: BlockPos, state: BlockState, players: &[PublicPlayer]) -> bool {
    if state.is_air() {
        return true;
    }
    let is_blocked = state.info().solid && players.iter().any(|player| player.pose.touches(pos));
    !is_blocked && chunk.get(pos).info().replaceable
}

fn show_blocks(
    player: &Player,
    chunks: Vec<ChunkSnapshot>,
    changes: &[Edit],
    send: &mut impl FnMut(Update),
) {
    for &Edit { pos, state, .. } in changes {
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
