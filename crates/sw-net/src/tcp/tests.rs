use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, bounded};
use sw_core::{ShardId, Tick};
use sw_proto::{
    ActorId, Control, Envelope, FrameKind, HEADER_LEN, MAX_FRAME, Msg, ProtoError, decode_header,
    encode_body, encode_envelope, encode_frame,
};

use super::{TcpConfig, TcpLink, tcp_link_pair};
use crate::config::LinkClass;
use crate::endpoint::Endpoint;
use crate::error::NetError;
use crate::link::{Frame, Inbound, Link};
use crate::port_plan::HostPort;
use crate::tests::load_test_lock;

const A: ActorId = ActorId::Shard(ShardId(1));
const B: ActorId = ActorId::Shard(ShardId(2));
const WAIT: Duration = Duration::from_secs(10);

fn config() -> TcpConfig {
    TcpConfig {
        heartbeat_interval: Duration::from_millis(50),
        silence_timeout: Duration::from_millis(400),
        connect_timeout: Duration::from_secs(5),
        ack_interval: Duration::from_millis(10),
        ack_frame_batch: 64,
        reconnect_min: Duration::from_millis(10),
        reconnect_max: Duration::from_millis(100),
        send_buffer_max_bytes: 64 * 1024 * 1024,
        inbound_queue_frames: 64,
    }
}

fn endpoint(me: ActorId, peer: ActorId, rx: Receiver<Inbound>, link: TcpLink) -> Endpoint {
    let mut ep = Endpoint::new(me, BTreeMap::from([(peer, rx)]));
    ep.add_link(Box::new(link));
    ep
}

fn pair(cfg: TcpConfig) -> (Endpoint, Endpoint, super::ConnectionKiller) {
    let (a_tx, a_rx) = bounded(cfg.inbound_queue_frames);
    let (b_tx, b_rx) = bounded(cfg.inbound_queue_frames);
    let (link_a, link_b) = tcp_link_pair(A, B, a_tx, b_tx, cfg).unwrap();
    let killer = link_a.killer();
    (
        endpoint(A, B, a_rx, link_a),
        endpoint(B, A, b_rx, link_b),
        killer,
    )
}

fn tick_done(tick: u64) -> Vec<Msg> {
    vec![Msg::Control(Control::TickDone(Tick(tick)))]
}

fn eventually(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !check() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        thread::sleep(Duration::from_millis(1));
    }
}

/// Sends `total` envelopes while draining nothing, cutting the connection at each kill point.
fn send_with_kills(
    ep: &mut Endpoint,
    to: ActorId,
    total: u64,
    kill_at: &[u64],
    killer: &super::ConnectionKiller,
) {
    let mut kills = 0;
    for seq in 1..=total {
        ep.send_envelope(to, seq, tick_done(seq)).unwrap();
        if kill_at.contains(&seq) {
            killer.kill();
            kills += 1;
            eventually("reconnect", || ep.stats()[&to].reconnects == kills);
        }
    }
}

fn receive_all(ep: &mut Endpoint, total: u64) -> Vec<u64> {
    let mut seqs = Vec::new();
    while (seqs.len() as u64) < total {
        let env = ep.recv_envelope(WAIT).unwrap().expect("envelope in time");
        assert_eq!(env.tick, env.seq);
        seqs.push(env.seq);
    }
    seqs
}

#[test]
fn tcp_link_resume_no_loss_no_dup() {
    let _load = load_test_lock();
    const TOTAL: u64 = 10_000;
    let (mut ep_a, mut ep_b, killer) = pair(config());

    // Both directions carry traffic, so both sides have to resume.
    let answers = thread::spawn(move || {
        let mut seqs = Vec::new();
        for _ in 0..TOTAL {
            let env = ep_b.recv_envelope(WAIT).unwrap().expect("envelope in time");
            ep_b.send_envelope(A, env.tick, env.msgs).unwrap();
            seqs.push(env.seq);
        }
        (seqs, ep_b)
    });
    let kill_at = random_kill_points(TOTAL);
    eprintln!("kill points {kill_at:?}");
    send_with_kills(&mut ep_a, B, TOTAL, &kill_at, &killer);

    let every_seq: Vec<u64> = (1..=TOTAL).collect();
    assert_eq!(receive_all(&mut ep_a, TOTAL), every_seq, "echo on A");
    let (seen_by_b, ep_b) = answers.join().unwrap();
    assert_eq!(seen_by_b, every_seq, "audit on B");
    for (ep, peer) in [(&ep_a, B), (&ep_b, A)] {
        let stats = &ep.stats()[&peer];
        assert_eq!(stats.reconnects, 3);
        assert_eq!(stats.seq_gaps, 0);
        assert_eq!(stats.duplicates_discarded, 0);
        assert_eq!(ep.recv_seq_snapshot()[&peer], TOTAL + 1);
    }
}

/// Three distinct points; the time seeds them and the test prints them.
fn random_kill_points(total: u64) -> Vec<u64> {
    use rand_core::{RngCore, SeedableRng};
    let seed = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos() as u64;
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(seed);
    let mut points = std::collections::BTreeSet::new();
    while points.len() < 3 {
        points.insert(1 + rng.next_u64() % (total - 1));
    }
    points.into_iter().collect()
}

#[test]
fn client_frames_survive_reconnects_in_order() {
    let _load = load_test_lock();
    let (ep_a, mut ep_b, killer) = pair(config());
    for i in 0..2_000_u32 {
        let body = i.to_le_bytes().to_vec();
        let kind = FrameKind::ClientBatch;
        ep_a.send_frame(B, Frame { kind, body }).unwrap();
        if i % 500 == 250 {
            killer.kill();
        }
    }
    for i in 0..2_000_u32 {
        let inbound = ep_b.recv(WAIT).unwrap().expect("frame in time");
        assert_eq!(inbound.frame.kind, FrameKind::ClientBatch);
        assert_eq!(inbound.frame.body, i.to_le_bytes());
    }
}

#[test]
fn acks_empty_the_send_buffer() {
    let _load = load_test_lock();
    let mut cfg = config();
    cfg.send_buffer_max_bytes = 4096;
    let (mut ep_a, mut ep_b, _) = pair(cfg);
    // Far more than the buffer holds; only acks can make room.
    let mut sent = 0;
    let deadline = Instant::now() + WAIT;
    while sent < 2_000 {
        match ep_a.send_envelope(B, sent + 1, tick_done(0)) {
            Ok(seq) => {
                sent += 1;
                assert_eq!(seq, sent);
            }
            Err(NetError::SendBufferFull(peer)) => {
                assert_eq!(peer, B);
                assert!(Instant::now() < deadline, "no ack made room");
                while ep_b
                    .recv_envelope(Duration::from_millis(1))
                    .unwrap()
                    .is_some()
                {}
            }
            Err(other) => panic!("{other}"),
        }
    }
}

#[test]
fn send_never_blocks_and_the_buffer_is_bounded_while_the_peer_is_away() {
    let _load = load_test_lock();
    let mut cfg = config();
    cfg.send_buffer_max_bytes = 100_000;
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = HostPort::from(nobody.local_addr().unwrap());
    let (tx, _rx) = bounded(1);
    let link = TcpLink::dial(super::Arc::new(super::Session::new(A, B, cfg, tx)), target);
    let frame = Frame {
        kind: FrameKind::ClientBatch,
        body: vec![0; 1000],
    };
    let started = Instant::now();
    let accepted = (0..1000)
        .take_while(|_| link.send(frame.clone()).is_ok())
        .count();
    assert_eq!(accepted, 100_000 / (1000 + HEADER_LEN));
    assert_eq!(link.send(frame), Err(NetError::SendBufferFull(B)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn link_control_frames_cannot_be_sent_by_the_actor() {
    let _load = load_test_lock();
    let (ep_a, _ep_b, _) = pair(config());
    let kind = FrameKind::LinkAck;
    let body = Vec::new();
    assert_eq!(
        ep_a.send_frame(B, Frame { kind, body }),
        Err(NetError::ReservedFrame(kind))
    );
}

#[test]
fn heartbeats_keep_an_idle_link_alive() {
    let _load = load_test_lock();
    let (ep_a, ep_b, _) = pair(config());
    thread::sleep(config().silence_timeout * 3);
    for (ep, peer) in [(&ep_a, B), (&ep_b, A)] {
        assert_eq!(ep.stats()[&peer].reconnects, 0);
        let silence = ep.last_heard(peer).expect("heard").elapsed();
        assert!(silence < config().silence_timeout, "{silence:?}");
    }
}

#[test]
fn queued_envelopes_are_flushed_when_the_endpoint_is_dropped() {
    let _load = load_test_lock();
    let (mut ep_a, mut ep_b, _) = pair(config());
    for seq in 1..=50 {
        ep_a.send_envelope(B, seq, tick_done(seq)).unwrap();
        ep_b.send_envelope(A, seq, tick_done(seq)).unwrap();
    }
    let started = Instant::now();
    drop(ep_a);
    assert!(started.elapsed() < Duration::from_secs(2), "shutdown hangs");
    assert_eq!(receive_all(&mut ep_b, 50), (1..=50).collect::<Vec<_>>());
}

#[test]
fn dropping_an_unconnected_link_joins_its_threads() {
    let _load = load_test_lock();
    let vacant = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let (tx, _rx) = bounded(1);
    let session = super::Arc::new(super::Session::new(A, B, config(), tx));
    let link = TcpLink::dial(session, HostPort::from(vacant));
    let started = Instant::now();
    drop(link);
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// Speaks the wire format by hand to a listening link of `B`.
struct FakePeer(TcpStream);

impl FakePeer {
    fn send(&mut self, kind: FrameKind, body: &[u8]) {
        let mut wire = Vec::new();
        encode_frame(kind, body, &mut wire);
        self.0.write_all(&wire).unwrap();
    }

    fn read(&mut self) -> std::io::Result<(FrameKind, Vec<u8>)> {
        let mut header = [0; HEADER_LEN];
        self.0.read_exact(&mut header)?;
        let header = decode_header(&header).unwrap();
        let mut body = vec![0; header.len as usize];
        self.0.read_exact(&mut body)?;
        Ok((header.kind, body))
    }

    fn greet(addr: &HostPort, last_received: u64) -> Self {
        let mut peer = Self(TcpStream::connect(addr.resolve().unwrap()).unwrap());
        peer.0.set_read_timeout(Some(WAIT)).unwrap();
        peer.send(
            FrameKind::LinkHello,
            &encode_body(&(A, last_received)).unwrap(),
        );
        assert_eq!(peer.read().unwrap().0, FrameKind::LinkHello);
        peer.send(FrameKind::LinkAck, &encode_body(&last_received).unwrap());
        peer
    }

    fn envelope(&mut self, seq: u64) {
        let env = Envelope {
            from: A,
            to: B,
            tick: seq,
            seq,
            msgs: tick_done(seq),
        };
        self.send(FrameKind::Envelope, &encode_envelope(&env).unwrap());
    }

    /// Whether the link closed the connection (as opposed to staying silent).
    fn is_cut_off(&mut self) -> bool {
        loop {
            match self.read() {
                Ok(_) => {}
                Err(e) => return e.kind() != std::io::ErrorKind::WouldBlock,
            }
        }
    }
}

fn listening(cfg: TcpConfig) -> (Endpoint, HostPort) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = HostPort::from(listener.local_addr().unwrap());
    let (tx, rx) = bounded(cfg.inbound_queue_frames);
    let session = super::Arc::new(super::Session::new(B, A, cfg, tx));
    let acceptor = super::Acceptor::spawn(listener, vec![session.clone()], cfg).unwrap();
    let link = TcpLink::accept(session, super::Arc::new(acceptor));
    (endpoint(B, A, rx, link), addr)
}

#[test]
fn repeated_envelopes_are_discarded_and_gaps_are_fatal() {
    let _load = load_test_lock();
    let (mut ep, addr) = listening(config());
    let mut peer = FakePeer::greet(&addr, 0);
    for seq in [1, 2, 2, 1, 3] {
        peer.envelope(seq);
    }
    assert_eq!(receive_all(&mut ep, 3), [1, 2, 3]);
    assert_eq!(ep.stats()[&A].duplicates_discarded, 2);

    peer.envelope(5);
    let gap = NetError::seq_gap(A, 4, 5);
    assert_eq!(ep.recv_envelope(WAIT), Err(gap.clone()));
    assert_eq!(ep.stats()[&A].seq_gaps, 1);
    assert_eq!(ep.send_envelope(A, 0, tick_done(0)), Err(gap));
    assert!(peer.is_cut_off());
}

#[test]
fn corrupt_frames_are_errors_not_panics() {
    let _load = load_test_lock();
    type Corrupt = fn(&mut FakePeer);
    let cases: [(&str, Corrupt); 6] = [
        ("bad magic", |p| p.0.write_all(&[0xAB; 64]).unwrap()),
        ("oversized length", |p| {
            let mut wire = Vec::new();
            encode_frame(FrameKind::Envelope, &[], &mut wire);
            wire[8..12].copy_from_slice(&(MAX_FRAME + 1).to_le_bytes());
            p.0.write_all(&wire).unwrap();
        }),
        ("wrong version", |p| {
            let mut wire = Vec::new();
            encode_frame(FrameKind::ClientBatch, &[], &mut wire);
            wire[4] = 99;
            p.0.write_all(&wire).unwrap();
        }),
        ("garbage envelope", |p| {
            p.send(FrameKind::Envelope, &[0xFF; 32]);
        }),
        ("heartbeat with a body", |p| {
            p.send(FrameKind::Heartbeat, &[0; 9]);
        }),
        ("ack of something never sent", |p| {
            p.send(FrameKind::LinkAck, &encode_body(&1_000_u64).unwrap());
        }),
    ];
    for (name, corrupt) in cases {
        let (mut ep, addr) = listening(config());
        let mut peer = FakePeer::greet(&addr, 0);
        corrupt(&mut peer);
        let error = ep.recv_envelope(WAIT).expect_err(name);
        assert!(
            matches!(error, NetError::Proto(_) | NetError::ResumeMismatch { .. }),
            "{name}: {error}"
        );
    }
}

#[test]
fn a_declared_length_allocates_nothing_until_bytes_arrive() {
    let _load = load_test_lock();
    // 40 connections each claim a 64 MiB frame and send one byte of it.
    let (mut ep, addr) = listening(config());
    for _ in 0..40 {
        let mut peer = FakePeer::greet(&addr, 0);
        let mut wire = Vec::new();
        encode_frame(FrameKind::Envelope, &[0], &mut wire);
        wire[8..12].copy_from_slice(&MAX_FRAME.to_le_bytes());
        peer.0.write_all(&wire).unwrap();
        peer.0.shutdown(Shutdown::Write).unwrap();
        assert!(peer.is_cut_off());
    }
    // A truncated frame is a lost connection, not a broken link.
    let mut peer = FakePeer::greet(&addr, 0);
    peer.envelope(1);
    assert_eq!(receive_all(&mut ep, 1), [1]);
}

#[test]
fn strangers_do_not_disturb_the_link() {
    let _load = load_test_lock();
    let (mut ep, addr) = listening(config());
    let mut peer = FakePeer::greet(&addr, 0);
    let connect = || TcpStream::connect(addr.resolve().unwrap()).unwrap();
    connect().write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    let mut unknown = FakePeer(connect());
    let hello = encode_body(&(ActorId::Gateway(9), 0_u64)).unwrap();
    unknown.send(FrameKind::LinkHello, &hello);
    assert!(unknown.is_cut_off());
    peer.envelope(1);
    assert_eq!(receive_all(&mut ep, 1), [1]);
}

#[test]
fn a_new_connection_replaces_a_half_open_one() {
    let _load = load_test_lock();
    let mut cfg = config();
    cfg.silence_timeout = Duration::from_secs(60);
    cfg.connect_timeout = Duration::from_secs(1);
    let (mut ep, addr) = listening(cfg);
    let mut stale = FakePeer::greet(&addr, 0);
    stale.envelope(1);
    assert_eq!(receive_all(&mut ep, 1), [1]);
    // `stale` stays open and silent, like a peer whose host lost power.
    let mut fresh = FakePeer::greet(&addr, 0);
    fresh.envelope(2);
    assert_eq!(ep.recv_envelope(WAIT).unwrap().unwrap().seq, 2);
    assert_eq!(ep.stats()[&A].reconnects, 1);
    assert!(stale.is_cut_off());
    drop(fresh);
}

#[test]
fn an_abandoned_greeting_does_not_break_the_link() {
    let _load = load_test_lock();
    let (mut ep, addr) = listening(config());
    let mut peer = FakePeer::greet(&addr, 0);
    ep.send_envelope(A, 1, tick_done(1)).unwrap();
    while peer.read().unwrap().0 != FrameKind::Envelope {}
    peer.send(FrameKind::LinkAck, &encode_body(&1_u64).unwrap());
    thread::sleep(Duration::from_millis(50));

    // An out-of-date hello from a dial the peer gave up on: it claims to hold nothing.
    let mut late = FakePeer(TcpStream::connect(addr.resolve().unwrap()).unwrap());
    late.send(FrameKind::LinkHello, &encode_body(&(A, 0_u64)).unwrap());
    drop(late);

    let mut peer = FakePeer::greet(&addr, 1);
    peer.envelope(1);
    assert_eq!(receive_all(&mut ep, 1), [1]);
}

#[test]
fn a_silent_connection_is_dropped() {
    let _load = load_test_lock();
    let (_ep, addr) = listening(config());
    let mut peer = FakePeer::greet(&addr, 0);
    let started = Instant::now();
    assert!(peer.is_cut_off());
    assert!(started.elapsed() >= config().silence_timeout / 2);
}

#[test]
fn a_restarted_peer_that_lost_its_state_is_fatal() {
    let _load = load_test_lock();
    let (mut ep, addr) = listening(config());
    let mut peer = FakePeer::greet(&addr, 0);
    ep.send_envelope(A, 1, tick_done(1)).unwrap();
    while peer.read().unwrap().0 != FrameKind::Envelope {}
    peer.send(FrameKind::LinkAck, &encode_body(&1_u64).unwrap());
    thread::sleep(Duration::from_millis(50));
    drop(peer);

    let _restarted = FakePeer::greet(&addr, 0);
    let error = ep.recv_envelope(WAIT).unwrap_err();
    assert!(
        matches!(
            error,
            NetError::ResumeMismatch {
                peer_received: 0,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_full_inbound_queue_slows_the_sender_without_losing_frames() {
    let _load = load_test_lock();
    let mut cfg = config();
    cfg.inbound_queue_frames = 2;
    let (mut ep_a, mut ep_b, killer) = pair(cfg);
    for seq in 1..=500 {
        ep_a.send_envelope(B, seq, tick_done(seq)).unwrap();
    }
    thread::sleep(Duration::from_millis(50));
    killer.kill();
    assert_eq!(receive_all(&mut ep_b, 500), (1..=500).collect::<Vec<_>>());
}

#[test]
fn builder_connects_a_mesh_and_reports_missing_peers() {
    let _load = load_test_lock();
    use super::TcpEndpointBuilder;
    use crate::port_plan::PortPlan;
    use crate::topology::Topology;

    let free: Vec<u16> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect::<Vec<_>>()
        .iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ports.toml");
    let src = include_str!("../../../../config/ports.toml")
        .replace("7100", &free[0].to_string())
        .replace("7200", &free[1].to_string())
        .replace("7300", &free[2].to_string());
    std::fs::write(&path, src).unwrap();
    let plan = PortPlan::load(&path).unwrap();

    let (gateway, shard, coord) = (
        ActorId::Gateway(0),
        ActorId::Shard(ShardId(0)),
        ActorId::Coordinator,
    );
    let topo = Topology {
        links: vec![
            (gateway, shard, LinkClass::GatewayShard),
            (gateway, coord, LinkClass::Coordinator),
            (shard, coord, LinkClass::Coordinator),
        ],
    };
    let build = |me| TcpEndpointBuilder::new(me, plan.clone(), topo.clone(), config());

    let alone = build(gateway).connect_all(Duration::from_millis(100));
    assert_eq!(
        alone.err(),
        Some(NetError::NotConnected(vec![shard, coord]))
    );

    let mut eps = [gateway, shard, coord]
        .map(|me| {
            let builder = build(me);
            thread::spawn(move || builder.connect_all(WAIT).unwrap())
        })
        .map(|h| h.join().unwrap());
    for from in 0..3 {
        for to in 0..3 {
            if from == to {
                continue;
            }
            let (me, peer) = (eps[from].me(), eps[to].me());
            eps[from].send_envelope(peer, 1, tick_done(1)).unwrap();
            let env = eps[to].recv_envelope(WAIT).unwrap().expect("envelope");
            assert_eq!((env.from, env.seq), (me, 1));
        }
    }
}

#[test]
fn frame_versions_checked() {
    use sw_proto::{CLIENT_VERSION, INTERNAL_VERSION};
    for (kind, version) in [
        (FrameKind::Envelope, INTERNAL_VERSION),
        (FrameKind::LinkHello, INTERNAL_VERSION),
        (FrameKind::LinkAck, INTERNAL_VERSION),
        (FrameKind::Heartbeat, INTERNAL_VERSION),
        (FrameKind::ClientBatch, CLIENT_VERSION),
        (FrameKind::ClientInput, CLIENT_VERSION),
    ] {
        let mut wire = Vec::new();
        encode_frame(kind, b"x", &mut wire);
        let mut header: [u8; HEADER_LEN] = wire[..HEADER_LEN].try_into().unwrap();
        assert_eq!(decode_header(&header).unwrap().version, version);
        header[4..6].copy_from_slice(&(version + 1).to_le_bytes());
        assert_eq!(
            decode_header(&header),
            Err(ProtoError::VersionMismatch {
                kind: kind as u8,
                expected: version,
                got: version + 1,
            })
        );
    }
}
