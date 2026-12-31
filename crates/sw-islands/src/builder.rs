use std::cmp::Reverse;

use sw_core::{ChunkPos, ChunkRect};
use sw_verified::islands::{self, Invalid, Islands, Pos, Scratch};
use sw_verified::layout::Rect;
use thiserror::Error;

/// Chunks that are ticked together by one worker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IslandSpec {
    /// Position in `IslandPlan::islands`. Islands are numbered by their smallest active chunk.
    pub number: u32,
    /// Chunks to tick, sorted.
    pub active: Vec<ChunkPos>,
    /// Chunks the island may write, sorted: the owned, loaded chunks within the buffer distance
    /// of an active one. No other island's footprint shares any of them.
    pub footprint: Vec<ChunkPos>,
    pub weight: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IslandPlan {
    pub islands: Vec<IslandSpec>,
    /// Island numbers, heaviest first.
    pub schedule: Vec<u32>,
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum BuildError {
    #[error("the island buffer distance is negative")]
    NegativeBuffer,
    #[error("there are too many active chunks")]
    TooManyActive,
    #[error("the active chunks are not strictly ascending")]
    ActiveNotSorted,
    #[error("the loaded chunks are not strictly ascending")]
    LoadedNotSorted,
}

/// Buffers kept between ticks, so that building islands stops allocating after warm-up.
#[derive(Default)]
pub struct BuilderScratch {
    active: Vec<Pos>,
    loaded: Vec<Pos>,
    islands: Islands,
    core: Scratch,
    spare: Vec<IslandSpec>,
}

/// Groups the active chunks into islands whose footprints never overlap. `sw_verified::islands`
/// makes and proves the grouping. This function converts types and adds weights.
///
/// `active` and `loaded` must be strictly ascending. `b` is the buffer distance in chunks. On
/// error `out` is left empty.
pub fn build_islands(
    active: &[ChunkPos],
    b: i32,
    owned: ChunkRect,
    loaded: impl IntoIterator<Item = ChunkPos>,
    weight_of: &dyn Fn(ChunkPos) -> u64,
    scratch: &mut BuilderScratch,
    out: &mut IslandPlan,
) -> Result<(), BuildError> {
    out.schedule.clear();
    // Reversed, so that each island gets back the buffers it had last time.
    scratch.spare.extend(out.islands.drain(..).rev());
    refill(&mut scratch.active, active.iter().copied().map(to_pos));
    refill(&mut scratch.loaded, loaded.into_iter().map(to_pos));

    islands::build(
        &scratch.active,
        b,
        Rect {
            x0: owned.x0,
            z0: owned.z0,
            x1: owned.x1,
            z1: owned.z1,
        },
        &scratch.loaded,
        &mut scratch.core,
        &mut scratch.islands,
    )
    .map_err(|invalid| match invalid {
        Invalid::NegativeBuffer => BuildError::NegativeBuffer,
        Invalid::TooManyActive => BuildError::TooManyActive,
        Invalid::ActiveNotSorted => BuildError::ActiveNotSorted,
        Invalid::LoadedNotSorted => BuildError::LoadedNotSorted,
    })?;

    let Islands { active, footprint } = &scratch.islands;
    for (number, (active, footprint)) in (0..).zip(active.iter().zip(footprint)) {
        let mut island = scratch.spare.pop().unwrap_or_default();
        island.number = number;
        refill(&mut island.active, active.iter().copied().map(to_chunk));
        refill(
            &mut island.footprint,
            footprint.iter().copied().map(to_chunk),
        );
        island.weight = island
            .active
            .iter()
            .fold(0, |sum, c| sum.saturating_add(weight_of(*c)));
        out.schedule.push(number);
        out.islands.push(island);
    }
    let islands = &out.islands;
    out.schedule
        .sort_unstable_by_key(|n| (Reverse(islands[*n as usize].weight), *n));
    Ok(())
}

fn refill<T>(buffer: &mut Vec<T>, items: impl Iterator<Item = T>) {
    buffer.clear();
    buffer.extend(items);
}

fn to_pos(c: ChunkPos) -> Pos {
    Pos { x: c.x, z: c.z }
}

fn to_chunk(p: Pos) -> ChunkPos {
    ChunkPos::new(p.x, p.z)
}
