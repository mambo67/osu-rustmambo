use bytes::{BufMut, BytesMut};

use crate::packets::ServerPacketId;

/// Builder for Bancho little-endian binary packet streams.
#[derive(Debug, Default, Clone)]
pub struct PacketWriter {
    buf: BytesMut,
}

impl PacketWriter {
    /// Creates an empty packet writer.
    pub fn new() -> Self {
        Self {
            buf: BytesMut::with_capacity(256),
        }
    }

    /// Appends a framed Bancho packet (`id: u16`, `compression: u8 = 0`, `len: u32`, `payload`).
    pub fn write_packet(&mut self, id: ServerPacketId, payload: &[u8]) {
        self.buf.put_u16_le(id as u16);
        self.buf.put_u8(0);
        self.buf.put_u32_le(payload.len() as u32);
        self.buf.put_slice(payload);
    }

    /// Consumes the writer and returns the raw serialized packet bytes.
    pub fn finish(self) -> Vec<u8> {
        self.buf.to_vec()
    }

    /// Writes an unsigned 8-bit integer to an internal scratch buffer.
    pub fn put_u8(buf: &mut BytesMut, v: u8) {
        buf.put_u8(v);
    }

    /// Writes a signed 32-bit little-endian integer.
    pub fn put_i32(buf: &mut BytesMut, v: i32) {
        buf.put_i32_le(v);
    }

    /// Writes an unsigned 32-bit little-endian integer.
    pub fn put_u32(buf: &mut BytesMut, v: u32) {
        buf.put_u32_le(v);
    }

    /// Writes a signed 16-bit little-endian integer.
    pub fn put_i16(buf: &mut BytesMut, v: i16) {
        buf.put_i16_le(v);
    }

    /// Writes an unsigned 16-bit little-endian integer.
    pub fn put_u16(buf: &mut BytesMut, v: u16) {
        buf.put_u16_le(v);
    }

    /// Writes a signed 64-bit little-endian integer.
    pub fn put_i64(buf: &mut BytesMut, v: i64) {
        buf.put_i64_le(v);
    }

    /// Writes a 32-bit little-endian float.
    pub fn put_f32(buf: &mut BytesMut, v: f32) {
        buf.put_f32_le(v);
    }

    /// Writes an unsigned LEB128 integer.
    pub fn put_uleb128(buf: &mut BytesMut, mut value: usize) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            buf.put_u8(byte);
            if value == 0 {
                break;
            }
        }
    }

    /// Writes a Bancho string (`0x00` if empty, or `0x0b` + ULEB128 + UTF-8 bytes).
    pub fn put_string(buf: &mut BytesMut, s: &str) {
        if s.is_empty() {
            buf.put_u8(0x00);
        } else {
            buf.put_u8(0x0b);
            Self::put_uleb128(buf, s.len());
            buf.put_slice(s.as_bytes());
        }
    }

    /// Writes a `u16`-prefixed `i32` array.
    pub fn put_i32_list(buf: &mut BytesMut, values: &[i32]) {
        buf.put_u16_le(values.len() as u16);
        for &v in values {
            buf.put_i32_le(v);
        }
    }
}
