use sw_core::{BlockPos, LayoutKind, ValidatedConfig};
use sw_islands::Mode;
use sw_world::BlockState;

use super::{GROUND, profile, small_world, start, tick};
use crate::cluster::{Cluster, Input};
use crate::flat;
use crate::player::{Action, PlayerId, Update};

const ALICE: PlayerId = PlayerId(1);

fn set(cluster: &mut Option<Cluster>, pos: BlockPos, state: BlockState) {
    let action = Action::SetBlock {
        pos,
        state,
        sequence: 0,
    };
    tick(cluster, vec![(ALICE, Input::Act(action))]);
}

/// Alice is there, and nothing has changed.
fn new_world(cfg: ValidatedConfig) -> Option<Cluster> {
    let mut cluster = Some(start(cfg, Mode::Sequential));
    tick(&mut cluster, vec![(ALICE, Input::Join(profile(ALICE)))]);
    cluster
}

fn beside_spawn(cluster: &Option<Cluster>, x: i32, z: i32) -> BlockPos {
    let spawn = cluster.as_ref().unwrap().spawn.pos;
    BlockPos::new(spawn.x as i32 + x, GROUND as i32, spawn.z as i32 + z)
}

#[test]
fn only_chunks_changed_since_the_last_time_are_returned() {
    let mut cluster = new_world(small_world(LayoutKind::Grid, 3));
    let (south, north) = (beside_spawn(&cluster, 2, 0), beside_spawn(&cluster, 2, -2));
    assert_ne!(south.chunk(), north.chunk());
    let take = |cluster: &mut Option<Cluster>, limit| -> Vec<_> {
        let taken = cluster.as_mut().unwrap().take_unsaved(limit);
        taken.into_iter().map(|chunk| chunk.pos).collect()
    };

    assert_eq!(take(&mut cluster, 9), []);
    set(&mut cluster, south, BlockState::AIR);
    assert_eq!(take(&mut cluster, 9), [], "nothing changed");

    set(&mut cluster, south, BlockState::STONE);
    set(&mut cluster, north, BlockState::STONE);
    let mut both = [take(&mut cluster, 1), take(&mut cluster, 1)].concat();
    both.sort_unstable();
    assert_eq!(both, [north.chunk(), south.chunk()]);
    assert_eq!(take(&mut cluster, 9), []);

    set(&mut cluster, south, BlockState::AIR);
    assert_eq!(take(&mut cluster, 9), [south.chunk()]);
}

#[test]
fn loaded_chunks_go_to_the_shards_that_own_them() {
    let cfg = small_world(LayoutKind::Grid, 3);
    let mut cluster = start(small_world(LayoutKind::Grid, 3), Mode::Sequential);
    let BlockPos { x, z, .. } = cluster.spawn_column;
    let y = GROUND as i32;
    // On the spawn, and on both sides of a border.
    let changed = [x, 127, 128].map(|x| BlockPos::new(x, y, z));
    cluster.load(changed.map(|pos| {
        let mut chunk = flat::chunk(pos.chunk(), &cfg);
        chunk.set(pos, BlockState::STONE);
        chunk
    }));
    for pos in changed {
        let owner = cfg.layout().shard_of(pos.chunk()).unwrap();
        for shard in &cluster.shards {
            let chunk = shard.chunks.get(pos.chunk());
            assert_eq!(chunk.is_some(), shard.id == owner);
        }
    }
    assert!(
        cluster.take_unsaved(9).is_empty(),
        "they are on disk already"
    );

    let mut cluster = Some(cluster);
    let joined = tick(&mut cluster, vec![(ALICE, Input::Join(profile(ALICE)))]);
    let Update::Joined { pose, .. } = joined.updates[0].1[0] else {
        panic!("{joined:?}");
    };
    assert_eq!(pose.pos.y, GROUND + 1.0, "on top of the block at the spawn");

    let border = changed[2];
    let watch = Input::Act(Action::Watch(border.chunk()));
    let shown = tick(&mut cluster, vec![(ALICE, watch)]);
    let [Update::Chunk(snapshot)] = &shown.updates[0].1[..] else {
        panic!("{shown:?}");
    };
    let local = border.local();
    let block = snapshot.sections[0].get(local.x, (y + 64) as u8, local.z);
    assert_eq!(block, BlockState::STONE);
}
