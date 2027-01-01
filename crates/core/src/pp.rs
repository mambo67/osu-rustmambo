use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use akatsuki_pp::osu_2019::OsuPP as AkatsukiOsuPP;
use rosu_pp::any::DifficultyAttributes as RosuDifficultyAttributes;
use rosu_pp::{
    Beatmap as RosuBeatmap, Difficulty as RosuDifficulty, Performance as RosuPerformance,
};

use crate::models::{MOD_AUTOPILOT, MOD_RELAX};
use crate::CoreError;

const SCORE_V2_MOD: u32 = 1 << 29;
const LEGACY_SCORE_WRAP: i64 = 1 << 32;
const MAX_SCORE_ESTIMATE_ERROR: f64 = 0.25;
const MAX_OSU_FILE_BYTES: u64 = 5 * 1024 * 1024;

fn is_hex_md5(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Failure loading and verifying a `.osu` beatmap snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeatmapLoadError {
    /// The `.osu` file does not exist on disk.
    Missing,
    Md5Mismatch,
    /// The `.osu` file failed type/size/MD5/parse/suspicion validation or I/O failed.
    Invalid(String),
}

impl fmt::Display for BeatmapLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("beatmap file missing"),
            Self::Md5Mismatch => f.write_str("beatmap MD5 mismatch"),
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for BeatmapLoadError {}

/// Immutable, single-read `.osu` beatmap snapshot verified against an expected MD5 digest.
///
/// The parsed `rosu-pp` beatmap and lazily parsed `akatsuki-pp` beatmap are both derived from
/// the exact same in-memory byte slice, preventing disk re-reads and TOCTOU swaps between scores.
pub struct CheckedBeatmap {
    bytes: Vec<u8>,
    md5: String,
    rosu_map: RosuBeatmap,
    akatsuki_map: OnceLock<Result<akatsuki_pp::Beatmap, String>>,
    rosu_diff_cache: Mutex<HashMap<(u8, u32), RosuDifficultyAttributes>>,
    akatsuki_osu2019_cache:
        Mutex<HashMap<u32, akatsuki_pp::osu_2019::stars::OsuDifficultyAttributes>>,
    akatsuki_diff_cache: Mutex<HashMap<(u8, u32), akatsuki_pp::any::DifficultyAttributes>>,
}

impl CheckedBeatmap {
    /// Verifies `bytes` against `expected_md5`, parses with `rosu-pp`, and checks suspicion.
    pub fn from_bytes_verified(
        bytes: Vec<u8>,
        expected_md5: &str,
    ) -> Result<Self, BeatmapLoadError> {
        let expected = expected_md5.trim();
        if !is_hex_md5(expected) {
            return Err(BeatmapLoadError::Invalid(format!(
                "invalid expected beatmap MD5: {expected}"
            )));
        }
        let actual_md5 = crate::auth::md5_hex(&bytes);
        if !actual_md5.eq_ignore_ascii_case(expected) {
            return Err(BeatmapLoadError::Md5Mismatch);
        }
        let rosu_map = RosuBeatmap::from_bytes(&bytes)
            .map_err(|e| BeatmapLoadError::Invalid(e.to_string()))?;
        rosu_map
            .check_suspicion()
            .map_err(|s| BeatmapLoadError::Invalid(format!("suspicious beatmap: {s:?}")))?;
        Ok(Self {
            bytes,
            md5: actual_md5,
            rosu_map,
            akatsuki_map: OnceLock::new(),
            rosu_diff_cache: Mutex::new(HashMap::new()),
            akatsuki_osu2019_cache: Mutex::new(HashMap::new()),
            akatsuki_diff_cache: Mutex::new(HashMap::new()),
        })
    }

    /// Reads a regular `.osu` file once (rejecting symlinks and oversized files), closes it,
    /// and verifies its content against `expected_md5`.
    pub fn from_file_verified(
        beatmap_path: impl AsRef<Path>,
        expected_md5: &str,
    ) -> Result<Self, BeatmapLoadError> {
        let path = beatmap_path.as_ref();
        let meta = path.symlink_metadata().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                BeatmapLoadError::Missing
            } else {
                BeatmapLoadError::Invalid(e.to_string())
            }
        })?;
        if !meta.is_file() {
            return Err(BeatmapLoadError::Invalid(
                "beatmap path is not a regular file".to_string(),
            ));
        }
        if meta.len() > MAX_OSU_FILE_BYTES {
            return Err(BeatmapLoadError::Invalid(format!(
                "beatmap file exceeds size limit ({} bytes)",
                meta.len()
            )));
        }

        let file = std::fs::File::open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                BeatmapLoadError::Missing
            } else {
                BeatmapLoadError::Invalid(e.to_string())
            }
        })?;
        let file_meta = file
            .metadata()
            .map_err(|e| BeatmapLoadError::Invalid(e.to_string()))?;
        if !file_meta.is_file() {
            return Err(BeatmapLoadError::Invalid(
                "beatmap path is not a regular file".to_string(),
            ));
        }

        let mut bytes = Vec::with_capacity(file_meta.len().min(MAX_OSU_FILE_BYTES) as usize);
        file.take(MAX_OSU_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| BeatmapLoadError::Invalid(e.to_string()))?;
        if bytes.len() as u64 > MAX_OSU_FILE_BYTES {
            return Err(BeatmapLoadError::Invalid(format!(
                "beatmap file exceeds size limit ({} bytes)",
                bytes.len()
            )));
        }

        Self::from_bytes_verified(bytes, expected_md5)
    }

    fn from_path_unchecked(beatmap_path: &Path) -> Result<Self, CoreError> {
        let bytes = std::fs::read(beatmap_path).map_err(|e| CoreError::Pp(e.to_string()))?;
        let md5 = crate::auth::md5_hex(&bytes);
        let rosu_map = RosuBeatmap::from_bytes(&bytes).map_err(|e| CoreError::Pp(e.to_string()))?;
        rosu_map
            .check_suspicion()
            .map_err(|s| CoreError::Pp(format!("suspicious beatmap: {s:?}")))?;
        Ok(Self {
            bytes,
            md5,
            rosu_map,
            akatsuki_map: OnceLock::new(),
            rosu_diff_cache: Mutex::new(HashMap::new()),
            akatsuki_osu2019_cache: Mutex::new(HashMap::new()),
            akatsuki_diff_cache: Mutex::new(HashMap::new()),
        })
    }

    /// Lowercase hex MD5 digest of the verified snapshot bytes.
    pub fn md5(&self) -> &str {
        &self.md5
    }

    /// Parsed `rosu-pp` beatmap corresponding to the verified snapshot bytes.
    pub fn rosu_map(&self) -> &RosuBeatmap {
        &self.rosu_map
    }

    fn akatsuki_map(&self) -> Result<&akatsuki_pp::Beatmap, CoreError> {
        self.akatsuki_map
            .get_or_init(|| {
                akatsuki_pp::Beatmap::from_bytes(&self.bytes).map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| CoreError::Pp(e.clone()))
    }

    fn rosu_diff_attrs(&self, mode: u8, mods: u32) -> Result<RosuDifficultyAttributes, CoreError> {
        if let Ok(cache) = self.rosu_diff_cache.lock() {
            if let Some(attrs) = cache.get(&(mode, mods)) {
                return Ok(attrs.clone());
            }
        }
        let converted = self
            .rosu_map
            .convert_ref(rosu_game_mode(mode)?, &mods.into())
            .map_err(|e| CoreError::Pp(format!("beatmap mode conversion failed: {e:?}")))?;
        let attrs = RosuDifficulty::new()
            .lazer(false)
            .mods(mods)
            .calculate(&converted);
        if let Ok(mut cache) = self.rosu_diff_cache.lock() {
            cache.entry((mode, mods)).or_insert_with(|| attrs.clone());
        }
        Ok(attrs)
    }

    fn akatsuki_osu2019_diff_attrs(
        &self,
        mods: u32,
    ) -> Result<akatsuki_pp::osu_2019::stars::OsuDifficultyAttributes, CoreError> {
        if let Ok(cache) = self.akatsuki_osu2019_cache.lock() {
            if let Some(attrs) = cache.get(&mods) {
                return Ok(attrs.clone());
            }
        }
        let ak_map = self.akatsuki_map()?;
        let attrs = akatsuki_pp::osu_2019::stars::stars(ak_map, mods.into(), None);
        if let Ok(mut cache) = self.akatsuki_osu2019_cache.lock() {
            cache.entry(mods).or_insert_with(|| attrs.clone());
        }
        Ok(attrs)
    }

    fn akatsuki_diff_attrs(
        &self,
        mode: u8,
        mods: u32,
    ) -> Result<akatsuki_pp::any::DifficultyAttributes, CoreError> {
        if let Ok(cache) = self.akatsuki_diff_cache.lock() {
            if let Some(attrs) = cache.get(&(mode, mods)) {
                return Ok(attrs.clone());
            }
        }
        let ak_map = self.akatsuki_map()?;
        let converted = ak_map
            .convert_ref(akatsuki_game_mode(mode)?, &mods.into())
            .map_err(|_| {
                CoreError::Pp(format!(
                    "failed to convert beatmap to mode {mode} for relax/autopilot"
                ))
            })?;
        let attrs = akatsuki_pp::Difficulty::new()
            .mods(mods)
            .lazer(false)
            .calculate(&converted);
        if let Ok(mut cache) = self.akatsuki_diff_cache.lock() {
            cache.entry((mode, mods)).or_insert_with(|| attrs.clone());
        }
        Ok(attrs)
    }

    /// Calculates star rating and Akatsuki-parity PP for an explicit mode using exact hit counts.
    pub fn calculate_for_mode_with_hits(
        &self,
        mode: u8,
        mods: u32,
        combo: u32,
        hits: PpHitResults,
    ) -> Result<PpSummary, CoreError> {
        calculate_on_checked(self, Some(mode), mods, Some(combo), PpQuery::Hits(hits))
    }

    /// Calculates star rating and Akatsuki-parity PP for an explicit mode using accuracy and misses.
    pub fn calculate_for_mode(
        &self,
        mode: u8,
        mods: u32,
        combo: u32,
        accuracy: f64,
        misses: u32,
    ) -> Result<PpSummary, CoreError> {
        calculate_on_checked(
            self,
            Some(mode),
            mods,
            Some(combo),
            PpQuery::Accuracy { accuracy, misses },
        )
    }

    /// Calculates star rating and Akatsuki-parity PP for an explicit mode using accuracy and
    /// misses, treating `combo: None` as full combo instead of 0.
    pub fn calculate_for_mode_optional_combo(
        &self,
        mode: u8,
        mods: u32,
        combo: Option<u32>,
        accuracy: f64,
        misses: u32,
    ) -> Result<PpSummary, CoreError> {
        calculate_on_checked(
            self,
            Some(mode),
            mods,
            combo,
            PpQuery::Accuracy { accuracy, misses },
        )
    }

    /// Calculates Star Rating and FC PP values for 100%, 99%, 98%, and 95% accuracy.
    pub fn calculate_breakdown_for_mode(
        &self,
        mode: u8,
        mods: u32,
    ) -> Result<PpBreakdown, CoreError> {
        calculate_breakdown_on_checked(self, Some(mode), mods)
    }
}

/// Which Akatsuki-parity performance calculator handles a `(mode, mods)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PpCalculatorKind {
    /// osu!standard Relax (`mode == 0 && (mods & MOD_RELAX) != 0`): Akatsuki `osu_2019` formula.
    StandardRelax,
    /// Non-standard Relax (`mode != 0 && (mods & MOD_RELAX) != 0`) or Autopilot (`(mods & MOD_AUTOPILOT) != 0`): `akatsuki-pp`.
    RelaxOrAutopilot,
    /// Vanilla plays (neither Relax nor Autopilot): upstream osu! (`rosu-pp` v4 classic stable).
    Vanilla,
}

/// Selects the PP calculator matching Akatsuki's live `performance-service` dispatch.
pub fn select_pp_calculator(mode: u8, mods: u32) -> PpCalculatorKind {
    let rx = MOD_RELAX as u32;
    let ap = MOD_AUTOPILOT as u32;
    if (mods & rx) != 0 && mode == 0 {
        PpCalculatorKind::StandardRelax
    } else if (mods & (rx | ap)) != 0 {
        PpCalculatorKind::RelaxOrAutopilot
    } else {
        PpCalculatorKind::Vanilla
    }
}

/// Calculated star rating, PP, and beatmap invariants for a score.
#[derive(Debug, Clone, Copy)]
pub struct PpSummary {
    pub stars: f64,
    pub pp: f64,
    pub max_combo: u32,
    pub hit_object_count: usize,
}

/// Multi-accuracy PP preview returned by `/np` and `!np` commands.
#[derive(Debug, Clone, Copy)]
pub struct PpBreakdown {
    pub stars: f64,
    pub pp_100: f64,
    pub pp_99: f64,
    pub pp_98: f64,
    pub pp_95: f64,
}

/// Explicit hit counts passed to the PP calculator for classic osu!stable PP calculation.
#[derive(Debug, Clone, Copy, Default)]
pub struct PpHitResults {
    pub n300: u32,
    pub n100: u32,
    pub n50: u32,
    pub n_geki: u32,
    pub n_katu: u32,
    pub misses: u32,
    /// Optional osu!stable total score used by Vanilla osu!standard to estimate slider breaks.
    pub legacy_total_score: Option<i64>,
}

enum PpQuery {
    Hits(PpHitResults),
    Accuracy { accuracy: f64, misses: u32 },
}

fn sanitize_finite(value: f64) -> f64 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

fn rosu_game_mode(mode: u8) -> Result<rosu_pp::model::mode::GameMode, CoreError> {
    match mode {
        0 => Ok(rosu_pp::model::mode::GameMode::Osu),
        1 => Ok(rosu_pp::model::mode::GameMode::Taiko),
        2 => Ok(rosu_pp::model::mode::GameMode::Catch),
        3 => Ok(rosu_pp::model::mode::GameMode::Mania),
        _ => Err(CoreError::Pp(format!("unsupported game mode: {mode}"))),
    }
}

fn akatsuki_game_mode(mode: u8) -> Result<akatsuki_pp::model::mode::GameMode, CoreError> {
    match mode {
        0 => Ok(akatsuki_pp::model::mode::GameMode::Osu),
        1 => Ok(akatsuki_pp::model::mode::GameMode::Taiko),
        2 => Ok(akatsuki_pp::model::mode::GameMode::Catch),
        3 => Ok(akatsuki_pp::model::mode::GameMode::Mania),
        _ => Err(CoreError::Pp(format!("unsupported game mode: {mode}"))),
    }
}

/// Unwraps osu!stable 32-bit wrapped total scores for long Vanilla osu!standard plays
/// (matching Akatsuki's `usecases::total_score::real_total_score`).
fn real_total_score(
    sent: i64,
    mods: u32,
    max_combo: u32,
    n300: u32,
    n100: u32,
    n50: u32,
    difficulty: &rosu_pp::osu::OsuDifficultyAttributes,
) -> i64 {
    let total_hits = f64::from(n300) + f64::from(n100) + f64::from(n50);
    if total_hits <= 0.0 || difficulty.max_combo == 0 {
        return sent;
    }

    let hit_value = 300.0 * f64::from(n300) + 100.0 * f64::from(n100) + 50.0 * f64::from(n50);
    let accuracy = hit_value / (300.0 * total_hits);
    let combo = f64::from(max_combo) / f64::from(difficulty.max_combo);
    let mod_multiplier: f64 = [
        (1u32, 0.5),        // NF
        (1u32 << 1, 0.5),   // EZ
        (1u32 << 3, 1.06),  // HD
        (1u32 << 4, 1.06),  // HR
        (1u32 << 6, 1.12),  // DT
        (1u32 << 8, 0.3),   // HT
        (1u32 << 10, 1.12), // FL
        (1u32 << 12, 0.9),  // SO
    ]
    .into_iter()
    .filter(|(flag, _)| (mods & flag) != 0)
    .map(|(_, mult)| mult)
    .product();
    let full_combo_bonus = difficulty.maximum_legacy_combo_score * mod_multiplier;
    let estimate = hit_value + full_combo_bonus * accuracy * combo.min(1.0).powi(2);
    if !estimate.is_finite() || estimate <= 0.0 {
        return sent;
    }

    let wrapped = i64::from(sent as i32);
    let wraps = ((estimate - wrapped as f64) / LEGACY_SCORE_WRAP as f64).round() as i64;
    let closest = wrapped + wraps * LEGACY_SCORE_WRAP;
    if (closest as f64 - estimate).abs() <= estimate * MAX_SCORE_ESTIMATE_ERROR {
        closest
    } else {
        sent
    }
}

/// Converts `(n_objects, misses, accuracy_percent)` into exact `(n300, n100, n50)` counts
/// mirroring `akatsuki_pp::osu_2019::OsuPP::accuracy`, while guaranteeing
/// `n300 + n100 + n50 + clamped_misses == n_objects` so small/extreme maps never underflow.
fn osu2019_hits_from_accuracy(
    n_objects: u32,
    misses: u32,
    accuracy_percent: f64,
) -> (u32, u32, u32) {
    let clamped_misses = misses.min(n_objects);
    let non_miss = n_objects.saturating_sub(clamped_misses);
    if n_objects == 0 || non_miss == 0 {
        return (0, 0, 0);
    }
    let acc = if accuracy_percent.is_finite() {
        (accuracy_percent / 100.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let max_total = non_miss.saturating_mul(6);
    let raw_total = (acc * (n_objects as f64) * 6.0).round();
    let target_total = (raw_total.max(0.0) as u32).clamp(non_miss, max_total);
    let delta = target_total - non_miss;

    let mut n300 = (delta / 5).min(non_miss);
    let mut n100 = (delta % 5).min(non_miss - n300);
    let mut n50 = non_miss - n300 - n100;

    // Mirror akatsuki_pp::osu_2019::OsuPP::accuracy: sacrifice 300s to turn 50s into 100s.
    let n = n300.min(n50 / 4);
    n300 -= n;
    n100 += 5 * n;
    n50 -= 4 * n;

    (n300, n100, n50)
}

fn calculate_on_checked(
    checked: &CheckedBeatmap,
    explicit_mode: Option<u8>,
    mods: u32,
    combo: Option<u32>,
    query: PpQuery,
) -> Result<PpSummary, CoreError> {
    let rosu_map = &checked.rosu_map;
    let effective_mode = explicit_mode.unwrap_or(rosu_map.mode as u8);
    if effective_mode > 3 {
        return Err(CoreError::Pp(format!(
            "unsupported game mode: {effective_mode}"
        )));
    }
    let hit_object_count = rosu_map.hit_objects.len();

    match select_pp_calculator(effective_mode, mods) {
        PpCalculatorKind::Vanilla => {
            let diff_attrs = checked.rosu_diff_attrs(effective_mode, mods)?;
            let stars = sanitize_finite(diff_attrs.stars());
            let max_combo = diff_attrs.max_combo();

            let perf_attrs = match query {
                PpQuery::Hits(hits) => {
                    let effective_combo = combo.unwrap_or(max_combo);
                    let resolved_score = hits.legacy_total_score.map(|raw| match &diff_attrs {
                        RosuDifficultyAttributes::Osu(osu_diff) if (mods & SCORE_V2_MOD) == 0 => {
                            real_total_score(
                                raw,
                                mods,
                                effective_combo,
                                hits.n300,
                                hits.n100,
                                hits.n50,
                                osu_diff,
                            )
                        }
                        _ => raw,
                    });
                    let mut perf = RosuPerformance::new(diff_attrs)
                        .lazer(false)
                        .mods(mods)
                        .n300(hits.n300)
                        .n100(hits.n100)
                        .n50(hits.n50)
                        .n_geki(hits.n_geki)
                        .n_katu(hits.n_katu)
                        .misses(hits.misses);
                    if let Some(c) = combo {
                        perf = perf.combo(c);
                    }
                    if let Some(total_score) = resolved_score {
                        perf =
                            perf.legacy_total_score(total_score.clamp(0, u32::MAX as i64) as u32);
                    }
                    perf.calculate()
                }
                PpQuery::Accuracy { accuracy, misses } => {
                    let mut perf = RosuPerformance::new(diff_attrs)
                        .lazer(false)
                        .mods(mods)
                        .accuracy(accuracy)
                        .misses(misses);
                    if let Some(c) = combo {
                        perf = perf.combo(c);
                    }
                    perf.calculate()
                }
            };

            Ok(PpSummary {
                stars,
                pp: sanitize_finite(perf_attrs.pp()),
                max_combo,
                hit_object_count,
            })
        }
        PpCalculatorKind::StandardRelax => {
            let ak_map = checked.akatsuki_map()?;
            if ak_map.mode != akatsuki_pp::model::mode::GameMode::Osu {
                return Err(CoreError::Pp(
                    "standard relax calculator requires an osu!standard beatmap".to_string(),
                ));
            }
            let n_objects = ak_map.hit_objects.len() as u32;
            if n_objects == 0 {
                return Ok(PpSummary {
                    stars: 0.0,
                    pp: 0.0,
                    max_combo: 0,
                    hit_object_count,
                });
            }

            let diff_attrs = checked.akatsuki_osu2019_diff_attrs(mods)?;
            let mut calc = AkatsukiOsuPP::from_attributes(diff_attrs).mods(mods);
            if let Some(c) = combo {
                calc = calc.combo(c);
            }
            let attrs = match query {
                PpQuery::Hits(hits) => calc
                    .misses(hits.misses)
                    .n300(hits.n300)
                    .n100(hits.n100)
                    .n50(hits.n50)
                    .calculate(),
                PpQuery::Accuracy { accuracy, misses } => {
                    let clamped_misses = misses.min(n_objects);
                    let (n300, n100, n50) =
                        osu2019_hits_from_accuracy(n_objects, clamped_misses, accuracy);
                    calc.misses(clamped_misses)
                        .n300(n300)
                        .n100(n100)
                        .n50(n50)
                        .calculate()
                }
            };

            Ok(PpSummary {
                stars: sanitize_finite(attrs.difficulty.stars),
                pp: sanitize_finite(attrs.pp),
                max_combo: attrs.difficulty.max_combo as u32,
                hit_object_count,
            })
        }
        PpCalculatorKind::RelaxOrAutopilot => {
            let diff_attrs = checked.akatsuki_diff_attrs(effective_mode, mods)?;
            let mut perf = akatsuki_pp::Performance::new(diff_attrs)
                .mods(mods)
                .lazer(false);
            if let Some(c) = combo {
                perf = perf.combo(c);
            }

            let perf = match query {
                PpQuery::Hits(hits) => perf
                    .misses(hits.misses)
                    .n300(hits.n300)
                    .n100(hits.n100)
                    .n50(hits.n50)
                    .n_geki(hits.n_geki)
                    .n_katu(hits.n_katu),
                PpQuery::Accuracy { accuracy, misses } => perf.misses(misses).accuracy(accuracy),
            };
            let result = perf.calculate();

            Ok(PpSummary {
                stars: sanitize_finite(result.stars()),
                pp: sanitize_finite(result.pp()),
                max_combo: result.max_combo(),
                hit_object_count,
            })
        }
    }
}

fn calculate_with_mode_opt(
    beatmap_path: &Path,
    explicit_mode: Option<u8>,
    mods: u32,
    combo: Option<u32>,
    query: PpQuery,
) -> Result<PpSummary, CoreError> {
    let checked = CheckedBeatmap::from_path_unchecked(beatmap_path)?;
    calculate_on_checked(&checked, explicit_mode, mods, combo, query)
}

fn calculate_breakdown_on_checked(
    checked: &CheckedBeatmap,
    explicit_mode: Option<u8>,
    mods: u32,
) -> Result<PpBreakdown, CoreError> {
    let rosu_map = &checked.rosu_map;
    let effective_mode = explicit_mode.unwrap_or(rosu_map.mode as u8);
    if effective_mode > 3 {
        return Err(CoreError::Pp(format!(
            "unsupported game mode: {effective_mode}"
        )));
    }

    match select_pp_calculator(effective_mode, mods) {
        PpCalculatorKind::Vanilla => {
            let diff_attrs = checked.rosu_diff_attrs(effective_mode, mods)?;
            let stars = sanitize_finite(diff_attrs.stars());

            let p100 = RosuPerformance::new(diff_attrs)
                .lazer(false)
                .mods(mods)
                .accuracy(100.0)
                .calculate();
            let pp_100 = sanitize_finite(p100.pp());
            let p99 = p100
                .performance()
                .lazer(false)
                .mods(mods)
                .accuracy(99.0)
                .calculate();
            let pp_99 = sanitize_finite(p99.pp());
            let p98 = p99
                .performance()
                .lazer(false)
                .mods(mods)
                .accuracy(98.0)
                .calculate();
            let pp_98 = sanitize_finite(p98.pp());
            let pp_95 = sanitize_finite(
                p98.performance()
                    .lazer(false)
                    .mods(mods)
                    .accuracy(95.0)
                    .calculate()
                    .pp(),
            );

            Ok(PpBreakdown {
                stars,
                pp_100,
                pp_99,
                pp_98,
                pp_95,
            })
        }
        PpCalculatorKind::StandardRelax => {
            let ak_map = checked.akatsuki_map()?;
            if ak_map.mode != akatsuki_pp::model::mode::GameMode::Osu {
                return Err(CoreError::Pp(
                    "standard relax calculator requires an osu!standard beatmap".to_string(),
                ));
            }
            if ak_map.hit_objects.len() < 2 {
                return Ok(PpBreakdown {
                    stars: 0.0,
                    pp_100: 0.0,
                    pp_99: 0.0,
                    pp_98: 0.0,
                    pp_95: 0.0,
                });
            }

            let diff = checked.akatsuki_osu2019_diff_attrs(mods)?;
            let n_objects = (diff.n_circles + diff.n_sliders + diff.n_spinners) as u32;
            if n_objects == 0 {
                return Ok(PpBreakdown {
                    stars: 0.0,
                    pp_100: 0.0,
                    pp_99: 0.0,
                    pp_98: 0.0,
                    pp_95: 0.0,
                });
            }
            let stars = sanitize_finite(diff.stars);
            let pp_for_acc = |acc: f64| -> f64 {
                let (n300, n100, n50) = osu2019_hits_from_accuracy(n_objects, 0, acc);
                sanitize_finite(
                    AkatsukiOsuPP::from_attributes(diff.clone())
                        .mods(mods)
                        .misses(0)
                        .n300(n300)
                        .n100(n100)
                        .n50(n50)
                        .calculate()
                        .pp,
                )
            };

            Ok(PpBreakdown {
                stars,
                pp_100: pp_for_acc(100.0),
                pp_99: pp_for_acc(99.0),
                pp_98: pp_for_acc(98.0),
                pp_95: pp_for_acc(95.0),
            })
        }
        PpCalculatorKind::RelaxOrAutopilot => {
            let diff_attrs = checked.akatsuki_diff_attrs(effective_mode, mods)?;
            let p100 = akatsuki_pp::Performance::new(diff_attrs)
                .mods(mods)
                .lazer(false)
                .misses(0)
                .accuracy(100.0)
                .calculate();
            let stars = sanitize_finite(p100.stars());
            let pp_100 = sanitize_finite(p100.pp());
            let p99 = p100
                .performance()
                .mods(mods)
                .lazer(false)
                .misses(0)
                .accuracy(99.0)
                .calculate();
            let pp_99 = sanitize_finite(p99.pp());
            let p98 = p99
                .performance()
                .mods(mods)
                .lazer(false)
                .misses(0)
                .accuracy(98.0)
                .calculate();
            let pp_98 = sanitize_finite(p98.pp());
            let pp_95 = sanitize_finite(
                p98.performance()
                    .mods(mods)
                    .lazer(false)
                    .misses(0)
                    .accuracy(95.0)
                    .calculate()
                    .pp(),
            );

            Ok(PpBreakdown {
                stars,
                pp_100,
                pp_99,
                pp_98,
                pp_95,
            })
        }
    }
}

fn calculate_breakdown_with_mode_opt(
    beatmap_path: &Path,
    explicit_mode: Option<u8>,
    mods: u32,
) -> Result<PpBreakdown, CoreError> {
    let checked = CheckedBeatmap::from_path_unchecked(beatmap_path)?;
    calculate_breakdown_on_checked(&checked, explicit_mode, mods)
}

/// Calculates star rating and Akatsuki-parity PP for an explicit play mode using exact hit counts.
pub fn calculate_pp_for_mode_with_hits(
    beatmap_path: impl AsRef<Path>,
    mode: u8,
    mods: u32,
    combo: u32,
    hits: PpHitResults,
) -> Result<PpSummary, CoreError> {
    calculate_with_mode_opt(
        beatmap_path.as_ref(),
        Some(mode),
        mods,
        Some(combo),
        PpQuery::Hits(hits),
    )
}

/// Calculates star rating and Akatsuki-parity PP for an explicit play mode using accuracy and misses.
pub fn calculate_pp_for_mode(
    beatmap_path: impl AsRef<Path>,
    mode: u8,
    mods: u32,
    combo: u32,
    accuracy: f64,
    misses: u32,
) -> Result<PpSummary, CoreError> {
    calculate_with_mode_opt(
        beatmap_path.as_ref(),
        Some(mode),
        mods,
        Some(combo),
        PpQuery::Accuracy { accuracy, misses },
    )
}

/// Calculates star rating and Akatsuki-parity PP for an explicit play mode using
/// accuracy and misses, treating `combo: None` as full combo instead of 0.
pub fn calculate_pp_for_mode_optional_combo(
    beatmap_path: impl AsRef<Path>,
    mode: u8,
    mods: u32,
    combo: Option<u32>,
    accuracy: f64,
    misses: u32,
) -> Result<PpSummary, CoreError> {
    calculate_with_mode_opt(
        beatmap_path.as_ref(),
        Some(mode),
        mods,
        combo,
        PpQuery::Accuracy { accuracy, misses },
    )
}

/// Calculates Star Rating and FC PP values for 100%, 99%, 98%, and 95% accuracy for an explicit play mode.
pub fn calculate_pp_breakdown_for_mode(
    beatmap_path: impl AsRef<Path>,
    mode: u8,
    mods: u32,
) -> Result<PpBreakdown, CoreError> {
    calculate_breakdown_with_mode_opt(beatmap_path.as_ref(), Some(mode), mods)
}

/// Calculates star rating and Akatsuki-parity PP from a local `.osu` beatmap file
/// using exact hit counts and the beatmap's native game mode.
pub fn calculate_pp_from_file_with_hits(
    beatmap_path: impl AsRef<Path>,
    mods: u32,
    combo: u32,
    hits: PpHitResults,
) -> Result<PpSummary, CoreError> {
    calculate_with_mode_opt(
        beatmap_path.as_ref(),
        None,
        mods,
        Some(combo),
        PpQuery::Hits(hits),
    )
}

/// Calculates star rating and Akatsuki-parity PP from a local `.osu` beatmap file
/// using accuracy, misses, and the beatmap's native game mode.
pub fn calculate_pp_from_file(
    beatmap_path: impl AsRef<Path>,
    mods: u32,
    combo: u32,
    accuracy: f64,
    misses: u32,
) -> Result<PpSummary, CoreError> {
    calculate_with_mode_opt(
        beatmap_path.as_ref(),
        None,
        mods,
        Some(combo),
        PpQuery::Accuracy { accuracy, misses },
    )
}

/// Calculates Star Rating and FC PP values for 100%, 99%, 98%, and 95% accuracy
/// using the beatmap's native game mode.
pub fn calculate_pp_breakdown(
    beatmap_path: impl AsRef<Path>,
    mods: u32,
) -> Result<PpBreakdown, CoreError> {
    calculate_breakdown_with_mode_opt(beatmap_path.as_ref(), None, mods)
}

/// Parses osu! mod short names (e.g. `"+HDHR"`, `"HDDT"`, `"EZ"`, `"AP"`) into a bitwise mod mask.
pub fn parse_mods_str(input: &str) -> u32 {
    let cleaned = input.trim().trim_start_matches('+').to_ascii_uppercase();
    if cleaned == "NM" || cleaned == "NOMOD" {
        return 0;
    }

    let mut mods: u32 = 0;
    let bytes = cleaned.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let bit = match pair {
            b"NF" => 1,
            b"EZ" => 2,
            b"HD" => 8,
            b"HR" => 16,
            b"SD" => 32,
            b"DT" => 64,
            b"RX" => 128,
            b"HT" => 256,
            b"NC" => 512 | 64,
            b"FL" => 1024,
            b"SO" => 4096,
            b"AP" => 8192,
            b"PF" => 16384 | 32,
            _ => 0,
        };
        mods |= bit;
    }
    mods
}

/// Formats a bitwise osu! mod mask into a compact label (e.g. `"+HDHR"` or `"NM"`).
pub fn format_mods(mods: u32) -> String {
    if mods == 0 {
        return "NM".to_string();
    }
    let mut out = String::from("+");
    if (mods & 1) != 0 {
        out.push_str("NF");
    }
    if (mods & 2) != 0 {
        out.push_str("EZ");
    }
    if (mods & 8) != 0 {
        out.push_str("HD");
    }
    if (mods & 16) != 0 {
        out.push_str("HR");
    }
    if (mods & 512) != 0 {
        out.push_str("NC");
    } else if (mods & 64) != 0 {
        out.push_str("DT");
    }
    if (mods & 256) != 0 {
        out.push_str("HT");
    }
    if (mods & 128) != 0 {
        out.push_str("RX");
    }
    if (mods & 8192) != 0 {
        out.push_str("AP");
    }
    // PF (Perfect) implies SD (Sudden Death); print PF instead of SD.
    if (mods & 16384) != 0 {
        out.push_str("PF");
    } else if (mods & 32) != 0 {
        out.push_str("SD");
    }
    if (mods & 1024) != 0 {
        out.push_str("FL");
    }
    if (mods & 4096) != 0 {
        out.push_str("SO");
    }
    if out.len() == 1 {
        return "NM".to_string();
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn write_temp_osu(prefix: &str, body: &str) -> PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "osu_aio_pp_{prefix}_{}_{}_{}.osu",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            seq
        ));
        std::fs::write(&path, body).unwrap();
        path
    }

    fn synthetic_osu_map() -> &'static str {
        "osu file format v14\n\
        [General]\n\
        AudioFilename: audio.mp3\n\
        Mode: 0\n\
        StackLeniency: 0.7\n\
        [Metadata]\n\
        Title: synthetic\n\
        Artist: akatsuki\n\
        Creator: akatsuki\n\
        Version: test\n\
        BeatmapID: 0\n\
        BeatmapSetID: -1\n\
        [Difficulty]\n\
        HPDrainRate: 5\n\
        CircleSize: 4\n\
        OverallDifficulty: 8\n\
        ApproachRate: 9\n\
        SliderMultiplier: 1.8\n\
        SliderTickRate: 1\n\
        [TimingPoints]\n\
        1000,333.333333333333,4,2,1,60,1,0\n\
        [HitObjects]\n\
        64,192,1000,5,0,0:0:0:0:\n\
        192,96,1120,1,0,0:0:0:0:\n\
        320,288,1240,1,0,0:0:0:0:\n\
        448,128,1360,1,0,0:0:0:0:\n\
        128,320,1480,1,0,0:0:0:0:\n\
        384,64,1600,1,0,0:0:0:0:\n\
        256,256,1720,2,0,L|384:256,1,120\n\
        400,180,2100,1,0,0:0:0:0:\n\
        120,120,2220,1,0,0:0:0:0:\n\
        300,300,2340,1,0,0:0:0:0:\n\
        480,140,2460,1,0,0:0:0:0:\n\
        80,300,2580,2,0,L|200:300,1,120\n\
        260,100,2960,1,0,0:0:0:0:\n\
        420,260,3080,1,0,0:0:0:0:\n\
        140,200,3200,1,0,0:0:0:0:\n\
        360,80,3320,1,0,0:0:0:0:\n\
        200,320,3440,1,0,0:0:0:0:\n\
        440,180,3560,1,0,0:0:0:0:\n\
        100,100,3680,1,0,0:0:0:0:\n\
        256,192,3900,12,0,5200,0:0:0:0:\n"
    }

    #[test]
    fn parse_and_format_mods() {
        assert_eq!(parse_mods_str("+HDHR"), 8 | 16);
        assert_eq!(parse_mods_str("HDDT"), 8 | 64);
        assert_eq!(parse_mods_str("+HDNC"), 8 | 64 | 512);
        assert_eq!(parse_mods_str("+AP"), 8192);
        assert_eq!(parse_mods_str("+HDAP"), 8 | 8192);
        assert_eq!(format_mods(8 | 16), "+HDHR");
        assert_eq!(format_mods(0), "NM");
        assert_eq!(format_mods(128), "+RX");
        assert_eq!(format_mods(8 | 128), "+HDRX");
        assert_eq!(format_mods(8192), "+AP");
        assert_eq!(format_mods(8 | 8192), "+HDAP");
        assert_eq!(format_mods(32), "+SD");
        assert_eq!(format_mods(16384 | 32), "+PF");
        assert_eq!(format_mods(parse_mods_str("+HDPF")), "+HDPF");
        assert_eq!(format_mods(parse_mods_str("HRRX")), "+HRRX");
    }

    #[test]
    fn akatsuki_calculator_dispatch_matrix() {
        let rx = MOD_RELAX as u32;
        let ap = MOD_AUTOPILOT as u32;
        let key4 = 1u32 << 15;
        let hdhr = 8 | 16;

        for mode in 0u8..=3 {
            assert_eq!(select_pp_calculator(mode, 0), PpCalculatorKind::Vanilla);
            assert_eq!(select_pp_calculator(mode, hdhr), PpCalculatorKind::Vanilla);
            assert_eq!(select_pp_calculator(mode, key4), PpCalculatorKind::Vanilla);
            assert_eq!(
                select_pp_calculator(mode, ap),
                PpCalculatorKind::RelaxOrAutopilot
            );
            assert_eq!(
                select_pp_calculator(mode, 8 | ap),
                PpCalculatorKind::RelaxOrAutopilot
            );
            assert_eq!(
                select_pp_calculator(mode, rx | ap),
                if mode == 0 {
                    PpCalculatorKind::StandardRelax
                } else {
                    PpCalculatorKind::RelaxOrAutopilot
                }
            );
        }

        assert_eq!(select_pp_calculator(0, rx), PpCalculatorKind::StandardRelax);
        assert_eq!(
            select_pp_calculator(0, 8 | rx),
            PpCalculatorKind::StandardRelax
        );
        assert_eq!(
            select_pp_calculator(1, rx),
            PpCalculatorKind::RelaxOrAutopilot
        );
        assert_eq!(
            select_pp_calculator(2, rx),
            PpCalculatorKind::RelaxOrAutopilot
        );
        assert_eq!(
            select_pp_calculator(3, rx),
            PpCalculatorKind::RelaxOrAutopilot
        );
    }

    #[test]
    fn classic_pp_with_hits_distinguishes_ss_from_choke() {
        let path = write_temp_osu(
            "hits",
            "osu file format v14\n\
            [General]\nMode: 0\n\
            [Metadata]\nTitle: PP Test\nArtist: QA\nCreator: QA\nVersion: Normal\n\
            [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\n\
            [HitObjects]\n\
            64,192,1000,1,0,0:0:0:0:\n\
            448,192,1250,1,0,0:0:0:0:\n\
            64,192,1500,1,0,0:0:0:0:\n\
            448,192,1750,1,0,0:0:0:0:\n",
        );

        let ss = calculate_pp_from_file_with_hits(
            &path,
            0,
            4,
            PpHitResults {
                n300: 4,
                ..Default::default()
            },
        )
        .unwrap();
        let choke = calculate_pp_from_file_with_hits(
            &path,
            0,
            2,
            PpHitResults {
                n300: 2,
                n100: 1,
                misses: 1,
                ..Default::default()
            },
        )
        .unwrap();

        let _ = std::fs::remove_file(&path);
        assert!(ss.pp > 0.0);
        assert!(
            ss.pp > choke.pp,
            "expected SS ({}) > choke ({})",
            ss.pp,
            choke.pp
        );
    }

    #[test]
    fn vanilla_legacy_total_score_affects_slider_break_estimation() {
        let path = write_temp_osu("legacy_score", synthetic_osu_map());
        let without_score = calculate_pp_for_mode_with_hits(
            &path,
            0,
            0,
            10,
            PpHitResults {
                n300: 18,
                n100: 1,
                misses: 1,
                legacy_total_score: None,
                ..Default::default()
            },
        )
        .unwrap();
        let with_low_score = calculate_pp_for_mode_with_hits(
            &path,
            0,
            0,
            10,
            PpHitResults {
                n300: 18,
                n100: 1,
                misses: 1,
                legacy_total_score: Some(2_000),
                ..Default::default()
            },
        )
        .unwrap();
        let with_high_score = calculate_pp_for_mode_with_hits(
            &path,
            0,
            0,
            10,
            PpHitResults {
                n300: 18,
                n100: 1,
                misses: 1,
                legacy_total_score: Some(15_000),
                ..Default::default()
            },
        )
        .unwrap();
        let _ = std::fs::remove_file(&path);

        assert!(without_score.pp.is_finite() && without_score.pp > 0.0);
        assert!(with_low_score.pp.is_finite() && with_low_score.pp > 0.0);
        assert!(with_high_score.pp.is_finite() && with_high_score.pp > 0.0);
        assert!(
            (with_low_score.pp - with_high_score.pp).abs() > 1e-6
                || (without_score.pp - with_low_score.pp).abs() > 1e-6,
            "expected legacy_total_score to influence slider-break estimation: none={} low={} high={}",
            without_score.pp,
            with_low_score.pp,
            with_high_score.pp
        );
    }

    #[test]
    fn vanilla_mania_convert_key_mod_and_320_200_counts() {
        let path = write_temp_osu("mania_convert", synthetic_osu_map());
        let key4 = 1u32 << 15;

        let default_keys = calculate_pp_for_mode(&path, 3, 0, 999, 100.0, 0).unwrap();
        let four_keys = calculate_pp_for_mode(&path, 3, key4, 999, 100.0, 0).unwrap();
        let good_ratio = calculate_pp_for_mode_with_hits(
            &path,
            3,
            0,
            0,
            PpHitResults {
                n_geki: 15,
                n300: 3,
                n_katu: 1,
                n100: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let weak_ratio = calculate_pp_for_mode_with_hits(
            &path,
            3,
            0,
            0,
            PpHitResults {
                n_geki: 4,
                n300: 4,
                n_katu: 6,
                n100: 4,
                n50: 1,
                misses: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let _ = std::fs::remove_file(&path);

        assert!(default_keys.stars > 0.0 && default_keys.pp > 0.0);
        assert!(four_keys.stars > 0.0 && four_keys.pp > 0.0);
        assert!(
            (default_keys.stars - four_keys.stars).abs() > 1e-4
                || default_keys.max_combo != four_keys.max_combo,
            "expected KEY_4 convert to differ from default keys"
        );
        assert!(
            good_ratio.pp > weak_ratio.pp,
            "expected higher 320/200 ratio ({}) > lower ({})",
            good_ratio.pp,
            weak_ratio.pp
        );
    }

    #[test]
    fn standard_relax_uses_akatsuki_osu_2019_formula() {
        let path = write_temp_osu("std_rx", synthetic_osu_map());
        let rx = MOD_RELAX as u32;

        let vanilla_ss = calculate_pp_for_mode_with_hits(
            &path,
            0,
            0,
            22,
            PpHitResults {
                n300: 20,
                ..Default::default()
            },
        )
        .unwrap();
        let rx_ss = calculate_pp_for_mode_with_hits(
            &path,
            0,
            rx,
            22,
            PpHitResults {
                n300: 20,
                ..Default::default()
            },
        )
        .unwrap();
        let rx_choke = calculate_pp_for_mode_with_hits(
            &path,
            0,
            rx,
            10,
            PpHitResults {
                n300: 17,
                n100: 2,
                misses: 1,
                ..Default::default()
            },
        )
        .unwrap();
        let rx_hd = calculate_pp_for_mode(&path, 0, rx | 8, 22, 100.0, 0).unwrap();
        let rx_dt = calculate_pp_for_mode(&path, 0, rx | 64, 22, 100.0, 0).unwrap();
        let bd = calculate_pp_breakdown_for_mode(&path, 0, rx).unwrap();
        let p98 = calculate_pp_for_mode(&path, 0, rx, rx_ss.max_combo, 98.0, 0).unwrap();

        // Edge cases that would underflow without safe clamping:
        let zero_acc = calculate_pp_for_mode(&path, 0, rx, 0, 0.0, 0).unwrap();
        let acc_with_misses = calculate_pp_for_mode(&path, 0, rx, 10, 100.0, 2).unwrap();
        let all_miss = calculate_pp_for_mode(&path, 0, rx, 0, 0.0, 999).unwrap();

        let tiny_path = write_temp_osu(
            "tiny",
            "osu file format v14\n[General]\nMode: 0\n\
            [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\n\
            [HitObjects]\n256,192,1000,1,0,0:0:0:0:\n",
        );
        let tiny_bd = calculate_pp_breakdown_for_mode(&tiny_path, 0, rx).unwrap();
        let empty_path = write_temp_osu(
            "empty",
            "osu file format v14\n[General]\nMode: 0\n\
            [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\n\
            [HitObjects]\n",
        );
        let empty_rx = calculate_pp_for_mode(&empty_path, 0, rx, 0, 100.0, 0).unwrap();

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&tiny_path);
        let _ = std::fs::remove_file(&empty_path);

        assert!(rx_ss.pp > 0.0 && rx_ss.stars > 0.0);
        assert!(
            (rx_ss.pp - vanilla_ss.pp).abs() > 1e-3,
            "expected Akatsuki RX PP ({}) to differ from Vanilla PP ({})",
            rx_ss.pp,
            vanilla_ss.pp
        );
        assert!(rx_ss.pp > rx_choke.pp);
        assert!(
            rx_hd.pp > rx_ss.pp,
            "expected HD RX ({}) > NM RX ({})",
            rx_hd.pp,
            rx_ss.pp
        );
        assert!(
            rx_dt.pp > rx_ss.pp,
            "expected DT RX ({}) > NM RX ({})",
            rx_dt.pp,
            rx_ss.pp
        );
        assert!(
            bd.pp_100 >= bd.pp_99 && bd.pp_99 >= bd.pp_98 && bd.pp_98 >= bd.pp_95 && bd.pp_95 > 0.0,
            "expected monotonic RX breakdown: {bd:?}"
        );
        assert!(
            (bd.pp_98 - p98.pp).abs() < 1e-3,
            "expected breakdown 98% ({}) to match direct calc ({})",
            bd.pp_98,
            p98.pp
        );
        assert!(zero_acc.pp.is_finite());
        assert!(acc_with_misses.pp.is_finite());
        assert!(all_miss.pp.is_finite());
        assert_eq!(tiny_bd.pp_100, 0.0);
        assert_eq!(empty_rx.pp, 0.0);
    }

    #[test]
    fn relax_taiko_catch_and_autopilot_dispatch() {
        let path = write_temp_osu("rx_ap_other", synthetic_osu_map());
        let rx = MOD_RELAX as u32;
        let ap = MOD_AUTOPILOT as u32;

        let taiko_rx = calculate_pp_for_mode(&path, 1, rx, 20, 99.0, 0).unwrap();
        let catch_rx = calculate_pp_for_mode(&path, 2, rx, 20, 99.0, 0).unwrap();
        let std_ap = calculate_pp_for_mode(&path, 0, ap, 22, 99.0, 0).unwrap();
        let ap_bd = calculate_pp_breakdown_for_mode(&path, 0, ap).unwrap();
        let _ = std::fs::remove_file(&path);

        assert!(taiko_rx.stars.is_finite() && taiko_rx.pp.is_finite() && taiko_rx.stars > 0.0);
        assert!(catch_rx.stars.is_finite() && catch_rx.pp.is_finite() && catch_rx.stars > 0.0);
        assert!(std_ap.stars.is_finite() && std_ap.pp.is_finite() && std_ap.pp > 0.0);
        assert!(
            ap_bd.pp_100 >= ap_bd.pp_99 && ap_bd.pp_99 >= ap_bd.pp_98 && ap_bd.pp_98 >= ap_bd.pp_95
        );
    }

    #[test]
    fn suspicious_beatmap_rejected_for_all_calculators() {
        let path = write_temp_osu(
            "suspicious",
            "osu file format v14\n\
            [General]\nMode: 0\n\
            [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\n\
            [HitObjects]\n\
            64,192,1000,1,0,0:0:0:0:\n\
            448,192,90000000,1,0,0:0:0:0:\n",
        );
        let rx = MOD_RELAX as u32;
        let ap = MOD_AUTOPILOT as u32;

        let err_v = calculate_pp_for_mode(&path, 0, 0, 1, 100.0, 0);
        let err_rx = calculate_pp_for_mode(&path, 0, rx, 1, 100.0, 0);
        let err_ap = calculate_pp_for_mode(&path, 0, ap, 1, 100.0, 0);
        let _ = std::fs::remove_file(&path);

        assert!(matches!(err_v, Err(CoreError::Pp(ref m)) if m.contains("suspicious")));
        assert!(matches!(err_rx, Err(CoreError::Pp(ref m)) if m.contains("suspicious")));
        assert!(matches!(err_ap, Err(CoreError::Pp(ref m)) if m.contains("suspicious")));
    }

    #[test]
    fn optional_combo_defaults_to_full_combo_for_all_calculators() {
        let path = write_temp_osu("opt_combo", synthetic_osu_map());
        let rx = MOD_RELAX as u32;
        let ap = MOD_AUTOPILOT as u32;

        for mods in [0u32, rx, ap] {
            let fc = calculate_pp_for_mode_optional_combo(&path, 0, mods, None, 98.5, 0).unwrap();
            let low =
                calculate_pp_for_mode_optional_combo(&path, 0, mods, Some(1), 98.5, 0).unwrap();
            assert!(
                fc.pp.is_finite() && fc.pp > 0.0,
                "mods={mods} fc.pp={}",
                fc.pp
            );
            assert!(
                fc.pp >= low.pp,
                "optional combo=None must not compute 0-combo penalty (mods={mods} fc={} low={})",
                fc.pp,
                low.pp
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn checked_beatmap_verifies_md5_rejects_bad_inputs_and_is_immutable() {
        let valid_text = synthetic_osu_map();
        let valid_md5 = crate::auth::md5_hex(valid_text.as_bytes());
        let path = write_temp_osu("checked_snap", valid_text);

        let missing_path = path.with_file_name("definitely_missing_checked_snap.osu");
        assert!(matches!(
            CheckedBeatmap::from_file_verified(&missing_path, &valid_md5),
            Err(BeatmapLoadError::Missing)
        ));
        assert!(matches!(
            CheckedBeatmap::from_file_verified(&path, "id:101"),
            Err(BeatmapLoadError::Invalid(ref m)) if m.contains("invalid expected beatmap MD5")
        ));
        let wrong_md5 = "00000000000000000000000000000000";
        assert!(matches!(
            CheckedBeatmap::from_file_verified(&path, wrong_md5),
            Err(BeatmapLoadError::Md5Mismatch)
        ));

        #[cfg(unix)]
        {
            let link_path = path.with_file_name(format!(
                "osu_aio_pp_checked_link_{}.osu",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&link_path);
            std::os::unix::fs::symlink(&path, &link_path).unwrap();
            let link_err = CheckedBeatmap::from_file_verified(&link_path, &valid_md5);
            let _ = std::fs::remove_file(&link_path);
            assert!(matches!(
                link_err,
                Err(BeatmapLoadError::Invalid(ref m)) if m.contains("not a regular file")
            ));
        }

        // Uppercase hex MD5 is accepted and normalized to lowercase.
        let checked =
            CheckedBeatmap::from_file_verified(&path, &valid_md5.to_ascii_uppercase()).unwrap();
        assert_eq!(checked.md5(), valid_md5);

        let rx = MOD_RELAX as u32;
        let v_before = checked.calculate_for_mode(0, 0, 22, 99.0, 0).unwrap();
        let rx_before = checked.calculate_for_mode(0, rx, 22, 99.0, 0).unwrap();

        // Overwriting the file on disk after verification must not affect the snapshot.
        std::fs::write(
            &path,
            valid_text.replace("HPDrainRate: 5", "HPDrainRate: 9"),
        )
        .unwrap();
        let v_after = checked.calculate_for_mode(0, 0, 22, 99.0, 0).unwrap();
        let rx_after = checked.calculate_for_mode(0, rx, 22, 99.0, 0).unwrap();
        let _ = std::fs::remove_file(&path);

        assert!((v_before.pp - v_after.pp).abs() < 1e-12);
        assert!((rx_before.pp - rx_after.pp).abs() < 1e-12);
    }

    #[test]
    fn checked_beatmap_diff_cache_matches_uncached_bit_for_bit() {
        let bytes = synthetic_osu_map().as_bytes().to_vec();
        let md5 = crate::auth::md5_hex(&bytes);
        let rx = MOD_RELAX as u32;
        let ap = MOD_AUTOPILOT as u32;
        let key4 = 1u32 << 15; // Mania 4K mod
        let checked = CheckedBeatmap::from_bytes_verified(bytes.clone(), &md5).unwrap();

        let cases = [
            (0u8, 0u32),
            (0u8, 8 | 64),
            (0u8, rx),
            (0u8, rx | 8 | 16),
            (0u8, ap),
            (1u8, 0u32),
            (1u8, rx),
            (2u8, 0u32),
            (2u8, 16),
            (3u8, key4),
            (3u8, key4 | 64),
        ];

        for (mode, mods) in cases {
            let cold = checked.calculate_for_mode(mode, mods, 18, 98.5, 1).unwrap();
            let warm = checked.calculate_for_mode(mode, mods, 18, 98.5, 1).unwrap();
            let fresh = CheckedBeatmap::from_bytes_verified(bytes.clone(), &md5)
                .unwrap()
                .calculate_for_mode(mode, mods, 18, 98.5, 1)
                .unwrap();
            assert_eq!(
                cold.stars.to_bits(),
                warm.stars.to_bits(),
                "mode={mode} mods={mods}"
            );
            assert_eq!(
                cold.pp.to_bits(),
                warm.pp.to_bits(),
                "mode={mode} mods={mods}"
            );
            assert_eq!(cold.max_combo, warm.max_combo, "mode={mode} mods={mods}");
            assert_eq!(
                cold.stars.to_bits(),
                fresh.stars.to_bits(),
                "mode={mode} mods={mods}"
            );
            assert_eq!(
                cold.pp.to_bits(),
                fresh.pp.to_bits(),
                "mode={mode} mods={mods}"
            );

            let bd_cold = checked.calculate_breakdown_for_mode(mode, mods).unwrap();
            let bd_warm = checked.calculate_breakdown_for_mode(mode, mods).unwrap();
            assert_eq!(bd_cold.pp_100.to_bits(), bd_warm.pp_100.to_bits());
            assert_eq!(bd_cold.pp_99.to_bits(), bd_warm.pp_99.to_bits());
            assert_eq!(bd_cold.pp_98.to_bits(), bd_warm.pp_98.to_bits());
            assert_eq!(bd_cold.pp_95.to_bits(), bd_warm.pp_95.to_bits());
        }
    }
}
