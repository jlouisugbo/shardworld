use std::collections::BTreeMap;
use std::io::Read;

use bincode::serde::{decode_from_slice, encode_to_vec};
use serde::{Deserialize, Serialize};
use sw_core::{CHUNK_SIZE, ChunkPos, LocalBlockPos, SECTION_HEIGHT, ValidatedConfig};
use thiserror::Error;

use crate::block::BlockState;
use crate::chunk::{BlockEntity, Chunk, ScheduledUpdate};
use crate::entity::Entity;
use crate::section::{Section, SectionError};

const MAGIC: &[u8; 4] = b"SWCK";
const VERSION: u16 = 1;
/// Safety bound on one decompressed record; a real chunk stays far below 1 MiB.
const MAX_PAYLOAD_BYTES: usize = 64 << 20;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CodecError {
    #[error("too short")]
    TooShort,
    #[error("bad magic")]
    BadMagic,
    #[error("unsupported version {0}")]
    BadVersion(u16),
    #[error("zstd: {0}")]
    Zstd(String),
    #[error("bincode: {0}")]
    Bincode(String),
    #[error("section: {0}")]
    Section(#[from] SectionError),
    #[error("decompressed record exceeds {MAX_PAYLOAD_BYTES} bytes")]
    TooLarge,
    #[error("trailing bytes after the record")]
    TrailingBytes,
    #[error("chunk position {0:?} has no valid block coordinates")]
    Position(ChunkPos),
    #[error("min_y {min_y} with {sections} sections does not match the world height")]
    Height { min_y: i32, sections: usize },
    #[error("block entity position {0:?} is outside its chunk")]
    LocalPosition(LocalBlockPos),
    #[error("duplicate {0}")]
    Duplicate(&'static str),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SectionRecord {
    pub bits: u8,
    pub palette: Vec<u16>,
    pub data: Vec<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChunkRecord {
    pub version: u16,
    pub pos: ChunkPos,
    pub min_y: i32,
    pub sections: Vec<SectionRecord>,
    pub block_entities: Vec<(LocalBlockPos, BlockEntity)>,
    pub scheduled: Vec<ScheduledUpdate>,
    pub next_seq: u64,
    pub entities: Vec<Entity>,
}

pub fn sections_of(c: &Chunk) -> Vec<SectionRecord> {
    c.sections()
        .iter()
        .map(|s| SectionRecord {
            bits: s.bits(),
            palette: s.palette().iter().map(|b| b.0).collect(),
            data: s.data().to_vec(),
        })
        .collect()
}

pub fn chunk_from_sections(
    pos: ChunkPos,
    min_y: i32,
    sections: Vec<SectionRecord>,
) -> Result<Chunk, CodecError> {
    chunk_from_record(ChunkRecord {
        version: VERSION,
        pos,
        min_y,
        sections,
        block_entities: Vec::new(),
        scheduled: Vec::new(),
        next_seq: 0,
        entities: Vec::new(),
    })
}

fn chunk_from_record(record: ChunkRecord) -> Result<Chunk, CodecError> {
    let ChunkRecord {
        version,
        pos,
        min_y,
        sections,
        block_entities,
        scheduled,
        next_seq,
        entities,
    } = record;
    if version != VERSION {
        return Err(CodecError::BadVersion(version));
    }
    check_position(pos)?;
    check_height(min_y, sections.len())?;
    if let Some((local, _)) = block_entities
        .iter()
        .find(|(p, _)| i32::from(p.x.max(p.z)) >= CHUNK_SIZE)
    {
        return Err(CodecError::LocalPosition(*local));
    }
    if let Some(block) = entities
        .iter()
        .filter_map(|e| e.block)
        .find(|b| !b.is_registered())
    {
        return Err(SectionError::UnknownBlock(block.0).into());
    }
    let sections = sections
        .into_iter()
        .map(|r| {
            let palette = r.palette.into_iter().map(BlockState).collect();
            Section::from_raw(palette, r.bits, r.data)
        })
        .collect::<Result<_, _>>()?;
    let mut chunk = Chunk::from_parts(
        pos,
        min_y,
        sections,
        Box::new([min_y as i16; 256]),
        unique_map("block entity", block_entities)?,
        scheduled.into_iter().collect(),
        next_seq,
        unique_map("entity", entities.into_iter().map(|e| (e.id, e)))?,
        u32::MAX,
    );
    chunk.rebuild_heightmap();
    Ok(chunk)
}

fn check_position(pos: ChunkPos) -> Result<(), CodecError> {
    let blocks = i32::MIN / CHUNK_SIZE..=i32::MAX / CHUNK_SIZE;
    if blocks.contains(&pos.x) && blocks.contains(&pos.z) {
        Ok(())
    } else {
        Err(CodecError::Position(pos))
    }
}

/// Heights must fit the chunk's `i16` heightmap.
fn check_height(min_y: i32, sections: usize) -> Result<(), CodecError> {
    let fits = i32::try_from(sections)
        .ok()
        .and_then(|n| n.checked_mul(SECTION_HEIGHT))
        .and_then(|height| min_y.checked_add(height))
        .is_some_and(|max_y| i16::try_from(min_y).is_ok() && i16::try_from(max_y).is_ok());
    if fits {
        Ok(())
    } else {
        Err(CodecError::Height { min_y, sections })
    }
}

fn unique_map<K: Ord, V>(
    what: &'static str,
    items: impl IntoIterator<Item = (K, V)>,
) -> Result<BTreeMap<K, V>, CodecError> {
    let mut map = BTreeMap::new();
    for (key, value) in items {
        if map.insert(key, value).is_some() {
            return Err(CodecError::Duplicate(what));
        }
    }
    Ok(map)
}

pub fn encode_chunk(c: &Chunk, zstd_level: i32) -> Vec<u8> {
    let record = ChunkRecord {
        version: VERSION,
        pos: c.pos,
        min_y: c.min_y(),
        sections: sections_of(c),
        block_entities: c
            .block_entities
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect(),
        scheduled: c.scheduled.iter().copied().collect(),
        next_seq: c.next_seq(),
        entities: c.entities.values().cloned().collect(),
    };
    let payload = encode_to_vec(&record, bincode::config::standard()).expect("encode chunk record");
    let compressed = zstd::encode_all(payload.as_slice(), zstd_level).expect("zstd compress");
    let mut out = Vec::with_capacity(6 + compressed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&compressed);
    out
}

pub fn encode_blocks_only(c: &Chunk, zstd_level: i32) -> Vec<u8> {
    let sections = sections_of(c);
    let payload = encode_to_vec(&sections, bincode::config::standard()).expect("encode sections");
    zstd::encode_all(payload.as_slice(), zstd_level).expect("zstd compress")
}

pub fn decode_chunk(bytes: &[u8], cfg: &ValidatedConfig) -> Result<Chunk, CodecError> {
    let Some((magic, rest)) = bytes.split_first_chunk::<4>() else {
        return Err(CodecError::TooShort);
    };
    let Some((version, compressed)) = rest.split_first_chunk::<2>() else {
        return Err(CodecError::TooShort);
    };
    if magic != MAGIC {
        return Err(CodecError::BadMagic);
    }
    let version = u16::from_le_bytes(*version);
    if version != VERSION {
        return Err(CodecError::BadVersion(version));
    }
    let payload = decompress(compressed)?;
    let config = bincode::config::standard().with_limit::<MAX_PAYLOAD_BYTES>();
    let (record, read): (ChunkRecord, usize) =
        decode_from_slice(&payload, config).map_err(|e| CodecError::Bincode(e.to_string()))?;
    if read != payload.len() {
        return Err(CodecError::TrailingBytes);
    }
    let sections = record.sections.len();
    if record.min_y != cfg.world.min_y || sections != cfg.derived.sections_per_chunk as usize {
        return Err(CodecError::Height {
            min_y: record.min_y,
            sections,
        });
    }
    chunk_from_record(record)
}

fn decompress(compressed: &[u8]) -> Result<Vec<u8>, CodecError> {
    let zstd_error = |e: std::io::Error| CodecError::Zstd(e.to_string());
    let mut payload = Vec::new();
    zstd::Decoder::new(compressed)
        .map_err(zstd_error)?
        .take(MAX_PAYLOAD_BYTES as u64 + 1)
        .read_to_end(&mut payload)
        .map_err(zstd_error)?;
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(CodecError::TooLarge);
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::UpdateKind;
    use crate::entity::EntityKind;
    use crate::kinds::EntityKindTable;
    use crate::math::DVec3;
    use crate::{dump_shard, hash_chunk};
    use proptest::prelude::*;
    use sw_core::{BlockPos, Config, EntityId, ShardId, Tick};

    fn cfg() -> ValidatedConfig {
        Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap()
    }

    fn zombie(cfg: &ValidatedConfig, id: u64, pos: DVec3) -> Entity {
        let kinds = EntityKindTable::from_config(cfg).unwrap();
        Entity::new(EntityId(id), EntityKind::Zombie, pos, &kinds)
    }

    fn sample_chunk(cfg: &ValidatedConfig) -> Chunk {
        let mut chunk = Chunk::new_empty(ChunkPos::new(2, 3), cfg);
        chunk.set(BlockPos::new(32, 64, 48), BlockState::STONE);
        chunk.insert_entity(zombie(cfg, 7, DVec3::new(33.0, 65.0, 49.0)));
        chunk.schedule(Tick(9), BlockPos::new(32, 64, 48), UpdateKind::Fluid);
        chunk
    }

    fn record_of(encoded: &[u8]) -> ChunkRecord {
        let payload = zstd::decode_all(&encoded[6..]).unwrap();
        decode_from_slice(&payload, bincode::config::standard())
            .unwrap()
            .0
    }

    fn pack(payload: &[u8]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&zstd::encode_all(payload, 3).unwrap());
        out
    }

    /// Encodes the sample chunk after `corrupt` edited its record, then decodes it.
    fn decode_corrupted(corrupt: impl FnOnce(&mut ChunkRecord)) -> Result<Chunk, CodecError> {
        let cfg = cfg();
        let mut record = record_of(&encode_chunk(&sample_chunk(&cfg), 3));
        corrupt(&mut record);
        let payload = encode_to_vec(&record, bincode::config::standard()).unwrap();
        decode_chunk(&pack(&payload), &cfg)
    }

    type BlockOp = (u8, i32, u8, u16);

    fn arbitrary_chunk(cfg: &ValidatedConfig, blocks: &[BlockOp], mobs: &[(u8, u8)]) -> Chunk {
        let mut chunk = Chunk::new_empty(ChunkPos::new(-5, 4), cfg);
        let (x0, z0) = (chunk.pos.min_block_x(), chunk.pos.min_block_z());
        for &(x, y, z, id) in blocks {
            let pos = BlockPos::new(x0 + i32::from(x), y, z0 + i32::from(z));
            chunk.set(pos, BlockState(id));
            if id % 5 == 0 {
                chunk.schedule(Tick(u64::from(id)), pos, UpdateKind::Signal);
            }
            if id % 7 == 0 {
                let data = vec![x, z];
                chunk
                    .block_entities
                    .insert(pos.local(), BlockEntity { kind: id, data });
            }
        }
        for (i, &(x, z)) in mobs.iter().enumerate() {
            let pos = DVec3::new(
                f64::from(x0) + f64::from(x),
                70.0,
                f64::from(z0) + f64::from(z),
            );
            chunk.insert_entity(zombie(cfg, i as u64, pos));
        }
        chunk
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn round_trip_of_random_chunks_is_exact(
            blocks in proptest::collection::vec((0u8..16, -64i32..320, 0u8..16, 0u16..74), 0..300),
            mobs in proptest::collection::vec((0u8..16, 0u8..16), 0..8),
        ) {
            let cfg = cfg();
            let chunk = arbitrary_chunk(&cfg, &blocks, &mobs);
            let encoded = encode_chunk(&chunk, 3);
            let decoded = decode_chunk(&encoded, &cfg).unwrap();
            prop_assert_eq!(hash_chunk(&chunk), hash_chunk(&decoded));
            prop_assert_eq!(chunk.sections(), decoded.sections());
            for lx in 0..16 {
                for lz in 0..16 {
                    prop_assert_eq!(chunk.height_at(lx, lz), decoded.height_at(lx, lz));
                }
            }
            prop_assert_eq!(encoded, encode_chunk(&decoded, 3));
        }

        #[test]
        fn corrupted_payload_never_panics(
            edits in proptest::collection::vec((any::<proptest::sample::Index>(), any::<u8>()), 1..8),
            cut in any::<proptest::sample::Index>(),
        ) {
            let cfg = cfg();
            let encoded = encode_chunk(&sample_chunk(&cfg), 3);
            let mut payload = zstd::decode_all(&encoded[6..]).unwrap();
            for (at, byte) in edits {
                let at = at.index(payload.len());
                payload[at] = byte;
            }
            let _ = decode_chunk(&pack(&payload), &cfg);
            let _ = decode_chunk(&pack(&payload[..cut.index(payload.len())]), &cfg);
            let _ = decode_chunk(&encoded[..cut.index(encoded.len())], &cfg);
        }
    }

    #[test]
    fn sections_round_trip_rebuilds_blocks_and_heightmap() {
        let cfg = cfg();
        let chunk = sample_chunk(&cfg);
        let copy = chunk_from_sections(chunk.pos, chunk.min_y(), sections_of(&chunk)).unwrap();
        assert_eq!(copy.sections(), chunk.sections());
        assert_eq!(copy.height_at(0, 0), 65);
        assert_eq!(copy.entity_count(), 0);

        let payload = zstd::decode_all(encode_blocks_only(&chunk, 3).as_slice()).unwrap();
        let (sections, _): (Vec<SectionRecord>, _) =
            decode_from_slice(&payload, bincode::config::standard()).unwrap();
        assert_eq!(sections, sections_of(&chunk));
    }

    #[test]
    fn bad_header_rejected() {
        let cfg = cfg();
        let good = encode_chunk(&Chunk::new_empty(ChunkPos::new(0, 0), &cfg), 3);
        let decode_err = |bytes: &[u8]| decode_chunk(bytes, &cfg).err();
        assert_eq!(decode_err(b"NOPE"), Some(CodecError::TooShort));
        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_err(&bad_magic), Some(CodecError::BadMagic));
        let mut bad_version = good.clone();
        bad_version[4] = 9;
        assert_eq!(decode_err(&bad_version), Some(CodecError::BadVersion(9)));
        assert!(matches!(
            decode_err(&good[..good.len() - 4]),
            Some(CodecError::Zstd(_))
        ));
    }

    #[test]
    fn decompression_bomb_rejected() {
        let bomb = pack(&vec![0_u8; MAX_PAYLOAD_BYTES + 1]);
        assert!(bomb.len() < 1 << 20);
        assert_eq!(
            decode_chunk(&bomb, &cfg()).err(),
            Some(CodecError::TooLarge)
        );
    }

    #[test]
    fn trailing_bytes_rejected() {
        let cfg = cfg();
        let encoded = encode_chunk(&sample_chunk(&cfg), 3);
        let mut payload = zstd::decode_all(&encoded[6..]).unwrap();
        payload.push(0);
        assert_eq!(
            decode_chunk(&pack(&payload), &cfg).err(),
            Some(CodecError::TrailingBytes)
        );
    }

    #[test]
    fn invalid_records_rejected() {
        type Corrupt = fn(&mut ChunkRecord);
        let cases: [(&str, Corrupt); 12] = [
            ("inner version", |r| r.version = 2),
            ("min_y", |r| r.min_y = i32::MAX),
            ("missing section", |r| {
                r.sections.pop();
            }),
            ("chunk position", |r| r.pos = ChunkPos::new(i32::MAX, 0)),
            ("unknown block", |r| r.sections[8].palette[0] = 74),
            ("duplicate palette entry", |r| {
                r.sections[8].palette.push(0);
            }),
            ("bits", |r| r.sections[8].bits = 0),
            ("data length", |r| {
                r.sections[8].data.pop();
            }),
            ("palette index", |r| r.sections[8].data[0] = u64::MAX),
            ("duplicate entity", |r| {
                r.entities.push(r.entities[0].clone());
            }),
            ("unknown entity block", |r| {
                r.entities[0].block = Some(BlockState(999));
            }),
            ("block entity outside the chunk", |r| {
                let local = LocalBlockPos { x: 200, y: 0, z: 0 };
                let data = Vec::new();
                r.block_entities
                    .push((local, BlockEntity { kind: 0, data }));
            }),
        ];
        assert!(decode_corrupted(|_| {}).is_ok());
        for (name, corrupt) in cases {
            assert!(decode_corrupted(corrupt).is_err(), "{name} was accepted");
        }
    }

    #[test]
    fn far_away_entity_position_does_not_panic() {
        let chunk = decode_corrupted(|r| {
            r.pos = ChunkPos::new(-2, -3);
            r.entities[0].pos = DVec3::new(1e300, f64::NAN, 1e300);
        })
        .unwrap();
        assert_eq!(dump_shard(ShardId(0), [&chunk]).chunks[0].entities.len(), 1);
    }
}
