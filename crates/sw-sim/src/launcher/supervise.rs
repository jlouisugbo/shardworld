use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use sw_net::LauncherConfig;

use super::down::stop_run;
use super::error::{IoContext, LauncherError};
use super::process::{Member, Spawner};

pub(super) struct Supervised {
    pub member: Member,
    pub state: ProcessState,
}

pub(super) enum ProcessState {
    Running(Child),
    Crashed { restart_at: Instant },
}

/// Restarts crashed processes until `interrupted` is set or `sw down` marks the run.
pub(super) fn supervise(
    spawner: &Spawner,
    mut processes: Vec<Supervised>,
    cfg: &LauncherConfig,
    interrupted: &AtomicBool,
) -> Result<(), LauncherError> {
    let poll = Duration::from_millis(cfg.poll_ms);
    let delay = Duration::from_millis(cfg.restart_delay_ms);
    while !interrupted.load(Ordering::Acquire) && !spawner.run_dir.is_stopping() {
        for process in &mut processes {
            step(spawner, process, delay)?;
        }
        thread::sleep(poll);
    }
    // `sw down` read `pids.json` before our last restart may have changed it, so stop everything
    // here as well; stopping twice is harmless.
    write_pids(spawner, &processes)?;
    spawner.run_dir.mark_stopping()?;
    let stopped = stop_run(&spawner.run_dir, cfg);
    for process in &mut processes {
        if let ProcessState::Running(child) = &mut process.state {
            child
                .wait()
                .context(|| format!("wait for {}", process.member))?;
        }
    }
    stopped
}

fn step(spawner: &Spawner, process: &mut Supervised, delay: Duration) -> Result<(), LauncherError> {
    let member = process.member;
    match &mut process.state {
        ProcessState::Running(child) => {
            let exited = child.try_wait().context(|| format!("wait for {member}"))?;
            if let Some(status) = exited {
                eprintln!("{member} exited ({status}); restarting in {delay:?}");
                let restart_at = Instant::now() + delay;
                process.state = ProcessState::Crashed { restart_at };
            }
        }
        ProcessState::Crashed { restart_at } if *restart_at <= Instant::now() => {
            let child = spawner.spawn(member)?;
            eprintln!("{member} restarted as pid {}", child.id());
            let mut records = spawner.run_dir.read_pids()?.unwrap_or_default();
            records.retain(|r| (r.role, r.id) != (member.role, member.id));
            records.push(spawner.record(member, child.id())?);
            process.state = ProcessState::Running(child);
            spawner.run_dir.write_pids(&records)?;
        }
        ProcessState::Crashed { .. } => {}
    }
    Ok(())
}

fn write_pids(spawner: &Spawner, processes: &[Supervised]) -> Result<(), LauncherError> {
    let mut records = Vec::new();
    for process in processes {
        if let ProcessState::Running(child) = &process.state {
            records.push(spawner.record(process.member, child.id())?);
        }
    }
    spawner.run_dir.write_pids(&records)
}
