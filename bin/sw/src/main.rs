use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{ArgAction, Parser, Subcommand};
use sw_core::{ConfigSources, ValidatedConfig};
use sw_world::{HashDump, diff};

#[derive(Parser, Debug)]
#[command(name = "sw")]
struct Cli {
    #[arg(long, global = true, default_value = ".")]
    root: PathBuf,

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
    }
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
    let overrides = build_overrides(cli);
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
}
