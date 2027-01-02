use rand_chacha::ChaCha8Rng;
use rand_core::{RngCore, SeedableRng};
use serde::{Deserialize, Serialize};

use crate::ids::Tick;

pub type WorldRng = ChaCha8Rng;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StreamKind {
    Entity = 1,
    ChunkRandomTick = 2,
    Lightning = 3,
    Explosion = 4,
    Spawner = 5,
    WorldGen = 6,
    Bot = 7,
    Weather = 8,
    Test = 0xFFFF,
}

pub fn rng(seed: u64, tick: Tick, kind: StreamKind, id: u64) -> WorldRng {
    ChaCha8Rng::from_seed(seed_bytes(seed, tick, kind, id))
}

pub fn stream_seed(seed: u64, tick: Tick, kind: StreamKind, id: u64) -> u64 {
    rng(seed, tick, kind, id).next_u64()
}

fn seed_bytes(seed: u64, tick: Tick, kind: StreamKind, id: u64) -> [u8; 32] {
    let mut bytes = [0_u8; 32];
    bytes[0..8].copy_from_slice(&seed.to_le_bytes());
    bytes[8..16].copy_from_slice(&tick.0.to_le_bytes());
    bytes[16..24].copy_from_slice(&(kind as u64).to_le_bytes());
    bytes[24..32].copy_from_slice(&id.to_le_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn golden_stream_seed() {
        assert_eq!(
            stream_seed(42, Tick(7), StreamKind::Test, 9),
            0x3d1e_fcee_a9a6_6fa5
        );
    }

    #[test]
    fn reproducible() {
        let a = stream_seed(1, Tick(5), StreamKind::Entity, 99);
        let b = stream_seed(1, Tick(5), StreamKind::Entity, 99);
        assert_eq!(a, b);
    }

    #[test]
    fn changing_any_input_changes_output() {
        let base = stream_seed(1, Tick(5), StreamKind::Entity, 99);
        assert_ne!(base, stream_seed(2, Tick(5), StreamKind::Entity, 99));
        assert_ne!(base, stream_seed(1, Tick(6), StreamKind::Entity, 99));
        assert_ne!(base, stream_seed(1, Tick(5), StreamKind::Weather, 99));
        assert_ne!(base, stream_seed(1, Tick(5), StreamKind::Entity, 100));
    }

    #[test]
    fn no_panic_at_extreme_ticks() {
        let _ = stream_seed(0, Tick(1_u64 << 32), StreamKind::Test, 0);
        let _ = stream_seed(0, Tick(u64::MAX), StreamKind::Test, u64::MAX);
    }

    #[test]
    fn xor_bit_balance() {
        let mut ones = 0_u64;
        let total = 2000_u64;
        for i in 0..total {
            let a = stream_seed(1, Tick(0), StreamKind::Entity, i);
            let b = stream_seed(1, Tick(0), StreamKind::Entity, i + 1);
            ones += (a ^ b).count_ones() as u64;
        }
        let avg = ones as f64 / (total as f64 * 64.0);
        assert!((0.5 - avg).abs() < 0.01);
    }

    proptest! {
        #[test]
        fn distinct_tuples_distinct_streams(seed: u64, tick: u64, id: u64) {
            let s1 = stream_seed(seed, Tick(tick), StreamKind::Entity, id);
            let s2 = stream_seed(seed.wrapping_add(1), Tick(tick), StreamKind::Entity, id);
            prop_assume!(seed != seed.wrapping_add(1));
            prop_assert_ne!(s1, s2);
        }
    }
}
