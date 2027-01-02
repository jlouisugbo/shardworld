//! Random scripts for several players, run on clusters that must all agree.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::mem;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{RngCore, SeedableRng};
use rayon::{ThreadPool, ThreadPoolBuilder};
use sw_core::{BlockPos, ChunkPos, ChunkRect, LayoutKind};
use sw_islands::Mode;
use sw_world::{BlockState, DVec3, Section};

use super::{GROUND, SIDE, VIEW_DISTANCE, assert_same_state, profile, small_world, start, tick};
use crate::cluster::{Cluster, Input, Place, TickReport};
use crate::flat;
use crate::movement::Pose;
use crate::player::{Action, PlayerId, Update, view_radius};
use crate::shard::MAX_EDITS_PER_TICK;

const TICKS: u64 = 300;
const SCRIPTS: u64 = 6;
/// Block changes at once, now and then. More than are allowed, and often of the same block.
const SPAM: usize = 3 * MAX_EDITS_PER_TICK;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    /// Goes anywhere, often along a diagonal.
    Wanderer,
    /// Crosses the corner of four shards again and again.
    CornerCrosser,
    /// Stays less than 8 blocks from a border, and so must never change shard once there.
    Hugger,
    /// Changes blocks on both sides of a border.
    Builder,
    /// Falls out of the world and is put back at the spawn.
    Faller,
}

const ROLES: [Role; 7] = [
    Role::Wanderer,
    Role::CornerCrosser,
    Role::CornerCrosser,
    Role::Hugger,
    Role::Builder,
    Role::Builder,
    Role::Faller,
];

/// A client: decides what to do, and believes what it is told.
struct Client {
    id: PlayerId,
    role: Role,
    pose: Option<Pose>,
    target: DVec3,
    asked: BTreeSet<ChunkPos>,
    chunks: BTreeMap<ChunkPos, Vec<Section>>,
    others: BTreeMap<PlayerId, Pose>,
    sequence: u32,
    answered: u32,
    corrections: u32,
    refusals: usize,
    /// What to send first in the next tick.
    unsent: Vec<Action>,
    /// Whether it has asked for all it should see from where it is.
    settled: bool,
}

impl Client {
    fn new(id: PlayerId, role: Role) -> Self {
        Self {
            id,
            role,
            pose: None,
            target: DVec3::new(SIDE, GROUND, 1.5 * SIDE),
            asked: BTreeSet::new(),
            chunks: BTreeMap::new(),
            others: BTreeMap::new(),
            sequence: 0,
            answered: 0,
            corrections: 0,
            refusals: 0,
            unsent: Vec::new(),
            settled: false,
        }
    }

    fn act(&mut self, rng: &mut ChaCha8Rng) -> Vec<Action> {
        let Some(mut pose) = self.pose else {
            return Vec::new();
        };
        let mut actions = mem::take(&mut self.unsent);
        self.look_around(pose.chunk(), &mut actions);
        self.settled = true;
        for _ in 0..below(rng, 3) {
            self.choose_target(&pose, rng);
            pose.pos = step(pose.pos, self.target);
            self.move_to(pose, &mut actions);
            if self.role == Role::Builder || below(rng, 8) == 0 {
                actions.push(self.change_block(&pose, rng));
            }
        }
        if below(rng, 40) == 0 {
            actions.extend((0..SPAM).map(|_| self.change_block(&pose, rng)));
        }
        if below(rng, 40) == 0 {
            // Faster than allowed, in steps that are fine one by one.
            for _ in 0..12 {
                pose.pos.x += 9.0;
                self.move_to(pose, &mut actions);
            }
        }
        actions
    }

    /// Goes there and looks around, like a connection that believes its client.
    fn move_to(&mut self, pose: Pose, actions: &mut Vec<Action>) {
        self.pose = Some(pose);
        actions.push(Action::Move {
            pose,
            corrections: self.corrections,
        });
        self.look_around(pose.chunk(), actions);
    }

    fn look_around(&mut self, center: ChunkPos, actions: &mut Vec<Action>) {
        self.forget_out_of_view(center, actions);
        for chunk in view(center).iter() {
            if self.asked.insert(chunk) {
                actions.push(Action::Watch(chunk));
            }
        }
    }

    fn forget_out_of_view(&mut self, center: ChunkPos, actions: &mut Vec<Action>) {
        let view = view(center);
        let asked: Vec<ChunkPos> = self.asked.iter().copied().collect();
        for chunk in asked.into_iter().filter(|&chunk| !view.contains(chunk)) {
            self.asked.remove(&chunk);
            self.chunks.remove(&chunk);
            actions.push(Action::Unwatch(chunk));
        }
    }

    fn choose_target(&mut self, pose: &Pose, rng: &mut ChaCha8Rng) {
        if pose.pos.sub(self.target).length() > 0.1 {
            return;
        }
        let mut near = |middle: f64, distance: u64| {
            middle - distance as f64 + below(rng, 20 * distance) as f64 / 10.0
        };
        self.target = match self.role {
            Role::Wanderer => DVec3::new(near(1.5 * SIDE, 190), GROUND, near(1.5 * SIDE, 190)),
            Role::CornerCrosser => {
                let side = if pose.pos.x < SIDE { 12.0 } else { -12.0 };
                DVec3::new(SIDE + side, GROUND, near(SIDE + side, 3))
            }
            Role::Hugger => DVec3::new(near(SIDE, 7), GROUND, near(1.5 * SIDE, 40)),
            Role::Builder => DVec3::new(near(SIDE, 11), GROUND, near(1.5 * SIDE, 5)),
            Role::Faller if pose.pos.x > SIDE - 20.0 => {
                DVec3::new(SIDE - 20.0, GROUND, near(1.5 * SIDE, 30))
            }
            Role::Faller => DVec3::new(pose.pos.x, -140.0, pose.pos.z),
        };
    }

    fn change_block(&mut self, pose: &Pose, rng: &mut ChaCha8Rng) -> Action {
        let mut offset = |range: u64| below(rng, 2 * range + 1) as i32 - range as i32;
        let DVec3 { x, y, z } = pose.pos;
        let feet = BlockPos::containing(x, y, z);
        let pos = BlockPos::new(feet.x + offset(6), feet.y + offset(1), feet.z + offset(1));
        self.sequence += 1;
        Action::SetBlock {
            pos,
            state: if below(rng, 2) == 0 {
                BlockState::AIR
            } else {
                BlockState::STONE
            },
            sequence: self.sequence,
        }
    }

    fn hear(&mut self, update: &Update) {
        match update {
            Update::Joined { pose, .. } => self.pose = Some(*pose),
            Update::Corrected(pose) => {
                self.pose = Some(*pose);
                self.corrections += 1;
                self.settled = false;
                let mut unwatched = Vec::new();
                self.forget_out_of_view(pose.chunk(), &mut unwatched);
                self.unsent = unwatched;
            }
            Update::ChunkRefused(chunk) => {
                self.asked.remove(chunk);
                self.refusals += 1;
            }
            Update::Shard(_) | Update::Weather(_) => {}
            Update::EntityAppeared(_) | Update::EntityMoved { .. } | Update::EntityVanished(_) => {}
            Update::Chunk(chunk) => {
                if self.asked.contains(&chunk.pos) {
                    self.chunks.insert(chunk.pos, chunk.sections.to_vec());
                }
            }
            Update::BlockChanged { pos, state } => {
                let Some(sections) = self.chunks.get_mut(&pos.chunk()) else {
                    assert!(!self.settled, "only watched chunks");
                    return;
                };
                let (height, local) = (pos.y + 64, pos.local());
                sections[height as usize / 16].set(local.x, height as u8 % 16, local.z, *state);
            }
            Update::BlockRequestDone { sequence } => {
                self.answered += 1;
                assert_eq!(*sequence, self.answered, "once each, in order");
            }
            Update::PlayerAppeared { id, pose, .. } => {
                assert!(self.others.insert(*id, *pose).is_none(), "appeared twice");
            }
            Update::PlayerMoved { id, pose } => {
                assert!(self.others.insert(*id, *pose).is_some(), "moved unseen");
            }
            Update::PlayerVanished { id, .. } => assert!(self.others.remove(id).is_some()),
        }
    }

    fn block(&self, pos: BlockPos) -> Option<BlockState> {
        let (height, local) = (pos.y + 64, pos.local());
        let section = &self.chunks.get(&pos.chunk())?[height as usize / 16];
        Some(section.get(local.x, height as u8 % 16, local.z))
    }
}

fn view(center: ChunkPos) -> ChunkRect {
    let ChunkPos { x, z } = center;
    ChunkRect::new(x, z, x + 1, z + 1).expand(view_radius(VIEW_DISTANCE))
}

fn below(rng: &mut ChaCha8Rng, n: u64) -> u64 {
    rng.next_u64() % n
}

/// At most 3.5 blocks, so that two steps in a tick now and then are within the speed limit.
fn step(from: DVec3, to: DVec3) -> DVec3 {
    let way = to.sub(from);
    let length = way.length();
    if length <= 3.5 {
        to
    } else {
        from.add(way.scale(3.5 / length))
    }
}

/// The updates for each player, without the only ones that tell where the borders are.
fn without_shards(report: &TickReport) -> BTreeMap<PlayerId, Vec<&Update>> {
    let mut told: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (id, updates) in &report.updates {
        for update in updates {
            if !matches!(update, Update::Shard(_)) {
                told.entry(*id).or_default().push(update);
            }
        }
    }
    told
}

#[derive(Default)]
struct Coverage {
    handoffs: usize,
    forced: usize,
    diagonal: usize,
    left_in_transit: usize,
    acted_in_transit: usize,
    changes_across: usize,
    seen_across: usize,
    refusals: usize,
}

struct Script {
    rng: ChaCha8Rng,
    clients: BTreeMap<PlayerId, Client>,
    next_id: u32,
    /// Every block that ever changed.
    changed: BTreeSet<BlockPos>,
}

impl Script {
    fn new(seed: u64) -> Self {
        Self {
            rng: ChaCha8Rng::seed_from_u64(seed),
            clients: BTreeMap::new(),
            next_id: 0,
            changed: BTreeSet::new(),
        }
    }

    fn inputs(&mut self, in_transit: &BTreeSet<PlayerId>) -> Vec<(PlayerId, Input)> {
        let rng = &mut self.rng;
        let mut queues: Vec<(PlayerId, VecDeque<Action>)> = self
            .clients
            .values_mut()
            .map(|client| (client.id, client.act(rng).into()))
            .collect();
        // Clients act at the same time, so their inputs arrive mixed, but each one's in order.
        let mut inputs = Vec::new();
        while !queues.is_empty() {
            let next = below(rng, queues.len() as u64) as usize;
            let (id, queue) = &mut queues[next];
            match queue.pop_front() {
                Some(action) => inputs.push((*id, Input::Act(action))),
                None => {
                    queues.swap_remove(next);
                }
            }
        }
        let leavers: Vec<PlayerId> = self
            .clients
            .keys()
            .copied()
            .filter(|id| below(rng, if in_transit.contains(id) { 20 } else { 400 }) == 0)
            .collect();
        for id in leavers {
            self.clients.remove(&id);
            let at = below(rng, inputs.len() as u64 + 1) as usize;
            inputs.insert(at, (id, Input::Leave));
        }
        if self.clients.len() < ROLES.len() && below(rng, 4) == 0 {
            self.next_id += 1;
            let id = PlayerId(self.next_id);
            let is_taken = |role: &Role| {
                let count =
                    |roles: &mut dyn Iterator<Item = Role>| roles.filter(|r| r == role).count();
                count(&mut self.clients.values().map(|c| c.role)) >= count(&mut ROLES.into_iter())
            };
            let role = ROLES.into_iter().find(|role| !is_taken(role)).unwrap();
            self.clients.insert(id, Client::new(id, role));
            inputs.push((id, Input::Join(profile(id))));
        }
        inputs
    }

    fn hear(&mut self, report: &TickReport) {
        for (id, updates) in &report.updates {
            let client = self.clients.get_mut(id).expect("only to those here");
            let mut changed = BTreeSet::new();
            for update in updates {
                client.hear(update);
                if let Update::BlockChanged { pos, .. } = update {
                    assert!(changed.insert(*pos), "{pos:?} changed twice in a tick");
                }
            }
            self.changed.extend(changed);
        }
    }

    /// What clients believe must be what the shards hold.
    fn check_views(&self, cluster: &Cluster, cover: &mut Coverage) {
        let players: BTreeMap<PlayerId, _> = cluster
            .shards
            .iter()
            .flat_map(|shard| {
                let ids = shard.players.ids().into_iter();
                ids.map(|id| {
                    (
                        PlayerId::from_key(id),
                        (shard.id, shard.players.get(id).unwrap()),
                    )
                })
            })
            .chain(cluster.in_transit.iter().map(|transfer| {
                let (id, player) = &transfer.group[0];
                (PlayerId::from_key(*id), (transfer.handoff.from, player))
            }))
            .collect();
        for client in self.clients.values() {
            let (home, me) = players[&client.id];
            assert_eq!(Some(me.pose), client.pose, "{:?}", client.role);
            assert_eq!(
                client.answered, client.sequence,
                "every request is answered"
            );
            assert!(client.asked.iter().eq(client.chunks.keys()));
            assert!(client.asked.is_subset(&me.watched));
            if client.settled {
                assert_eq!(client.asked, me.watched);
                assert_eq!(client.asked, view(me.pose.chunk()).iter().collect());
            }
            let limit = view(me.pose.chunk()).expand(1);
            assert!(me.watched.iter().all(|&chunk| limit.contains(chunk)));
            cover.refusals += client.refusals;
            let in_view: BTreeMap<PlayerId, Pose> = players
                .iter()
                .filter(|(id, (_, other))| {
                    **id != client.id && me.watched.contains(&other.pose.chunk())
                })
                .map(|(&id, (_, other))| (id, other.pose))
                .collect();
            assert_eq!(client.others, in_view);
            let across = in_view.keys().filter(|id| players[id].0 != home).count();
            cover.seen_across += across;
        }
    }

    fn check_blocks(&self, cluster: &Cluster) {
        let cfg = small_world(LayoutKind::Grid, 1);
        let mut pristine = BTreeMap::new();
        for pos in &self.changed {
            let chunk = pos.chunk();
            let truth = cluster
                .shards
                .iter()
                .find_map(|shard| Some(shard.chunks.get(chunk)?.get(*pos)))
                .unwrap_or_else(|| {
                    let chunk = pristine
                        .entry(chunk)
                        .or_insert_with(|| flat::chunk(chunk, &cfg));
                    chunk.get(*pos)
                });
            for client in self.clients.values() {
                if let Some(believed) = client.block(*pos) {
                    assert_eq!(believed, truth, "{pos:?} for {:?}", client.id);
                }
            }
        }
    }
}

fn pool(threads: usize) -> ThreadPool {
    ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap()
}

fn run(layout: LayoutKind, seed: u64, pools: &[ThreadPool], cover: &mut Coverage) {
    let mut script = Script::new(seed);
    let mut reference = Some(start(small_world(layout, 3), Mode::Sequential));
    let mut parallel: Vec<_> = pools
        .iter()
        .map(|_| Some(start(small_world(layout, 3), Mode::Parallel)))
        .collect();
    let mut in_transit = BTreeSet::new();
    for _ in 0..TICKS {
        let inputs = script.inputs(&in_transit);
        cover.acted_in_transit += inputs
            .iter()
            .filter(|(id, input)| in_transit.contains(id) && matches!(input, Input::Act(_)))
            .count();
        cover.left_in_transit += inputs
            .iter()
            .filter(|(id, input)| in_transit.contains(id) && matches!(input, Input::Leave))
            .count();

        let report = tick(&mut reference, inputs.clone());
        let cluster = reference.as_ref().unwrap();
        for (pool, other) in pools.iter().zip(&mut parallel) {
            assert_eq!(report, pool.install(|| tick(other, inputs.clone())));
            assert_same_state(cluster, other.as_ref().unwrap());
        }
        script.hear(&report);

        let whereabouts = cluster.whereabouts();
        let mut ids: Vec<PlayerId> = whereabouts.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        assert!(
            ids.iter().eq(script.clients.keys()),
            "everyone exactly once"
        );
        in_transit = whereabouts
            .iter()
            .filter(|(_, place)| *place == Place::InTransit)
            .map(|(id, _)| *id)
            .collect();
        let handed_over: BTreeSet<PlayerId> = report.handoffs.iter().map(|h| h.player).collect();
        assert_eq!(handed_over, in_transit);

        for handoff in &report.handoffs {
            let client = &script.clients[&handoff.player];
            let pose = client.pose.unwrap();
            assert_eq!(
                cluster.cfg.layout().shard_of(pose.chunk()),
                Some(handoff.to)
            );
            assert!(
                layout == LayoutKind::Brick || client.role != Role::Hugger,
                "no handoff close to a border"
            );
            cover.handoffs += 1;
            cover.forced += usize::from(handoff.forced);
            let (from, to) = (handoff.from.0, handoff.to.0);
            cover.diagonal += usize::from(from.abs_diff(to) == 4 || from.abs_diff(to) == 2);
        }
        for (id, updates) in &report.updates {
            for update in updates {
                if let Update::BlockChanged { pos, .. } = update {
                    let owner = cluster.cfg.layout().shard_of(pos.chunk());
                    cover.changes_across += usize::from(owner != cluster.homes.get(id).copied());
                }
            }
        }
        script.check_views(cluster, cover);
    }
    script.check_blocks(reference.as_ref().unwrap());
}

#[test]
fn every_mode_and_thread_count_gives_the_same_world() {
    let pools = [1, 3, 8].map(pool);
    for layout in [LayoutKind::Grid, LayoutKind::Brick] {
        let mut cover = Coverage::default();
        for seed in 0..SCRIPTS {
            run(layout, seed, &pools, &mut cover);
        }
        for (what, count, least) in [
            ("handoffs", cover.handoffs, 300),
            ("forced handoffs", cover.forced, 10),
            ("handoffs over a corner", cover.diagonal, 50),
            ("players who left in transit", cover.left_in_transit, 5),
            ("actions in transit", cover.acted_in_transit, 200),
            (
                "block changes seen across a border",
                cover.changes_across,
                200,
            ),
            ("players seen across a border", cover.seen_across, 500),
            ("chunks refused", cover.refusals, 1000),
        ] {
            assert!(count >= least, "only {count} {what} with {layout:?}");
        }
    }
}

/// The shards of a grid and a single shard that covers the same world tell every player exactly the
/// same, tick by tick, except for chunks: those show the sand along the borders.
#[test]
fn players_cannot_tell_where_the_borders_are() {
    for seed in 0..SCRIPTS {
        let mut script = Script::new(seed);
        let mut sharded = Some(start(small_world(LayoutKind::Grid, 3), Mode::Sequential));
        let mut whole = start(small_world(LayoutKind::Grid, 1), Mode::Sequential);
        // The spawn is always placed near a border, and a single shard has none.
        let model = sharded.as_ref().unwrap();
        (whole.spawn_column, whole.spawn) = (model.spawn_column, model.spawn);
        let mut whole = Some(whole);
        let mut handoffs = 0;
        for _ in 0..TICKS {
            let inputs = script.inputs(&BTreeSet::new());
            let (here, there) = (tick(&mut sharded, inputs.clone()), tick(&mut whole, inputs));
            let (a, b) = (without_shards(&here), without_shards(&there));
            assert!(a.keys().eq(b.keys()));
            for (a, b) in a.values().flatten().zip(b.values().flatten()) {
                match (a, b) {
                    (Update::Chunk(a), Update::Chunk(b)) => assert_eq!(a.pos, b.pos),
                    _ => assert_eq!(a, b),
                }
            }
            assert!(a.values().map(Vec::len).eq(b.values().map(Vec::len)));
            handoffs += here.handoffs.len();
            script.hear(&here);
        }
        assert!(handoffs > 0);
    }
}
