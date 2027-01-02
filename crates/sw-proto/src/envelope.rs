use serde::{Deserialize, Serialize};

use crate::codec::{decode_body, decode_prefix, encode_body};
use crate::error::ProtoError;
use crate::frame::{FrameKind, decode_frame, encode_frame};
use crate::ids::ActorId;
use crate::msg::Msg;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub from: ActorId,
    pub to: ActorId,
    pub tick: u64,
    pub seq: u64,
    pub msgs: Vec<Msg>,
}

pub fn encode_envelope(env: &Envelope) -> Result<Vec<u8>, ProtoError> {
    encode_body(env)
}

pub fn decode_envelope(bytes: &[u8]) -> Result<Envelope, ProtoError> {
    decode_body(bytes)
}

/// Sender and `seq` of an encoded envelope, without decoding its messages.
pub fn decode_envelope_head(bytes: &[u8]) -> Result<(ActorId, u64), ProtoError> {
    // bincode writes struct fields back to back, so a tuple of the leading fields is a prefix.
    let ((from, _to, _tick, seq), _): ((ActorId, ActorId, u64, u64), usize) = decode_prefix(bytes)?;
    Ok((from, seq))
}

pub fn encode_envelope_frame(env: &Envelope) -> Result<Vec<u8>, ProtoError> {
    let body = encode_envelope(env)?;
    let mut out = Vec::with_capacity(body.len() + crate::frame::HEADER_LEN);
    encode_frame(FrameKind::Envelope, &body, &mut out);
    Ok(out)
}

pub fn decode_envelope_frame(bytes: &[u8]) -> Result<Envelope, ProtoError> {
    let (header, body) = decode_frame(bytes)?;
    if header.kind != FrameKind::Envelope {
        return Err(ProtoError::Decode(format!(
            "expected envelope frame, got {:?}",
            header.kind
        )));
    }
    decode_envelope(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msg::Control;
    use proptest::prelude::*;
    use sw_core::Tick;

    fn sample_envelope(seq: u64, tick: u64) -> Envelope {
        Envelope {
            from: ActorId::Shard(sw_core::ShardId(1)),
            to: ActorId::Coordinator,
            tick,
            seq,
            msgs: vec![Msg::Control(Control::TickDone(Tick(tick)))],
        }
    }

    #[test]
    fn envelope_round_trip() {
        let env = sample_envelope(1, 42);
        let bytes = encode_envelope(&env).unwrap();
        let decoded = decode_envelope(&bytes).unwrap();
        assert_eq!(env, decoded);
    }

    #[test]
    fn envelope_frame_round_trip() {
        let env = sample_envelope(1, 7);
        let frame = encode_envelope_frame(&env).unwrap();
        let decoded = decode_envelope_frame(&frame).unwrap();
        assert_eq!(env, decoded);
    }

    proptest! {
        #[test]
        fn envelope_bincode_round_trip(seq in 1_u64..1000, tick in 0_u64..10_000) {
            let env = sample_envelope(seq, tick);
            let bytes = encode_envelope(&env).unwrap();
            let decoded = decode_envelope(&bytes).unwrap();
            prop_assert_eq!(env, decoded);
        }
    }
}
