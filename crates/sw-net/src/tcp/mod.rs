//! Real TCP links: one connection per link, resumed without loss or duplicates.

mod connection;
mod session;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, bounded};
use sw_core::ValidatedConfig;
use sw_proto::{ActorId, FrameKind, check_body_len};

use crate::config::NetConfig;
use crate::endpoint::Endpoint;
use crate::error::NetError;
use crate::link::{Frame, Inbound, Link, LinkStats, encode_wire_frame};
use crate::port_plan::{HostPort, PortPlan};
use crate::topology::Topology;
use connection::{Acceptor, run_dialer, run_writer};
use session::Session;

#[derive(Clone, Copy, Debug)]
pub struct TcpConfig {
    pub heartbeat_interval: Duration,
    /// A connection without a byte for this long is dead. Longer than `heartbeat_interval`.
    pub silence_timeout: Duration,
    pub connect_timeout: Duration,
    pub ack_interval: Duration,
    pub ack_frame_batch: u64,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    pub send_buffer_max_bytes: usize,
    pub inbound_queue_frames: usize,
}

impl TcpConfig {
    pub fn from_validated(cfg: &ValidatedConfig) -> Result<Self, NetError> {
        let net = NetConfig::from_validated(cfg)?;
        Ok(Self {
            heartbeat_interval: Duration::from_millis(cfg.seams.heartbeat_interval_ms),
            silence_timeout: Duration::from_millis(cfg.seams.failure_timeout_ms),
            connect_timeout: Duration::from_millis(net.connect_timeout_ms),
            ack_interval: Duration::from_millis(net.ack_interval_ms),
            ack_frame_batch: net.ack_frame_batch,
            reconnect_min: Duration::from_millis(net.reconnect_min_ms),
            reconnect_max: Duration::from_millis(net.reconnect_max_ms),
            send_buffer_max_bytes: net.send_buffer_max_bytes,
            inbound_queue_frames: net.inbound_queue_frames,
        })
    }
}

/// Dropping the link writes out what is queued, closes the connection and joins its threads.
pub struct TcpLink {
    session: Arc<Session>,
    writer: Option<JoinHandle<()>>,
    dialer: Option<JoinHandle<()>>,
    /// Shared by all links on one listening port; the last one stops it.
    _acceptor: Option<Arc<Acceptor>>,
}

/// Cuts a link's current connection, for tests and fault injection.
#[derive(Clone)]
pub struct ConnectionKiller(Arc<Session>);

impl ConnectionKiller {
    pub fn kill(&self) {
        self.0.kill_connection();
    }
}

impl TcpLink {
    fn dial(session: Arc<Session>, target: HostPort) -> Self {
        let dialer = Arc::clone(&session);
        let dialer = thread::spawn(move || run_dialer(&dialer, &target));
        Self {
            writer: Some(spawn_writer(&session)),
            session,
            dialer: Some(dialer),
            _acceptor: None,
        }
    }

    fn accept(session: Arc<Session>, acceptor: Arc<Acceptor>) -> Self {
        Self {
            writer: Some(spawn_writer(&session)),
            session,
            dialer: None,
            _acceptor: Some(acceptor),
        }
    }

    pub fn kill_connection(&self) {
        self.session.kill_connection();
    }

    /// For when the link itself has moved into an `Endpoint`.
    pub fn killer(&self) -> ConnectionKiller {
        ConnectionKiller(Arc::clone(&self.session))
    }
}

fn spawn_writer(session: &Arc<Session>) -> JoinHandle<()> {
    let session = Arc::clone(session);
    thread::spawn(move || run_writer(&session))
}

impl Drop for TcpLink {
    fn drop(&mut self) {
        self.session.begin_close();
        if let Some(writer) = self.writer.take() {
            connection::join(writer);
        }
        self.session.finish_close();
        if let Some(dialer) = self.dialer.take() {
            connection::join(dialer);
        }
    }
}

impl Link for TcpLink {
    fn peer(&self) -> ActorId {
        self.session.peer
    }

    fn send(&self, frame: Frame) -> Result<(), NetError> {
        match frame.kind {
            FrameKind::Envelope | FrameKind::ClientBatch | FrameKind::ClientInput => {}
            FrameKind::LinkHello | FrameKind::LinkAck | FrameKind::Heartbeat => {
                return Err(NetError::ReservedFrame(frame.kind));
            }
        }
        check_body_len(frame.body.len())?;
        self.session.push(encode_wire_frame(&frame))
    }

    fn stats(&self) -> LinkStats {
        self.session.stats()
    }

    fn last_heard(&self) -> Option<Instant> {
        self.session.last_heard()
    }

    fn failure(&self) -> Option<NetError> {
        self.session.failure()
    }
}

/// Two connected links over localhost; `a` dials `b`.
pub fn tcp_link_pair(
    a: ActorId,
    b: ActorId,
    a_inbound: Sender<Inbound>,
    b_inbound: Sender<Inbound>,
    cfg: TcpConfig,
) -> Result<(TcpLink, TcpLink), NetError> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let target = HostPort::from(listener.local_addr()?);
    let session_b = Arc::new(Session::new(b, a, cfg, b_inbound));
    let acceptor = Arc::new(Acceptor::spawn(
        listener,
        vec![Arc::clone(&session_b)],
        cfg,
    )?);
    let link_b = TcpLink::accept(session_b, acceptor);
    let link_a = TcpLink::dial(Arc::new(Session::new(a, b, cfg, a_inbound)), target);
    wait_connected([&link_a, &link_b], cfg.connect_timeout)?;
    Ok((link_a, link_b))
}

fn wait_connected<'a>(
    links: impl IntoIterator<Item = &'a TcpLink>,
    timeout: Duration,
) -> Result<(), NetError> {
    let deadline = Instant::now() + timeout;
    let mut missing = Vec::new();
    for link in links {
        let left = deadline.saturating_duration_since(Instant::now());
        if !link.session.wait_connected(left)? {
            missing.push(link.peer());
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(NetError::NotConnected(missing))
    }
}

pub struct TcpEndpointBuilder {
    me: ActorId,
    plan: PortPlan,
    topo: Topology,
    cfg: TcpConfig,
    proxy_ports: BTreeMap<(ActorId, ActorId), u16>,
}

impl TcpEndpointBuilder {
    pub fn new(me: ActorId, plan: PortPlan, topo: Topology, cfg: TcpConfig) -> Self {
        Self {
            me,
            plan,
            topo,
            cfg,
            proxy_ports: BTreeMap::new(),
        }
    }

    /// Dials the given local proxy port instead of the peer, keyed by `(low, high)` link.
    pub fn with_proxy_ports(mut self, proxy_ports: BTreeMap<(ActorId, ActorId), u16>) -> Self {
        self.proxy_ports = proxy_ports;
        self
    }

    /// Opens every link of this actor and waits until all have been connected.
    pub fn connect_all(self, timeout: Duration) -> Result<Endpoint, NetError> {
        let mut peer_rx = BTreeMap::new();
        let mut links = Vec::new();
        let mut accepting: BTreeMap<HostPort, Vec<Arc<Session>>> = BTreeMap::new();

        for &(low, high, class) in &self.topo.links {
            let peer = match self.me {
                me if me == low => high,
                me if me == high => low,
                _ => continue,
            };
            let (tx, rx) = bounded(self.cfg.inbound_queue_frames);
            peer_rx.insert(peer, rx);
            let session = Arc::new(Session::new(self.me, peer, self.cfg, tx));
            let listen = self.plan.listen_addr(high, class)?;
            if self.me == high {
                accepting.entry(listen).or_default().push(session);
            } else {
                let target = match self.proxy_ports.get(&(low, high)) {
                    Some(&port) => HostPort::loopback(port),
                    None => listen,
                };
                links.push(TcpLink::dial(session, target));
            }
        }

        for (listen, sessions) in accepting {
            let listener = TcpListener::bind(listen.resolve()?)
                .map_err(|e| NetError::Config(format!("listen on {listen}: {e}")))?;
            let acceptor = Arc::new(Acceptor::spawn(listener, sessions.clone(), self.cfg)?);
            links.extend(
                sessions
                    .into_iter()
                    .map(|session| TcpLink::accept(session, Arc::clone(&acceptor))),
            );
        }

        wait_connected(&links, timeout)?;
        let mut endpoint = Endpoint::new(self.me, peer_rx);
        for link in links {
            endpoint.add_link(Box::new(link));
        }
        Ok(endpoint)
    }
}
