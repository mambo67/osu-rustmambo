use serde::{Deserialize, Serialize};
use sqlx::FromRow;

/// Persistent user account record.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserRecord {
    pub id: i64,
    pub username: String,
    pub safe_name: String,
    pub email: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub privileges: i64,
    pub country: String,
    #[sqlx(default)]
    pub bio: String,
    #[sqlx(default)]
    pub restricted: i64,
    pub created_at: String,
}

/// One friend row for the web friends list (never carries `email`).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct FriendEntry {
    pub id: i64,
    pub username: String,
    pub country: String,
    pub privileges: i64,
    pub mutual: bool,
}

/// One daily rank/PP snapshot point for the profile history graph.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RankHistoryPoint {
    pub day: String,
    pub global_rank: Option<i64>,
    pub pp: f64,
    pub accuracy: f64,
}

/// Mode-specific player statistics stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserStatsRecord {
    pub user_id: i64,
    pub mode: i64,
    pub total_score: i64,
    pub ranked_score: i64,
    pub playcount: i64,
    pub accuracy: f64,
    pub pp: f64,
}

/// Public leaderboard row combining user identity and stats.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct LeaderboardEntry {
    pub rank: Option<i64>,
    pub ranking_eligible: bool,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub privileges: i64,
    pub mode: i64,
    pub pp: f64,
    pub accuracy: f64,
    pub playcount: i64,
    pub ranked_score: i64,
    pub total_score: i64,
    #[sqlx(default)]
    pub clan_tag: Option<String>,
}

/// Counts of a player's best ranking-eligible grades (osu! profile style):
/// `XH -> ssh`, `X -> ss`, `SH -> sh`, `S -> s`, `A -> a`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct GradeCounts {
    pub ssh: i64,
    pub ss: i64,
    pub sh: i64,
    pub s: i64,
    pub a: i64,
}

/// One admin audit log row (actor username joined for display).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AdminAuditEntry {
    pub id: i64,
    pub actor_id: i64,
    pub actor_username: String,
    pub action: String,
    pub target_type: String,
    pub target_id: String,
    pub details: String,
    pub created_at: String,
}
