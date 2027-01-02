use serde::{Deserialize, Serialize};

use crate::error::ProtoError;

pub const MAGIC: u32 = 0x5357_4631;
pub const INTERNAL_VERSION: u16 = 1;
pub const CLIENT_VERSION: u16 = 1;
pub const HEADER_LEN: usize = 12;
pub const MAX_FRAME: u32 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum FrameKind {
    Envelope = 1,
    ClientBatch = 2,
    ClientInput = 3,
    LinkHello = 4,
    LinkAck = 5,
    Heartbeat = 6,
}

impl FrameKind {
    pub fn from_u8(v: u8) -> Result<Self, ProtoError> {
        match v {
            1 => Ok(Self::Envelope),
            2 => Ok(Self::ClientBatch),
            3 => Ok(Self::ClientInput),
            4 => Ok(Self::LinkHello),
            5 => Ok(Self::LinkAck),
            6 => Ok(Self::Heartbeat),
            other => Err(ProtoError::UnknownKind(other)),
        }
    }

    pub fn expected_version(self) -> u16 {
        match self {
            Self::ClientInput | Self::ClientBatch => CLIENT_VERSION,
            Self::Envelope | Self::LinkHello | Self::LinkAck | Self::Heartbeat => INTERNAL_VERSION,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub magic: u32,
    pub version: u16,
    pub kind: FrameKind,
    pub flags: u8,
    pub len: u32,
}

/// Requires `body.len() <= MAX_FRAME` (see `check_body_len`); receivers refuse larger frames.
pub fn encode_frame(kind: FrameKind, body: &[u8], out: &mut Vec<u8>) {
    let len = body.len() as u32;
    out.reserve(HEADER_LEN + body.len());
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&kind.expected_version().to_le_bytes());
    out.push(kind as u8);
    out.push(0);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(body);
}

pub fn decode_header(b: &[u8; HEADER_LEN]) -> Result<FrameHeader, ProtoError> {
    let magic = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    if magic != MAGIC {
        return Err(ProtoError::BadMagic);
    }
    let version = u16::from_le_bytes([b[4], b[5]]);
    let kind = FrameKind::from_u8(b[6])?;
    if version != kind.expected_version() {
        return Err(ProtoError::VersionMismatch {
            kind: b[6],
            expected: kind.expected_version(),
            got: version,
        });
    }
    let flags = b[7];
    let len = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
    if len > MAX_FRAME {
        return Err(ProtoError::TooLarge {
            len,
            max: MAX_FRAME,
        });
    }
    Ok(FrameHeader {
        magic,
        version,
        kind,
        flags,
        len,
    })
}

pub fn decode_frame(bytes: &[u8]) -> Result<(FrameHeader, &[u8]), ProtoError> {
    if bytes.len() < HEADER_LEN {
        return Err(ProtoError::TruncatedHeader);
    }
    let header_bytes: &[u8; HEADER_LEN] = bytes[..HEADER_LEN].try_into().unwrap();
    let header = decode_header(header_bytes)?;
    let end = HEADER_LEN + header.len as usize;
    if bytes.len() < end {
        return Err(ProtoError::TruncatedBody);
    }
    Ok((header, &bytes[HEADER_LEN..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_header_round_trip() {
        let body = b"hello";
        let mut out = Vec::new();
        encode_frame(FrameKind::Envelope, body, &mut out);
        let (header, decoded_body) = decode_frame(&out).unwrap();
        assert_eq!(header.kind, FrameKind::Envelope);
        assert_eq!(header.version, INTERNAL_VERSION);
        assert_eq!(decoded_body, body);
    }

    #[test]
    fn bad_magic_rejected() {
        let mut bytes = [0_u8; HEADER_LEN];
        bytes[0..4].copy_from_slice(&0xDEAD_BEEF_u32.to_le_bytes());
        bytes[4..6].copy_from_slice(&INTERNAL_VERSION.to_le_bytes());
        bytes[6] = FrameKind::Envelope as u8;
        assert!(matches!(decode_header(&bytes), Err(ProtoError::BadMagic)));
    }

    #[test]
    fn wrong_version_rejected() {
        let mut bytes = [0_u8; HEADER_LEN];
        bytes[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&99_u16.to_le_bytes());
        bytes[6] = FrameKind::Envelope as u8;
        assert!(matches!(
            decode_header(&bytes),
            Err(ProtoError::VersionMismatch { .. })
        ));
    }

    #[test]
    fn too_large_rejected() {
        let mut bytes = [0_u8; HEADER_LEN];
        bytes[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&INTERNAL_VERSION.to_le_bytes());
        bytes[6] = FrameKind::Envelope as u8;
        bytes[8..12].copy_from_slice(&(MAX_FRAME + 1).to_le_bytes());
        assert!(matches!(
            decode_header(&bytes),
            Err(ProtoError::TooLarge { .. })
        ));
    }
}
