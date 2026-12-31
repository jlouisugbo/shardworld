//! shardworld core types and config (P0).

mod config;
mod coords;
mod handoff;
mod ids;
mod layout;
mod lookup;
mod morton;
mod rng;

pub use config::{
    BarrierKind, Config, ConfigError, ConfigSources, ContentConfig, DatasetKind, Derived,
    HandoffKind, ImpairKind, IslandsConfig, LimitsConfig, Mode, PoolKind, RunConfig, RunKind,
    SeamsConfig, ShardConfig, ValidatedConfig, WorldConfig,
};
pub use coords::{
    BlockPos, CHUNK_SIZE, ChunkPos, ChunkRect, LocalBlockPos, RegionPos, SECTION_HEIGHT,
};
pub use handoff::{HandoffDecision, HandoffError, HandoffRoot, HandoffRules};
pub use ids::{ENTITY_COUNTER_BITS, EntityId, MAX_SHARDS, ShardId, Tick};
pub use layout::{Layout, LayoutError, LayoutKind};
pub use lookup::{LookupMap, LookupSet};
pub use morton::MortonKey;
pub use rng::{StreamKind, WorldRng, rng, stream_seed};
