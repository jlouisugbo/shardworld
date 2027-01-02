use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use rayon::prelude::*;
use serde::Serialize;
use sw_core::{ChunkPos, RegionPos, ShardId, Tick, ValidatedConfig};
use sw_store::{ChunkStore, StoreKind, open_store};
use sw_world::encode_chunk;
use xxhash_rust::xxh3::Xxh3;

use super::config::WorldgenConfig;
use super::extras::WorldgenExtras;
use super::generator::Generator;

#[derive(Debug, thiserror::Error)]
pub enum GenError {
    #[error("store: {0}")]
    Store(#[from] sw_store::StoreError),
    #[error("config: {0}")]
    Config(#[from] sw_core::ConfigError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Manifest {
    pub seed: u64,
    pub dataset: String,
    pub world_size_blocks: i32,
    pub shard_size_chunks: i32,
    pub chunk_count: u64,
    pub total_bytes: u64,
    pub avg_bytes_per_chunk: f64,
    pub hash: String,
    pub per_shard: Vec<ShardManifest>,
    pub generation_ms: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ShardManifest {
    pub shard: u8,
    pub chunks: u64,
    pub bytes: u64,
}

pub fn parse_store_kind(name: &str) -> Result<StoreKind, String> {
    match name {
        "rocksdb" => Ok(StoreKind::RocksDb),
        "redb" => Ok(StoreKind::Redb),
        "memory" => Ok(StoreKind::Memory),
        other => Err(format!("unknown store kind: {other}")),
    }
}

pub fn generate_dataset(
    cfg: &ValidatedConfig,
    extras: &WorldgenExtras,
    out_dir: &Path,
    store_kind: StoreKind,
) -> Result<Manifest, GenError> {
    std::fs::create_dir_all(out_dir)?;
    let wg = WorldgenConfig::from_config(cfg)?;
    let layout = cfg.layout();
    let world_rect = layout.world_rect();
    let region_size = cfg.world.region_size_chunks;
    let started = Instant::now();

    let mut regions = Vec::new();
    for rz in (world_rect.z0..world_rect.z1).step_by(region_size as usize) {
        for rx in (world_rect.x0..world_rect.x1).step_by(region_size as usize) {
            regions.push(RegionPos {
                x: rx / region_size,
                z: rz / region_size,
            });
        }
    }

    let per_shard = (0..layout.shard_count())
        .map(|id| ShardManifest {
            shard: id as u8,
            chunks: 0,
            bytes: 0,
        })
        .collect::<Vec<_>>();
    let per_shard = Mutex::new(per_shard);
    let stores: Mutex<BTreeMap<u8, Box<dyn ChunkStore>>> = Mutex::new(BTreeMap::new());

    regions
        .par_iter()
        .try_for_each(|region| -> Result<(), GenError> {
            let generator = Generator::new(cfg, wg.clone(), extras.clone());
            let rx0 = region.x * region_size;
            let rz0 = region.z * region_size;
            for cz in 0..region_size {
                for cx in 0..region_size {
                    let pos = ChunkPos::new(rx0 + cx, rz0 + cz);
                    if !world_rect.contains(pos) {
                        continue;
                    }
                    let Some(shard) = layout.shard_of(pos) else {
                        continue;
                    };
                    let chunk = generator.generate_chunk(pos);
                    let bytes = encode_chunk(&chunk, wg.zstd_level);
                    let shard_dir = out_dir.join(format!("shard-{}", shard.0));
                    std::fs::create_dir_all(&shard_dir)?;
                    {
                        let mut map = stores.lock().expect("dataset stores");
                        let store = map.entry(shard.0).or_insert_with(|| {
                            open_store(store_kind, &shard_dir).expect("open store")
                        });
                        store.put_batch(&[(pos.morton(), Tick(0), bytes.clone())])?;
                    }
                    let mut ps = per_shard.lock().expect("per shard");
                    let idx = shard.0 as usize;
                    ps[idx].chunks += 1;
                    ps[idx].bytes += bytes.len() as u64;
                }
            }
            Ok(())
        })?;

    let mut hasher = Xxh3::new();
    let mut chunk_count = 0_u64;
    let mut total_bytes = 0_u64;
    for id in 0..layout.shard_count() {
        let shard = ShardId(id as u8);
        let shard_dir = out_dir.join(format!("shard-{}", shard.0));
        let store = open_store(store_kind, &shard_dir)?;
        store.scan_all(&mut |morton, tick, value| {
            hasher.update(&morton.to_bytes());
            hasher.update(&tick.0.to_le_bytes());
            hasher.update(value);
            chunk_count += 1;
            total_bytes += value.len() as u64;
        })?;
    }
    let hash = format!("{:032x}", hasher.digest128());
    let generation_ms = started.elapsed().as_millis() as u64;
    let manifest = Manifest {
        seed: cfg.run.seed,
        dataset: format!("{:?}", cfg.run.dataset).to_lowercase(),
        world_size_blocks: cfg.world.size_blocks,
        shard_size_chunks: cfg.shard.size_chunks,
        chunk_count,
        total_bytes,
        avg_bytes_per_chunk: if chunk_count == 0 {
            0.0
        } else {
            total_bytes as f64 / chunk_count as f64
        },
        hash,
        per_shard: per_shard.into_inner().expect("per shard"),
        generation_ms,
    };
    let manifest_path = out_dir.join("manifest.json");
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
    Ok(manifest)
}
