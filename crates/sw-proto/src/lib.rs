//! Wire protocol: actor ids, frames, envelopes, and the message catalog.

mod apply;
mod client;
mod codec;
mod envelope;
mod error;
mod frame;
mod ids;
mod kind_stats;
mod msg;

pub use apply::{ApplyKey, sort_for_apply};
pub use client::{ClientPacket, PlayerPackets, ServerPacket};
pub use codec::{check_body_len, decode_body, encode_body};
pub use envelope::{
    Envelope, decode_envelope, decode_envelope_frame, decode_envelope_head, encode_envelope,
    encode_envelope_frame,
};
pub use error::ProtoError;
pub use frame::{
    CLIENT_VERSION, FrameHeader, FrameKind, HEADER_LEN, INTERNAL_VERSION, MAGIC, MAX_FRAME,
    decode_frame, decode_header, encode_frame,
};
pub use ids::ActorId;
pub use kind_stats::KindStats;
pub use msg::{Control, GhostState, HaloChunk, Msg};

#[cfg(test)]
mod catalog_tests;
