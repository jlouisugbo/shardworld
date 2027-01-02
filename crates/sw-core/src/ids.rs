use std::fmt;

use serde::{Deserialize, Serialize};

pub const ENTITY_COUNTER_BITS: u32 = 56;
pub const MAX_SHARDS: u32 = 256;

const ENTITY_COUNTER_MASK: u64 = (1_u64 << ENTITY_COUNTER_BITS) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ShardId(pub u8);

impl ShardId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Display for ShardId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "S{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EntityId(pub u64);

impl EntityId {
    pub fn new(creator: ShardId, counter: u64) -> Option<Self> {
        if counter >= (1_u64 << ENTITY_COUNTER_BITS) {
            return None;
        }
        let id = ((creator.0 as u64) << ENTITY_COUNTER_BITS) | counter;
        Some(Self(id))
    }

    pub fn creator(self) -> ShardId {
        ShardId((self.0 >> ENTITY_COUNTER_BITS) as u8)
    }

    pub fn counter(self) -> u64 {
        self.0 & ENTITY_COUNTER_MASK
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "E{}:{}", self.creator().0, self.counter())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Tick(pub u64);

impl Tick {
    pub const ZERO: Self = Self(0);

    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }

    pub fn prev(self) -> Option<Self> {
        if self.0 == 0 {
            None
        } else {
            Some(Self(self.0 - 1))
        }
    }

    pub fn plus(self, n: u64) -> Self {
        Self(self.0 + n)
    }

    pub fn since(self, earlier: Self) -> u64 {
        self.0.saturating_sub(earlier.0)
    }

    pub fn is_multiple_of(self, interval: u64) -> bool {
        if interval == 0 {
            false
        } else {
            self.0.is_multiple_of(interval)
        }
    }
}

impl fmt::Display for Tick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "t{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn counter_overflow_rejected() {
        assert!(EntityId::new(ShardId(0), (1_u64 << ENTITY_COUNTER_BITS) - 1).is_some());
        assert!(EntityId::new(ShardId(0), 1_u64 << ENTITY_COUNTER_BITS).is_none());
    }

    #[test]
    fn id_round_trip() {
        let id = EntityId::new(ShardId(3), 17).unwrap();
        assert_eq!(id.creator(), ShardId(3));
        assert_eq!(id.counter(), 17);
        assert_eq!(id.to_string(), "E3:17");
    }

    #[test]
    fn ids_from_different_shards_differ() {
        let a = EntityId::new(ShardId(1), 42).unwrap();
        let b = EntityId::new(ShardId(2), 42).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn tick_math_including_large_values() {
        let t = Tick(1_u64 << 32);
        let next = t.next();
        assert_eq!(next.0, (1_u64 << 32) + 1);
        assert_eq!(next.since(t), 1);
        assert_eq!(Tick::ZERO.prev(), None);
        assert!(!Tick(10).is_multiple_of(0));
        assert!(Tick(20).is_multiple_of(5));
    }

    #[test]
    fn display_formats() {
        assert_eq!(ShardId(3).to_string(), "S3");
        assert_eq!(Tick(42).to_string(), "t42");
    }

    proptest! {
        #[test]
        fn entity_id_round_trip(creator: u8, counter in 0u64..(1u64 << ENTITY_COUNTER_BITS)) {
            let id = EntityId::new(ShardId(creator), counter).unwrap();
            prop_assert_eq!(id.creator().0, creator);
            prop_assert_eq!(id.counter(), counter);
        }
    }
}
