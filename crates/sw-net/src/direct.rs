use std::sync::{Arc, Mutex};
use std::time::Instant;

use crossbeam_channel::Sender;
use sw_proto::ActorId;

use crate::error::NetError;
use crate::link::{Frame, Inbound, Link, LinkStats, SharedStats, encode_wire_frame, record_send};

pub struct DirectLink {
    me: ActorId,
    peer: ActorId,
    tx: Sender<Inbound>,
    stats: SharedStats,
}

pub fn direct_link_pair(
    a: ActorId,
    b: ActorId,
    a_rx: Sender<Inbound>,
    b_rx: Sender<Inbound>,
) -> (DirectLink, DirectLink) {
    (
        DirectLink {
            me: a,
            peer: b,
            tx: b_rx,
            stats: Arc::new(Mutex::new(LinkStats::default())),
        },
        DirectLink {
            me: b,
            peer: a,
            tx: a_rx,
            stats: Arc::new(Mutex::new(LinkStats::default())),
        },
    )
}

impl Link for DirectLink {
    fn peer(&self) -> ActorId {
        self.peer
    }

    fn send(&self, frame: Frame) -> Result<(), NetError> {
        let wire = encode_wire_frame(&frame);
        record_send(&self.stats, wire.len() as u64);
        self.tx
            .send(Inbound {
                from: self.me,
                frame,
                delivered_at: Instant::now(),
            })
            .map_err(|_| NetError::Closed)?;
        Ok(())
    }

    fn stats(&self) -> LinkStats {
        self.stats.lock().expect("stats lock").clone()
    }
}
