//! `--impair=netem`: one network namespace per actor, real loss and reordering (Linux, root).

use std::path::Path;
use std::process::Command;

use serde_json::json;
use sw_core::ValidatedConfig;
use sw_net::{LinkClass, LinkProfile, NetConfig};
use sw_proto::ActorId;

use super::error::{IoContext, LauncherError};
use super::run_dir::RunDir;

/// Its presence means that the run has namespaces to remove.
const STATE: &str = "netem.json";

pub(super) fn namespace(actor: ActorId) -> String {
    format!("sw-{actor}").to_ascii_lowercase()
}

pub(super) fn setup(
    root: &Path,
    run_dir: &RunDir,
    cfg: &ValidatedConfig,
) -> Result<(), LauncherError> {
    if !cfg!(target_os = "linux") {
        return Err(LauncherError::Netem("needs Linux".to_string()));
    }
    let net = NetConfig::from_validated(cfg)?;
    let profile = |class| net.profile_for_class(class).map(|p| profile_json(&p));
    let scripts = std::fs::canonicalize(root.join("scripts/netem"))
        .context(|| "find scripts/netem".to_string())?;
    let state = json!({
        "scripts": scripts,
        "shard": profile(LinkClass::ShardShard)?,
        "gateway": profile(LinkClass::GatewayShard)?,
        "coord": profile(LinkClass::Coordinator)?,
    });
    run_dir.write_json(STATE, &state)?;
    let mut setup = Command::new(scripts.join("setup.sh"));
    setup
        .arg(cfg.derived.shard_count.to_string())
        .arg(cfg.run.gateways.to_string())
        .arg(run_dir.path().join(STATE));
    run(setup)
}

fn profile_json(profile: &LinkProfile) -> serde_json::Value {
    json!({
        "base_ms": profile.base_ms,
        "jitter_ms": profile.jitter_ms,
        "loss": profile.loss,
        "reorder_prob": profile.reorder_prob,
    })
}

pub(super) fn teardown(run_dir: &RunDir) -> Result<(), LauncherError> {
    let Some(state) = run_dir.read_json::<serde_json::Value>(STATE)? else {
        return Ok(());
    };
    let scripts = state["scripts"].as_str().unwrap_or("scripts/netem");
    run(Command::new(Path::new(scripts).join("teardown.sh")))?;
    run_dir.remove(STATE)
}

fn run(mut command: Command) -> Result<(), LauncherError> {
    let output = command
        .output()
        .context(|| format!("run {}", command.get_program().display()))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(LauncherError::Netem(stderr.trim().to_string()))
}
