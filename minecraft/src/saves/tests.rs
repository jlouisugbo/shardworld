use sw_core::{BlockPos, Config, LayoutKind};
use sw_world::BlockState;
use tempfile::{TempDir, tempdir};
use xxhash_rust::xxh3::xxh3_64;

use super::*;

const POS: ChunkPos = ChunkPos::new(2, 5);

/// A flat world of 6 x 6 chunks, 32 blocks high.
fn config(grid: i32) -> ValidatedConfig {
    let mut cfg = Config::from_toml_str(include_str!("../../../config/default.toml")).unwrap();
    cfg.world.size_blocks = 96;
    cfg.world.region_size_chunks = 2;
    cfg.world.height_blocks = 32;
    cfg.world.view_distance_chunks = 2;
    cfg.shard.layout = LayoutKind::Grid;
    cfg.shard.grid_w = grid;
    cfg.shard.grid_h = grid;
    cfg.shard.size_chunks = 6 / grid;
    cfg.validate().unwrap()
}

fn snapshot(chunk: &Chunk) -> ChunkSnapshot {
    ChunkSnapshot {
        pos: chunk.pos,
        sections: chunk.sections().to_vec(),
    }
}

/// Filled with `state` up to the middle.
fn chunk_of(pos: ChunkPos, state: BlockState) -> ChunkSnapshot {
    let mut chunk = Chunk::new_empty(pos, &config(3));
    for (x, y, z) in
        (0..16).flat_map(|x| (-64..-48).flat_map(move |y| (0..16).map(move |z| (x, y, z))))
    {
        let pos = BlockPos::new(pos.min_block_x() + x, y, pos.min_block_z() + z);
        chunk.set(pos, state);
    }
    snapshot(&chunk)
}

fn open(dir: &TempDir) -> (ChunkStore, Vec<Chunk>) {
    ChunkStore::open(dir.path(), &config(3)).unwrap()
}

fn unsaved<const N: usize>(chunks: [ChunkSnapshot; N]) -> BTreeMap<ChunkPos, ChunkSnapshot> {
    chunks.map(|chunk| (chunk.pos, chunk)).into()
}

/// The state that fills the only chunk in the directory.
fn only_state(dir: &TempDir) -> BlockState {
    let (_store, chunks) = open(dir);
    let [chunk] = &chunks[..] else {
        panic!("{} chunks", chunks.len());
    };
    let state = chunk.get(BlockPos::new(POS.min_block_x(), -64, POS.min_block_z()));
    // A mix of states would differ from this.
    assert_same_blocks(&snapshot(chunk), &chunk_of(POS, state));
    state
}

fn assert_same_blocks(a: &ChunkSnapshot, b: &ChunkSnapshot) {
    assert_eq!((a.pos, a.sections.len()), (b.pos, b.sections.len()));
    for (a, b) in a.sections.iter().zip(&b.sections) {
        for i in 0..4096 {
            let (x, y, z) = (i % 16, i / 256, i / 16 % 16);
            let (x, y, z) = (x as u8, y as u8, z as u8);
            assert_eq!(a.get(x, y, z), b.get(x, y, z));
        }
    }
}

#[test]
fn every_block_state_survives() {
    let dir = tempdir().unwrap();
    let mut chunk = Chunk::new_empty(POS, &config(3));
    for i in 0..32 * 256 {
        let (x, y, z) = (i % 16, i / 256 - 64, i / 16 % 16);
        let pos = BlockPos::new(POS.min_block_x() + x, y, POS.min_block_z() + z);
        chunk.set(
            pos,
            BlockState((i * 7 % i32::from(BlockState::COUNT)) as u16),
        );
    }
    let (store, chunks) = open(&dir);
    assert!(chunks.is_empty());
    let mut waiting = unsaved([snapshot(&chunk)]);
    store.save(&mut waiting).unwrap();
    assert!(waiting.is_empty());
    drop(store);

    // The layout of the shards does not matter.
    for grid in [1, 3] {
        let (_store, chunks) = ChunkStore::open(dir.path(), &config(grid)).unwrap();
        let [loaded] = &chunks[..] else {
            panic!("{} chunks", chunks.len());
        };
        assert_same_blocks(&snapshot(loaded), &snapshot(&chunk));
        assert!((0..16).all(|x| loaded.height_at(x, 3) == chunk.height_at(x, 3)));
    }
}

#[test]
fn an_interrupted_save_leaves_the_old_or_the_new_chunk() {
    let (old, new) = (BlockState::DIRT, BlockState::STONE);
    for (last, left) in [
        (Step::Create, old),
        (Step::Write, old),
        (Step::Sync, old),
        (Step::Rename, new),
    ] {
        let dir = tempdir().unwrap();
        let (store, _) = open(&dir);
        store.save(&mut unsaved([chunk_of(POS, old)])).unwrap();
        let contents = format::encode(&chunk_of(POS, new), -64);
        let stop = |step| match step == last {
            true => Err(io::Error::other("interrupted")),
            false => Ok(()),
        };
        store.replace(POS, &contents, stop).unwrap_err();
        drop(store);

        assert_eq!(only_state(&dir), left, "{last:?}");
        let (store, _) = open(&dir);
        store.save(&mut unsaved([chunk_of(POS, new)])).unwrap();
        drop(store);
        assert_eq!(only_state(&dir), new, "{last:?}");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn a_failed_save_keeps_its_chunks_and_saves_the_others() {
    let dir = tempdir().unwrap();
    let (store, _) = open(&dir);
    let other = ChunkPos::new(0, 0);
    let obstacle = dir.path().join("2.5.chunk-tmp");
    fs::create_dir(&obstacle).unwrap();

    let mut waiting = unsaved([
        chunk_of(POS, BlockState::DIRT),
        chunk_of(other, BlockState::DIRT),
    ]);
    let error = store.save(&mut waiting).unwrap_err().to_string();
    assert!(
        error.starts_with("1 changed chunks are not saved"),
        "{error}"
    );
    assert!(waiting.keys().eq([&POS]));
    assert!(dir.path().join("0.0.chunk").exists());

    fs::remove_dir(obstacle).unwrap();
    store.save(&mut waiting).unwrap();
    assert!(waiting.is_empty());
    drop(store);
    assert_eq!(open(&dir).1.len(), 2);
}

#[test]
fn what_failed_is_saved_with_the_next_batch() {
    let dir = tempdir().unwrap();
    let (store, _) = open(&dir);
    let obstacle = dir.path().join("2.5.chunk-tmp");
    fs::create_dir(&obstacle).unwrap();
    let (batches, inbox) = mpsc::channel(1);
    let saver = std::thread::spawn(move || save_all(&store, inbox));
    batches
        .blocking_send(vec![chunk_of(POS, BlockState::DIRT)])
        .unwrap();
    // The second of these only fits once the first save has failed.
    batches.blocking_send(Vec::new()).unwrap();
    batches.blocking_send(Vec::new()).unwrap();
    fs::remove_dir(obstacle).unwrap();
    batches.blocking_send(Vec::new()).unwrap();
    drop(batches);
    saver.join().unwrap().unwrap();
    assert_eq!(only_state(&dir), BlockState::DIRT);
}

#[test]
fn a_world_can_only_be_open_once() {
    let dir = tempdir().unwrap();
    let (store, _) = open(&dir);
    let second = ChunkStore::open(dir.path(), &config(3));
    assert!(matches!(second, Err(OpenError::InUse(path)) if path == dir.path()));
    drop(store);
    open(&dir);
}

/// Saves a chunk, replaces its file's contents, and returns why the world does not open.
fn problem_with(name: &str, change: impl FnOnce(&mut Vec<u8>)) -> FormatError {
    let dir = tempdir().unwrap();
    let mut contents = format::encode(&chunk_of(POS, BlockState::DIRT), -64);
    change(&mut contents);
    let file = dir.path().join(name);
    fs::write(&file, &contents).unwrap();
    let error = ChunkStore::open(dir.path(), &config(3)).err().unwrap();
    assert!(error.to_string().contains(name), "{error}");
    assert_eq!(fs::read(&file).unwrap(), contents, "the file was touched");
    match error {
        OpenError::Chunk { path, problem } if path == file => problem,
        other => panic!("{other:?}"),
    }
}

/// Makes the length and checksum match the payload again.
fn seal(file: &mut [u8]) {
    let (header, payload) = file.split_at_mut(HEADER_LENGTH);
    header[12..16].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[16..].copy_from_slice(&xxh3_64(payload).to_le_bytes());
}

#[test]
fn damaged_files_are_refused() {
    let name = "2.5.chunk";
    let length = format::encode(&chunk_of(POS, BlockState::DIRT), -64).len();
    for cut in 0..length {
        let problem = problem_with(name, |file| file.truncate(cut));
        assert!(matches!(problem, FormatError::Length { .. }), "{cut}");
    }
    for byte in 0..length {
        problem_with(name, |file| file[byte] ^= 0x10);
    }
    let longer = problem_with(name, |file| file.push(0));
    assert!(matches!(longer, FormatError::Length { .. }));
    let random = problem_with(name, |file| file.fill(0xab));
    assert_eq!(random, FormatError::NotAChunk);
}

#[test]
fn a_huge_file_is_refused_without_reading_it() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("2.5.chunk");
    let mut contents = format::encode(&chunk_of(POS, BlockState::DIRT), -64);
    contents[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(&path, contents).unwrap();
    let file = File::options().write(true).open(&path).unwrap();
    file.set_len(HEADER_LENGTH as u64 + u64::from(u32::MAX))
        .unwrap();
    let error = ChunkStore::open(dir.path(), &config(3)).err().unwrap();
    let OpenError::Chunk { problem, .. } = error else {
        panic!("{error}");
    };
    assert_eq!(problem, FormatError::TooLarge);
}

#[test]
fn files_of_a_newer_version_are_refused() {
    let problem = problem_with("2.5.chunk", |file| {
        file[8] = 2;
        file.extend([0; 100]);
    });
    assert_eq!(problem, FormatError::NewerVersion(2));
}

#[test]
fn files_that_do_not_fit_this_world_are_refused() {
    let wrong_name = problem_with("2.4.chunk", |_| {});
    assert_eq!(wrong_name, FormatError::OtherChunk(POS));
    for name in ["02.5.chunk", "x.chunk", "1.2.3.chunk"] {
        assert!(matches!(
            problem_with(name, |_| {}),
            FormatError::Malformed(_)
        ));
    }
    let outside = problem_with("6.5.chunk", |file| {
        file[HEADER_LENGTH] = 6;
        seal(file);
    });
    assert_eq!(outside, FormatError::OutsideWorld);
    let height = problem_with("2.5.chunk", |file| {
        file[HEADER_LENGTH + 12] = 48;
        seal(file);
    });
    assert!(matches!(
        height,
        FormatError::OtherHeight { height: 48, .. }
    ));
}

/// A checksum only rules out accidents.
#[test]
fn nonsense_with_a_correct_checksum_is_refused() {
    let name = "2.5.chunk";
    let unknown = problem_with(name, |file| {
        let at = file.windows(4).position(|bytes| bytes == b"dirt").unwrap();
        file[at] = b'D';
        seal(file);
    });
    assert_eq!(unknown, FormatError::UnknownBlock("Dirt".to_owned()));
    for run in [
        [1, 0, 0, 0, 0, 0],
        [0xff; 6],
        [0xff, 0xff, 0xff, 0xff, 0, 0],
        [0, 0, 0, 0, 9, 0],
    ] {
        let problem = problem_with(name, |file| {
            file.extend(run);
            seal(file);
        });
        assert!(matches!(problem, FormatError::Malformed(_)), "{run:?}");
    }
    let length = format::encode(&chunk_of(POS, BlockState::DIRT), -64).len();
    for cut in HEADER_LENGTH..length {
        problem_with(name, |file| {
            file.truncate(cut);
            seal(file);
        });
    }
}

#[test]
fn the_format_does_not_change_within_a_version() {
    let contents = format::encode(&chunk_of(POS, BlockState::water(3)), -64);
    let mut expected = b"SWCHUNK\n\x01\0\0\0\x31\0\0\0".to_vec();
    expected.extend([32, 134, 113, 133, 79, 191, 187, 138]);
    expected.extend(b"\x02\0\0\0\x05\0\0\0\xc0\xff\xff\xff\x20\0\0\0");
    expected.extend(b"\x02\0\x0ewater[level=3]\x03air");
    expected.extend(b"\0\x10\0\0\0\0\0\x10\0\0\x01\0");
    assert_eq!(contents, expected);
}

#[test]
fn leftovers_are_removed_and_strange_files_are_left_alone() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("2.5.chunk-tmp"), b"half").unwrap();
    fs::write(dir.path().join("notes.txt"), b"mine").unwrap();
    assert!(open(&dir).1.is_empty());
    let left = fs::read_dir(dir.path()).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["notes.txt"]);
}

#[test]
fn missing_directories_are_created() {
    let dir = tempdir().unwrap();
    let nested = dir.path().join("a/b");
    ChunkStore::open(&nested, &config(3)).unwrap();
    assert!(nested.is_dir());
}
