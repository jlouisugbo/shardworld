use std::sync::{Arc, Mutex};
use std::time::Instant;

use sw_proto::{ActorId, FrameKind, encode_frame};

use crate::error::NetError;

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub kind: FrameKind,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Inbound {
    pub from: ActorId,
    pub frame: Frame,
    pub delivered_at: Instant,
}

#[derive(Default, Clone, Debug)]
pub struct LinkStats {
    pub frames_sent: u64,
    pub bytes_sent: u64,
    pub frames_recv: u64,
    pub bytes_recv: u64,
    pub retransmits: u64,
    pub dropped_by_emulator: u64,
    pub reordered: u64,
    pub reconnects: u64,
    pub last_rtt_us: u64,
    pub seq_gaps: u64,
    pub duplicates_discarded: u64,
}

pub trait Link: Send {
    fn peer(&self) -> ActorId;
    /// FIFO, reliable. Never blocks on the network (queues internally).
    fn send(&self, frame: Frame) -> Result<(), NetError>;
    fn stats(&self) -> LinkStats;
    /// When any byte last arrived from the peer; `None` if never, or not tracked by this link.
    fn last_heard(&self) -> Option<Instant> {
        None
    }
    /// The error that ended the link for good, if there was one.
    fn failure(&self) -> Option<NetError> {
        None
    }
}

pub(crate) fn encode_wire_frame(frame: &Frame) -> Vec<u8> {
    let mut out = Vec::new();
    encode_frame(frame.kind, &frame.body, &mut out);
    out
}

pub(crate) type SharedStats = Arc<Mutex<LinkStats>>;

pub(crate) fn record_send(stats: &SharedStats, bytes: u64) {
    let mut s = stats.lock().expect("stats lock");
    s.frames_sent += 1;
    s.bytes_sent += bytes;
}

pub(crate) fn record_recv(stats: &SharedStats, bytes: u64) {
    let mut s = stats.lock().expect("stats lock");
    s.frames_recv += 1;
    s.bytes_recv += bytes;
}
