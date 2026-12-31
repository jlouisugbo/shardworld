//! Ticking all islands, in parallel or one after another, with the same result.
//!
//! `sw_verified::tick` splits and merges the world and proves that the order of the islands does
//! not matter. Rayon and the code in this file are not proved.
//!
//! Entities live inside their chunk, as `sw_world::Chunk` stores them, so they move with it and
//! need no split of their own.

use std::any::Any;
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};

use rayon::iter::{ParallelBridge, ParallelIterator};
use sw_core::ChunkPos;
use sw_verified::tick::{Piece, SplitError, split};
use thiserror::Error;

use crate::world::{key, position};
use crate::{ChunkMap, IslandPlan, IslandSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// On the current rayon pool. Use `ThreadPool::install` to choose another.
    Parallel,
    /// On the calling thread, in island-number order. The reference for `Parallel`.
    Sequential,
}

/// The chunks of one island's footprint. A tick can change them but not add or remove any.
pub struct IslandChunks<'a, T>(&'a mut [(u64, T)]);

impl<T> IslandChunks<'_, T> {
    /// `None` if `c` is outside the footprint.
    pub fn get(&self, c: ChunkPos) -> Option<&T> {
        self.find(c).map(|i| &self.0[i].1)
    }

    /// `None` if `c` is outside the footprint.
    pub fn get_mut(&mut self, c: ChunkPos) -> Option<&mut T> {
        self.find(c).map(|i| &mut self.0[i].1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (ChunkPos, &T)> {
        self.0.iter().map(|(key, chunk)| (position(*key), chunk))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (ChunkPos, &mut T)> {
        self.0
            .iter_mut()
            .map(|(key, chunk)| (position(*key), chunk))
    }

    fn find(&self, c: ChunkPos) -> Option<usize> {
        self.0.binary_search_by_key(&key(c), |(key, _)| *key).ok()
    }
}

/// The tick of this island panicked. Its chunks are back in the world as the panic left them,
/// possibly half ticked.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("the tick of island {island} panicked: {message}")]
pub struct IslandPanic {
    pub island: u32,
    pub message: String,
}

/// The plan does not fit the world. `build_islands` never makes such a plan from the positions
/// of the world it is used on.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum TickError {
    #[error("island {number} is at position {index} of the plan")]
    WrongNumber { index: usize, number: u32 },
    #[error("the schedule does not list every island exactly once")]
    BadSchedule,
    #[error("the footprint of island {island} is not strictly ascending")]
    FootprintNotSorted { island: usize },
    #[error("{0:?} is in a footprint but not loaded")]
    NotLoaded(ChunkPos),
    #[error("{0:?} is in two footprints")]
    Shared(ChunkPos),
}

/// Ticks every island of `plan` once and returns their outputs in island-number order.
///
/// On error no island was ticked and `world` is unchanged.
///
/// If a tick panics, the other islands still tick, every chunk goes back into the world, and the
/// output of that island is an `IslandPanic`. The world is then complete, but the chunks of that
/// island may be inconsistent. The caller has to stop the shard or restore them.
///
/// Both modes give the same world and outputs if `tick` depends only on its arguments and on data
/// that nobody changes meanwhile. It must not read clocks, thread ids, atomics, locks or a shared
/// random generator. Random numbers must come from the seed, the tick and the island or entity.
pub fn tick_islands<T: Send, O: Send>(
    world: &mut ChunkMap<T>,
    plan: &IslandPlan,
    mode: Mode,
    tick: impl Fn(&IslandSpec, &mut IslandChunks<'_, T>) -> O + Sync,
) -> Result<Vec<Result<O, IslandPanic>>, TickError> {
    check_numbers(plan)?;
    let footprints = plan
        .islands
        .iter()
        .map(|island| island.footprint.iter().copied().map(key).collect())
        .collect();
    let (split, mut pieces) = match split(mem::take(&mut world.0), footprints) {
        Ok(parts) => parts,
        Err((error, whole)) => {
            world.0 = whole;
            return Err(error.into());
        }
    };

    let run = |(n, mut piece): (usize, Piece<T>)| {
        let island = &plan.islands[n];
        let mut chunks = IslandChunks(&mut piece);
        let output = catch_unwind(AssertUnwindSafe(|| tick(island, &mut chunks)));
        let output = output.map_err(|panic| IslandPanic {
            island: island.number,
            message: message(&*panic),
        });
        (n, piece, output)
    };
    let mut done: Vec<_> = match mode {
        // `par_bridge` hands out the islands in this order, one to each worker that is free.
        // `into_par_iter` would cut the schedule into halves and start in the middle of it.
        Mode::Parallel => plan
            .schedule
            .iter()
            .map(|n| (*n as usize, mem::take(&mut pieces[*n as usize])))
            .par_bridge()
            .map(run)
            .collect(),
        Mode::Sequential => pieces.into_iter().enumerate().map(run).collect(),
    };
    done.sort_unstable_by_key(|(n, ..)| *n);

    let (pieces, outputs) = done
        .into_iter()
        .map(|(_, piece, output)| (piece, output))
        .unzip();
    match split.merge(pieces) {
        Ok(whole) => world.0 = whole,
        Err((mismatch, ..)) => unreachable!("a tick cannot change keys, but {mismatch:?}"),
    }
    Ok(outputs)
}

fn check_numbers(plan: &IslandPlan) -> Result<(), TickError> {
    for (index, island) in plan.islands.iter().enumerate() {
        if island.number as usize != index {
            return Err(TickError::WrongNumber {
                index,
                number: island.number,
            });
        }
    }
    let mut scheduled = vec![false; plan.islands.len()];
    for n in &plan.schedule {
        match scheduled.get_mut(*n as usize) {
            Some(seen) if !*seen => *seen = true,
            _ => return Err(TickError::BadSchedule),
        }
    }
    if scheduled.contains(&false) {
        return Err(TickError::BadSchedule);
    }
    Ok(())
}

fn message(panic: &(dyn Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        "no message".to_owned()
    }
}

impl From<SplitError> for TickError {
    fn from(error: SplitError) -> Self {
        match error {
            SplitError::NotAscending { island } => Self::FootprintNotSorted { island },
            SplitError::NotLoaded { id } => Self::NotLoaded(position(id)),
            SplitError::Shared { id } => Self::Shared(position(id)),
        }
    }
}
