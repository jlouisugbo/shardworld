mod borders;
mod edits;
mod saving;
mod scripted;

use sw_core::{Config, LayoutKind, ValidatedConfig};
use sw_islands::Mode;
use sw_world::hash_chunk;
use uuid::Uuid;

use crate::cluster::{Cluster, Input, TickReport};
use crate::player::{PlayerId, Profile};

const DEFAULT: &str = include_str!("../../../../../config/default.toml");
/// Blocks along the side of a shard in `small_world`.
const SIDE: f64 = 128.0;
const GROUND: f64 = -60.0;
const VIEW_DISTANCE: u8 = 2;
const COOLDOWN: u64 = 10;

/// Three by three shards of 8 chunks, or the same world as a single shard. The spawn is at
/// x = 152, z = 192, 24 blocks east of a border.
fn small_world(layout: LayoutKind, grid: i32) -> ValidatedConfig {
    let mut cfg = Config::from_toml_str(DEFAULT).unwrap();
    cfg.world.size_blocks = 3 * SIDE as i32;
    cfg.world.region_size_chunks = 4;
    cfg.world.height_blocks = 32;
    cfg.world.view_distance_chunks = VIEW_DISTANCE.into();
    cfg.shard.layout = layout;
    cfg.shard.grid_w = grid;
    cfg.shard.grid_h = grid;
    cfg.shard.size_chunks = 24 / grid;
    cfg.seams.handoff_cooldown_ticks = COOLDOWN;
    cfg.validate().unwrap()
}

fn start(cfg: ValidatedConfig, mode: Mode) -> Cluster {
    Cluster::new(cfg, mode).unwrap()
}

fn tick(cluster: &mut Option<Cluster>, inputs: Vec<(PlayerId, Input)>) -> TickReport {
    let (next, report) = cluster.take().unwrap().tick(inputs).unwrap();
    *cluster = Some(next);
    report
}

fn profile(id: PlayerId) -> Profile {
    Profile {
        uuid: Uuid::from_u128(id.0.into()),
        name: format!("Player{}", id.0),
    }
}

/// Compares everything that lasts from one tick to the next.
fn assert_same_state(a: &Cluster, b: &Cluster) {
    assert_eq!(a.in_transit, b.in_transit);
    assert_eq!(a.homes, b.homes);
    assert_eq!(a.spawn, b.spawn);
    for (a, b) in a.shards.iter().zip(&b.shards) {
        assert_eq!(a.players.ids(), b.players.ids());
        for id in a.players.ids() {
            assert_eq!(a.players.get(id), b.players.get(id));
        }
        assert!(a.chunks.positions().eq(b.chunks.positions()));
        for pos in a.chunks.positions() {
            let hash = |chunks: &sw_islands::ChunkMap<Box<_>>| hash_chunk(chunks.get(pos).unwrap());
            assert_eq!(hash(&a.chunks), hash(&b.chunks), "{pos:?}");
        }
    }
}
