use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context;
use clap::Parser;
use sw_core::Config;
use sw_minecraft::config::ServerConfig;
use sw_minecraft::net::Server;
use sw_minecraft::saves::ChunkStore;
use sw_minecraft::world::{SAVE_INTERVAL, World};
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

/// Lets an unmodified Minecraft Java 26.4.1 client walk around in a shardworld world.
#[derive(Parser)]
struct Args {
    /// Where to listen. Must be a loopback, private or Tailscale address, since accounts are not
    /// checked.
    #[arg(long, default_value_t = ServerConfig::default().listen)]
    listen: SocketAddr,
    /// The world's configuration.
    #[arg(
        long,
        default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/default.toml")
    )]
    config: PathBuf,
    /// The directory that keeps what players build. It is created if it is not there.
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/data/world"))]
    world: PathBuf,
    /// How many players can be on at once.
    #[arg(
        long,
        default_value_t = ServerConfig::default().max_connections as u16,
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    max_players: u16,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    let args = Args::parse();
    let toml = std::fs::read_to_string(&args.config)
        .with_context(|| format!("could not read {}", args.config.display()))?;
    let world_config = Config::from_toml_str(&toml)?.validate()?;
    let config = ServerConfig {
        listen: args.listen,
        max_connections: args.max_players.into(),
        ..ServerConfig::default()
    };

    let (store, chunks) = ChunkStore::open(&args.world, &world_config)?;
    let (world, mut task) = World::new(world_config, chunks)?.spawn(store, SAVE_INTERVAL);
    let server = Server::bind(config, world).await?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    info!(address = %server.local_addr()?, "listening, stop with Ctrl-C");
    let mut result = Ok(());
    server
        .run(async {
            tokio::select! {
                _ = interrupt.recv() => {}
                _ = terminate.recv() => {}
                error = task.failed() => {
                    error!(%error, "the world stopped");
                    result = Err(error);
                    return;
                }
            }
            info!("stopping");
            // Connections notice that the world is gone and say goodbye to their clients.
            result = task.stop().await;
        })
        .await;
    if result.is_ok() {
        info!("stopped, the world is saved");
    }
    result
}
