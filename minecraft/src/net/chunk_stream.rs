//! Decides which chunks a client should have, and paces sending them.

use std::collections::BTreeSet;

use sw_core::{ChunkPos, ChunkRect};
use sw_shard::view_radius;

/// The official server's guess until the client reports what it can handle.
const FIRST_BATCH: usize = 9;
const MAX_BATCH: usize = 64;

#[derive(Debug)]
pub struct ChunkStream {
    center: ChunkPos,
    radius: i32,
    /// Chunks asked of the world and still in range, whether or not they have arrived.
    watched: BTreeSet<ChunkPos>,
    loaded: BTreeSet<ChunkPos>,
    batch_size: usize,
    batch: Batch,
}

#[derive(Debug, PartialEq, Eq)]
enum Batch {
    /// The client is ready for more.
    Idle,
    /// Waiting for chunks from the world. The client has been sent `sent` so far.
    Filling { missing: usize, sent: u32 },
    /// Waiting for the client to say it has processed the last batch.
    Unacknowledged,
}

/// What to send the client for a chunk that arrived from the world.
#[derive(Debug, PartialEq, Eq)]
pub struct Arrival {
    /// The client needs this chunk. False if it moved out of range in the meantime.
    pub wanted: bool,
    pub starts_batch: bool,
    /// The size of the batch, if this completes it.
    pub finishes_batch: Option<u32>,
}

impl ChunkStream {
    pub fn new(center: ChunkPos, view_distance: u8) -> Self {
        Self {
            center,
            radius: view_radius(view_distance),
            watched: BTreeSet::new(),
            loaded: BTreeSet::new(),
            batch_size: FIRST_BATCH,
            batch: Batch::Idle,
        }
    }

    pub fn center(&self) -> ChunkPos {
        self.center
    }

    pub fn is_loaded(&self, chunk: ChunkPos) -> bool {
        self.loaded.contains(&chunk)
    }

    /// Moves the view and returns the chunks that are no longer in it.
    pub fn recenter(&mut self, center: ChunkPos) -> Vec<ChunkPos> {
        self.center = center;
        self.drop_out_of_view()
    }

    /// Resizes the view and returns the chunks that are no longer in it.
    pub fn resize(&mut self, view_distance: u8) -> Vec<ChunkPos> {
        self.radius = view_radius(view_distance);
        self.drop_out_of_view()
    }

    fn drop_out_of_view(&mut self) -> Vec<ChunkPos> {
        let view = self.view();
        let dropped: Vec<ChunkPos> = self
            .watched
            .iter()
            .copied()
            .filter(|&chunk| !view.contains(chunk))
            .collect();
        for chunk in &dropped {
            self.watched.remove(chunk);
            self.loaded.remove(chunk);
        }
        dropped
    }

    /// The next chunks to ask the world for, nearest first. Empty while a batch is in progress.
    pub fn next_batch(&mut self) -> Vec<ChunkPos> {
        if self.batch != Batch::Idle {
            return Vec::new();
        }
        let mut chunks: Vec<ChunkPos> = self
            .view()
            .iter()
            .filter(|chunk| !self.watched.contains(chunk))
            .collect();
        chunks.sort_by_key(|chunk| {
            let (dx, dz) = (chunk.x - self.center.x, chunk.z - self.center.z);
            dx * dx + dz * dz
        });
        chunks.truncate(self.batch_size);
        if !chunks.is_empty() {
            self.batch = Batch::Filling {
                missing: chunks.len(),
                sent: 0,
            };
            self.watched.extend(&chunks);
        }
        chunks
    }

    pub fn arrived(&mut self, chunk: ChunkPos) -> Arrival {
        let wanted = self.watched.contains(&chunk);
        if wanted {
            self.loaded.insert(chunk);
        }
        let Batch::Filling { missing, sent } = &mut self.batch else {
            return Arrival {
                wanted: false,
                starts_batch: false,
                finishes_batch: None,
            };
        };
        let starts_batch = wanted && *sent == 0;
        *missing -= 1;
        *sent += u32::from(wanted);
        let (missing, sent) = (*missing, *sent);
        if missing == 0 {
            self.batch = if sent == 0 {
                Batch::Idle
            } else {
                Batch::Unacknowledged
            };
        }
        Arrival {
            wanted,
            starts_batch,
            finishes_batch: (missing == 0 && sent > 0).then_some(sent),
        }
    }

    /// The world will not send this chunk. It is asked for again if it is still in view.
    pub fn refused(&mut self, chunk: ChunkPos) -> Arrival {
        self.watched.remove(&chunk);
        self.arrived(chunk)
    }

    pub fn acknowledged(&mut self, chunks_per_tick: f32) {
        if self.batch == Batch::Unacknowledged {
            self.batch = Batch::Idle;
            // The cast turns NaN and negative numbers into 0.
            self.batch_size = (chunks_per_tick as usize).clamp(1, MAX_BATCH);
        }
    }

    fn view(&self) -> ChunkRect {
        let ChunkPos { x, z } = self.center;
        ChunkRect::new(x, z, x + 1, z + 1).expand(self.radius)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream() -> ChunkStream {
        ChunkStream::new(ChunkPos::new(0, 0), 2)
    }

    /// Runs batches until nothing is left to load, and returns the chunks sent.
    fn load_all(stream: &mut ChunkStream) -> usize {
        let mut total = 0;
        loop {
            let batch = stream.next_batch();
            if batch.is_empty() {
                return total;
            }
            for (i, &chunk) in batch.iter().enumerate() {
                let arrival = stream.arrived(chunk);
                assert!(arrival.wanted);
                assert_eq!(arrival.starts_batch, i == 0);
                let is_last = i + 1 == batch.len();
                assert_eq!(
                    arrival.finishes_batch,
                    is_last.then_some(batch.len() as u32)
                );
            }
            assert!(stream.next_batch().is_empty(), "must wait for the client");
            stream.acknowledged(5.0);
            total += batch.len();
        }
    }

    #[test]
    fn loads_the_view_nearest_first() {
        let mut stream = stream();
        assert_eq!(stream.next_batch()[0], ChunkPos::new(0, 0));
        assert_eq!(load_all(&mut self::stream()), 7 * 7);
    }

    #[test]
    fn moving_swaps_one_edge_for_the_other() {
        let mut stream = stream();
        load_all(&mut stream);
        let dropped = stream.recenter(ChunkPos::new(1, 0));
        assert_eq!(dropped.len(), 7);
        assert!(dropped.iter().all(|chunk| chunk.x == -3));
        assert!(!stream.is_loaded(ChunkPos::new(-3, 0)));
        assert_eq!(load_all(&mut stream), 7);
        assert!(stream.is_loaded(ChunkPos::new(4, 0)));
    }

    #[test]
    fn a_smaller_view_drops_the_outer_ring() {
        let mut stream = stream();
        load_all(&mut stream);
        assert_eq!(stream.resize(1).len(), 7 * 7 - 5 * 5);
        assert!(stream.next_batch().is_empty());
    }

    #[test]
    fn a_batch_that_went_out_of_range_does_not_block_the_next() {
        let mut stream = stream();
        let batch = stream.next_batch();
        stream.recenter(ChunkPos::new(100, 100));
        for chunk in batch {
            let arrival = stream.arrived(chunk);
            assert!(!arrival.wanted && arrival.finishes_batch.is_none());
        }
        assert!(!stream.next_batch().is_empty());
    }

    #[test]
    fn refused_chunks_are_not_counted_and_asked_for_again() {
        let mut stream = stream();
        let batch = stream.next_batch();
        let (refused, arriving) = batch.split_at(4);
        for &chunk in refused {
            let arrival = stream.refused(chunk);
            assert!(!arrival.wanted && !arrival.starts_batch);
        }
        let finished = arriving.iter().map(|&chunk| stream.arrived(chunk));
        assert_eq!(finished.last().unwrap().finishes_batch, Some(5));
        stream.acknowledged(5.0);
        assert_eq!(stream.next_batch()[..4], *refused);
    }

    #[test]
    fn a_batch_refused_completely_does_not_block_the_next() {
        let mut stream = stream();
        let batch = stream.next_batch();
        for &chunk in &batch {
            assert!(stream.refused(chunk).finishes_batch.is_none());
        }
        assert_eq!(stream.next_batch(), batch);
    }

    #[test]
    fn survives_nonsense_rates() {
        for (rate, expected) in [(f32::NAN, 1), (-5.0, 1), (f32::INFINITY, 49)] {
            let mut stream = stream();
            for chunk in stream.next_batch() {
                stream.arrived(chunk);
            }
            stream.acknowledged(rate);
            stream.recenter(ChunkPos::new(100, 100));
            assert_eq!(stream.next_batch().len(), expected, "{rate}");
        }
    }
}
