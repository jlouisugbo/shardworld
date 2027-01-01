//! Tick times when 32 players load chunks as fast as they can, against the 50 ms a tick may take.
//!
//! - Reload: everyone stands in the middle of one shard and has 64 chunks, the most in a batch,
//!   sent again in every tick. Once on untouched ground, and once with a change in every chunk.
//! - Flight: everyone flies straight across the world at the speed limit and back, each on their
//!   own line, and asks for every chunk as soon as it comes into view.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use sw_core::{BlockPos, ChunkPos, ChunkRect, Config};
use sw_shard::{Action, Cluster, Input, Mode, PlayerId, Pose, Profile, Update, view_radius};
use sw_world::{BlockState, DVec3};
use uuid::Uuid;

const PLAYERS: u32 = 32;
const CHUNKS_PER_BATCH: usize = 64;
const MAX_SPEED: f64 = 4.0;
const WORLD: f64 = 4608.0;
/// The middle of the default world's middle shard.
const MIDDLE: f64 = 2304.5;
const MARGIN: f64 = 40.0;
const VIEW_DISTANCE: u8 = 10;
const RELOAD_TICKS: usize = 400;
const FLIGHT_TICKS: usize = 4000;

struct World {
    cluster: Option<Cluster>,
    poses: Vec<Pose>,
    watched: Vec<BTreeSet<ChunkPos>>,
}

#[derive(Default)]
struct Measured {
    times: Vec<Duration>,
    drops: Vec<Duration>,
    chunks: usize,
    handoffs: usize,
}

impl World {
    fn new(mode: Mode) -> Self {
        let toml = include_str!("../../../config/default.toml");
        let cfg = Config::from_toml_str(toml).unwrap().validate().unwrap();
        let joins = (1..=PLAYERS).map(|id| {
            let profile = Profile {
                uuid: Uuid::from_u128(id.into()),
                name: format!("Player{id}"),
            };
            (PlayerId(id), Input::Join(profile))
        });
        let (cluster, report) = Cluster::new(cfg, mode).unwrap().tick(joins).unwrap();
        let poses = report.updates.iter().map(|(_, updates)| match &updates[0] {
            Update::Joined { pose, .. } => *pose,
            other => panic!("{other:?}"),
        });
        Self {
            poses: poses.collect(),
            cluster: Some(cluster),
            watched: vec![BTreeSet::new(); PLAYERS as usize],
        }
    }

    fn tick(&mut self, actions: Vec<(usize, Action)>, measured: &mut Measured) {
        let asked = actions
            .iter()
            .filter(|(_, action)| matches!(action, Action::Watch(_)))
            .count();
        let inputs: Vec<_> = actions
            .into_iter()
            .map(|(player, action)| (PlayerId(player as u32 + 1), Input::Act(action)))
            .collect();
        let start = Instant::now();
        let (cluster, report) = self.cluster.take().unwrap().tick(inputs).unwrap();
        measured.times.push(start.elapsed());
        self.cluster = Some(cluster);

        let mut answered = 0;
        for update in report.updates.iter().flat_map(|(_, updates)| updates) {
            match update {
                Update::Chunk(chunk) => {
                    assert_eq!(chunk.sections.len(), 24);
                    answered += 1;
                }
                Update::ChunkRefused(_) | Update::Corrected(_) => panic!("{update:?}"),
                _ => {}
            }
        }
        assert_eq!(answered, asked);
        measured.chunks += answered;
        measured.handoffs += report.handoffs.len();
        let start = Instant::now();
        drop(report);
        measured.drops.push(start.elapsed());
    }

    /// Flies towards the target by up to a tick's worth.
    fn step(&mut self, player: usize, to: DVec3) -> Action {
        let pose = &mut self.poses[player];
        let way = to.sub(pose.pos);
        let length = way.length();
        pose.pos = if length <= MAX_SPEED {
            to
        } else {
            // A little less, so that rounding does not exceed the limit.
            pose.pos.add(way.scale((MAX_SPEED - 1e-9) / length))
        };
        Action::Move {
            pose: *pose,
            corrections: 0,
        }
    }

    fn fly_to(&mut self, targets: &[DVec3]) {
        while self.poses.iter().zip(targets).any(|(at, to)| at.pos != *to) {
            let moves = (0..targets.len()).map(|i| (i, self.step(i, targets[i])));
            let moves = moves.collect();
            self.tick(moves, &mut Measured::default());
        }
    }

    fn look_around(&mut self, player: usize, actions: &mut Vec<(usize, Action)>) {
        let view = view_from(&self.poses[player]);
        let watched = &mut self.watched[player];
        watched.retain(|&chunk| {
            let stays = view.contains(chunk);
            if !stays {
                actions.push((player, Action::Unwatch(chunk)));
            }
            stays
        });
        for chunk in view.iter() {
            if watched.insert(chunk) {
                actions.push((player, Action::Watch(chunk)));
            }
        }
    }

    /// Breaks one block in every chunk in view of the middle.
    fn change_all(&mut self, at: DVec3) {
        let ground = at.y;
        for chunk in view_from(&self.poses[0]).iter() {
            let center = DVec3::new(
                f64::from(chunk.min_block_x()) + 8.5,
                ground,
                f64::from(chunk.min_block_z()) + 8.5,
            );
            let mut targets: Vec<DVec3> = self.poses.iter().map(|pose| pose.pos).collect();
            targets[0] = center;
            self.fly_to(&targets);
            let pos = BlockPos::containing(center.x, ground - 1.0, center.z);
            let state = BlockState::AIR;
            let action = Action::SetBlock {
                pos,
                state,
                sequence: 0,
            };
            self.tick(vec![(0, action)], &mut Measured::default());
        }
    }
}

fn view_from(pose: &Pose) -> ChunkRect {
    let ChunkPos { x, z } = pose.chunk();
    ChunkRect::new(x, z, x + 1, z + 1).expand(view_radius(VIEW_DISTANCE))
}

fn reload(mode: Mode, change_all: bool) {
    let mut world = World::new(mode);
    let at = DVec3::new(MIDDLE, world.poses[0].pos.y, MIDDLE);
    let targets = [at; PLAYERS as usize];
    world.fly_to(&targets);
    if change_all {
        world.change_all(at);
        world.fly_to(&targets);
    }
    let view: Vec<ChunkPos> = view_from(&world.poses[0]).iter().collect();
    let mut next = view.iter().copied().cycle();
    let mut measured = Measured::default();
    for _ in 0..RELOAD_TICKS {
        let batch: Vec<ChunkPos> = next.by_ref().take(CHUNKS_PER_BATCH).collect();
        let actions = (0..PLAYERS as usize).flat_map(|player| {
            let reload = |&chunk| [Action::Unwatch(chunk), Action::Watch(chunk)];
            batch
                .iter()
                .flat_map(reload)
                .map(move |action| (player, action))
        });
        world.tick(actions.collect(), &mut measured);
    }
    let name = if change_all {
        "reload, changed chunks"
    } else {
        "reload, untouched"
    };
    measured.print(name, mode);
}

fn flight(mode: Mode) {
    let mut world = World::new(mode);
    let y = world.poses[0].pos.y;
    // Half of them fly along x and the others along z, on lines spread over the whole world.
    let end = |player: usize, far: bool| {
        let line = (player / 2) as f64 + 0.5;
        let side = MARGIN + line * (WORLD - 2.0 * MARGIN) / f64::from(PLAYERS / 2);
        let along = if far { WORLD - MARGIN } else { MARGIN };
        if player.is_multiple_of(2) {
            DVec3::new(along, y, side)
        } else {
            DVec3::new(side, y, along)
        }
    };
    let starts: Vec<DVec3> = (0..PLAYERS as usize).map(|i| end(i, false)).collect();
    world.fly_to(&starts);
    let mut far = [true; PLAYERS as usize];
    let mut measured = Measured::default();
    for tick in 0..=FLIGHT_TICKS {
        let mut actions = Vec::new();
        for (player, far) in far.iter_mut().enumerate() {
            if world.poses[player].pos == end(player, *far) {
                *far = !*far;
            }
            actions.push((player, world.step(player, end(player, *far))));
            world.look_around(player, &mut actions);
        }
        // In the first tick everyone asks for their whole view, which no connection does.
        let mut first = Measured::default();
        let measured = if tick == 0 { &mut first } else { &mut measured };
        world.tick(actions, measured);
    }
    assert!(measured.handoffs > PLAYERS as usize);
    measured.print("flight", mode);
}

impl Measured {
    fn print(mut self, name: &str, mode: Mode) {
        let ticks = self.times.len();
        let mean = self.times.iter().sum::<Duration>() / ticks as u32;
        self.times.sort_unstable();
        self.drops.sort_unstable();
        let ms = |time: Duration| time.as_secs_f64() * 1e3;
        println!(
            "{name:22} {mode:?}: median {:.2} ms, 99% {:.2} ms, worst {:.2} ms; {:.0} chunks per tick, \
             {:.2} µs each; freeing them {:.2} ms; {} handoffs",
            ms(self.times[ticks / 2]),
            ms(self.times[ticks * 99 / 100]),
            ms(self.times[ticks - 1]),
            self.chunks as f64 / ticks as f64,
            ms(mean) * 1e3 * ticks as f64 / self.chunks as f64,
            ms(self.drops[ticks / 2]),
            self.handoffs,
        );
    }
}

fn main() {
    for mode in [Mode::Parallel, Mode::Sequential] {
        reload(mode, false);
        reload(mode, true);
        flight(mode);
    }
}
