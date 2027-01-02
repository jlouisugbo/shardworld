use std::fmt;
use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sw_core::ShardId;
use sw_net::PortPlan;
use sw_proto::ActorId;

use super::error::{IoContext, LauncherError};
use super::{netem, run_dir::RunDir};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Coord,
    Shard,
    Gateway,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Coord => "coord",
            Self::Shard => "shard",
            Self::Gateway => "gateway",
        })
    }
}

impl FromStr for Role {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "coord" => Ok(Self::Coord),
            "shard" => Ok(Self::Shard),
            "gateway" => Ok(Self::Gateway),
            other => Err(format!("unknown role {other:?} (coord, shard or gateway)")),
        }
    }
}

/// One entry of `pids.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PidRecord {
    pub role: Role,
    pub id: u8,
    pub pid: u32,
    pub metrics_port: u16,
}

/// A process this launcher starts, and restarts under `--supervise`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Member {
    pub role: Role,
    pub id: u8,
}

impl Member {
    pub fn actor(self) -> ActorId {
        match self.role {
            Role::Coord => ActorId::Coordinator,
            Role::Shard => ActorId::Shard(ShardId(self.id)),
            Role::Gateway => ActorId::Gateway(self.id),
        }
    }
}

impl fmt::Display for Member {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.role, self.id)
    }
}

/// How to start any member of a run.
pub(super) struct Spawner {
    pub exe: PathBuf,
    pub common_args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub run_dir: RunDir,
    pub in_netns: bool,
    pub plan: PortPlan,
}

impl Spawner {
    pub fn log_path(&self, member: Member) -> PathBuf {
        let logs = self.run_dir.path().join("logs");
        logs.join(format!("{member}.log"))
    }

    pub fn spawn(&self, member: Member) -> Result<Child, LauncherError> {
        let mut command = if self.in_netns {
            let mut ip = Command::new("ip");
            let namespace = netem::namespace(member.actor());
            ip.args(["netns", "exec", &namespace]).arg(&self.exe);
            ip
        } else {
            Command::new(&self.exe)
        };
        command.arg(member.role.to_string());
        if member.role != Role::Coord {
            command.args(["--id", &member.id.to_string()]);
        }
        command
            .args(&self.common_args)
            .envs(self.env.iter().map(|(key, value)| (key, value)))
            .arg("--run-dir")
            .arg(self.run_dir.path());

        let log_path = self.log_path(member);
        let open_log = || OpenOptions::new().create(true).append(true).open(&log_path);
        let log = open_log()
            .and_then(|out| Ok((out.try_clone()?, out)))
            .context(|| format!("open {}", log_path.display()))?;
        command
            .stdin(Stdio::null())
            .stdout(log.0)
            .stderr(log.1)
            // Ctrl-C must reach only the launcher, which then stops the others in order.
            .process_group(0)
            .spawn()
            .context(|| format!("start {member}"))
    }

    pub fn record(&self, member: Member, pid: u32) -> Result<PidRecord, LauncherError> {
        Ok(PidRecord {
            role: member.role,
            id: member.id,
            pid,
            metrics_port: self.plan.metrics_addr(member.actor())?.port(),
        })
    }
}

/// Whether `pid` runs and its command line contains `marker`. The marker keeps a stale
/// `pids.json` from pointing `sw down` at an unrelated process that got the same pid.
pub(super) fn is_running(pid: u32, marker: &str) -> Result<bool, LauncherError> {
    let ps = Command::new("ps")
        .args(["-ww", "-o", "stat=", "-o", "command=", "-p"])
        .arg(pid.to_string())
        .output()
        .context(|| "run ps".to_string())?;
    let line = String::from_utf8_lossy(&ps.stdout);
    let is_zombie = line.trim_start().starts_with('Z');
    Ok(!is_zombie && line.contains(marker))
}

pub(super) fn signal(pid: u32, name: &str) -> Result<(), LauncherError> {
    // A nonzero exit means that the process is already gone.
    Command::new("kill")
        .args([format!("-{name}"), pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .map(drop)
        .context(|| "run kill".to_string())
}

/// SIGTERM, then SIGKILL for whatever is left after `timeout`.
pub(super) fn terminate(
    pids: &[u32],
    marker: &str,
    timeout: Duration,
    poll: Duration,
) -> Result<(), LauncherError> {
    let running = |pids: &[u32]| -> Result<Vec<u32>, LauncherError> {
        let mut left = Vec::new();
        for &pid in pids {
            if is_running(pid, marker)? {
                left.push(pid);
            }
        }
        Ok(left)
    };
    let mut left = running(pids)?;
    for &pid in &left {
        signal(pid, "TERM")?;
    }
    let deadline = Instant::now() + timeout;
    while !left.is_empty() && Instant::now() < deadline {
        thread::sleep(poll);
        left = running(&left)?;
    }
    for &pid in &left {
        signal(pid, "KILL")?;
    }
    while !left.is_empty() {
        thread::sleep(poll);
        left = running(&left)?;
    }
    Ok(())
}

/// The part of a member's command line that only this run's processes have.
pub(super) fn run_marker(run_dir: &Path) -> String {
    format!("--run-dir {}", run_dir.display())
}
