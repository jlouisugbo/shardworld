use std::ops::Deref;

use serde::Deserialize;
use thiserror::Error;

use crate::coords::CHUNK_SIZE;
use crate::ids::MAX_SHARDS;
use crate::layout::{Layout, LayoutError, LayoutKind};

const SECTION_HEIGHT: i32 = 16;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldConfig {
    pub tick_rate_tps: u32,
    pub min_y: i32,
    pub height_blocks: i32,
    pub size_blocks: i32,
    pub region_size_chunks: i32,
    pub view_distance_chunks: i32,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShardConfig {
    pub grid_w: i32,
    pub grid_h: i32,
    pub size_chunks: i32,
    pub layout: LayoutKind,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    pub max_entity_speed: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeamsConfig {
    pub hysteresis_blocks: f64,
    pub halo_width_chunks: i32,
    pub handoff_cooldown_ticks: u64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub world: WorldConfig,
    pub shard: ShardConfig,
    pub limits: LimitsConfig,
    pub seams: SeamsConfig,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Derived {
    pub sections_per_chunk: usize,
    pub max_y: i32,
    pub tick_budget_us: u64,
}

pub struct ValidatedConfig {
    pub cfg: Config,
    pub derived: Derived,
    layout: Layout,
}

impl Deref for ValidatedConfig {
    type Target = Config;

    fn deref(&self) -> &Self::Target {
        &self.cfg
    }
}

impl ValidatedConfig {
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("schema error: {0}")]
    Schema(#[from] toml::de::Error),
    #[error("not positive: {field} = {got}")]
    NotPositive { field: &'static str, got: f64 },
    #[error("min_y and height_blocks must be multiples of {SECTION_HEIGHT}")]
    HeightNotSectionAligned,
    #[error("size_blocks must be a multiple of {CHUNK_SIZE}")]
    WorldNotChunkAligned,
    #[error("shard.size_chunks must be a multiple of region_size_chunks")]
    ShardNotRegionAligned,
    #[error(
        "world size {world_chunks} chunks is not grid_w*size_chunks={gw} or grid_h*size_chunks={gh}"
    )]
    WorldNotMultipleOfShards { world_chunks: i32, gw: i32, gh: i32 },
    #[error(
        "halo_width_chunks = {halo_chunks} is less than hysteresis_blocks = {hysteresis}, so the \
         handoff cooldown would never hold"
    )]
    HaloTooSmall { halo_chunks: i32, hysteresis: f64 },
    #[error("brick offset must be > 0 for brick layout")]
    BrickOffsetZero,
    #[error("too many shards: {count} > {max}")]
    TooManyShards { count: u32, max: u32 },
    #[error(transparent)]
    Layout(#[from] LayoutError),
}

impl Config {
    pub fn from_toml_str(src: &str) -> Result<Config, ConfigError> {
        Ok(toml::from_str(src)?)
    }

    pub fn validate(self) -> Result<ValidatedConfig, ConfigError> {
        let Config {
            world,
            shard,
            limits,
            seams,
        } = &self;
        for (field, got) in [
            ("tick_rate_tps", world.tick_rate_tps.into()),
            ("height_blocks", world.height_blocks.into()),
            ("size_blocks", world.size_blocks.into()),
            ("region_size_chunks", world.region_size_chunks.into()),
            ("view_distance_chunks", world.view_distance_chunks.into()),
            ("grid_w", shard.grid_w.into()),
            ("grid_h", shard.grid_h.into()),
            ("size_chunks", shard.size_chunks.into()),
            ("max_entity_speed", limits.max_entity_speed),
            ("hysteresis_blocks", seams.hysteresis_blocks),
            ("halo_width_chunks", seams.halo_width_chunks.into()),
            (
                "handoff_cooldown_ticks",
                seams.handoff_cooldown_ticks as f64,
            ),
        ] {
            if got <= 0.0 || !got.is_finite() {
                return Err(ConfigError::NotPositive { field, got });
            }
        }

        if world.min_y.rem_euclid(SECTION_HEIGHT) != 0
            || world.height_blocks.rem_euclid(SECTION_HEIGHT) != 0
        {
            return Err(ConfigError::HeightNotSectionAligned);
        }
        if world.size_blocks.rem_euclid(CHUNK_SIZE) != 0 {
            return Err(ConfigError::WorldNotChunkAligned);
        }
        if shard.size_chunks.rem_euclid(world.region_size_chunks) != 0 {
            return Err(ConfigError::ShardNotRegionAligned);
        }
        let world_chunks = world.size_blocks / CHUNK_SIZE;
        let gw = shard.grid_w * shard.size_chunks;
        let gh = shard.grid_h * shard.size_chunks;
        if gw != world_chunks || gh != world_chunks {
            return Err(ConfigError::WorldNotMultipleOfShards {
                world_chunks,
                gw,
                gh,
            });
        }
        if f64::from(seams.halo_width_chunks) * f64::from(CHUNK_SIZE) < seams.hysteresis_blocks {
            return Err(ConfigError::HaloTooSmall {
                halo_chunks: seams.halo_width_chunks,
                hysteresis: seams.hysteresis_blocks,
            });
        }

        let (brick_offset, extra_shards) = match shard.layout {
            LayoutKind::Grid => (0, 0),
            LayoutKind::Brick => {
                let region = world.region_size_chunks;
                let offset = shard.size_chunks / 2 / region * region;
                if offset == 0 {
                    return Err(ConfigError::BrickOffsetZero);
                }
                (offset, shard.grid_h / 2)
            }
        };
        let count = (shard.grid_w * shard.grid_h + extra_shards) as u32;
        if count > MAX_SHARDS {
            return Err(ConfigError::TooManyShards {
                count,
                max: MAX_SHARDS,
            });
        }

        Ok(ValidatedConfig {
            derived: Derived {
                sections_per_chunk: (world.height_blocks / SECTION_HEIGHT) as usize,
                max_y: world.min_y + world.height_blocks,
                tick_budget_us: 1_000_000 / u64::from(world.tick_rate_tps),
            },
            layout: Layout::new(
                shard.layout,
                world_chunks,
                shard.size_chunks,
                shard.grid_w,
                shard.grid_h,
                brick_offset,
            )?,
            cfg: self,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT: &str = include_str!("../../../config/default.toml");

    fn with(change: impl FnOnce(&mut Config)) -> Result<ValidatedConfig, ConfigError> {
        let mut cfg = Config::from_toml_str(DEFAULT).unwrap();
        change(&mut cfg);
        cfg.validate()
    }

    fn error(change: impl FnOnce(&mut Config)) -> ConfigError {
        with(change).err().expect("expected validation error")
    }

    #[test]
    fn default_is_valid() {
        let v = with(|_| ()).unwrap();
        assert_eq!(v.derived.sections_per_chunk, 24);
        assert_eq!(v.derived.max_y, 320);
        assert_eq!(v.derived.tick_budget_us, 50_000);
        assert_eq!(v.layout().shard_count(), 9);
    }

    #[test]
    fn halo_must_cover_the_hysteresis() {
        let set = |halo, hysteresis| {
            move |cfg: &mut Config| {
                cfg.seams.halo_width_chunks = halo;
                cfg.seams.hysteresis_blocks = hysteresis;
            }
        };
        assert!(with(set(1, 16.0)).is_ok());
        assert!(matches!(
            error(set(1, 16.5)),
            ConfigError::HaloTooSmall { halo_chunks: 1, .. }
        ));
    }

    #[test]
    fn misaligned_sizes_fail() {
        assert!(matches!(
            error(|cfg| {
                cfg.shard.size_chunks = 48;
                (cfg.shard.grid_w, cfg.shard.grid_h) = (6, 6);
            }),
            ConfigError::ShardNotRegionAligned
        ));
        assert!(matches!(
            error(|cfg| cfg.world.size_blocks = 4000),
            ConfigError::WorldNotMultipleOfShards { .. }
        ));
        assert!(matches!(
            error(|cfg| cfg.shard.grid_w = 2),
            ConfigError::WorldNotMultipleOfShards { .. }
        ));
        assert!(matches!(
            error(|cfg| cfg.world.size_blocks = 4610),
            ConfigError::WorldNotChunkAligned
        ));
        assert!(matches!(
            error(|cfg| cfg.world.min_y = -60),
            ConfigError::HeightNotSectionAligned
        ));
    }

    #[test]
    fn numbers_must_be_positive_and_finite() {
        for change in [
            (|cfg| cfg.world.tick_rate_tps = 0) as fn(&mut Config),
            |cfg| cfg.world.view_distance_chunks = -1,
            |cfg| cfg.seams.handoff_cooldown_ticks = 0,
            |cfg| cfg.limits.max_entity_speed = f64::INFINITY,
            |cfg| cfg.limits.max_entity_speed = f64::NAN,
        ] {
            assert!(matches!(error(change), ConfigError::NotPositive { .. }));
        }
    }

    #[test]
    fn too_many_shards() {
        let err = error(|cfg| {
            cfg.world.size_blocks = 8704;
            (cfg.shard.grid_w, cfg.shard.grid_h) = (17, 17);
            cfg.shard.size_chunks = 32;
        });
        assert!(matches!(err, ConfigError::TooManyShards { count: 289, .. }));
    }

    #[test]
    fn brick_rows_are_offset_by_whole_regions() {
        let v = with(|cfg| cfg.shard.layout = LayoutKind::Brick).unwrap();
        assert_eq!(v.layout().shard_count(), 10);
        assert_eq!(v.layout().rect(crate::ShardId(3)).x1, 32);

        let err = error(|cfg| {
            cfg.world.size_blocks = 1536;
            cfg.shard.layout = LayoutKind::Brick;
            cfg.shard.size_chunks = 32;
        });
        assert!(matches!(err, ConfigError::BrickOffsetZero));
    }

    #[test]
    fn unknown_keys_and_sections_are_rejected() {
        for (from, to) in [
            ("[world]\n", "[world]\nunknown = 1\n"),
            ("[world]\n", "[weather]\n[world]\n"),
        ] {
            let src = DEFAULT.replacen(from, to, 1);
            assert_ne!(src, DEFAULT);
            assert!(matches!(
                Config::from_toml_str(&src),
                Err(ConfigError::Schema(_))
            ));
        }
    }
}
