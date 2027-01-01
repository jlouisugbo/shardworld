//! Shards: each owns part of the world and the players in it, and hands players to its neighbors.
//!
//! [`Cluster`] ticks all shards together in one process.

mod cluster;
mod flat;
#[cfg(feature = "lint-probe")]
mod lint_probe;
mod movement;
mod player;
mod shard;

pub use cluster::{Cluster, ClusterError, Handoff, Input, Place, ShardFailed, TickReport};
pub use movement::Pose;
pub use player::{Action, PlayerId, Profile, Update, view_radius};
pub use shard::ChunkSnapshot;
pub use sw_islands::Mode;
