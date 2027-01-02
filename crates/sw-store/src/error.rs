use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("io error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("store backend error: {0}")]
    Backend(String),
    #[error("bad store config: {0}")]
    Config(String),
    #[error("codec error: {0}")]
    Codec(String),
    #[error("postgres error: {0}")]
    Postgres(String),
    #[error("test hook: simulated failure")]
    TestHook,
}
