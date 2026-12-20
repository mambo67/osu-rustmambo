//! Verification and parsing of osu!stable replay payloads (`.osr` and raw LZMA streams).

use std::borrow::Cow;
use std::io::{Cursor, Write};
use std::path::Path;

use rosu_map::section::hit_objects::{
    Curve, CurveBuffers, PathControlPoint, SliderEvent, SliderEventType, SliderEventsIter,
};
use rosu_map::util::Pos;
use rosu_pp::model::control_point::{DifficultyPoint, TimingPoint};
use rosu_pp::model::hit_object::{HitObjectKind, Slider};
use rosu_pp::model::mode::GameMode;
use rosu_pp::Beatmap;
use thiserror::Error;

const MAX_DECOMPRESSED_REPLAY_BYTES: usize = 16 * 1024 * 1024; // 16 MiB zip-bomb cap
const MOD_NF: u32 = 1 << 0;
const MOD_EZ: u32 = 1 << 1;
const MOD_HD: u32 = 1 << 3;
const MOD_HR: u32 = 1 << 4;
const MOD_DT: u32 = 1 << 6;
const MOD_RELAX: u32 = 1 << 7;
const MOD_HT: u32 = 1 << 8;
const MOD_NC: u32 = 1 << 9;
const MOD_FL: u32 = 1 << 10;
const MOD_SO: u32 = 1 << 12;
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
    pub simulated_combo: u32,
    pub achievable_combo_upper: u32,
    pub simulated_accuracy: f64,
    pub simulated_score: i64,
    pub score_upper_bound: i64,
    pub circles_simulated: usize,
    pub sliders_simulated: usize,
    pub slider_ticks_hit: usize,
    pub slider_ticks_total: usize,
    pub slider_repeats_hit: usize,
    pub slider_repeats_total: usize,
    pub spinners_simulated: usize,
    pub total_objects: usize,
    pub note: &'static str,
    pub object_time_span_ms: Option<(i64, i64)>,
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

fn is_key_held_near(sorted_frames: &[ReplayFrame], target_ms: f64, window_ms: f64) -> bool {
    let lo = sorted_frames.partition_point(|f| (f.time_ms as f64) < target_ms - window_ms);
    let hi = sorted_frames.partition_point(|f| (f.time_ms as f64) <= target_ms + window_ms);
    if sorted_frames[lo..hi]
        .iter()
        .any(|f| (f.keys & CLICK_KEY_MASK) != 0)
    {
        return true;
    }
    if lo > 0 && (sorted_frames[lo - 1].keys & CLICK_KEY_MASK) != 0 {
        return true;
    }
    false
}

fn find_beat_len(points: &[TimingPoint], time_ms: f64) -> f64 {
    let idx = points.partition_point(|p| p.time <= time_ms);
    if idx == 0 {
        points
            .first()
            .map_or(TimingPoint::DEFAULT_BEAT_LEN, |p| p.beat_len)
    } else {
        points[idx - 1].beat_len
    }
}

fn find_slider_difficulty(points: &[DifficultyPoint], time_ms: f64) -> (f64, bool) {
    let idx = points.partition_point(|p| p.time <= time_ms);
    if idx == 0 {
        (
            DifficultyPoint::DEFAULT_SLIDER_VELOCITY,
            DifficultyPoint::DEFAULT_GENERATE_TICKS,
        )
    } else {
        let p = &points[idx - 1];
        (p.slider_velocity, p.generate_ticks)
    }
}

fn precision_adjusted_beat_len(slider_velocity: f64, beat_len: f64) -> f64 {
    let sv_as_beat_len = -100.0 / slider_velocity;
    let bpm_multiplier = if sv_as_beat_len < 0.0 {
        f64::from((-sv_as_beat_len) as f32).clamp(10.0, 10_000.0) / 100.0
    } else {
        1.0
    };
    beat_len * bpm_multiplier
}

fn mod_score_multiplier(mods: u32) -> f64 {
    if (mods & (MOD_RELAX | MOD_AUTOPILOT)) != 0 {
        return 0.0;
    }
    let mut mult = 1.0_f64;
    if (mods & MOD_NF) != 0 {
        mult *= 0.50;
    }
    if (mods & MOD_EZ) != 0 {
        mult *= 0.50;
    }
    if (mods & MOD_HT) != 0 {
        mult *= 0.30;
    }
    if (mods & MOD_HD) != 0 {
        mult *= 1.06;
    }
    if (mods & MOD_HR) != 0 {
        mult *= 1.06;
    }
    if (mods & (MOD_DT | MOD_NC)) != 0 {
        mult *= 1.12;
    }
    if (mods & MOD_FL) != 0 {
        mult *= 1.12;
    }
    if (mods & MOD_SO) != 0 {
        mult *= 0.90;
    }
    mult
}

fn map_difficulty_multiplier(map: &Beatmap) -> f64 {
    let drain_secs = if map.hit_objects.len() >= 2 {
        let first = map.hit_objects.first().map_or(0.0, |h| h.start_time);
        let last = map.hit_objects.last().map_or(0.0, |h| h.start_time);
        ((last - first) / 1000.0).max(1.0)
    } else {
        1.0
    };
    let obj_rate = ((map.hit_objects.len() as f64 / drain_secs) * 8.0).clamp(0.0, 16.0);
    let raw = (f64::from(map.hp) + f64::from(map.cs) + f64::from(map.od) + obj_rate) / 38.0 * 5.0;
    raw.round().clamp(1.0, 6.0)
}

#[derive(Clone, Copy)]
struct ClickEvent {
    time_ms: f64,
    x: f32,
    y: f32,
    used: bool,
}

fn eval_spinner(
    sorted_frames: &[ReplayFrame],
    start_ms: f64,
    duration_ms: f64,
    od: f64,
    is_relax: bool,
    is_spun_out: bool,
) -> (bool, usize) {
    if is_spun_out {
        return (true, ((duration_ms / 1000.0) * 5.0).floor() as usize);
    }
    let end_ms = start_ms + duration_ms;
    let lo = sorted_frames.partition_point(|f| (f.time_ms as f64) < start_ms);
    let hi = sorted_frames.partition_point(|f| (f.time_ms as f64) <= end_ms);
    let slice = &sorted_frames[lo..hi];
    if slice.len() < 2 {
        return (false, 0);
    }

    let mut angle_sum = 0.0_f64;
    let mut prev_angle: Option<f64> = None;
    for f in slice {
        let held = is_relax || (f.keys & CLICK_KEY_MASK) != 0;
        let dx = f64::from(f.x) - 256.0;
        let dy = f64::from(f.y) - 192.0;
        if !held || dx.hypot(dy) < 2.0 {
            prev_angle = None;
            continue;
        }
        let ang = dy.atan2(dx);
        if let Some(pa) = prev_angle {
            let mut delta = ang - pa;
            while delta > std::f64::consts::PI {
                delta -= 2.0 * std::f64::consts::PI;
            }
            while delta < -std::f64::consts::PI {
                delta += 2.0 * std::f64::consts::PI;
            }
            angle_sum += delta.abs();
        }
        prev_angle = Some(ang);
    }

    let rotations = angle_sum / (2.0 * std::f64::consts::PI);
    let rps_req = if od < 5.0 {
        3.0 + 2.0 * od / 5.0
    } else {
        5.0 + 2.5 * (od - 5.0) / 5.0
    };
    let needed = (duration_ms / 1000.0) * rps_req * 0.5;
    let cleared = duration_ms < 250.0 || rotations >= (needed * 0.6).max(0.5);
    let bonus_spins = rotations.saturating_sub_floor(needed);
    (cleared, bonus_spins)
}

trait SaturatingSubFloor {
    fn saturating_sub_floor(self, other: f64) -> usize;
}

impl SaturatingSubFloor for f64 {
    fn saturating_sub_floor(self, other: f64) -> usize {
        if self > other {
            (self - other).floor() as usize
        } else {
            0
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_slider(
    map: &Beatmap,
    obj_start_time: f64,
    obj_origin: Pos,
    slider: &Slider,
    is_hr: bool,
    is_relax: bool,
    effective_radius: f64,
    w50: f64,
    frames: &[ReplayFrame],
    clicks: &mut [ClickEvent],
    search_from: &mut usize,
    curve_bufs: &mut CurveBuffers,
    ticks_buf: &mut Vec<SliderEvent>,
) -> SliderSimOutcome {
    let mut points: Cow<'_, [PathControlPoint]> = Cow::Borrowed(slider.control_points.as_ref());
    if is_hr {
        points
            .to_mut()
            .iter_mut()
            .for_each(|pt| pt.pos = Pos::new(pt.pos.x, -pt.pos.y));
    }

    let curve = Curve::new(
        GameMode::Osu,
        points.as_ref(),
        slider.expected_dist,
        curve_bufs,
    );
    let beat_len = find_beat_len(&map.timing_points, obj_start_time);
    let (slider_velocity, generate_ticks) =
        find_slider_difficulty(&map.difficulty_points, obj_start_time);

    let span_count = slider.span_count() as f64;
    let velocity =
        100.0 * map.slider_multiplier / precision_adjusted_beat_len(slider_velocity, beat_len);
    let scoring_dist = velocity * beat_len;
    let span_duration = curve.dist() / velocity.max(0.001);
    let tick_dist_mult = if map.version < 8 {
        slider_velocity.recip()
    } else {
        1.0
    };
    let tick_dist = if generate_ticks {
        scoring_dist / map.slider_tick_rate.max(0.01) * tick_dist_mult
    } else {
        f64::INFINITY
    };

    ticks_buf.clear();
    let events: Vec<SliderEvent> = SliderEventsIter::new(
        obj_start_time,
        span_duration,
        velocity,
        tick_dist,
        curve.dist(),
        slider.span_count() as i32,
        ticks_buf,
    )
    .collect();

    let follow_radius = (effective_radius * 2.4).max(effective_radius + 16.0);
    let mut head_hit = false;
    let mut ticks_total = 0usize;
    let mut ticks_hit = 0usize;
    let mut repeats_total = 0usize;
    let mut repeats_hit = 0usize;
    let mut tail_hit = false;
    let mut parts_total = 0usize;
    let mut parts_hit = 0usize;
    let mut combo_breaks = 0usize;
    let mut combo_run = 0u32;
    let mut max_combo_inside = 0u32;
    let mut raw_slider_pts = 0i64;

    // 1. Slider Head
    let head_x = f64::from(obj_origin.x);
    let head_y = f64::from(obj_origin.y);
    parts_total += 1;
    if !is_relax {
        let min_t = obj_start_time - w50;
        let max_t = obj_start_time + w50;
        while *search_from < clicks.len() && clicks[*search_from].time_ms < min_t {
            *search_from += 1;
        }
        for c in clicks.iter_mut().skip(*search_from) {
            if c.time_ms > max_t {
                break;
            }
            if c.used {
                continue;
            }
            if (f64::from(c.x) - head_x).hypot(f64::from(c.y) - head_y) <= effective_radius {
                c.used = true;
                head_hit = true;
                break;
            }
        }
    } else {
        let (ix, iy) = interp_cursor(frames, obj_start_time);
        if (f64::from(ix) - head_x).hypot(f64::from(iy) - head_y) <= effective_radius {
            head_hit = true;
        } else {
            let lo = frames.partition_point(|f| (f.time_ms as f64) < obj_start_time - w50);
            let hi = frames.partition_point(|f| (f.time_ms as f64) <= obj_start_time + w50);
            head_hit = frames[lo..hi].iter().any(|f| {
                (f64::from(f.x) - head_x).hypot(f64::from(f.y) - head_y) <= effective_radius
            });
        }
    }

    if head_hit {
        parts_hit += 1;
        combo_run += 1;
        max_combo_inside = max_combo_inside.max(combo_run);
        raw_slider_pts += 30;
    } else {
        combo_breaks += 1;
        combo_run = 0;
    }

    // 2. Ticks, Repeats, and LastTick (slider tail check at end_time - 36ms)
    for ev in &events {
        match ev.kind {
            SliderEventType::Tick | SliderEventType::Repeat | SliderEventType::LastTick => {
                let rel = curve.position_at(ev.path_progress);
                let wx = f64::from(obj_origin.x + rel.x);
                let wy = f64::from(obj_origin.y + rel.y);
                let (cx, cy) = interp_cursor(frames, ev.time);
                let in_follow = (f64::from(cx) - wx).hypot(f64::from(cy) - wy) <= follow_radius;
                let key_ok = is_relax || is_key_held_near(frames, ev.time, 36.0);
                let hit = in_follow && key_ok;

                parts_total += 1;
                match ev.kind {
                    SliderEventType::Tick => ticks_total += 1,
                    SliderEventType::Repeat => repeats_total += 1,
                    SliderEventType::LastTick => {}
                    _ => {}
                }
                if hit {
                    parts_hit += 1;
                    combo_run += 1;
                    max_combo_inside = max_combo_inside.max(combo_run);
                    match ev.kind {
                        SliderEventType::Tick => {
                            ticks_hit += 1;
                            raw_slider_pts += 10;
                        }
                        SliderEventType::Repeat => {
                            repeats_hit += 1;
                            raw_slider_pts += 30;
                        }
                        SliderEventType::LastTick => {
                            tail_hit = true;
                            raw_slider_pts += 30;
                        }
                        _ => {}
                    }
                } else {
                    combo_breaks += 1;
                    combo_run = 0;
                }
            }
            SliderEventType::Head | SliderEventType::Tail => {}
        }
    }

    let judgment_value = if parts_hit == parts_total {
        300
    } else if parts_hit * 2 >= parts_total {
        100
    } else if parts_hit > 0 {
        50
    } else {
        0
    };

    let _ = (span_count, tail_hit);
    SliderSimOutcome {
        judgment_value,
        ticks_hit,
        ticks_total,
        repeats_hit,
        repeats_total,
        combo_added_end: combo_run,
        combo_breaks,
        max_combo_inside,
        parts_total,
        raw_slider_pts,
    }
}

struct SliderSimOutcome {
    judgment_value: i64,
    ticks_hit: usize,
    ticks_total: usize,
    repeats_hit: usize,
    repeats_total: usize,
    combo_added_end: u32,
    combo_breaks: usize,
    max_combo_inside: u32,
    parts_total: usize,
    raw_slider_pts: i64,
}

/// Evaluates decoded replay frames against the original `.osu` beatmap for `osu!standard`.
///
/// Limitations (explicitly tracked via [`ReplayVerificationTier`]):
/// - Stack offsets (`stack_leniency`), ScoreV1 notelock overlaps, and sub-frame spinner RPM precision
///   are approximated with conservative tolerances (`hit_slack`, `+8.0px` stack allowance).
/// - Non-osu!standard modes (`taiko`/`catch`/`mania`) and `Autopilot` return `StructuralOnly`.
///   A non-standard beatmap diff submitted under a different mode is rejected here
///   (raw LZMA frames carry no mode byte); osu!standard diffs may convert to any mode.
/// - `Relax` omits player click edges (`keys == 0`), so it verifies cursor & slider-follow reachability only (`CursorSimulated`).
pub fn simulate_replay_against_beatmap(
    verified: &VerifiedReplay,
    beatmap_path: &Path,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    let map = Beatmap::from_path(beatmap_path)
        .map_err(|_| ReplayError::MalformedOsr("unreadable .osu beatmap"))?;
    let total_objects = map.hit_objects.len();

    if map.mode != GameMode::Osu
        || expected.mode != 0
        || (expected.mods & MOD_AUTOPILOT) != 0
        || total_objects == 0
        || verified.frames.is_empty()
    {
        // A non-standard-mode beatmap diff can only legitimately be played in
        // its own mode. osu!standard diffs are the exception: they convert to
        // every other mode. Anything else is a cross-mode submission (raw
        // LZMA frames carry no mode byte to cross-check) and must not be
        // accepted even as structural_only history.
        let map_mode: u8 = match map.mode {
            GameMode::Osu => 0,
            GameMode::Taiko => 1,
            GameMode::Catch => 2,
            GameMode::Mania => 3,
        };
        if map_mode != 0 && map_mode != expected.mode {
            return Err(ReplayError::SimulationMismatch(
                "submitted mode does not match beatmap mode",
            ));
        }
        return Ok(ReplaySimulationResult {
            tier: ReplayVerificationTier::StructuralOnly,
            simulated_300: 0,
            simulated_100: 0,
            simulated_50: 0,
            simulated_miss: 0,
            simulated_combo: 0,
            achievable_combo_upper: beatmap_max_combo,
            simulated_accuracy: 0.0,
            simulated_score: 0,
            score_upper_bound: i64::MAX,
            circles_simulated: 0,
            sliders_simulated: 0,
            slider_ticks_hit: 0,
            slider_ticks_total: 0,
            slider_repeats_hit: 0,
            slider_repeats_total: 0,
            spinners_simulated: 0,
            total_objects,
            note: "simulation skipped for non-standard mode, autopilot, or empty object list",
            object_time_span_ms: None,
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
    let is_spun_out = (expected.mods & MOD_SO) != 0;

    let mut frames = verified.frames.clone();
    frames.sort_by_key(|f| f.time_ms);

    let mut clicks: Vec<ClickEvent> = Vec::new();
    if !is_relax {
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
    }

    let diff_mult = map_difficulty_multiplier(&map);
    let mod_mult = mod_score_multiplier(expected.mods);

    let mut sim_300 = 0usize;
    let mut sim_100 = 0usize;
    let mut sim_50 = 0usize;
    let mut sim_miss = 0usize;
    let mut cur_combo = 0u32;
    let mut max_combo = 0u32;
    let mut sim_score: i64 = 0;

    let mut circles_simulated = 0usize;
    let mut sliders_simulated = 0usize;
    let mut slider_ticks_hit = 0usize;
    let mut slider_ticks_total = 0usize;
    let mut slider_repeats_hit = 0usize;
    let mut slider_repeats_total = 0usize;
    let mut spinners_simulated = 0usize;

    let mut search_from = 0usize;
    let mut curve_bufs = CurveBuffers::default();
    let mut ticks_buf = Vec::new();

    for obj in &map.hit_objects {
        let obj_origin = Pos::new(obj.pos.x, if is_hr { 384.0 - obj.pos.y } else { obj.pos.y });

        match &obj.kind {
            HitObjectKind::Circle => {
                circles_simulated += 1;
                let obj_x = f64::from(obj_origin.x);
                let obj_y = f64::from(obj_origin.y);
                let hit_dt: Option<f64> = if !is_relax {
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
                        if (f64::from(c.x) - obj_x).hypot(f64::from(c.y) - obj_y)
                            <= effective_radius
                        {
                            matched_idx = Some(idx);
                            break;
                        }
                    }
                    matched_idx.map(|idx| {
                        clicks[idx].used = true;
                        (clicks[idx].time_ms - obj.start_time).abs()
                    })
                } else {
                    let (ix, iy) = interp_cursor(&frames, obj.start_time);
                    if (f64::from(ix) - obj_x).hypot(f64::from(iy) - obj_y) <= effective_radius {
                        Some(0.0)
                    } else {
                        let lo =
                            frames.partition_point(|f| (f.time_ms as f64) < obj.start_time - w50);
                        let hi =
                            frames.partition_point(|f| (f.time_ms as f64) <= obj.start_time + w50);
                        let mut best: Option<f64> = None;
                        for f in &frames[lo..hi] {
                            if (f64::from(f.x) - obj_x).hypot(f64::from(f.y) - obj_y)
                                <= effective_radius
                            {
                                let adt = (f.time_ms as f64 - obj.start_time).abs();
                                best = Some(best.map_or(adt, |c| c.min(adt)));
                            }
                        }
                        best
                    }
                };

                if let Some(adt) = hit_dt {
                    let val: i64 = if adt <= w300 {
                        sim_300 += 1;
                        300
                    } else if adt <= w100 {
                        sim_100 += 1;
                        100
                    } else {
                        sim_50 += 1;
                        50
                    };
                    let combo_mult = cur_combo as f64;
                    sim_score += val
                        + ((val as f64 * combo_mult * diff_mult * mod_mult) / 25.0).round() as i64;
                    cur_combo += 1;
                    max_combo = max_combo.max(cur_combo);
                } else {
                    sim_miss += 1;
                    cur_combo = 0;
                }
            }
            HitObjectKind::Slider(slider) => {
                sliders_simulated += 1;
                let s_out = eval_slider(
                    &map,
                    obj.start_time,
                    obj_origin,
                    slider,
                    is_hr,
                    is_relax,
                    effective_radius,
                    w50,
                    &frames,
                    &mut clicks,
                    &mut search_from,
                    &mut curve_bufs,
                    &mut ticks_buf,
                );
                slider_ticks_total += s_out.ticks_total;
                slider_ticks_hit += s_out.ticks_hit;
                slider_repeats_total += s_out.repeats_total;
                slider_repeats_hit += s_out.repeats_hit;

                sim_score += s_out.raw_slider_pts;
                if s_out.combo_breaks == 0 {
                    cur_combo += s_out.parts_total as u32;
                    max_combo = max_combo.max(cur_combo);
                } else {
                    max_combo = max_combo.max(cur_combo.max(s_out.max_combo_inside));
                    cur_combo = s_out.combo_added_end;
                }

                match s_out.judgment_value {
                    300 => sim_300 += 1,
                    100 => sim_100 += 1,
                    50 => sim_50 += 1,
                    _ => sim_miss += 1,
                }
                if s_out.judgment_value > 0 {
                    let combo_mult = cur_combo.saturating_sub(1) as f64;
                    sim_score += s_out.judgment_value
                        + ((s_out.judgment_value as f64 * combo_mult * diff_mult * mod_mult) / 25.0)
                            .round() as i64;
                }
            }
            HitObjectKind::Spinner(rosu_pp::model::hit_object::Spinner { duration })
            | HitObjectKind::Hold(rosu_pp::model::hit_object::HoldNote { duration }) => {
                spinners_simulated += 1;
                let (cleared, bonus_spins) = eval_spinner(
                    &frames,
                    obj.start_time,
                    *duration,
                    f64::from(attrs.od()),
                    is_relax,
                    is_spun_out,
                );
                if cleared {
                    sim_300 += 1;
                    let combo_mult = cur_combo as f64;
                    sim_score += 300
                        + ((300.0 * combo_mult * diff_mult * mod_mult) / 25.0).round() as i64
                        + (bonus_spins as i64 * 1100);
                    cur_combo += 1;
                    max_combo = max_combo.max(cur_combo);
                } else {
                    sim_miss += 1;
                    cur_combo = 0;
                }
            }
        }
    }

    let hit_slack = (total_objects / 25).max(1);
    let combo_slack = ((beatmap_max_combo as usize) / 25).max(2) as u32;
    let achievable_combo_upper = max_combo.saturating_add(combo_slack);

    let sim_hits_upper = sim_300 + sim_100 + sim_50 + hit_slack;
    let max_possible_300 = (sim_300 + hit_slack).min(total_objects);
    let upper_100 = sim_100.min(total_objects.saturating_sub(max_possible_300));
    let upper_50 = sim_50.min(total_objects.saturating_sub(max_possible_300 + upper_100));
    let simulated_accuracy = if total_objects > 0 {
        ((300 * max_possible_300 + 100 * upper_100 + 50 * upper_50) as f64
            / (300.0 * total_objects as f64))
            * 100.0
    } else {
        100.0
    };

    let exact_acc = if total_objects > 0 {
        ((300 * sim_300 + 100 * sim_100 + 50 * sim_50) as f64 / (300.0 * total_objects as f64))
            * 100.0
    } else {
        100.0
    };

    // Conservative ScoreV1 upper bound allowing difficulty/spinner/slider-tail slack.
    let score_upper_bound =
        ((sim_score as f64) * 1.65 + (spinners_simulated as f64 * 250_000.0) + 10_000.0) as i64;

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

        if i64::from(expected.score) > score_upper_bound {
            return Err(ReplayError::SimulationMismatch(
                "claimed score exceeds theoretical ScoreV1 upper bound",
            ));
        }
    }

    let tier = if is_relax {
        ReplayVerificationTier::CursorSimulated
    } else {
        ReplayVerificationTier::SimulatedVerified
    };

    Ok(ReplaySimulationResult {
        tier,
        simulated_300: sim_300,
        simulated_100: sim_100,
        simulated_50: sim_50,
        simulated_miss: sim_miss,
        simulated_combo: max_combo,
        achievable_combo_upper,
        simulated_accuracy: exact_acc,
        simulated_score: sim_score,
        score_upper_bound,
        circles_simulated,
        sliders_simulated,
        slider_ticks_hit,
        slider_ticks_total,
        slider_repeats_hit,
        slider_repeats_total,
        spinners_simulated,
        total_objects,
        object_time_span_ms: match (map.hit_objects.first(), map.hit_objects.last()) {
            (Some(f), Some(l)) => Some((f.start_time as i64, l.start_time as i64)),
            _ => None,
        },
        note: if is_relax {
            "relax cursor reachability and slider follow verified against .osu"
        } else {
            "circles, slider ticks/repeats, spinners, OD hit windows, combo, and ScoreV1 verified against .osu"
        },
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeuristicFlag {
    pub flag_type: &'static str,
    pub severity: &'static str,
    pub details: String,
}
pub fn evaluate_replay_heuristics(
    verified: &VerifiedReplay,
    mods: u32,
    mode: u8,
    passed: bool,
    span: Option<(i64, i64)>,
) -> Vec<HeuristicFlag> {
    let mut flags = Vec::new();
    let frames = &verified.frames;
    if frames.len() >= 80 {
        let rate = if mods & (64 | 512) != 0 {
            1.5
        } else if mods & 256 != 0 {
            0.75
        } else {
            1.0
        };
        let mut dts: Vec<f64> = frames
            .iter()
            .enumerate()
            .skip(2)
            .filter_map(|(i, f)| {
                let prev = frames[i - 1].time_ms;
                if f.time_ms == -12345 || prev == -12345 {
                    None
                } else {
                    let dt = f.time_ms - prev;
                    if dt > 0 {
                        Some(dt as f64 / rate)
                    } else {
                        None
                    }
                }
            })
            .collect();
        if dts.len() >= 60 {
            dts.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let med = dts[dts.len() / 2];
            if med < 2.0 {
                flags.push(HeuristicFlag {
                    flag_type: "timewarp_cadence",
                    severity: "high",
                    details: format!("median frame dt {med:.2}ms over {} frames", dts.len()),
                });
            }
        }
    }
    if passed && mode == 0 {
        if let Some((first, last)) = span {
            if last > first + 3000 {
                if let Some(maxf) = frames
                    .iter()
                    .map(|f| f.time_ms)
                    .filter(|t| *t != -12345)
                    .max()
                {
                    if maxf + 1500 < last {
                        flags.push(HeuristicFlag {
                            flag_type: "duration_shortfall",
                            severity: "high",
                            details: format!("last frame {maxf}ms, last object {last}ms"),
                        });
                    }
                }
            }
        }
    }
    if mode == 0 && frames.len() >= 30 {
        let mut n = 0;
        for i in 3..frames.len() {
            let (a, b) = (frames[i - 1], frames[i]);
            if a.time_ms == -12345 || b.time_ms == -12345 {
                continue;
            }
            let dt = b.time_ms - a.time_ms;
            let dx = f64::from(b.x - a.x);
            let dy = f64::from(b.y - a.y);
            if dt > 0 && dt <= 4 && (dx * dx + dy * dy).sqrt() >= 240.0 {
                n += 1;
            }
        }
        if n >= 3 {
            flags.push(HeuristicFlag {
                flag_type: "cursor_teleport",
                severity: "medium",
                details: format!("{n} cursor teleports >=240px within 4ms"),
            });
        }
    }
    flags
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    fn compress_frames(frames: &str) -> Vec<u8> {
        let mut out = Vec::new();
        lzma_rs::lzma_compress(&mut BufReader::new(frames.as_bytes()), &mut out).unwrap();
        out
    }

    fn build_osr(
        md5: &str,
        player: &str,
        mods: u32,
        score: i32,
        combo: u16,
        lzma: &[u8],
    ) -> Vec<u8> {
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
        let frames =
            "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
        let lzma = compress_frames(frames);
        let res = verify_replay_payload(&lzma, &sample_meta()).unwrap();
        assert!(!res.had_osr_header);
        assert_eq!(res.frame_count, 5);
        assert_eq!(res.duration_ms, 164);
    }

    #[test]
    fn accepts_and_cross_checks_full_osr() {
        let frames =
            "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
        let lzma = compress_frames(frames);
        let osr = build_osr(
            "233f55099932d0696a3ef192041bc30d",
            "SamplePlayer",
            24,
            500_000,
            200,
            &lzma,
        );
        let res = verify_replay_payload(&osr, &sample_meta()).unwrap();
        assert!(res.had_osr_header);
        assert_eq!(res.raw_lzma_bytes, lzma);

        // Mismatched beatmap MD5, player, or mods must be rejected
        let bad_md5 = build_osr(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "SamplePlayer",
            24,
            500_000,
            200,
            &lzma,
        );
        assert!(matches!(
            verify_replay_payload(&bad_md5, &sample_meta()),
            Err(ReplayError::HeaderMismatch("beatmap_md5"))
        ));

        let bad_player = build_osr(
            "233f55099932d0696a3ef192041bc30d",
            "Impostor",
            24,
            500_000,
            200,
            &lzma,
        );
        assert!(matches!(
            verify_replay_payload(&bad_player, &sample_meta()),
            Err(ReplayError::HeaderMismatch("player_name"))
        ));

        let bad_mods = build_osr(
            "233f55099932d0696a3ef192041bc30d",
            "SamplePlayer",
            0,
            500_000,
            200,
            &lzma,
        );
        assert!(matches!(
            verify_replay_payload(&bad_mods, &sample_meta()),
            Err(ReplayError::HeaderMismatch("mods"))
        ));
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
            score: 12_000,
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
        let relax_frames = build_valid_10_circle_frames()
            .replace("|1,", "|0,")
            .replace("|2,", "|0,");
        let relax_lzma = compress_frames(&relax_frames);
        let mut relax_meta = expected_fc.clone();
        relax_meta.mods = MOD_RELAX;
        relax_meta.score = 3_000;
        let v_relax = verify_replay_payload(&relax_lzma, &relax_meta).unwrap();
        let sim_relax =
            simulate_replay_against_beatmap(&v_relax, &tmp_osu, &relax_meta, 10).unwrap();
        assert_eq!(sim_relax.tier, ReplayVerificationTier::CursorSimulated);

        // Normal play with zero click edges must be rejected!
        let err_noclick = simulate_replay_against_beatmap(&v_relax, &tmp_osu, &expected_fc, 10);
        assert!(matches!(
            err_noclick,
            Err(ReplayError::SimulationMismatch(_))
        ));

        // Replay whose cursor stays far away from circles must reject claimed FC!
        let wrong_cursor = compress_frames(
            "1000|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,-12345|0|0|1",
        );
        let v_wrong = verify_replay_payload(&wrong_cursor, &expected_fc).unwrap();
        let err_wrong = simulate_replay_against_beatmap(&v_wrong, &tmp_osu, &expected_fc, 10);
        assert!(matches!(err_wrong, Err(ReplayError::SimulationMismatch(_))));

        let _ = std::fs::remove_file(&tmp_osu);
    }

    fn write_mixed_nomod_osu_map(path: &std::path::Path) {
        // 2 circles + 1 linear slider with ticks + 1 repeat slider + 1 spinner.
        // beat_len=500ms, SliderMultiplier=1.4, SliderTickRate=2 -> 140 px/500ms, ticks every 250ms.
        let osu = "osu file format v14\n\n\
[General]\nMode: 0\n\n\
[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:2\n\n\
[TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
[HitObjects]\n\
100,100,1000,1,0,0:0:0:0:\n\
200,100,1500,1,0,0:0:0:0:\n\
100,200,2000,2,0,L|380:200,1,280\n\
100,300,3500,2,0,L|240:300,2,140\n\
256,192,5000,8,0,6200,0:0:0:0:\n";
        std::fs::write(path, osu).unwrap();
    }

    fn build_mixed_nomod_frames(miss_repeat_slider: bool) -> String {
        let mut pts: Vec<(i64, f32, f32, u32)> = vec![
            (0, 256.0, 192.0, 0),
            (950, 100.0, 100.0, 0),
            (1000, 100.0, 100.0, 1),
            (1040, 100.0, 100.0, 0),
            (1450, 200.0, 100.0, 0),
            (1500, 200.0, 100.0, 2),
            (1540, 200.0, 100.0, 0),
            // Slider 1: t=2000..3000 from (100,200) -> (380,200)
            (1960, 100.0, 200.0, 0),
            (2000, 100.0, 200.0, 1),
            (2250, 170.0, 200.0, 1),
            (2500, 240.0, 200.0, 1),
            (2750, 310.0, 200.0, 1),
            (2964, 370.0, 200.0, 1),
            (3010, 380.0, 200.0, 0),
        ];

        // Slider 2: t=3500..4500, (100,300) -> (240,300) -> (100,300)
        if !miss_repeat_slider {
            pts.extend_from_slice(&[
                (3460, 100.0, 300.0, 0),
                (3500, 100.0, 300.0, 1),
                (3750, 170.0, 300.0, 1),
                (4000, 240.0, 300.0, 1), // Repeat turnaround
                (4250, 170.0, 300.0, 1),
                (4464, 110.0, 300.0, 1), // LastTick
                (4510, 100.0, 300.0, 0),
            ]);
        } else {
            // Hits head only, then moves cursor far outside follow circle & drops key
            pts.extend_from_slice(&[
                (3460, 100.0, 300.0, 0),
                (3500, 100.0, 300.0, 1),
                (3600, 480.0, 50.0, 0),
                (4464, 480.0, 50.0, 0),
            ]);
        }

        // Spinner: t=5000..6200, 6 rotations at ~5 RPS (step 20ms)
        let mut t = 5000;
        let mut step = 0usize;
        while t <= 6200 {
            let angle = (step as f64) * 0.6;
            let sx = 256.0 + 60.0 * angle.cos() as f32;
            let sy = 192.0 + 60.0 * angle.sin() as f32;
            pts.push((t, sx, sy, 1));
            t += 20;
            step += 1;
        }
        pts.push((6220, 256.0, 192.0, 0));

        encode_frame_sequence(&pts, 555)
    }

    fn encode_frame_sequence(pts: &[(i64, f32, f32, u32)], seed: i64) -> String {
        let mut out = String::new();
        let mut prev_t = 0i64;
        for (abs_t, x, y, k) in pts {
            let dt = abs_t - prev_t;
            prev_t = *abs_t;
            out.push_str(&format!("{dt}|{x:.2}|{y:.2}|{k},"));
        }
        out.push_str(&format!("-12345|0|0|{seed}"));
        out
    }

    #[test]
    fn simulates_nomod_circles_sliders_ticks_repeats_and_spinners() {
        let tmp_osu = std::env::temp_dir().join("osu_sim_mixed_nomod.osu");
        write_mixed_nomod_osu_map(&tmp_osu);

        let pp_check = crate::pp::calculate_pp_from_file(&tmp_osu, 0, 13, 100.0, 0).unwrap();
        assert_eq!(pp_check.max_combo, 13);

        // First verify genuine No-Mod FC across all object types
        let raw_lzma = compress_frames(&build_mixed_nomod_frames(false));
        let meta_fc = ExpectedReplayMeta {
            beatmap_md5: "11223344556677889900aabbccddeeff",
            username: "NomodTester",
            mode: 0,
            score: 14_000,
            max_combo: 13,
            count_300: 5,
            count_100: 0,
            count_50: 0,
            count_geki: 2,
            count_katu: 0,
            count_miss: 0,
            mods: 0,
            passed: true,
        };
        let verified = verify_replay_payload(&raw_lzma, &meta_fc).unwrap();
        let sim =
            simulate_replay_against_beatmap(&verified, &tmp_osu, &meta_fc, pp_check.max_combo)
                .unwrap();
        assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);
        assert_eq!(sim.circles_simulated, 2);
        assert_eq!(sim.sliders_simulated, 2);
        assert_eq!(sim.spinners_simulated, 1);
        assert_eq!(sim.slider_ticks_total, 5);
        assert_eq!(sim.slider_ticks_hit, 5);
        assert_eq!(sim.slider_repeats_total, 1);
        assert_eq!(sim.slider_repeats_hit, 1);
        assert_eq!(sim.simulated_300, 5);
        assert_eq!(sim.simulated_miss, 0);
        assert_eq!(sim.simulated_combo, 13);
        assert!((sim.simulated_accuracy - 100.0).abs() < 0.01);
        assert!(sim.simulated_score > 0 && sim.simulated_score <= sim.score_upper_bound);

        // Missing slider repeat + ticks breaks combo: claiming FC combo 13 must fail!
        let dropped_lzma = compress_frames(&build_mixed_nomod_frames(true));
        let v_dropped = verify_replay_payload(&dropped_lzma, &meta_fc).unwrap();
        let err_combo =
            simulate_replay_against_beatmap(&v_dropped, &tmp_osu, &meta_fc, pp_check.max_combo);
        assert!(matches!(
            err_combo,
            Err(ReplayError::SimulationMismatch(
                "claimed max_combo exceeds simulated achievable combo"
            ))
        ));

        // Inflated ScoreV1 value must be rejected!
        let mut inflated_meta = meta_fc.clone();
        inflated_meta.score = 9_999_999;
        let err_score = simulate_replay_against_beatmap(
            &verified,
            &tmp_osu,
            &inflated_meta,
            pp_check.max_combo,
        );
        assert!(matches!(
            err_score,
            Err(ReplayError::SimulationMismatch(
                "claimed score exceeds theoretical ScoreV1 upper bound"
            ))
        ));

        // Unsupported mode (Taiko = 1) must fall back to StructuralOnly, never SimulatedVerified
        let mut taiko_meta = meta_fc.clone();
        taiko_meta.mode = 1;
        let sim_taiko =
            simulate_replay_against_beatmap(&verified, &tmp_osu, &taiko_meta, pp_check.max_combo)
                .unwrap();
        assert_eq!(sim_taiko.tier, ReplayVerificationTier::StructuralOnly);

        let _ = std::fs::remove_file(&tmp_osu);
    }

    #[test]
    fn simulates_high_score_relax_replay_without_false_score_bound_rejection() {
        // Generate a 70-circle map where real ScoreV1 combo scaling pushes total score > 100k.
        let mut osu = String::from(
            "osu file format v14\n\n[General]\nMode: 0\n\n[Metadata]\nTitle:RxHighScore\nArtist:QA\nVersion:Insane\n\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,500,4,2,0,100,1,0\n\n[HitObjects]\n",
        );
        let mut pts = Vec::new();
        for i in 0..70_i64 {
            let t = 1000 + i * 250;
            osu.push_str(&format!("256,192,{t},1,0,0:0:0:0:\n"));
            pts.push((t, 256.0_f32, 192.0_f32, 0_u32));
        }
        let tmp_osu = std::env::temp_dir().join("osu_sim_rx_highscore.osu");
        std::fs::write(&tmp_osu, osu).unwrap();

        let pp_check =
            crate::pp::calculate_pp_from_file(&tmp_osu, MOD_RELAX, 70, 100.0, 0).unwrap();
        assert!(pp_check.pp > 0.0, "rosu-pp must calculate Relax PP > 0");

        let raw_lzma = compress_frames(&encode_frame_sequence(&pts, 777));
        let meta_rx = ExpectedReplayMeta {
            beatmap_md5: "11223344556677889900aabbccddeeff",
            username: "RxTester",
            mode: 0,
            score: 21_000,
            max_combo: 70,
            count_300: 70,
            count_100: 0,
            count_50: 0,
            count_geki: 14,
            count_katu: 0,
            count_miss: 0,
            mods: MOD_RELAX,
            passed: true,
        };
        let verified = verify_replay_payload(&raw_lzma, &meta_rx).unwrap();
        let sim =
            simulate_replay_against_beatmap(&verified, &tmp_osu, &meta_rx, pp_check.max_combo)
                .unwrap();
        assert_eq!(sim.tier, ReplayVerificationTier::CursorSimulated);
        assert_eq!(sim.simulated_score, 21_000);
        assert!(
            sim.score_upper_bound >= 21_000 && sim.score_upper_bound < 60_000,
            "Relax ScoreV1 simulation must keep real client 0.0 mod multiplier (sim_score={}, upper={})",
            sim.simulated_score,
            sim.score_upper_bound
        );

        let mut spoofed = meta_rx.clone();
        spoofed.score = 120_000;
        let err_spoof =
            simulate_replay_against_beatmap(&verified, &tmp_osu, &spoofed, pp_check.max_combo);
        assert!(matches!(
            err_spoof,
            Err(ReplayError::SimulationMismatch(
                "claimed score exceeds theoretical ScoreV1 upper bound"
            ))
        ));

        let _ = std::fs::remove_file(&tmp_osu);
    }

    #[test]
    fn osr_header_mode_byte_is_checked_for_subsidiary_modes() {
        let frames =
            "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
        let lzma = compress_frames(frames);
        let osr_std_byte = build_osr(
            "233f55099932d0696a3ef192041bc30d",
            "SamplePlayer",
            24,
            500_000,
            200,
            &lzma,
        );

        // A Taiko (mode 1) submission carrying a standard-mode (0) `.osr`
        // header must be rejected on the mode byte alone.
        let mut taiko_meta = sample_meta();
        taiko_meta.mode = 1;
        assert!(matches!(
            verify_replay_payload(&osr_std_byte, &taiko_meta),
            Err(ReplayError::HeaderMismatch("mode"))
        ));

        // The same payload with the mode byte corrected to Taiko verifies.
        let mut taiko_osr = osr_std_byte.clone();
        taiko_osr[0] = 1;
        let verified = verify_replay_payload(&taiko_osr, &taiko_meta).unwrap();
        assert!(verified.had_osr_header);

        // ...but a Catch (mode 2) header submitted as Taiko must not pass,
        // and neither must a Mania (3) header submitted as standard (0).
        let mut catch_osr = osr_std_byte.clone();
        catch_osr[0] = 2;
        assert!(matches!(
            verify_replay_payload(&catch_osr, &taiko_meta),
            Err(ReplayError::HeaderMismatch("mode"))
        ));
        let mut mania_osr = osr_std_byte;
        mania_osr[0] = 3;
        assert!(matches!(
            verify_replay_payload(&mania_osr, &sample_meta()),
            Err(ReplayError::HeaderMismatch("mode"))
        ));
    }

    #[test]
    fn simulate_rejects_nonstandard_map_submitted_under_wrong_mode() {
        // Raw LZMA frames carry no mode byte, so the `.osu` difficulty mode is
        // the remaining binding: a Taiko diff submitted as Catch/standard
        // must be rejected instead of passing as structural_only.
        let taiko_osu_path = std::env::temp_dir().join("osu_sim_taiko_crossmode.osu");
        std::fs::write(
            &taiko_osu_path,
            "osu file format v14\n\n\
             [General]\nMode: 1\n\n\
             [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
             [TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
             [HitObjects]\n\
             256,192,1000,1,0,0:0:0:0:\n\
             256,192,1500,1,0,0:0:0:0:\n\
             256,192,2000,1,0,0:0:0:0:\n",
        )
        .unwrap();

        let frames =
            "100|256|192|0,16|260|195|5,16|265|200|0,16|270|205|0,16|275|210|0,-12345|0|0|999";
        let raw_lzma = compress_frames(frames);
        let base_meta = ExpectedReplayMeta {
            beatmap_md5: "00112233445566778899aabbccddeeff",
            username: "SamplePlayer",
            mode: 1,
            score: 30_000,
            max_combo: 3,
            count_300: 3,
            count_100: 0,
            count_50: 0,
            count_geki: 0,
            count_katu: 0,
            count_miss: 0,
            mods: 0,
            passed: true,
        };
        let verified = verify_replay_payload(&raw_lzma, &base_meta).unwrap();

        // Correct mode: Taiko diff as Taiko stays structural_only (Beta).
        let sim =
            simulate_replay_against_beatmap(&verified, &taiko_osu_path, &base_meta, 3).unwrap();
        assert_eq!(sim.tier, ReplayVerificationTier::StructuralOnly);

        // Wrong modes (Catch, then standard) are rejected outright.
        for wrong_mode in [2_u8, 0_u8] {
            let mut wrong_meta = base_meta.clone();
            wrong_meta.mode = wrong_mode;
            let v_wrong = verify_replay_payload(&raw_lzma, &wrong_meta).unwrap();
            assert!(
                matches!(
                    simulate_replay_against_beatmap(&v_wrong, &taiko_osu_path, &wrong_meta, 3),
                    Err(ReplayError::SimulationMismatch(
                        "submitted mode does not match beatmap mode"
                    ))
                ),
                "mode={wrong_mode} on a Taiko diff must be rejected"
            );
        }

        // osu!standard diffs convert to subsidiary modes and stay structural.
        let std_osu_path = std::env::temp_dir().join("osu_sim_std_convert.osu");
        write_sample_osu_map(&std_osu_path);
        let mut mania_meta = base_meta.clone();
        mania_meta.mode = 3;
        let v_convert = verify_replay_payload(&raw_lzma, &mania_meta).unwrap();
        let sim_convert =
            simulate_replay_against_beatmap(&v_convert, &std_osu_path, &mania_meta, 10).unwrap();
        assert_eq!(sim_convert.tier, ReplayVerificationTier::StructuralOnly);

        let _ = std::fs::remove_file(&taiko_osu_path);
        let _ = std::fs::remove_file(&std_osu_path);
    }

    #[test]
    fn heuristics_flag_and_clean() {
        let mk = |frames: Vec<ReplayFrame>| VerifiedReplay {
            raw_lzma_bytes: vec![],
            frame_count: frames.len(),
            duration_ms: 0,
            had_osr_header: false,
            frames,
        };
        let clean: Vec<_> = (0..100)
            .map(|i| ReplayFrame {
                time_ms: i * 16,
                x: 256.0,
                y: 192.0,
                keys: 0,
            })
            .collect();
        assert!(evaluate_replay_heuristics(&mk(clean), 0, 0, true, Some((0, 1500))).is_empty());
        let fast: Vec<_> = (0..100)
            .map(|i| ReplayFrame {
                time_ms: i,
                x: 256.0,
                y: 192.0,
                keys: 0,
            })
            .collect();
        assert!(evaluate_replay_heuristics(&mk(fast), 0, 0, false, None)
            .iter()
            .any(|f| f.flag_type == "timewarp_cadence"));
        let short: Vec<_> = (0..40)
            .map(|i| ReplayFrame {
                time_ms: i * 16,
                x: 256.0,
                y: 192.0,
                keys: 0,
            })
            .collect();
        assert!(
            evaluate_replay_heuristics(&mk(short), 0, 0, true, Some((0, 20000)))
                .iter()
                .any(|f| f.flag_type == "duration_shortfall")
        );
        let tele: Vec<_> = (0..40)
            .map(|i| ReplayFrame {
                time_ms: i * 2,
                x: if i % 2 == 0 { 0.0 } else { 500.0 },
                y: 192.0,
                keys: 0,
            })
            .collect();
        assert!(evaluate_replay_heuristics(&mk(tele), 0, 0, false, None)
            .iter()
            .any(|f| f.flag_type == "cursor_teleport"));
    }
}
