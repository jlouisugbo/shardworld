//! The form that packets have on the wire once compression is on: the length of the packet, or 0 if
//! it is not compressed, and then the packet.

use std::io::{self, Read};

use bytes::{Buf, BytesMut};
use flate2::read::ZlibDecoder;
use flate2::{Compress, Compression, FlushCompress, Status};

use super::connection::{ConnectionError, length_prefix, put_varint};

/// Shorter packets are sent as they are. The same as the official server's default.
pub const THRESHOLD: usize = 256;

/// Kept between packets, since creating one costs more than compressing a chunk.
pub struct Compressor(Compress);

impl Compressor {
    pub fn new() -> Self {
        Self(Compress::new(Compression::fast(), true))
    }

    pub fn compress(&mut self, packet: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(THRESHOLD);
        if packet.len() < THRESHOLD {
            out.push(0);
            out.extend_from_slice(packet);
            return Ok(out);
        }
        put_varint(&mut out, packet.len() as u32);
        self.0.reset();
        loop {
            // Only the capacity limits how much is written.
            out.reserve(packet.len() / 4 + 64);
            let rest = &packet[self.0.total_in() as usize..];
            let status = self.0.compress_vec(rest, &mut out, FlushCompress::Finish)?;
            if status == Status::StreamEnd {
                return Ok(out);
            }
        }
    }
}

/// Never holds more than `limit` bytes, whatever the client claims or sends.
pub fn decompress(mut frame: BytesMut, limit: usize) -> Result<BytesMut, ConnectionError> {
    let (length, header) = length_prefix(&frame)?.ok_or(ConnectionError::BadCompression)?;
    frame.advance(header);
    if length == 0 {
        return Ok(frame);
    }
    if length > limit {
        return Err(ConnectionError::FrameTooLong { length, limit });
    }
    let mut packet = Vec::with_capacity(length);
    ZlibDecoder::new(&frame[..])
        .take(length as u64 + 1)
        .read_to_end(&mut packet)
        .map_err(|_| ConnectionError::BadCompression)?;
    if packet.len() != length {
        return Err(ConnectionError::BadCompression);
    }
    Ok(BytesMut::from(&packet[..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 100_000;

    fn frame(length: usize, packet: &[u8]) -> BytesMut {
        let compressed = Compressor::new().compress(packet).unwrap();
        let (_, header) = length_prefix(&compressed).unwrap().unwrap();
        let mut out = Vec::new();
        put_varint(&mut out, length as u32);
        out.extend(&compressed[header..]);
        BytesMut::from(&out[..])
    }

    #[test]
    fn packets_survive_in_any_order_of_sizes() {
        let mut compressor = Compressor::new();
        let mut noise = 1_u32;
        for length in [1, 255, 256, 90_000, 257, 7_000, 3, 100_000] {
            let flat = vec![7; length];
            // Does not get shorter, so the first reservation is too small for it.
            let noisy: Vec<u8> = std::iter::repeat_with(|| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (noise >> 24) as u8
            })
            .take(length)
            .collect();
            for packet in [flat, noisy] {
                let sent = compressor.compress(&packet).unwrap();
                assert_eq!(sent[0] == 0, length < THRESHOLD);
                assert_eq!(
                    decompress(BytesMut::from(&sent[..]), LIMIT).unwrap(),
                    packet
                );
            }
        }
    }

    #[test]
    fn rejects_packets_that_are_longer_than_allowed_or_claimed() {
        let bomb = vec![0; 2_000_000];
        for (claimed, actual) in [(1_000, &bomb[..]), (LIMIT, &bomb), (1_000, &bomb[..999])] {
            let result = decompress(frame(claimed, actual), LIMIT);
            assert!(matches!(result, Err(ConnectionError::BadCompression)));
        }
        assert!(matches!(
            decompress(frame(LIMIT + 1, &bomb), LIMIT),
            Err(ConnectionError::FrameTooLong { .. })
        ));
    }

    #[test]
    fn rejects_garbage() {
        for bytes in [&[][..], &[0x80], &[0xff; 9], &[0x90, 0x03, 1, 2, 3]] {
            assert!(
                decompress(BytesMut::from(bytes), LIMIT).is_err(),
                "{bytes:?}"
            );
        }
    }
}
