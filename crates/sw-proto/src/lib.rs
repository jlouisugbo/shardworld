//! Wire protocol: actor ids, frames, envelopes, and the message catalog.

mod client;
mod envelope;
mod error;
mod frame;
mod ids;
mod msg;

pub use client::{ClientPacket, PlayerPackets, ServerPacket};
pub use envelope::{
    Envelope, decode_envelope, decode_envelope_frame, encode_envelope, encode_envelope_frame,
};
pub use error::ProtoError;
pub use frame::{
    CLIENT_VERSION, FrameHeader, FrameKind, HEADER_LEN, INTERNAL_VERSION, MAGIC, MAX_FRAME,
    decode_frame, decode_header, encode_frame,
};
pub use ids::ActorId;
pub use msg::{Control, Msg};
