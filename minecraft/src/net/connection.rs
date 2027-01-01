use std::io::{self, Cursor};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use azalea_chat::FormattedText;
use azalea_protocol::packets::{Packet, ProtocolPacket};
use azalea_protocol::read::{ReadPacketError, deserialize_packet};
use azalea_protocol::write::{PacketEncodeError, serialize_packet};
use bytes::{Buf, BytesMut};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::compression::{Compressor, decompress};
use super::registries;
use crate::world::WorldStopped;

/// Enough for everything a client sends before it is logged in.
const MAX_LOGIN_FRAME: usize = 4 * 1024;
/// Enough for the largest thing a client normally sends, an item with a lot of data on it.
const MAX_FRAME: usize = 128 * 1024;
const MAX_LENGTH_BYTES: usize = 3;
/// A client sends well under 100 packets per second, but a network stall delivers several seconds of
/// them at once.
const MAX_FRAMES_PER_SECOND: u32 = 500;

#[derive(Debug, Error)]
pub enum ConnectionError {
    #[error("the client closed the connection")]
    Closed,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("the client sent a frame of {length} bytes, more than the {limit} allowed")]
    FrameTooLong { length: usize, limit: usize },
    #[error("the client sent an invalid frame length")]
    BadFrameLength,
    #[error("the client sent a frame that does not decompress to what it claims")]
    BadCompression,
    #[error("the client sent more than {MAX_FRAMES_PER_SECOND} packets in a second")]
    TooManyFrames,
    #[error("could not decode a packet: {0}")]
    Malformed(Box<ReadPacketError>),
    #[error("the packet decoder panicked")]
    DecoderPanicked,
    #[error("could not encode a packet: {0}")]
    Encode(#[from] PacketEncodeError),
    #[error("the client stopped reading")]
    WriteTimeout,
    #[error("the client took too long to log in")]
    LoginTimeout,
    #[error("the client did not answer a keep-alive")]
    KeepAliveTimeout,
    #[error("the world removed the player")]
    Removed,
    #[error("unexpected packet {0}")]
    Unexpected(&'static str),
    #[error("refused: {0}")]
    Refused(String),
    #[error(transparent)]
    World(#[from] WorldStopped),
}

/// A client's socket. Reads length-prefixed frames of limited size, and buffers writes until
/// [`flush`](Self::flush).
///
/// Azalea has its own connection type, but that one buffers any length a client announces.
pub struct Connection {
    stream: TcpStream,
    inbound: BytesMut,
    outbound: Vec<u8>,
    max_frame: usize,
    compressor: Option<Compressor>,
    write_timeout: Duration,
    frames: u32,
    frames_since: Instant,
}

impl Connection {
    pub fn new(stream: TcpStream, write_timeout: Duration) -> Self {
        Self {
            stream,
            inbound: BytesMut::new(),
            outbound: Vec::new(),
            max_frame: MAX_LOGIN_FRAME,
            compressor: None,
            write_timeout,
            frames: 0,
            frames_since: Instant::now(),
        }
    }

    pub fn allow_long_frames(&mut self) {
        self.max_frame = MAX_FRAME;
    }

    /// From now on, both sides send compressed frames.
    pub fn start_compression(&mut self) {
        self.compressor = Some(Compressor::new());
    }

    /// Cancel safe: a partly received frame stays buffered.
    pub async fn read_frame(&mut self) -> Result<BytesMut, ConnectionError> {
        loop {
            if let Some(frame) = take_frame(&mut self.inbound, self.max_frame)? {
                self.count_frame()?;
                return if self.compressor.is_some() {
                    decompress(frame, self.max_frame)
                } else {
                    Ok(frame)
                };
            }
            if self.stream.read_buf(&mut self.inbound).await? == 0 {
                return Err(ConnectionError::Closed);
            }
        }
    }

    pub async fn read<P: ProtocolPacket + std::fmt::Debug>(
        &mut self,
    ) -> Result<P, ConnectionError> {
        decode(&self.read_frame().await?)
    }

    pub fn queue<P: ProtocolPacket + std::fmt::Debug>(
        &mut self,
        packet: impl Packet<P>,
    ) -> Result<(), ConnectionError> {
        let encoded = serialize_packet(registries::context(), &packet.into_variant())?;
        self.queue_encoded(&encoded)
    }

    /// Queues a packet that already starts with its id.
    pub fn queue_encoded(&mut self, packet: &[u8]) -> Result<(), ConnectionError> {
        let compressed = match &mut self.compressor {
            Some(compressor) => Some(compressor.compress(packet)?),
            None => None,
        };
        let frame = compressed.as_deref().unwrap_or(packet);
        put_varint(&mut self.outbound, frame.len() as u32);
        self.outbound.extend_from_slice(frame);
        Ok(())
    }

    pub async fn flush(&mut self) -> Result<(), ConnectionError> {
        if self.outbound.is_empty() {
            return Ok(());
        }
        timeout(self.write_timeout, self.stream.write_all(&self.outbound))
            .await
            .map_err(|_| ConnectionError::WriteTimeout)??;
        self.outbound.clear();
        Ok(())
    }

    /// Says goodbye. Failing to is fine, since the connection is over either way.
    pub async fn close<P: ProtocolPacket + std::fmt::Debug>(&mut self, packet: impl Packet<P>) {
        let sent = match self.queue(packet) {
            Ok(()) => self.flush().await,
            Err(error) => Err(error),
        };
        if let Err(error) = sent {
            tracing::debug!(%error, "could not send a disconnect message");
        }
        // Closing a socket with unread input resets it, which can discard the message.
        let drain = async {
            self.stream.shutdown().await?;
            while self.stream.read_buf(&mut self.inbound).await? > 0 {
                self.inbound.clear();
            }
            Ok::<_, io::Error>(())
        };
        let _ = timeout(Duration::from_secs(1), drain).await;
    }

    fn count_frame(&mut self) -> Result<(), ConnectionError> {
        if self.frames_since.elapsed() >= Duration::from_secs(1) {
            self.frames = 0;
            self.frames_since = Instant::now();
        }
        self.frames += 1;
        if self.frames > MAX_FRAMES_PER_SECOND {
            return Err(ConnectionError::TooManyFrames);
        }
        Ok(())
    }
}

pub fn decode<P: ProtocolPacket + std::fmt::Debug>(frame: &[u8]) -> Result<P, ConnectionError> {
    // The decoder is third-party code on untrusted input. A panic there must not skip the cleanup
    // that takes the player out of the world.
    catch_unwind(AssertUnwindSafe(|| {
        deserialize_packet(registries::context(), &mut Cursor::new(frame))
    }))
    .map_err(|_| ConnectionError::DecoderPanicked)?
    .map_err(ConnectionError::Malformed)
}

/// Removes the first frame from `buffer`, or returns `None` if it has not fully arrived.
fn take_frame(buffer: &mut BytesMut, limit: usize) -> Result<Option<BytesMut>, ConnectionError> {
    let Some((length, header)) = length_prefix(buffer)? else {
        return Ok(None);
    };
    if length == 0 {
        return Err(ConnectionError::BadFrameLength);
    }
    if length > limit {
        return Err(ConnectionError::FrameTooLong { length, limit });
    }
    if buffer.len() < header + length {
        return Ok(None);
    }
    buffer.advance(header);
    Ok(Some(buffer.split_to(length)))
}

/// The length that `bytes` start with, and how many bytes it takes. `None` if there are too few.
pub fn length_prefix(bytes: &[u8]) -> Result<Option<(usize, usize)>, ConnectionError> {
    let mut length = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        if i == MAX_LENGTH_BYTES {
            return Err(ConnectionError::BadFrameLength);
        }
        length |= usize::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(Some((length, i + 1)));
        }
    }
    Ok(None)
}

pub fn put_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Our own messages only: `text` is shown as is.
pub fn message(text: impl Into<String>) -> FormattedText {
    FormattedText::from(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea_protocol::packets::game::ServerboundGamePacket;

    #[test]
    fn takes_frames_only_once_complete() {
        let mut buffer = BytesMut::from(&[3, 1, 2][..]);
        assert!(take_frame(&mut buffer, 10).unwrap().is_none());
        buffer.extend_from_slice(&[3, 1, 9]);
        assert_eq!(take_frame(&mut buffer, 10).unwrap().unwrap()[..], [1, 2, 3]);
        assert_eq!(take_frame(&mut buffer, 10).unwrap().unwrap()[..], [9]);
        assert!(take_frame(&mut buffer, 10).unwrap().is_none());
    }

    #[test]
    fn rejects_bad_lengths_before_the_body_arrives() {
        let take = |bytes: &[u8]| take_frame(&mut BytesMut::from(bytes), 200);
        assert!(matches!(take(&[0]), Err(ConnectionError::BadFrameLength)));
        assert!(matches!(
            take(&[0xff, 0xff, 0xff, 0xff]),
            Err(ConnectionError::BadFrameLength)
        ));
        assert!(matches!(
            take(&[0xc9, 0x01]),
            Err(ConnectionError::FrameTooLong {
                length: 201,
                limit: 200
            })
        ));
    }

    #[test]
    fn varints_match_the_protocol() {
        for (value, expected) in [
            (0, &[0][..]),
            (127, &[0x7f]),
            (128, &[0x80, 0x01]),
            (25565, &[0xdd, 0xc7, 0x01]),
            (u32::MAX, &[0xff, 0xff, 0xff, 0xff, 0x0f]),
        ] {
            let mut out = Vec::new();
            put_varint(&mut out, value);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn garbage_packets_are_errors() {
        // A small deterministic generator, so that a failure can be repeated.
        let mut seed = 0x2545_f491_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for _ in 0..20_000 {
            let length = 1 + next() as usize % 64;
            let mut frame: Vec<u8> = (0..length).map(|_| next() as u8).collect();
            // Most ids are below 69, so that most frames reach a packet's own decoder.
            frame[0] %= 72;
            let result = decode::<ServerboundGamePacket>(&frame);
            assert!(
                !matches!(result, Err(ConnectionError::DecoderPanicked)),
                "{frame:?}"
            );
        }
    }
}
