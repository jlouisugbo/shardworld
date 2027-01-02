use serde::{Deserialize, Serialize};
use sw_verified::morton;

use crate::coords::ChunkPos;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MortonKey(pub u64);

impl MortonKey {
    pub fn encode(pos: ChunkPos) -> Self {
        Self(morton::encode(pos.x, pos.z))
    }

    pub fn decode(self) -> ChunkPos {
        let (x, z) = morton::decode(self.0);
        ChunkPos::new(x, z)
    }

    pub fn to_bytes(self) -> [u8; 8] {
        self.0.to_be_bytes()
    }

    pub fn from_bytes(bytes: [u8; 8]) -> Self {
        Self(u64::from_be_bytes(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn known_bit_positions() {
        let origin = MortonKey::encode(ChunkPos::new(0, 0));
        let one_x = MortonKey::encode(ChunkPos::new(1, 0));
        let one_z = MortonKey::encode(ChunkPos::new(0, 1));
        assert_ne!(origin, one_x);
        assert_ne!(origin, one_z);
        assert_ne!(one_x.0 & 1, 0);
        assert_ne!(one_z.0 & 2, 0);
    }

    #[test]
    fn bytes_round_trip() {
        let key = MortonKey::encode(ChunkPos::new(-5, 42));
        let bytes = key.to_bytes();
        assert_eq!(MortonKey::from_bytes(bytes), key);
        assert_eq!(u64::from_be_bytes(bytes), key.0);
    }

    #[test]
    fn aligned_neighbors_differ_low_bits() {
        let a = MortonKey::encode(ChunkPos::new(0, 0));
        let b = MortonKey::encode(ChunkPos::new(1, 0));
        let c = MortonKey::encode(ChunkPos::new(0, 1));
        let d = MortonKey::encode(ChunkPos::new(1, 1));
        assert_ne!(a.0 & 0b11, b.0 & 0b11);
        assert_ne!(a.0 & 0b11, c.0 & 0b11);
        assert_ne!(a.0 & 0b11, d.0 & 0b11);
    }

    proptest! {
        #[test]
        fn round_trip_all_i32(x in any::<i32>(), z in any::<i32>()) {
            let pos = ChunkPos::new(x, z);
            let key = MortonKey::encode(pos);
            prop_assert_eq!(key.decode(), pos);
        }

        #[test]
        fn locality_within_aligned_block(k in 0u32..8) {
            let shift = k + 1;
            let block = 1_i32 << shift;
            let base = MortonKey::encode(ChunkPos::new(0, 0));
            let a = MortonKey::encode(ChunkPos::new(block - 1, block - 1));
            let mask = (1_u64 << (2 * (shift as u64 + 1))) - 1;
            prop_assert_eq!((a.0 ^ base.0) & !mask, 0);
        }

        #[test]
        fn monotone_per_axis(x1 in any::<i32>(), x2 in any::<i32>(), z in any::<i32>()) {
            if x1 < x2 {
                let k1 = MortonKey::encode(ChunkPos::new(x1, z));
                let k2 = MortonKey::encode(ChunkPos::new(x2, z));
                prop_assert!(k1 < k2);
            }
        }
    }
}
