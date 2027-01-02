use std::mem::size_of;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::block::BlockState;

const SECTION_VOLUME: usize = 4096;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SectionError {
    #[error("invalid palette or data length")]
    InvalidData,
    #[error("bits must be 4..=8")]
    InvalidBits,
    #[error("unknown block id {0}")]
    UnknownBlock(u16),
    #[error("palette lists block id {0} twice")]
    DuplicateBlock(u16),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    palette: Vec<BlockState>,
    bits: u8,
    data: Box<[u64]>,
    non_air: u16,
}

fn long_count(bits: u8) -> usize {
    let per_long = 64usize / bits as usize;
    SECTION_VOLUME.div_ceil(per_long)
}

fn pack_index(bits: u8, idx: usize) -> (usize, u32) {
    let per_long = 64usize / bits as usize;
    let long_idx = idx / per_long;
    let offset = ((idx % per_long) * bits as usize) as u32;
    (long_idx, offset)
}

fn read_packed(data: &[u64], bits: u8, idx: usize) -> u16 {
    let (long_idx, offset) = pack_index(bits, idx);
    let mask = (1u64 << bits) - 1;
    ((data[long_idx] >> offset) & mask) as u16
}

fn write_packed(data: &mut [u64], bits: u8, idx: usize, value: u16) {
    let (long_idx, offset) = pack_index(bits, idx);
    let mask = (1u64 << bits) - 1;
    data[long_idx] = (data[long_idx] & !(mask << offset)) | ((value as u64 & mask) << offset);
}

fn section_index(x: u8, y: u8, z: u8) -> usize {
    (y as usize * 16 + z as usize) * 16 + x as usize
}

impl Section {
    pub fn new_filled(state: BlockState) -> Self {
        let bits = 4;
        let longs = long_count(bits);
        Self {
            palette: vec![state],
            bits,
            data: vec![0u64; longs].into_boxed_slice(),
            non_air: if state.is_air() {
                0
            } else {
                SECTION_VOLUME as u16
            },
        }
    }

    pub fn get(&self, x: u8, y: u8, z: u8) -> BlockState {
        let idx = section_index(x, y, z);
        let palette_idx = read_packed(&self.data, self.bits, idx);
        self.palette[palette_idx as usize]
    }

    pub fn set(&mut self, x: u8, y: u8, z: u8, state: BlockState) -> BlockState {
        let idx = section_index(x, y, z);
        let old_palette_idx = read_packed(&self.data, self.bits, idx);
        let old = self.palette[old_palette_idx as usize];

        let new_palette_idx = self.palette_index(state);
        write_packed(&mut self.data, self.bits, idx, new_palette_idx);

        if old.is_air() != state.is_air() {
            if state.is_air() {
                self.non_air -= 1;
            } else {
                self.non_air += 1;
            }
        }
        old
    }

    fn palette_index(&mut self, state: BlockState) -> u16 {
        if let Some(pos) = self.palette.iter().position(|&s| s == state) {
            return pos as u16;
        }
        self.palette.push(state);
        if self.palette.len() > 1 << self.bits {
            self.grow_bits();
        }
        (self.palette.len() - 1) as u16
    }

    fn grow_bits(&mut self) {
        debug_assert!(self.bits < 8);
        let new_bits = self.bits + 1;
        let mut new_data = vec![0u64; long_count(new_bits)];
        for idx in 0..SECTION_VOLUME {
            let value = read_packed(&self.data, self.bits, idx);
            write_packed(&mut new_data, new_bits, idx, value);
        }
        self.bits = new_bits;
        self.data = new_data.into_boxed_slice();
        debug_assert!(self.bits <= 8);
    }

    pub fn non_air(&self) -> u16 {
        self.non_air
    }

    pub fn bits(&self) -> u8 {
        self.bits
    }

    pub fn palette(&self) -> &[BlockState] {
        &self.palette
    }

    pub fn data(&self) -> &[u64] {
        &self.data
    }

    pub fn heap_bytes(&self) -> usize {
        self.palette.len() * size_of::<BlockState>() + self.data.len() * size_of::<u64>()
    }

    pub fn from_raw(
        palette: Vec<BlockState>,
        bits: u8,
        data: Vec<u64>,
    ) -> Result<Self, SectionError> {
        if !(4..=8).contains(&bits) {
            return Err(SectionError::InvalidBits);
        }
        if palette.is_empty() || palette.len() > 1 << bits {
            return Err(SectionError::InvalidData);
        }
        if data.len() != long_count(bits) {
            return Err(SectionError::InvalidData);
        }
        for (i, state) in palette.iter().enumerate() {
            if !state.is_registered() {
                return Err(SectionError::UnknownBlock(state.0));
            }
            // Duplicates could fill all 256 slots and make a later `set` outgrow 8 bits.
            if palette[..i].contains(state) {
                return Err(SectionError::DuplicateBlock(state.0));
            }
        }
        let mut non_air = 0u16;
        for idx in 0..SECTION_VOLUME {
            let palette_idx = read_packed(&data, bits, idx);
            if palette_idx as usize >= palette.len() {
                return Err(SectionError::InvalidData);
            }
            if !palette[palette_idx as usize].is_air() {
                non_air += 1;
            }
        }
        Ok(Self {
            palette,
            bits,
            data: data.into_boxed_slice(),
            non_air,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn palette_grows_4_to_8_bits() {
        let mut section = Section::new_filled(BlockState::AIR);
        assert_eq!(section.bits(), 4);

        for i in 0..17 {
            let state = BlockState(i as u16);
            section.set(i as u8, 0, 0, state);
        }
        assert_eq!(section.bits(), 5);
        for i in 0..17 {
            assert_eq!(section.get(i as u8, 0, 0), BlockState(i as u16));
        }

        for i in 17..33 {
            let state = BlockState(i as u16);
            section.set((i - 17) as u8, 1, 0, state);
        }
        assert_eq!(section.bits(), 6);
        for i in 0..33 {
            let y = if i < 17 { 0 } else { 1 };
            let x = if i < 17 { i } else { i - 17 };
            assert_eq!(section.get(x as u8, y as u8, 0), BlockState(i as u16));
        }

        for i in 33..65 {
            let state = BlockState(i as u16);
            section.set((i - 33) as u8, 2, 0, state);
        }
        assert_eq!(section.bits(), 7);
        for i in 0..65 {
            let (y, x) = if i < 17 {
                (0, i)
            } else if i < 33 {
                (1, i - 17)
            } else {
                (2, i - 33)
            };
            assert_eq!(section.get(x as u8, y as u8, 0), BlockState(i as u16));
        }

        for i in 65..74 {
            let state = BlockState(i as u16);
            section.set((i - 65) as u8, 3, 0, state);
        }
        assert_eq!(section.bits(), 7);
        for i in 0..74 {
            let (y, x) = if i < 17 {
                (0, i)
            } else if i < 33 {
                (1, i - 17)
            } else if i < 65 {
                (2, i - 33)
            } else {
                (3, i - 65)
            };
            assert_eq!(section.get(x as u8, y as u8, 0), BlockState(i as u16));
        }
    }

    #[test]
    fn section_memory_logged() {
        for distinct in [4u16, 16, 74] {
            let mut section = Section::new_filled(BlockState::AIR);
            for i in 0..distinct {
                section.set((i % 16) as u8, ((i / 16) % 16) as u8, 0, BlockState(i));
            }
            eprintln!(
                "distinct={} bits={} heap_bytes={} size_of={}",
                distinct,
                section.bits(),
                section.heap_bytes(),
                size_of::<Section>()
            );
        }
        let bits4 = Section::new_filled(BlockState::AIR);
        assert_eq!(std::mem::size_of_val(bits4.data()), 2048);
    }

    proptest! {
        #[test]
        fn set_get_matches_model(ops in proptest::collection::vec((0u8..16, 0u8..16, 0u8..16, 0u16..74), 0..200)) {
            let mut section = Section::new_filled(BlockState::AIR);
            let mut model = vec![BlockState::AIR; SECTION_VOLUME];
            for (x, y, z, id) in ops {
                let state = BlockState(id);
                let idx = section_index(x, y, z);
                model[idx] = state;
                section.set(x, y, z, state);
                for (check_idx, expected) in model.iter().enumerate() {
                    let cx = (check_idx % 16) as u8;
                    let cz = ((check_idx / 16) % 16) as u8;
                    let cy = (check_idx / 256) as u8;
                    prop_assert_eq!(section.get(cx, cy, cz), *expected);
                }
                let expected_non_air = model.iter().filter(|s| !s.is_air()).count() as u16;
                prop_assert_eq!(section.non_air(), expected_non_air);
            }
        }
    }
}
