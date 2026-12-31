//! Bad clients must not hurt the server or anyone else on it.

mod common;

use std::time::Duration;

use common::{TestServer, handshake, read_frame, test_config};
use sw_minecraft::config::ServerConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};

/// Sends `bytes` and waits for the server to hang up.
async fn is_cut_off(server: &TestServer, bytes: &[u8]) -> bool {
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    // The server may hang up before it has read everything.
    let _ = stream.write_all(bytes).await;
    let mut rest = Vec::new();
    let read = timeout(Duration::from_secs(5), stream.read_to_end(&mut rest));
    read.await.is_ok()
}

fn login_start(name: &str) -> Vec<u8> {
    let mut packet = vec![0, name.len() as u8];
    packet.extend(name.as_bytes());
    packet.extend([0; 16]);
    packet.insert(0, packet.len() as u8);
    packet
}

#[tokio::test(flavor = "multi_thread")]
async fn garbage_and_oversized_frames_end_only_their_own_connection() {
    let server = TestServer::start(ServerConfig {
        // Some of these look like the start of a long frame.
        login_timeout: Duration::from_secs(1),
        ..test_config()
    })
    .await;
    let after_handshake = |bytes: &[u8]| [&handshake(2), bytes].concat();
    let cases = [
        ("noise", (0..=255).cycle().take(5000).collect()),
        ("an empty frame", vec![0]),
        ("an endless length", vec![0xff; 16]),
        ("a length of 2 MB", vec![0xff, 0xff, 0x7f]),
        ("an HTTP request", b"GET / HTTP/1.1\r\n\r\n".to_vec()),
        ("an unknown packet", after_handshake(&[2, 0x7f, 0])),
        ("a bad name", after_handshake(&login_start("not a name"))),
        ("an empty name", after_handshake(&login_start(""))),
        ("a transfer", handshake(3)),
        ("a cut off string", after_handshake(&[3, 0, 200, 1])),
    ];
    for (name, bytes) in cases {
        assert!(is_cut_off(&server, &bytes).await, "{name}");
    }
    assert!(server.status().await.contains("26.4.1"));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_may_leave_at_any_point() {
    let server = TestServer::start(test_config()).await;
    let login = [handshake(2), login_start("Leaver")].concat();
    for length in 0..=login.len() {
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        stream.write_all(&login[..length]).await.unwrap();
    }
    sleep(Duration::from_millis(200)).await;
    assert!(server.status().await.contains(r#""online":0"#));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stalled_logins_are_cut_off_and_free_their_slot() {
    let server = TestServer::start(ServerConfig {
        max_connections: 2,
        login_timeout: Duration::from_millis(500),
        ..test_config()
    })
    .await;
    let mut silent = TcpStream::connect(server.address).await.unwrap();
    let mut halfway = TcpStream::connect(server.address).await.unwrap();
    let login = [handshake(2), login_start("Staller")].concat();
    halfway.write_all(&login).await.unwrap();
    assert_eq!(read_frame(&mut halfway).await[0], 2, "login finished");

    // Both slots are taken, so a third client is turned away at once.
    let mut third = TcpStream::connect(server.address).await.unwrap();
    let refused = timeout(Duration::from_millis(300), third.read_u8()).await;
    assert!(refused.expect("the server is full").is_err());

    for stream in [&mut silent, &mut halfway] {
        let mut rest = Vec::new();
        let read = timeout(Duration::from_secs(2), stream.read_to_end(&mut rest)).await;
        assert!(read.is_ok(), "a stalled login should time out");
    }
    assert!(server.status().await.contains(r#""online":0"#));
    server.stop().await;
}
