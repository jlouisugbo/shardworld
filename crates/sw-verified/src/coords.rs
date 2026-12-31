//! Block to chunk coordinate conversion.

use vstd::prelude::*;

verus! {

pub const CHUNK_SIZE: i32 = 16;

/// Chunk coordinate of a block coordinate, rounding toward negative infinity.
pub fn chunk_of(block: i32) -> (chunk: i32)
    ensures
        chunk == block as int / CHUNK_SIZE as int,
{
    if block >= 0 {
        block / CHUNK_SIZE
    } else {
        -1 - (-1 - block) / CHUNK_SIZE
    }
}

/// Offset of a block inside its chunk. With `chunk_of` it determines the block exactly.
pub fn local_of(block: i32) -> (local: u8)
    ensures
        local < CHUNK_SIZE,
        block == (block as int / CHUNK_SIZE as int) * CHUNK_SIZE + local,
{
    (block - chunk_of(block) * CHUNK_SIZE) as u8
}

} // verus!
