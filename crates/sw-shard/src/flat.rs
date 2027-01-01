//! The terrain before anyone changes it: flat grass, with a line of sand on both sides of every
//! shard border.

use sw_core::{BlockPos, CHUNK_SIZE, ChunkPos, Layout, LocalBlockPos, ValidatedConfig};
use sw_world::{BlockState, Chunk, DVec3};

use crate::movement::Pose;

const BORDER_MARKER: BlockState = BlockState::SAND;
const LAYERS: [BlockState; 4] = [
    BlockState::BEDROCK,
    BlockState::DIRT,
    BlockState::DIRT,
    BlockState::GRASS_BLOCK,
];
/// Close enough to a border for its marker to be in sight on joining.
const SPAWN_DISTANCE_TO_BORDER: i32 = 24;

/// Outside the world the chunk is empty.
pub fn chunk(pos: ChunkPos, cfg: &ValidatedConfig) -> Chunk {
    let mut chunk = Chunk::new_empty(pos, cfg);
    if !cfg.layout().world_rect().contains(pos) {
        return chunk;
    }
    for x in 0..CHUNK_SIZE as u8 {
        for z in 0..CHUNK_SIZE as u8 {
            let column = |y| BlockPos::from_chunk_local(pos, LocalBlockPos { x, y, z });
            for (y, state) in (cfg.world.min_y..).zip(LAYERS) {
                chunk.set(column(y), state);
            }
            let surface = column(cfg.world.min_y + LAYERS.len() as i32 - 1);
            if touches_border(surface, cfg.layout()) {
                chunk.set(surface, BORDER_MARKER);
            }
        }
    }
    chunk
}

/// The middle of the world, moved next to the western border of the shard there.
pub fn spawn_column(layout: &Layout) -> BlockPos {
    let world = layout.world_rect();
    let middle = ChunkPos::new(world.x1 / 2, world.z1 / 2);
    let x = match layout.shard_of(middle).map(|shard| layout.rect(shard).x0) {
        Some(border) if border > world.x0 => border * CHUNK_SIZE + SPAWN_DISTANCE_TO_BORDER,
        _ => middle.min_block_x(),
    };
    BlockPos::new(x, 0, middle.min_block_z())
}

/// Standing on top of `column`, which is in `chunk`, and facing west, towards the border.
pub fn spawn_pose(chunk: &Chunk, column: BlockPos) -> Pose {
    let local = column.local();
    Pose {
        pos: DVec3::new(
            f64::from(column.x) + 0.5,
            f64::from(chunk.height_at(local.x, local.z)),
            f64::from(column.z) + 0.5,
        ),
        yaw: 90.0,
        pitch: 0.0,
        on_ground: true,
    }
}

fn touches_border(pos: BlockPos, layout: &Layout) -> bool {
    let owner = layout.shard_of(pos.chunk());
    [(-1, 0), (1, 0), (0, -1), (0, 1)]
        .into_iter()
        .filter_map(|(dx, dz)| {
            layout.shard_of(BlockPos::new(pos.x + dx, pos.y, pos.z + dz).chunk())
        })
        .any(|neighbor| Some(neighbor) != owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::Config;

    fn config() -> ValidatedConfig {
        Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap()
    }

    fn surface(cfg: &ValidatedConfig, x: i32, z: i32) -> BlockState {
        let pos = BlockPos::new(x, cfg.world.min_y + 3, z);
        chunk(pos.chunk(), cfg).get(pos)
    }

    #[test]
    fn marks_both_sides_of_a_border_and_nothing_else() {
        let cfg = config();
        // The default layout is a grid of 96-chunk shards, so there is a border at x = 1536.
        assert_eq!(surface(&cfg, 1534, 100), BlockState::GRASS_BLOCK);
        assert_eq!(surface(&cfg, 1535, 100), BORDER_MARKER);
        assert_eq!(surface(&cfg, 1536, 100), BORDER_MARKER);
        assert_eq!(surface(&cfg, 1537, 100), BlockState::GRASS_BLOCK);
        assert_eq!(surface(&cfg, 100, 1536), BORDER_MARKER);
        // The edge of the world is not a shard border.
        assert_eq!(surface(&cfg, 0, 100), BlockState::GRASS_BLOCK);
    }

    #[test]
    fn chunks_outside_the_world_are_empty() {
        let cfg = config();
        assert_eq!(surface(&cfg, -1, 100), BlockState::AIR);
        assert_eq!(surface(&cfg, cfg.world.size_blocks, 100), BlockState::AIR);
    }

    #[test]
    fn spawn_stands_on_grass_near_a_border() {
        let cfg = config();
        let column = spawn_column(cfg.layout());
        let pose = spawn_pose(&chunk(column.chunk(), &cfg), column);
        assert_eq!(pose.pos, DVec3::new(1560.5, -60.0, 2304.5));
    }
}
