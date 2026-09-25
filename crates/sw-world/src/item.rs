use serde::{Deserialize, Serialize};

use crate::block::BlockState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct ItemKind(pub u16);

impl ItemKind {
    pub const BEEF: Self = Self(1000);
    pub const MUTTON: Self = Self(1001);
    pub const WOOL: Self = Self(1002);
    pub const ROTTEN_FLESH: Self = Self(1003);
    pub const BONE: Self = Self(1004);
    pub const ARROW: Self = Self(1005);
    pub const ENDER_PEARL: Self = Self(1006);
    pub const WHEAT: Self = Self(1007);
    pub const SEEDS: Self = Self(1008);

    pub const fn from_block(state: BlockState) -> Self {
        Self(state.0)
    }

    pub fn as_block(self) -> Option<BlockState> {
        if self.0 < BlockState::COUNT {
            Some(BlockState(self.0))
        } else {
            None
        }
    }

    pub fn max_stack(self) -> u8 {
        if self == Self::ENDER_PEARL { 16 } else { 64 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemStack {
    pub kind: ItemKind,
    pub count: u8,
}

impl ItemStack {
    pub const fn new(kind: ItemKind, count: u8) -> Self {
        Self { kind, count }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_items_share_ids() {
        assert_eq!(ItemKind::from_block(BlockState::STONE).0, 1);
        assert_eq!(
            ItemKind::from_block(BlockState::STONE).as_block(),
            Some(BlockState::STONE)
        );
    }

    #[test]
    fn max_stack() {
        assert_eq!(ItemKind::BEEF.max_stack(), 64);
        assert_eq!(ItemKind::ENDER_PEARL.max_stack(), 16);
    }
}
