use std::path::Path;
use std::time::Duration;

use sw_net::LauncherConfig;

use super::error::LauncherError;
use super::process::{is_running, run_marker, signal, terminate};
use super::run_dir::RunDir;
use super::{Role, netem, toxiproxy};

/// Stops a run (default: the latest). Stopping a stopped run does nothing.
pub fn down(root: &Path, run_id: Option<&str>, cfg: &LauncherConfig) -> Result<(), LauncherError> {
    let run_dir = RunDir::find(root, run_id)?;
    // Before the first signal, or a supervisor would restart what we stop.
    if run_dir.path().is_dir() {
        run_dir.mark_stopping()?;
    }
    stop_run(&run_dir, cfg)
}

pub(super) fn stop_run(run_dir: &RunDir, cfg: &LauncherConfig) -> Result<(), LauncherError> {
    if let Some(records) = run_dir.read_pids()? {
        let pids: Vec<u32> = records.iter().map(|record| record.pid).collect();
        terminate(
            &pids,
            &run_marker(run_dir.path()),
            Duration::from_millis(cfg.stop_timeout_ms),
            Duration::from_millis(cfg.poll_ms),
        )?;
    }
    toxiproxy::teardown(run_dir, cfg)?;
    netem::teardown(run_dir)?;
    run_dir.remove_pids()
}

/// SIGKILLs one process of a run, as a crash would.
pub fn kill(root: &Path, run_id: Option<&str>, role: Role, id: u8) -> Result<(), LauncherError> {
    let run_dir = RunDir::find(root, run_id)?;
    let records = run_dir.read_pids()?.unwrap_or_default();
    let marker = run_marker(run_dir.path());
    match records.iter().find(|r| r.role == role && r.id == id) {
        Some(record) if is_running(record.pid, &marker)? => signal(record.pid, "KILL"),
        _ => Err(LauncherError::NotRunning { role, id }),
    }
}
