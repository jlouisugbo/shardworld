//! `sw up`, `sw down`, `sw kill` and `sw impair`.
//!
//! A run's state lives in `runs/<run-id>/`, so every command works from another terminal:
//! `pids.json` exists while the run is up, and `stopping` tells a supervisor to stop restarting.

mod down;
mod error;
mod netem;
mod process;
mod run_dir;
mod supervise;
mod toxiproxy;
mod up;

pub use down::{down, kill};
pub use error::LauncherError;
pub use process::{PidRecord, Role};
pub use toxiproxy::impair;
pub use up::{RunningCluster, UpOpts, up};
