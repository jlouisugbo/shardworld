use std::path::PathBuf;
use std::process::ExitStatus;

use sw_net::NetError;

#[derive(Debug, thiserror::Error)]
pub enum LauncherError {
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
    #[error(transparent)]
    Net(#[from] NetError),
    #[error("config error: {0}")]
    Config(String),
    #[error("{path}: {source}")]
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("run id {0:?} may only contain letters, digits, '-', '_' and '.'")]
    BadRunId(String),
    #[error("run {0} already exists")]
    RunExists(String),
    #[error("no runs in {0}")]
    NoRuns(PathBuf),
    #[error("{role}-{id} is not running")]
    NotRunning { role: super::Role, id: u8 },
    #[error("{name} exited during startup ({status}); see {log}")]
    ExitedEarly {
        name: String,
        status: ExitStatus,
        log: PathBuf,
    },
    #[error("not healthy after {after_ms} ms: {missing}")]
    Unhealthy { missing: String, after_ms: u64 },
    #[error("interrupted")]
    Interrupted,
    #[error("toxiproxy: {0}")]
    Toxiproxy(String),
    #[error("netem: {0}")]
    Netem(String),
}

/// Adds the failed action to an I/O error.
pub(super) trait IoContext<T> {
    fn context(self, context: impl FnOnce() -> String) -> Result<T, LauncherError>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn context(self, context: impl FnOnce() -> String) -> Result<T, LauncherError> {
        self.map_err(|source| LauncherError::Io {
            context: context(),
            source,
        })
    }
}
