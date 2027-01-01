//! The contents of a chunk's file. All numbers are little-endian.
//!
//! ```text
//! header   magic "SWCHUNK\n", version u32, payload length u32, XXH3-64 of the payload u64
//! payload  chunk x i32, chunk z i32, lowest block y i32, height in blocks u32,
//!          number of states u16, then each state's name: length u8, UTF-8
//!          runs of equal blocks until the end: length u32, index of the state u16
//! ```
//!
//! Blocks are ordered by y, then z, then x. The header must stay as it is in later versions, so that
//! this one can tell that a file is newer.

use std::iter;

use sw_core::{BlockPos, CHUNK_SIZE, ChunkPos, LocalBlockPos, ValidatedConfig};
use sw_shard::ChunkSnapshot;
use sw_world::{BlockState, Chunk};
use thiserror::Error;
use xxhash_rust::xxh3::xxh3_64;

use crate::blocks;

const MAGIC: [u8; 8] = *b"SWCHUNK\n";
const VERSION: u32 = 1;
pub const HEADER_LENGTH: usize = 24;
const LAYER: u32 = (CHUNK_SIZE * CHUNK_SIZE) as u32;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FormatError {
    #[error("it does not start like a chunk's file")]
    NotAChunk,
    #[error("it has format version {0}, and this server only knows versions up to {VERSION}")]
    NewerVersion(u32),
    #[error("it is {actual} bytes long instead of {expected}")]
    Length { expected: u64, actual: u64 },
    #[error("it is larger than a chunk of this world can be")]
    TooLarge,
    #[error("its checksum does not match its contents")]
    Checksum,
    #[error("it contains {0}")]
    Malformed(&'static str),
    #[error("it contains the block {0:?}, which this server does not know")]
    UnknownBlock(String),
    #[error("it is the file of chunk {} {}", .0.x, .0.z)]
    OtherChunk(ChunkPos),
    #[error(
        "its blocks start at y = {min_y} and are {height} high, unlike those of the configured world"
    )]
    OtherHeight { min_y: i32, height: u32 },
    #[error("it is outside the configured world")]
    OutsideWorld,
}

pub struct Header {
    pub payload_length: usize,
    checksum: u64,
}

impl Header {
    /// `file_length` is that of the whole file. The result's length is safe to allocate.
    pub fn parse(
        bytes: &[u8; HEADER_LENGTH],
        file_length: u64,
        cfg: &ValidatedConfig,
    ) -> Result<Self, FormatError> {
        let mut reader = Reader(bytes);
        if reader.take()? != MAGIC {
            return Err(FormatError::NotAChunk);
        }
        match u32::from_le_bytes(reader.take()?) {
            VERSION => {}
            newer if newer > VERSION => return Err(FormatError::NewerVersion(newer)),
            _ => return Err(FormatError::Malformed("an impossible version")),
        }
        let payload_length = u32::from_le_bytes(reader.take()?);
        let expected = HEADER_LENGTH as u64 + u64::from(payload_length);
        if file_length != expected {
            return Err(FormatError::Length {
                expected,
                actual: file_length,
            });
        }
        let payload_length = payload_length as usize;
        if payload_length > max_payload(cfg) {
            return Err(FormatError::TooLarge);
        }
        Ok(Self {
            payload_length,
            checksum: u64::from_le_bytes(reader.take()?),
        })
    }
}

/// With a run for every block, and every state there is room for.
fn max_payload(cfg: &ValidatedConfig) -> usize {
    let blocks = LAYER as usize * cfg.world.height_blocks as usize;
    18 + usize::from(u16::MAX) * 256 + 6 * blocks
}

pub fn encode(chunk: &ChunkSnapshot, min_y: i32) -> Vec<u8> {
    let mut states: Vec<BlockState> = Vec::new();
    let mut runs: Vec<(u32, u16)> = Vec::new();
    for section in &*chunk.sections {
        for (y, z, x) in positions(16) {
            let state = section.get(x, y as u8, z);
            let known = states.iter().position(|&known| known == state);
            let index = known.unwrap_or_else(|| {
                states.push(state);
                states.len() - 1
            }) as u16;
            match runs.last_mut() {
                Some((length, last)) if *last == index => *length += 1,
                _ => runs.push((1, index)),
            }
        }
    }

    let mut payload = Vec::new();
    payload.extend(chunk.pos.x.to_le_bytes());
    payload.extend(chunk.pos.z.to_le_bytes());
    payload.extend(min_y.to_le_bytes());
    payload.extend((16 * chunk.sections.len() as u32).to_le_bytes());
    payload.extend((states.len() as u16).to_le_bytes());
    for state in states {
        let name = blocks::saved_name(state);
        payload.push(name.len() as u8);
        payload.extend(name.as_bytes());
    }
    for (length, index) in runs {
        payload.extend(length.to_le_bytes());
        payload.extend(index.to_le_bytes());
    }

    let mut file = Vec::with_capacity(HEADER_LENGTH + payload.len());
    file.extend(MAGIC);
    file.extend(VERSION.to_le_bytes());
    file.extend((payload.len() as u32).to_le_bytes());
    file.extend(xxh3_64(&payload).to_le_bytes());
    file.extend(payload);
    file
}

/// The chunk in `payload`, which must be the one at `pos`.
pub fn decode(
    header: &Header,
    payload: &[u8],
    pos: ChunkPos,
    cfg: &ValidatedConfig,
) -> Result<Chunk, FormatError> {
    if xxh3_64(payload) != header.checksum {
        return Err(FormatError::Checksum);
    }
    let mut reader = Reader(payload);
    let mut i32 = || reader.take().map(i32::from_le_bytes);
    let found = ChunkPos::new(i32()?, i32()?);
    if found != pos {
        return Err(FormatError::OtherChunk(found));
    }
    if !cfg.layout().world_rect().contains(pos) {
        return Err(FormatError::OutsideWorld);
    }
    let min_y = i32()?;
    let height = u32::from_le_bytes(reader.take()?);
    if (min_y, height) != (cfg.world.min_y, cfg.world.height_blocks as u32) {
        return Err(FormatError::OtherHeight { min_y, height });
    }

    let mut states = Vec::new();
    for _ in 0..u16::from_le_bytes(reader.take()?) {
        let [length] = reader.take()?;
        let name = String::from_utf8_lossy(reader.bytes(length.into())?);
        let state = blocks::from_saved_name(&name);
        states.push(state.ok_or_else(|| FormatError::UnknownBlock(name.into_owned()))?);
    }

    let mut chunk = Chunk::new_empty(pos, cfg);
    let mut rest = positions(height);
    while !reader.0.is_empty() {
        let length = u32::from_le_bytes(reader.take()?) as usize;
        let index = u16::from_le_bytes(reader.take()?);
        let state = states.get(usize::from(index));
        let &state = state.ok_or(FormatError::Malformed("a block without a name"))?;
        let mut left = length;
        for (y, z, x) in rest.by_ref().take(length) {
            left -= 1;
            if !state.is_air() {
                let y = min_y + y as i32;
                let local = LocalBlockPos { x, y, z };
                chunk.set(BlockPos::from_chunk_local(pos, local), state);
            }
        }
        if left > 0 {
            return Err(FormatError::Malformed("too many blocks"));
        }
    }
    if rest.next().is_some() {
        return Err(FormatError::Malformed("too few blocks"));
    }
    Ok(chunk)
}

/// (y, z, x) of all blocks in the order of the file.
fn positions(height: u32) -> impl Iterator<Item = (u32, u8, u8)> {
    let size = CHUNK_SIZE as u8;
    (0..height).flat_map(move |y| {
        (0..size).flat_map(move |z| {
            iter::repeat((y, z))
                .zip(0..size)
                .map(|((y, z), x)| (y, z, x))
        })
    })
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], FormatError> {
        let (&taken, rest) = self.0.split_first_chunk().ok_or(ENDS_EARLY)?;
        self.0 = rest;
        Ok(taken)
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], FormatError> {
        let (taken, rest) = self.0.split_at_checked(length).ok_or(ENDS_EARLY)?;
        self.0 = rest;
        Ok(taken)
    }
}

const ENDS_EARLY: FormatError = FormatError::Malformed("less than it announces");
