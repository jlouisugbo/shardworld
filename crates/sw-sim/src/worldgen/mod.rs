mod config;
mod dataset;
mod extras;
mod generator;

pub use config::WorldgenConfig;
pub use dataset::{GenError, Manifest, ShardManifest, generate_dataset, parse_store_kind};
pub use extras::{RailLine, Town, WorldgenExtras};
pub use generator::Generator;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use sw_core::{ChunkPos, ConfigSources};
    use sw_world::encode_chunk;

    use super::*;

    fn tiny_cfg(seed: u64) -> sw_core::ValidatedConfig {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("config/datasets")).unwrap();
        std::fs::write(
            root.join("config/default.toml"),
            include_str!("../../../../config/default.toml"),
        )
        .unwrap();
        std::fs::write(
            root.join("config/datasets/tiny.toml"),
            "[world]\nsize_blocks = 1536\n[shard]\nsize_chunks = 32\n",
        )
        .unwrap();
        // leak tempdir by keeping path in static... use load from written files in same process
        let sources = ConfigSources::from_root(
            root,
            None,
            None,
            vec![format!("run.seed={seed}"), "run.dataset=tiny".to_string()],
        )
        .unwrap();
        sources.load().unwrap()
    }

    #[test]
    fn same_seed_same_chunks() {
        let cfg = tiny_cfg(42);
        let wg = WorldgenConfig::from_config(&cfg).unwrap();
        let generator_a = Generator::new(&cfg, wg.clone(), WorldgenExtras::default());
        let generator_b = Generator::new(&cfg, wg, WorldgenExtras::default());
        for x in -1..=1 {
            for z in -1..=1 {
                let pos = ChunkPos::new(x, z);
                let a = encode_chunk(&generator_a.generate_chunk(pos), 3);
                let b = encode_chunk(&generator_b.generate_chunk(pos), 3);
                assert_eq!(a, b, "pos {pos:?}");
            }
        }
    }

    #[test]
    fn generation_order_independent() {
        let cfg = tiny_cfg(7);
        let wg = WorldgenConfig::from_config(&cfg).unwrap();
        let generator = Generator::new(&cfg, wg, WorldgenExtras::default());
        let mut forward = BTreeMap::new();
        let mut reverse = BTreeMap::new();
        for z in 0..4 {
            for x in 0..4 {
                let pos = ChunkPos::new(x, z);
                forward.insert(pos, encode_chunk(&generator.generate_chunk(pos), 3));
            }
        }
        for z in (0..4).rev() {
            for x in (0..4).rev() {
                let pos = ChunkPos::new(x, z);
                reverse.insert(pos, encode_chunk(&generator.generate_chunk(pos), 3));
            }
        }
        assert_eq!(forward, reverse);
    }

    #[test]
    fn seams_match_by_construction() {
        use sw_core::BlockPos;
        use sw_world::BlockState;

        let cfg = tiny_cfg(11);
        let wg = WorldgenConfig::from_config(&cfg).unwrap();
        let generator = Generator::new(&cfg, wg, WorldgenExtras::default());
        let seam_x = 512;
        let cx = seam_x / 16;
        let cz = 0;
        let min_y = cfg.world.min_y;
        let max_y = cfg.derived.max_y;

        let mut reference = BTreeMap::<(i32, i32, i32), BlockState>::new();
        for dz in -1..=1 {
            for dx in -1..=1 {
                let chunk = generator.generate_chunk(ChunkPos::new(cx + dx, cz + dz));
                for lz in 0..16u8 {
                    for lx in 0..16u8 {
                        let wx = chunk.pos.min_block_x() + i32::from(lx);
                        let wz = chunk.pos.min_block_z() + i32::from(lz);
                        for y in min_y..max_y {
                            reference.insert((wx, y, wz), chunk.get(BlockPos::new(wx, y, wz)));
                        }
                    }
                }
            }
        }

        for z in 0..16 {
            for x in [seam_x - 1, seam_x] {
                let pos = ChunkPos::containing(x as f64, z as f64);
                let chunk = generator.generate_chunk(pos);
                for y in min_y..max_y {
                    let expected = reference
                        .get(&(x, y, z))
                        .expect("continuous reference column");
                    let actual = chunk.get(BlockPos::new(x, y, z));
                    assert_eq!(actual, *expected, "seam mismatch at ({x},{y},{z})");
                }
            }
        }
    }

    #[test]
    fn chunk_size_in_target_range() {
        let cfg = tiny_cfg(3);
        let wg = WorldgenConfig::from_config(&cfg).unwrap();
        let generator = Generator::new(&cfg, wg.clone(), WorldgenExtras::default());
        let mut total = 0usize;
        for i in 0..64 {
            let pos = ChunkPos::new(40 + i % 8, 40 + i / 8);
            total += encode_chunk(&generator.generate_chunk(pos), wg.zstd_level).len();
        }
        let avg_kb = (total as f64 / 64.0) / 1024.0;
        eprintln!("avg compressed chunk size: {avg_kb:.2} KB");
        assert!((2.0..=40.0).contains(&avg_kb), "avg {avg_kb} KB");
    }
    #[test]
    #[ignore = "run manually in release: full tiny dataset hash compare"]
    fn same_seed_byte_identical_tiny() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("config/datasets")).unwrap();
        std::fs::write(
            root.join("config/default.toml"),
            include_str!("../../../../config/default.toml"),
        )
        .unwrap();
        std::fs::write(
            root.join("config/datasets/tiny.toml"),
            include_str!("../../../../config/datasets/tiny.toml"),
        )
        .unwrap();
        let sources = ConfigSources::from_root(
            root,
            None,
            None,
            vec!["run.seed=99".to_string(), "run.dataset=tiny".to_string()],
        )
        .unwrap();
        let cfg = sources.load().unwrap();
        let out_a = dir.path().join("a");
        let out_b = dir.path().join("b");
        let m_a = generate_dataset(
            &cfg,
            &WorldgenExtras::default(),
            &out_a,
            sw_store::StoreKind::Memory,
        )
        .unwrap();
        let m_b = generate_dataset(
            &cfg,
            &WorldgenExtras::default(),
            &out_b,
            sw_store::StoreKind::Memory,
        )
        .unwrap();
        assert_eq!(m_a.hash, m_b.hash);
        assert_eq!(m_a.chunk_count, m_b.chunk_count);
    }
}
