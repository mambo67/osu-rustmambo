#[allow(unused_imports)]
use std::borrow::Cow;
use std::io::{Cursor, Write};

use super::{
    ExpectedReplayMeta, ReplayError, ReplayFrame, VerifiedReplay, MAX_DECOMPRESSED_REPLAY_BYTES,
};

struct LimitedWriter {
    buf: Vec<u8>,
    limit: usize,
}

impl LimitedWriter {
    fn new(limit: usize) -> Self {
        Self {
            buf: Vec::new(),
            limit,
        }
    }
}

impl Write for LimitedWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len() + data.len() > self.limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::FileTooLarge,
                "decompressed replay exceeded size limit",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct OsrCursor<'a> {
    buf: &'a [u8],
}

impl<'a> OsrCursor<'a> {
    fn read_u8(&mut self) -> Result<u8, ReplayError> {
        let (&first, rest) = self
            .buf
            .split_first()
            .ok_or(ReplayError::MalformedOsr("unexpected eof (u8)"))?;
        self.buf = rest;
        Ok(first)
    }

    fn read_u16(&mut self) -> Result<u16, ReplayError> {
        if self.buf.len() < 2 {
            return Err(ReplayError::MalformedOsr("unexpected eof (u16)"));
        }
        let (head, rest) = self.buf.split_at(2);
        self.buf = rest;
        Ok(u16::from_le_bytes([head[0], head[1]]))
    }

    fn read_i32(&mut self) -> Result<i32, ReplayError> {
        if self.buf.len() < 4 {
            return Err(ReplayError::MalformedOsr("unexpected eof (i32)"));
        }
        let (head, rest) = self.buf.split_at(4);
        self.buf = rest;
        Ok(i32::from_le_bytes([head[0], head[1], head[2], head[3]]))
    }

    fn read_u32(&mut self) -> Result<u32, ReplayError> {
        if self.buf.len() < 4 {
            return Err(ReplayError::MalformedOsr("unexpected eof (u32)"));
        }
        let (head, rest) = self.buf.split_at(4);
        self.buf = rest;
        Ok(u32::from_le_bytes([head[0], head[1], head[2], head[3]]))
    }

    fn read_i64(&mut self) -> Result<i64, ReplayError> {
        if self.buf.len() < 8 {
            return Err(ReplayError::MalformedOsr("unexpected eof (i64)"));
        }
        let (head, rest) = self.buf.split_at(8);
        self.buf = rest;
        Ok(i64::from_le_bytes([
            head[0], head[1], head[2], head[3], head[4], head[5], head[6], head[7],
        ]))
    }

    fn read_uleb128(&mut self) -> Result<usize, ReplayError> {
        let mut res = 0usize;
        let mut shift = 0u32;
        loop {
            let b = self.read_u8()?;
            res |= ((b & 0x7f) as usize)
                .checked_shl(shift)
                .ok_or(ReplayError::MalformedOsr("uleb128 overflow"))?;
            if (b & 0x80) == 0 {
                return Ok(res);
            }
            shift += 7;
            if shift >= usize::BITS {
                return Err(ReplayError::MalformedOsr("uleb128 overflow"));
            }
        }
    }

    fn read_osu_string(&mut self) -> Result<String, ReplayError> {
        match self.read_u8()? {
            0x00 => Ok(String::new()),
            0x0b => {
                let len = self.read_uleb128()?;
                if len > self.buf.len() {
                    return Err(ReplayError::MalformedOsr("string length exceeds buffer"));
                }
                let (head, rest) = self.buf.split_at(len);
                self.buf = rest;
                String::from_utf8(head.to_vec())
                    .map_err(|_| ReplayError::MalformedOsr("invalid utf8 string"))
            }
            _ => Err(ReplayError::MalformedOsr("invalid string tag")),
        }
    }
}

fn looks_like_osr_header(raw: &[u8]) -> bool {
    // `.osr` starts with mode (0..=3), version (i32 LE, e.g. 20070000..=20999999),
    // then `0x0b` + ULEB128(32) for the 32-char beatmap MD5.
    if raw.len() < 40 {
        return false;
    }
    let mode = raw[0];
    let version = i32::from_le_bytes([raw[1], raw[2], raw[3], raw[4]]);
    mode <= 3 && (20_070_000..=21_000_000).contains(&version) && raw[5] == 0x0b && raw[6] == 32
}

/// Validates either a full `.osr` replay file or a raw osu!stable LZMA replay stream,
/// verifying LZMA decompression, replay frame syntax, and `.osr` header consistency.
pub fn verify_replay_payload(
    raw_bytes: &[u8],
    expected: &ExpectedReplayMeta<'_>,
) -> Result<VerifiedReplay, ReplayError> {
    if raw_bytes.is_empty() {
        return Err(ReplayError::Empty);
    }

    let (lzma_bytes, had_osr_header) = if looks_like_osr_header(raw_bytes) {
        let mut c = OsrCursor { buf: raw_bytes };
        let mode = c.read_u8()?;
        let _version = c.read_i32()?;
        let beatmap_md5 = c.read_osu_string()?;
        let player_name = c.read_osu_string()?;
        let _replay_md5 = c.read_osu_string()?;
        let c300 = c.read_u16()?;
        let c100 = c.read_u16()?;
        let c50 = c.read_u16()?;
        let cgeki = c.read_u16()?;
        let ckatu = c.read_u16()?;
        let cmiss = c.read_u16()?;
        let score = c.read_i32()?;
        let max_combo = c.read_u16()?;
        let _perfect = c.read_u8()?;
        let mods = c.read_u32()?;
        let _life_bar = c.read_osu_string()?;
        let _timestamp = c.read_i64()?;
        let lzma_len = c.read_i32()?;
        if lzma_len <= 0 || (lzma_len as usize) > c.buf.len() {
            return Err(ReplayError::MalformedOsr("invalid lzma payload length"));
        }

        if mode != expected.mode {
            return Err(ReplayError::HeaderMismatch("mode"));
        }
        if !beatmap_md5.eq_ignore_ascii_case(expected.beatmap_md5) {
            return Err(ReplayError::HeaderMismatch("beatmap_md5"));
        }
        if !player_name.eq_ignore_ascii_case(expected.username) {
            return Err(ReplayError::HeaderMismatch("player_name"));
        }
        if score != expected.score || max_combo != expected.max_combo {
            return Err(ReplayError::HeaderMismatch("score or max_combo"));
        }
        if (c300, c100, c50, cgeki, ckatu, cmiss)
            != (
                expected.count_300,
                expected.count_100,
                expected.count_50,
                expected.count_geki,
                expected.count_katu,
                expected.count_miss,
            )
        {
            return Err(ReplayError::HeaderMismatch("hit counts"));
        }
        if mods != expected.mods {
            return Err(ReplayError::HeaderMismatch("mods"));
        }

        (c.buf[..lzma_len as usize].to_vec(), true)
    } else {
        (raw_bytes.to_vec(), false)
    };

    let mut reader = Cursor::new(&lzma_bytes);
    let mut writer = LimitedWriter::new(MAX_DECOMPRESSED_REPLAY_BYTES);
    if let Err(e) = lzma_rs::lzma_decompress(&mut reader, &mut writer) {
        let msg = e.to_string();
        if msg.contains("size limit") {
            return Err(ReplayError::DecompressedTooLarge);
        }
        return Err(ReplayError::InvalidLzma);
    }

    let text = std::str::from_utf8(&writer.buf).map_err(|_| ReplayError::InvalidUtf8)?;
    let (frame_count, duration_ms, frames) = parse_and_validate_frames(text)?;

    if expected.passed && (frame_count < 5 || duration_ms <= 0) {
        return Err(ReplayError::InsufficientFrames);
    }

    Ok(VerifiedReplay {
        raw_lzma_bytes: lzma_bytes,
        frame_count,
        duration_ms,
        had_osr_header,
        frames,
    })
}

pub(super) fn parse_and_validate_frames(
    text: &str,
) -> Result<(usize, i64, Vec<ReplayFrame>), ReplayError> {
    let mut frame_count = 0usize;
    let mut duration_ms = 0i64;
    let mut cur_time_ms = 0i64;
    let mut frames = Vec::new();

    for token in text.split(',').filter(|s| !s.trim().is_empty()) {
        let mut fields = token.split('|');
        let (Some(dt_s), Some(x_s), Some(y_s), Some(keys_s), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err(ReplayError::MalformedFrames);
        };

        let dt = dt_s
            .trim()
            .parse::<i64>()
            .map_err(|_| ReplayError::MalformedFrames)?;
        let x = x_s
            .trim()
            .parse::<f32>()
            .map_err(|_| ReplayError::MalformedFrames)?;
        let y = y_s
            .trim()
            .parse::<f32>()
            .map_err(|_| ReplayError::MalformedFrames)?;
        let keys = keys_s
            .trim()
            .parse::<i64>()
            .map_err(|_| ReplayError::MalformedFrames)?;

        if !x.is_finite() || !y.is_finite() {
            return Err(ReplayError::MalformedFrames);
        }

        // `-12345|0|0|<seed>` is osu!'s trailing RNG seed marker, not a gameplay frame.
        if dt == -12345 {
            continue;
        }
        if frame_count >= super::MAX_REPLAY_FRAMES {
            return Err(ReplayError::TooManyFrames);
        }
        cur_time_ms = cur_time_ms.saturating_add(dt);
        frame_count += 1;
        if dt > 0 {
            duration_ms = duration_ms.saturating_add(dt);
        }
        frames.push(ReplayFrame {
            time_ms: cur_time_ms,
            x,
            y,
            keys: keys.max(0) as u32,
        });
    }

    Ok((frame_count, duration_ms, frames))
}

/// Wraps raw LZMA replay frames with a standard osu!stable `.osr` binary header when needed.
pub fn encode_osr_file(meta: &crate::models::ReplayScoreMetadata, raw_or_osr: &[u8]) -> Vec<u8> {
    if looks_like_osr_header(raw_or_osr) {
        return raw_or_osr.to_vec();
    }

    let mut out = Vec::with_capacity(raw_or_osr.len() + 128);
    out.push((meta.mode.clamp(0, 3)) as u8);
    out.extend_from_slice(&20250101_i32.to_le_bytes());
    write_osu_string(&mut out, &meta.beatmap_md5);
    write_osu_string(&mut out, &meta.username);
    let replay_hash = format!("{:x}", md5::compute(raw_or_osr));
    write_osu_string(&mut out, &replay_hash);
    out.extend_from_slice(&(meta.count_300.clamp(0, u16::MAX as i64) as u16).to_le_bytes());
    out.extend_from_slice(&(meta.count_100.clamp(0, u16::MAX as i64) as u16).to_le_bytes());
    out.extend_from_slice(&(meta.count_50.clamp(0, u16::MAX as i64) as u16).to_le_bytes());
    out.extend_from_slice(&(meta.count_geki.clamp(0, u16::MAX as i64) as u16).to_le_bytes());
    out.extend_from_slice(&(meta.count_katu.clamp(0, u16::MAX as i64) as u16).to_le_bytes());
    out.extend_from_slice(&(meta.count_miss.clamp(0, u16::MAX as i64) as u16).to_le_bytes());
    out.extend_from_slice(&(meta.score.clamp(0, i32::MAX as i64) as i32).to_le_bytes());
    out.extend_from_slice(&(meta.max_combo.clamp(0, u16::MAX as i64) as u16).to_le_bytes());
    out.push(if meta.perfect != 0 { 1 } else { 0 });
    out.extend_from_slice(&(meta.mods as u32).to_le_bytes());
    write_osu_string(&mut out, ""); // life_bar
                                    // Windows FileTime epoch baseline for replay compatibility
    out.extend_from_slice(&638_700_000_000_000_000_i64.to_le_bytes());
    out.extend_from_slice(&(raw_or_osr.len() as i32).to_le_bytes());
    out.extend_from_slice(raw_or_osr);
    out.extend_from_slice(&meta.id.to_le_bytes());
    out
}

pub(super) fn write_osu_string(buf: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        buf.push(0x00);
    } else {
        buf.push(0x0b);
        let mut len = s.len();
        loop {
            let mut byte = (len & 0x7f) as u8;
            len >>= 7;
            if len != 0 {
                byte |= 0x80;
            }
            buf.push(byte);
            if len == 0 {
                break;
            }
        }
        buf.extend_from_slice(s.as_bytes());
    }
}
