//! Encodes a chunk's blocks, heightmaps and light the way the client stores them.

use std::sync::Arc;

use azalea_core::heightmap_kind::HeightmapKind;
use azalea_protocol::common::bitset::BitSet;
use azalea_protocol::packets::game::c_level_chunk_with_light::{
    ClientboundLevelChunkPacketData, ClientboundLevelChunkWithLight,
};
use azalea_protocol::packets::game::c_light_update::ClientboundLightUpdatePacketData;
use sw_world::{BlockState, Section};

use super::connection::put_varint;
use crate::blocks::to_minecraft;
use crate::world::ChunkSnapshot;

const SECTION_BLOCKS: usize = 4096;
const COLUMNS: usize = 256;
const FULL_LIGHT: u8 = 15;

pub fn encode(chunk: &ChunkSnapshot, biome: u32) -> ClientboundLevelChunkWithLight {
    let mut buffer = Vec::new();
    for section in &*chunk.sections {
        put_section(&mut buffer, section, biome);
    }
    let heightmaps = [
        (HeightmapKind::WorldSurface, is_surface as fn(_) -> _),
        (HeightmapKind::MotionBlocking, blocks_motion),
        (HeightmapKind::MotionBlockingNoLeaves, |state| {
            blocks_motion(state) && state != BlockState::OAK_LEAVES
        }),
    ];
    ClientboundLevelChunkWithLight {
        x: chunk.pos.x,
        z: chunk.pos.z,
        chunk_data: ClientboundLevelChunkPacketData {
            heightmaps: heightmaps
                .map(|(kind, stops)| {
                    let heights = column_heights(&chunk.sections, stops);
                    (kind, pack_heights(&heights, chunk.sections.len() * 16))
                })
                .into(),
            buffer: Arc::new(buffer.into()),
            block_entities: Vec::new(),
        },
        light_data: sky_light(&chunk.sections),
    }
}

fn put_section(out: &mut Vec<u8>, section: &Section, biome: u32) {
    out.extend(section.non_air().to_be_bytes());
    out.extend(count_fluids(section).to_be_bytes());

    if let &[only] = section.palette() {
        put_single_value(out, u32::from(to_minecraft(only).id()));
    } else {
        // Our sections are packed exactly like Minecraft's, so only the palette needs translating.
        out.push(section.bits());
        put_varint(out, section.palette().len() as u32);
        for &state in section.palette() {
            put_varint(out, u32::from(to_minecraft(state).id()));
        }
        out.extend(section.data().iter().flat_map(|long| long.to_be_bytes()));
    }
    put_single_value(out, biome);
}

/// A palette container that holds one value everywhere takes zero bits per entry.
fn put_single_value(out: &mut Vec<u8>, value: u32) {
    out.push(0);
    put_varint(out, value);
}

fn count_fluids(section: &Section) -> u16 {
    if section
        .palette()
        .iter()
        .all(|state| state.fluid().is_none())
    {
        return 0;
    }
    (0..SECTION_BLOCKS)
        .filter(|&i| block(section, i).fluid().is_some())
        .count() as u16
}

fn block(section: &Section, index: usize) -> BlockState {
    let coordinate = |shift: usize| (index >> shift & 15) as u8;
    section.get(coordinate(0), coordinate(8), coordinate(4))
}

fn is_surface(state: BlockState) -> bool {
    !state.is_air()
}

fn blocks_motion(state: BlockState) -> bool {
    state.info().solid || state.fluid().is_some()
}

fn blocks_sky(state: BlockState) -> bool {
    state.info().solid
        && ![BlockState::GLASS, BlockState::OAK_LEAVES, BlockState::ICE].contains(&state)
}

/// For each column, how far above the bottom of the world the space over its highest matching block
/// is. Columns are ordered by z, then x.
fn column_heights(sections: &[Section], matches: fn(BlockState) -> bool) -> [usize; COLUMNS] {
    let mut heights = [0; COLUMNS];
    let mut missing = COLUMNS;
    for (i, section) in sections.iter().enumerate().rev() {
        if missing == 0 {
            break;
        }
        if !section.palette().iter().any(|&state| matches(state)) {
            continue;
        }
        for index in (0..SECTION_BLOCKS).rev() {
            let column = index % COLUMNS;
            if heights[column] == 0 && matches(block(section, index)) {
                heights[column] = i * 16 + index / COLUMNS + 1;
                missing -= 1;
            }
        }
    }
    heights
}

fn pack_heights(heights: &[usize; COLUMNS], world_height: usize) -> Box<[u64]> {
    let bits = usize::BITS - world_height.leading_zeros();
    heights
        .chunks((u64::BITS / bits) as usize)
        .map(|group| {
            group
                .iter()
                .rev()
                .fold(0, |long, &height| long << bits | height as u64)
        })
        .collect()
}

/// Full light above the highest block of each column that stops it, and none below.
///
/// Light does not spread sideways here, so the space under an overhang is too dark until the client
/// recalculates it.
fn sky_light(sections: &[Section]) -> ClientboundLightUpdatePacketData {
    // Light has one more section below the world and one above it.
    let light_sections = sections.len() + 2;
    let mask = || BitSet {
        data: vec![0; light_sections.div_ceil(8)].into(),
    };
    let (mut lit, mut dark, mut no_block_light) = (mask(), mask(), mask());
    let mut arrays = Vec::new();

    // The client assumes full light above the last section it is told about, which has to be the one
    // over the highest blocks.
    let highest = sections.iter().rposition(|section| section.non_air() > 0);
    let described = highest.map_or(0, |section| section + 3);
    let heights = column_heights(sections, blocks_sky);
    for i in 0..described {
        no_block_light.set(i);
        let bottom = (i * 16) as isize - 16;
        if heights.iter().all(|&height| height as isize >= bottom + 16) {
            dark.set(i);
            continue;
        }
        lit.set(i);
        let level = |index: usize| {
            let y = bottom + (index / COLUMNS) as isize;
            if y >= heights[index % COLUMNS] as isize {
                FULL_LIGHT
            } else {
                0
            }
        };
        let array: Box<[u8]> = (0..SECTION_BLOCKS / 2)
            .map(|byte| level(byte * 2) | level(byte * 2 + 1) << 4)
            .collect();
        arrays.push(array);
    }
    ClientboundLightUpdatePacketData {
        sky_y_mask: lit,
        block_y_mask: mask(),
        empty_sky_y_mask: dark,
        empty_block_y_mask: no_block_light,
        sky_updates: Arc::new(arrays.into()),
        block_updates: Arc::new(Box::new([])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::ChunkPos;

    const BIOME: u32 = 40;

    fn chunk_with(blocks: &[(u8, usize, u8, BlockState)]) -> ChunkSnapshot {
        let mut sections = vec![Section::new_filled(BlockState::AIR); 24];
        for &(x, y, z, state) in blocks {
            sections[y / 16].set(x, (y % 16) as u8, z, state);
        }
        ChunkSnapshot {
            pos: ChunkPos::new(3, -2),
            sections: sections.into(),
        }
    }

    #[test]
    fn a_uniform_section_takes_eight_bytes_or_less() {
        let mut out = Vec::new();
        put_section(
            &mut out,
            &Section::new_filled(BlockState::GRASS_BLOCK),
            BIOME,
        );
        assert_eq!(out, [0x10, 0x00, 0, 0, 0, 9, 0, 40]);
    }

    #[test]
    fn a_mixed_section_has_a_palette_and_packed_indices() {
        let chunk = chunk_with(&[
            (1, 0, 0, BlockState::STONE),
            (0, 0, 1, BlockState::water(0)),
        ]);
        let mut out = Vec::new();
        put_section(&mut out, &chunk.sections[0], BIOME);

        // Two blocks, one of them fluid, 4 bits per entry, palette of air, stone and water.
        assert_eq!(out[..9], [0, 2, 0, 1, 4, 3, 0, 1, 89]);
        // Block (1, 0, 0) is the second entry of the first long, (0, 0, 1) the first of the second.
        assert_eq!(out[9..17], 0x10_u64.to_be_bytes());
        assert_eq!(out[17..25], 0x2_u64.to_be_bytes());
        assert_eq!(out.len(), 9 + 256 * 8 + 2);
    }

    #[test]
    fn heightmaps_differ_in_what_they_count() {
        let chunk = chunk_with(&[
            (0, 5, 0, BlockState::STONE),
            (0, 40, 0, BlockState::OAK_LEAVES),
            (0, 50, 0, BlockState::FIRE),
        ]);
        let packet = encode(&chunk, BIOME);
        let first = |i: usize| {
            let (kind, longs): &(HeightmapKind, Box<[u64]>) = &packet.chunk_data.heightmaps[i];
            assert_eq!(longs.len(), 37, "7 entries of 9 bits per long");
            (*kind, longs[0])
        };
        assert_eq!(first(0), (HeightmapKind::WorldSurface, 51));
        assert_eq!(first(1), (HeightmapKind::MotionBlocking, 41));
        assert_eq!(first(2), (HeightmapKind::MotionBlockingNoLeaves, 6));
    }

    #[test]
    fn heights_are_ordered_by_z_then_x() {
        let chunk = chunk_with(&[(2, 0, 1, BlockState::STONE)]);
        let heights = column_heights(&chunk.sections, is_surface);
        assert_eq!(heights.iter().position(|&height| height == 1), Some(18));
        // Entry 18 is the fifth in the third long.
        assert_eq!(pack_heights(&heights, 384)[2], 1 << (4 * 9));
    }

    #[test]
    fn sky_light_reaches_down_to_the_ground() {
        let mut ground = Vec::new();
        for x in 0..16 {
            for z in 0..16 {
                ground.push((x, 3, z, BlockState::STONE));
            }
        }
        let light = encode(&chunk_with(&ground), BIOME).light_data;

        // Section 0 is below the world and dark, 1 holds the ground, 2 is above it.
        assert_eq!(light.empty_sky_y_mask.data[0], 0b001);
        assert_eq!(light.sky_y_mask.data[0], 0b110);
        assert_eq!(light.empty_block_y_mask.data[0], 0b111);
        let [ground, above] = &light.sky_updates[..] else {
            panic!("expected two light arrays");
        };
        let layer = COLUMNS / 2;
        assert!(ground[..4 * layer].iter().all(|&byte| byte == 0));
        assert!(ground[4 * layer..].iter().all(|&byte| byte == 0xff));
        assert!(above.iter().all(|&byte| byte == 0xff));
    }
}
