#![cfg(test)]

use std::time::{Duration, Instant};

use sw_core::{ConfigSources, ShardId, Tick};
use sw_proto::{ActorId, Control, Envelope, FrameKind, Msg, encode_envelope};

use crate::config::{LinkProfile, NetConfig};
use crate::direct::direct_link_pair;
use crate::emulator::Emulator;
use crate::endpoint::Endpoint;
use crate::error::NetError;
use crate::link::{Frame, Link};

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
