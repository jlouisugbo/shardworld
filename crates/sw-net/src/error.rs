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

impl NetError {
    pub fn seq_gap(link: ActorId, expected: u64, got: u64) -> Self {
        Self::SeqGap {
            link,
            expected,
            got,
        }
    }
}
