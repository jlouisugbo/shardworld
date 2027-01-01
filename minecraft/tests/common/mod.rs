#![allow(dead_code, reason = "each test binary uses only part of this")]

pub mod bot;

use std::io::Cursor;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use azalea_buf::Ctx;
use azalea_protocol::packets::Packet;
use azalea_protocol::packets::game::{ClientboundGamePacket, ServerboundGamePacket};
use azalea_protocol::read::{compression_decoder, deserialize_packet};
use azalea_protocol::write::serialize_packet;
use azalea_registry::holder::default::VANILLA_SYNCHRONIZED_REGISTRIES;
use sw_core::Config;
use sw_minecraft::config::ServerConfig;
use sw_minecraft::net::Server;
use sw_minecraft::saves::ChunkStore;
use sw_minecraft::world::{SAVE_INTERVAL, World};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

pub struct TestServer {
    pub address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
    /// The world of a test that does not care where it is.
    _dir: Option<TempDir>,
}

impl TestServer {
    pub async fn start(config: ServerConfig) -> Self {
        Self::start_with(config, test_world()).await
    }

    pub async fn start_with(config: ServerConfig, world_config: Config) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut server = Self::start_in(dir.path(), config, world_config, SAVE_INTERVAL).await;
        server._dir = Some(dir);
        server
    }

    pub async fn start_in(
        dir: &Path,
        config: ServerConfig,
        world_config: Config,
        save_interval: Duration,
    ) -> Self {
        let world_config = world_config.validate().unwrap();
        let (store, chunks) = ChunkStore::open(dir, &world_config).unwrap();
        let world = World::new(world_config, chunks).unwrap();
        let (world, world_task) = world.spawn(store, save_interval);
        let server = Server::bind(config, world).await.unwrap();
        let address = server.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(server.run(async move {
            let _ = stopped.await;
            world_task.stop().await.unwrap();
        }));
        Self {
            address,
            stop,
            task,
            _dir: None,
        }
    }

    pub async fn stop(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(5), self.task)
            .await
            .expect("the server should stop")
            .expect("the server should not panic");
    }

    /// The server list's view of the server. Written without a protocol library.
    pub async fn status(&self) -> String {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        stream.write_all(&handshake(1)).await.unwrap();
        stream.write_all(&[1, 0]).await.unwrap();
        let reply = read_frame(&mut stream).await;
        // The packet id, then the length of the JSON in two bytes.
        assert_eq!(reply[0], 0);
        String::from_utf8(reply[3..].to_vec()).unwrap()
    }
}

pub fn test_world() -> Config {
    let mut config = Config::from_toml_str(include_str!("../../../config/default.toml")).unwrap();
    // Small, so that a short walk loads and unloads chunks.
    config.world.view_distance_chunks = 2;
    config
}

pub fn test_config() -> ServerConfig {
    ServerConfig {
        listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        login_timeout: Duration::from_secs(10),
        keep_alive_interval: Duration::from_secs(1),
        write_timeout: Duration::from_secs(1),
        ..ServerConfig::default()
    }
}

/// A handshake for protocol 779. `next` is 1 for a status ping and 2 for a login.
pub fn handshake(next: u8) -> Vec<u8> {
    let mut packet = vec![0, 0x8b, 0x06, 9];
    packet.extend(b"localhost");
    packet.extend([0x63, 0xdd, next]);
    packet.insert(0, packet.len() as u8);
    packet
}

fn context() -> Ctx<'static> {
    Ctx::from(&*VANILLA_SYNCHRONIZED_REGISTRIES)
}

pub fn put(out: &mut Vec<u8>, packet: impl Packet<ServerboundGamePacket>) {
    let body = serialize_packet(context(), &packet.into_variant()).unwrap();
    // Too short to be compressed, which the 0 says.
    out.extend([body.len() as u8 + 1, 0]);
    out.extend(body);
}

pub fn decode(frame: &[u8]) -> ClientboundGamePacket {
    deserialize_packet(context(), &mut Cursor::new(frame)).unwrap()
}

pub async fn read_frame(stream: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
    let read = async {
        let (mut length, mut shift) = (0, 0);
        loop {
            let byte = stream.read_u8().await.unwrap();
            length |= usize::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                break;
            }
        }
        let mut frame = vec![0; length];
        stream.read_exact(&mut frame).await.unwrap();
        frame
    };
    timeout(Duration::from_secs(5), read)
        .await
        .expect("the server should answer")
}

/// Reads a packet as it is sent after the login.
pub async fn read_packet(stream: &mut (impl AsyncRead + Unpin)) -> Vec<u8> {
    let frame = read_frame(stream).await;
    compression_decoder(&mut Cursor::new(&frame), 256)
        .unwrap()
        .into_vec()
}

/// Reads what the server says to a client that it lets in.
pub async fn read_login(stream: &mut TcpStream) {
    assert_eq!(
        read_frame(stream).await,
        [3, 0x80, 2],
        "compression from 256"
    );
    assert_eq!(read_frame(stream).await[0], 2, "login finished");
}

pub fn login_start(name: &str) -> Vec<u8> {
    let mut packet = vec![0, name.len() as u8];
    packet.extend(name.as_bytes());
    packet.extend([0; 16]);
    packet.insert(0, packet.len() as u8);
    packet
}

/// Enters the world with packets written by hand. Nobody reads or writes after that by itself.
pub async fn join_by_hand(server: &TestServer, name: &str) -> TcpStream {
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    let login_acknowledged = [1, 3];
    let mut known_packs = vec![25, 0, 7, 1, 9];
    known_packs.extend(b"minecraft\x04core\x0626.4.1");
    let finish_configuration = [2, 0, 3];

    stream.write_all(&handshake(2)).await.unwrap();
    stream.write_all(&login_start(name)).await.unwrap();
    read_login(&mut stream).await;
    stream.write_all(&login_acknowledged).await.unwrap();
    stream.write_all(&known_packs).await.unwrap();
    while read_packet(&mut stream).await != [3] {}
    stream.write_all(&finish_configuration).await.unwrap();
    stream
}
