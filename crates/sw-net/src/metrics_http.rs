//! The small HTTP server every role runs on its metrics port, and a matching client.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::NetError;

/// Requests are a request line and a few headers; bodies are ignored.
const MAX_REQUEST: usize = 8 * 1024;
const ACCEPT_POLL: Duration = Duration::from_millis(10);

#[derive(Default, Clone)]
pub struct MetricsRegistry {
    inner: Arc<Mutex<BTreeMap<String, String>>>,
}

impl MetricsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, key: impl Into<String>, value: impl Into<String>) {
        self.inner
            .lock()
            .expect("metrics lock")
            .insert(key.into(), value.into());
    }

    pub fn snapshot(&self) -> BTreeMap<String, String> {
        self.inner.lock().expect("metrics lock").clone()
    }

    /// `key value` lines.
    fn render(&self) -> String {
        let mut out = String::new();
        for (key, value) in &*self.inner.lock().expect("metrics lock") {
            writeln!(out, "{key} {value}").expect("writing to a String");
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub body: String,
}

impl HttpReply {
    pub fn ok(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            body: body.into(),
        }
    }

    pub fn error(body: impl Into<String>) -> Self {
        Self {
            status: 500,
            body: body.into(),
        }
    }

    fn forbidden() -> Self {
        Self {
            status: 403,
            body: "not for browsers".to_string(),
        }
    }

    fn not_found() -> Self {
        Self {
            status: 404,
            body: "not found".to_string(),
        }
    }
}

/// Serves `GET /health`, `GET /metrics` and the role's own `POST` paths until dropped.
pub struct MetricsHttp {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MetricsHttp {
    /// `post` answers `POST <path>`, or returns `None` for a path the role does not have.
    /// `io_timeout` bounds how long one client can hold the single server thread.
    pub fn spawn(
        addr: SocketAddr,
        registry: MetricsRegistry,
        io_timeout: Duration,
        post: impl Fn(&str) -> Option<HttpReply> + Send + 'static,
    ) -> Result<Self, NetError> {
        let listener = TcpListener::bind(addr)
            .map_err(|e| NetError::Config(format!("listen on {addr}: {e}")))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_seen = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !stop_seen.load(Ordering::Acquire) {
                match listener.accept() {
                    // A client that hangs up or stalls is its own problem.
                    Ok((stream, _)) => drop(serve(&stream, &registry, io_timeout, &post)),
                    Err(_) => thread::sleep(ACCEPT_POLL),
                }
            }
        });
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for MetricsHttp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
            && !thread::panicking()
        {
            panic!("the metrics thread panicked");
        }
    }
}

fn serve(
    mut stream: &TcpStream,
    registry: &MetricsRegistry,
    io_timeout: Duration,
    post: &impl Fn(&str) -> Option<HttpReply>,
) -> Result<(), NetError> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(io_timeout))?;
    let request = read_head(stream, Instant::now() + io_timeout)?;
    let mut line = request.split_whitespace();
    let reply = match (line.next(), line.next()) {
        (Some("POST"), _) if is_from_browser(&request) => HttpReply::forbidden(),
        (Some("GET"), Some("/health")) => HttpReply::ok("ok"),
        (Some("GET"), Some("/metrics")) => HttpReply::ok(registry.render()),
        (Some("POST"), Some(path)) => post(path).unwrap_or_else(HttpReply::not_found),
        _ => HttpReply::not_found(),
    };
    let reason = match reply.status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let response = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.status,
        reply.body.len(),
        reply.body
    );
    stream.write_all(response.as_bytes())?;
    Ok(())
}

/// Browsers name the page that makes them send a `POST`. Any website could do that to a port on the
/// computer of its visitor, and our own tools never send this header.
fn is_from_browser(request: &str) -> bool {
    let mut headers = request.lines().skip(1).filter_map(|l| l.split_once(':'));
    headers.any(|(name, _)| name.trim().eq_ignore_ascii_case("origin"))
}

/// Reads up to the blank line that ends the headers.
fn read_head(mut stream: &TcpStream, deadline: Instant) -> Result<String, NetError> {
    let mut head = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(NetError::Timeout);
        }
        if head.len() > MAX_REQUEST {
            return Err(NetError::Io(std::io::ErrorKind::InvalidData));
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut chunk)? {
            0 => return Err(NetError::Closed),
            n => head.extend_from_slice(&chunk[..n]),
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// One request to another role's metrics port.
pub fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    timeout: Duration,
) -> Result<HttpReply, NetError> {
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes())?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    let malformed = || NetError::Io(std::io::ErrorKind::InvalidData);
    let (head, body) = response.split_once("\r\n\r\n").ok_or_else(malformed)?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(malformed)?;
    Ok(HttpReply {
        status,
        body: body.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::load_test_lock;

    const TIMEOUT: Duration = Duration::from_millis(300);

    fn serve_on_free_port() -> (MetricsHttp, SocketAddr) {
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let registry = MetricsRegistry::new();
        registry.set("b", "2");
        registry.set("a", "1");
        let http = MetricsHttp::spawn(addr, registry, TIMEOUT, |path| match path {
            "/echo" => Some(HttpReply::ok("echoed")),
            _ => None,
        })
        .unwrap();
        (http, addr)
    }

    #[test]
    fn serves_health_metrics_and_role_paths() {
        let _load = load_test_lock();
        let (_http, addr) = serve_on_free_port();
        let get = |method, path| http_request(addr, method, path, TIMEOUT).unwrap();
        assert_eq!(get("GET", "/health"), HttpReply::ok("ok"));
        assert_eq!(get("GET", "/metrics"), HttpReply::ok("a 1\nb 2\n"));
        assert_eq!(get("POST", "/echo"), HttpReply::ok("echoed"));
        assert_eq!(get("POST", "/other").status, 404);
        assert_eq!(get("GET", "/healthy").status, 404);
    }

    #[test]
    fn a_split_request_is_understood_and_a_stalled_client_is_cut_off() {
        let _load = load_test_lock();
        let (_http, addr) = serve_on_free_port();
        let _stalled = TcpStream::connect(addr).unwrap();
        let mut slow = TcpStream::connect(addr).unwrap();
        slow.write_all(b"GET /hea").unwrap();
        thread::sleep(Duration::from_millis(20));
        slow.write_all(b"lth HTTP/1.1\r\n\r\n").unwrap();
        let mut response = String::new();
        slow.read_to_string(&mut response).unwrap();
        assert!(response.ends_with("\r\n\r\nok"), "{response}");
    }

    #[test]
    fn web_pages_cannot_control_a_role() {
        let _load = load_test_lock();
        let (_http, addr) = serve_on_free_port();
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .write_all(b"POST /echo HTTP/1.1\r\nHost: x\r\norigin: https://a.example\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }

    #[test]
    fn dropping_the_server_frees_the_port_and_a_taken_port_is_an_error() {
        let _load = load_test_lock();
        let (http, addr) = serve_on_free_port();
        let again = || MetricsHttp::spawn(addr, MetricsRegistry::new(), TIMEOUT, |_| None);
        assert!(matches!(again(), Err(NetError::Config(_))));
        drop(http);
        assert!(again().is_ok());
    }
}
