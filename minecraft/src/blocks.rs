//! Maps our block states to Minecraft's, and Minecraft items to the blocks they place.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use azalea_block::{BlockState as McBlockState, BlockTrait};
use azalea_registry::builtin::{BlockKind, ItemKind};
use sw_world::{BlockState, FluidKind, ItemKind as OurItemKind, RailShape};

static MINECRAFT_STATES: LazyLock<Vec<McBlockState>> = LazyLock::new(|| {
    (0..BlockState::COUNT)
        .map(|id| lookup(BlockState(id)))
        .collect()
});

static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let states = (0..BlockState::COUNT).map(BlockState);
    states
        .map(|state| match describe(state) {
            (name, None) => name.to_owned(),
            (name, Some((key, value))) => format!("{name}[{key}={value}]"),
        })
        .collect()
});

static STATES: LazyLock<BTreeMap<&str, BlockState>> = LazyLock::new(|| {
    let names = NAMES.iter().map(String::as_str);
    names.zip((0..).map(BlockState)).collect()
});

/// What Minecraft calls the state, such as `water[level=3]`, without properties that we do not have.
/// Saved worlds contain these names, so they must not change.
pub fn saved_name(state: BlockState) -> &'static str {
    &NAMES[usize::from(state.0)]
}

pub fn from_saved_name(name: &str) -> Option<BlockState> {
    STATES.get(name).copied()
}

pub fn to_minecraft(state: BlockState) -> McBlockState {
    MINECRAFT_STATES[usize::from(state.0)]
}

/// What an item in a player's hand can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Block(BlockState),
    Bow,
    Lighter,
}

/// `None` if the item can do nothing here.
pub fn held(item: ItemKind) -> Option<Held> {
    let name = item.to_str().strip_prefix("minecraft:")?;
    let block = match name {
        "bow" => return Some(Held::Bow),
        "flint_and_steel" => return Some(Held::Lighter),
        "redstone_block" => BlockState::SIGNAL_SOURCE,
        "redstone" => BlockState::wire(0),
        // Takes away the fluid it is used on.
        "bucket" => BlockState::AIR,
        "water_bucket" => BlockState::water(0),
        "lava_bucket" => BlockState::lava(0),
        "rail" => BlockState::rail(RailShape::NorthSouth),
        "snow" => BlockState::SNOW_LAYER,
        "wheat_seeds" => BlockState::wheat(0),
        // Of the others, only solid blocks share their name with the item that places them. The item
        // called "wheat", for example, is the harvested crop.
        _ => BlockState::from_name(name).filter(|state| state.info().solid)?,
    };
    Some(Held::Block(block))
}

/// What a dropped item looks like. Fluids and fire cannot be items, and look like barriers.
pub fn to_minecraft_item(item: OurItemKind) -> ItemKind {
    let Some(block) = item.as_block() else {
        return match item {
            OurItemKind::BEEF => ItemKind::Beef,
            OurItemKind::MUTTON => ItemKind::Mutton,
            OurItemKind::WOOL => ItemKind::WhiteWool,
            OurItemKind::ROTTEN_FLESH => ItemKind::RottenFlesh,
            OurItemKind::BONE => ItemKind::Bone,
            OurItemKind::ARROW => ItemKind::Arrow,
            OurItemKind::ENDER_PEARL => ItemKind::EnderPearl,
            OurItemKind::WHEAT => ItemKind::Wheat,
            OurItemKind::SEEDS => ItemKind::WheatSeeds,
            _ => ItemKind::Barrier,
        };
    };
    match describe(block).0 {
        "redstone_wire" => ItemKind::Redstone,
        "wheat" => ItemKind::WheatSeeds,
        name => name.parse().unwrap_or(ItemKind::Barrier),
    }
}

/// # Panics
/// If azalea lacks a block or property named here. The test over all states rules that out.
fn lookup(state: BlockState) -> McBlockState {
    let (name, property) = describe(state);
    let kind: BlockKind = name
        .parse()
        .unwrap_or_else(|()| panic!("azalea has no block {name}"));
    let mut block = Box::<dyn BlockTrait>::from(kind);
    if let Some((key, value)) = property {
        block
            .set_property(key, &value)
            .unwrap_or_else(|_| panic!("{name} has no property {key}={value}"));
    }
    if state.wire_power().is_some() && state != BlockState::SIGNAL_SOURCE {
        // Power goes in all directions, and without these a wire looks like a dot.
        for side in ["north", "east", "south", "west"] {
            block
                .set_property(side, "side")
                .unwrap_or_else(|_| panic!("{name} has no property {side}"));
        }
    }
    block.as_block_state()
}

fn describe(state: BlockState) -> (&'static str, Option<(&'static str, String)>) {
    if let Some(age) = state.wheat_age() {
        return ("wheat", Some(("age", age.to_string())));
    }
    if let Some((kind, level)) = state.fluid() {
        return match kind {
            FluidKind::Water => ("water", Some(("level", level.to_string()))),
            // Our lava has 4 levels. In the Overworld, Minecraft's loses 2 of its 8 per block.
            FluidKind::Lava => ("lava", Some(("level", (level * 2).to_string()))),
        };
    }
    if let Some(shape) = state.rail_shape() {
        return ("rail", Some(("shape", rail_shape_name(shape).to_owned())));
    }
    if state == BlockState::SIGNAL_SOURCE {
        return ("redstone_block", None);
    }
    if let Some(power) = state.wire_power() {
        return ("redstone_wire", Some(("power", power.to_string())));
    }
    if state == BlockState::SNOW_LAYER {
        return ("snow", None);
    }
    (state.name(), None)
}

fn rail_shape_name(shape: RailShape) -> &'static str {
    match shape {
        RailShape::NorthSouth => "north_south",
        RailShape::EastWest => "east_west",
        RailShape::AscendingEast => "ascending_east",
        RailShape::AscendingWest => "ascending_west",
        RailShape::AscendingNorth => "ascending_north",
        RailShape::AscendingSouth => "ascending_south",
        RailShape::SouthEast => "south_east",
        RailShape::SouthWest => "south_west",
        RailShape::NorthWest => "north_west",
        RailShape::NorthEast => "north_east",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Worked out from `reports/blocks.json` of the official 26.4.1 data generator, not from azalea.
    const OFFICIAL_IDS: [u16; BlockState::COUNT as usize] = [
        0, 1, 2, 4, 6, 35891, 88, 14, 10, 9, 121, 127, 9027, 136, 134, 132, 6863, 140, 294, 15,
        661, 3834, 6875, // wheat
        6867, 6868, 6869, 6870, 6871, 6872, 6873, 6874, // water
        89, 90, 91, 92, 93, 94, 95, 96, // lava
        105, 107, 109, 111, // rails
        7316, 7318, 7320, 7322, 7324, 7326, 7328, 7330, 7332, 7334, // redstone wire
        6147, 6156, 6165, 6174, 6183, 6192, 6201, 6210, 6219, 6228, 6237, 6246, 6255, 6264, 6273,
        6282, // redstone block, fire, snow, ice, obsidian
        13491, 4962, 8589, 8597, 4925,
    ];

    #[test]
    fn every_state_has_the_official_id() {
        for (id, official) in (0..).zip(OFFICIAL_IDS) {
            let state = BlockState(id);
            assert_eq!(to_minecraft(state).id(), official, "{}", state.name());
        }
    }

    #[test]
    fn saved_names_do_not_change() {
        let mut expected: Vec<String> = [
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
            "redstone_block",
            "fire",
            "snow",
            "ice",
            "obsidian",
        ]
        .map(str::to_owned)
        .into();
        expected.extend((0..8).map(|age| format!("wheat[age={age}]")));
        expected.extend((0..8).map(|level| format!("water[level={level}]")));
        expected.extend([0, 2, 4, 6].map(|level| format!("lava[level={level}]")));
        expected.extend((0..16).map(|power| format!("redstone_wire[power={power}]")));
        expected.extend(
            [
                "north_south",
                "east_west",
                "ascending_east",
                "ascending_west",
                "ascending_north",
                "ascending_south",
                "south_east",
                "south_west",
                "north_west",
                "north_east",
            ]
            .map(|shape| format!("rail[shape={shape}]")),
        );
        expected.sort_unstable();
        assert!(STATES.keys().eq(&expected), "{:?}", STATES.keys());
        for state in (0..BlockState::COUNT).map(BlockState) {
            assert_eq!(from_saved_name(saved_name(state)), Some(state));
        }
    }

    #[test]
    fn dropped_items_look_like_themselves() {
        for (item, expected) in [
            (OurItemKind::from_block(BlockState::SAND), ItemKind::Sand),
            (
                OurItemKind::from_block(BlockState::wire(3)),
                ItemKind::Redstone,
            ),
            (
                OurItemKind::from_block(BlockState::water(0)),
                ItemKind::Barrier,
            ),
            (OurItemKind::WOOL, ItemKind::WhiteWool),
        ] {
            assert_eq!(to_minecraft_item(item), expected);
        }
    }

    #[test]
    fn items_do_what_they_do_in_minecraft() {
        for (item, block) in [
            (ItemKind::Stone, BlockState::STONE),
            (ItemKind::Tnt, BlockState::TNT),
            (ItemKind::RedstoneBlock, BlockState::SIGNAL_SOURCE),
            (ItemKind::Redstone, BlockState::wire(0)),
            (ItemKind::Bucket, BlockState::AIR),
            (ItemKind::WaterBucket, BlockState::water(0)),
            (ItemKind::LavaBucket, BlockState::lava(0)),
            (ItemKind::Rail, BlockState::rail(RailShape::NorthSouth)),
            (ItemKind::Snow, BlockState::SNOW_LAYER),
            (ItemKind::WheatSeeds, BlockState::wheat(0)),
        ] {
            assert_eq!(held(item), Some(Held::Block(block)), "{item}");
        }
        assert_eq!(held(ItemKind::Bow), Some(Held::Bow));
        assert_eq!(held(ItemKind::FlintAndSteel), Some(Held::Lighter));
        for item in [ItemKind::Air, ItemKind::Wheat, ItemKind::DiamondSword] {
            assert_eq!(held(item), None, "{item}");
        }
    }
}
