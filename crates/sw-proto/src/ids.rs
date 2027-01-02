use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sw_core::ShardId;

use crate::error::ProtoError;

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
            Self::Bot(b) => b.saturating_add(100_000),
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
        match (self, other) {
            // Ids off the wire can saturate `numeric`; the order must still agree with `Eq`.
            (Self::Bot(a), Self::Bot(b)) => a.cmp(b),
            _ => self.numeric().cmp(&other.numeric()),
        }
    }
}

/// Short names for logs, metrics, proxy names and the command line: `S3`, `G0`, `B12`, `coord`.
impl fmt::Display for ActorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bot(id) => write!(f, "B{id}"),
            Self::Gateway(id) => write!(f, "G{id}"),
            Self::Shard(id) => write!(f, "S{}", id.0),
            Self::Coordinator => f.write_str("coord"),
        }
    }
}

impl FromStr for ActorId {
    type Err = ProtoError;

    fn from_str(s: &str) -> Result<Self, ProtoError> {
        let unknown = || ProtoError::UnknownActor(s.to_string());
        let lower = s.to_ascii_lowercase();
        if lower == "coord" {
            return Ok(Self::Coordinator);
        }
        let (role, id) = lower.split_at_checked(1).ok_or_else(unknown)?;
        match role {
            "s" => id.parse().map(|id| Self::Shard(ShardId(id))).ok(),
            "g" => id.parse().map(Self::Gateway).ok(),
            "b" => id.parse().map(Self::Bot).ok(),
            _ => None,
        }
        .ok_or_else(unknown)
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

    #[test]
    fn order_is_total_for_any_wire_value() {
        let top = ActorId::Bot(u32::MAX);
        assert_eq!(top.numeric(), u32::MAX);
        assert!(ActorId::Bot(u32::MAX - 1) < top);
        assert!(ActorId::Coordinator < top);
    }

    #[test]
    fn names_round_trip() {
        for id in [
            ActorId::Bot(12),
            ActorId::Gateway(0),
            ActorId::Shard(ShardId(3)),
            ActorId::Coordinator,
        ] {
            assert_eq!(id.to_string().parse::<ActorId>().unwrap(), id);
        }
        assert_eq!("s1".parse::<ActorId>().unwrap(), ActorId::Shard(ShardId(1)));
        for bad in ["", "S", "S256", "X1", "é"] {
            assert!(bad.parse::<ActorId>().is_err(), "{bad:?}");
        }
    }
}
