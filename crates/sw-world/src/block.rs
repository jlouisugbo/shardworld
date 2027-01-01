#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockInfo {
    pub name: &'static str,
    pub solid: bool,
    /// Whether another block may be placed here without breaking this one first.
    pub replaceable: bool,
    /// The level counts away from the source, which is 0.
    pub fluid: Option<(FluidKind, u8)>,
}

const fn passable(name: &'static str) -> BlockInfo {
    BlockInfo {
        name,
        solid: false,
        replaceable: false,
        fluid: None,
    }
}

const fn solid(name: &'static str) -> BlockInfo {
    BlockInfo {
        solid: true,
        ..passable(name)
    }
}

const fn replaceable(name: &'static str) -> BlockInfo {
    BlockInfo {
        replaceable: true,
        ..passable(name)
    }
}

const fn fluid(name: &'static str, kind: FluidKind, level: u8) -> BlockInfo {
    BlockInfo {
        replaceable: level != 0,
        fluid: Some((kind, level)),
        ..passable(name)
    }
}

static REGISTRY: [BlockInfo; BlockState::COUNT as usize] = [
    replaceable("air"),
    solid("stone"),
    solid("granite"),
    solid("diorite"),
    solid("andesite"),
    solid("deepslate"),
    solid("bedrock"),
    solid("cobblestone"),
    solid("dirt"),
    solid("grass_block"),
    solid("sand"),
    solid("gravel"),
    solid("clay"),
    solid("coal_ore"),
    solid("iron_ore"),
    solid("gold_ore"),
    solid("diamond_ore"),
    solid("oak_log"),
    solid("oak_leaves"),
    solid("oak_planks"),
    solid("glass"),
    solid("tnt"),
    solid("farmland"),
    replaceable("wheat"),
    replaceable("wheat"),
    replaceable("wheat"),
    replaceable("wheat"),
    replaceable("wheat"),
    replaceable("wheat"),
    replaceable("wheat"),
    replaceable("wheat"),
    fluid("water", FluidKind::Water, 0),
    fluid("water", FluidKind::Water, 1),
    fluid("water", FluidKind::Water, 2),
    fluid("water", FluidKind::Water, 3),
    fluid("water", FluidKind::Water, 4),
    fluid("water", FluidKind::Water, 5),
    fluid("water", FluidKind::Water, 6),
    fluid("water", FluidKind::Water, 7),
    fluid("lava", FluidKind::Lava, 0),
    fluid("lava", FluidKind::Lava, 1),
    fluid("lava", FluidKind::Lava, 2),
    fluid("lava", FluidKind::Lava, 3),
    passable("rail_north_south"),
    passable("rail_east_west"),
    passable("rail_ascending_east"),
    passable("rail_ascending_west"),
    passable("rail_ascending_north"),
    passable("rail_ascending_south"),
    passable("rail_south_east"),
    passable("rail_south_west"),
    passable("rail_north_west"),
    passable("rail_north_east"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    passable("signal_wire"),
    solid("signal_source"),
    replaceable("fire"),
    replaceable("snow_layer"),
    solid("ice"),
    solid("obsidian"),
];

impl BlockState {
    pub const COUNT: u16 = 74;

    pub const AIR: Self = Self(0);
    pub const STONE: Self = Self(1);
    pub const BEDROCK: Self = Self(6);
    pub const DIRT: Self = Self(8);
    pub const GRASS_BLOCK: Self = Self(9);
    pub const SAND: Self = Self(10);
    pub const OAK_LOG: Self = Self(17);
    pub const OAK_LEAVES: Self = Self(18);
    pub const GLASS: Self = Self(20);
    pub const FIRE: Self = Self(70);
    pub const SNOW_LAYER: Self = Self(71);
    pub const ICE: Self = Self(72);
    pub const SIGNAL_SOURCE: Self = Self(69);

    pub const fn water(level: u8) -> Self {
        debug_assert!(level <= 7);
        Self(31 + level as u16)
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
        for (id, name) in [
            (0, "air"),
            (1, "stone"),
            (23, "wheat"),
            (31, "water"),
            (39, "lava"),
            (43, "rail_north_south"),
            (52, "rail_north_east"),
            (53, "signal_wire"),
            (69, "signal_source"),
            (73, "obsidian"),
        ] {
            assert_eq!(BlockState(id).name(), name);
        }

        assert!(BlockState::AIR.info().replaceable);
        assert!(BlockState::STONE.info().solid);
        assert_eq!(BlockState::water(3).fluid(), Some((FluidKind::Water, 3)));
        assert_eq!(BlockState(40).fluid(), Some((FluidKind::Lava, 1)));
        assert_eq!(BlockState(30).wheat_age(), Some(7));
        assert_eq!(BlockState(52).rail_shape(), Some(RailShape::NorthEast));
        assert_eq!(BlockState(60).wire_power(), Some(7));
        assert_eq!(BlockState::SIGNAL_SOURCE.wire_power(), Some(15));
    }

    #[test]
    fn a_name_gives_the_first_state_that_has_it() {
        for id in 0..BlockState::COUNT {
            let name = BlockState(id).name();
            let found = BlockState::from_name(name).expect(name);
            assert_eq!(found.name(), name);
            assert!(found.0 <= id);
        }
        assert_eq!(BlockState::from_name("water"), Some(BlockState::water(0)));
        assert_eq!(BlockState::from_name("bookshelf"), None);
    }
}
