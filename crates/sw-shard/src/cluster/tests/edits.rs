//! How block requests become updates, and how few of those one player can cause.

use sw_core::{BlockPos, LayoutKind};
use sw_islands::Mode;
use sw_world::BlockState;

use super::{GROUND, profile, small_world, start, tick};
use crate::cluster::{Cluster, Input};
use crate::player::{Action, PlayerId, Update};
use crate::shard::MAX_EDITS_PER_TICK;

const ALICE: PlayerId = PlayerId(1);
const BOB: PlayerId = PlayerId(2);

/// Alice changes blocks, and Bob watches.
struct World(Option<Cluster>);

impl World {
    fn new() -> Self {
        let mut world = Self(Some(start(
            small_world(LayoutKind::Grid, 3),
            Mode::Sequential,
        )));
        let chunk = world.beside_spawn(0, 0).chunk();
        tick(
            &mut world.0,
            [ALICE, BOB]
                .into_iter()
                .flat_map(|id| {
                    let watch = Input::Act(Action::Watch(chunk));
                    [(id, Input::Join(profile(id))), (id, watch)]
                })
                .collect(),
        );
        world
    }

    fn beside_spawn(&self, x: i32, z: i32) -> BlockPos {
        let spawn = self.0.as_ref().unwrap().spawn.pos;
        BlockPos::new(spawn.x as i32 + 2 + x, GROUND as i32, spawn.z as i32 + z)
    }

    /// Requests the changes in one tick, checks that each is answered, and returns what else Alice
    /// and Bob are told.
    fn change(&mut self, edits: &[(BlockPos, BlockState)]) -> [Vec<(BlockPos, BlockState)>; 2] {
        let inputs = edits.iter().zip(0..).map(|(&(pos, state), sequence)| {
            let action = Action::SetBlock {
                pos,
                state,
                sequence,
            };
            (ALICE, Input::Act(action))
        });
        let mut updates = tick(&mut self.0, inputs.collect()).updates;
        [ALICE, BOB].map(|id| {
            let own = updates.iter().position(|(to, _)| *to == id);
            let mut told = own.map_or(Vec::new(), |i| updates.swap_remove(i).1);
            if id == ALICE {
                let answers = told.split_off(told.len() - edits.len());
                let expected =
                    (0..edits.len() as u32).map(|sequence| Update::BlockRequestDone { sequence });
                assert!(answers.into_iter().eq(expected));
            }
            told.into_iter()
                .map(|update| match update {
                    Update::BlockChanged { pos, state } => (pos, state),
                    other => panic!("{other:?}"),
                })
                .collect()
        })
    }
}

#[test]
fn edits_that_change_nothing_are_only_answered() {
    let mut world = World::new();
    let air = world.beside_spawn(0, 0);
    let nothing = [Vec::new(), Vec::new()];
    assert_eq!(world.change(&[(air, BlockState::AIR)]), nothing);
    // Unlike stone, fire can be placed where fire is.
    let fire = [(air, BlockState::FIRE)];
    assert_eq!(world.change(&fire), [fire, fire]);
    assert_eq!(world.change(&fire), nothing);
}

#[test]
fn a_block_that_changes_often_in_a_tick_is_told_once() {
    let mut world = World::new();
    let (flipped, other) = (world.beside_spawn(0, 0), world.beside_spawn(1, 0));
    let (stone, air) = (BlockState::STONE, BlockState::AIR);
    let told = world.change(&[
        (flipped, stone),
        (flipped, air),
        (other, stone),
        (flipped, stone),
    ]);
    let expected = vec![(other, stone), (flipped, stone)];
    assert_eq!(told, [expected.clone(), expected]);
}

#[test]
fn edits_beyond_the_limit_are_refused_until_the_next_tick() {
    let mut world = World::new();
    // Three layers of four by five blocks.
    let wall: Vec<_> = (0..=MAX_EDITS_PER_TICK as i32)
        .map(|i| {
            let mut pos = world.beside_spawn(i % 4, i / 4 % 5);
            pos.y += i / 20;
            (pos, BlockState::STONE)
        })
        .collect();
    let (allowed, beyond) = wall.split_at(MAX_EDITS_PER_TICK);
    assert_eq!(world.change(&wall), [allowed, allowed]);
    assert_eq!(world.change(beyond), [beyond, beyond]);
}
