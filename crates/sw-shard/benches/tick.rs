//! Tick times with players around one border, against the 50 ms a tick may take.
//!
//! Every player sprints back and forth over the border, sees 10 chunks far, and changes a block
//! every 5 ticks. Percentiles matter more here than means, so this does not use criterion.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use sw_core::{BlockPos, ChunkPos, ChunkRect, Config};
use sw_shard::{Action, Cluster, Input, Mode, PlayerId, Pose, Profile, Update};
use sw_world::{BlockState, DVec3};
use uuid::Uuid;

const BORDER: f64 = 1536.0;
const SPRINT: f64 = 0.28;
const TURN_AFTER: f64 = 20.0;
const VIEW: i32 = 11;
/// What a connection asks for at once.
const CHUNKS_PER_TICK: usize = 20;
const LOADING_TICKS: usize = 40;
const TICKS: usize = 4000;

struct Walker {
    id: PlayerId,
    pose: Pose,
    speed: f64,
    watched: BTreeSet<ChunkPos>,
}

impl Walker {
    fn act(&mut self, tick: usize) -> Vec<Action> {
        if (self.pose.pos.x - BORDER) * self.speed.signum() > TURN_AFTER {
            self.speed = -self.speed;
        }
        self.pose.pos.x += self.speed;
        let mut actions = vec![Action::Move {
            pose: self.pose,
            corrections: 0,
        }];

        let ChunkPos { x, z } = self.pose.chunk();
        let view = ChunkRect::new(x, z, x + 1, z + 1).expand(VIEW);
        self.watched.retain(|&chunk| {
            let stays = view.contains(chunk);
            if !stays {
                actions.push(Action::Unwatch(chunk));
            }
            stays
        });
        let missing: Vec<_> = view.iter().filter(|c| !self.watched.contains(c)).collect();
        for chunk in missing.into_iter().take(CHUNKS_PER_TICK) {
            self.watched.insert(chunk);
            actions.push(Action::Watch(chunk));
        }
        if (tick + self.id.0 as usize).is_multiple_of(5) {
            let DVec3 { x, y, z } = self.pose.pos;
            actions.push(Action::SetBlock {
                pos: BlockPos::containing(x + 3.0, y, z),
                state: if tick.is_multiple_of(2) {
                    BlockState::AIR
                } else {
                    BlockState::STONE
                },
                sequence: tick as u32,
            });
        }
        actions
    }
}

fn measure(players: u32, mode: Mode) {
    let toml = include_str!("../../../config/default.toml");
    let cfg = Config::from_toml_str(toml).unwrap().validate().unwrap();
    let joins = (1..=players).map(|id| {
        let profile = Profile {
            uuid: Uuid::from_u128(id.into()),
            name: format!("Player{id}"),
        };
        (PlayerId(id), Input::Join(profile))
    });
    let (mut cluster, report) = Cluster::new(cfg, mode).unwrap().tick(joins).unwrap();
    let mut walkers: Vec<Walker> = report
        .updates
        .iter()
        .filter_map(|(id, updates)| match &updates[0] {
            Update::Joined { pose, .. } => Some(Walker {
                id: *id,
                pose: *pose,
                speed: if id.0.is_multiple_of(2) {
                    SPRINT
                } else {
                    -SPRINT
                },
                watched: BTreeSet::new(),
            }),
            _ => None,
        })
        .collect();

    let (mut times, mut handoffs) = (Vec::new(), 0);
    for tick in 0..LOADING_TICKS + TICKS {
        let inputs: Vec<_> = walkers
            .iter_mut()
            .flat_map(|walker| {
                let id = walker.id;
                let actions = walker.act(tick).into_iter();
                actions.map(move |action| (id, Input::Act(action)))
            })
            .collect();
        let start = Instant::now();
        let (next, report) = cluster.tick(inputs).unwrap();
        times.push(start.elapsed());
        cluster = next;
        handoffs += report.handoffs.len();
    }
    let (loading, walking) = times.split_at_mut(LOADING_TICKS);
    let loading = loading.iter().max().unwrap();
    walking.sort_unstable();
    let ms = |time: Duration| time.as_secs_f64() * 1e3;
    println!(
        "{players:2} players, {mode:?}: median {:.3} ms, 99% {:.3} ms, max {:.3} ms, \
         max while all load {:.3} ms, {handoffs} handoffs",
        ms(walking[TICKS / 2]),
        ms(walking[TICKS * 99 / 100]),
        ms(walking[TICKS - 1]),
        ms(*loading),
    );
}

fn main() {
    for mode in [Mode::Parallel, Mode::Sequential] {
        for players in [1, 10, 50] {
            measure(players, mode);
        }
    }
}
