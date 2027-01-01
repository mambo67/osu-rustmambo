//! Core domain models, configuration, authentication, SQLite storage, and PP calculation.

pub mod accuracy;
pub mod auth;
pub mod config;
pub mod db;
#[cfg(osu_test_failpoints)]
pub mod failpoints;
pub mod medals;
pub mod models;
pub mod pp;
pub mod replay;
pub mod rijndael256;

pub use config::{is_valid_discord_webhook_url, ServerConfig};
pub use db::{Database, StandingsScope};
pub use medals::{evaluate_medals, medal_by_id, MedalEntry, MedalScoreInput, MEDAL_CATALOG};
pub use models::{
    is_admin_or_owner, is_any_staff, is_nominator_or_staff, is_owner, is_relax_mod,
    is_score_ranking_eligible, is_score_rx_ranking_eligible, is_supporter_or_higher,
    privileges_for_role, role_from_privileges, AdminAuditEntry, BeatmapDifficulty, BeatmapRecord,
    BeatmapScoreEntry, BeatmapSearchRow, ChannelRecord, ClanMemberEntry, ClanSummary, FriendEntry,
    GradeCounts, LeaderboardEntry, LegacyReverifyCandidate, MatchGameEntry, MatchHistoryEntry,
    MatchScoreEntry, NewMatchScore, NewScoreInput, PpRecalcScoreRow, RankHistoryPoint,
    RankRequestEntry, RecentScoreActivity, ReplayScoreMetadata, ScoreDetail, ScoreFlagEntry,
    ScoreSubmissionOutcome, ServerOverviewStats, UserRecord, UserScoreEntry, UserStatsRecord,
    MOD_AUTOPILOT, MOD_RELAX, PRIV_ADMIN, PRIV_BAT, PRIV_DEVELOPER, PRIV_FULL_OWNER, PRIV_MOD,
    PRIV_OWNER, PRIV_PLAYER, PRIV_SUPPORTER, UNRANKED_MODS_MASK, UNRANKED_RX_MODS_MASK,
};
pub use pp::{
    calculate_pp_breakdown, calculate_pp_breakdown_for_mode, calculate_pp_for_mode,
    calculate_pp_for_mode_optional_combo, calculate_pp_for_mode_with_hits, calculate_pp_from_file,
    calculate_pp_from_file_with_hits, format_mods, parse_mods_str, select_pp_calculator,
    BeatmapLoadError, CheckedBeatmap, PpBreakdown, PpCalculatorKind, PpHitResults, PpSummary,
};
pub use replay::{
    encode_osr_file, evaluate_replay_heuristics, simulate_replay_against_beatmap,
    simulate_replay_against_checked_beatmap, verify_replay_payload, ExpectedReplayMeta,
    HeuristicFlag, ReplayError, ReplayFrame, ReplaySimulationResult, ReplayVerificationTier,
    VerifiedReplay,
};

use thiserror::Error;

/// Top-level errors produced by the core crate.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config parse error: {0}")]
    Config(#[from] toml::de::Error),
    #[error("password hashing error: {0}")]
    PasswordHash(String),
    #[error("username or email already exists")]
    UserAlreadyExists,
    #[error("invalid username or password")]
    InvalidCredentials,
    #[error("validation error: {0}")]
    Validation(String),
    #[error("pp calculation error: {0}")]
    Pp(String),
}
