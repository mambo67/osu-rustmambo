use bytes::Buf;

use crate::ProtocolError;

/// Cursor-based reader for Bancho little-endian binary payloads.
pub struct PacketReader<'a> {
    buf: &'a [u8],
}

impl<'a> PacketReader<'a> {
    /// Creates a new reader over a raw byte slice.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    /// Returns the number of unread bytes remaining.
    pub fn remaining(&self) -> usize {
        self.buf.len()
    }

    /// Reads an unsigned 8-bit integer.
    pub fn read_u8(&mut self) -> Result<u8, ProtocolError> {
        if self.buf.remaining() < 1 {
            return Err(ProtocolError::UnexpectedEof("u8"));
        }
        Ok(self.buf.get_u8())
    }

    /// Reads an unsigned 16-bit little-endian integer.
    pub fn read_u16(&mut self) -> Result<u16, ProtocolError> {
        if self.buf.remaining() < 2 {
            return Err(ProtocolError::UnexpectedEof("u16"));
        }
        Ok(self.buf.get_u16_le())
    }

    /// Reads a signed 16-bit little-endian integer.
    pub fn read_i16(&mut self) -> Result<i16, ProtocolError> {
        if self.buf.remaining() < 2 {
            return Err(ProtocolError::UnexpectedEof("i16"));
        }
        Ok(self.buf.get_i16_le())
    }

    /// Reads a signed 32-bit little-endian integer.
    pub fn read_i32(&mut self) -> Result<i32, ProtocolError> {
        if self.buf.remaining() < 4 {
            return Err(ProtocolError::UnexpectedEof("i32"));
        }
        Ok(self.buf.get_i32_le())
    }

    /// Reads an unsigned 32-bit little-endian integer.
    pub fn read_u32(&mut self) -> Result<u32, ProtocolError> {
        if self.buf.remaining() < 4 {
            return Err(ProtocolError::UnexpectedEof("u32"));
        }
        Ok(self.buf.get_u32_le())
    }

    /// Reads `len` raw bytes as an owned `Vec<u8>`.
    pub fn read_bytes(&mut self, len: usize) -> Result<Vec<u8>, ProtocolError> {
        if self.buf.remaining() < len {
            return Err(ProtocolError::UnexpectedEof("bytes"));
        }
        let slice = &self.buf[..len];
        self.buf.advance(len);
        Ok(slice.to_vec())
    }

    /// Reads an unsigned LEB128 variable-length integer.
    pub fn read_uleb128(&mut self) -> Result<usize, ProtocolError> {
        let mut result: usize = 0;
        let mut shift: u32 = 0;

        loop {
            let byte = self.read_u8()?;
            let low = (byte & 0x7f) as usize;
            result |= low.checked_shl(shift).ok_or(ProtocolError::UlebOverflow)?;

            if (byte & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= usize::BITS {
                return Err(ProtocolError::UlebOverflow);
            }
        }
    }

    /// Reads a Bancho length-prefixed UTF-8 string (`0x00` empty, `0x0b` + ULEB128 + UTF-8).
    pub fn read_string(&mut self) -> Result<String, ProtocolError> {
        let tag = self.read_u8()?;
        match tag {
            0x00 => Ok(String::new()),
            0x0b => {
                let len = self.read_uleb128()?;
                if len > crate::MAX_STRING_BYTES {
                    return Err(ProtocolError::StringTooLong);
                }
                let bytes = self.read_bytes(len)?;
                Ok(String::from_utf8(bytes)?)
            }
            other => Err(ProtocolError::InvalidStringTag(other)),
        }
    }

    /// Reads a Bancho `i32` list prefixed with a `u16` element count.
    pub fn read_i32_list(&mut self) -> Result<Vec<i32>, ProtocolError> {
        let count = self.read_u16()? as usize;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(self.read_i32()?);
        }
        Ok(items)
    }
}
