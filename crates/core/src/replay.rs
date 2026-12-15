//! Verification and parsing of osu!stable replay payloads (`.osr` and raw LZMA streams).

use std::io::{Cursor, Write};

use thiserror::Error;

const MAX_DECOMPRESSED_REPLAY_BYTES: usize = 16 * 1024 * 1024; // 16 MiB zip-bomb cap

/// Expected metadata from the decrypted score submission payload used to cross-check `.osr` headers.
#[derive(Debug, Clone)]
pub struct ExpectedReplayMeta<'a> {
    pub beatmap_md5: &'a str,
    pub username: &'a str,
    pub mode: u8,
    pub score: i32,
    pub max_combo: u16,
    pub count_300: u16,
    pub count_100: u16,
    pub count_50: u16,
    pub count_geki: u16,
    pub count_katu: u16,
    pub count_miss: u16,
    pub mods: u32,
    pub passed: bool,
}

/// Verified replay payload ready to be persisted as raw LZMA frames.
#[derive(Debug, Clone)]
pub struct VerifiedReplay {
    pub raw_lzma_bytes: Vec<u8>,
    pub frame_count: usize,
    pub duration_ms: i64,
    pub had_osr_header: bool,
}

#[derive(Debug, Error)]
pub enum ReplayError {
    #[error("replay payload is empty")]
    Empty,
    #[error("malformed .osr header: {0}")]
    MalformedOsr(&'static str),
    #[error("replay header mismatch: {0}")]
    HeaderMismatch(&'static str),
    #[error("invalid or corrupted LZMA replay stream")]
    InvalidLzma,
    #[error("decompressed replay exceeded size limit")]
    DecompressedTooLarge,
    #[error("replay contains invalid UTF-8")]
    InvalidUtf8,
    #[error("malformed replay frame data")]
    MalformedFrames,
    #[error("replay contains too few gameplay frames")]
    InsufficientFrames,
}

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
    let (frame_count, duration_ms) = parse_and_validate_frames(text)?;

    if expected.passed && (frame_count < 5 || duration_ms <= 0) {
        return Err(ReplayError::InsufficientFrames);
    }

    Ok(VerifiedReplay {
        raw_lzma_bytes: lzma_bytes,
        frame_count,
        duration_ms,
        had_osr_header,
    })
}

fn parse_and_validate_frames(text: &str) -> Result<(usize, i64), ReplayError> {
    let mut frame_count = 0usize;
    let mut duration_ms = 0i64;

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
        let _keys = keys_s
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
        frame_count += 1;
        if dt > 0 {
            duration_ms = duration_ms.saturating_add(dt);
        }
    }

    Ok((frame_count, duration_ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    fn compress_frames(frames: &str) -> Vec<u8> {
        let mut out = Vec::new();
        lzma_rs::lzma_compress(&mut BufReader::new(frames.as_bytes()), &mut out).unwrap();
        out
    }

    fn write_osu_string(buf: &mut Vec<u8>, s: &str) {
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

    fn build_osr(md5: &str, player: &str, mods: u32, score: i32, combo: u16, lzma: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.push(0); // mode 0
        b.extend_from_slice(&20250101_i32.to_le_bytes());
        write_osu_string(&mut b, md5);
        write_osu_string(&mut b, player);
        write_osu_string(&mut b, "0123456789abcdef0123456789abcdef");
        b.extend_from_slice(&150_u16.to_le_bytes()); // 300
        b.extend_from_slice(&10_u16.to_le_bytes()); // 100
        b.extend_from_slice(&0_u16.to_le_bytes()); // 50
        b.extend_from_slice(&20_u16.to_le_bytes()); // geki
        b.extend_from_slice(&5_u16.to_le_bytes()); // katu
        b.extend_from_slice(&1_u16.to_le_bytes()); // miss
        b.extend_from_slice(&score.to_le_bytes());
        b.extend_from_slice(&combo.to_le_bytes());
        b.push(0); // perfect
        b.extend_from_slice(&mods.to_le_bytes());
        write_osu_string(&mut b, ""); // life_bar
        b.extend_from_slice(&0_i64.to_le_bytes()); // timestamp
        b.extend_from_slice(&(lzma.len() as i32).to_le_bytes());
        b.extend_from_slice(lzma);
        b.extend_from_slice(&0_i64.to_le_bytes());
        b
    }

    fn sample_meta() -> ExpectedReplayMeta<'static> {
        ExpectedReplayMeta {
            beatmap_md5: "233f55099932d0696a3ef192041bc30d",
            username: "SamplePlayer",
            mode: 0,
            score: 500_000,
            max_combo: 200,
            count_300: 150,
            count_100: 10,
            count_50: 0,
            count_geki: 20,
            count_katu: 5,
            count_miss: 1,
            mods: 24,
            passed: true,
        }
    }

    #[test]
    fn accepts_valid_raw_lzma_frames() {
        let frames = "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
        let lzma = compress_frames(frames);
        let res = verify_replay_payload(&lzma, &sample_meta()).unwrap();
        assert!(!res.had_osr_header);
        assert_eq!(res.frame_count, 5);
        assert_eq!(res.duration_ms, 164);
    }

    #[test]
    fn accepts_and_cross_checks_full_osr() {
        let frames = "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
        let lzma = compress_frames(frames);
        let osr = build_osr("233f55099932d0696a3ef192041bc30d", "SamplePlayer", 24, 500_000, 200, &lzma);
        let res = verify_replay_payload(&osr, &sample_meta()).unwrap();
        assert!(res.had_osr_header);
        assert_eq!(res.raw_lzma_bytes, lzma);

        // Mismatched beatmap MD5, player, or mods must be rejected
        let bad_md5 = build_osr("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "SamplePlayer", 24, 500_000, 200, &lzma);
        assert!(matches!(verify_replay_payload(&bad_md5, &sample_meta()), Err(ReplayError::HeaderMismatch("beatmap_md5"))));

        let bad_player = build_osr("233f55099932d0696a3ef192041bc30d", "Impostor", 24, 500_000, 200, &lzma);
        assert!(matches!(verify_replay_payload(&bad_player, &sample_meta()), Err(ReplayError::HeaderMismatch("player_name"))));

        let bad_mods = build_osr("233f55099932d0696a3ef192041bc30d", "SamplePlayer", 0, 500_000, 200, &lzma);
        assert!(matches!(verify_replay_payload(&bad_mods, &sample_meta()), Err(ReplayError::HeaderMismatch("mods"))));
    }

    #[test]
    fn rejects_fake_or_malformed_replay() {
        assert!(matches!(
            verify_replay_payload(b"this is fake 20-byte junk", &sample_meta()),
            Err(ReplayError::InvalidLzma)
        ));

        let bad_frames = compress_frames("not_a_valid_frame_format");
        assert!(matches!(
            verify_replay_payload(&bad_frames, &sample_meta()),
            Err(ReplayError::MalformedFrames)
        ));
    }
}
