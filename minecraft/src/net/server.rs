use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::{info, warn};

use super::chunk_cache::ChunkCache;
use super::connection::{Connection, ConnectionError};
use super::login::{self, ServerStatus};
use super::play;
use super::registries::{RegistryError, RegistryPackets};
use crate::config::{PublicAddress, ServerConfig, require_private};
use crate::world::{PlayerId, WorldHandle};

/// How long clients get to take their disconnect message when the server stops.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub enum BindError {
    #[error(transparent)]
    PublicAddress(#[from] PublicAddress),
    #[error("could not listen on {address}: {source}")]
    Listen {
        address: SocketAddr,
        source: io::Error,
    },
    #[error(transparent)]
    Registries(#[from] RegistryError),
}

pub struct Server {
    listener: TcpListener,
    shared: Arc<Shared>,
}

struct Shared {
    config: ServerConfig,
    world: WorldHandle,
    registries: RegistryPackets,
    chunks: ChunkCache,
    slots: Arc<Semaphore>,
    next_player: AtomicU32,
}

impl Server {
    pub async fn bind(config: ServerConfig, world: WorldHandle) -> Result<Self, BindError> {
        require_private(config.listen.ip())?;
        let registries = RegistryPackets::encode()?;
        let listener =
            TcpListener::bind(config.listen)
                .await
                .map_err(|source| BindError::Listen {
                    address: config.listen,
                    source,
                })?;
        Ok(Self {
            listener,
            shared: Arc::new(Shared {
                slots: Arc::new(Semaphore::new(config.max_connections)),
                config,
                world,
                registries,
                chunks: ChunkCache::new(),
                next_player: AtomicU32::new(1),
            }),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Serves clients until `shutdown` completes. Stopping the world is up to the caller, and makes
    /// connected players leave.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        let mut connections = JoinSet::new();
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                () = &mut shutdown => break,
                Some(_) = connections.join_next() => {}
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let Ok(slot) = Arc::clone(&self.shared.slots).try_acquire_owned() else {
                            warn!(%peer, "turned away a client, the server is full");
                            continue;
                        };
                        connections.spawn(serve(Arc::clone(&self.shared), stream, peer, slot));
                    }
                    Err(error) => {
                        warn!(%error, "could not accept a connection");
                        // Running out of file descriptors would otherwise make this a busy loop.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
        let finished = async { while connections.join_next().await.is_some() {} };
        if timeout(SHUTDOWN_GRACE, finished).await.is_err() {
            warn!("some clients did not disconnect in time");
        }
    }
}

async fn serve(
    shared: Arc<Shared>,
    stream: TcpStream,
    peer: SocketAddr,
    _slot: OwnedSemaphorePermit,
) {
    match session(&shared, stream).await {
        Ok(()) | Err(ConnectionError::Closed) => info!(%peer, "disconnected"),
        Err(error) => info!(%peer, %error, "disconnected"),
    }
}

async fn session(shared: &Shared, stream: TcpStream) -> Result<(), ConnectionError> {
    stream.set_nodelay(true)?;
    let config = &shared.config;
    let mut connection = Connection::new(stream, config.write_timeout);
    let status = ServerStatus {
        online: config.max_connections - shared.slots.available_permits() - 1,
        capacity: config.max_connections,
    };
    let login = login::handshake(&mut connection, status, &shared.registries);
    let logged_in = timeout(config.login_timeout, login)
        .await
        .map_err(|_| ConnectionError::LoginTimeout)??;
    let Some(client) = logged_in else {
        return Ok(());
    };
    let player = PlayerId(shared.next_player.fetch_add(1, Ordering::Relaxed));
    let (world, chunks) = (&shared.world, &shared.chunks);
    play::run(&mut connection, config, world, chunks, player, client).await
}
