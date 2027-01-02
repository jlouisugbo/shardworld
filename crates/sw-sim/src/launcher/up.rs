use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use sw_core::{ImpairKind, ValidatedConfig};
use sw_net::{LauncherConfig, NetConfig, PortPlan, http_request, topology};

use super::down::stop_run;
use super::error::{IoContext, LauncherError};
use super::process::{Member, Role, Spawner};
use super::run_dir::{RunDir, default_run_id};
use super::supervise::{ProcessState, Supervised, supervise};
use super::{netem, toxiproxy};

pub struct UpOpts {
    pub root: PathBuf,
    pub run_id: Option<String>,
    /// The `sw` binary to run every role with.
    pub exe: PathBuf,
    pub ports: PortPlan,
    pub validated: ValidatedConfig,
    /// Config flags every process gets, so that all of them load the same configuration.
    pub common_args: Vec<String>,
    /// Environment variables for every process, for what other users must not see.
    pub env: Vec<(String, String)>,
    /// Set by Ctrl-C.
    pub interrupted: Arc<AtomicBool>,
}

/// A healthy cluster. Dropping it leaves the processes running for `sw down`.
pub struct RunningCluster {
    spawner: Spawner,
    processes: Vec<Supervised>,
    cfg: LauncherConfig,
    interrupted: Arc<AtomicBool>,
}

impl RunningCluster {
    pub fn run_dir(&self) -> &Path {
        self.spawner.run_dir.path()
    }

    /// Restarts crashed processes until Ctrl-C or `sw down`; returns with everything stopped.
    pub fn supervise(self) -> Result<(), LauncherError> {
        supervise(&self.spawner, self.processes, &self.cfg, &self.interrupted)
    }
}

pub fn up(opts: UpOpts) -> Result<RunningCluster, LauncherError> {
    let cfg = LauncherConfig::from_validated(&opts.validated)?;
    let run_id = opts
        .run_id
        .clone()
        .unwrap_or_else(|| default_run_id(SystemTime::now(), opts.validated.run.seed));
    let run_dir = RunDir::create(&opts.root, &run_id)?;
    opts.validated
        .write_effective(run_dir.path())
        .map_err(|e| LauncherError::Config(e.to_string()))?;

    let mut processes = Vec::new();
    let started = start(&opts, &cfg, &run_dir, &mut processes);
    match started {
        Ok(spawner) => Ok(RunningCluster {
            spawner,
            processes: processes
                .into_iter()
                .map(|(member, child)| Supervised {
                    member,
                    state: ProcessState::Running(child),
                })
                .collect(),
            cfg,
            interrupted: opts.interrupted,
        }),
        Err(error) => {
            if let Err(cleanup) = stop_run(&run_dir, &cfg) {
                eprintln!("cleanup after the failed start: {cleanup}");
            }
            for (_, child) in &mut processes {
                // Already gone, unless the cleanup failed.
                let _ = child.kill();
                let _ = child.wait();
            }
            Err(error)
        }
    }
}

/// Fills `processes` as it goes, so that the caller can stop a partly started cluster.
fn start(
    opts: &UpOpts,
    cfg: &LauncherConfig,
    run_dir: &RunDir,
    processes: &mut Vec<(Member, Child)>,
) -> Result<Spawner, LauncherError> {
    let members = members(&opts.validated)?;
    let impair = opts.validated.run.impair;
    match impair {
        ImpairKind::None => {}
        ImpairKind::Toxiproxy => {
            let gateways = opts.validated.run.gateways as u8; // checked by `members`
            let topo = topology(opts.validated.layout(), gateways);
            let net = NetConfig::from_validated(&opts.validated)?;
            toxiproxy::setup(run_dir, &opts.ports, &topo, &net, cfg)?;
        }
        ImpairKind::Netem => netem::setup(&opts.root, run_dir, &opts.validated)?,
    }

    let spawner = Spawner {
        exe: opts.exe.clone(),
        common_args: opts.common_args.clone(),
        env: opts.env.clone(),
        run_dir: run_dir.clone(),
        in_netns: impair == ImpairKind::Netem,
        plan: opts.ports.clone(),
    };
    let mut records = Vec::new();
    for member in members {
        let child = spawner.spawn(member)?;
        records.push(spawner.record(member, child.id())?);
        processes.push((member, child));
        run_dir.write_pids(&records)?;
    }
    wait_healthy(&spawner, processes, cfg, &opts.interrupted)?;

    let coordinator = opts.ports.metrics_addr(sw_proto::ActorId::Coordinator)?;
    let timeout = Duration::from_millis(cfg.health_timeout_ms);
    http_request(coordinator.resolve()?, "POST", "/start", timeout)?;
    Ok(spawner)
}

/// Start order: the coordinator, all shards, all gateways.
fn members(cfg: &ValidatedConfig) -> Result<Vec<Member>, LauncherError> {
    let gateways = u8::try_from(cfg.run.gateways)
        .map_err(|_| LauncherError::Config("run.gateways must be at most 255".to_string()))?;
    let shard = |id| Member {
        role: Role::Shard,
        id,
    };
    let gateway = |id| Member {
        role: Role::Gateway,
        id,
    };
    let coordinator = Member {
        role: Role::Coord,
        id: 0,
    };
    Ok(std::iter::once(coordinator)
        .chain(cfg.layout().shards().map(|id| shard(id.0)))
        .chain((0..gateways).map(gateway))
        .collect())
}

fn wait_healthy(
    spawner: &Spawner,
    processes: &mut [(Member, Child)],
    cfg: &LauncherConfig,
    interrupted: &AtomicBool,
) -> Result<(), LauncherError> {
    let timeout = Duration::from_millis(cfg.health_timeout_ms);
    let deadline = Instant::now() + timeout;
    let mut waiting: Vec<Member> = processes.iter().map(|&(member, _)| member).collect();
    loop {
        for (member, child) in &mut *processes {
            let exited = child.try_wait().context(|| format!("wait for {member}"))?;
            if let Some(status) = exited {
                return Err(LauncherError::ExitedEarly {
                    name: member.to_string(),
                    status,
                    log: spawner.log_path(*member),
                });
            }
        }
        let mut still_waiting = Vec::new();
        for member in waiting {
            let addr = spawner.plan.metrics_addr(member.actor())?.resolve()?;
            let poll = Duration::from_millis(cfg.poll_ms);
            let healthy = http_request(addr, "GET", "/health", poll)
                .is_ok_and(|reply| reply.status == 200 && reply.body == "ok");
            if !healthy {
                still_waiting.push(member);
            }
        }
        waiting = still_waiting;
        if waiting.is_empty() {
            return Ok(());
        }
        if interrupted.load(Ordering::Acquire) {
            return Err(LauncherError::Interrupted);
        }
        if Instant::now() >= deadline {
            let missing: Vec<String> = waiting.iter().map(Member::to_string).collect();
            return Err(LauncherError::Unhealthy {
                missing: missing.join(", "),
                after_ms: cfg.health_timeout_ms,
            });
        }
        thread::sleep(Duration::from_millis(cfg.poll_ms));
    }
}
