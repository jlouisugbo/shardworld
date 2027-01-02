//! State of one link that outlives its TCP connections.
//!
//! Every data frame has a link sequence number: its position in the stream since the link was
//! created. On a link that carries only envelopes this equals `Envelope::seq`; counting frames
//! instead of envelopes lets client frames, which have no `seq`, survive a reconnect too.

use std::collections::VecDeque;
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crossbeam_channel::{SendTimeoutError, Sender};
use sw_proto::{ActorId, FrameKind, decode_envelope_head};

use super::TcpConfig;
use crate::error::NetError;
use crate::link::{Frame, Inbound, LinkStats};

/// Tells a connection's threads apart from those of the connections before and after it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Epoch(u64);

#[derive(Clone)]
struct Connection {
    stream: Arc<TcpStream>,
    epoch: Epoch,
}

struct State {
    /// Encoded frames `acked + 1 ..`, oldest first.
    unacked: VecDeque<Arc<Vec<u8>>>,
    unacked_bytes: usize,
    acked: u64,
    /// Last frame written to the current connection.
    written: u64,
    /// Last frame written to any connection; writing at or below it again is a retransmit.
    written_ever: u64,

    received: u64,
    last_envelope: u64,
    ack_sent: u64,
    ack_at: Option<Instant>,
    /// Dropped when the link ends, which is how the endpoint learns of it.
    inbound: Option<Sender<Inbound>>,

    connection: Option<Connection>,
    connections_made: u64,
    reader_running: bool,
    heartbeat_at: Instant,
    last_heard: Option<Instant>,

    closing: bool,
    failure: Option<NetError>,
    stats: LinkStats,
}

impl State {
    fn newest(&self) -> u64 {
        self.acked + self.unacked.len() as u64
    }

    fn is_over(&self) -> bool {
        self.closing || self.failure.is_some()
    }

    fn drop_acked(&mut self, upto: u64) {
        while self.acked < upto
            && let Some(frame) = self.unacked.pop_front()
        {
            self.unacked_bytes -= frame.len();
            self.acked += 1;
        }
    }

    fn ack_is_due(&self, now: Instant, batch: u64) -> bool {
        self.received - self.ack_sent >= batch || self.ack_at.is_some_and(|at| at <= now)
    }

    fn drop_connection(&mut self) {
        if let Some(connection) = self.connection.take() {
            // Fails only if the socket is already dead, which is the goal.
            let _ = connection.stream.shutdown(Shutdown::Both);
        }
    }
}

/// What the writer thread puts on the wire next.
pub(super) struct Write {
    pub stream: Arc<TcpStream>,
    pub epoch: Epoch,
    pub what: WriteKind,
}

pub(super) enum WriteKind {
    Data(Arc<Vec<u8>>),
    Ack(u64),
    Heartbeat,
}

pub(super) struct Session {
    pub me: ActorId,
    pub peer: ActorId,
    pub cfg: TcpConfig,
    state: Mutex<State>,
    changed: Condvar,
    /// Held while a listener swaps an old connection for a new one.
    handover: Mutex<()>,
}

impl Session {
    pub fn new(me: ActorId, peer: ActorId, cfg: TcpConfig, inbound: Sender<Inbound>) -> Self {
        Self {
            me,
            peer,
            cfg,
            state: Mutex::new(State {
                unacked: VecDeque::new(),
                unacked_bytes: 0,
                acked: 0,
                written: 0,
                written_ever: 0,
                received: 0,
                last_envelope: 0,
                ack_sent: 0,
                ack_at: None,
                inbound: Some(inbound),
                connection: None,
                connections_made: 0,
                reader_running: false,
                heartbeat_at: Instant::now(),
                last_heard: None,
                closing: false,
                failure: None,
                stats: LinkStats::default(),
            }),
            changed: Condvar::new(),
            handover: Mutex::new(()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("session lock")
    }

    fn wait_until<'a>(
        &self,
        state: MutexGuard<'a, State>,
        timeout: Duration,
        done: impl Fn(&State) -> bool,
    ) -> MutexGuard<'a, State> {
        self.changed
            .wait_timeout_while(state, timeout, |s| !done(s))
            .expect("session lock")
            .0
    }

    pub fn push(&self, frame: Vec<u8>) -> Result<(), NetError> {
        let mut state = self.lock();
        if let Some(failure) = &state.failure {
            return Err(failure.clone());
        }
        let bytes = state.unacked_bytes + frame.len();
        if bytes > self.cfg.send_buffer_max_bytes && !state.unacked.is_empty() {
            return Err(NetError::SendBufferFull(self.peer));
        }
        state.unacked_bytes = bytes;
        state.unacked.push_back(Arc::new(frame));
        self.changed.notify_all();
        Ok(())
    }

    /// Blocks until there is something to write; `None` once the link is over and drained.
    pub fn next_write(&self) -> Option<Write> {
        let mut state = self.lock();
        loop {
            if state.failure.is_some() {
                return None;
            }
            let Some(Connection { stream, epoch }) = state.connection.clone() else {
                if state.closing {
                    return None;
                }
                state = self.changed.wait(state).expect("session lock");
                continue;
            };
            let now = Instant::now();
            let what = if state.ack_is_due(now, self.cfg.ack_frame_batch) {
                state.ack_sent = state.received;
                state.ack_at = None;
                WriteKind::Ack(state.received)
            } else if let Some(frame) = state
                .unacked
                .get((state.written - state.acked) as usize)
                .cloned()
            {
                state.written += 1;
                if state.written <= state.written_ever {
                    state.stats.retransmits += 1;
                }
                state.written_ever = state.written_ever.max(state.written);
                WriteKind::Data(frame)
            } else if state.closing {
                // Closing only our half lets the peer read everything already written.
                let _ = stream.shutdown(Shutdown::Write);
                return None;
            } else if state.heartbeat_at <= now {
                state.heartbeat_at = now + self.cfg.heartbeat_interval;
                WriteKind::Heartbeat
            } else {
                let wake_at = state
                    .ack_at
                    .map_or(state.heartbeat_at, |at| at.min(state.heartbeat_at));
                state = self
                    .changed
                    .wait_timeout(state, wake_at - now)
                    .expect("session lock")
                    .0;
                continue;
            };
            return Some(Write {
                stream,
                epoch,
                what,
            });
        }
    }

    pub fn count_sent(&self, bytes: usize) {
        let stats = &mut self.lock().stats;
        stats.frames_sent += 1;
        stats.bytes_sent += bytes as u64;
    }

    /// Hands one data frame to the actor. Blocks while its queue is full, which stops reading
    /// from the socket and so slows the peer down.
    pub fn deliver(&self, epoch: Epoch, frame: Frame, wire_len: usize) -> Result<(), NetError> {
        let Some(inbound) = self.lock().inbound.clone() else {
            // Closing: keep reading, because unread data would reset the connection under the
            // frames the writer is still draining.
            return Ok(());
        };
        let envelope_seq = match frame.kind {
            FrameKind::Envelope => {
                let (from, seq) = decode_envelope_head(&frame.body)?;
                if from != self.peer {
                    return Err(NetError::Proto(sw_proto::ProtoError::Decode(format!(
                        "envelope from {from} on the link to {}",
                        self.peer
                    ))));
                }
                let mut state = self.lock();
                if seq <= state.last_envelope {
                    state.stats.duplicates_discarded += 1;
                    return Ok(());
                }
                let expected = state.last_envelope + 1;
                if seq != expected {
                    state.stats.seq_gaps += 1;
                    return Err(NetError::seq_gap(self.peer, expected, seq));
                }
                Some(seq)
            }
            _ => None,
        };

        let mut item = Inbound {
            from: self.peer,
            frame,
            delivered_at: Instant::now(),
        };
        loop {
            match inbound.send_timeout(item, self.cfg.ack_interval) {
                Ok(()) => break,
                Err(SendTimeoutError::Timeout(back)) => item = back,
                Err(SendTimeoutError::Disconnected(_)) => {
                    self.fail(NetError::Closed);
                    return Err(NetError::Closed);
                }
            }
            let state = self.lock();
            if state.closing {
                return Ok(());
            }
            if !is_current(&state, epoch) {
                // Not counted as received, so the peer sends it again if the link resumes.
                return Err(NetError::Closed);
            }
        }

        let mut state = self.lock();
        state.received += 1;
        if let Some(seq) = envelope_seq {
            state.last_envelope = seq;
        }
        state.stats.frames_recv += 1;
        state.stats.bytes_recv += wire_len as u64;
        if state.ack_at.is_none() {
            state.ack_at = Some(Instant::now() + self.cfg.ack_interval);
            self.changed.notify_all();
        } else if state.received - state.ack_sent >= self.cfg.ack_frame_batch {
            self.changed.notify_all();
        }
        Ok(())
    }

    pub fn on_ack(&self, seq: u64) -> Result<(), NetError> {
        let mut state = self.lock();
        if seq > state.written {
            return Err(self.resume_mismatch(&state, seq));
        }
        state.drop_acked(seq);
        Ok(())
    }

    fn resume_mismatch(&self, state: &State, peer_received: u64) -> NetError {
        NetError::ResumeMismatch {
            link: self.peer,
            peer_received,
            oldest: state.acked + 1,
            newest: state.newest(),
        }
    }

    pub fn received(&self) -> u64 {
        self.lock().received
    }

    pub fn heard(&self) {
        self.lock().last_heard = Some(Instant::now());
    }

    pub fn last_heard(&self) -> Option<Instant> {
        self.lock().last_heard
    }

    pub fn stats(&self) -> LinkStats {
        self.lock().stats.clone()
    }

    pub fn failure(&self) -> Option<NetError> {
        self.lock().failure.clone()
    }

    pub fn is_over(&self) -> bool {
        self.lock().is_over()
    }

    /// Serializes connection swaps and ends the old connection, including its reader, so that
    /// `received` is final before it goes into our `LinkHello`.
    pub fn begin_handover(&self) -> MutexGuard<'_, ()> {
        let guard = self.handover.lock().expect("handover lock");
        let mut state = self.lock();
        state.drop_connection();
        self.changed.notify_all();
        drop(
            self.changed
                .wait_while(state, |s| s.reader_running)
                .expect("session lock"),
        );
        guard
    }

    /// Makes `stream` the link's connection and resumes after `peer_received`.
    /// The caller becomes the connection's reader and must call `reader_done`.
    pub fn install(&self, stream: Arc<TcpStream>, peer_received: u64) -> Result<Epoch, NetError> {
        let mut state = self.lock();
        if state.is_over() {
            return Err(NetError::Closed);
        }
        // A peer that lost its state (a restarted process) cannot be brought up to date from
        // the send buffer; resuming anyway would silently lose or drop messages.
        if peer_received < state.acked || peer_received > state.written_ever {
            return Err(self.resume_mismatch(&state, peer_received));
        }
        state.drop_acked(peer_received);
        state.written = state.acked;
        state.ack_sent = state.received;
        state.ack_at = None;
        state.connections_made += 1;
        if state.connections_made > 1 {
            state.stats.reconnects += 1;
        }
        let epoch = Epoch(state.connections_made);
        state.connection = Some(Connection { stream, epoch });
        state.reader_running = true;
        state.heartbeat_at = Instant::now();
        self.changed.notify_all();
        Ok(epoch)
    }

    pub fn reader_done(&self, epoch: Epoch) {
        self.connection_lost(epoch);
        self.lock().reader_running = false;
        self.changed.notify_all();
    }

    pub fn connection_lost(&self, epoch: Epoch) {
        let mut state = self.lock();
        if is_current(&state, epoch) {
            state.drop_connection();
            self.changed.notify_all();
        }
    }

    pub fn kill_connection(&self) {
        self.lock().drop_connection();
        self.changed.notify_all();
    }

    /// Ends the link for good; the endpoint sees `error` after the frames already delivered.
    pub fn fail(&self, error: NetError) {
        let mut state = self.lock();
        state.failure.get_or_insert(error);
        state.inbound = None;
        state.drop_connection();
        self.changed.notify_all();
    }

    pub fn begin_close(&self) {
        let mut state = self.lock();
        state.closing = true;
        state.inbound = None;
        self.changed.notify_all();
    }

    /// After the writer has drained: waits for the peer to close its half, but not forever.
    pub fn finish_close(&self) {
        let state = self.lock();
        let mut state = self.wait_until(state, self.cfg.silence_timeout, |s| !s.reader_running);
        state.drop_connection();
    }

    /// True once the link has been connected at least once.
    pub fn wait_connected(&self, timeout: Duration) -> Result<bool, NetError> {
        let state = self.lock();
        let state = self.wait_until(state, timeout, |s| s.connections_made > 0 || s.is_over());
        match &state.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(state.connections_made > 0),
        }
    }

    /// Sleeps for a reconnect backoff; returns early when the link ends.
    pub fn sleep(&self, backoff: Duration) {
        let state = self.lock();
        drop(self.wait_until(state, backoff, State::is_over));
    }
}

fn is_current(state: &State, epoch: Epoch) -> bool {
    state.connection.as_ref().is_some_and(|c| c.epoch == epoch)
}
