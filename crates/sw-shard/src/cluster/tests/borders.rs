//! Single situations at a border, step by step.

use std::collections::BTreeSet;

use sw_core::{BlockPos, ChunkPos, ChunkRect, LayoutKind, ShardId, Tick};
use sw_islands::Mode;
use sw_world::{BlockState, DVec3};

use super::{COOLDOWN, GROUND, SIDE, VIEW_DISTANCE, profile, small_world, start, tick};
use crate::cluster::{Cluster, ClusterError, Handoff, Input, Place};
use crate::movement::Pose;
use crate::player::{Action, PlayerId, Update, view_radius};

const ALICE: PlayerId = PlayerId(1);
const BOB: PlayerId = PlayerId(2);
const Z: f64 = 192.5;
const WEST: ShardId = ShardId(3);
const MIDDLE: ShardId = ShardId(4);

struct World {
    cluster: Option<Cluster>,
}

impl World {
    /// Alice and Bob join, which puts them in the middle shard.
    fn new() -> Self {
        let cluster = start(small_world(LayoutKind::Grid, 3), Mode::Parallel);
        let mut world = Self {
            cluster: Some(cluster),
        };
        for id in [ALICE, BOB] {
            world.tick(vec![(id, Input::Join(profile(id)))]);
        }
        world
    }

    fn tick(&mut self, inputs: Vec<(PlayerId, Input)>) -> crate::cluster::TickReport {
        tick(&mut self.cluster, inputs)
    }

    fn cluster(&self) -> &Cluster {
        self.cluster.as_ref().unwrap()
    }

    fn place_of(&self, id: PlayerId) -> Place {
        let whereabouts = self.cluster().whereabouts();
        whereabouts
            .iter()
            .find(|(other, _)| *other == id)
            .unwrap()
            .1
    }

    /// Walks there from wherever the player is, and waits until the cooldown is over.
    fn walk(&mut self, id: PlayerId, x: f64) {
        let key = id.key();
        let shards = &self.cluster().shards;
        let here = shards.iter().find_map(|shard| shard.players.get(key));
        let mut at = here.expect("not in transit").pose.pos.x;
        while at != x {
            at += (x - at).clamp(-4.0, 4.0);
            self.tick(vec![go(id, at)]);
        }
        for _ in 0..=COOLDOWN {
            self.tick(Vec::new());
        }
    }
}

fn pose(x: f64, y: f64, z: f64) -> Pose {
    Pose {
        pos: DVec3::new(x, y, z),
        yaw: 90.0,
        pitch: 0.0,
        on_ground: true,
    }
}

fn act(id: PlayerId, action: Action) -> (PlayerId, Input) {
    (id, Input::Act(action))
}

fn moving(x: f64, y: f64, corrections: u32) -> Action {
    Action::Move {
        pose: pose(x, y, Z),
        corrections,
    }
}

fn go(id: PlayerId, x: f64) -> (PlayerId, Input) {
    act(id, moving(x, GROUND, 0))
}

fn set(id: PlayerId, x: i32, y: i32, state: BlockState, sequence: u32) -> (PlayerId, Input) {
    let pos = BlockPos::new(x, y, Z as i32);
    act(
        id,
        Action::SetBlock {
            pos,
            state,
            sequence,
        },
    )
}

/// Everything told to `id`, apart from which shard they are in.
fn told(report: crate::cluster::TickReport, id: PlayerId) -> Vec<Update> {
    let updates = report.updates.into_iter();
    updates
        .filter(|(to, update)| *to == id && !matches!(update, Update::Shard(_)))
        .map(|(_, update)| update)
        .collect()
}

#[test]
fn a_player_changes_shard_8_blocks_past_the_border_and_loses_nothing() {
    let mut world = World::new();
    world.tick(vec![act(ALICE, Action::Watch(ChunkPos::new(9, 12)))]);
    world.walk(ALICE, SIDE - 8.0);
    assert_eq!(world.place_of(ALICE), Place::Shard(MIDDLE));

    let report = world.tick(vec![go(ALICE, SIDE - 8.1)]);
    let handoff = Handoff {
        player: ALICE,
        from: MIDDLE,
        to: WEST,
        forced: false,
    };
    assert_eq!(report.handoffs, [handoff]);
    assert_eq!(world.place_of(ALICE), Place::InTransit);
    let now = world.cluster().now;

    // These arrive while Alice is between the shards.
    let report = world.tick(vec![
        go(ALICE, SIDE - 9.0),
        set(ALICE, 120, -61, BlockState::AIR, 1),
        set(ALICE, 120, -61, BlockState::STONE, 2),
    ]);
    assert_eq!(world.place_of(ALICE), Place::Shard(WEST));
    assert!(report.updates.contains(&(ALICE, Update::Shard(WEST))));
    assert_eq!(
        told(report, ALICE),
        [1, 2].map(|sequence| Update::BlockRequestDone { sequence })
    );
    let west = &world.cluster().shards[WEST.index()];
    let alice = west.players.get(ALICE.key()).unwrap();
    assert_eq!(alice.pose.pos.x, SIDE - 9.0);
    assert_eq!(alice.last_transfer, Some(now));
    assert!(alice.watched.contains(&ChunkPos::new(9, 12)));
    let changed = west.chunks.get(ChunkPos::new(7, 12)).unwrap();
    assert_eq!(
        changed.get(BlockPos::new(120, -61, Z as i32)),
        BlockState::STONE
    );
}

#[test]
fn falling_out_of_the_world_ends_at_the_spawn_in_its_shard() {
    let mut world = World::new();
    world.walk(ALICE, SIDE - 20.0);
    assert_eq!(world.place_of(ALICE), Place::Shard(WEST));
    let mut y = GROUND;
    while y > -128.0 {
        y -= 4.0;
        world.tick(vec![act(ALICE, moving(SIDE - 20.0, y, 0))]);
    }
    let report = world.tick(vec![act(ALICE, moving(SIDE - 20.0, -130.0, 0))]);
    assert_eq!(report.handoffs.len(), 1);
    assert_eq!(
        (report.handoffs[0].to, report.handoffs[0].forced),
        (MIDDLE, true)
    );
    let spawn = world.cluster().spawn;
    assert_eq!(told(report, ALICE), [Update::Corrected(spawn)]);
}

#[test]
fn leaving_the_world_is_refused() {
    let mut world = World::new();
    world.walk(ALICE, 1.0);
    for (corrections, x) in (0..).zip([-0.5, -9.0, f64::NEG_INFINITY, f64::NAN]) {
        let report = world.tick(vec![act(ALICE, moving(x, GROUND, corrections))]);
        assert!(report.handoffs.is_empty());
        let stays = Update::Corrected(pose(1.0, GROUND, Z));
        assert_eq!(told(report, ALICE), [stays]);
    }
    assert_eq!(world.place_of(ALICE), Place::Shard(WEST));
}

#[test]
fn of_two_players_who_want_the_same_block_the_first_input_wins() {
    // Alice stands in the west, Bob in the middle, and the block is in the west.
    let mut world = World::new();
    world.walk(ALICE, SIDE - 9.0);
    world.walk(BOB, SIDE + 1.5);
    for id in [ALICE, BOB] {
        world.tick(vec![act(id, Action::Watch(ChunkPos::new(7, 12)))]);
    }
    let pos = BlockPos::new(SIDE as i32 - 4, GROUND as i32, Z as i32);
    for (first, second) in [(ALICE, BOB), (BOB, ALICE)] {
        let wish = |id| {
            let state = if id == ALICE {
                BlockState::STONE
            } else {
                BlockState::SAND
            };
            (state, set(id, pos.x, pos.y, state, 7))
        };
        let ((state, one), (_, two)) = (wish(first), wish(second));
        let report = world.tick(vec![one, two]);
        let expected = [
            Update::BlockChanged { pos, state },
            Update::BlockRequestDone { sequence: 7 },
        ];
        let (for_alice, for_bob): (Vec<_>, Vec<_>) =
            report.updates.into_iter().partition(|(id, _)| *id == ALICE);
        for updates in [for_alice, for_bob] {
            let updates: Vec<_> = updates.into_iter().map(|(_, update)| update).collect();
            assert_eq!(updates, expected);
        }
        world.tick(vec![set(ALICE, pos.x, pos.y, BlockState::AIR, 8)]);
    }
}

#[test]
fn blocks_are_not_placed_in_a_player_of_another_shard() {
    let mut world = World::new();
    world.walk(ALICE, SIDE - 9.0);
    world.walk(BOB, SIDE - 4.5);
    assert_eq!(world.place_of(ALICE), Place::Shard(WEST));
    assert_eq!(world.place_of(BOB), Place::Shard(MIDDLE));
    let feet = SIDE as i32 - 5;
    let blocks = |world: &World| world.cluster().shards[WEST.index()].chunks.len();

    world.tick(vec![set(ALICE, feet, GROUND as i32, BlockState::STONE, 1)]);
    assert_eq!(blocks(&world), 0, "Bob is there, and nothing changed");
    // Moves come before block changes, also those sent later in the same tick.
    world.tick(vec![
        set(ALICE, feet - 1, GROUND as i32, BlockState::STONE, 2),
        go(BOB, SIDE - 5.5),
    ]);
    assert_eq!(blocks(&world), 0, "Bob went there");
    world.tick(vec![set(
        ALICE,
        feet + 1,
        GROUND as i32,
        BlockState::STONE,
        3,
    )]);
    assert_eq!(blocks(&world), 1, "Bob has left");
}

#[test]
fn a_rejoining_person_vanishes_before_they_appear() {
    let mut world = World::new();
    world.tick(vec![act(ALICE, Action::Watch(ChunkPos::new(9, 12)))]);
    let again = PlayerId(3);
    let report = world.tick(vec![
        (BOB, Input::Leave),
        (again, Input::Join(profile(BOB))),
        act(BOB, Action::Unwatch(ChunkPos::new(9, 12))),
    ]);
    assert!(matches!(
        told(report, ALICE)[..],
        [
            Update::PlayerVanished { id: BOB, .. },
            Update::PlayerAppeared { id, .. },
        ] if id == again
    ));
}

#[test]
fn a_panic_in_an_island_stops_the_cluster() {
    let mut world = World::new();
    let cluster = world.cluster.take().unwrap();
    let no_such_block = BlockState(BlockState::COUNT);
    let failed = cluster
        .tick(vec![set(ALICE, 150, GROUND as i32, no_such_block, 1)])
        .err()
        .expect("the island panics");
    assert_eq!((failed.shard, failed.tick), (MIDDLE, Tick(3)));
}

#[test]
fn rejects_256_shards() {
    let mut cfg = small_world(LayoutKind::Grid, 3).cfg;
    (cfg.shard.grid_w, cfg.shard.grid_h) = (16, 16);
    cfg.world.size_blocks = 16 * SIDE as i32;
    let cluster = Cluster::new(cfg.validate().unwrap(), Mode::Parallel);
    assert_eq!(cluster.err(), Some(ClusterError::TooManyShards(256)));
}

fn view_around(x: f64, radius: i32) -> ChunkRect {
    let ChunkPos { x, z } = ChunkPos::containing(x, Z);
    ChunkRect::new(x, z, x + 1, z + 1).expand(radius)
}

/// The client claims to run far into the east, and asks for what it would see there.
#[test]
fn claiming_to_be_far_away_shows_nothing_from_there() {
    const CLAIMED_MOVES: i32 = 25;
    let mut world = World::new();
    world.walk(BOB, 340.0);
    let start = world.cluster().spawn.pos.x;
    // 80 blocks are allowed at once.
    let reached = start + 80.0;
    let mut inputs = Vec::new();
    for i in 1..=CLAIMED_MOVES {
        let x = start + 8.0 * f64::from(i);
        inputs.push(go(ALICE, x));
        let view = view_around(x, view_radius(VIEW_DISTANCE));
        inputs.extend(view.iter().map(|chunk| act(ALICE, Action::Watch(chunk))));
    }
    let asked = inputs.len() - CLAIMED_MOVES as usize;
    let limit = view_around(reached, view_radius(VIEW_DISTANCE) + 1);

    let (mut answers, mut refusals, mut corrections) = (0, 0, 0);
    let mut reports = vec![world.tick(inputs)];
    // Bob moves, and these come from before the correction too.
    reports.push(world.tick(vec![go(BOB, 339.0), go(ALICE, 340.0)]));
    reports.push(world.tick(vec![act(
        ALICE,
        Action::Watch(ChunkPos::containing(340.0, Z)),
    )]));
    for update in reports.into_iter().flat_map(|report| told(report, ALICE)) {
        match update {
            Update::Chunk(chunk) => {
                assert!(chunk.pos.x < limit.x1, "{:?}", chunk.pos);
                answers += 1;
            }
            Update::ChunkRefused(_) => refusals += 1,
            Update::Corrected(at) => {
                assert_eq!(at.pos.x, reached);
                corrections += 1;
            }
            Update::PlayerAppeared { .. } | Update::PlayerMoved { .. } => {
                panic!("Bob is out of sight: {update:?}")
            }
            _ => {}
        }
    }
    assert_eq!(
        answers + refusals,
        asked + 1,
        "every request has one answer"
    );
    assert!(refusals > 0);
    assert_eq!(corrections, 1);
    let alice = world
        .cluster()
        .shards
        .iter()
        .find_map(|s| s.players.get(ALICE.key()));
    let watched = &alice.unwrap().watched;
    assert!(watched.iter().all(|&chunk| limit.contains(chunk)));
}

/// At the highest allowed speed, over two borders, with requests sent right after each move.
#[test]
fn an_honest_client_is_never_refused_a_chunk() {
    let mut world = World::new();
    let mut watched: BTreeSet<ChunkPos> = BTreeSet::new();
    let (mut x, mut handoffs) = (world.cluster().spawn.pos.x, 0);
    for speed in [-4.0, 4.0] {
        for _ in 0..36 {
            x += speed;
            let view = view_around(x, view_radius(VIEW_DISTANCE));
            let mut inputs = vec![go(ALICE, x)];
            let dropped = watched.iter().filter(|&&chunk| !view.contains(chunk));
            inputs.extend(dropped.map(|&chunk| act(ALICE, Action::Unwatch(chunk))));
            let missing: Vec<_> = view
                .iter()
                .filter(|chunk| !watched.contains(chunk))
                .collect();
            inputs.extend(
                missing
                    .iter()
                    .map(|&chunk| act(ALICE, Action::Watch(chunk))),
            );
            watched = view.iter().collect();

            let report = world.tick(inputs);
            handoffs += report.handoffs.len();
            let chunks: Vec<ChunkPos> = told(report, ALICE)
                .into_iter()
                .filter_map(|update| match update {
                    Update::Chunk(chunk) => Some(chunk.pos),
                    Update::ChunkRefused(_) | Update::Corrected(_) => panic!("{update:?}"),
                    _ => None,
                })
                .collect();
            assert_eq!(chunks, missing);
            let cluster = world.cluster();
            let owned = cluster
                .shards
                .iter()
                .find_map(|s| s.players.get(ALICE.key()));
            let moving = cluster
                .in_transit
                .first()
                .map(|transfer| &transfer.group[0].1);
            assert_eq!(owned.or(moving).unwrap().watched, watched);
        }
    }
    assert_eq!(handoffs, 2);
}
