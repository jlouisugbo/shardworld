use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context;
use clap::Parser;
use sw_core::Config;
use sw_minecraft::config::ServerConfig;
use sw_minecraft::net::Server;
use sw_minecraft::world::World;
use tokio::sync::oneshot;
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
        ..ServerConfig::default()
    };

    let (world, mut task) = World::new(world_config)?.spawn();
    let server = Server::bind(config, world).await?;
    info!(address = %server.local_addr()?, "listening, stop with Ctrl-C");
    let (failed, failure) = oneshot::channel();
    server
        .run(async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => info!("stopping"),
                error = task.failed() => {
                    error!(%error, "the world stopped");
                    let _ = failed.send(error);
                    return;
                }
            }
            // Connections notice that the world is gone and say goodbye to their clients.
            task.stop();
        })
        .await;
    failure.await.map_or(Ok(()), Err)
}
