use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use sw_core::ShardId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActorId {
    Bot(u32),
    Gateway(u8),
    Shard(ShardId),
    Coordinator,
}

impl ActorId {
    /// Total order used for "lower id dials higher" and for the apply-order tie-break.
    /// Bot b = 100_000 + b, Gateway g = 100 + g, Shard s = 1_000 + s, Coordinator = 10_000.
    pub fn numeric(self) -> u32 {
        match self {
            Self::Bot(b) => 100_000 + b,
            Self::Gateway(g) => 100 + g as u32,
            Self::Shard(s) => 1_000 + s.0 as u32,
            Self::Coordinator => 10_000,
        }
    }
}

impl PartialOrd for ActorId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ActorId {
    fn cmp(&self, other: &Self) -> Ordering {
        self.numeric().cmp(&other.numeric())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_order_gateway_shard_coordinator() {
        assert!(ActorId::Gateway(0) < ActorId::Shard(ShardId(0)));
        assert!(ActorId::Shard(ShardId(255)) < ActorId::Coordinator);
        assert!(ActorId::Bot(0) > ActorId::Coordinator);
    }
}
