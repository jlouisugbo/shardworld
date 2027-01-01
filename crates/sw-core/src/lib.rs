//! Positions, shard layouts, handoff rules and the configuration, shared by all other crates.

mod config;
mod coords;
mod handoff;
mod ids;
mod layout;

pub use config::{
    Config, ConfigError, Derived, LimitsConfig, SeamsConfig, ShardConfig, ValidatedConfig,
    WorldConfig,
};
pub use coords::{BlockPos, CHUNK_SIZE, ChunkPos, ChunkRect, LocalBlockPos};
pub use handoff::{HandoffDecision, HandoffError, HandoffRoot, HandoffRules};
pub use ids::{MAX_SHARDS, ShardId, Tick};
pub use layout::{Layout, LayoutError, LayoutKind};
