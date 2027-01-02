use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Select, TryRecvError};
use sw_proto::{ActorId, Envelope, FrameKind, Msg, decode_envelope, encode_envelope};

use crate::error::NetError;
use crate::link::{Frame, Inbound, Link, LinkStats};

pub struct Endpoint {
    me: ActorId,
    links: BTreeMap<ActorId, Box<dyn Link>>,
    peer_rx: BTreeMap<ActorId, Receiver<Inbound>>,
    send_seq: BTreeMap<ActorId, u64>,
    recv_seq: BTreeMap<ActorId, u64>,
}

impl Endpoint {
    pub fn new(me: ActorId, peer_rx: BTreeMap<ActorId, Receiver<Inbound>>) -> Self {
        Self {
            me,
            links: BTreeMap::new(),
            peer_rx,
            send_seq: BTreeMap::new(),
            recv_seq: BTreeMap::new(),
        }
    }

    pub fn me(&self) -> ActorId {
        self.me
    }

    pub fn peers(&self) -> impl Iterator<Item = ActorId> + '_ {
        self.links.keys().copied()
    }

    pub fn add_link(&mut self, link: Box<dyn Link>) {
        let peer = link.peer();
        self.links.insert(peer, link);
    }

    /// Assigns the next seq for that link, encodes, sends.
    pub fn send_envelope(
        &mut self,
        to: ActorId,
        tick: u64,
        msgs: Vec<Msg>,
    ) -> Result<u64, NetError> {
        let link = self.links.get(&to).ok_or(NetError::UnknownPeer(to))?;
        let seq = self.send_seq.get(&to).copied().unwrap_or(1);
        let env = Envelope {
            from: self.me,
            to,
            tick,
            seq,
            msgs,
        };
        let body = encode_envelope(&env)?;
        link.send(Frame {
            kind: FrameKind::Envelope,
            body,
        })?;
        self.send_seq.insert(to, seq + 1);
        Ok(seq)
    }

    pub fn send_frame(&self, to: ActorId, frame: Frame) -> Result<(), NetError> {
        let link = self.links.get(&to).ok_or(NetError::UnknownPeer(to))?;
        link.send(frame)
    }

    /// Next inbound envelope; checks seq continuity per link (gap/repeat ⇒ fatal).
    pub fn recv_envelope(&mut self, timeout: Duration) -> Result<Option<Envelope>, NetError> {
        match self.recv(timeout)? {
            None => Ok(None),
            Some(inbound) => {
                if inbound.frame.kind != FrameKind::Envelope {
                    return Err(NetError::Proto(sw_proto::ProtoError::Decode(
                        "expected envelope frame".to_string(),
                    )));
                }
                let env = decode_envelope(&inbound.frame.body)?;
                let expected = self.recv_seq.get(&inbound.from).copied().unwrap_or(1);
                if env.seq != expected {
                    return Err(NetError::seq_gap(inbound.from, expected, env.seq));
                }
                self.recv_seq.insert(inbound.from, expected + 1);
                Ok(Some(env))
            }
        }
    }

    pub fn recv(&mut self, timeout: Duration) -> Result<Option<Inbound>, NetError> {
        if self.peer_rx.is_empty() {
            return Ok(None);
        }

        let mut failure = None;
        for (peer, rx) in &self.peer_rx {
            match rx.try_recv() {
                Ok(inbound) => return Ok(Some(inbound)),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    failure = failure.or_else(|| self.links.get(peer)?.failure());
                }
            }
        }
        if let Some(failure) = failure {
            return Err(failure);
        }

        if timeout.is_zero() {
            return Ok(None);
        }

        let receivers: Vec<(ActorId, &Receiver<Inbound>)> =
            self.peer_rx.iter().map(|(peer, rx)| (*peer, rx)).collect();
        let mut sel = Select::new();
        for (_, rx) in &receivers {
            sel.recv(rx);
        }

        match sel.select_timeout(timeout) {
            Ok(oper) => {
                let (peer, rx) = receivers[oper.index()];
                oper.recv(rx).map(Some).map_err(|_| {
                    self.links
                        .get(&peer)
                        .and_then(|link| link.failure())
                        .unwrap_or(NetError::Closed)
                })
            }
            Err(crossbeam_channel::SelectTimeoutError) => Ok(None),
        }
    }

    pub fn stats(&self) -> BTreeMap<ActorId, LinkStats> {
        self.links
            .iter()
            .map(|(peer, link)| (*peer, link.stats()))
            .collect()
    }

    /// When any byte last arrived from `peer`.
    pub fn last_heard(&self, peer: ActorId) -> Option<Instant> {
        self.links.get(&peer)?.last_heard()
    }

    pub fn recv_seq_snapshot(&self) -> BTreeMap<ActorId, u64> {
        self.recv_seq.clone()
    }

    pub fn send_seq_snapshot(&self) -> BTreeMap<ActorId, u64> {
        self.send_seq.clone()
    }
}
