#![cfg(test)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

const LATENCY_FRAME_COUNT: u32 = 5000;
const LATENCY_ONE_WAY_TOLERANCE: f64 = 0.05;
const LATENCY_BASE_MS: f64 = 10.0;
const LATENCY_MIN_MS: f64 = 8.0 - 0.5;

const PINGS_PER_PEER: u32 = 200;
const PING_RTT_TOLERANCE: f64 = 0.10;
const PING_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const PING_SERVICE_QUIET: Duration = Duration::from_millis(500);
const PING_SERVICE_DEADLINE: Duration = Duration::from_secs(120);

use sw_core::{ConfigSources, Layout, LayoutKind, ShardId, Tick};
use sw_proto::{ActorId, Control, Envelope, FrameKind, Msg, decode_envelope, encode_envelope};

use crate::config::LinkClass;
use crate::config::{LinkProfile, NetConfig};
use crate::direct::direct_link_pair;
use crate::emulator::Emulator;
use crate::endpoint::Endpoint;
use crate::error::NetError;
use crate::harness::{Actor, Harness};
use crate::link::{Frame, Link};
/// Tests that measure time hold this alone; tests that load the machine share it.
static TIMING: RwLock<()> = RwLock::new(());

fn emulator_test_lock() -> RwLockWriteGuard<'static, ()> {
    TIMING.write().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn load_test_lock() -> RwLockReadGuard<'static, ()> {
    TIMING.read().unwrap_or_else(PoisonError::into_inner)
}

use crate::topology::{
    Topology, gateway_coordinator_link_count, shard_coordinator_link_count,
    shard_gateway_link_count, shard_neighbor_link_count, topology,
};

fn latency_profile() -> LinkProfile {
    LinkProfile {
        base_ms: 10.0,
        jitter_ms: 2.0,
        bandwidth_mbit: 0.0,
        loss: 0.0,
        reorder_prob: 0.0,
        reorder_window_ms: 0.0,
    }
}

fn loss_reorder_profile() -> LinkProfile {
    LinkProfile {
        base_ms: 5.0,
        jitter_ms: 1.0,
        bandwidth_mbit: 0.0,
        loss: 0.01,
        reorder_prob: 0.05,
        reorder_window_ms: 5.0,
    }
}

fn bandwidth_profile() -> LinkProfile {
    LinkProfile {
        base_ms: 0.0,
        jitter_ms: 0.0,
        bandwidth_mbit: 80.0,
        loss: 0.0,
        reorder_prob: 0.0,
        reorder_window_ms: 0.0,
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
fn latency_matches_profile() {
    let _timing = emulator_test_lock();
    let mut emulator = Emulator::start(1);
    let (a_tx, _) = crossbeam_channel::unbounded();
    let (b_tx, b_rx) = crossbeam_channel::unbounded();
    let (link_a, _) = emulator.link_pair(
        ActorId::Shard(ShardId(0)),
        ActorId::Shard(ShardId(1)),
        latency_profile(),
        a_tx,
        b_tx,
    );

    let mut latencies = Vec::with_capacity(LATENCY_FRAME_COUNT as usize);
    for i in 0..LATENCY_FRAME_COUNT as u64 {
        let sent = Instant::now();
        link_a
            .send(Frame {
                kind: FrameKind::Heartbeat,
                body: i.to_le_bytes().to_vec(),
            })
            .unwrap();
        b_rx.recv_timeout(Duration::from_secs(120))
            .expect("frame delivery");
        latencies.push(sent.elapsed().as_secs_f64() * 1000.0);
    }
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = latencies.iter().sum::<f64>() / latencies.len() as f64;
    let p50 = percentile(&latencies, 0.5);
    let min = latencies[0];

    assert!(
        (mean - LATENCY_BASE_MS).abs() / LATENCY_BASE_MS <= LATENCY_ONE_WAY_TOLERANCE,
        "mean {mean}"
    );
    assert!(
        (p50 - LATENCY_BASE_MS).abs() / LATENCY_BASE_MS <= LATENCY_ONE_WAY_TOLERANCE,
        "p50 {p50}"
    );
    assert!(min >= LATENCY_MIN_MS, "min {min}");
}

#[test]
fn bandwidth_cap() {
    let _timing = emulator_test_lock();
    let mut emulator = Emulator::start(2);
    let (a_tx, _) = crossbeam_channel::unbounded();
    let (b_tx, b_rx) = crossbeam_channel::unbounded();
    let (link_a, _) = emulator.link_pair(
        ActorId::Shard(ShardId(0)),
        ActorId::Shard(ShardId(1)),
        bandwidth_profile(),
        a_tx,
        b_tx,
    );

    const TOTAL_BYTES: usize = 10_000_000;
    const FRAME_BYTES: usize = 10_000;
    let frames = TOTAL_BYTES / FRAME_BYTES;
    let start = Instant::now();
    for _ in 0..frames {
        link_a
            .send(Frame {
                kind: FrameKind::Heartbeat,
                body: vec![0; FRAME_BYTES],
            })
            .unwrap();
    }
    for _ in 0..frames {
        b_rx.recv_timeout(Duration::from_secs(30))
            .expect("frame delivery");
    }
    let elapsed = start.elapsed().as_secs_f64();
    let expected = TOTAL_BYTES as f64 * 8.0 / 80_000_000.0;
    assert!(
        (elapsed - expected).abs() / expected <= 0.10,
        "elapsed {elapsed}s, expected {expected}s"
    );
}

#[test]
fn a_link_that_never_gets_an_ack_is_dead() {
    let _timing = emulator_test_lock();
    let mut profile = loss_reorder_profile();
    profile.base_ms = 0.1;
    profile.jitter_ms = 0.0;
    profile.loss = 1.0;
    let mut emulator = Emulator::start(4);
    let (a_tx, _a_rx) = crossbeam_channel::unbounded();
    let (b_tx, _b_rx) = crossbeam_channel::unbounded();
    let peer = ActorId::Shard(ShardId(1));
    let (link, _back) = emulator.link_pair(ActorId::Shard(ShardId(0)), peer, profile, a_tx, b_tx);
    let frame = Frame {
        kind: FrameKind::Heartbeat,
        body: Vec::new(),
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while link.send(frame.clone()).is_ok() {
        assert!(Instant::now() < deadline, "link never died");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(link.send(frame), Err(NetError::LinkDead(peer)));
}

#[test]
fn a_lost_ack_is_repeated() {
    const LINKS: u8 = 40;
    let _timing = emulator_test_lock();
    let mut profile = loss_reorder_profile();
    profile.base_ms = 0.1;
    profile.jitter_ms = 0.0;
    profile.loss = 0.2;
    let mut emulator = Emulator::start(5);
    let (a_tx, _a_rx) = crossbeam_channel::unbounded();
    let (b_tx, b_rx) = crossbeam_channel::unbounded();
    let frame = Frame {
        kind: FrameKind::Heartbeat,
        body: Vec::new(),
    };
    // One frame per link, so no later ack can stand in for a lost one.
    let links: Vec<_> = (1..=LINKS)
        .map(|peer| {
            let (link, _back) = emulator.link_pair(
                ActorId::Shard(ShardId(0)),
                ActorId::Shard(ShardId(peer)),
                profile.clone(),
                a_tx.clone(),
                b_tx.clone(),
            );
            link.send(frame.clone()).unwrap();
            link
        })
        .collect();
    for _ in &links {
        b_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    // All retries of a link that never hears an ack take about 0.6 s.
    std::thread::sleep(Duration::from_millis(1500));
    for link in &links {
        assert_eq!(link.send(frame.clone()), Ok(()), "to {}", link.peer());
    }
}

#[test]
fn loss_and_reorder_exactly_once_in_order() {
    let _timing = emulator_test_lock();
    let mut emulator = Emulator::start(3);
    let (a_tx, _) = crossbeam_channel::unbounded();
    let (b_tx, b_rx) = crossbeam_channel::unbounded();
    let (link_a, _) = emulator.link_pair(
        ActorId::Shard(ShardId(0)),
        ActorId::Shard(ShardId(1)),
        loss_reorder_profile(),
        a_tx,
        b_tx,
    );

    for i in 1..=20_000_u64 {
        link_a
            .send(Frame {
                kind: FrameKind::Heartbeat,
                body: i.to_le_bytes().to_vec(),
            })
            .unwrap();
    }

    let mut seen = Vec::with_capacity(20_000);
    for _ in 0..20_000 {
        let inbound = b_rx.recv_timeout(Duration::from_secs(120)).unwrap();
        let seq = u64::from_le_bytes(inbound.frame.body[..8].try_into().unwrap());
        seen.push(seq);
    }
    for (i, seq) in seen.iter().enumerate() {
        assert_eq!(*seq, i as u64 + 1);
    }

    let stats = link_a.stats();
    assert!(stats.retransmits > 0);
    assert!(stats.dropped_by_emulator > 0);
}

#[test]
fn endpoint_seq_gap_is_fatal() {
    let a = ActorId::Shard(ShardId(0));
    let b = ActorId::Shard(ShardId(1));
    let (a_tx, a_rx) = crossbeam_channel::unbounded();
    let (b_tx, b_rx) = crossbeam_channel::unbounded();
    let (link_a, link_b) = direct_link_pair(a, b, a_tx, b_tx);

    let mut ep_a_peers = BTreeMap::new();
    ep_a_peers.insert(b, a_rx);
    let mut ep_a = Endpoint::new(a, ep_a_peers);
    ep_a.add_link(Box::new(link_a));
    let mut ep_b_peers = BTreeMap::new();
    ep_b_peers.insert(a, b_rx);
    let mut ep_b = Endpoint::new(b, ep_b_peers);
    ep_b.add_link(Box::new(link_b));

    ep_b.send_envelope(a, 1, vec![Msg::Control(Control::TickDone(Tick(1)))])
        .unwrap();
    let first = ep_a.recv_envelope(Duration::from_millis(100)).unwrap();
    assert!(first.is_some());

    let gap_env = Envelope {
        from: b,
        to: a,
        tick: 1,
        seq: 3,
        msgs: vec![Msg::Control(Control::TickDone(Tick(1)))],
    };
    let gap_body = encode_envelope(&gap_env).unwrap();
    ep_b.send_frame(
        a,
        Frame {
            kind: FrameKind::Envelope,
            body: gap_body,
        },
    )
    .unwrap();

    let err = ep_a.recv_envelope(Duration::from_millis(100));
    assert!(matches!(err, Err(NetError::SeqGap { .. })));
}

#[test]
fn profiles_load_from_default_config() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let sources = ConfigSources::from_root(root, None, None, Vec::new()).unwrap();
    let cfg = sources.load().unwrap();
    let net = NetConfig::from_validated(&cfg).unwrap();
    assert_eq!(net.shard_link, "shard_same_machine");
    assert!(net.profiles.contains_key("lan"));
    assert!(net.profiles.contains_key("shard_cross_region"));
}

type RttMap = Arc<Mutex<BTreeMap<(ActorId, ActorId), Vec<f64>>>>;

struct PingActor {
    id: ActorId,
    pings_per_peer: u32,
    rtts: RttMap,
    errors: Arc<Mutex<Vec<String>>>,
    actors_finished: Arc<AtomicUsize>,
    actor_count: usize,
}

impl PingActor {
    fn new(
        id: ActorId,
        rtts: RttMap,
        errors: Arc<Mutex<Vec<String>>>,
        actors_finished: Arc<AtomicUsize>,
        actor_count: usize,
    ) -> Self {
        Self {
            id,
            pings_per_peer: PINGS_PER_PEER,
            rtts,
            errors,
            actors_finished,
            actor_count,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_envelope(
        &self,
        me: ActorId,
        from: ActorId,
        ep: &mut Endpoint,
        env: &Envelope,
        pending: &mut BTreeMap<(ActorId, u64), Instant>,
        waiting: Option<(ActorId, u64)>,
        delivered_at: Instant,
    ) -> bool {
        let mut matched = false;
        for msg in &env.msgs {
            match msg {
                Msg::Control(Control::Ping { nonce, .. }) => {
                    ep.send_envelope(
                        from,
                        0,
                        vec![Msg::Control(Control::Pong {
                            nonce: *nonce,
                            sent_ns: 0,
                        })],
                    )
                    .unwrap();
                }
                Msg::Control(Control::Pong { nonce, .. }) => {
                    if let Some(sent_at) = pending.remove(&(from, *nonce)) {
                        let rtt_ms = delivered_at.duration_since(sent_at).as_secs_f64() * 1000.0;
                        self.rtts
                            .lock()
                            .expect("rtts")
                            .entry((me, from))
                            .or_default()
                            .push(rtt_ms);
                        if waiting == Some((from, *nonce)) {
                            matched = true;
                        }
                    }
                }
                _ => {}
            }
        }
        matched
    }

    fn service_until_quiet(
        &self,
        me: ActorId,
        ep: &mut Endpoint,
        pending: &mut BTreeMap<(ActorId, u64), Instant>,
    ) {
        let mut last_activity = Instant::now();
        let deadline = Instant::now() + PING_SERVICE_DEADLINE;
        while Instant::now() < deadline {
            if drain_ping_envelopes(self, me, ep, pending, None) {
                last_activity = Instant::now();
            }
            match recv_ping_envelope(ep, Duration::from_micros(100)) {
                Ok(Some((from, env, delivered_at))) => {
                    self.handle_envelope(me, from, ep, &env, pending, None, delivered_at);
                    last_activity = Instant::now();
                }
                Ok(None) => {}
                Err(e) => {
                    record_error(&self.errors, format!("{me:?} service recv: {e}"));
                    break;
                }
            }
            if self.actors_finished.load(Ordering::SeqCst) == self.actor_count
                && last_activity.elapsed() >= PING_SERVICE_QUIET
            {
                break;
            }
        }
    }
}

impl Actor for PingActor {
    fn id(&self) -> ActorId {
        self.id
    }

    fn run(self: Box<Self>, mut ep: Endpoint) {
        let me = self.id;
        let lower_peers = ep
            .peers()
            .filter(|p| p.numeric() < me.numeric())
            .collect::<Vec<_>>();

        let mut pending: BTreeMap<(ActorId, u64), Instant> = BTreeMap::new();

        if lower_peers.is_empty() {
            self.actors_finished.fetch_add(1, Ordering::SeqCst);
            self.service_until_quiet(me, &mut ep, &mut pending);
            return;
        }

        let total = lower_peers.len() * self.pings_per_peer as usize;
        let mut received = 0usize;

        for peer in &lower_peers {
            for nonce in 0..self.pings_per_peer {
                let nonce = nonce as u64;
                if let Err(e) = ep.send_envelope(
                    *peer,
                    0,
                    vec![Msg::Control(Control::Ping { nonce, sent_ns: 0 })],
                ) {
                    record_error(&self.errors, format!("{me:?} send ping to {peer:?}: {e}"));
                    continue;
                }
                pending.insert((*peer, nonce), Instant::now());
                let waiting = (*peer, nonce);
                let ping_deadline = Instant::now() + PING_WAIT_TIMEOUT;
                let mut got = false;
                while Instant::now() < ping_deadline {
                    if drain_ping_envelopes(&self, me, &mut ep, &mut pending, Some(waiting)) {
                        received += 1;
                        got = true;
                        break;
                    }
                    let remaining = ping_deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    match recv_ping_envelope(&mut ep, remaining.min(Duration::from_micros(100))) {
                        Ok(Some((from, env, delivered_at))) => {
                            if self.handle_envelope(
                                me,
                                from,
                                &mut ep,
                                &env,
                                &mut pending,
                                Some(waiting),
                                delivered_at,
                            ) {
                                received += 1;
                                got = true;
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            record_error(
                                &self.errors,
                                format!("{me:?} recv waiting for {peer:?}: {e}"),
                            );
                            break;
                        }
                    }
                }
                if !got {
                    pending.remove(&(*peer, nonce));
                    record_error(
                        &self.errors,
                        format!("{me:?} timed out waiting for pong from {peer:?} nonce {nonce}"),
                    );
                }
            }
        }

        if total > 0 && received != total {
            record_error(
                &self.errors,
                format!("{me:?} missing pongs: got {received} expected {total}"),
            );
        }

        self.actors_finished.fetch_add(1, Ordering::SeqCst);
        self.service_until_quiet(me, &mut ep, &mut pending);
    }
}

fn drain_ping_envelopes(
    actor: &PingActor,
    me: ActorId,
    ep: &mut Endpoint,
    pending: &mut BTreeMap<(ActorId, u64), Instant>,
    waiting: Option<(ActorId, u64)>,
) -> bool {
    let mut matched = false;
    while let Ok(Some((from, env, delivered_at))) = recv_ping_envelope(ep, Duration::ZERO) {
        if actor.handle_envelope(me, from, ep, &env, pending, waiting, delivered_at) {
            matched = true;
        }
    }
    matched
}

fn recv_ping_envelope(
    ep: &mut Endpoint,
    timeout: Duration,
) -> Result<Option<(ActorId, Envelope, Instant)>, NetError> {
    match ep.recv(timeout)? {
        None => Ok(None),
        Some(inbound) => {
            if inbound.frame.kind != FrameKind::Envelope {
                return Err(NetError::Proto(sw_proto::ProtoError::Decode(
                    "expected envelope frame".to_string(),
                )));
            }
            let env = decode_envelope(&inbound.frame.body)?;
            Ok(Some((inbound.from, env, inbound.delivered_at)))
        }
    }
}

fn record_error(errors: &Arc<Mutex<Vec<String>>>, msg: String) {
    errors.lock().expect("errors").push(msg);
}

fn ping_test_net() -> NetConfig {
    let mut profiles = BTreeMap::new();
    profiles.insert(
        "shard_test".to_string(),
        LinkProfile {
            base_ms: 2.0,
            jitter_ms: 0.2,
            bandwidth_mbit: 0.0,
            loss: 0.0,
            reorder_prob: 0.0,
            reorder_window_ms: 0.0,
        },
    );
    profiles.insert(
        "gateway_test".to_string(),
        LinkProfile {
            base_ms: 1.0,
            jitter_ms: 0.1,
            bandwidth_mbit: 0.0,
            loss: 0.0,
            reorder_prob: 0.0,
            reorder_window_ms: 0.0,
        },
    );
    profiles.insert(
        "coord_test".to_string(),
        LinkProfile {
            base_ms: 1.0,
            jitter_ms: 0.1,
            bandwidth_mbit: 0.0,
            loss: 0.0,
            reorder_prob: 0.0,
            reorder_window_ms: 0.0,
        },
    );
    NetConfig {
        shard_link: "shard_test".to_string(),
        gateway_shard_link: "gateway_test".to_string(),
        coordinator_link: "coord_test".to_string(),
        client_mix: Vec::new(),
        emulator_seed: 99,
        ack_interval_ms: 10,
        ack_frame_batch: 64,
        reconnect_min_ms: 10,
        reconnect_max_ms: 1000,
        connect_timeout_ms: 5000,
        send_buffer_max_bytes: 1 << 20,
        inbound_queue_frames: 64,
        profiles,
    }
}

fn link_class_map(topo: &Topology) -> BTreeMap<(ActorId, ActorId), LinkClass> {
    let mut map = BTreeMap::new();
    for &(low, high, class) in &topo.links {
        map.insert((low, high), class);
        map.insert((high, low), class);
    }
    map
}

fn mean_rtt_by_class(
    rtts: &BTreeMap<(ActorId, ActorId), Vec<f64>>,
    classes: &BTreeMap<(ActorId, ActorId), LinkClass>,
) -> BTreeMap<LinkClass, f64> {
    let mut sums: BTreeMap<LinkClass, (f64, usize)> = BTreeMap::new();
    for (&(from, to), samples) in rtts {
        let class = classes[&(from, to)];
        let entry = sums.entry(class).or_insert((0.0, 0));
        entry.0 += samples.iter().sum::<f64>();
        entry.1 += samples.len();
    }
    sums.into_iter()
        .map(|(class, (sum, count))| (class, sum / count as f64))
        .collect()
}

#[test]
fn ping_pong_all_links() {
    let _timing = emulator_test_lock();
    let layout = Layout::new(LayoutKind::Grid, 288, 96, 3, 3, 0).unwrap();
    let topo = topology(&layout, 1);
    assert_eq!(shard_neighbor_link_count(&layout), 20);
    assert_eq!(shard_coordinator_link_count(&layout), 9);
    assert_eq!(shard_gateway_link_count(&layout, 1), 9);
    assert_eq!(gateway_coordinator_link_count(1), 1);

    let net = ping_test_net();
    let rtts = Arc::new(Mutex::new(BTreeMap::new()));
    let errors = Arc::new(Mutex::new(Vec::new()));
    let actors_finished = Arc::new(AtomicUsize::new(0));
    let mut actors: Vec<Box<dyn Actor>> = Vec::new();
    let actor_count = 1 + layout.shard_count() as usize + 1;
    actors.push(Box::new(PingActor::new(
        ActorId::Coordinator,
        rtts.clone(),
        errors.clone(),
        actors_finished.clone(),
        actor_count,
    )));
    for shard in layout.shards() {
        actors.push(Box::new(PingActor::new(
            ActorId::Shard(shard),
            rtts.clone(),
            errors.clone(),
            actors_finished.clone(),
            actor_count,
        )));
    }
    actors.push(Box::new(PingActor::new(
        ActorId::Gateway(0),
        rtts.clone(),
        errors.clone(),
        actors_finished.clone(),
        actor_count,
    )));

    Harness::spawn_emulated(actors, &topo, &net).unwrap().join();

    let actor_errors = errors.lock().expect("errors").clone();
    assert!(actor_errors.is_empty(), "ping errors: {actor_errors:?}");

    let rtt_samples = rtts.lock().expect("rtts").clone();
    assert!(!rtt_samples.is_empty(), "no RTT samples recorded");

    let classes = link_class_map(&topo);
    let means = mean_rtt_by_class(&rtt_samples, &classes);
    assert!(
        means.contains_key(&LinkClass::ShardShard),
        "missing shard-shard RTT samples"
    );
    assert!(
        means.contains_key(&LinkClass::GatewayShard),
        "missing gateway-shard RTT samples"
    );
    assert!(
        means.contains_key(&LinkClass::Coordinator),
        "missing coordinator RTT samples"
    );

    let shard_profile = net
        .profile_for_class(LinkClass::ShardShard)
        .expect("shard profile");
    let gateway_profile = net
        .profile_for_class(LinkClass::GatewayShard)
        .expect("gw profile");
    let coord_profile = net
        .profile_for_class(LinkClass::Coordinator)
        .expect("coord profile");

    assert_rtt_within_tolerance(
        means[&LinkClass::ShardShard],
        2.0 * shard_profile.base_ms,
        LinkClass::ShardShard,
    );
    assert_rtt_within_tolerance(
        means[&LinkClass::GatewayShard],
        2.0 * gateway_profile.base_ms,
        LinkClass::GatewayShard,
    );
    assert_rtt_within_tolerance(
        means[&LinkClass::Coordinator],
        2.0 * coord_profile.base_ms,
        LinkClass::Coordinator,
    );
}

fn assert_rtt_within_tolerance(mean: f64, target: f64, class: LinkClass) {
    assert!(
        (mean - target).abs() / target <= PING_RTT_TOLERANCE,
        "{class:?} mean RTT {mean} vs {target}"
    );
}
