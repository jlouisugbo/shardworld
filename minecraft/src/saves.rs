//! What players build, on disk.
//!
//! A world is a directory with one file per changed chunk, called `<x>.<z>.chunk`. A file is replaced
//! by writing a temporary one, syncing it, and renaming it. So whenever the server dies, every chunk
//! is there as it was either before or after a save. Neighboring chunks can be from different saves.

mod format;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sw_core::{ChunkPos, ValidatedConfig};
use sw_shard::ChunkSnapshot;
use sw_world::Chunk;
use thiserror::Error;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use format::{HEADER_LENGTH, Header};

pub use format::FormatError;

const EXTENSION: &str = "chunk";
const TEMPORARY: &str = "chunk-tmp";

#[derive(Debug, Error)]
pub enum OpenError {
    #[error("another server is using the world in {0}")]
    InUse(PathBuf),
    #[error("cannot load {path}: {problem}. Nothing was changed. Restore the file or move it away")]
    Chunk { path: PathBuf, problem: FormatError },
    #[error(transparent)]
    Io(#[from] IoError),
}

#[derive(Debug, Error)]
#[error("could not {action} {path}: {cause}")]
pub struct IoError {
    action: &'static str,
    path: PathBuf,
    cause: io::Error,
}

#[derive(Debug, Error)]
#[error("{unsaved} changed chunks are not saved: {cause}")]
pub struct SaveError {
    unsaved: usize,
    cause: IoError,
}

/// The directory of a world. No other server can open it until this is dropped.
#[derive(Debug)]
pub struct ChunkStore {
    dir: PathBuf,
    /// Locked, and needed to make renames in it last.
    handle: File,
    min_y: i32,
}

impl ChunkStore {
    /// Creates the directory if it is not there, and reads all chunks in it.
    pub fn open(dir: &Path, cfg: &ValidatedConfig) -> Result<(Self, Vec<Chunk>), OpenError> {
        create_dir(dir)?;
        let handle = File::open(dir).map_err(failed_to("open", dir))?;
        match handle.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(OpenError::InUse(dir.to_owned())),
            Err(TryLockError::Error(error)) => return Err(failed_to("lock", dir)(error).into()),
        }

        let store = Self {
            dir: dir.to_owned(),
            handle,
            min_y: cfg.world.min_y,
        };

        let mut chunks = Vec::new();
        for entry in fs::read_dir(dir).map_err(failed_to("list", dir))? {
            let path = entry.map_err(failed_to("list", dir))?.path();
            match path.extension().and_then(OsStr::to_str) {
                Some(EXTENSION) => chunks.push(read(&path, cfg)?),
                Some(TEMPORARY) => {
                    info!(path = %path.display(), "removing what an interrupted save left behind");
                    fs::remove_file(&path).map_err(failed_to("remove", &path))?;
                }
                _ => warn!(path = %path.display(), "ignoring a file that is not a chunk"),
            }
        }
        info!(dir = %dir.display(), chunks = chunks.len(), "loaded the world");
        Ok((store, chunks))
    }

    /// Writes the chunks in `unsaved` and removes those that are safe on disk from it.
    fn save(&self, unsaved: &mut BTreeMap<ChunkPos, ChunkSnapshot>) -> Result<(), SaveError> {
        let mut written = Vec::new();
        let mut failure = None;
        for (&pos, chunk) in &*unsaved {
            match self.replace(pos, &format::encode(chunk, self.min_y), |_| Ok(())) {
                Ok(()) => written.push(pos),
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        if !written.is_empty() {
            match self.handle.sync_all() {
                Ok(()) => written.iter().for_each(|pos| drop(unsaved.remove(pos))),
                Err(error) => failure = failure.or(Some(failed_to("sync", &self.dir)(error))),
            }
        }
        match failure {
            None => Ok(()),
            Some(cause) => Err(SaveError {
                unsaved: unsaved.len(),
                cause,
            }),
        }
    }

    /// Lasts only once the directory is synced. `after` lets tests interrupt this.
    fn replace(
        &self,
        pos: ChunkPos,
        contents: &[u8],
        mut after: impl FnMut(Step) -> io::Result<()>,
    ) -> Result<(), IoError> {
        let path = self.dir.join(file_name(pos));
        let temporary = path.with_extension(TEMPORARY);
        let mut write = || {
            let mut file = File::create(&temporary)?;
            after(Step::Create)?;
            file.write_all(contents)?;
            after(Step::Write)?;
            file.sync_all()?;
            after(Step::Sync)?;
            fs::rename(&temporary, &path)?;
            after(Step::Rename)
        };
        write().map_err(failed_to("write", &path))
    }
}

impl Drop for ChunkStore {
    /// Closing the file is not enough while a process that was just forked has a copy of it.
    fn drop(&mut self) {
        let _ = self.handle.unlock();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Create,
    Write,
    Sync,
    Rename,
}

/// Saves every batch of chunks it is sent, until there can be no more. What could not be written is
/// tried again with the next batch. Fails if something is still not saved in the end.
pub fn save_all(
    store: &ChunkStore,
    mut batches: mpsc::Receiver<Vec<ChunkSnapshot>>,
) -> Result<(), SaveError> {
    let mut unsaved = BTreeMap::new();
    let mut result = Ok(());
    while let Some(batch) = batches.blocking_recv() {
        unsaved.extend(batch.into_iter().map(|chunk| (chunk.pos, chunk)));
        let chunks = unsaved.len();
        result = store.save(&mut unsaved);
        match &result {
            Ok(()) if chunks > 0 => debug!(chunks, "saved"),
            Ok(()) => {}
            Err(error) => error!(%error, "could not save, will try again with the next save"),
        }
    }
    result
}

fn file_name(pos: ChunkPos) -> String {
    format!("{}.{}.{EXTENSION}", pos.x, pos.z)
}

fn parse_file_name(path: &Path) -> Option<ChunkPos> {
    let name = path.file_name()?.to_str()?;
    let mut parts = name.split('.');
    let pos = ChunkPos::new(parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    // Rules out a second spelling of the same position, such as `01.2.chunk`.
    (file_name(pos) == name).then_some(pos)
}

fn read(path: &Path, cfg: &ValidatedConfig) -> Result<Chunk, OpenError> {
    let damaged = |problem| OpenError::Chunk {
        path: path.to_owned(),
        problem,
    };
    let pos = parse_file_name(path)
        .ok_or_else(|| damaged(FormatError::Malformed("no chunk, judging by its name")))?;
    let mut file = File::open(path).map_err(failed_to("open", path))?;
    let length = file.metadata().map_err(failed_to("read", path))?.len();
    if length < HEADER_LENGTH as u64 {
        return Err(damaged(FormatError::Length {
            expected: HEADER_LENGTH as u64,
            actual: length,
        }));
    }
    let mut header = [0; HEADER_LENGTH];
    file.read_exact(&mut header)
        .map_err(failed_to("read", path))?;
    let header = Header::parse(&header, length, cfg).map_err(damaged)?;
    let mut payload = vec![0; header.payload_length];
    file.read_exact(&mut payload)
        .map_err(failed_to("read", path))?;
    format::decode(&header, &payload, pos, cfg).map_err(damaged)
}

/// Like `create_dir_all`, but the new directories also survive a power cut.
fn create_dir(dir: &Path) -> Result<(), IoError> {
    if dir.is_dir() {
        return Ok(());
    }
    let parent = match dir.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    create_dir(parent)?;
    match fs::create_dir(dir) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            return Err(failed_to("create", dir)(error));
        }
        _ => {}
    }
    File::open(parent)
        .and_then(|parent| parent.sync_all())
        .map_err(failed_to("sync", parent))
}

fn failed_to(action: &'static str, path: &Path) -> impl Fn(io::Error) -> IoError {
    move |cause| IoError {
        action,
        path: path.to_owned(),
        cause,
    }
}
