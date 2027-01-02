use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::ProtoError;
use crate::frame::MAX_FRAME;

/// bincode allocates a string's declared length up front, so the decoder needs a byte budget.
/// It charges at most 16 bytes per encoded byte (a `u128` that fits one varint byte); a budget
/// of at least 16 times the input never rejects a valid body and keeps forged lengths small.
const SMALL_BODY: usize = 4 * 1024;
const MEDIUM_BODY: usize = 1024 * 1024;
const MAX_EXPANSION: usize = 16;

/// Encodes a frame body; bodies the receiver would refuse are an error here.
pub fn encode_body<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtoError> {
    let body = bincode::serde::encode_to_vec(value, bincode::config::standard())
        .map_err(|e| ProtoError::Encode(e.to_string()))?;
    check_body_len(body.len())?;
    Ok(body)
}

/// Decodes a whole frame body from untrusted bytes.
pub fn decode_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, ProtoError> {
    let (value, used) = decode_prefix(body)?;
    if used != body.len() {
        return Err(ProtoError::TrailingBytes(body.len() - used));
    }
    Ok(value)
}

pub fn check_body_len(len: usize) -> Result<(), ProtoError> {
    if len > MAX_FRAME as usize {
        return Err(ProtoError::TooLarge {
            len: u32::try_from(len).unwrap_or(u32::MAX),
            max: MAX_FRAME,
        });
    }
    Ok(())
}

pub(crate) fn decode_prefix<T: DeserializeOwned>(body: &[u8]) -> Result<(T, usize), ProtoError> {
    check_body_len(body.len())?;
    let config = bincode::config::standard();
    let decoded = if body.len() <= SMALL_BODY {
        let config = config.with_limit::<{ SMALL_BODY * MAX_EXPANSION }>();
        bincode::serde::decode_from_slice(body, config)
    } else if body.len() <= MEDIUM_BODY {
        let config = config.with_limit::<{ MEDIUM_BODY * MAX_EXPANSION }>();
        bincode::serde::decode_from_slice(body, config)
    } else {
        let config = config.with_limit::<{ MAX_FRAME as usize * MAX_EXPANSION }>();
        bincode::serde::decode_from_slice(body, config)
    };
    decoded.map_err(|e| ProtoError::Decode(e.to_string()))
}
