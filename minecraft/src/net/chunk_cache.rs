//! Encoded chunks, kept for the next client that needs the same blocks.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use azalea_protocol::packets::Packet;
use azalea_protocol::packets::game::ClientboundGamePacket;
use azalea_protocol::write::{PacketEncodeError, serialize_packet};
use sw_world::Section;

use super::{chunk_encoding, registries};
use crate::world::ChunkSnapshot;

/// Enough for about 2000 flat chunks. Four players who share nothing see as many.
const MAX_BYTES: usize = 16 << 20;
/// Where a chunk packet says which chunk it is: two big-endian integers after the packet's id, which
/// takes one byte. Nothing else in it depends on the position.
const POSITION: Range<usize> = 1..9;

/// Shared by all connections.
pub struct ChunkCache {
    biome: u32,
    max_bytes: usize,
    entries: Mutex<Entries>,
}

#[derive(Default)]
struct Entries {
    /// By the address of the sections.
    packets: BTreeMap<usize, Entry>,
    /// Oldest first.
    order: VecDeque<usize>,
    bytes: usize,
}

struct Entry {
    packet: Arc<[u8]>,
    /// Sections behind an `Arc` never change, and no others can get their address while this exists.
    /// Since it is weak, it neither keeps the blocks in memory nor makes the next change copy them.
    _address: Weak<[Section]>,
}

impl ChunkCache {
    pub fn new() -> Self {
        Self::with_capacity(MAX_BYTES)
    }

    fn with_capacity(max_bytes: usize) -> Self {
        Self {
            biome: registries::plains_id(),
            max_bytes,
            entries: Mutex::default(),
        }
    }

    /// The whole packet, starting with its id.
    pub fn packet(&self, chunk: &ChunkSnapshot) -> Result<Vec<u8>, PacketEncodeError> {
        let address = Arc::as_ptr(&chunk.sections).addr();
        let known = self.lock(|entries| {
            let entry = entries.packets.get(&address)?;
            Some(Arc::clone(&entry.packet))
        });
        let packet = match known {
            Some(packet) => packet,
            None => {
                let packet = self.encode(chunk)?;
                self.lock(|entries| entries.insert(address, chunk, &packet, self.max_bytes));
                packet
            }
        };
        let mut packet = packet.to_vec();
        let (x, z) = (chunk.pos.x.to_be_bytes(), chunk.pos.z.to_be_bytes());
        packet[POSITION].copy_from_slice(&[x, z].concat());
        Ok(packet)
    }

    fn encode(&self, chunk: &ChunkSnapshot) -> Result<Arc<[u8]>, PacketEncodeError> {
        let packet: ClientboundGamePacket =
            chunk_encoding::encode(chunk, self.biome).into_variant();
        Ok(serialize_packet(registries::context(), &packet)?.into())
    }

    fn lock<T>(&self, run: impl FnOnce(&mut Entries) -> T) -> T {
        // A panic between two changes can only make the cache forget something.
        run(&mut self.entries.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Entries {
    fn insert(
        &mut self,
        address: usize,
        chunk: &ChunkSnapshot,
        packet: &Arc<[u8]>,
        max_bytes: usize,
    ) {
        let entry = Entry {
            packet: Arc::clone(packet),
            _address: Arc::downgrade(&chunk.sections),
        };
        // Another connection may have encoded the same chunk in the meantime.
        if self.packets.insert(address, entry).is_none() {
            self.order.push_back(address);
            self.bytes += packet.len();
        }
        while self.bytes > max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                return;
            };
            if let Some(entry) = self.packets.remove(&oldest) {
                self.bytes -= entry.packet.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use sw_core::ChunkPos;
    use sw_world::BlockState;

    fn ground() -> Arc<[Section]> {
        let mut sections = vec![Section::new_filled(BlockState::AIR); 24];
        for (i, state) in [BlockState::BEDROCK, BlockState::DIRT, BlockState::SAND]
            .into_iter()
            .enumerate()
        {
            for column in 0..=255 {
                sections[0].set(column % 16, i as u8, column / 16, state);
            }
        }
        sections.into()
    }

    fn at(x: i32, z: i32, sections: &Arc<[Section]>) -> ChunkSnapshot {
        ChunkSnapshot {
            pos: ChunkPos::new(x, z),
            sections: Arc::clone(sections),
        }
    }

    fn encoded_alone(chunk: &ChunkSnapshot) -> Vec<u8> {
        let packet = chunk_encoding::encode(chunk, registries::plains_id());
        let packet: ClientboundGamePacket = packet.into_variant();
        serialize_packet(registries::context(), &packet)
            .unwrap()
            .into_vec()
    }

    #[test]
    fn packets_are_the_same_as_without_the_cache() {
        let cache = ChunkCache::new();
        let mut sections = ground();
        for state in [BlockState::SAND, BlockState::STONE, BlockState::AIR] {
            Arc::make_mut(&mut sections)[2].set(1, 2, 3, state);
            for (x, z) in [(0, 0), (-1, 287), (i32::MAX, i32::MIN)] {
                let chunk = at(x, z, &sections);
                assert_eq!(cache.packet(&chunk).unwrap(), encoded_alone(&chunk));
            }
        }
        assert_eq!(cache.lock(|entries| entries.packets.len()), 3);
    }

    #[test]
    fn forgets_the_oldest_when_full() {
        let size = encoded_alone(&at(0, 0, &ground())).len();
        let cache = ChunkCache::with_capacity(3 * size);
        let chunks: Vec<_> = (0..10).map(|x| at(x, 0, &ground())).collect();
        for chunk in chunks.iter().chain(&chunks) {
            assert_eq!(cache.packet(chunk).unwrap(), encoded_alone(chunk));
            cache.lock(|entries| {
                assert!(entries.bytes <= 3 * size);
                assert_eq!(entries.bytes, entries.packets.len() * size);
                assert_eq!(entries.order.len(), entries.packets.len());
            });
        }
    }

    /// Run with `cargo test --release encoding_cost -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn encoding_cost() {
        const ROUNDS: u32 = 20_000;
        let chunk = at(5, 6, &ground());
        let cache = ChunkCache::new();
        let time = |name, run: &dyn Fn() -> usize| {
            let start = Instant::now();
            let bytes: usize = (0..ROUNDS).map(|_| run()).sum();
            let each = start.elapsed() / ROUNDS;
            println!(
                "{name}: {each:?} per chunk of {} bytes",
                bytes / ROUNDS as usize
            );
        };
        for _ in 0..5 {
            time("encoded", &|| encoded_alone(&chunk).len());
            time("cached", &|| cache.packet(&chunk).unwrap().len());
        }
    }
}
