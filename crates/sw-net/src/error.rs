use sw_proto::ActorId;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    #[error("unknown peer {0:?}")]
    UnknownPeer(ActorId),
    #[error("sequence gap on link {link:?}: expected {expected}, got {got}")]
    SeqGap {
        link: ActorId,
        expected: u64,
        got: u64,
    },
    #[error("link to {0:?} is dead")]
    LinkDead(ActorId),
    #[error(
        "link to {link:?} cannot resume: peer holds seq {peer_received}, we can send from {oldest} to {newest}"
    )]
    ResumeMismatch {
        link: ActorId,
        peer_received: u64,
        oldest: u64,
        newest: u64,
    },
    #[error("send buffer to {0:?} is full")]
    SendBufferFull(ActorId),
    #[error("not connected within the timeout: {0:?}")]
    NotConnected(Vec<ActorId>),
    #[error("{0:?} frames belong to the link itself")]
    ReservedFrame(sw_proto::FrameKind),
    #[error("i/o error: {0}")]
    Io(std::io::ErrorKind),
    #[error("channel closed")]
    Closed,
    #[error("protocol error: {0}")]
    Proto(sw_proto::ProtoError),
    #[error("config error: {0}")]
    Config(String),
    #[error("timeout")]
    Timeout,
}

impl From<sw_proto::ProtoError> for NetError {
    fn from(value: sw_proto::ProtoError) -> Self {
        Self::Proto(value)
    }
}

impl From<std::io::Error> for NetError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.kind())
    }
}

impl NetError {
    pub fn seq_gap(link: ActorId, expected: u64, got: u64) -> Self {
        Self::SeqGap {
            link,
            expected,
            got,
        }
    }
}
