use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::{ArgAction, Parser, Subcommand};
use sw_core::{ConfigSources, ShardId, ValidatedConfig};
use sw_net::{LauncherConfig, LinkRoleOpts, PortPlan, run_link_role};
use sw_proto::ActorId;
use sw_sim::launcher::{LauncherError, Role, UpOpts, down, impair, kill, up};
use sw_sim::worldgen::{WorldgenExtras, generate_dataset, parse_store_kind};
use sw_world::{HashDump, diff};

#[derive(Parser, Debug)]
#[command(name = "sw")]
struct Cli {
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,

    #[arg(long, global = true, default_value = "config/ports.toml")]
    ports: PathBuf,

    #[arg(long, global = true)]
    profile: Option<String>,

    #[arg(long, global = true)]
    scenario: Option<String>,

    #[arg(long = "set", global = true, action = ArgAction::Append)]
    set: Vec<String>,

    #[arg(long, global = true)]
    run_dir: Option<PathBuf>,

    #[arg(long, global = true)]
    mode: Option<String>,

    #[arg(long, global = true)]
    barrier: Option<String>,

    #[arg(long, global = true)]
    handoff: Option<String>,

    #[arg(long, global = true)]
    layout: Option<String>,

    #[arg(long, global = true)]
    pool: Option<String>,

    #[arg(long, global = true, name = "run")]
    run_kind: Option<String>,

    #[arg(long, global = true)]
    impair: Option<String>,

    #[arg(long, global = true)]
    gateways: Option<u32>,

    #[arg(long, global = true)]
    ticks: Option<u64>,

    #[arg(long, global = true)]
    seed: Option<u64>,

    #[arg(long, global = true)]
    dataset: Option<String>,

    #[arg(long = "record-inputs", global = true)]
    record_inputs: Option<String>,

    #[arg(long = "replay-inputs", global = true)]
    replay_inputs: Option<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    Config,
    Inspect(InspectCli),
    GenWorld(GenWorldCli),
    Shard {
        #[arg(long)]
        id: u8,
    },
    Gateway {
        #[arg(long)]
        id: u8,
    },
    Coord,
    Up {
        #[arg(long)]
        run_id: Option<String>,
        #[arg(long)]
        supervise: bool,
    },
    Down {
        #[arg(long)]
        run_id: Option<String>,
    },
    Kill {
        #[arg(long)]
        role: Role,
        #[arg(long, default_value_t = 0)]
        id: u8,
        #[arg(long)]
        run_id: Option<String>,
    },
    /// Gives one link of a run started with `--impair toxiproxy` another profile.
    Impair {
        /// For example S0-S1.
        #[arg(long)]
        link: String,
        #[arg(long = "link-profile")]
        link_profile: String,
        #[arg(long)]
        run_id: Option<String>,
    },
}

#[derive(clap::Args, Debug)]
struct InspectCli {
    #[command(subcommand)]
    command: InspectCommands,
}

#[derive(Subcommand, Debug)]
enum InspectCommands {
    Diff { a: PathBuf, b: PathBuf },
}

#[derive(clap::Args, Debug)]
struct GenWorldCli {
    #[arg(long)]
    seed: u64,
    #[arg(long, value_parser = ["tiny", "default", "stress"])]
    dataset: String,
    #[arg(long, default_value = "data/")]
    out: PathBuf,
    #[arg(long)]
    extras: Option<PathBuf>,
    #[arg(long, value_parser = ["rocksdb", "redb", "memory"], default_value = "rocksdb")]
    store: String,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let cli = Cli::parse();
    match &cli.command {
        Some(Commands::Config) | None => {
            let validated = load_config(&cli)?;
            eprint!("{}", validated.to_effective_toml());
            if let Some(run_dir) = &cli.run_dir {
                validated
                    .write_effective(run_dir)
                    .map_err(|e| e.to_string())?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(Commands::Inspect(cli)) => match &cli.command {
            InspectCommands::Diff { a, b } => run_inspect_diff(a, b),
        },
        Some(Commands::GenWorld(args)) => run_gen_world(&cli, args),
        Some(Commands::Shard { id }) => run_role(&cli, ActorId::Shard(ShardId(*id))),
        Some(Commands::Gateway { id }) => run_role(&cli, ActorId::Gateway(*id)),
        Some(Commands::Coord) => run_role(&cli, ActorId::Coordinator),
        Some(Commands::Up { run_id, supervise }) => run_up(&cli, run_id.clone(), *supervise),
        Some(Commands::Down { run_id }) => {
            let cfg = load_config(&cli)?;
            let cfg = LauncherConfig::from_validated(&cfg).map_err(|e| e.to_string())?;
            done(down(&cli.root, run_id.as_deref(), &cfg))
        }
        Some(Commands::Kill { role, id, run_id }) => {
            done(kill(&cli.root, run_id.as_deref(), *role, *id))
        }
        Some(Commands::Impair {
            link,
            link_profile,
            run_id,
        }) => {
            let cfg = load_config(&cli)?;
            let run_id = run_id.as_deref();
            done(impair(&cli.root, run_id, link, link_profile, &cfg))
        }
    }
}

fn done(result: Result<(), LauncherError>) -> Result<ExitCode, String> {
    result
        .map(|()| ExitCode::SUCCESS)
        .map_err(|e| e.to_string())
}

fn run_up(cli: &Cli, run_id: Option<String>, supervise: bool) -> Result<ExitCode, String> {
    let interrupted = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&interrupted);
    ctrlc::set_handler(move || flag.store(true, Ordering::Release)).map_err(|e| e.to_string())?;
    let cluster = up(UpOpts {
        root: cli.root.clone(),
        run_id,
        exe: std::env::current_exe().map_err(|e| e.to_string())?,
        ports: PortPlan::load(&cli.root.join(&cli.ports)).map_err(|e| e.to_string())?,
        validated: load_config(cli)?,
        common_args: common_args(cli),
        env: vec![(OVERRIDES_VAR.to_string(), overrides_json(cli)?)],
        interrupted,
    })
    .map_err(|e| e.to_string())?;
    println!("running in {}", cluster.run_dir().display());
    if supervise {
        return done(cluster.supervise());
    }
    Ok(ExitCode::SUCCESS)
}

fn run_role(cli: &Cli, me: ActorId) -> Result<ExitCode, String> {
    let validated = load_config(cli)?;
    let ports_path = cli.root.join(&cli.ports);
    let plan = PortPlan::load(&ports_path).map_err(|e| e.to_string())?;
    run_link_role(&LinkRoleOpts {
        me,
        ports: plan,
        validated,
        run_dir: cli.run_dir.clone(),
    })
    .map_err(|e| e.to_string())?;
    Ok(ExitCode::SUCCESS)
}

/// Passes the overrides of `sw up` to the processes it starts. Unlike arguments, the environment is
/// not shown to other users of the computer.
const OVERRIDES_VAR: &str = "SW_OVERRIDES";

fn overrides_json(cli: &Cli) -> Result<String, String> {
    serde_json::to_string(&build_overrides(cli)).map_err(|e| e.to_string())
}

fn inherited_overrides(json: Option<String>) -> Result<Vec<String>, String> {
    json.map_or(Ok(Vec::new()), |json| {
        serde_json::from_str(&json).map_err(|e| format!("{OVERRIDES_VAR}: {e}"))
    })
}

/// The flags that, with [`OVERRIDES_VAR`], make another `sw` process load the same configuration as
/// this one.
fn common_args(cli: &Cli) -> Vec<String> {
    let mut args = vec![
        "--root".to_string(),
        cli.root.display().to_string(),
        "--ports".to_string(),
        cli.ports.display().to_string(),
    ];
    let named = [("--profile", &cli.profile), ("--scenario", &cli.scenario)];
    for (flag, value) in named {
        if let Some(value) = value {
            args.extend([flag.to_string(), value.clone()]);
        }
    }
    args
}

fn run_gen_world(cli: &Cli, args: &GenWorldCli) -> Result<ExitCode, String> {
    let mut overrides = build_overrides(cli);
    overrides.push(format!("run.seed={}", args.seed));
    overrides.push(format!("run.dataset=\"{}\"", args.dataset));
    let sources = ConfigSources::from_root(
        &cli.root,
        cli.profile.as_deref(),
        cli.scenario.as_deref(),
        overrides,
    )
    .map_err(|e| e.to_string())?;
    let cfg = sources.load().map_err(|e| e.to_string())?;
    let extras = if let Some(path) = &args.extras {
        let src = fs::read_to_string(path).map_err(|e| e.to_string())?;
        WorldgenExtras::from_toml_str(&src).map_err(|e| e.to_string())?
    } else {
        WorldgenExtras::default()
    };
    let out = args.out.join(format!("{}-{}", args.dataset, args.seed));
    let store_kind = parse_store_kind(&args.store)?;
    let manifest = generate_dataset(&cfg, &extras, &out, store_kind).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?
    );
    Ok(ExitCode::SUCCESS)
}

fn run_inspect_diff(a: &PathBuf, b: &PathBuf) -> Result<ExitCode, String> {
    let dump_a: HashDump = read_hash_dump(a)?;
    let dump_b: HashDump = read_hash_dump(b)?;
    match diff(&dump_a, &dump_b) {
        None => {
            println!("identical");
            Ok(ExitCode::SUCCESS)
        }
        Some(div) => {
            let chunk = div
                .chunk
                .map(|c| format!("({}, {})", c.x, c.z))
                .unwrap_or_else(|| "none".to_string());
            let entity = div
                .entity
                .map(|e| e.to_string())
                .unwrap_or_else(|| "none".to_string());
            println!(
                "first divergence at tick {}: chunk {} entity {}: {}",
                div.tick, chunk, entity, div.detail
            );
            Ok(ExitCode::from(1))
        }
    }
}

fn read_hash_dump(path: &PathBuf) -> Result<HashDump, String> {
    let src = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    serde_json::from_str(&src).map_err(|e| format!("parse {}: {e}", path.display()))
}

fn load_config(cli: &Cli) -> Result<ValidatedConfig, String> {
    let mut overrides = inherited_overrides(std::env::var(OVERRIDES_VAR).ok())?;
    overrides.extend(build_overrides(cli));
    let sources = ConfigSources::from_root(
        &cli.root,
        cli.profile.as_deref(),
        cli.scenario.as_deref(),
        overrides,
    )
    .map_err(|e| e.to_string())?;
    sources.load().map_err(|e| e.to_string())
}

fn build_overrides(cli: &Cli) -> Vec<String> {
    let mut overrides = Vec::new();
    if let Some(v) = &cli.mode {
        overrides.push(format!("run.mode=\"{v}\""));
    }
    if let Some(v) = &cli.barrier {
        overrides.push(format!("run.barrier=\"{v}\""));
    }
    if let Some(v) = &cli.handoff {
        overrides.push(format!("run.handoff=\"{v}\""));
    }
    if let Some(v) = &cli.layout {
        overrides.push(format!("shard.layout=\"{v}\""));
    }
    if let Some(v) = &cli.pool {
        let normalized = v.replace('-', "_");
        overrides.push(format!("shard.pool=\"{normalized}\""));
    }
    if let Some(v) = &cli.run_kind {
        overrides.push(format!("run.run=\"{v}\""));
    }
    if let Some(v) = &cli.impair {
        overrides.push(format!("run.impair=\"{v}\""));
    }
    if let Some(v) = cli.gateways {
        overrides.push(format!("run.gateways={v}"));
    }
    if let Some(v) = cli.ticks {
        overrides.push(format!("run.ticks={v}"));
    }
    if let Some(v) = cli.seed {
        overrides.push(format!("run.seed={v}"));
    }
    if let Some(v) = &cli.dataset {
        overrides.push(format!("run.dataset=\"{v}\""));
    }
    if let Some(v) = &cli.record_inputs {
        overrides.push(format!("run.record_inputs=\"{v}\""));
    }
    if let Some(v) = &cli.replay_inputs {
        overrides.push(format!("run.replay_inputs=\"{v}\""));
    }
    overrides.extend(cli.set.clone());
    overrides
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn overrides_reach_other_processes_but_not_their_arguments() {
        let secret = "store.postgres_url=\"postgres://a:hunter2@b/c\"";
        let cli = Cli::try_parse_from(["sw", "--gateways", "4", "--set", secret]).unwrap();
        assert!(!common_args(&cli).concat().contains("hunter2"));
        let inherited = inherited_overrides(Some(overrides_json(&cli).unwrap()));
        assert_eq!(inherited, Ok(build_overrides(&cli)));
        assert_eq!(inherited_overrides(None), Ok(Vec::new()));
        assert!(inherited_overrides(Some("x".to_string())).is_err());
    }

    #[test]
    fn flag_override_translation_order() {
        let cli =
            Cli::try_parse_from(["sw", "--gateways", "4", "--set", "run.gateways=5"]).unwrap();
        let overrides = build_overrides(&cli);
        assert_eq!(overrides[0], "run.gateways=4");
        assert_eq!(overrides[1], "run.gateways=5");
    }

    #[test]
    fn brick_layout_writes_run_file() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(
            root.join("config/default.toml"),
            include_str!("../../../config/default.toml"),
        )
        .unwrap();
        let run_dir = root.join("run");
        let cli = Cli::try_parse_from([
            "sw",
            "--root",
            root.to_str().unwrap(),
            "--layout",
            "brick",
            "--run-dir",
            run_dir.to_str().unwrap(),
            "config",
        ])
        .unwrap();
        let v = load_config(&cli).unwrap();
        assert_eq!(v.derived.shard_count, 10);
        v.write_effective(&run_dir).unwrap();
        assert!(run_dir.join("effective_config.toml").exists());
    }

    #[test]
    fn halo_too_small_fails_with_message() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(
            root.join("config/default.toml"),
            include_str!("../../../config/default.toml"),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "sw",
            "--root",
            root.to_str().unwrap(),
            "--set",
            "seams.halo_width_chunks=1",
            "config",
        ])
        .unwrap();
        let err = load_config(&cli).err().expect("expected config error");
        assert!(err.contains("halo too small"));
    }

    #[test]
    #[ignore = "requires SW_PROCESS_TESTS=1"]
    fn launcher_up_down() {
        if std::env::var("SW_PROCESS_TESTS").as_deref() != Ok("1") {
            return;
        }
        let exe = std::env::var_os("CARGO_BIN_EXE_sw")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().and_then(|d| d.parent()).map(|d| d.join("sw")))
            })
            .filter(|p| p.exists())
            .expect("sw binary path (build with `cargo build -p sw` first)");
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let root = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        let status = std::process::Command::new(&exe)
            .current_dir(&root)
            .args([
                "--root",
                root.to_str().unwrap(),
                "--set",
                "run.impair=none",
                "up",
            ])
            .status()
            .unwrap();
        assert!(status.success(), "sw up failed");

        let runs = root.join("runs");
        let run_dir = fs::read_dir(&runs)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
            .expect("run dir");
        let pids_json = fs::read_to_string(run_dir.join("pids.json")).unwrap();
        let pids: Vec<sw_sim::launcher::PidRecord> = serde_json::from_str(&pids_json).unwrap();
        assert_eq!(pids.len(), 11, "expected 11 processes");
        for rec in &pids {
            let health = format!("http://127.0.0.1:{}/health", rec.metrics_port);
            let resp = ureq::get(&health).call().expect("health");
            assert_eq!(resp.status(), 200);
            assert_eq!(resp.into_string().unwrap(), "ok");
        }
        let coord_port = pids
            .iter()
            .find(|p| p.role == Role::Coord)
            .expect("coord")
            .metrics_port;
        let ping = ureq::post(&format!("http://127.0.0.1:{coord_port}/ping-all"))
            .call()
            .expect("ping-all");
        assert_eq!(ping.status(), 200);
        let body = ping.into_string().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(
            parsed
                .get("links")
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty())
        );

        let status = std::process::Command::new(&exe)
            .args(["down", "--root", root.to_str().unwrap()])
            .status()
            .unwrap();
        assert!(status.success(), "sw down failed");
        for rec in &pids {
            let alive = std::process::Command::new("kill")
                .args(["-0", &rec.pid.to_string()])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(!alive, "process {} still alive", rec.pid);
        }
    }
}
