use serde::Deserialize;
use sw_core::{ConfigError, ValidatedConfig};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldgenConfig {
    pub sea_level: i32,
    pub base_height: i32,
    pub height_amplitude: f64,
    pub height_scale: f64,
    pub height_octaves: u32,
    pub mountain_scale: f64,
    pub mountain_amplitude: f64,
    pub cave_scale: f64,
    pub cave_octaves: u32,
    pub cave_threshold: f64,
    pub cave_min_y: i32,
    pub biome_scale: f64,
    pub stone_variant_scale: f64,
    pub stone_variant_threshold: f64,
    pub dirt_depth: i32,
    pub trees_per_chunk_forest: u32,
    pub trees_per_chunk_plains: u32,
    pub tree_min_height: u32,
    pub tree_max_height: u32,
    pub zstd_level: i32,
    pub ore_coal: [i32; 4],
    pub ore_iron: [i32; 4],
    pub ore_gold: [i32; 4],
    pub ore_diamond: [i32; 4],
}

impl WorldgenConfig {
    pub fn from_config(cfg: &ValidatedConfig) -> Result<Self, ConfigError> {
        cfg.ext_section("worldgen")?
            .ok_or_else(|| ConfigError::Schema("missing [worldgen] section".into()))
    }

    pub fn ores(&self) -> [([i32; 4], sw_world::BlockState); 4] {
        use sw_world::BlockState;
        [
            (self.ore_coal, BlockState::COAL_ORE),
            (self.ore_iron, BlockState::IRON_ORE),
            (self.ore_gold, BlockState::GOLD_ORE),
            (self.ore_diamond, BlockState::DIAMOND_ORE),
        ]
    }
}
