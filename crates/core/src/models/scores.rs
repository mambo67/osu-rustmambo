use super::UserStatsRecord;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

/// Full public detail for one score (`GET /api/scores/{id}`; never `email`).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ScoreDetail {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub beatmap_md5: String,
    pub beatmap_set_id: Option<i64>,
    pub beatmap_title: String,
    pub beatmap_artist: Option<String>,
    pub beatmap_version: String,
    pub beatmap_stars: Option<f64>,
    pub beatmap_max_combo: Option<i64>,
    pub beatmap_status: Option<i64>,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub status: i64,
    pub verification_status: String,
    pub created_at: String,
    #[serde(skip)]
    pub replay_hash: Option<String>,
}

/// Cached beatmap metadata stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapRecord {
    pub id: i64,
    pub set_id: i64,
    pub md5: String,
    pub title: String,
    pub artist: String,
    pub version: String,
    pub creator: String,
    pub mode: i64,
    pub status: i64,
    pub stars: f64,
    pub bpm: f64,
    pub max_combo: i64,
}

/// Public beatmap browser/search row. Contains cached map metadata only,
/// plus the number of scores stored on this server for the map.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapSearchRow {
    pub id: i64,
    pub set_id: i64,
    pub md5: String,
    pub title: String,
    pub artist: String,
    pub version: String,
    pub creator: String,
    pub mode: i64,
    pub status: i64,
    pub stars: f64,
    pub bpm: f64,
    pub max_combo: i64,
    pub score_count: i64,
}

/// Public difficulty entry for the beatmap difficulty switcher: every cached
/// difficulty of one beatmapset, public metadata only.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapDifficulty {
    pub id: i64,
    pub set_id: i64,
    pub md5: String,
    pub version: String,
    pub mode: i64,
    pub status: i64,
    pub stars: f64,
    pub bpm: f64,
    pub max_combo: i64,
}

/// Beatmap leaderboard row joined with player username.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapScoreEntry {
    pub map_rank: i64,
    pub country: String,
    pub accuracy: f64,
    pub grade: String,
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub score: i64,
    pub max_combo: i64,
    pub count_50: i64,
    pub count_100: i64,
    pub count_300: i64,
    pub count_miss: i64,
    pub count_katu: i64,
    pub count_geki: i64,
    pub perfect: i64,
    pub mods: i64,
    pub pp: f64,
    pub verification_status: String,
    pub created_at: String,
    #[serde(skip)]
    pub replay_hash: Option<String>,
}

/// Score entry displayed on a user's Web UI profile.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserScoreEntry {
    pub id: i64,
    pub beatmap_md5: String,
    pub beatmap_set_id: Option<i64>,
    pub beatmap_title: String,
    pub beatmap_version: String,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub status: i64,
    pub verification_status: String,
    pub ranking_eligible: bool,
    pub created_at: String,
    #[serde(skip)]
    pub replay_hash: Option<String>,
}

/// Public recent ranking-eligible score activity shown on the community homepage.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RecentScoreActivity {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub beatmap_md5: String,
    pub beatmap_set_id: Option<i64>,
    pub beatmap_title: String,
    pub beatmap_version: String,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub verification_status: String,
    pub ranking_eligible: bool,
    pub created_at: String,
    #[sqlx(default)]
    pub clan_tag: Option<String>,
    #[serde(skip)]
    pub replay_hash: Option<String>,
}

/// Public score metadata used to package raw LZMA replay frames as a `.osr` file download.
#[derive(Debug, Clone, FromRow)]
pub struct ReplayScoreMetadata {
    pub id: i64,
    #[sqlx(default)]
    pub user_id: i64,
    #[sqlx(default)]
    pub user_restricted: bool,
    pub mode: i64,
    pub beatmap_md5: String,
    pub username: String,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_geki: i64,
    pub count_katu: i64,
    pub count_miss: i64,
    pub score: i64,
    pub max_combo: i64,
    pub perfect: i64,
    pub mods: i64,
    pub replay_hash: Option<String>,
}

/// Parameters for persisting a newly submitted play.
#[derive(Debug, Clone)]
pub struct NewScoreInput {
    pub user_id: i64,
    pub beatmap_md5: String,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub count_katu: i64,
    pub count_geki: i64,
    pub perfect: bool,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub passed: bool,
    pub beatmap_ranked: bool,
    pub verification_status: String,
    pub replay_hash: Option<String>,
}

/// Updated player summary returned after saving a submitted score.
#[derive(Debug, Clone)]
pub struct ScoreSubmissionOutcome {
    pub score_id: i64,
    pub is_new_best: bool,
    pub old_rank: i32,
    pub new_rank: i32,
    pub old_pp: f64,
    pub new_pp: f64,
    pub old_ranked_score: i64,
    pub new_ranked_score: i64,
    pub old_total_score: i64,
    pub old_accuracy: f64,
    pub new_accuracy: f64,
    pub stats: UserStatsRecord,
    pub duplicate: bool,
    pub duplicate_repair_eligible: bool,
    pub flags_recorded: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RankRequestEntry {
    pub id: i64,
    pub beatmap_md5: String,
    pub beatmap_id: i64,
    pub beatmap_set_id: i64,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub stars: f64,
    pub mode: i64,
    pub current_status: i64,
    pub target_status: i64,
    pub note: String,
    pub requested_by: i64,
    pub requester_username: String,
    pub status: String,
    pub created_at: String,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ScoreFlagEntry {
    pub id: i64,
    pub score_id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub user_restricted: bool,
    pub user_role: String,
    pub beatmap_md5: String,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub mode: i64,
    pub mods: i64,
    pub pp: f64,
    pub accuracy: f64,
    pub max_combo: i64,
    pub grade: String,
    pub has_replay: bool,
    pub flag_type: String,
    pub severity: String,
    pub details: String,
    pub status: String,
    pub created_at: String,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<String>,
    #[serde(skip)]
    pub replay_hash: Option<String>,
}

/// Minimal score columns required to recompute classic osu!stable PP from a `.osu` file.
#[derive(Debug, Clone, FromRow)]
pub struct PpRecalcScoreRow {
    pub id: i64,
    pub user_id: i64,
    pub mode: i64,
    pub mods: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_geki: i64,
    pub count_katu: i64,
    pub count_miss: i64,
}

/// Candidate legacy `structural_only` score joined with user and cached native beatmap metadata
/// for staff-triggered replay re-verification.
#[derive(Debug, Clone, FromRow)]
pub struct LegacyReverifyCandidate {
    pub score_id: i64,
    pub user_id: i64,
    pub username: String,
    pub beatmap_id: i64,
    pub beatmap_md5: String,
    pub beatmap_status: i64,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_geki: i64,
    pub count_katu: i64,
    pub count_miss: i64,
    pub mods: i64,
    pub replay_hash: Option<String>,
}
