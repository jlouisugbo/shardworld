use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct BlockState(pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluidKind {
    Water,
    Lava,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailShape {
    NorthSouth,
    EastWest,
    AscendingEast,
    AscendingWest,
    AscendingNorth,
    AscendingSouth,
    SouthEast,
    SouthWest,
    NorthWest,
    NorthEast,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockInfo {
    pub name: &'static str,
    pub solid: bool,
    pub blast_resistance: f64,
    pub flammable: bool,
    pub falls: bool,
    pub replaceable: bool,
    pub fluid: Option<(FluidKind, u8)>,
}

const fn stone_variant(name: &'static str) -> BlockInfo {
    BlockInfo {
        name,
        solid: true,
        blast_resistance: 6.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    }
}

static REGISTRY: [BlockInfo; 74] = [
    BlockInfo {
        name: "air",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "stone",
        solid: true,
        blast_resistance: 6.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    stone_variant("granite"),
    stone_variant("diorite"),
    stone_variant("andesite"),
    stone_variant("deepslate"),
    BlockInfo {
        name: "bedrock",
        solid: true,
        blast_resistance: 3_600_000.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    stone_variant("cobblestone"),
    BlockInfo {
        name: "dirt",
        solid: true,
        blast_resistance: 0.5,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "grass_block",
        solid: true,
        blast_resistance: 0.6,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "sand",
        solid: true,
        blast_resistance: 0.5,
        flammable: false,
        falls: true,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "gravel",
        solid: true,
        blast_resistance: 0.6,
        flammable: false,
        falls: true,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "clay",
        solid: true,
        blast_resistance: 0.6,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "coal_ore",
        solid: true,
        blast_resistance: 3.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "iron_ore",
        solid: true,
        blast_resistance: 3.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "gold_ore",
        solid: true,
        blast_resistance: 3.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "diamond_ore",
        solid: true,
        blast_resistance: 3.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "oak_log",
        solid: true,
        blast_resistance: 2.0,
        flammable: true,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "oak_leaves",
        solid: true,
        blast_resistance: 0.2,
        flammable: true,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "oak_planks",
        solid: true,
        blast_resistance: 3.0,
        flammable: true,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "glass",
        solid: true,
        blast_resistance: 0.3,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "tnt",
        solid: true,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "farmland",
        solid: true,
        blast_resistance: 0.6,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "wheat",
        solid: false,
        blast_resistance: 0.0,
        flammable: true,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: Some((FluidKind::Water, 0)),
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Water, 1)),
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Water, 2)),
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Water, 3)),
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Water, 4)),
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Water, 5)),
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Water, 6)),
    },
    BlockInfo {
        name: "water",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Water, 7)),
    },
    BlockInfo {
        name: "lava",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: Some((FluidKind::Lava, 0)),
    },
    BlockInfo {
        name: "lava",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Lava, 1)),
    },
    BlockInfo {
        name: "lava",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Lava, 2)),
    },
    BlockInfo {
        name: "lava",
        solid: false,
        blast_resistance: 100.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: Some((FluidKind::Lava, 3)),
    },
    BlockInfo {
        name: "rail_north_south",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_east_west",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_ascending_east",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_ascending_west",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_ascending_north",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_ascending_south",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_south_east",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_south_west",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_north_west",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "rail_north_east",
        solid: false,
        blast_resistance: 0.7,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_wire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "signal_source",
        solid: true,
        blast_resistance: 0.5,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "fire",
        solid: false,
        blast_resistance: 0.0,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "snow_layer",
        solid: false,
        blast_resistance: 0.1,
        flammable: false,
        falls: false,
        replaceable: true,
        fluid: None,
    },
    BlockInfo {
        name: "ice",
        solid: true,
        blast_resistance: 0.5,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
    BlockInfo {
        name: "obsidian",
        solid: true,
        blast_resistance: 1200.0,
        flammable: false,
        falls: false,
        replaceable: false,
        fluid: None,
    },
];

impl BlockState {
    pub const COUNT: u16 = 74;

    pub const AIR: Self = Self(0);
    pub const STONE: Self = Self(1);
    pub const GRANITE: Self = Self(2);
    pub const DIORITE: Self = Self(3);
    pub const ANDESITE: Self = Self(4);
    pub const DEEPSLATE: Self = Self(5);
    pub const BEDROCK: Self = Self(6);
    pub const COBBLESTONE: Self = Self(7);
    pub const DIRT: Self = Self(8);
    pub const GRASS_BLOCK: Self = Self(9);
    pub const SAND: Self = Self(10);
    pub const GRAVEL: Self = Self(11);
    pub const CLAY: Self = Self(12);
    pub const COAL_ORE: Self = Self(13);
    pub const IRON_ORE: Self = Self(14);
    pub const GOLD_ORE: Self = Self(15);
    pub const DIAMOND_ORE: Self = Self(16);
    pub const OAK_LOG: Self = Self(17);
    pub const OAK_LEAVES: Self = Self(18);
    pub const OAK_PLANKS: Self = Self(19);
    pub const GLASS: Self = Self(20);
    pub const TNT: Self = Self(21);
    pub const FARMLAND: Self = Self(22);
    pub const FIRE: Self = Self(70);
    pub const SNOW_LAYER: Self = Self(71);
    pub const ICE: Self = Self(72);
    pub const OBSIDIAN: Self = Self(73);
    pub const SIGNAL_SOURCE: Self = Self(69);

    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    pub const fn wheat(age: u8) -> Self {
        debug_assert!(age <= 7);
        Self(23 + age as u16)
    }

    pub const fn water(level: u8) -> Self {
        debug_assert!(level <= 7);
        Self(31 + level as u16)
    }

    pub const fn lava(level: u8) -> Self {
        debug_assert!(level <= 3);
        Self(39 + level as u16)
    }

    pub const fn rail(shape: RailShape) -> Self {
        Self(43 + shape as u16)
    }

    pub const fn wire(power: u8) -> Self {
        debug_assert!(power <= 15);
        Self(53 + power as u16)
    }

    /// Whether the id names a block. Every other query requires this.
    pub const fn is_registered(self) -> bool {
        self.0 < Self::COUNT
    }

    pub fn info(self) -> &'static BlockInfo {
        debug_assert!(self.0 < Self::COUNT);
        &REGISTRY[self.0 as usize]
    }

    pub fn is_air(self) -> bool {
        self == Self::AIR
    }

    pub fn wheat_age(self) -> Option<u8> {
        if self.0 >= 23 && self.0 <= 30 {
            Some((self.0 - 23) as u8)
        } else {
            None
        }
    }

    pub fn fluid(self) -> Option<(FluidKind, u8)> {
        self.info().fluid
    }

    pub fn wire_power(self) -> Option<u8> {
        if self.0 >= 53 && self.0 <= 68 {
            Some((self.0 - 53) as u8)
        } else if self == Self::SIGNAL_SOURCE {
            Some(15)
        } else {
            None
        }
    }

    pub fn rail_shape(self) -> Option<RailShape> {
        if self.0 >= 43 && self.0 <= 52 {
            Some(match self.0 - 43 {
                0 => RailShape::NorthSouth,
                1 => RailShape::EastWest,
                2 => RailShape::AscendingEast,
                3 => RailShape::AscendingWest,
                4 => RailShape::AscendingNorth,
                5 => RailShape::AscendingSouth,
                6 => RailShape::SouthEast,
                7 => RailShape::SouthWest,
                8 => RailShape::NorthWest,
                _ => RailShape::NorthEast,
            })
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        self.info().name
    }

    pub fn from_name(name: &str) -> Option<Self> {
        for id in 0..Self::COUNT {
            let state = Self(id);
            if state.name() == name {
                return Some(state);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_pinned() {
        assert_eq!(BlockState::COUNT, 74);
        assert_eq!(BlockState::AIR.0, 0);
        assert_eq!(BlockState::STONE.0, 1);
        assert_eq!(BlockState::wheat(0).0, 23);
        assert_eq!(BlockState::wheat(7).0, 30);
        assert_eq!(BlockState::water(0).0, 31);
        assert_eq!(BlockState::water(7).0, 38);
        assert_eq!(BlockState::lava(0).0, 39);
        assert_eq!(BlockState::lava(3).0, 42);
        assert_eq!(BlockState::rail(RailShape::NorthSouth).0, 43);
        assert_eq!(BlockState::rail(RailShape::NorthEast).0, 52);
        assert_eq!(BlockState::wire(0).0, 53);
        assert_eq!(BlockState::wire(15).0, 68);
        assert_eq!(BlockState::SIGNAL_SOURCE.0, 69);
        assert_eq!(BlockState::OBSIDIAN.0, 73);

        assert!(BlockState::AIR.info().replaceable);
        assert!(BlockState::STONE.info().solid);
        assert!(BlockState::SAND.info().falls);
        assert_eq!(BlockState::water(3).fluid(), Some((FluidKind::Water, 3)));
        assert_eq!(BlockState::lava(1).fluid(), Some((FluidKind::Lava, 1)));
        assert_eq!(BlockState::wire(7).wire_power(), Some(7));
        assert_eq!(BlockState::SIGNAL_SOURCE.wire_power(), Some(15));
    }

    #[test]
    fn from_name_round_trip() {
        let singletons = [
            "air",
            "stone",
            "granite",
            "diorite",
            "andesite",
            "deepslate",
            "bedrock",
            "cobblestone",
            "dirt",
            "grass_block",
            "sand",
            "gravel",
            "clay",
            "coal_ore",
            "iron_ore",
            "gold_ore",
            "diamond_ore",
            "oak_log",
            "oak_leaves",
            "oak_planks",
            "glass",
            "tnt",
            "farmland",
            "signal_source",
            "fire",
            "snow_layer",
            "ice",
            "obsidian",
        ];
        for name in singletons {
            let state = BlockState::from_name(name).expect(name);
            assert_eq!(state.name(), name);
        }
        assert_eq!(BlockState::from_name("wheat"), Some(BlockState::wheat(0)));
        assert_eq!(BlockState::from_name("water"), Some(BlockState::water(0)));
        assert_eq!(BlockState::from_name("lava"), Some(BlockState::lava(0)));
        assert_eq!(
            BlockState::from_name("signal_wire"),
            Some(BlockState::wire(0))
        );
        assert_eq!(
            BlockState::from_name("rail_north_south"),
            Some(BlockState::rail(RailShape::NorthSouth))
        );
    }
}
