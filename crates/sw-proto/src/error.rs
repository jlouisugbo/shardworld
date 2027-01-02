use crate::ids::ActorId;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProtoError {
    #[error("bad frame magic")]
    BadMagic,
    #[error("unknown frame kind {0}")]
    UnknownKind(u8),
    #[error("frame version mismatch for kind {kind}: expected {expected}, got {got}")]
    VersionMismatch { kind: u8, expected: u16, got: u16 },
    #[error("frame too large: {len} > {max}")]
    TooLarge { len: u32, max: u32 },
    #[error("frame header truncated")]
    TruncatedHeader,
    #[error("frame body truncated")]
    TruncatedBody,
    #[error("sequence gap on link {link:?}: expected {expected}, got {got}")]
    SeqGap {
        link: ActorId,
        expected: u64,
        got: u64,
    },
    #[error("unknown actor name {0:?}")]
    UnknownActor(String),
    #[error("{0} trailing bytes after the message")]
    TrailingBytes(usize),
    #[error("bincode decode failed: {0}")]
    Decode(String),
    #[error("bincode encode failed: {0}")]
    Encode(String),
}

impl ProtoError {
    pub fn seq_gap(link: ActorId, expected: u64, got: u64) -> Self {
        Self::SeqGap {
            link,
            expected,
            got,
        }
    }
}
