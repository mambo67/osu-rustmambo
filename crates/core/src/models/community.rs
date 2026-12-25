use serde::{Deserialize, Serialize};
use sqlx::FromRow;

/// Public clan summary shown in clan leaderboards and on profiles.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ClanSummary {
    pub id: i64,
    pub name: String,
    pub tag: String,
    pub description: String,
    pub owner_id: i64,
    pub owner_username: String,
    pub member_count: i64,
    pub total_pp: f64,
    pub created_at: String,
}

/// Public clan member row (never includes email).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ClanMemberEntry {
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub privileges: i64,
    pub clan_role: String,
    pub pp: f64,
    pub joined_at: String,
}

/// Public chat channel stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ChannelRecord {
    pub name: String,
    pub topic: String,
    pub auto_join: i64,
}

/// Server-wide summary counts displayed on the dashboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerOverviewStats {
    pub registered_users: i64,
    pub total_scores: i64,
    pub total_beatmaps: i64,
}

/// Match history list row.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct MatchHistoryEntry {
    pub id: i64,
    pub room_id: i64,
    pub name: String,
    pub mode: i64,
    pub team_type: i64,
    pub win_condition: i64,
    pub game_count: i64,
    pub started_at: String,
    pub ended_at: Option<String>,
}

/// One played game inside a match.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct MatchGameEntry {
    pub id: i64,
    pub match_id: i64,
    pub beatmap_id: i64,
    pub beatmap_md5: String,
    pub beatmap_name: String,
    pub mode: i64,
    pub mods: i64,
    pub freemods: i64,
    pub played_at: String,
}

/// One player's score in a match game (never carries email).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct MatchScoreEntry {
    pub id: i64,
    pub game_id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub slot: i64,
    pub team: i64,
    pub mods: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub passed: i64,
}

/// Score row input for persisting a finished multiplayer game.
#[derive(Debug, Clone)]
pub struct NewMatchScore {
    pub user_id: i64,
    pub slot: i64,
    pub team: i64,
    pub mods: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub passed: bool,
}

/// Multiplayer match score entry belonging to a specific user (for account export).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserMatchScoreRecord {
    pub id: i64,
    pub game_id: i64,
    pub match_id: i64,
    pub match_name: String,
    pub beatmap_md5: String,
    pub beatmap_name: String,
    pub slot: i64,
    pub team: i64,
    pub mods: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub passed: i64,
    pub started_at: String,
}

/// Beatmap rank request submitted by a user (for account export).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserRankRequestRecord {
    pub id: i64,
    pub beatmap_md5: String,
    pub target_status: i64,
    pub note: String,
    pub status: String,
    pub created_at: String,
    pub reviewed_at: Option<String>,
}
