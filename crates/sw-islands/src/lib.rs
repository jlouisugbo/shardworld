//! Islands: groups of active chunks that can be ticked in parallel.

mod builder;
#[cfg(feature = "lint-probe")]
mod lint_probe;
mod tick;
mod world;

pub use builder::{BuildError, BuilderScratch, IslandPlan, IslandSpec, build_islands};
pub use tick::{IslandChunks, IslandPanic, Mode, TickError, tick_islands};
pub use world::ChunkMap;
