//! Decides which chunks a client should have, and paces sending them.
//!
//! The pace is the official server's: as many chunks per tick as the client last asked for, without
//! waiting for it to acknowledge each batch. Waiting would make the pace depend on the distance to
//! the client, and a fast player would outrun their chunks.

use std::collections::BTreeSet;

use sw_core::{ChunkPos, ChunkRect};
use sw_shard::view_radius;

/// The official server's guess until the client reports what it can handle.
const FIRST_RATE: f32 = 9.0;
const MIN_RATE: f32 = 0.01;
const MAX_RATE: f32 = 64.0;
/// How many batches may be on their way, once the client has acknowledged one.
const MAX_UNACKNOWLEDGED: usize = 10;

#[derive(Debug)]
pub struct ChunkStream {
    center: ChunkPos,
    radius: i32,
    /// Chunks asked of the world and still in range, whether or not they have arrived.
    watched: BTreeSet<ChunkPos>,
    loaded: BTreeSet<ChunkPos>,
    /// Chunks per tick.
    rate: f32,
    /// How many chunks may be asked for now. Carries fractions over to the next tick.
    quota: f32,
    /// Requests that the world has not answered.
    unanswered: usize,
    unacknowledged: usize,
    max_unacknowledged: usize,
}

impl ChunkStream {
    pub fn new(center: ChunkPos, view_distance: u8) -> Self {
        Self {
            center,
            radius: view_radius(view_distance),
            watched: BTreeSet::new(),
            loaded: BTreeSet::new(),
            rate: FIRST_RATE,
            quota: 0.0,
            unanswered: 0,
            unacknowledged: 0,
            max_unacknowledged: 1,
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

    /// The next chunks to ask the world for, nearest first. To be called once per tick.
    pub fn next_requests(&mut self) -> Vec<ChunkPos> {
        // The world answers within a tick or two. If it does not, more requests would not help it.
        if self.unacknowledged >= self.max_unacknowledged || self.unanswered as f32 > self.rate {
            return Vec::new();
        }
        // Room for one chunk more than the rate, so that fractions are not lost.
        self.quota = (self.quota + self.rate).min(self.rate + 1.0);
        let view = self.view();
        if self.watched.len() as i32 == view.width() * view.height() {
            return Vec::new();
        }
        let mut chunks: Vec<ChunkPos> = view
            .iter()
            .filter(|chunk| !self.watched.contains(chunk))
            .collect();
        chunks.sort_by_key(|chunk| {
            let (dx, dz) = (chunk.x - self.center.x, chunk.z - self.center.z);
            dx * dx + dz * dz
        });
        chunks.truncate(self.quota as usize);
        self.quota -= chunks.len() as f32;
        self.unanswered += chunks.len();
        self.watched.extend(&chunks);
        chunks
    }

    /// A chunk came from the world. Returns whether the client still needs it.
    pub fn arrived(&mut self, chunk: ChunkPos) -> bool {
        self.unanswered -= 1;
        let wanted = self.watched.contains(&chunk);
        if wanted {
            self.loaded.insert(chunk);
        }
        wanted
    }

    /// The world will not send this chunk. It is asked for again if it is still in view.
    pub fn refused(&mut self, chunk: ChunkPos) {
        self.unanswered -= 1;
        self.watched.remove(&chunk);
    }

    /// A batch of chunks went out to the client.
    pub fn sent_batch(&mut self) {
        self.unacknowledged += 1;
    }

    /// The client has processed a batch.
    pub fn acknowledged(&mut self, chunks_per_tick: f32) {
        if self.unacknowledged == 0 {
            return;
        }
        self.unacknowledged -= 1;
        self.max_unacknowledged = MAX_UNACKNOWLEDGED;
        self.rate = if chunks_per_tick.is_nan() {
            MIN_RATE
        } else {
            chunks_per_tick.clamp(MIN_RATE, MAX_RATE)
        };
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

    /// The world answers at once, and all of it goes to the client as one batch.
    fn answer(stream: &mut ChunkStream, chunks: &[ChunkPos]) {
        for &chunk in chunks {
            assert!(stream.arrived(chunk));
        }
        if !chunks.is_empty() {
            stream.sent_batch();
        }
    }

    /// Loads the whole view with a client that answers at once. Returns the number of chunks.
    fn load_all(stream: &mut ChunkStream) -> usize {
        let mut total = 0;
        loop {
            let chunks = stream.next_requests();
            if chunks.is_empty() {
                return total;
            }
            answer(stream, &chunks);
            stream.acknowledged(5.0);
            total += chunks.len();
        }
    }

    #[test]
    fn loads_the_view_nearest_first() {
        let mut stream = stream();
        assert_eq!(stream.next_requests()[0], ChunkPos::new(0, 0));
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
        assert!(stream.next_requests().is_empty());
    }

    #[test]
    fn chunks_that_went_out_of_range_are_not_wanted() {
        let mut stream = stream();
        let asked = stream.next_requests();
        stream.recenter(ChunkPos::new(100, 100));
        for chunk in asked {
            assert!(!stream.arrived(chunk));
        }
        assert!(!stream.next_requests().is_empty());
    }

    #[test]
    fn refused_chunks_are_asked_for_again() {
        let mut stream = stream();
        let asked = stream.next_requests();
        for &chunk in &asked {
            stream.refused(chunk);
        }
        assert_eq!(stream.next_requests(), asked);
    }

    #[test]
    fn waits_for_the_first_acknowledgement_and_then_for_every_tenth() {
        let mut stream = ChunkStream::new(ChunkPos::new(0, 0), 10);
        let first = stream.next_requests();
        assert_eq!(first.len(), 9);
        answer(&mut stream, &first);
        assert!(stream.next_requests().is_empty());

        stream.acknowledged(4.0);
        for _ in 0..MAX_UNACKNOWLEDGED {
            let chunks = stream.next_requests();
            assert_eq!(chunks.len(), 4);
            answer(&mut stream, &chunks);
        }
        assert!(stream.next_requests().is_empty());
        stream.acknowledged(4.0);
        assert_eq!(stream.next_requests().len(), 4);
    }

    #[test]
    fn a_world_that_falls_behind_is_not_asked_for_more() {
        let mut stream = ChunkStream::new(ChunkPos::new(0, 0), 10);
        let asked: usize = (0..50).map(|_| stream.next_requests().len()).sum();
        assert_eq!(asked, 2 * 9);
    }

    #[test]
    fn keeps_to_the_rate_of_the_client() {
        for (rate, expected) in [
            (3.5, 35),
            (0.25, 2),
            (64.0, 520),
            (f32::INFINITY, 520),
            (f32::NAN, 0),
            (-5.0, 0),
        ] {
            let mut stream = ChunkStream::new(ChunkPos::new(0, 0), 10);
            let first = stream.next_requests();
            answer(&mut stream, &first);
            stream.acknowledged(rate);
            let mut sent = 0;
            for _ in 0..10 {
                let chunks = stream.next_requests();
                answer(&mut stream, &chunks);
                stream.acknowledged(rate);
                sent += chunks.len();
            }
            assert_eq!(sent, expected, "{rate}");
        }
    }

    #[test]
    fn acknowledging_what_was_not_sent_changes_nothing() {
        let mut stream = stream();
        stream.acknowledged(64.0);
        assert_eq!(stream.next_requests().len(), 9);
    }
}
