//! Verification and parsing of osu!stable replay payloads (`.osr` and raw LZMA streams).

use std::io::{Cursor, Write};
use std::path::Path;

use rosu_pp::model::hit_object::HitObjectKind;
use rosu_pp::model::mode::GameMode;
use rosu_pp::Beatmap;
use thiserror::Error;

const MAX_DECOMPRESSED_REPLAY_BYTES: usize = 16 * 1024 * 1024; // 16 MiB zip-bomb cap
const MOD_HR: u32 = 1 << 4;
const MOD_RELAX: u32 = 1 << 7;
const MOD_AUTOPILOT: u32 = 1 << 13;
const CLICK_KEY_MASK: u32 = 0x0f; // M1 (1) | M2 (2) | K1 (4) | K2 (8)

/// Explicit classification of how thoroughly a submitted score's replay was verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayVerificationTier {
    /// Full `.osu` Beatmap cursor + click-edge + OD hit-window + achievable combo simulation passed.
    SimulatedVerified,
    /// `.osu` cursor + OD window reachability simulated (used for Relax where auto-click omits key presses).
    CursorSimulated,
    /// Structural LZMA / `.osr` header + frame syntax valid, without full hit-object simulation.
    StructuralOnly,
}

impl ReplayVerificationTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SimulatedVerified => "simulated_verified",
            Self::CursorSimulated => "cursor_simulated",
            Self::StructuralOnly => "structural_only",
        }
    }
}

/// A single decoded osu! replay input frame at beatmap audio timestamp `time_ms`.
#[derive(Debug, Clone, Copy)]
pub struct ReplayFrame {
    pub time_ms: i64,
    pub x: f32,
    pub y: f32,
    pub keys: u32,
}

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
    pub frames: Vec<ReplayFrame>,
}

/// Summary produced by simulating replay frames against the `.osu` beatmap.
#[derive(Debug, Clone)]
pub struct ReplaySimulationResult {
    pub tier: ReplayVerificationTier,
    pub simulated_300: usize,
    pub simulated_100: usize,
    pub simulated_50: usize,
    pub simulated_miss: usize,
    pub achievable_combo_upper: u32,
    pub simulated_accuracy: f64,
    pub total_objects: usize,
    pub note: &'static str,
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
    #[error("replay simulation failed: {0}")]
    SimulationMismatch(&'static str),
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

fn parse_and_validate_frames(text: &str) -> Result<(usize, i64, Vec<ReplayFrame>), ReplayError> {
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

fn interp_cursor(sorted_frames: &[ReplayFrame], target_ms: f64) -> (f32, f32) {
    let idx = sorted_frames.partition_point(|f| (f.time_ms as f64) < target_ms);
    if idx == 0 {
        return (sorted_frames[0].x, sorted_frames[0].y);
    }
    if idx >= sorted_frames.len() {
        let last = sorted_frames[sorted_frames.len() - 1];
        return (last.x, last.y);
    }
    let a = sorted_frames[idx - 1];
    let b = sorted_frames[idx];
    let dt = (b.time_ms - a.time_ms) as f64;
    if dt <= 0.0 {
        return (b.x, b.y);
    }
    let t = ((target_ms - a.time_ms as f64) / dt).clamp(0.0, 1.0) as f32;
    (a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

/// Evaluates decoded replay frames against the original `.osu` beatmap for `osu!standard`.
///
/// Limitations (explicitly tracked via [`ReplayVerificationTier`]):
/// - Slider tick/repeat tracking and exact ScoreV1 notelock ordering are approximated by slider head hit checks.
/// - Non-osu!standard modes (`taiko`/`catch`/`mania`) and `Autopilot` return `StructuralOnly`.
/// - `Relax` omits player click edges (`keys == 0`), so it verifies cursor reachability only (`CursorSimulated`).
pub fn simulate_replay_against_beatmap(
    verified: &VerifiedReplay,
    beatmap_path: &Path,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    let map = Beatmap::from_path(beatmap_path).map_err(|_| ReplayError::MalformedOsr("unreadable .osu beatmap"))?;
    let total_objects = map.hit_objects.len();

    if map.mode != GameMode::Osu
        || expected.mode != 0
        || (expected.mods & MOD_AUTOPILOT) != 0
        || total_objects == 0
        || verified.frames.is_empty()
    {
        return Ok(ReplaySimulationResult {
            tier: ReplayVerificationTier::StructuralOnly,
            simulated_300: 0,
            simulated_100: 0,
            simulated_50: 0,
            simulated_miss: 0,
            achievable_combo_upper: beatmap_max_combo,
            simulated_accuracy: 0.0,
            total_objects,
            note: "simulation skipped for non-standard mode, autopilot, or empty object list",
        });
    }

    let attrs = map.attributes().mods(expected.mods).build();
    let cs = f64::from(attrs.cs());
    // Unstacked base circle radius plus modest stack-offset tolerance (stack leniency shifts stacked notes).
    let effective_radius = (54.4 - 4.48 * cs).max(8.0) + 8.0;
    let clock_rate = attrs.clock_rate().max(0.1);
    let hw = attrs.hit_windows();
    let w300 = hw.od_great.unwrap_or(50.0) * clock_rate;
    let w100 = hw.od_ok.unwrap_or(100.0) * clock_rate;
    let w50 = hw.od_meh.unwrap_or(150.0) * clock_rate;

    let is_hr = (expected.mods & MOD_HR) != 0;
    let is_relax = (expected.mods & MOD_RELAX) != 0;

    let mut frames = verified.frames.clone();
    frames.sort_by_key(|f| f.time_ms);

    let mut sim_300 = 0usize;
    let mut sim_100 = 0usize;
    let mut sim_50 = 0usize;
    let mut sim_slider_or_spin = 0usize;
    let mut sim_miss = 0usize;
    let mut cur_streak = 0usize;
    let mut max_streak = 0usize;

    if !is_relax {
        #[derive(Clone, Copy)]
        struct ClickEvent {
            time_ms: f64,
            x: f32,
            y: f32,
            used: bool,
        }

        let mut clicks: Vec<ClickEvent> = Vec::new();
        let mut prev_mask = 0u32;
        for f in &frames {
            let cur_mask = f.keys & CLICK_KEY_MASK;
            if (!prev_mask & cur_mask) != 0 {
                clicks.push(ClickEvent {
                    time_ms: f.time_ms as f64,
                    x: f.x,
                    y: f.y,
                    used: false,
                });
            }
            prev_mask = cur_mask;
        }

        if expected.passed && total_objects >= 10 && clicks.is_empty() {
            return Err(ReplayError::SimulationMismatch(
                "no key press edges recorded in non-relax replay",
            ));
        }

        let mut search_from = 0usize;
        let last_frame_ms = frames[frames.len() - 1].time_ms as f64;

        for obj in &map.hit_objects {
            let obj_x = f64::from(obj.pos.x);
            let obj_y = if is_hr {
                384.0 - f64::from(obj.pos.y)
            } else {
                f64::from(obj.pos.y)
            };

            if let HitObjectKind::Spinner(sp) = obj.kind {
                if last_frame_ms >= obj.start_time + (sp.duration * 0.5) {
                    sim_slider_or_spin += 1;
                    cur_streak += 1;
                    max_streak = max_streak.max(cur_streak);
                } else {
                    sim_miss += 1;
                    cur_streak = 0;
                }
                continue;
            }

            let min_t = obj.start_time - w50;
            let max_t = obj.start_time + w50;
            while search_from < clicks.len() && clicks[search_from].time_ms < min_t {
                search_from += 1;
            }

            let mut matched_idx = None;
            for (idx, c) in clicks.iter().enumerate().skip(search_from) {
                if c.time_ms > max_t {
                    break;
                }
                if c.used {
                    continue;
                }
                let dist = (f64::from(c.x) - obj_x).hypot(f64::from(c.y) - obj_y);
                if dist <= effective_radius {
                    matched_idx = Some(idx);
                    break;
                }
            }

            if let Some(idx) = matched_idx {
                clicks[idx].used = true;
                let adt = (clicks[idx].time_ms - obj.start_time).abs();
                match obj.kind {
                    HitObjectKind::Circle => {
                        if adt <= w300 {
                            sim_300 += 1;
                        } else if adt <= w100 {
                            sim_100 += 1;
                        } else {
                            sim_50 += 1;
                        }
                    }
                    _ => {
                        sim_slider_or_spin += 1;
                    }
                }
                cur_streak += 1;
                max_streak = max_streak.max(cur_streak);
            } else {
                sim_miss += 1;
                cur_streak = 0;
            }
        }
    } else {
        // Relax mode: auto-click executes on earliest cursor overlap near object time.
        let last_frame_ms = frames[frames.len() - 1].time_ms as f64;
        for obj in &map.hit_objects {
            let obj_x = f64::from(obj.pos.x);
            let obj_y = if is_hr {
                384.0 - f64::from(obj.pos.y)
            } else {
                f64::from(obj.pos.y)
            };

            if let HitObjectKind::Spinner(sp) = obj.kind {
                if last_frame_ms >= obj.start_time + (sp.duration * 0.5) {
                    sim_slider_or_spin += 1;
                    cur_streak += 1;
                    max_streak = max_streak.max(cur_streak);
                } else {
                    sim_miss += 1;
                    cur_streak = 0;
                }
                continue;
            }

            let min_t = obj.start_time - w50;
            let max_t = obj.start_time + w50;
            let lo = frames.partition_point(|f| (f.time_ms as f64) < min_t);
            let hi = frames.partition_point(|f| (f.time_ms as f64) <= max_t);

            let mut best_dt: Option<f64> = None;
            let (ix, iy) = interp_cursor(&frames, obj.start_time);
            if (f64::from(ix) - obj_x).hypot(f64::from(iy) - obj_y) <= effective_radius {
                best_dt = Some(0.0);
            } else {
                for f in &frames[lo..hi] {
                    let dist = (f64::from(f.x) - obj_x).hypot(f64::from(f.y) - obj_y);
                    if dist <= effective_radius {
                        let adt = (f.time_ms as f64 - obj.start_time).abs();
                        best_dt = Some(best_dt.map_or(adt, |cur| cur.min(adt)));
                    }
                }
            }

            if let Some(adt) = best_dt {
                match obj.kind {
                    HitObjectKind::Circle => {
                        if adt <= w300 {
                            sim_300 += 1;
                        } else if adt <= w100 {
                            sim_100 += 1;
                        } else {
                            sim_50 += 1;
                        }
                    }
                    _ => {
                        sim_slider_or_spin += 1;
                    }
                }
                cur_streak += 1;
                max_streak = max_streak.max(cur_streak);
            } else {
                sim_miss += 1;
                cur_streak = 0;
            }
        }
    }

    let hit_slack = (total_objects / 25).max(1);
    let slider_combo_slack = beatmap_max_combo.saturating_sub(total_objects as u32);
    let achievable_combo_upper = (max_streak as u32)
        .saturating_add(slider_combo_slack)
        .saturating_add(hit_slack as u32);

    let sim_hits_upper = sim_300 + sim_100 + sim_50 + sim_slider_or_spin + hit_slack;
    let max_possible_300 = (sim_300 + sim_slider_or_spin + hit_slack).min(total_objects);
    let upper_100 = sim_100.min(total_objects.saturating_sub(max_possible_300));
    let upper_50 = sim_50.min(total_objects.saturating_sub(max_possible_300 + upper_100));
    let simulated_accuracy = if total_objects > 0 {
        ((300 * max_possible_300 + 100 * upper_100 + 50 * upper_50) as f64
            / (300.0 * total_objects as f64))
            * 100.0
    } else {
        100.0
    };

    if expected.passed {
        let claimed_hits =
            expected.count_300 as usize + expected.count_100 as usize + expected.count_50 as usize;
        if claimed_hits > sim_hits_upper {
            return Err(ReplayError::SimulationMismatch(
                "claimed hits exceed simulated beatmap hits",
            ));
        }

        if (expected.max_combo as u32) > achievable_combo_upper {
            return Err(ReplayError::SimulationMismatch(
                "claimed max_combo exceeds simulated achievable combo",
            ));
        }

        let claimed_total = claimed_hits + expected.count_miss as usize;
        if claimed_total > 0 {
            let claimed_acc = ((300 * expected.count_300 as usize
                + 100 * expected.count_100 as usize
                + 50 * expected.count_50 as usize) as f64
                / (300.0 * claimed_total as f64))
                * 100.0;
            if claimed_acc > simulated_accuracy + 8.0 {
                return Err(ReplayError::SimulationMismatch(
                    "claimed accuracy exceeds simulated hit windows",
                ));
            }
        }
    }

    let tier = if is_relax {
        ReplayVerificationTier::CursorSimulated
    } else {
        ReplayVerificationTier::SimulatedVerified
    };

    Ok(ReplaySimulationResult {
        tier,
        simulated_300: sim_300 + sim_slider_or_spin,
        simulated_100: sim_100,
        simulated_50: sim_50,
        simulated_miss: sim_miss,
        achievable_combo_upper,
        simulated_accuracy,
        total_objects,
        note: if is_relax {
            "relax cursor reachability verified against .osu"
        } else {
            "cursor position, key click edges, OD hit windows, and achievable combo verified against .osu"
        },
    })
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

    fn write_sample_osu_map(path: &std::path::Path) {
        let osu = "osu file format v14\n\n\
[General]\nMode: 0\n\n\
[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
[TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
[HitObjects]\n\
100,100,1000,1,0,0:0:0:0:\n\
200,100,1500,1,0,0:0:0:0:\n\
300,100,2000,1,0,0:0:0:0:\n\
400,100,2500,1,0,0:0:0:0:\n\
100,200,3000,1,0,0:0:0:0:\n\
200,200,3500,1,0,0:0:0:0:\n\
300,200,4000,1,0,0:0:0:0:\n\
400,200,4500,1,0,0:0:0:0:\n\
100,300,5000,1,0,0:0:0:0:\n\
200,300,5500,1,0,0:0:0:0:\n";
        std::fs::write(path, osu).unwrap();
    }

    fn build_valid_10_circle_frames() -> String {
        // Intro negative skip frame followed by exact cursor + click edges on all 10 circles.
        "0|256|192|0,-100|256|192|0,\
         1100|100|100|1,50|100|100|0,\
         450|200|100|2,50|200|100|0,\
         450|300|100|1,50|300|100|0,\
         450|400|100|2,50|400|100|0,\
         450|100|200|1,50|100|200|0,\
         450|200|200|2,50|200|200|0,\
         450|300|200|1,50|300|200|0,\
         450|400|200|2,50|400|200|0,\
         450|100|300|1,50|100|300|0,\
         450|200|300|2,50|200|300|0,\
         -12345|0|0|123"
            .to_string()
    }

    #[test]
    fn simulates_genuine_and_rejects_spoofed_replays_against_osu() {
        let tmp_osu = std::env::temp_dir().join("osu_sim_test_10obj.osu");
        write_sample_osu_map(&tmp_osu);

        let lzma = compress_frames(&build_valid_10_circle_frames());
        let expected_fc = ExpectedReplayMeta {
            beatmap_md5: "00112233445566778899aabbccddeeff",
            username: "SamplePlayer",
            mode: 0,
            score: 120_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_geki: 2,
            count_katu: 0,
            count_miss: 0,
            mods: 0,
            passed: true,
        };
        let verified = verify_replay_payload(&lzma, &expected_fc).unwrap();
        let sim = simulate_replay_against_beatmap(&verified, &tmp_osu, &expected_fc, 10).unwrap();
        assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);
        assert_eq!(sim.simulated_300, 10);
        assert_eq!(sim.simulated_miss, 0);

        // Relax mode classifies as CursorSimulated (not full SimulatedVerified).
        let relax_frames = build_valid_10_circle_frames().replace("|1,", "|0,").replace("|2,", "|0,");
        let relax_lzma = compress_frames(&relax_frames);
        let mut relax_meta = expected_fc.clone();
        relax_meta.mods = MOD_RELAX;
        let v_relax = verify_replay_payload(&relax_lzma, &relax_meta).unwrap();
        let sim_relax = simulate_replay_against_beatmap(&v_relax, &tmp_osu, &relax_meta, 10).unwrap();
        assert_eq!(sim_relax.tier, ReplayVerificationTier::CursorSimulated);

        // Normal play with zero click edges must be rejected!
        let err_noclick = simulate_replay_against_beatmap(&v_relax, &tmp_osu, &expected_fc, 10);
        assert!(matches!(err_noclick, Err(ReplayError::SimulationMismatch(_))));

        // Replay whose cursor stays far away from circles must reject claimed FC!
        let wrong_cursor = compress_frames(
            "1000|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,-12345|0|0|1",
        );
        let v_wrong = verify_replay_payload(&wrong_cursor, &expected_fc).unwrap();
        let err_wrong = simulate_replay_against_beatmap(&v_wrong, &tmp_osu, &expected_fc, 10);
        assert!(matches!(err_wrong, Err(ReplayError::SimulationMismatch(_))));

        let _ = std::fs::remove_file(&tmp_osu);
    }
}
