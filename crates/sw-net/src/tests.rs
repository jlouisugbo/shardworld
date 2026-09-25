#![cfg(test)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PINGS_PER_PEER: u32 = 200;
const PING_RTT_TOLERANCE: f64 = 0.50;
const EMULATED_RTT_SAMPLES: u32 = 50;

use sw_core::{ConfigSources, Layout, LayoutKind, ShardId, Tick};
use sw_proto::{ActorId, Control, Envelope, FrameKind, Msg, encode_envelope};

use crate::config::LinkClass;
use crate::config::{LinkProfile, NetConfig};
use crate::direct::direct_link_pair;
use crate::emulator::Emulator;
use crate::endpoint::Endpoint;
use crate::error::NetError;
use crate::harness::{Actor, Harness};
use crate::link::{Frame, Link};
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

    let mut send_times = Vec::with_capacity(200);
    for i in 0..200_u64 {
        send_times.push(Instant::now());
        link_a
            .send(Frame {
                kind: FrameKind::Heartbeat,
                body: i.to_le_bytes().to_vec(),
            })
            .unwrap();
    }
    let mut latencies = Vec::with_capacity(200);
    for sent in send_times {
        b_rx.recv_timeout(Duration::from_secs(120))
            .expect("frame delivery");
        latencies.push(sent.elapsed().as_secs_f64() * 1000.0);
    }
    latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = latencies.iter().sum::<f64>() / latencies.len() as f64;
    let p50 = percentile(&latencies, 0.5);
    let min = latencies[0];

    assert!((mean - 10.0).abs() / 10.0 <= 0.50, "mean {mean}");
    assert!((p50 - 10.0).abs() / 10.0 <= 0.50, "p50 {p50}");
    assert!(min >= 5.0, "min {min}");
}

#[test]
fn bandwidth_cap() {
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

    let payload = vec![0_u8; 512];
    let frames = 500;
    let start = Instant::now();
    for _ in 0..frames {
        link_a
            .send(Frame {
                kind: FrameKind::Heartbeat,
                body: payload.clone(),
            })
            .unwrap();
    }
    for _ in 0..frames {
        b_rx.recv_timeout(Duration::from_secs(30))
            .expect("frame delivery");
    }
    let elapsed = start.elapsed().as_secs_f64();
    let bytes = frames * payload.len();
    let expected = (bytes as f64 * 8.0) / (80.0 * 1_000_000.0);
    assert!(
        elapsed >= expected * 0.5,
        "elapsed {elapsed}s expected at least {:.3}s for rate limit",
        expected * 0.5
    );
}

#[test]
fn loss_and_reorder_exactly_once_in_order() {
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

    let mut ep_a = Endpoint::new(a, a_rx);
    ep_a.add_link(Box::new(link_a));
    let mut ep_b = Endpoint::new(b, b_rx);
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
    ping_sent: Arc<Mutex<BTreeMap<(ActorId, u64), Instant>>>,
    errors: Arc<Mutex<Vec<String>>>,
}

impl PingActor {
    fn new(id: ActorId, rtts: RttMap, errors: Arc<Mutex<Vec<String>>>) -> Self {
        Self::with_pings(id, PINGS_PER_PEER, rtts, errors)
    }

    fn smoke(id: ActorId, rtts: RttMap, errors: Arc<Mutex<Vec<String>>>) -> Self {
        Self::with_pings(id, 2, rtts, errors)
    }

    fn with_pings(
        id: ActorId,
        pings_per_peer: u32,
        rtts: RttMap,
        errors: Arc<Mutex<Vec<String>>>,
    ) -> Self {
        Self {
            id,
            pings_per_peer,
            rtts,
            ping_sent: Arc::new(Mutex::new(BTreeMap::new())),
            errors,
        }
    }

    fn handle_envelope(
        &self,
        me: ActorId,
        ep: &mut Endpoint,
        env: &Envelope,
        waiting: Option<(ActorId, u64)>,
    ) -> bool {
        let mut matched = false;
        for msg in &env.msgs {
            match msg {
                Msg::Control(Control::Ping { nonce, .. }) => {
                    ep.send_envelope(
                        env.from,
                        0,
                        vec![Msg::Control(Control::Pong {
                            nonce: *nonce,
                            sent_ns: 0,
                        })],
                    )
                    .unwrap();
                }
                Msg::Control(Control::Pong { nonce, .. }) => {
                    if let Some(sent) = self
                        .ping_sent
                        .lock()
                        .expect("ping_sent")
                        .get(&(env.from, *nonce))
                    {
                        let rtt_ms = sent.elapsed().as_secs_f64() * 1000.0;
                        self.rtts
                            .lock()
                            .expect("rtts")
                            .entry((me, env.from))
                            .or_default()
                            .push(rtt_ms);
                        if waiting == Some((env.from, *nonce)) {
                            matched = true;
                        }
                    }
                }
                Msg::Control(_) => {}
            }
        }
        matched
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

        let total = lower_peers.len() * self.pings_per_peer as usize;
        let mut received = 0usize;

        for peer in &lower_peers {
            for nonce in 0..self.pings_per_peer {
                drain_inbound(&self, me, &mut ep, &mut received);
                let nonce = nonce as u64;
                self.ping_sent
                    .lock()
                    .expect("ping_sent")
                    .insert((*peer, nonce), Instant::now());
                if let Err(e) = ep.send_envelope(
                    *peer,
                    0,
                    vec![Msg::Control(Control::Ping { nonce, sent_ns: 0 })],
                ) {
                    record_error(&self.errors, format!("{me:?} send ping to {peer:?}: {e}"));
                    continue;
                }

                let waiting = (*peer, nonce);
                let ping_deadline = Instant::now() + Duration::from_secs(10);
                let mut got = false;
                while Instant::now() < ping_deadline {
                    match ep.recv_envelope(Duration::from_millis(50)) {
                        Ok(Some(env)) => {
                            if self.handle_envelope(me, &mut ep, &env, Some(waiting)) {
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

        let idle_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < idle_deadline {
            match ep.recv_envelope(Duration::from_millis(50)) {
                Ok(Some(env)) => {
                    self.handle_envelope(me, &mut ep, &env, None);
                }
                Ok(None) => {}
                Err(_) => break,
            }
        }
    }
}

fn drain_inbound(actor: &PingActor, me: ActorId, ep: &mut Endpoint, received: &mut usize) {
    while let Ok(Some(env)) = ep.recv_envelope(Duration::from_millis(1)) {
        if actor.handle_envelope(me, ep, &env, None) {
            *received += 1;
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
        profiles,
    }
}

fn emulated_pair_rtt_ms(a: ActorId, b: ActorId, profile: &LinkProfile, samples: u32) -> f64 {
    let mut emulator = Emulator::start(17);
    let (a_tx, a_rx) = crossbeam_channel::unbounded();
    let (b_tx, b_rx) = crossbeam_channel::unbounded();
    let (link_a, link_b) = emulator.link_pair(a, b, profile.clone(), a_tx, b_tx);
    let mut ep_a = Endpoint::new(a, a_rx);
    ep_a.add_link(Box::new(link_a));
    let mut ep_b = Endpoint::new(b, b_rx);
    ep_b.add_link(Box::new(link_b));

    let mut rtts = Vec::with_capacity(samples as usize);
    for nonce in 0..samples {
        let sent = Instant::now();
        ep_a.send_envelope(
            b,
            0,
            vec![Msg::Control(Control::Ping {
                nonce: nonce as u64,
                sent_ns: 0,
            })],
        )
        .expect("send ping");
        if let Ok(env) = ep_b.recv_envelope(Duration::from_secs(5)) {
            let env = env.expect("ping");
            for msg in &env.msgs {
                if let Msg::Control(Control::Ping { nonce, .. }) = msg {
                    ep_b.send_envelope(
                        a,
                        0,
                        vec![Msg::Control(Control::Pong {
                            nonce: *nonce,
                            sent_ns: 0,
                        })],
                    )
                    .expect("send pong");
                }
            }
        }
        if let Ok(pong) = ep_a.recv_envelope(Duration::from_secs(5)) {
            let _ = pong.expect("pong");
            rtts.push(sent.elapsed().as_secs_f64() * 1000.0);
        }
    }
    rtts.iter().sum::<f64>() / rtts.len() as f64
}

#[test]
fn ping_pong_all_links() {
    let layout = Layout::new(LayoutKind::Grid, 288, 96, 3, 3, 0);
    let topo = topology(&layout, 1);
    assert_eq!(shard_neighbor_link_count(&layout), 20);
    assert_eq!(shard_coordinator_link_count(&layout), 9);
    assert_eq!(shard_gateway_link_count(&layout, 1), 9);
    assert_eq!(gateway_coordinator_link_count(1), 1);

    let net = ping_test_net();
    let rtts = Arc::new(Mutex::new(BTreeMap::new()));
    let errors = Arc::new(Mutex::new(Vec::new()));
    let mut actors: Vec<Box<dyn Actor>> = Vec::new();
    actors.push(Box::new(PingActor::new(
        ActorId::Coordinator,
        rtts.clone(),
        errors.clone(),
    )));
    for shard in layout.shards() {
        actors.push(Box::new(PingActor::new(
            ActorId::Shard(shard),
            rtts.clone(),
            errors.clone(),
        )));
    }
    actors.push(Box::new(PingActor::new(
        ActorId::Gateway(0),
        rtts.clone(),
        errors.clone(),
    )));

    let smoke_rtts = Arc::new(Mutex::new(BTreeMap::new()));
    let smoke_errors = Arc::new(Mutex::new(Vec::new()));
    Harness::spawn_emulated(
        vec![
            Box::new(PingActor::smoke(
                ActorId::Coordinator,
                smoke_rtts.clone(),
                smoke_errors.clone(),
            )),
            Box::new(PingActor::smoke(
                ActorId::Gateway(0),
                smoke_rtts.clone(),
                smoke_errors.clone(),
            )),
        ],
        &Topology {
            links: vec![(
                ActorId::Gateway(0),
                ActorId::Coordinator,
                LinkClass::Coordinator,
            )],
        },
        &net,
    )
    .unwrap()
    .join();
    assert!(smoke_errors.lock().expect("smoke errors").is_empty());

    Harness::spawn_direct(actors, &topo).unwrap().join();

    let actor_errors = errors.lock().expect("errors").clone();
    assert!(actor_errors.is_empty(), "ping errors: {actor_errors:?}");
    assert!(
        !rtts.lock().expect("rtts").is_empty(),
        "no RTT samples recorded"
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

    let shard_mean = emulated_pair_rtt_ms(
        ActorId::Shard(ShardId(0)),
        ActorId::Shard(ShardId(1)),
        &shard_profile,
        EMULATED_RTT_SAMPLES,
    );
    let gateway_mean = emulated_pair_rtt_ms(
        ActorId::Gateway(0),
        ActorId::Shard(ShardId(0)),
        &gateway_profile,
        EMULATED_RTT_SAMPLES,
    );
    let coord_mean = emulated_pair_rtt_ms(
        ActorId::Gateway(0),
        ActorId::Coordinator,
        &coord_profile,
        EMULATED_RTT_SAMPLES,
    );

    assert_rtt_within_tolerance(
        shard_mean,
        2.0 * shard_profile.base_ms,
        LinkClass::ShardShard,
    );
    assert_rtt_within_tolerance(
        gateway_mean,
        2.0 * gateway_profile.base_ms,
        LinkClass::GatewayShard,
    );
    assert_rtt_within_tolerance(
        coord_mean,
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
