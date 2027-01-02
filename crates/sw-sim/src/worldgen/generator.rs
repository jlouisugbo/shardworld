use rand_core::RngCore;
use sw_core::{
    BlockPos, CHUNK_SIZE, ChunkPos, StreamKind, Tick, ValidatedConfig, rng, stream_seed,
};
use sw_weather::{OpenSimplex2, fbm2, fbm3};
use sw_world::{BlockState, Chunk};

use super::config::WorldgenConfig;
use super::extras::WorldgenExtras;

const FIELD_HEIGHT: u64 = 1;
const FIELD_MOUNTAIN: u64 = 2;
const FIELD_CAVE: u64 = 3;
const FIELD_TEMPERATURE: u64 = 4;
const FIELD_HUMIDITY: u64 = 5;
const FIELD_STONE_VARIANT: u64 = 6;
const FEATURE_XOR: u64 = 0x7EE5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Biome {
    Snowy,
    Desert,
    Forest,
    Plains,
    Beach,
}

pub struct Fields {
    height: OpenSimplex2,
    mountain: OpenSimplex2,
    cave: OpenSimplex2,
    temperature: OpenSimplex2,
    humidity: OpenSimplex2,
    stone_variant: OpenSimplex2,
}

pub struct Generator<'a> {
    cfg: &'a ValidatedConfig,
    wg: WorldgenConfig,
    _extras: WorldgenExtras,
    fields: Fields,
    seed: u64,
}

impl<'a> Generator<'a> {
    pub fn new(cfg: &'a ValidatedConfig, wg: WorldgenConfig, extras: WorldgenExtras) -> Self {
        let seed = cfg.run.seed;
        let fields = Fields {
            height: OpenSimplex2::new(stream_seed(
                seed,
                Tick(0),
                StreamKind::WorldGen,
                FIELD_HEIGHT,
            )),
            mountain: OpenSimplex2::new(stream_seed(
                seed,
                Tick(0),
                StreamKind::WorldGen,
                FIELD_MOUNTAIN,
            )),
            cave: OpenSimplex2::new(stream_seed(seed, Tick(0), StreamKind::WorldGen, FIELD_CAVE)),
            temperature: OpenSimplex2::new(stream_seed(
                seed,
                Tick(0),
                StreamKind::WorldGen,
                FIELD_TEMPERATURE,
            )),
            humidity: OpenSimplex2::new(stream_seed(
                seed,
                Tick(0),
                StreamKind::WorldGen,
                FIELD_HUMIDITY,
            )),
            stone_variant: OpenSimplex2::new(stream_seed(
                seed,
                Tick(0),
                StreamKind::WorldGen,
                FIELD_STONE_VARIANT,
            )),
        };
        Self {
            cfg,
            wg,
            _extras: extras,
            fields,
            seed,
        }
    }

    pub fn generate_chunk(&self, pos: ChunkPos) -> Chunk {
        let mut chunk = Chunk::new_empty(pos, self.cfg);
        let min_y = self.cfg.world.min_y;
        let max_y = self.cfg.derived.max_y;
        for lz in 0..16u8 {
            for lx in 0..16u8 {
                let wx = pos.min_block_x() + i32::from(lx);
                let wz = pos.min_block_z() + i32::from(lz);
                let (surface, biome) = self.column_surface(wx, wz);
                for y in min_y..max_y {
                    let state = self.column_block(wx, y, wz, surface, biome);
                    if !state.is_air() {
                        chunk.set(BlockPos::new(wx, y, wz), state);
                    }
                }
            }
        }
        self.place_ores(&mut chunk);
        self.place_features(&mut chunk);
        chunk
    }

    pub(crate) fn column_surface(&self, x: i32, z: i32) -> (i32, Biome) {
        let min_y = self.cfg.world.min_y;
        let max_y = self.cfg.derived.max_y;
        let h = self.wg.base_height as f64
            + fbm2(
                &self.fields.height,
                x as f64 / self.wg.height_scale,
                z as f64 / self.wg.height_scale,
                self.wg.height_octaves,
                2.0,
                0.5,
            ) * self.wg.height_amplitude
            + fbm2(
                &self.fields.mountain,
                x as f64 / self.wg.mountain_scale,
                z as f64 / self.wg.mountain_scale,
                3,
                2.0,
                0.5,
            )
            .max(0.0)
                * self.wg.mountain_amplitude;
        let mut surface = h.floor() as i32;
        surface = surface.clamp(min_y + 8, max_y - 16);
        (surface, self.biome_at(x, z, surface))
    }

    pub(crate) fn biome_at(&self, x: i32, z: i32, surface: i32) -> Biome {
        let t = self.fields.temperature.noise2(
            x as f64 / self.wg.biome_scale,
            z as f64 / self.wg.biome_scale,
        );
        let u = self.fields.humidity.noise2(
            x as f64 / self.wg.biome_scale,
            z as f64 / self.wg.biome_scale,
        );
        if surface <= self.wg.sea_level + 2 && t >= -0.4 {
            return Biome::Beach;
        }
        if t < -0.4 {
            Biome::Snowy
        } else if t > 0.4 && u < -0.2 {
            Biome::Desert
        } else if u > 0.2 {
            Biome::Forest
        } else {
            Biome::Plains
        }
    }

    pub(crate) fn column_block(
        &self,
        x: i32,
        y: i32,
        z: i32,
        surface: i32,
        biome: Biome,
    ) -> BlockState {
        let min_y = self.cfg.world.min_y;
        if y == min_y {
            return BlockState::BEDROCK;
        }
        if y <= min_y + 4 {
            let block_id = (x as u64)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(z as u64)
                .wrapping_add(y as u64);
            let mut rng = rng(self.seed, Tick(0), StreamKind::WorldGen, block_id);
            if rng.next_u64().is_multiple_of(2) {
                return BlockState::BEDROCK;
            }
        }
        if y > surface {
            if y <= self.wg.sea_level {
                return BlockState::water(0);
            }
            return BlockState::AIR;
        }
        if y == surface {
            return match biome {
                Biome::Desert | Biome::Beach => BlockState::SAND,
                Biome::Snowy => BlockState::GRASS_BLOCK,
                _ => BlockState::GRASS_BLOCK,
            };
        }
        if y == surface + 1 && biome == Biome::Snowy {
            return BlockState::SNOW_LAYER;
        }
        if y >= surface - self.wg.dirt_depth && y < surface {
            return match biome {
                Biome::Desert | Biome::Beach => BlockState::SAND,
                _ => BlockState::DIRT,
            };
        }
        if self.cave_at(x, y, z, surface) {
            return BlockState::AIR;
        }
        let mut stone = if y < 0 {
            BlockState::DEEPSLATE
        } else {
            BlockState::STONE
        };
        let variant = fbm3(
            &self.fields.stone_variant,
            x as f64 / self.wg.stone_variant_scale,
            y as f64 / self.wg.stone_variant_scale,
            z as f64 / self.wg.stone_variant_scale,
            3,
            2.0,
            0.5,
        );
        if variant > self.wg.stone_variant_threshold {
            let idx = ((variant + 1.0) * 1.5).floor() as i32 % 3;
            stone = match idx {
                0 => BlockState::GRANITE,
                1 => BlockState::DIORITE,
                _ => BlockState::ANDESITE,
            };
        }
        stone
    }

    fn cave_at(&self, x: i32, y: i32, z: i32, surface: i32) -> bool {
        y > self.wg.cave_min_y
            && y < surface - 4
            && fbm3(
                &self.fields.cave,
                x as f64 / self.wg.cave_scale,
                y as f64 / self.wg.cave_scale,
                z as f64 / self.wg.cave_scale,
                self.wg.cave_octaves,
                2.0,
                0.5,
            ) > self.wg.cave_threshold
    }

    fn place_ores(&self, chunk: &mut Chunk) {
        let mut rng = rng(
            self.seed,
            Tick(0),
            StreamKind::WorldGen,
            chunk.pos.stream_id(),
        );
        let min_y = self.cfg.world.min_y;
        let max_y = self.cfg.derived.max_y;
        for (spec, ore) in self.wg.ores() {
            let [count, y0, y1, size] = spec;
            for _ in 0..count {
                let lx = (rng.next_u32() % 16) as u8;
                let lz = (rng.next_u32() % 16) as u8;
                let y = y0 + (rng.next_u32() as i32 % i32::max(y1 - y0 + 1, 1));
                let mut x = chunk.pos.min_block_x() + i32::from(lx);
                let mut yb = y;
                let mut z = chunk.pos.min_block_z() + i32::from(lz);
                for _ in 0..size {
                    if x >= chunk.pos.min_block_x()
                        && x < chunk.pos.min_block_x() + CHUNK_SIZE
                        && z >= chunk.pos.min_block_z()
                        && z < chunk.pos.min_block_z() + CHUNK_SIZE
                        && yb >= min_y
                        && yb < max_y
                    {
                        let current = chunk.get(BlockPos::new(x, yb, z));
                        if matches!(
                            current,
                            BlockState::STONE
                                | BlockState::DEEPSLATE
                                | BlockState::GRANITE
                                | BlockState::DIORITE
                                | BlockState::ANDESITE
                        ) {
                            chunk.set(BlockPos::new(x, yb, z), ore);
                        }
                    }
                    match rng.next_u32() % 3 {
                        0 => x += 1,
                        1 => yb += 1,
                        _ => z += 1,
                    }
                }
            }
        }
    }

    fn place_features(&self, chunk: &mut Chunk) {
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let origin = ChunkPos::new(chunk.pos.x + dx, chunk.pos.z + dz);
                self.place_trees_from_origin(origin, chunk);
            }
        }
    }

    fn place_trees_from_origin(&self, origin: ChunkPos, chunk: &mut Chunk) {
        let cx = origin.min_block_x() + 8;
        let cz = origin.min_block_z() + 8;
        let (_surface, biome) = self.column_surface(cx, cz);
        let count = match biome {
            Biome::Forest => self.wg.trees_per_chunk_forest,
            Biome::Plains => self.wg.trees_per_chunk_plains,
            _ => 0,
        };
        if count == 0 {
            return;
        }
        let mut rng = rng(
            self.seed,
            Tick(0),
            StreamKind::WorldGen,
            origin.stream_id() ^ FEATURE_XOR,
        );
        for _ in 0..count {
            let lx = (rng.next_u32() % 16) as i32;
            let lz = (rng.next_u32() % 16) as i32;
            let wx = origin.min_block_x() + lx;
            let wz = origin.min_block_z() + lz;
            let (tree_surface, tree_biome) = self.column_surface(wx, wz);
            if tree_surface <= self.wg.sea_level {
                continue;
            }
            let ground = self.column_block(wx, tree_surface, wz, tree_surface, tree_biome);
            if !matches!(ground, BlockState::GRASS_BLOCK | BlockState::DIRT) {
                continue;
            }
            let height = self.wg.tree_min_height
                + (rng.next_u32() as u32 % (self.wg.tree_max_height - self.wg.tree_min_height + 1));
            self.place_tree(chunk, wx, tree_surface, wz, height);
        }
    }

    fn place_tree(&self, chunk: &mut Chunk, x: i32, surface: i32, z: i32, height: u32) {
        if chunk.pos != ChunkPos::containing(x as f64, z as f64) {
            let target = ChunkPos::containing(x as f64, z as f64);
            if target != chunk.pos {
                return;
            }
        }
        for dy in 0..height {
            let y = surface + 1 + dy as i32;
            if ChunkPos::containing(x as f64, z as f64) == chunk.pos {
                chunk.set(BlockPos::new(x, y, z), BlockState::OAK_LOG);
            }
        }
        let top = surface + height as i32;
        for dy in 0..2 {
            let y = top - dy;
            for dx in -2i32..=2 {
                for dz in -2i32..=2 {
                    if dx.abs() == 2 && dz.abs() == 2 {
                        continue;
                    }
                    let px = x + dx;
                    let pz = z + dz;
                    if ChunkPos::containing(px as f64, pz as f64) == chunk.pos {
                        chunk.set(BlockPos::new(px, y, pz), BlockState::OAK_LEAVES);
                    }
                }
            }
        }
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                let px = x + dx;
                let pz = z + dz;
                if ChunkPos::containing(px as f64, pz as f64) == chunk.pos {
                    chunk.set(BlockPos::new(px, top + 1, pz), BlockState::OAK_LEAVES);
                }
            }
        }
    }
}
