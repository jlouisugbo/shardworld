use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::coords::CHUNK_SIZE;
use crate::ids::MAX_SHARDS;
use crate::layout::{Layout, LayoutError, LayoutKind};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldConfig {
    pub tick_rate_tps: u32,
    pub chunk_size_blocks: i32,
    pub section_height_blocks: i32,
    pub min_y: i32,
    pub height_blocks: i32,
    pub size_blocks: i32,
    pub region_size_chunks: i32,
    pub simulation_distance_chunks: i32,
    pub view_distance_chunks: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShardConfig {
    pub grid_w: i32,
    pub grid_h: i32,
    pub size_chunks: i32,
    pub layout: LayoutKind,
    pub pool: PoolKind,
    pub workers: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    pub max_entity_speed: f64,
    pub interaction_radius: f64,
    pub max_explosion_radius: f64,
    pub block_update_spread: i32,
    pub signal_propagation_blocks: i32,
    pub water_step_ticks: u32,
    pub lava_step_ticks: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeamsConfig {
    pub hysteresis_blocks: f64,
    pub halo_width_chunks: i32,
    pub handoff_cooldown_ticks: u64,
    pub forwarding_ttl_ticks: u64,
    pub checkpoint_interval_ticks: u64,
    pub max_neighbor_drift_ticks: u64,
    pub heartbeat_interval_ms: u64,
    pub failure_timeout_ms: u64,
    pub max_group_size: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentConfig {
    pub hostile_mob_cap: u32,
    pub passive_mob_cap: u32,
    pub item_lifetime_ticks: u64,
    pub item_merge_radius: f64,
    pub random_ticks_per_section: u32,
    pub player_input_rate_hz: u32,
    pub melee_cooldown_ticks: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IslandsConfig {
    pub weight_per_entity: u32,
    pub weight_per_scheduled_update: u32,
    pub weight_per_player: u32,
    pub two_phase_threshold: u32,
    pub checkerboard_threshold_chunks: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunConfig {
    pub mode: Mode,
    pub barrier: BarrierKind,
    pub handoff: HandoffKind,
    pub run: RunKind,
    pub impair: ImpairKind,
    pub gateways: u32,
    pub seed: u64,
    pub ticks: u64,
    pub dataset: DatasetKind,
    pub record_inputs: String,
    pub replay_inputs: String,
    pub profile: String,
    pub scenario: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolKind {
    Shared,
    PerShard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Sharded,
    Reference,
    Single,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarrierKind {
    Neighbor,
    Global,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffKind {
    Lockstep,
    Acked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    Multiprocess,
    Inprocess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpairKind {
    Toxiproxy,
    Netem,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatasetKind {
    Tiny,
    Default,
    Stress,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub world: WorldConfig,
    pub shard: ShardConfig,
    pub limits: LimitsConfig,
    pub seams: SeamsConfig,
    pub content: ContentConfig,
    pub islands: IslandsConfig,
    pub run: RunConfig,
    #[serde(flatten)]
    pub ext: BTreeMap<String, toml::Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Derived {
    pub reach_blocks: f64,
    pub island_buffer_chunks: i32,
    pub merge_distance_chunks: i32,
    pub halo_width_chunks: i32,
    pub min_halo_width_chunks: i32,
    pub world_size_chunks: i32,
    pub shard_size_blocks: i32,
    pub sections_per_chunk: i32,
    pub max_y: i32,
    pub shard_count: u32,
    pub brick_offset_chunks: i32,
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

    pub fn ext_section<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, ConfigError> {
        match self.cfg.ext.get(name) {
            None => Ok(None),
            Some(value) => {
                let cfg: T = value.clone().try_into().map_err(|e: toml::de::Error| {
                    ConfigError::ExtSection {
                        section: name.to_string(),
                        message: e.to_string(),
                    }
                })?;
                Ok(Some(cfg))
            }
        }
    }

    /// For logs and run directories, so without the database's address, which can contain a password.
    pub fn to_effective_toml(&self) -> String {
        let mut cfg = self.cfg.clone();
        let store = cfg.ext.get_mut("store").and_then(toml::Value::as_table_mut);
        if let Some(toml::Value::String(url)) = store.and_then(|s| s.get_mut("postgres_url"))
            && !url.is_empty()
        {
            *url = "<redacted>".to_owned();
        }
        let mut out = toml::to_string_pretty(&cfg).expect("serialize config");
        out.push('\n');
        out.push_str("# --- derived ---\n");
        let _ = writeln!(out, "reach_blocks = {}", self.derived.reach_blocks);
        let _ = writeln!(
            out,
            "island_buffer_chunks = {}",
            self.derived.island_buffer_chunks
        );
        let _ = writeln!(
            out,
            "merge_distance_chunks = {}",
            self.derived.merge_distance_chunks
        );
        let _ = writeln!(
            out,
            "halo_width_chunks = {}",
            self.derived.halo_width_chunks
        );
        let _ = writeln!(
            out,
            "min_halo_width_chunks = {}",
            self.derived.min_halo_width_chunks
        );
        let _ = writeln!(
            out,
            "world_size_chunks = {}",
            self.derived.world_size_chunks
        );
        let _ = writeln!(
            out,
            "shard_size_blocks = {}",
            self.derived.shard_size_blocks
        );
        let _ = writeln!(
            out,
            "sections_per_chunk = {}",
            self.derived.sections_per_chunk
        );
        let _ = writeln!(out, "max_y = {}", self.derived.max_y);
        let _ = writeln!(out, "shard_count = {}", self.derived.shard_count);
        let _ = writeln!(
            out,
            "brick_offset_chunks = {}",
            self.derived.brick_offset_chunks
        );
        let _ = writeln!(out, "tick_budget_us = {}", self.derived.tick_budget_us);
        out
    }

    pub fn write_effective(&self, run_dir: &Path) -> Result<PathBuf, ConfigError> {
        std::fs::create_dir_all(run_dir).map_err(|e| ConfigError::Io {
            path: run_dir.to_path_buf(),
            source: e,
        })?;
        let path = run_dir.join("effective_config.toml");
        std::fs::write(&path, self.to_effective_toml()).map_err(|e| ConfigError::Io {
            path: path.clone(),
            source: e,
        })?;
        Ok(path)
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("io error reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parse error in {source_name}: {message}")]
    Parse {
        source_name: String,
        message: String,
    },
    #[error("schema error: {0}")]
    Schema(String),
    #[error("bad override: {0}")]
    BadOverride(String),
    #[error("unknown key: {0}")]
    UnknownKey(String),
    #[error("not found: {0} (looked in {1})")]
    NotFound(String, String),
    #[error("ext section {section}: {message}")]
    ExtSection { section: String, message: String },
    #[error("fixed constant {field}: got {got}, expected {expected}")]
    FixedConstant {
        field: String,
        got: i32,
        expected: i32,
    },
    #[error("not positive: {field} = {got}")]
    NotPositive { field: String, got: String },
    #[error("failure_timeout_ms ({failure}) must be > heartbeat_interval_ms ({heartbeat})")]
    TimeoutBelowHeartbeat { failure: u64, heartbeat: u64 },
    #[error("min_y and height_blocks must be multiples of section height")]
    HeightNotSectionAligned,
    #[error("size_blocks must be a multiple of chunk size")]
    WorldNotChunkAligned,
    #[error("shard.size_chunks must be a multiple of region_size_chunks for region-file borders")]
    ShardNotRegionAligned,
    #[error(
        "world size {world_chunks} chunks is not grid_w*size_chunks={gw} or grid_h*size_chunks={gh}"
    )]
    WorldNotMultipleOfShards { world_chunks: i32, gw: i32, gh: i32 },
    #[error(
        "halo too small: W={halo_chunks} chunks ({halo_blocks} blocks) < H+R={needed} blocks; minimum W={min_chunks} chunks"
    )]
    HaloTooSmall {
        halo_chunks: i32,
        halo_blocks: i32,
        needed: f64,
        min_chunks: i32,
    },
    #[error("brick offset must be > 0 for brick layout")]
    BrickOffsetZero,
    #[error("too many shards: {count} > {max}")]
    TooManyShards { count: u32, max: u32 },
    #[error(transparent)]
    Layout(#[from] LayoutError),
}

impl Config {
    pub fn from_toml_str(src: &str) -> Result<Config, ConfigError> {
        toml::from_str(src).map_err(|e| ConfigError::Schema(e.to_string()))
    }

    pub fn validate(self) -> Result<ValidatedConfig, ConfigError> {
        validate_config(self)
    }
}

pub struct ConfigSources {
    pub datasets_dir: Option<PathBuf>,
    pub default: PathBuf,
    pub profile: Option<PathBuf>,
    pub scenario: Option<PathBuf>,
    pub overrides: Vec<String>,
}

impl ConfigSources {
    pub fn from_root(
        root: &Path,
        profile: Option<&str>,
        scenario: Option<&str>,
        overrides: Vec<String>,
    ) -> Result<Self, ConfigError> {
        let default = root.join("config/default.toml");
        let profile_path = profile.map(|p| resolve_config_path(root, "profiles", p));
        let scenario_path = scenario.map(|s| resolve_scenario_path(root, s));
        Ok(Self {
            datasets_dir: Some(root.join("config/datasets")),
            default,
            profile: profile_path,
            scenario: scenario_path,
            overrides,
        })
    }

    pub fn load(&self) -> Result<ValidatedConfig, ConfigError> {
        let mut table = read_toml_table(&self.default)?;

        if let Some(path) = &self.profile {
            let profile_table = read_toml_table(path)?;
            deep_merge(&mut table, profile_table);
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                set_run_string(&mut table, "profile", stem);
            }
        }

        if let Some(path) = &self.scenario {
            let scenario_table = read_toml_table(path)?;
            deep_merge(&mut table, scenario_table);
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                let name = stem.split('_').next().unwrap_or(stem);
                set_run_string(&mut table, "scenario", name);
            }
        }

        if let Some(dir) = &self.datasets_dir
            && let Some(name) = self.dataset_name(&table)
        {
            let path = dir.join(format!("{name}.toml"));
            if path.exists() {
                deep_merge(&mut table, read_toml_table(&path)?);
            }
        }

        for override_str in &self.overrides {
            apply_override(&mut table, override_str)?;
        }

        let cfg: Config = table
            .try_into()
            .map_err(|e: toml::de::Error| ConfigError::Schema(e.to_string()))?;
        cfg.validate()
    }

    /// The dataset layer sits below the overrides, but an override may choose the dataset.
    fn dataset_name(&self, merged: &toml::Table) -> Option<String> {
        let overridden = self.overrides.iter().rev().find_map(|o| {
            let (key, value) = o.split_once('=')?;
            (key.trim() == "run.dataset").then(|| parse_override_value(value.trim()))
        });
        overridden
            .as_ref()
            .or_else(|| merged.get("run")?.get("dataset"))?
            .as_str()
            .map(str::to_string)
    }
}

fn read_toml_table(path: &Path) -> Result<toml::Table, ConfigError> {
    let src = std::fs::read_to_string(path).map_err(|e| ConfigError::Io {
        path: path.to_path_buf(),
        source: e,
    })?;
    let value: toml::Value = toml::from_str(&src).map_err(|e| ConfigError::Parse {
        source_name: path.display().to_string(),
        message: e.to_string(),
    })?;
    value.as_table().cloned().ok_or_else(|| ConfigError::Parse {
        source_name: path.display().to_string(),
        message: "expected top-level table".to_string(),
    })
}

fn resolve_config_path(root: &Path, dir: &str, name: &str) -> PathBuf {
    if name.ends_with(".toml") || name.contains('/') {
        PathBuf::from(name)
    } else {
        root.join(format!("{dir}/{name}.toml"))
    }
}

fn resolve_scenario_path(root: &Path, name: &str) -> PathBuf {
    if name.ends_with(".toml") || name.contains('/') {
        return PathBuf::from(name);
    }
    let direct = root.join(format!("scenarios/{name}.toml"));
    if direct.exists() {
        return direct;
    }
    let pattern = format!("scenarios/{name}_*.toml");
    let mut matches: Vec<PathBuf> = glob_simple(&root.join(&pattern));
    matches.sort();
    if let Some(first) = matches.first() {
        return first.clone();
    }
    direct
}

fn glob_simple(pattern_path: &Path) -> Vec<PathBuf> {
    let parent = pattern_path.parent().unwrap_or(Path::new("."));
    let file_name = pattern_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let prefix = file_name.split('*').next().unwrap_or("");
    let suffix = file_name.rsplit('*').next().unwrap_or("");
    std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with(prefix) && n.ends_with(suffix))
                .unwrap_or(false)
        })
        .collect()
}

fn deep_merge(base: &mut toml::Table, overlay: toml::Table) {
    for (key, value) in overlay {
        match (base.get(&key), value) {
            (Some(toml::Value::Table(existing)), toml::Value::Table(new_table)) => {
                let mut merged = existing.clone();
                deep_merge(&mut merged, new_table);
                base.insert(key, toml::Value::Table(merged));
            }
            (_, v) => {
                base.insert(key, v);
            }
        }
    }
}

fn set_run_string(table: &mut toml::Table, field: &str, value: &str) {
    if let Some(run) = table.get_mut("run").and_then(|v| v.as_table_mut()) {
        run.insert(field.to_string(), toml::Value::String(value.to_string()));
    }
}

fn apply_override(table: &mut toml::Table, override_str: &str) -> Result<(), ConfigError> {
    let Some((key_path, raw_value)) = override_str.split_once('=') else {
        return Err(ConfigError::BadOverride(format!(
            "missing '=' in override: {override_str}"
        )));
    };
    let key_path = key_path.trim();
    let raw_value = raw_value.trim();
    if key_path.is_empty() {
        return Err(ConfigError::BadOverride("empty key path".to_string()));
    }

    let parsed = parse_override_value(raw_value);
    let keys: Vec<&str> = key_path.split('.').collect();
    set_nested_value(table, &keys, parsed)?;
    Ok(())
}

fn parse_override_value(raw: &str) -> toml::Value {
    let wrapped = format!("v = {raw}");
    if let Ok(table) = toml::from_str::<toml::Table>(&wrapped)
        && let Some(v) = table.get("v")
    {
        return v.clone();
    }
    toml::Value::String(raw.to_string())
}

fn set_nested_value(
    table: &mut toml::Table,
    keys: &[&str],
    value: toml::Value,
) -> Result<(), ConfigError> {
    if keys.is_empty() {
        return Err(ConfigError::BadOverride("empty key path".to_string()));
    }
    if keys.len() == 1 {
        let key = keys[0];
        if !table.contains_key(key) {
            return Err(ConfigError::UnknownKey(keys.join(".")));
        }
        let converted = coerce_value(table.get(key), value);
        table.insert(key.to_string(), converted);
        return Ok(());
    }
    let key = keys[0];
    if !table.contains_key(key) {
        return Err(ConfigError::UnknownKey(keys.join(".")));
    }
    let sub = table
        .get_mut(key)
        .and_then(|v| v.as_table_mut())
        .ok_or_else(|| ConfigError::UnknownKey(keys.join(".")))?;
    set_nested_value(sub, &keys[1..], value)
}

fn coerce_value(existing: Option<&toml::Value>, new_value: toml::Value) -> toml::Value {
    match (existing, new_value) {
        (Some(toml::Value::Float(_)), toml::Value::Integer(i)) => toml::Value::Float(i as f64),
        (Some(toml::Value::Float(_)), toml::Value::String(s)) => {
            if let Ok(f) = s.parse::<f64>() {
                toml::Value::Float(f)
            } else {
                toml::Value::String(s)
            }
        }
        (_, v) => v,
    }
}

fn validate_config(cfg: Config) -> Result<ValidatedConfig, ConfigError> {
    check_fixed_constant("chunk_size_blocks", cfg.world.chunk_size_blocks, 16)?;
    check_fixed_constant("section_height_blocks", cfg.world.section_height_blocks, 16)?;

    check_positive_u32("tick_rate_tps", cfg.world.tick_rate_tps)?;
    check_positive_i32("height_blocks", cfg.world.height_blocks)?;
    check_positive_i32("size_blocks", cfg.world.size_blocks)?;
    check_positive_i32("region_size_chunks", cfg.world.region_size_chunks)?;
    check_positive_i32(
        "simulation_distance_chunks",
        cfg.world.simulation_distance_chunks,
    )?;
    check_positive_i32("view_distance_chunks", cfg.world.view_distance_chunks)?;
    check_positive_i32("grid_w", cfg.shard.grid_w)?;
    check_positive_i32("grid_h", cfg.shard.grid_h)?;
    check_positive_i32("size_chunks", cfg.shard.size_chunks)?;
    check_positive_f64("max_entity_speed", cfg.limits.max_entity_speed)?;
    check_positive_f64("interaction_radius", cfg.limits.interaction_radius)?;
    check_positive_f64("max_explosion_radius", cfg.limits.max_explosion_radius)?;
    check_positive_i32("block_update_spread", cfg.limits.block_update_spread)?;
    check_positive_i32(
        "signal_propagation_blocks",
        cfg.limits.signal_propagation_blocks,
    )?;
    check_positive_u32("water_step_ticks", cfg.limits.water_step_ticks)?;
    check_positive_u32("lava_step_ticks", cfg.limits.lava_step_ticks)?;
    check_positive_f64("hysteresis_blocks", cfg.seams.hysteresis_blocks)?;
    check_positive_i32("halo_width_chunks", cfg.seams.halo_width_chunks)?;
    check_positive_u64("handoff_cooldown_ticks", cfg.seams.handoff_cooldown_ticks)?;
    check_positive_u64("forwarding_ttl_ticks", cfg.seams.forwarding_ttl_ticks)?;
    check_positive_u64(
        "checkpoint_interval_ticks",
        cfg.seams.checkpoint_interval_ticks,
    )?;
    check_positive_u64(
        "max_neighbor_drift_ticks",
        cfg.seams.max_neighbor_drift_ticks,
    )?;
    check_positive_u64("heartbeat_interval_ms", cfg.seams.heartbeat_interval_ms)?;
    check_positive_u64("failure_timeout_ms", cfg.seams.failure_timeout_ms)?;
    check_positive_u32("max_group_size", cfg.seams.max_group_size)?;
    check_positive_u32("gateways", cfg.run.gateways)?;

    if cfg.seams.failure_timeout_ms <= cfg.seams.heartbeat_interval_ms {
        return Err(ConfigError::TimeoutBelowHeartbeat {
            failure: cfg.seams.failure_timeout_ms,
            heartbeat: cfg.seams.heartbeat_interval_ms,
        });
    }

    let section = cfg.world.section_height_blocks;
    if cfg.world.min_y.rem_euclid(section) != 0 || cfg.world.height_blocks.rem_euclid(section) != 0
    {
        return Err(ConfigError::HeightNotSectionAligned);
    }

    if cfg.world.size_blocks.rem_euclid(CHUNK_SIZE) != 0 {
        return Err(ConfigError::WorldNotChunkAligned);
    }

    if cfg
        .shard
        .size_chunks
        .rem_euclid(cfg.world.region_size_chunks)
        != 0
    {
        return Err(ConfigError::ShardNotRegionAligned);
    }

    let world_chunks = cfg.world.size_blocks.div_euclid(CHUNK_SIZE);
    let gw = cfg.shard.grid_w * cfg.shard.size_chunks;
    let gh = cfg.shard.grid_h * cfg.shard.size_chunks;
    if gw != world_chunks || gh != world_chunks {
        return Err(ConfigError::WorldNotMultipleOfShards {
            world_chunks,
            gw,
            gh,
        });
    }

    let reach_blocks = [
        cfg.limits.max_entity_speed + cfg.limits.interaction_radius,
        cfg.limits.max_explosion_radius,
        cfg.limits.signal_propagation_blocks as f64,
        cfg.limits.block_update_spread as f64,
    ]
    .into_iter()
    .fold(0.0_f64, f64::max);

    let island_buffer_chunks = ceil_div_f64(reach_blocks, CHUNK_SIZE as f64);
    let merge_distance_chunks = 2 * island_buffer_chunks;
    let min_halo_width_chunks = ceil_div_f64(
        cfg.seams.hysteresis_blocks + reach_blocks,
        CHUNK_SIZE as f64,
    );
    let halo_blocks = cfg.seams.halo_width_chunks * CHUNK_SIZE;
    let needed = cfg.seams.hysteresis_blocks + reach_blocks;
    if halo_blocks < needed as i32 {
        return Err(ConfigError::HaloTooSmall {
            halo_chunks: cfg.seams.halo_width_chunks,
            halo_blocks,
            needed,
            min_chunks: min_halo_width_chunks,
        });
    }

    let brick_offset_chunks = match cfg.shard.layout {
        LayoutKind::Grid => 0,
        LayoutKind::Brick => {
            let half = cfg.shard.size_chunks.div_euclid(2);
            let region = cfg.world.region_size_chunks;
            half.div_euclid(region) * region
        }
    };

    if cfg.shard.layout == LayoutKind::Brick && brick_offset_chunks <= 0 {
        return Err(ConfigError::BrickOffsetZero);
    }

    let shard_count = match cfg.shard.layout {
        LayoutKind::Grid => (cfg.shard.grid_w * cfg.shard.grid_h) as u32,
        LayoutKind::Brick => {
            (cfg.shard.grid_w * cfg.shard.grid_h + cfg.shard.grid_h.div_euclid(2)) as u32
        }
    };

    if shard_count > MAX_SHARDS {
        return Err(ConfigError::TooManyShards {
            count: shard_count,
            max: MAX_SHARDS,
        });
    }

    let derived = Derived {
        reach_blocks,
        island_buffer_chunks,
        merge_distance_chunks,
        halo_width_chunks: cfg.seams.halo_width_chunks,
        min_halo_width_chunks,
        world_size_chunks: world_chunks,
        shard_size_blocks: cfg.shard.size_chunks * CHUNK_SIZE,
        sections_per_chunk: cfg.world.height_blocks.div_euclid(section),
        max_y: cfg.world.min_y + cfg.world.height_blocks,
        shard_count,
        brick_offset_chunks,
        tick_budget_us: 1_000_000 / cfg.world.tick_rate_tps as u64,
    };

    let layout = Layout::new(
        cfg.shard.layout,
        world_chunks,
        cfg.shard.size_chunks,
        cfg.shard.grid_w,
        cfg.shard.grid_h,
        brick_offset_chunks,
    )?;

    Ok(ValidatedConfig {
        cfg,
        derived,
        layout,
    })
}

fn ceil_div_f64(n: f64, d: f64) -> i32 {
    (n / d).ceil() as i32
}

fn check_fixed_constant(field: &str, got: i32, expected: i32) -> Result<(), ConfigError> {
    if got != expected {
        return Err(ConfigError::FixedConstant {
            field: field.to_string(),
            got,
            expected,
        });
    }
    Ok(())
}

fn check_positive_u32(field: &str, got: u32) -> Result<(), ConfigError> {
    if got == 0 {
        return Err(ConfigError::NotPositive {
            field: field.to_string(),
            got: got.to_string(),
        });
    }
    Ok(())
}

fn check_positive_i32(field: &str, got: i32) -> Result<(), ConfigError> {
    if got <= 0 {
        return Err(ConfigError::NotPositive {
            field: field.to_string(),
            got: got.to_string(),
        });
    }
    Ok(())
}

fn check_positive_u64(field: &str, got: u64) -> Result<(), ConfigError> {
    if got == 0 {
        return Err(ConfigError::NotPositive {
            field: field.to_string(),
            got: got.to_string(),
        });
    }
    Ok(())
}

fn check_positive_f64(field: &str, got: f64) -> Result<(), ConfigError> {
    if got <= 0.0 || !got.is_finite() {
        return Err(ConfigError::NotPositive {
            field: field.to_string(),
            got: got.to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn default_cfg() -> ValidatedConfig {
        Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap()
    }

    fn patch(src: &str, patch: &str) -> ValidatedConfig {
        let mut table: toml::Table = toml::from_str(src).unwrap();
        let patch_table: toml::Table = toml::from_str(patch).unwrap();
        deep_merge(&mut table, patch_table);
        let cfg: Config = table.try_into().unwrap();
        cfg.validate().unwrap()
    }

    fn patch_err(src: &str, patch: &str) -> ConfigError {
        let mut table: toml::Table = toml::from_str(src).unwrap();
        let patch_table: toml::Table = toml::from_str(patch).unwrap();
        deep_merge(&mut table, patch_table);
        let cfg: Config = table.try_into().unwrap();
        cfg.validate().err().expect("expected validation error")
    }

    #[test]
    fn default_is_valid_and_derived_match_design() {
        let v = default_cfg();
        assert_eq!(v.derived.reach_blocks, 15.0);
        assert_eq!(v.derived.island_buffer_chunks, 1);
        assert_eq!(v.derived.merge_distance_chunks, 2);
        assert_eq!(v.derived.halo_width_chunks, 2);
        assert_eq!(v.derived.min_halo_width_chunks, 2);
        assert_eq!(v.derived.world_size_chunks, 288);
        assert_eq!(v.derived.shard_size_blocks, 1536);
        assert_eq!(v.derived.sections_per_chunk, 24);
        assert_eq!(v.derived.max_y, 320);
        assert_eq!(v.derived.shard_count, 9);
        assert_eq!(v.derived.tick_budget_us, 50_000);
    }

    #[test]
    fn halo_too_small_fails_clearly() {
        let err = patch_err(
            include_str!("../../../config/default.toml"),
            "[seams]\nhalo_width_chunks = 1\n",
        );
        assert!(matches!(
            err,
            ConfigError::HaloTooSmall { min_chunks: 2, .. }
        ));
        let err2 = patch_err(
            include_str!("../../../config/default.toml"),
            "[limits]\nsignal_propagation_blocks = 30\n[seams]\nhalo_width_chunks = 1\n",
        );
        assert!(matches!(
            err2,
            ConfigError::HaloTooSmall { min_chunks: 3, .. }
        ));
        patch(
            include_str!("../../../config/default.toml"),
            "[limits]\nsignal_propagation_blocks = 30\n[seams]\nhalo_width_chunks = 3\n",
        );
    }

    #[test]
    fn misaligned_shard_fails_clearly() {
        let err = patch_err(
            include_str!("../../../config/default.toml"),
            "[shard]\nsize_chunks = 48\ngrid_w = 6\ngrid_h = 6\n",
        );
        assert!(matches!(err, ConfigError::ShardNotRegionAligned));
    }

    #[test]
    fn world_not_multiple_of_shard_fails() {
        let err = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\nsize_blocks = 4000\n",
        );
        assert!(matches!(err, ConfigError::WorldNotMultipleOfShards { .. }));

        let err2 = patch_err(
            include_str!("../../../config/default.toml"),
            "[shard]\ngrid_w = 2\n",
        );
        assert!(matches!(err2, ConfigError::WorldNotMultipleOfShards { .. }));

        let err3 = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\nsize_blocks = 4610\n",
        );
        assert!(matches!(err3, ConfigError::WorldNotChunkAligned));
    }

    #[test]
    fn fixed_constants_enforced() {
        let err = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\nchunk_size_blocks = 32\n",
        );
        assert!(
            matches!(err, ConfigError::FixedConstant { field, .. } if field == "chunk_size_blocks")
        );

        let err2 = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\nsection_height_blocks = 8\n",
        );
        assert!(
            matches!(err2, ConfigError::FixedConstant { field, .. } if field == "section_height_blocks")
        );

        let err3 = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\nmin_y = -60\n",
        );
        assert!(matches!(err3, ConfigError::HeightNotSectionAligned));
    }

    #[test]
    fn non_positive_and_timeouts() {
        let err = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\ntick_rate_tps = 0\n",
        );
        assert!(matches!(err, ConfigError::NotPositive { .. }));

        let err2 = patch_err(
            include_str!("../../../config/default.toml"),
            "[seams]\nfailure_timeout_ms = 500\nheartbeat_interval_ms = 1000\n",
        );
        assert!(matches!(err2, ConfigError::TimeoutBelowHeartbeat { .. }));
    }

    #[test]
    fn too_many_shards() {
        let err = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\nsize_blocks = 8704\n[shard]\ngrid_w = 17\ngrid_h = 17\nsize_chunks = 32\n",
        );
        assert!(matches!(err, ConfigError::TooManyShards { count: 289, .. }));
    }

    #[test]
    fn brick_layout_offsets() {
        let v = patch(
            include_str!("../../../config/default.toml"),
            "[shard]\nlayout = \"brick\"\n",
        );
        assert_eq!(v.derived.brick_offset_chunks, 32);
        assert_eq!(v.derived.shard_count, 10);

        let err = patch_err(
            include_str!("../../../config/default.toml"),
            "[world]\nsize_blocks = 1536\n[shard]\nlayout = \"brick\"\ngrid_w = 3\ngrid_h = 3\nsize_chunks = 32\n",
        );
        assert!(matches!(err, ConfigError::BrickOffsetZero));
    }

    #[test]
    fn overrides_parse_and_reject_unknown_keys() {
        let mut table: toml::Table =
            toml::from_str(include_str!("../../../config/default.toml")).unwrap();
        apply_override(&mut table, "run.mode=reference").unwrap();
        apply_override(&mut table, "limits.max_entity_speed=3").unwrap();
        let cfg: Config = table.clone().try_into().unwrap();
        assert_eq!(cfg.run.mode, Mode::Reference);
        assert_eq!(cfg.limits.max_entity_speed, 3.0);

        let err = apply_override(&mut table, "run.unknown=x");
        assert!(matches!(err, Err(ConfigError::UnknownKey(_))));

        let err2 = apply_override(&mut table, "rules.foo=1");
        assert!(matches!(err2, Err(ConfigError::UnknownKey(_))));

        let err3 = apply_override(&mut table, "run.mode");
        assert!(matches!(err3, Err(ConfigError::BadOverride(_))));

        let err4 = apply_override(&mut table, "run.mode=not_a_mode");
        assert!(err4.is_ok());
        assert!(table.try_into::<Config>().is_err());
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct RulesStub {
        foo: i32,
    }

    #[test]
    fn unknown_field_in_known_section_rejected() {
        let err = Config::from_toml_str(
            "[world]\ntick_rate_tps = 20\nchunk_size_blocks = 16\nsection_height_blocks = 16\nmin_y = -64\nheight_blocks = 384\nsize_blocks = 4608\nregion_size_chunks = 32\nsimulation_distance_chunks = 8\nview_distance_chunks = 10\nunknown = 1\n",
        );
        assert!(err.is_err());

        let mut cfg = default_cfg();
        cfg.cfg.ext.insert(
            "rules".to_string(),
            toml::Value::Table(toml::toml! { foo = 7 }),
        );
        let v = Config {
            world: cfg.world.clone(),
            shard: cfg.shard.clone(),
            limits: cfg.limits.clone(),
            seams: cfg.seams.clone(),
            content: cfg.content.clone(),
            islands: cfg.islands.clone(),
            run: cfg.run.clone(),
            ext: cfg.ext.clone(),
        }
        .validate()
        .unwrap();
        let rules: RulesStub = v.ext_section("rules").unwrap().unwrap();
        assert_eq!(rules.foo, 7);
        assert!(v.ext_section::<RulesStub>("absent").unwrap().is_none());
    }

    fn load_with_tiny_dataset(overrides: &[&str]) -> ValidatedConfig {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("config/datasets")).unwrap();
        fs::write(
            root.join("config/default.toml"),
            include_str!("../../../config/default.toml"),
        )
        .unwrap();
        fs::write(
            root.join("config/datasets/tiny.toml"),
            include_str!("../../../config/datasets/tiny.toml"),
        )
        .unwrap();
        let overrides = overrides.iter().map(ToString::to_string).collect();
        ConfigSources::from_root(root, None, None, overrides)
            .unwrap()
            .load()
            .unwrap()
    }

    #[test]
    fn dataset_tiny_overrides_world_size() {
        for spelling in [
            "run.dataset=tiny",
            "run.dataset=\"tiny\"",
            " run.dataset = 'tiny' ",
        ] {
            let v = load_with_tiny_dataset(&["run.dataset=stress", spelling]);
            assert_eq!(v.world.size_blocks, 1536, "{spelling}");
            assert_eq!(v.shard.size_chunks, 32, "{spelling}");
            assert_eq!(v.derived.world_size_chunks, 96, "{spelling}");
            assert_eq!(v.derived.shard_count, 9, "{spelling}");
        }
    }

    #[test]
    fn overrides_win_over_the_dataset_layer() {
        let v = load_with_tiny_dataset(&[
            "world.size_blocks=4608",
            "shard.size_chunks=96",
            "run.dataset=tiny",
        ]);
        assert_eq!(v.world.size_blocks, 4608);
        assert_eq!(v.shard.size_chunks, 96);
    }

    #[test]
    fn layer_order_default_profile_scenario_cli() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir_all(root.join("profiles")).unwrap();
        fs::create_dir_all(root.join("scenarios")).unwrap();
        fs::write(
            root.join("config/default.toml"),
            include_str!("../../../config/default.toml"),
        )
        .unwrap();
        fs::write(
            root.join("profiles/test.toml"),
            "[run]\nseed = 2\nticks = 100\ngateways = 2\n",
        )
        .unwrap();
        fs::write(
            root.join("scenarios/S01.toml"),
            "[run]\nticks = 200\ngateways = 3\n",
        )
        .unwrap();

        let sources = ConfigSources::from_root(
            root,
            Some("test"),
            Some("S01"),
            vec!["run.gateways=4".to_string()],
        )
        .unwrap();
        let v = sources.load().unwrap();
        assert_eq!(v.run.seed, 2);
        assert_eq!(v.run.ticks, 200);
        assert_eq!(v.run.gateways, 4);
        assert_eq!(v.run.profile, "test");
        assert_eq!(v.run.scenario, "S01");

        let run_dir = root.join("run");
        let path = v.write_effective(&run_dir).unwrap();
        let written = fs::read_to_string(path).unwrap();
        let base = written.split("# --- derived ---").next().unwrap();
        let reparsed = Config::from_toml_str(base).unwrap();
        assert_eq!(reparsed, v.cfg);
    }

    #[test]
    fn the_effective_config_hides_the_database_password() {
        let toml = include_str!("../../../config/default.toml").replace(
            "postgres_url = \"\"",
            "postgres_url = \"postgres://a:hunter2@b/c\"",
        );
        let v = Config::from_toml_str(&toml).unwrap().validate().unwrap();
        let written = v.to_effective_toml();
        assert!(!written.contains("hunter2"));
        assert!(written.contains("<redacted>"));
    }
}
