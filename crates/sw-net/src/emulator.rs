use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use rand_chacha::ChaCha8Rng;
use rand_core::{RngCore, SeedableRng};
use serde::{Deserialize, Serialize};
use sw_proto::ActorId;

use crate::config::LinkProfile;
use crate::error::NetError;
use crate::link::{
    Frame, Inbound, Link, LinkStats, SharedStats, encode_wire_frame, record_recv, record_send,
};

const MIN_BUCKET_BYTES: u64 = 64 * 1024;
const MAX_RETRIES: u32 = 8;

type DirectionId = u64;

#[derive(Clone, Serialize, Deserialize)]
enum WirePacket {
    Data { pseq: u64, body: Vec<u8> },
    Ack { pseq: u64 },
    Raw { body: Vec<u8> },
}

struct Scheduled {
    deliver_at: Instant,
    seq: u64,
    event: TimerEvent,
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Self) -> bool {
        self.deliver_at == other.deliver_at && self.seq == other.seq
    }
}

impl Eq for Scheduled {}

impl Ord for Scheduled {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.deliver_at
            .cmp(&other.deliver_at)
            .then_with(|| self.seq.cmp(&other.seq))
    }
}

impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

struct Unacked {
    bytes: Vec<u8>,
    retries: u32,
    rto: Duration,
    deadline: Instant,
}

struct Direction {
    me: ActorId,
    profile: LinkProfile,
    rng: ChaCha8Rng,
    deliver_tx: Sender<Inbound>,
    reverse_id: DirectionId,
    next_pseq: u64,
    next_expected: u64,
    unacked: BTreeMap<u64, Unacked>,
    reorder_buf: BTreeMap<u64, Vec<u8>>,
    tokens: f64,
    last_token_at: Instant,
    stats: SharedStats,
    dead: Arc<AtomicBool>,
}

enum TimerEvent {
    Deliver {
        dir_id: DirectionId,
        bytes: Vec<u8>,
        deliver_at: Instant,
    },
    Retransmit {
        dir_id: DirectionId,
        pseq: u64,
    },
}

enum EmulatorCmd {
    Send { dir_id: DirectionId, frame: Frame },
    Shutdown,
}

struct EmuState {
    directions: BTreeMap<DirectionId, Direction>,
    heap: BinaryHeap<Reverse<Scheduled>>,
    event_seq: u64,
}

pub struct Emulator {
    state: Arc<Mutex<EmuState>>,
    cmd_tx: Sender<EmulatorCmd>,
    seed: u64,
    join: Option<JoinHandle<()>>,
    next_dir: u64,
}

pub struct EmulatedLink {
    peer: ActorId,
    dir_id: DirectionId,
    cmd_tx: Sender<EmulatorCmd>,
    stats: SharedStats,
    dead: Arc<AtomicBool>,
}

impl Emulator {
    pub fn start(seed: u64) -> Self {
        let state = Arc::new(Mutex::new(EmuState {
            directions: BTreeMap::new(),
            heap: BinaryHeap::new(),
            event_seq: 0,
        }));
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let state_thread = Arc::clone(&state);
        let join = thread::spawn(move || emulator_thread(state_thread, cmd_rx));
        Self {
            state,
            cmd_tx,
            seed,
            join: Some(join),
            next_dir: 0,
        }
    }

    pub fn link_pair(
        &mut self,
        a: ActorId,
        b: ActorId,
        profile: LinkProfile,
        a_inbound: Sender<Inbound>,
        b_inbound: Sender<Inbound>,
    ) -> (EmulatedLink, EmulatedLink) {
        let a_to_b = self.next_dir;
        self.next_dir += 1;
        let b_to_a = self.next_dir;
        self.next_dir += 1;

        let stats_a = Arc::new(Mutex::new(LinkStats::default()));
        let stats_b = Arc::new(Mutex::new(LinkStats::default()));
        let dead_a = Arc::new(AtomicBool::new(false));
        let dead_b = Arc::new(AtomicBool::new(false));

        {
            let mut state = self.state.lock().expect("emu state");
            let now = Instant::now();
            state.directions.insert(
                a_to_b,
                new_direction(DirectionInit {
                    seed: self.seed,
                    me: a,
                    peer: b,
                    profile: profile.clone(),
                    deliver_tx: b_inbound,
                    reverse_id: b_to_a,
                    stats: stats_a.clone(),
                    dead: dead_a.clone(),
                    now,
                }),
            );
            state.directions.insert(
                b_to_a,
                new_direction(DirectionInit {
                    seed: self.seed,
                    me: b,
                    peer: a,
                    profile,
                    deliver_tx: a_inbound,
                    reverse_id: a_to_b,
                    stats: stats_b.clone(),
                    dead: dead_b.clone(),
                    now,
                }),
            );
        }

        (
            EmulatedLink {
                peer: b,
                dir_id: a_to_b,
                cmd_tx: self.cmd_tx.clone(),
                stats: stats_a,
                dead: dead_a,
            },
            EmulatedLink {
                peer: a,
                dir_id: b_to_a,
                cmd_tx: self.cmd_tx.clone(),
                stats: stats_b,
                dead: dead_b,
            },
        )
    }

    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(EmulatorCmd::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Link for EmulatedLink {
    fn peer(&self) -> ActorId {
        self.peer
    }

    fn send(&self, frame: Frame) -> Result<(), NetError> {
        if self.dead.load(Ordering::Acquire) {
            return Err(NetError::LinkDead(self.peer));
        }
        self.cmd_tx
            .send(EmulatorCmd::Send {
                dir_id: self.dir_id,
                frame,
            })
            .map_err(|_| NetError::Closed)?;
        Ok(())
    }

    fn stats(&self) -> LinkStats {
        self.stats.lock().expect("stats lock").clone()
    }
}

struct DirectionInit {
    seed: u64,
    me: ActorId,
    peer: ActorId,
    profile: LinkProfile,
    deliver_tx: Sender<Inbound>,
    reverse_id: DirectionId,
    stats: SharedStats,
    dead: Arc<AtomicBool>,
    now: Instant,
}

fn new_direction(init: DirectionInit) -> Direction {
    let tokens = bucket_capacity(&init.profile);
    Direction {
        me: init.me,
        profile: init.profile,
        rng: ChaCha8Rng::seed_from_u64(init.seed ^ link_hash(init.me, init.peer)),
        deliver_tx: init.deliver_tx,
        reverse_id: init.reverse_id,
        next_pseq: 1,
        next_expected: 1,
        unacked: BTreeMap::new(),
        reorder_buf: BTreeMap::new(),
        tokens,
        last_token_at: init.now,
        stats: init.stats,
        dead: init.dead,
    }
}

fn link_hash(a: ActorId, b: ActorId) -> u64 {
    let lo = a.numeric() as u64;
    let hi = b.numeric() as u64;
    lo ^ (hi << 32) ^ (hi >> 32)
}

fn profile_needs_reliability(profile: &LinkProfile) -> bool {
    profile.loss > 0.0 || profile.reorder_prob > 0.0
}

fn handle_send(inner: &mut EmuState, dir_id: DirectionId, frame: &Frame) {
    let Some(dir) = inner.directions.get_mut(&dir_id) else {
        return;
    };
    if dir.dead.load(Ordering::Acquire) {
        return;
    }
    let wire = encode_wire_frame(frame);
    if !profile_needs_reliability(&dir.profile) {
        let packet = WirePacket::Raw { body: wire };
        let bytes =
            bincode::serde::encode_to_vec(&packet, bincode::config::standard()).expect("encode");
        schedule_transmit(inner, dir_id, bytes, Instant::now());
        return;
    }
    let pseq = dir.next_pseq;
    dir.next_pseq += 1;
    let packet = WirePacket::Data { pseq, body: wire };
    let bytes =
        bincode::serde::encode_to_vec(&packet, bincode::config::standard()).expect("encode wire");
    let rto = initial_rto(&dir.profile);
    let deadline = Instant::now() + rto;
    dir.unacked.insert(
        pseq,
        Unacked {
            bytes: bytes.clone(),
            retries: 0,
            rto,
            deadline,
        },
    );
    schedule_transmit(inner, dir_id, bytes, Instant::now());
    schedule_retransmit(inner, dir_id, pseq, deadline);
}

const SHORT_DELAY_SPIN: Duration = Duration::from_millis(3);
const IDLE_WAIT: Duration = Duration::from_secs(1);

fn next_delivery_at(inner: &EmuState) -> Option<Instant> {
    inner
        .heap
        .peek()
        .map(|Reverse(scheduled)| scheduled.deliver_at)
}

fn process_send(inner: &Arc<Mutex<EmuState>>, dir_id: DirectionId, frame: &Frame) {
    let mut inner = inner.lock().expect("emu state");
    handle_send(&mut inner, dir_id, frame);
    drain_due(&mut inner, Instant::now());
}

#[allow(clippy::needless_pass_by_value)]
fn emulator_thread(state: Arc<Mutex<EmuState>>, cmd_rx: Receiver<EmulatorCmd>) {
    loop {
        let now = Instant::now();
        {
            let mut inner = state.lock().expect("emu state");
            drain_due(&mut inner, now);
        }

        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                EmulatorCmd::Send { dir_id, frame } => {
                    process_send(&state, dir_id, &frame);
                }
                EmulatorCmd::Shutdown => return,
            }
        }

        let next = next_delivery_at(&state.lock().expect("emu state"));
        let wait = next.map_or(IDLE_WAIT, |at| at.saturating_duration_since(Instant::now()));
        if wait.is_zero() {
            continue;
        }

        if wait <= SHORT_DELAY_SPIN {
            let deadline = Instant::now() + wait;
            while Instant::now() < deadline {
                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        EmulatorCmd::Send { dir_id, frame } => {
                            process_send(&state, dir_id, &frame);
                        }
                        EmulatorCmd::Shutdown => return,
                    }
                }
                {
                    let mut inner = state.lock().expect("emu state");
                    drain_due(&mut inner, Instant::now());
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                thread::sleep(remaining.min(Duration::from_micros(31)));
            }
            continue;
        }

        // Every event is created by this thread, so only a command can need it sooner.
        match cmd_rx.recv_timeout(wait - SHORT_DELAY_SPIN) {
            Ok(EmulatorCmd::Send { dir_id, frame }) => {
                process_send(&state, dir_id, &frame);
            }
            Ok(EmulatorCmd::Shutdown) => return,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn drain_due(inner: &mut EmuState, now: Instant) {
    while let Some(Reverse(scheduled)) = inner.heap.peek() {
        if scheduled.deliver_at > now {
            break;
        }
        let scheduled = inner.heap.pop().unwrap().0;
        match scheduled.event {
            TimerEvent::Deliver {
                dir_id,
                bytes,
                deliver_at,
            } => {
                handle_deliver(inner, dir_id, &bytes, deliver_at);
            }
            TimerEvent::Retransmit { dir_id, pseq } => {
                handle_retransmit(inner, dir_id, pseq);
            }
        }
    }
}

fn handle_deliver(inner: &mut EmuState, dir_id: DirectionId, bytes: &[u8], deliver_at: Instant) {
    let ack_to_send = {
        let Some(dir) = inner.directions.get_mut(&dir_id) else {
            return;
        };
        let Ok((packet, _)) =
            bincode::serde::decode_from_slice::<WirePacket, _>(bytes, bincode::config::standard())
        else {
            return;
        };

        match packet {
            WirePacket::Ack { pseq } => {
                // It arrives on the direction opposite to the data it acknowledges.
                let data_dir = dir.reverse_id;
                if let Some(data) = inner.directions.get_mut(&data_dir) {
                    data.unacked = data.unacked.split_off(&(pseq + 1));
                }
                None
            }
            WirePacket::Data { pseq, body } => {
                if pseq < dir.next_expected {
                    // Our ack was lost; without another one the sender would retry until it
                    // declares the link dead.
                    Some(dir.next_expected - 1)
                } else if pseq == dir.next_expected {
                    deliver_frame(dir, &body, deliver_at);
                    dir.next_expected += 1;
                    while let Some(next_body) = dir.reorder_buf.remove(&dir.next_expected) {
                        deliver_frame(dir, &next_body, deliver_at);
                        dir.next_expected += 1;
                    }
                    Some(dir.next_expected - 1)
                } else {
                    dir.reorder_buf.insert(pseq, body);
                    let mut stats = dir.stats.lock().expect("stats lock");
                    stats.reordered += 1;
                    None
                }
            }
            WirePacket::Raw { body } => {
                deliver_frame(dir, &body, deliver_at);
                None
            }
        }
    };

    if let Some(acked) = ack_to_send {
        send_ack(inner, dir_id, acked);
    }
}

fn deliver_frame(dir: &mut Direction, wire: &[u8], deliver_at: Instant) {
    let (header, body) = sw_proto::decode_frame(wire).expect("valid wire frame");
    record_recv(&dir.stats, wire.len() as u64);
    let _ = dir.deliver_tx.send(Inbound {
        from: dir.me,
        delivered_at: deliver_at,
        frame: Frame {
            kind: header.kind,
            body: body.to_vec(),
        },
    });
}

fn send_ack(inner: &mut EmuState, recv_dir_id: DirectionId, acked_pseq: u64) {
    let reverse_id = inner
        .directions
        .get(&recv_dir_id)
        .expect("recv dir")
        .reverse_id;
    let packet = WirePacket::Ack { pseq: acked_pseq };
    let bytes =
        bincode::serde::encode_to_vec(&packet, bincode::config::standard()).expect("encode ack");
    schedule_transmit(inner, reverse_id, bytes, Instant::now());
}

fn handle_retransmit(inner: &mut EmuState, dir_id: DirectionId, pseq: u64) {
    let action = {
        let Some(dir) = inner.directions.get_mut(&dir_id) else {
            return;
        };
        let Some(unacked) = dir.unacked.get_mut(&pseq) else {
            return;
        };
        if Instant::now() < unacked.deadline {
            let deadline = unacked.deadline;
            schedule_retransmit(inner, dir_id, pseq, deadline);
            return;
        }
        if unacked.retries == MAX_RETRIES {
            dir.dead.store(true, Ordering::Release);
            dir.unacked.clear();
            return;
        }
        unacked.retries += 1;
        {
            let mut stats = dir.stats.lock().expect("stats lock");
            stats.retransmits += 1;
        }
        unacked.rto *= 2;
        unacked.deadline = Instant::now() + unacked.rto;
        Some((unacked.bytes.clone(), unacked.deadline))
    };

    if let Some((bytes, deadline)) = action {
        schedule_transmit(inner, dir_id, bytes, Instant::now());
        schedule_retransmit(inner, dir_id, pseq, deadline);
    }
}

fn schedule_transmit(inner: &mut EmuState, dir_id: DirectionId, bytes: Vec<u8>, now: Instant) {
    let dir = inner
        .directions
        .get_mut(&dir_id)
        .expect("direction for transmit");

    if dir.profile.loss > 0.0 {
        let roll = (dir.rng.next_u32() as f64) / (u32::MAX as f64);
        if roll < dir.profile.loss {
            let mut stats = dir.stats.lock().expect("stats lock");
            stats.dropped_by_emulator += 1;
            return;
        }
    }

    let mut delay_ms = sample_latency_ms(dir);
    if dir.profile.reorder_prob > 0.0 {
        let roll = (dir.rng.next_u32() as f64) / (u32::MAX as f64);
        if roll < dir.profile.reorder_prob {
            let extra = dir.rng.next_u64() as f64 / u64::MAX as f64 * dir.profile.reorder_window_ms;
            delay_ms += extra;
            let mut stats = dir.stats.lock().expect("stats lock");
            stats.reordered += 1;
        }
    }

    let ready_at = if dir.profile.bandwidth_mbit > 0.0 {
        let bytes_needed = bytes.len() as f64;
        let bytes_per_us = dir.profile.bandwidth_mbit / 8.0;
        let sched_now = now.max(dir.last_token_at);
        refill_tokens(dir, sched_now);
        if dir.tokens < bytes_needed {
            let deficit = bytes_needed - dir.tokens;
            let wait_us = (deficit / bytes_per_us).ceil() as u64;
            dir.tokens = 0.0;
            let ready = sched_now + Duration::from_micros(wait_us);
            dir.last_token_at = ready;
            ready
        } else {
            dir.tokens -= bytes_needed;
            dir.last_token_at = sched_now;
            sched_now
        }
    } else {
        now
    };

    let deliver_at = ready_at + Duration::from_secs_f64(delay_ms / 1000.0);
    record_send(&dir.stats, bytes.len() as u64);
    inner.event_seq += 1;
    inner.heap.push(Reverse(Scheduled {
        deliver_at,
        seq: inner.event_seq,
        event: TimerEvent::Deliver {
            dir_id,
            bytes,
            deliver_at,
        },
    }));
}

fn schedule_retransmit(inner: &mut EmuState, dir_id: DirectionId, pseq: u64, at: Instant) {
    inner.event_seq += 1;
    inner.heap.push(Reverse(Scheduled {
        deliver_at: at,
        seq: inner.event_seq,
        event: TimerEvent::Retransmit { dir_id, pseq },
    }));
}

fn sample_latency_ms(dir: &mut Direction) -> f64 {
    let j = dir.profile.jitter_ms;
    let offset = if j > 0.0 {
        let roll = (dir.rng.next_u64() as f64) / (u64::MAX as f64);
        roll * 2.0 * j - j
    } else {
        0.0
    };
    (dir.profile.base_ms + offset).max(0.0)
}

fn initial_rto(profile: &LinkProfile) -> Duration {
    let base = profile.base_ms + profile.jitter_ms;
    Duration::from_secs_f64((2.0 * base + 1.0) / 1000.0)
}

fn bucket_capacity(profile: &LinkProfile) -> f64 {
    if profile.bandwidth_mbit <= 0.0 {
        return f64::INFINITY;
    }
    let one_ms = profile.bandwidth_mbit / 8.0 * 1000.0;
    one_ms.max(MIN_BUCKET_BYTES as f64)
}

fn refill_tokens(dir: &mut Direction, now: Instant) {
    if dir.profile.bandwidth_mbit <= 0.0 {
        return;
    }
    let cap = bucket_capacity(&dir.profile);
    let elapsed = now.saturating_duration_since(dir.last_token_at).as_micros() as f64;
    let bytes_per_us = dir.profile.bandwidth_mbit / 8.0;
    dir.tokens = (dir.tokens + elapsed * bytes_per_us).min(cap);
    dir.last_token_at = now;
}
