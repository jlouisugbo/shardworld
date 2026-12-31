#![allow(dead_code, reason = "each test binary uses only part of this")]

use std::net::SocketAddr;
use std::time::Duration;

use sw_core::Config;
use sw_minecraft::config::ServerConfig;
use sw_minecraft::net::Server;
use sw_minecraft::world::FixedWorld;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

pub struct TestServer {
    pub address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl TestServer {
    pub async fn start(config: ServerConfig) -> Self {
        let world_config = Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap();
        let (world, world_task) = FixedWorld::new(world_config).spawn();
        let server = Server::bind(config, world).await.unwrap();
        let address = server.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(server.run(async move {
            let _ = stopped.await;
            world_task.abort();
        }));
        Self {
            address,
            stop,
            task,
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

pub fn test_config() -> ServerConfig {
    ServerConfig {
        listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        login_timeout: Duration::from_secs(10),
        keep_alive_interval: Duration::from_secs(1),
        write_timeout: Duration::from_secs(1),
        // Small, so that a short walk loads and unloads chunks.
        max_view_distance: 2,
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

pub async fn read_frame(stream: &mut TcpStream) -> Vec<u8> {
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
