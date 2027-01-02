use std::ops::RangeInclusive;

use sw_core::{ChunkPos, ChunkRect, MortonKey, Tick};

use crate::error::StoreError;

pub(crate) const CHUNK_KEY_LEN: usize = 16;
pub(crate) type ChunkKey = [u8; CHUNK_KEY_LEN];

pub(crate) fn chunk_key(morton: MortonKey, tick: Tick) -> ChunkKey {
    let mut key = [0_u8; CHUNK_KEY_LEN];
    key[..8].copy_from_slice(&morton.to_bytes());
    key[8..].copy_from_slice(&tick.0.to_be_bytes());
    key
}

pub(crate) fn split_chunk_key(key: &ChunkKey) -> (MortonKey, Tick) {
    let key = u128::from_be_bytes(*key);
    (MortonKey((key >> 64) as u64), Tick(key as u64))
}

/// Parses a key read back from a backend that stores plain byte strings.
#[cfg(feature = "rocksdb")]
pub(crate) fn parse_chunk_key(bytes: &[u8]) -> Result<ChunkKey, StoreError> {
    bytes.try_into().map_err(|_| {
        StoreError::Codec(format!(
            "chunk key has {} bytes, expected {CHUNK_KEY_LEN}",
            bytes.len()
        ))
    })
}

#[cfg(feature = "rocksdb")]
pub(crate) fn meta_key(name: &str, tick: Tick) -> Vec<u8> {
    [b"meta:", name.as_bytes(), &tick.0.to_be_bytes()].concat()
}

/// Smallest key range holding every version of every chunk in `rect`, or `None` if it is empty.
/// Morton codes grow with both coordinates, so the extremes sit at two opposite corners.
pub(crate) fn rect_key_range(rect: ChunkRect) -> Option<RangeInclusive<ChunkKey>> {
    if rect.is_empty() {
        return None;
    }
    let min = ChunkPos::new(rect.x0, rect.z0).morton();
    let max = ChunkPos::new(rect.x1 - 1, rect.z1 - 1).morton();
    Some(chunk_key(min, Tick::ZERO)..=chunk_key(max, Tick(u64::MAX)))
}

/// Streams entries in ascending key order to `f`, keeping for each chunk in `rect` only the
/// newest version that is not after `max_tick`.
pub(crate) fn visit_latest_in_rect<V: AsRef<[u8]>>(
    entries: impl IntoIterator<Item = Result<(ChunkKey, V), StoreError>>,
    rect: ChunkRect,
    max_tick: Tick,
    f: &mut dyn FnMut(ChunkPos, Tick, &[u8]),
) -> Result<(), StoreError> {
    let mut newest: Option<(ChunkPos, Tick, V)> = None;
    for entry in entries {
        let (key, value) = entry?;
        let (morton, tick) = split_chunk_key(&key);
        let pos = morton.decode();
        if tick > max_tick || !rect.contains(pos) {
            continue;
        }
        if let Some((done, tick, value)) = newest.replace((pos, tick, value))
            && done != pos
        {
            f(done, tick, value.as_ref());
        }
    }
    if let Some((pos, tick, value)) = newest {
        f(pos, tick, value.as_ref());
    }
    Ok(())
}

/// Versions that a newer version before `keep_from` replaces. Keys must come in ascending order.
pub(crate) fn superseded_keys(
    keys: impl IntoIterator<Item = Result<ChunkKey, StoreError>>,
    keep_from: Tick,
) -> Result<Vec<ChunkKey>, StoreError> {
    let mut superseded = Vec::new();
    let mut previous: Option<ChunkKey> = None;
    for key in keys {
        let key = key?;
        let (morton, tick) = split_chunk_key(&key);
        if let Some(older) = previous.replace(key)
            && split_chunk_key(&older).0 == morton
            && tick < keep_from
        {
            superseded.push(older);
        }
    }
    Ok(superseded)
}
