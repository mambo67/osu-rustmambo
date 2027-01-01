//! Verification and parsing of osu!stable replay payloads (`.osr` and raw LZMA streams).

mod heuristics;
mod osr;
mod simulate;
#[cfg(test)]
mod tests;

pub use heuristics::evaluate_replay_heuristics;
pub use osr::{encode_osr_file, verify_replay_payload};
pub use simulate::{simulate_replay_against_beatmap, simulate_replay_against_checked_beatmap};

use thiserror::Error;

const MAX_DECOMPRESSED_REPLAY_BYTES: usize = 16 * 1024 * 1024; // 16 MiB zip-bomb cap
const MAX_REPLAY_FRAMES: usize = 500_000;
const MOD_NF: u32 = 1 << 0;
const MOD_EZ: u32 = 1 << 1;
const MOD_TD: u32 = 1 << 2;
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
    #[error("replay contains too many gameplay frames")]
    TooManyFrames,
    #[error("replay simulation failed: {0}")]
    SimulationMismatch(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeuristicFlag {
    pub flag_type: &'static str,
    pub severity: &'static str,
    pub details: String,
}
