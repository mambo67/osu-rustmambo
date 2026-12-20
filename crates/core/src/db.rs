use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::auth::{hash_plaintext_password, to_safe_name};
use crate::medals::{evaluate_medals, medal_by_id, MedalEntry, MedalScoreInput};
use crate::models::{
    is_relax_mod, is_score_ranking_eligible, is_score_rx_ranking_eligible, AdminAuditEntry,
    BeatmapDifficulty, BeatmapRecord, BeatmapScoreEntry, BeatmapSearchRow, ChannelRecord,
    ClanMemberEntry, ClanSummary, FriendEntry, GradeCounts, LeaderboardEntry, MatchGameEntry,
    MatchHistoryEntry, MatchScoreEntry, NewMatchScore, NewScoreInput, RankHistoryPoint,
    RankRequestEntry, RecentScoreActivity, ReplayScoreMetadata, ScoreDetail, ScoreFlagEntry,
    ScoreSubmissionOutcome, ServerOverviewStats, UserRecord, UserScoreEntry, UserStatsRecord,
    PRIV_FULL_OWNER, PRIV_PLAYER,
};
use crate::CoreError;

// Preserve legacy PBs without cached metadata. Known maps require Ranked or Approved
// for competitive results. Map-local PBs on Qualified/Loved remain visible.
const LOCAL_PB: &str =
    "(s.status = 2 AND (s.mods & 549464192) = 0 AND s.verification_status = 'simulated_verified')";
const LOCAL_RX_PB: &str = "(s.mode = 0 AND s.status = 2 AND (s.mods & 128) != 0 AND (s.mods & 549464064) = 0 AND s.verification_status = 'cursor_simulated')";

fn competitive_predicate(local: &str, alias: &str) -> String {
    let pb = local.replace("s.", &format!("{alias}."));
    format!("({pb} AND NOT EXISTS (SELECT 1 FROM beatmaps bm WHERE bm.md5 = {alias}.beatmap_md5 AND bm.status NOT IN (2,3)))")
}

static VANILLA_SQL: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| competitive_predicate(LOCAL_PB, "s"));
static RELAX_SQL: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| competitive_predicate(LOCAL_RX_PB, "s"));

fn compute_weighted_pp_and_acc(top_scores: &[(f64, f64)]) -> (f64, f64) {
    let mut weighted_pp = 0.0_f64;
    let mut weighted_acc_num = 0.0_f64;
    let mut weighted_acc_den = 0.0_f64;
    for (idx, (pp, acc)) in top_scores.iter().enumerate() {
        let weight = 0.95_f64.powi(idx as i32);
        weighted_pp += pp * weight;
        weighted_acc_num += acc * weight;
        weighted_acc_den += weight;
    }
    let accuracy = if weighted_acc_den > 0.0 {
        weighted_acc_num / weighted_acc_den
    } else {
        100.0
    };
    (weighted_pp, accuracy)
}

/// Scope filter for in-game beatmap standings tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandingsScope {
    Global,
    /// Requester + their friends (`user_friends`).
    Friends(i64),
    /// Players whose `UPPER(country)` matches (already uppercased).
    Country(String),
}

#[derive(sqlx::FromRow)]
pub struct PlayerMatch {
    pub id: i64,
    pub username: String,
    pub country: String,
    pub privileges: i64,
    pub pp: f64,
    pub global_rank: Option<i64>,
}

pub fn is_valid_email(email: &str) -> bool {
    if email.len() > 254 || email.chars().any(char::is_whitespace) {
        return false;
    }
    let mut parts = email.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || !domain.contains('.') {
        return false;
    }
    domain
        .split('.')
        .all(|label| !label.is_empty() && !label.starts_with('.') && !label.ends_with('.'))
}

/// Async SQLite database wrapper with embedded migrations.
#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
}

impl Database {
    /// Connects to SQLite, creates the database file if missing, enables WAL, and runs migrations.
    pub async fn connect(database_url: &str) -> Result<Self, CoreError> {
        if let Some(file_path) = database_url.strip_prefix("sqlite://") {
            if let Some(parent) = Path::new(file_path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
        }

        let options = SqliteConnectOptions::from_str(database_url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_secs(5))
            .foreign_keys(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(options)
            .await?;

        sqlx::migrate!("./migrations").run(&pool).await?;
        let db = Self { pool };
        db.rebuild_stats_if_needed().await?;
        Ok(db)
    }

    /// Stats schema version recorded in `server_meta` after a boot rebuild.
    pub const STATS_SCHEMA_VERSION: &'static str = "6";

    /// Rebuilds stats only when `server_meta` does not yet record the
    /// current stats schema version, so restarts are fast. Use
    /// `--rebuild-stats` (or `rebuild_stats_now`) to force a rebuild.
    async fn rebuild_stats_if_needed(&self) -> Result<(), CoreError> {
        let recorded: Option<(String,)> =
            sqlx::query_as("SELECT value FROM server_meta WHERE key = 'stats_schema_version'")
                .fetch_optional(&self.pool)
                .await?;
        if recorded.as_ref().map(|(v,)| v.as_str()) == Some(Self::STATS_SCHEMA_VERSION) {
            return Ok(());
        }
        self.rebuild_stats(true).await?;
        sqlx::query(
            "INSERT INTO server_meta (key, value) VALUES ('stats_schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(Self::STATS_SCHEMA_VERSION)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Forces a full stats rebuild and records the schema version.
    pub async fn rebuild_stats_now(&self) -> Result<(), CoreError> {
        self.rebuild_stats(true).await?;
        sqlx::query(
            "INSERT INTO server_meta (key, value) VALUES ('stats_schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(Self::STATS_SCHEMA_VERSION)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn recompute_user_mode_stats_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        snapshot_history: bool,
    ) -> Result<(f64, i64, f64), CoreError> {
        let top_sql = format!(
            "SELECT s.pp, s.accuracy FROM scores s
             WHERE s.user_id = ?1 AND s.mode = ?2 AND {vanilla}
             ORDER BY s.pp DESC, s.score DESC
             LIMIT 100",
            vanilla = VANILLA_SQL.as_str()
        );
        let top_scores: Vec<(f64, f64)> = sqlx::query_as(&top_sql)
            .bind(user_id)
            .bind(mode)
            .fetch_all(&mut *conn)
            .await?;

        let ranked_sql = format!(
            "SELECT COALESCE(SUM(s.score), 0) FROM scores s
             WHERE s.user_id = ?1 AND s.mode = ?2 AND {vanilla}",
            vanilla = VANILLA_SQL.as_str()
        );
        let (ranked_score_sum,): (i64,) = sqlx::query_as(&ranked_sql)
            .bind(user_id)
            .bind(mode)
            .fetch_one(&mut *conn)
            .await?;

        let (weighted_pp, new_accuracy) = compute_weighted_pp_and_acc(&top_scores);

        sqlx::query(
            "UPDATE user_stats
             SET ranked_score = ?3,
                 accuracy = ?4,
                 pp = ?5
             WHERE user_id = ?1 AND mode = ?2",
        )
        .bind(user_id)
        .bind(mode)
        .bind(ranked_score_sum)
        .bind(new_accuracy)
        .bind(weighted_pp)
        .execute(&mut *conn)
        .await?;

        if snapshot_history {
            Self::snapshot_rank_history_on_conn(
                conn,
                user_id,
                mode,
                false,
                weighted_pp,
                new_accuracy,
            )
            .await?;
        }

        Ok((weighted_pp, ranked_score_sum, new_accuracy))
    }

    async fn recompute_user_rx_stats_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        snapshot_history: bool,
    ) -> Result<(f64, i64, f64), CoreError> {
        let top_sql = format!(
            "SELECT s.pp, s.accuracy FROM scores s
             WHERE s.user_id = ?1 AND {relax}
             ORDER BY s.pp DESC, s.score DESC
             LIMIT 100",
            relax = RELAX_SQL.as_str()
        );
        let top_scores: Vec<(f64, f64)> = sqlx::query_as(&top_sql)
            .bind(user_id)
            .fetch_all(&mut *conn)
            .await?;

        let ranked_sql = format!(
            "SELECT COALESCE(SUM(s.score), 0) FROM scores s
             WHERE s.user_id = ?1 AND {relax}",
            relax = RELAX_SQL.as_str()
        );
        let (ranked_score_sum,): (i64,) = sqlx::query_as(&ranked_sql)
            .bind(user_id)
            .fetch_one(&mut *conn)
            .await?;

        let (weighted_pp, new_accuracy) = compute_weighted_pp_and_acc(&top_scores);

        sqlx::query(
            "INSERT INTO user_stats_rx (user_id, ranked_score, accuracy, pp)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(user_id) DO UPDATE SET
               ranked_score = excluded.ranked_score,
               accuracy = excluded.accuracy,
               pp = excluded.pp",
        )
        .bind(user_id)
        .bind(ranked_score_sum)
        .bind(new_accuracy)
        .bind(weighted_pp)
        .execute(&mut *conn)
        .await?;

        if snapshot_history {
            Self::snapshot_rank_history_on_conn(conn, user_id, 0, true, weighted_pp, new_accuracy)
                .await?;
        }

        Ok((weighted_pp, ranked_score_sum, new_accuracy))
    }

    /// Upserts today's (UTC) rank/PP snapshot when the player is ranked and
    /// prunes points older than 90 days for that `(mode, rx)`.
    async fn snapshot_rank_history_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
        pp: f64,
        accuracy: f64,
    ) -> Result<(), CoreError> {
        if user_id == 1 {
            return Ok(());
        }
        let rank = Self::compute_global_rank_for_ruleset_on_conn(conn, user_id, mode, rx).await?;
        let Some(rank) = rank else {
            return Ok(());
        };
        sqlx::query(
            "INSERT INTO user_rank_history (user_id, mode, rx, day, global_rank, pp, accuracy)
             VALUES (?1, ?2, ?3, date('now'), ?4, ?5, ?6)
             ON CONFLICT(user_id, mode, rx, day) DO UPDATE SET
               global_rank = excluded.global_rank,
               pp = excluded.pp,
               accuracy = excluded.accuracy",
        )
        .bind(user_id)
        .bind(mode)
        .bind(i64::from(rx))
        .bind(i64::from(rank))
        .bind(pp)
        .bind(accuracy)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "DELETE FROM user_rank_history
             WHERE user_id = ?1 AND mode = ?2 AND rx = ?3
               AND day < date('now', '-90 days')",
        )
        .bind(user_id)
        .bind(mode)
        .bind(i64::from(rx))
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Recalculates `pp`, `ranked_score`, and `accuracy` for all players strictly from ranking-eligible scores.
    /// Does not delete or modify historical `scores`, `total_score`, or `playcount`.
    pub async fn recalculate_all_ranking_stats(&self) -> Result<(), CoreError> {
        self.rebuild_stats(false).await
    }

    async fn rebuild_stats(&self, rebuild_totals: bool) -> Result<(), CoreError> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;

        let res: Result<(), CoreError> = async {
            if rebuild_totals {
                sqlx::raw_sql(include_str!("rebuild_standard_totals.sql"))
                    .execute(&mut *conn)
                    .await?;
            }
            let rows: Vec<(i64, i64)> =
                sqlx::query_as("SELECT user_id, mode FROM user_stats WHERE user_id != 1")
                    .fetch_all(&mut *conn)
                    .await?;
            for (user_id, mode) in rows {
                Self::recompute_user_mode_stats_on_conn(&mut conn, user_id, mode, true).await?;
            }
            let rx_users: Vec<(i64,)> =
                sqlx::query_as("SELECT user_id FROM user_stats_rx WHERE user_id != 1")
                    .fetch_all(&mut *conn)
                    .await?;
            for (user_id,) in rx_users {
                Self::recompute_user_rx_stats_on_conn(&mut conn, user_id, true).await?;
            }
            Ok(())
        }
        .await;

        match res {
            Ok(()) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(())
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    /// Registers a new user and initializes stats rows for modes 0..=3.
    pub async fn create_user(
        &self,
        username: &str,
        email: &str,
        password_plaintext: &str,
        country: &str,
        auto_owner_first_user: bool,
    ) -> Result<UserRecord, CoreError> {
        let password_hash = hash_plaintext_password(password_plaintext)?;
        self.create_user_with_hash(
            username,
            email,
            &password_hash,
            password_plaintext.chars().count(),
            country,
            auto_owner_first_user,
        )
        .await
    }

    pub async fn create_user_with_hash(
        &self,
        username: &str,
        email: &str,
        password_hash: &str,
        password_len: usize,
        country: &str,
        auto_owner_first_user: bool,
    ) -> Result<UserRecord, CoreError> {
        self.create_user_with_hash_and_invite(
            username,
            email,
            password_hash,
            password_len,
            country,
            auto_owner_first_user,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_user_with_hash_and_invite(
        &self,
        username: &str,
        email: &str,
        password_hash: &str,
        password_len: usize,
        country: &str,
        auto_owner_first_user: bool,
        invite_code: Option<&str>,
    ) -> Result<UserRecord, CoreError> {
        let username = username.trim();
        let email = email.trim();
        if !(2..=15).contains(&username.chars().count()) {
            return Err(CoreError::Validation(
                "username must be between 2 and 15 characters".to_string(),
            ));
        }
        if !is_valid_email(email) {
            return Err(CoreError::Validation("invalid email address".to_string()));
        }
        if !(8..=128).contains(&password_len) {
            return Err(CoreError::Validation(
                "password must be between 8 and 128 characters".to_string(),
            ));
        }

        let safe_name = to_safe_name(username);
        let country = if country.trim().len() == 2 {
            country.trim().to_uppercase()
        } else {
            "TH".to_string()
        };

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let existing: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM users WHERE username = ?1 OR safe_name = ?2 OR email = ?3 LIMIT 1",
        )
        .bind(username)
        .bind(&safe_name)
        .bind(email)
        .fetch_optional(&mut *tx)
        .await?;

        if existing.is_some() {
            return Err(CoreError::UserAlreadyExists);
        }

        if let Some(code) = invite_code {
            let updated = sqlx::query(
                "UPDATE invite_codes SET uses = uses + 1
                 WHERE code = ?1 AND revoked = 0 AND uses < max_uses
                   AND (expires_at IS NULL OR expires_at > datetime('now'))",
            )
            .bind(code)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated == 0 {
                return Err(CoreError::Validation("invalid invite code".to_string()));
            }
        }

        let initial_privileges = if auto_owner_first_user {
            let (existing_players,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM users WHERE id != 1")
                    .fetch_one(&mut *tx)
                    .await?;
            if existing_players == 0 {
                PRIV_FULL_OWNER
            } else {
                PRIV_PLAYER
            }
        } else {
            PRIV_PLAYER
        };

        let result = sqlx::query(
            "INSERT INTO users (username, safe_name, email, password_hash, privileges, country)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .bind(username)
        .bind(&safe_name)
        .bind(email)
        .bind(password_hash)
        .bind(initial_privileges)
        .bind(&country)
        .execute(&mut *tx)
        .await?;

        let user_id = result.last_insert_rowid();

        for mode in 0..=3_i64 {
            sqlx::query("INSERT INTO user_stats (user_id, mode) VALUES (?1, ?2)")
                .bind(user_id)
                .bind(mode)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("INSERT INTO user_stats_rx (user_id) VALUES (?1)")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;

        let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(user)
    }

    /// Finds a user by username or safe_name.
    pub async fn get_user_by_name(&self, username: &str) -> Result<Option<UserRecord>, CoreError> {
        let safe = to_safe_name(username);
        let user = sqlx::query_as::<_, UserRecord>(
            "SELECT * FROM users WHERE username = ?1 OR safe_name = ?2 LIMIT 1",
        )
        .bind(username.trim())
        .bind(&safe)
        .fetch_optional(&self.pool)
        .await?;
        Ok(user)
    }

    /// Fetches a user by numeric ID.
    pub async fn get_user_by_id(&self, user_id: i64) -> Result<Option<UserRecord>, CoreError> {
        let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(user)
    }

    /// Fetches stats for a user in a specific game mode (0=osu, 1=taiko, 2=catch, 3=mania).
    pub async fn get_user_stats(
        &self,
        user_id: i64,
        mode: i64,
    ) -> Result<Option<UserStatsRecord>, CoreError> {
        let stats = sqlx::query_as::<_, UserStatsRecord>(
            "SELECT * FROM user_stats WHERE user_id = ?1 AND mode = ?2",
        )
        .bind(user_id)
        .bind(mode)
        .fetch_optional(&self.pool)
        .await?;
        Ok(stats)
    }

    /// Fetches Standard Relax (RX) stats for a user (`mode` is normalized to `0`).
    pub async fn get_user_stats_rx(
        &self,
        user_id: i64,
    ) -> Result<Option<UserStatsRecord>, CoreError> {
        let stats = sqlx::query_as::<_, UserStatsRecord>(
            "SELECT user_id, 0 AS mode, total_score, ranked_score, playcount, accuracy, pp
             FROM user_stats_rx WHERE user_id = ?1",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(stats)
    }

    async fn compute_global_rank_for_ruleset_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<Option<i32>, CoreError> {
        Self::compute_rank_for_ruleset_on_conn(conn, user_id, mode, rx, false).await
    }

    /// Same ranking-eligibility rules and tie-breaking as the global rank,
    /// optionally restricted to players in the same country as `user_id`.
    async fn compute_rank_for_ruleset_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
        country_only: bool,
    ) -> Result<Option<i32>, CoreError> {
        if user_id == 1 || (rx && mode != 0) {
            return Ok(None);
        }

        let pred_s = if rx {
            RELAX_SQL.as_str()
        } else {
            VANILLA_SQL.as_str()
        };
        let pred_es = if rx {
            competitive_predicate(LOCAL_RX_PB, "es")
        } else {
            competitive_predicate(LOCAL_PB, "es")
        };

        let user_eligible_sql = format!(
            "SELECT EXISTS(
                SELECT 1 FROM scores s
                JOIN users ru ON ru.id = s.user_id AND ru.restricted = 0
                WHERE s.user_id = ?1 AND s.mode = ?2 AND {pred_s}
            )"
        );
        let (has_eligible,): (i64,) = sqlx::query_as(&user_eligible_sql)
            .bind(user_id)
            .bind(mode)
            .fetch_one(&mut *conn)
            .await?;
        if has_eligible == 0 {
            return Ok(None);
        }

        let (stats_table, mode_filter, self_mode_filter) = if rx {
            ("user_stats_rx", "1 = 1", "1 = 1")
        } else {
            ("user_stats", "s.mode = ?1", "mode = ?1")
        };

        let country_filter = if country_only {
            "AND UPPER(u.country) = UPPER((SELECT country FROM users WHERE id = ?2))"
        } else {
            ""
        };
        let rank_sql = format!(
            "SELECT COUNT(*) + 1
             FROM {stats_table} s
             JOIN users u ON u.id = s.user_id
             WHERE {mode_filter}
               AND u.id != 1 AND u.restricted = 0
               {country_filter}
               AND EXISTS (
                 SELECT 1 FROM scores es
                 WHERE es.user_id = u.id AND es.mode = ?1 AND {pred_es}
               )
               AND (
                 s.pp > COALESCE((SELECT pp FROM {stats_table} WHERE user_id = ?2 AND {self_mode_filter}), 0.0)
                 OR (
                   s.pp = COALESCE((SELECT pp FROM {stats_table} WHERE user_id = ?2 AND {self_mode_filter}), 0.0)
                   AND s.ranked_score > COALESCE((SELECT ranked_score FROM {stats_table} WHERE user_id = ?2 AND {self_mode_filter}), 0)
                 )
                 OR (
                   s.pp = COALESCE((SELECT pp FROM {stats_table} WHERE user_id = ?2 AND {self_mode_filter}), 0.0)
                   AND s.ranked_score = COALESCE((SELECT ranked_score FROM {stats_table} WHERE user_id = ?2 AND {self_mode_filter}), 0)
                   AND u.id < ?2
                 )
               )"
        );
        let row: Option<(i64,)> = sqlx::query_as(&rank_sql)
            .bind(mode)
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await?;

        Ok(row.map(|r| r.0 as i32))
    }

    async fn compute_global_rank_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
    ) -> Result<Option<i32>, CoreError> {
        Self::compute_global_rank_for_ruleset_on_conn(conn, user_id, mode, false).await
    }

    /// Computes a player's 1-based global PP rank for a mode (tie-broken by eligible
    /// `ranked_score`, then `user_id`), returning `None` when the user has zero
    /// ranking-eligible scores in that mode.
    pub async fn get_global_rank(&self, user_id: i64, mode: i64) -> Result<Option<i32>, CoreError> {
        let mut conn = self.pool.acquire().await?;
        Self::compute_global_rank_on_conn(&mut conn, user_id, mode).await
    }

    /// Computes a player's 1-based global Standard Relax (RX) rank, returning `None`
    /// when the user has zero ranking-eligible RX scores.
    pub async fn get_global_rank_rx(&self, user_id: i64) -> Result<Option<i32>, CoreError> {
        let mut conn = self.pool.acquire().await?;
        Self::compute_global_rank_for_ruleset_on_conn(&mut conn, user_id, 0, true).await
    }

    /// 1-based rank within the player's own country for `(mode, rx)`, using
    /// exactly the global rank's eligibility rules. `None` when the player
    /// has no ranking-eligible scores (i.e. is Unranked globally).
    pub async fn get_country_rank(
        &self,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<Option<i32>, CoreError> {
        let mut conn = self.pool.acquire().await?;
        Self::compute_rank_for_ruleset_on_conn(&mut conn, user_id, mode, rx, true).await
    }

    /// Grade counts from the player's best ranking-eligible PB per beatmap
    /// in `(mode, rx)` (`XH -> ssh`, `X -> ss`, `SH -> sh`, `S -> s`, `A -> a`).
    pub async fn get_grade_counts(
        &self,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<GradeCounts, CoreError> {
        if user_id == 1 || (rx && mode != 0) {
            return Ok(GradeCounts::default());
        }
        let pred = if rx {
            RELAX_SQL.as_str()
        } else {
            VANILLA_SQL.as_str()
        };
        let sql = format!(
            "SELECT s.beatmap_md5, s.grade, s.pp, s.score
             FROM scores s
             WHERE s.user_id = ?1 AND s.mode = ?2 AND {pred}"
        );
        let rows: Vec<(String, String, f64, i64)> = sqlx::query_as(&sql)
            .bind(user_id)
            .bind(mode)
            .fetch_all(&self.pool)
            .await?;
        // Best PB per map: highest PP, then highest score.
        let mut best: std::collections::HashMap<String, (f64, i64, String)> =
            std::collections::HashMap::new();
        for (md5, grade, pp, score) in rows {
            let entry = best.entry(md5).or_insert((pp, score, grade.clone()));
            if (pp, score) > (entry.0, entry.1) {
                *entry = (pp, score, grade);
            }
        }
        let mut counts = GradeCounts::default();
        for (_, _, grade) in best.values() {
            match grade.as_str() {
                "XH" => counts.ssh += 1,
                "X" => counts.ss += 1,
                "SH" => counts.sh += 1,
                "S" => counts.s += 1,
                "A" => counts.a += 1,
                _ => {}
            }
        }
        Ok(counts)
    }

    /// Daily rank/PP history for `(mode, rx)`, oldest first, last 90 days.
    pub async fn get_rank_history(
        &self,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<Vec<RankHistoryPoint>, CoreError> {
        let rows = sqlx::query_as::<_, RankHistoryPoint>(
            "SELECT day, global_rank, pp, accuracy FROM user_rank_history
             WHERE user_id = ?1 AND mode = ?2 AND rx = ?3
               AND day >= date('now', '-90 days')
             ORDER BY day ASC",
        )
        .bind(user_id)
        .bind(if rx { 0 } else { mode })
        .bind(i64::from(rx))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Updates bio and/or country (`None` leaves the column unchanged).
    pub async fn update_user_profile(
        &self,
        user_id: i64,
        bio: Option<&str>,
        country: Option<&str>,
    ) -> Result<Option<UserRecord>, CoreError> {
        let user = sqlx::query_as::<_, UserRecord>(
            "UPDATE users
             SET bio = COALESCE(?2, bio), country = COALESCE(?3, country)
             WHERE id = ?1
             RETURNING *",
        )
        .bind(user_id)
        .bind(bio)
        .bind(country)
        .fetch_optional(&self.pool)
        .await?;
        Ok(user)
    }

    /// Replaces the stored password hash (already hashed by the caller).
    pub async fn update_user_password_hash(
        &self,
        user_id: i64,
        password_hash: &str,
    ) -> Result<bool, CoreError> {
        let result = sqlx::query("UPDATE users SET password_hash = ?2 WHERE id = ?1")
            .bind(user_id)
            .bind(password_hash)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Friend IDs for Bancho login / `osu-getfriends.php`, ascending.
    pub async fn list_friend_ids(&self, user_id: i64) -> Result<Vec<i32>, CoreError> {
        let rows: Vec<(i64,)> = sqlx::query_as(
            "SELECT friend_id FROM user_friends WHERE user_id = ?1 ORDER BY friend_id ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(id,)| id as i32).collect())
    }

    /// Friends with public identity fields and the mutual flag (no email).
    pub async fn list_friends(&self, user_id: i64) -> Result<Vec<FriendEntry>, CoreError> {
        let rows = sqlx::query_as::<_, FriendEntry>(
            "SELECT u.id, u.username, u.country, u.privileges,
                    EXISTS (SELECT 1 FROM user_friends r
                            WHERE r.user_id = u.id AND r.friend_id = ?1) AS mutual
             FROM user_friends f
             JOIN users u ON u.id = f.friend_id
             WHERE f.user_id = ?1
             ORDER BY u.username COLLATE NOCASE ASC, u.id ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Adds a friend (idempotent); returns whether it is mutual afterwards.
    pub async fn add_friend(&self, user_id: i64, friend_id: i64) -> Result<bool, CoreError> {
        sqlx::query("INSERT OR IGNORE INTO user_friends (user_id, friend_id) VALUES (?1, ?2)")
            .bind(user_id)
            .bind(friend_id)
            .execute(&self.pool)
            .await?;
        let (mutual,): (i64,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM user_friends WHERE user_id = ?2 AND friend_id = ?1)",
        )
        .bind(user_id)
        .bind(friend_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(mutual != 0)
    }

    /// Removes a friend (idempotent).
    pub async fn remove_friend(&self, user_id: i64, friend_id: i64) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM user_friends WHERE user_id = ?1 AND friend_id = ?2")
            .bind(user_id)
            .bind(friend_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Full public detail for one score; BanchoBot scores are hidden.
    pub async fn get_score_detail(&self, score_id: i64) -> Result<Option<ScoreDetail>, CoreError> {
        let row = sqlx::query_as::<_, ScoreDetail>(
            "SELECT
                s.id, s.user_id, u.username, u.country,
                s.beatmap_md5,
                b.set_id AS beatmap_set_id,
                COALESCE(b.title, s.beatmap_md5) AS beatmap_title,
                b.artist AS beatmap_artist,
                COALESCE(b.version, 'Unknown') AS beatmap_version,
                b.stars AS beatmap_stars,
                b.max_combo AS beatmap_max_combo,
                b.status AS beatmap_status,
                s.mode, s.score, s.max_combo,
                s.count_300, s.count_100, s.count_50, s.count_miss,
                s.mods, s.grade, s.accuracy, s.pp, s.status,
                s.verification_status, s.created_at
             FROM scores s
             JOIN users u ON u.id = s.user_id
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.id = ?1 AND s.user_id != 1",
        )
        .bind(score_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Most recent score for BanchoBot `!rs`: Relax plays only when `rx`,
    /// otherwise the latest non-Relax play (any mode).
    pub async fn get_latest_score(
        &self,
        user_id: i64,
        rx: bool,
    ) -> Result<Option<UserScoreEntry>, CoreError> {
        let (pred, filter) = if rx {
            (
                RELAX_SQL.as_str(),
                " AND s.mode = 0 AND (s.mods & 128) != 0",
            )
        } else {
            (
                VANILLA_SQL.as_str(),
                " AND NOT (s.mode = 0 AND (s.mods & 128) != 0)",
            )
        };
        let sql = format!(
            "SELECT
                s.id, s.beatmap_md5, b.set_id AS beatmap_set_id,
                COALESCE(b.artist || ' - ' || b.title, s.beatmap_md5) AS beatmap_title,
                COALESCE(b.version, 'Unknown') AS beatmap_version,
                s.mode, s.score, s.max_combo, s.mods, s.grade, s.accuracy, s.pp,
                s.status, s.verification_status,
                ({pred}) AS ranking_eligible,
                s.created_at
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.user_id = ?1{filter}
             ORDER BY s.id DESC
             LIMIT 1"
        );
        let row = sqlx::query_as::<_, UserScoreEntry>(&sql)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    async fn get_leaderboard_for_ruleset(
        &self,
        mode: i64,
        rx: bool,
        limit: i64,
        country: Option<&str>,
    ) -> Result<Vec<LeaderboardEntry>, CoreError> {
        if rx && mode != 0 {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 100);
        let (stats_table, mode_expr, mode_filter, es_predicate) = if rx {
            (
                "user_stats_rx",
                "0 AS mode",
                "1 = 1",
                competitive_predicate(LOCAL_RX_PB, "es"),
            )
        } else {
            (
                "user_stats",
                "s.mode",
                "s.mode = ?1",
                competitive_predicate(LOCAL_PB, "es"),
            )
        };
        let sql = format!(
            "WITH ranked_candidates AS (
                SELECT
                    u.id AS user_id,
                    u.username,
                    u.country,
                    u.privileges,
                    {mode_expr},
                    s.pp,
                    s.accuracy,
                    s.playcount,
                    s.ranked_score,
                    s.total_score,
                    (SELECT c.tag FROM clan_members cm JOIN clans c ON c.id = cm.clan_id
                     WHERE cm.user_id = u.id) AS clan_tag,
                    EXISTS (
                        SELECT 1 FROM scores es
                        WHERE es.user_id = u.id AND es.mode = ?1 AND {es_predicate}
                    ) AS ranking_eligible
                FROM {stats_table} s
                JOIN users u ON u.id = s.user_id
                WHERE {mode_filter} AND u.id != 1 AND u.restricted = 0
                  AND (?3 IS NULL OR UPPER(u.country) = ?3)
            )
            SELECT
                ROW_NUMBER() OVER (ORDER BY pp DESC, ranked_score DESC, user_id ASC) AS rank,
                ranking_eligible,
                user_id,
                username,
                country,
                privileges,
                mode,
                pp,
                accuracy,
                playcount,
                ranked_score,
                total_score,
                clan_tag
             FROM ranked_candidates
             WHERE ranking_eligible = 1
             ORDER BY pp DESC, ranked_score DESC, user_id ASC
             LIMIT ?2"
        );
        let rows = sqlx::query_as::<_, LeaderboardEntry>(&sql)
            .bind(if rx { 0 } else { mode })
            .bind(limit)
            .bind(country)
            .fetch_all(&self.pool)
            .await?;

        Ok(rows)
    }

    /// Returns only ranking-eligible players ordered competitively by PP, eligible
    /// `ranked_score`, and `user_id`.
    pub async fn get_leaderboard(
        &self,
        mode: i64,
        limit: i64,
        country: Option<&str>,
    ) -> Result<Vec<LeaderboardEntry>, CoreError> {
        self.get_leaderboard_for_ruleset(mode, false, limit, country)
            .await
    }

    /// Returns only Standard Relax (RX) ranking-eligible players ordered by RX PP,
    /// eligible RX `ranked_score`, and `user_id`.
    pub async fn get_leaderboard_rx(
        &self,
        limit: i64,
        country: Option<&str>,
    ) -> Result<Vec<LeaderboardEntry>, CoreError> {
        self.get_leaderboard_for_ruleset(0, true, limit, country)
            .await
    }

    /// Looks up cached beatmap metadata by MD5 hash.
    pub async fn get_beatmap_by_md5(&self, md5: &str) -> Result<Option<BeatmapRecord>, CoreError> {
        let row = sqlx::query_as::<_, BeatmapRecord>("SELECT * FROM beatmaps WHERE md5 = ?1")
            .bind(md5)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// Looks up cached beatmap metadata by numeric beatmap ID.
    pub async fn get_beatmap_by_id(
        &self,
        beatmap_id: i64,
    ) -> Result<Option<BeatmapRecord>, CoreError> {
        let row = sqlx::query_as::<_, BeatmapRecord>("SELECT * FROM beatmaps WHERE id = ?1")
            .bind(beatmap_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row)
    }

    /// All cached difficulties of one beatmapset for the difficulty
    /// switcher, ordered by mode, then stars, then difficulty name.
    /// Returns an empty list for `set_id <= 0`.
    pub async fn get_beatmap_difficulties(
        &self,
        set_id: i64,
    ) -> Result<Vec<BeatmapDifficulty>, CoreError> {
        if set_id <= 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query_as::<_, BeatmapDifficulty>(
            "SELECT id, set_id, md5, version, mode, status, stars, bpm, max_combo
             FROM beatmaps
             WHERE set_id = ?1
             ORDER BY mode ASC, stars ASC, version COLLATE NOCASE ASC",
        )
        .bind(set_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Re-select Personal Bests on one beatmap for every player, separately
    /// for Vanilla (score DESC, id ASC) and RX (pp DESC, score DESC, id ASC).
    /// Only scores that would be ranking-eligible as PBs are candidates;
    /// failed/unverified/unranked-mod scores are never promoted.
    async fn reselect_personal_bests_on_conn(
        conn: &mut sqlx::SqliteConnection,
        md5: &str,
    ) -> Result<(), CoreError> {
        let players: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT DISTINCT user_id, mode FROM scores
             WHERE beatmap_md5 = ? AND status IN (1, 2)",
        )
        .bind(md5)
        .fetch_all(&mut *conn)
        .await?;
        for (user_id, mode) in players {
            for rx in [false, true] {
                if rx && mode != 0 {
                    continue;
                }
                // Candidate predicate = LOCAL_PB / LOCAL_RX_PB without the
                // status=2 requirement (status 1 = passed non-PB).
                let candidate = if rx {
                    "(s.mode = 0 AND (s.mods & 128) != 0 AND (s.mods & 549464064) = 0 \
                      AND s.verification_status = 'cursor_simulated')"
                } else {
                    "((s.mods & 549464192) = 0 AND (s.verification_status = 'simulated_verified' \
                      ))"
                };
                let order = if rx {
                    "s.pp DESC, s.score DESC, s.id ASC"
                } else {
                    "s.score DESC, s.id ASC"
                };
                let sql = format!(
                    "SELECT s.id FROM scores s
                     WHERE s.user_id = ?1 AND s.beatmap_md5 = ?2 AND s.mode = ?3
                       AND s.status IN (1, 2) AND {candidate}
                     ORDER BY {order}"
                );
                let ids: Vec<(i64,)> = sqlx::query_as(&sql)
                    .bind(user_id)
                    .bind(md5)
                    .bind(mode)
                    .fetch_all(&mut *conn)
                    .await?;
                for (index, (score_id,)) in ids.iter().enumerate() {
                    sqlx::query("UPDATE scores SET status = ?2 WHERE id = ?1")
                        .bind(score_id)
                        .bind(if index == 0 { 2 } else { 1 })
                        .execute(&mut *conn)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn refresh_map_players(
        conn: &mut sqlx::SqliteConnection,
        md5: &str,
    ) -> Result<(), CoreError> {
        Self::reselect_personal_bests_on_conn(conn, md5).await?;
        let players: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT DISTINCT user_id, mode FROM scores WHERE beatmap_md5 = ? AND status = 2",
        )
        .bind(md5)
        .fetch_all(&mut *conn)
        .await?;
        for (id, mode) in players {
            Self::recompute_user_mode_stats_on_conn(conn, id, mode, true).await?;
            if mode == 0 {
                Self::recompute_user_rx_stats_on_conn(conn, id, true).await?;
            }
        }
        Ok(())
    }

    /// Inserts or updates cached beatmap metadata.
    pub async fn upsert_beatmap(&self, b: &BeatmapRecord) -> Result<(), CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let previous: Option<i64> = sqlx::query_scalar("SELECT status FROM beatmaps WHERE md5 = ?")
            .bind(&b.md5)
            .fetch_optional(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO beatmaps (id, set_id, md5, title, artist, version, creator, mode, status, stars, bpm, max_combo)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(md5) DO UPDATE SET
               id = excluded.id,
               set_id = excluded.set_id,
               title = excluded.title,
               artist = excluded.artist,
               version = excluded.version,
               creator = excluded.creator,
               mode = excluded.mode,
               status = excluded.status,
               stars = excluded.stars,
               bpm = excluded.bpm,
               max_combo = excluded.max_combo",
        )
        .bind(b.id)
        .bind(b.set_id)
        .bind(&b.md5)
        .bind(&b.title)
        .bind(&b.artist)
        .bind(&b.version)
        .bind(&b.creator)
        .bind(b.mode)
        .bind(b.status)
        .bind(b.stars)
        .bind(b.bpm)
        .bind(b.max_combo)
        .execute(&mut *tx)
        .await?;
        if previous != Some(b.status) {
            Self::refresh_map_players(&mut tx, &b.md5).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn search_players(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<PlayerMatch>, CoreError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let escaped = query
            .replace('\\', r"\\")
            .replace('%', r"\%")
            .replace('_', r"\_");
        // Compute ranks before filtering the names so a single result keeps its global position.
        let sql = format!(
            r"WITH ranks AS (
            SELECT st.user_id, ROW_NUMBER() OVER (
                ORDER BY st.pp DESC, st.ranked_score DESC, st.user_id ASC
            ) AS global_rank FROM user_stats st
            WHERE st.mode=0 AND st.user_id != 1
              AND st.user_id NOT IN (SELECT id FROM users WHERE restricted != 0)
              AND EXISTS (
                SELECT 1 FROM scores s WHERE s.user_id=st.user_id AND s.mode=0 AND {}
            )
        )
        SELECT u.id,u.username,u.country,u.privileges,CASE WHEN r.global_rank IS NULL THEN 0.0 ELSE COALESCE(st.pp,0.0) END AS pp,r.global_rank
        FROM users u LEFT JOIN user_stats st ON st.user_id=u.id AND st.mode=0
        LEFT JOIN ranks r ON r.user_id=u.id
        WHERE u.id != 1 AND u.restricted = 0 AND (u.username LIKE ?1 ESCAPE '\' OR u.safe_name LIKE ?1 ESCAPE '\')
        ORDER BY u.username COLLATE NOCASE,u.id LIMIT ?2",
            VANILLA_SQL.as_str()
        );
        Ok(sqlx::query_as(&sql)
            .bind(format!("%{escaped}%"))
            .bind(limit.clamp(1, 20))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Rank the whole map before cutting the page, so the requester keeps their
    /// true position even outside the top 50. Both results use one SQLite snapshot.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_beatmap_standings(
        &self,
        beatmap_md5: &str,
        mode: i64,
        rx: bool,
        exact_mods: Option<i64>,
        requester: Option<i64>,
        limit: i64,
        scope: &StandingsScope,
    ) -> Result<Vec<BeatmapScoreEntry>, CoreError> {
        if rx && mode != 0 {
            return Ok(Vec::new());
        }
        let predicate = if rx { LOCAL_RX_PB } else { LOCAL_PB };
        let order_clause = if rx {
            "s.pp DESC, s.score DESC, s.id ASC"
        } else {
            "s.score DESC, s.id ASC"
        };
        let sql = format!(
            "WITH ranked AS (
                SELECT s.id, s.user_id,
                       ROW_NUMBER() OVER (ORDER BY {order_clause}) AS map_rank
                FROM scores s
                WHERE s.beatmap_md5 = ?1 AND s.mode = ?2 AND s.user_id != 1
                  AND s.user_id NOT IN (SELECT id FROM users WHERE restricted != 0)
                  AND {predicate}
                  AND (?3 IS NULL OR s.mods = ?3)
                  AND (?6 IS NULL OR s.user_id = ?6 OR EXISTS (
                        SELECT 1 FROM user_friends uf
                        WHERE uf.user_id = ?6 AND uf.friend_id = s.user_id))
                  AND (?7 IS NULL OR EXISTS (
                        SELECT 1 FROM users cu
                        WHERE cu.id = s.user_id AND UPPER(cu.country) = ?7))
             )
             SELECT s.*, u.username, u.country, ranked.map_rank
             FROM ranked JOIN scores s ON s.id = ranked.id
             JOIN users u ON u.id = ranked.user_id
             WHERE ranked.map_rank <= ?4 OR ranked.user_id = ?5
             ORDER BY ranked.map_rank"
        );
        Ok(sqlx::query_as::<_, BeatmapScoreEntry>(&sql)
            .bind(beatmap_md5)
            .bind(mode)
            .bind(exact_mods)
            .bind(limit.clamp(0, 100))
            .bind(requester)
            .bind(match scope {
                StandingsScope::Friends(user_id) => Some(*user_id),
                _ => None,
            })
            .bind(match scope {
                StandingsScope::Country(country) => Some(country.clone()),
                _ => None,
            })
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn get_beatmap_scores(
        &self,
        beatmap_md5: &str,
        mode: i64,
        limit: i64,
    ) -> Result<Vec<BeatmapScoreEntry>, CoreError> {
        self.get_beatmap_standings(
            beatmap_md5,
            mode,
            false,
            None,
            None,
            limit.clamp(1, 100),
            &StandingsScope::Global,
        )
        .await
    }

    pub async fn get_user_beatmap_best(
        &self,
        user_id: i64,
        beatmap_md5: &str,
        mode: i64,
    ) -> Result<Option<BeatmapScoreEntry>, CoreError> {
        Ok(self
            .get_beatmap_standings(
                beatmap_md5,
                mode,
                false,
                None,
                Some(user_id),
                0,
                &StandingsScope::Global,
            )
            .await?
            .into_iter()
            .next())
    }

    /// Persists a submitted score, updates personal best status, and recalculates PP/acc/ranks.
    pub async fn save_score_and_update_stats(
        &self,
        input: &NewScoreInput,
    ) -> Result<ScoreSubmissionOutcome, CoreError> {
        let is_std_rx = input.mode == 0 && is_relax_mod(input.mods);
        let mut conn = self.pool.acquire().await?;
        // Rank calculation happens outside the write transaction so the
        // SQLite writer lock is held only for the score/stats writes.
        let old_rank = Self::compute_global_rank_for_ruleset_on_conn(
            &mut conn,
            input.user_id,
            input.mode,
            is_std_rx,
        )
        .await?
        .unwrap_or(0);
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;

        let result: Result<ScoreSubmissionOutcome, CoreError> = async {

            let old_stats = if is_std_rx {
                sqlx::query_as::<_, UserStatsRecord>(
                    "SELECT user_id, 0 AS mode, total_score, ranked_score, playcount, accuracy, pp
                     FROM user_stats_rx WHERE user_id = ?1",
                )
                .bind(input.user_id)
                .fetch_optional(&mut *conn)
                .await?
            } else {
                sqlx::query_as::<_, UserStatsRecord>(
                    "SELECT user_id, mode, total_score, ranked_score, playcount, accuracy, pp
                     FROM user_stats WHERE user_id = ?1 AND mode = ?2",
                )
                .bind(input.user_id)
                .bind(input.mode)
                .fetch_optional(&mut *conn)
                .await?
            }
            .unwrap_or(UserStatsRecord {
                user_id: input.user_id,
                mode: input.mode,
                total_score: 0,
                ranked_score: 0,
                playcount: 0,
                accuracy: 100.0,
                pp: 0.0,
            });

            let mut is_new_best = false;
            let new_eligible = input.passed
                && input.beatmap_ranked
                && if is_std_rx {
                    is_score_rx_ranking_eligible(
                        input.mode,
                        2,
                        input.mods,
                        &input.verification_status,
                    )
                } else {
                    is_score_ranking_eligible(input.mode, 2, input.mods, &input.verification_status)
                };

            let score_status: i64 = if !input.passed {
                0
            } else if !new_eligible {
                1
            } else {
                let pb_pred = if is_std_rx { LOCAL_RX_PB } else { LOCAL_PB };
                let pb_order = if is_std_rx {
                    "s.pp DESC, s.score DESC, s.id ASC"
                } else {
                    "s.score DESC, s.id ASC"
                };
                let prev_sql = format!(
                    "SELECT s.id, s.score, s.pp FROM scores s
                     WHERE s.user_id = ?1 AND s.beatmap_md5 = ?2 AND s.mode = ?3
                       AND {pb_pred}
                     ORDER BY {pb_order}
                     LIMIT 1"
                );
                let prev_best: Option<(i64, i64, f64)> = sqlx::query_as(&prev_sql)
                    .bind(input.user_id)
                    .bind(&input.beatmap_md5)
                    .bind(input.mode)
                    .fetch_optional(&mut *conn)
                    .await?;

                match prev_best {
                    Some((_, prev_score, prev_pp)) => {
                        let beats_prev = if is_std_rx {
                            (input.pp > prev_pp + 1e-9)
                                || ((input.pp - prev_pp).abs() <= 1e-9 && input.score > prev_score)
                        } else {
                            input.score > prev_score
                        };
                        if beats_prev {
                            let unaliased_pb_pred = pb_pred.replace("s.", "");
                            let demote_sql = format!(
                                "UPDATE scores SET status = 1
                                 WHERE user_id = ?1 AND beatmap_md5 = ?2 AND mode = ?3
                                   AND {unaliased_pb_pred}"
                            );
                            sqlx::query(&demote_sql)
                                .bind(input.user_id)
                                .bind(&input.beatmap_md5)
                                .bind(input.mode)
                                .execute(&mut *conn)
                                .await?;
                            is_new_best = true;
                            2
                        } else {
                            1
                        }
                    }
                    None => {
                        is_new_best = true;
                        2
                    }
                }
            };

            let insert_res = sqlx::query(
                "INSERT INTO scores (
                    user_id, beatmap_md5, mode, score, max_combo,
                    count_300, count_100, count_50, count_miss, count_katu, count_geki,
                    perfect, mods, grade, accuracy, pp, status, verification_status, replay_hash
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            )
            .bind(input.user_id)
            .bind(&input.beatmap_md5)
            .bind(input.mode)
            .bind(input.score)
            .bind(input.max_combo)
            .bind(input.count_300)
            .bind(input.count_100)
            .bind(input.count_50)
            .bind(input.count_miss)
            .bind(input.count_katu)
            .bind(input.count_geki)
            .bind(if input.perfect { 1_i64 } else { 0_i64 })
            .bind(input.mods)
            .bind(&input.grade)
            .bind(input.accuracy)
            .bind(if new_eligible { input.pp } else { 0.0 })
            .bind(score_status)
            .bind(&input.verification_status)
            .bind(&input.replay_hash)
            .execute(&mut *conn)
            .await?;

            let score_id = insert_res.last_insert_rowid();

            let (weighted_pp, ranked_score_sum, new_accuracy) = if is_std_rx {
                Self::recompute_user_rx_stats_on_conn(&mut conn, input.user_id, false).await?
            } else {
                Self::recompute_user_mode_stats_on_conn(&mut conn, input.user_id, input.mode, false)
                    .await?
            };

            let new_total_score = old_stats.total_score + input.score;
            let new_playcount = old_stats.playcount + 1;

            if is_std_rx {
                sqlx::query(
                    "UPDATE user_stats_rx
                     SET total_score = ?2,
                         playcount = ?3
                     WHERE user_id = ?1",
                )
                .bind(input.user_id)
                .bind(new_total_score)
                .bind(new_playcount)
                .execute(&mut *conn)
                .await?;
            } else {
                sqlx::query(
                    "UPDATE user_stats
                     SET total_score = ?3,
                         playcount = ?4
                     WHERE user_id = ?1 AND mode = ?2",
                )
                .bind(input.user_id)
                .bind(input.mode)
                .bind(new_total_score)
                .bind(new_playcount)
                .execute(&mut *conn)
                .await?;
            }

            let updated_stats = UserStatsRecord {
                user_id: input.user_id,
                mode: input.mode,
                total_score: new_total_score,
                ranked_score: ranked_score_sum,
                playcount: new_playcount,
                accuracy: new_accuracy,
                pp: weighted_pp,
            };

            Ok(ScoreSubmissionOutcome {
                score_id,
                is_new_best,
                old_rank,
                new_rank: 0, // filled in after commit, outside the write tx
                old_pp: old_stats.pp,
                new_pp: weighted_pp,
                old_ranked_score: old_stats.ranked_score,
                new_ranked_score: ranked_score_sum,
                old_accuracy: old_stats.accuracy,
                new_accuracy,
                stats: updated_stats,
            })
        }
        .await;

        match result {
            Ok(mut outcome) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                // New rank + daily history snapshot after commit.
                outcome.new_rank = Self::compute_global_rank_for_ruleset_on_conn(
                    &mut conn,
                    input.user_id,
                    input.mode,
                    is_std_rx,
                )
                .await?
                .unwrap_or(0);
                Self::snapshot_rank_history_on_conn(
                    &mut conn,
                    input.user_id,
                    input.mode,
                    is_std_rx,
                    outcome.new_pp,
                    outcome.new_accuracy,
                )
                .await?;
                Ok(outcome)
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    /// Returns a player's ranking-eligible top PP plays for either Vanilla or Standard Relax (`rx`).
    pub async fn get_user_top_scores_for_ruleset(
        &self,
        user_id: i64,
        mode: i64,
        rx: bool,
        limit: i64,
    ) -> Result<Vec<UserScoreEntry>, CoreError> {
        if rx && mode != 0 {
            return Ok(Vec::new());
        }
        let pred = if rx {
            RELAX_SQL.as_str()
        } else {
            VANILLA_SQL.as_str()
        };
        let sql = format!(
            "SELECT
                s.id,
                s.beatmap_md5,
                b.set_id AS beatmap_set_id,
                COALESCE(b.artist || ' - ' || b.title, s.beatmap_md5) AS beatmap_title,
                COALESCE(b.version, 'Unknown') AS beatmap_version,
                s.mode,
                s.score,
                s.max_combo,
                s.mods,
                s.grade,
                s.accuracy,
                s.pp,
                s.status,
                s.verification_status,
                1 AS ranking_eligible,
                s.created_at
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.user_id = ?1 AND s.mode = ?2 AND {pred}
             ORDER BY s.pp DESC, s.score DESC
             LIMIT ?3"
        );
        let rows = sqlx::query_as::<_, UserScoreEntry>(&sql)
            .bind(user_id)
            .bind(if rx { 0 } else { mode })
            .bind(limit.clamp(1, 50))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    /// Returns a player's Vanilla ranking-eligible top PP plays for their Web UI profile.
    pub async fn get_user_top_scores(
        &self,
        user_id: i64,
        mode: i64,
        limit: i64,
    ) -> Result<Vec<UserScoreEntry>, CoreError> {
        self.get_user_top_scores_for_ruleset(user_id, mode, false, limit)
            .await
    }

    /// Returns a player's recent play history for either Vanilla (`rx=false`, all scores) or
    /// Standard Relax (`rx=true`, only `mods & 128 != 0`), with `ranking_eligible` per ruleset.
    pub async fn get_user_recent_scores_for_ruleset(
        &self,
        user_id: i64,
        mode: i64,
        rx: bool,
        limit: i64,
    ) -> Result<Vec<UserScoreEntry>, CoreError> {
        if rx && mode != 0 {
            return Ok(Vec::new());
        }
        let (pred, rx_filter) = if rx {
            (RELAX_SQL.as_str(), " AND (s.mods & 128) != 0")
        } else {
            (VANILLA_SQL.as_str(), "")
        };
        let sql = format!(
            "SELECT
                s.id,
                s.beatmap_md5,
                b.set_id AS beatmap_set_id,
                COALESCE(b.artist || ' - ' || b.title, s.beatmap_md5) AS beatmap_title,
                COALESCE(b.version, 'Unknown') AS beatmap_version,
                s.mode,
                s.score,
                s.max_combo,
                s.mods,
                s.grade,
                s.accuracy,
                s.pp,
                s.status,
                s.verification_status,
                ({pred}) AS ranking_eligible,
                s.created_at
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.user_id = ?1 AND s.mode = ?2{rx_filter}
             ORDER BY s.id DESC
             LIMIT ?3"
        );
        let rows = sqlx::query_as::<_, UserScoreEntry>(&sql)
            .bind(user_id)
            .bind(if rx { 0 } else { mode })
            .bind(limit.clamp(1, 50))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    /// Returns a player's full recent play history (including legacy/unverified and unranked plays),
    /// with `verification_status` and `ranking_eligible` explicitly labeled.
    pub async fn get_user_recent_scores(
        &self,
        user_id: i64,
        mode: i64,
        limit: i64,
    ) -> Result<Vec<UserScoreEntry>, CoreError> {
        self.get_user_recent_scores_for_ruleset(user_id, mode, false, limit)
            .await
    }

    /// Returns the latest ranking-eligible public score activities for Vanilla (`rx=false`) or Standard Relax (`rx=true`).
    pub async fn get_recent_eligible_scores_for_ruleset(
        &self,
        rx: bool,
        limit: i64,
    ) -> Result<Vec<RecentScoreActivity>, CoreError> {
        let pred = if rx {
            RELAX_SQL.as_str()
        } else {
            VANILLA_SQL.as_str()
        };
        let sql = format!(
            "SELECT
                s.id,
                s.user_id,
                u.username,
                u.country,
                s.beatmap_md5,
                b.set_id AS beatmap_set_id,
                COALESCE(b.artist || ' - ' || b.title, s.beatmap_md5) AS beatmap_title,
                COALESCE(b.version, 'Unknown') AS beatmap_version,
                s.mode,
                s.score,
                s.max_combo,
                s.mods,
                s.grade,
                s.accuracy,
                s.pp,
                s.verification_status,
                1 AS ranking_eligible,
                s.created_at,
                (SELECT c.tag FROM clan_members cm JOIN clans c ON c.id = cm.clan_id
                 WHERE cm.user_id = u.id) AS clan_tag
             FROM scores s
             JOIN users u ON u.id = s.user_id
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE u.id != 1 AND u.restricted = 0 AND {pred}
             ORDER BY s.id DESC
             LIMIT ?1"
        );
        let rows = sqlx::query_as::<_, RecentScoreActivity>(&sql)
            .bind(limit.clamp(1, 20))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    /// Returns the latest Vanilla ranking-eligible public score activities across all players.
    pub async fn get_recent_eligible_scores(
        &self,
        limit: i64,
    ) -> Result<Vec<RecentScoreActivity>, CoreError> {
        self.get_recent_eligible_scores_for_ruleset(false, limit)
            .await
    }

    /// Evaluates and persists medals earned by one submitted score.
    /// Returns the medal ids evaluated as earned (already-unlocked included).
    pub async fn award_medals_for_score(
        &self,
        user_id: i64,
        input: &MedalScoreInput,
    ) -> Result<Vec<&'static str>, CoreError> {
        let earned = evaluate_medals(input);
        for medal_id in &earned {
            sqlx::query("INSERT OR IGNORE INTO user_medals (user_id, medal_id) VALUES (?1, ?2)")
                .bind(user_id)
                .bind(medal_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(earned)
    }

    /// Unlocked medals for a profile, in catalog order.
    pub async fn list_user_medals(&self, user_id: i64) -> Result<Vec<MedalEntry>, CoreError> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT medal_id, unlocked_at FROM user_medals WHERE user_id = ?1")
                .bind(user_id)
                .fetch_all(&self.pool)
                .await?;
        let mut out: Vec<MedalEntry> = rows
            .into_iter()
            .filter_map(|(id, unlocked_at)| {
                medal_by_id(&id).map(|def| MedalEntry {
                    id: def.id.to_string(),
                    name: def.name.to_string(),
                    description: def.description.to_string(),
                    category: def.category.to_string(),
                    unlocked_at,
                })
            })
            .collect();
        out.sort_by_key(|m| {
            crate::medals::MEDAL_CATALOG
                .iter()
                .position(|d| d.id == m.id)
                .unwrap_or(usize::MAX)
        });
        Ok(out)
    }

    const CLAN_SUMMARY_SELECT: &'static str = "SELECT c.id, c.name, c.tag, c.description,
            c.owner_id, ou.username AS owner_username,
            (SELECT COUNT(*) FROM clan_members cm WHERE cm.clan_id = c.id) AS member_count,
            COALESCE((SELECT SUM(COALESCE(st.pp, 0)) FROM clan_members cm2
                      JOIN users mu ON mu.id = cm2.user_id AND mu.restricted = 0
                      LEFT JOIN user_stats st ON st.user_id = cm2.user_id AND st.mode = 0
                      WHERE cm2.clan_id = c.id), 0) AS total_pp,
            c.created_at
         FROM clans c JOIN users ou ON ou.id = c.owner_id";

    /// Clan leaderboard: total mode-0 PP, then member count, then id.
    pub async fn list_clans(&self) -> Result<Vec<ClanSummary>, CoreError> {
        let sql = format!(
            "{} ORDER BY total_pp DESC, member_count DESC, c.id ASC",
            Self::CLAN_SUMMARY_SELECT
        );
        Ok(sqlx::query_as::<_, ClanSummary>(&sql)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn get_clan(&self, clan_id: i64) -> Result<Option<ClanSummary>, CoreError> {
        let sql = format!("{} WHERE c.id = ?1", Self::CLAN_SUMMARY_SELECT);
        Ok(sqlx::query_as::<_, ClanSummary>(&sql)
            .bind(clan_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn list_clan_members(&self, clan_id: i64) -> Result<Vec<ClanMemberEntry>, CoreError> {
        Ok(sqlx::query_as::<_, ClanMemberEntry>(
            "SELECT cm.user_id, u.username, u.country, u.privileges,
                    cm.role AS clan_role, COALESCE(st.pp, 0) AS pp, cm.joined_at
             FROM clan_members cm
             JOIN users u ON u.id = cm.user_id
             LEFT JOIN user_stats st ON st.user_id = cm.user_id AND st.mode = 0
             WHERE cm.clan_id = ?1
             ORDER BY CASE cm.role WHEN 'owner' THEN 0 ELSE 1 END,
                      pp DESC, cm.joined_at ASC, cm.user_id ASC",
        )
        .bind(clan_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The clan a user belongs to, if any.
    pub async fn get_user_clan(&self, user_id: i64) -> Result<Option<ClanSummary>, CoreError> {
        let sql = format!(
            "{} JOIN clan_members mine ON mine.clan_id = c.id WHERE mine.user_id = ?1",
            Self::CLAN_SUMMARY_SELECT
        );
        Ok(sqlx::query_as::<_, ClanSummary>(&sql)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Creates a clan and joins the creator as owner, atomically.
    /// `Err(Validation("conflict"))` when name/tag is taken or the creator
    /// already belongs to a clan.
    pub async fn create_clan(
        &self,
        owner_id: i64,
        name: &str,
        tag: &str,
        description: &str,
    ) -> Result<ClanSummary, CoreError> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let result: Result<i64, CoreError> = async {
            let existing: Option<(i64,)> =
                sqlx::query_as("SELECT clan_id FROM clan_members WHERE user_id = ?1")
                    .bind(owner_id)
                    .fetch_optional(&mut *conn)
                    .await?;
            if existing.is_some() {
                return Err(CoreError::Validation("conflict".to_string()));
            }
            let inserted = sqlx::query(
                "INSERT INTO clans (name, tag, description, owner_id) VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(name)
            .bind(tag)
            .bind(description)
            .bind(owner_id)
            .execute(&mut *conn)
            .await
            .map_err(|e| match e {
                sqlx::Error::Database(ref db) if db.is_unique_violation() => {
                    CoreError::Validation("conflict".to_string())
                }
                other => CoreError::Database(other),
            })?;
            let clan_id = inserted.last_insert_rowid();
            sqlx::query(
                "INSERT INTO clan_members (clan_id, user_id, role) VALUES (?1, ?2, 'owner')",
            )
            .bind(clan_id)
            .bind(owner_id)
            .execute(&mut *conn)
            .await?;
            Ok(clan_id)
        }
        .await;
        match result {
            Ok(clan_id) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                self.get_clan(clan_id)
                    .await?
                    .ok_or_else(|| CoreError::Validation("clan vanished".to_string()))
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    /// Joins a clan. `Ok(false)` = clan not found;
    /// `Err(Validation("conflict"))` = already in a clan.
    pub async fn join_clan(&self, user_id: i64, clan_id: i64) -> Result<bool, CoreError> {
        if self.get_clan(clan_id).await?.is_none() {
            return Ok(false);
        }
        match sqlx::query(
            "INSERT INTO clan_members (clan_id, user_id, role) VALUES (?1, ?2, 'member')",
        )
        .bind(clan_id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        {
            Ok(_) => Ok(true),
            Err(sqlx::Error::Database(ref db)) if db.is_unique_violation() => {
                Err(CoreError::Validation("conflict".to_string()))
            }
            Err(e) => Err(CoreError::Database(e)),
        }
    }

    /// Leaves the current clan. Owner leaving transfers ownership to the
    /// earliest-joined remaining member; the last member leaving deletes
    /// the clan. Returns the clan id left, or `None` when not in a clan.
    pub async fn leave_clan(&self, user_id: i64) -> Result<Option<i64>, CoreError> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let result: Result<Option<i64>, CoreError> = async {
            let membership: Option<(i64, String)> =
                sqlx::query_as("SELECT clan_id, role FROM clan_members WHERE user_id = ?1")
                    .bind(user_id)
                    .fetch_optional(&mut *conn)
                    .await?;
            let Some((clan_id, role)) = membership else {
                return Ok(None);
            };
            sqlx::query("DELETE FROM clan_members WHERE user_id = ?1")
                .bind(user_id)
                .execute(&mut *conn)
                .await?;
            let next: Option<(i64,)> = sqlx::query_as(
                "SELECT user_id FROM clan_members WHERE clan_id = ?1
                 ORDER BY joined_at ASC, user_id ASC LIMIT 1",
            )
            .bind(clan_id)
            .fetch_optional(&mut *conn)
            .await?;
            match next {
                None => {
                    sqlx::query("DELETE FROM clans WHERE id = ?1")
                        .bind(clan_id)
                        .execute(&mut *conn)
                        .await?;
                }
                Some((next_owner,)) if role == "owner" => {
                    sqlx::query(
                        "UPDATE clan_members SET role = 'owner'
                         WHERE clan_id = ?1 AND user_id = ?2",
                    )
                    .bind(clan_id)
                    .bind(next_owner)
                    .execute(&mut *conn)
                    .await?;
                    sqlx::query("UPDATE clans SET owner_id = ?2 WHERE id = ?1")
                        .bind(clan_id)
                        .bind(next_owner)
                        .execute(&mut *conn)
                        .await?;
                }
                Some(_) => {}
            }
            Ok(Some(clan_id))
        }
        .await;
        match result {
            Ok(v) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(v)
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    /// Deletes a clan when `user_id` is its owner.
    /// `Ok(true)` deleted, `Ok(false)` not found, `Err(Validation("forbidden"))`
    /// when the clan exists but the user is not the owner.
    pub async fn delete_clan(&self, user_id: i64, clan_id: i64) -> Result<bool, CoreError> {
        let owner: Option<(i64,)> = sqlx::query_as("SELECT owner_id FROM clans WHERE id = ?1")
            .bind(clan_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some((owner_id,)) = owner else {
            return Ok(false);
        };
        if owner_id != user_id {
            return Err(CoreError::Validation("forbidden".to_string()));
        }
        sqlx::query("DELETE FROM clan_members WHERE clan_id = ?1")
            .bind(clan_id)
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM clans WHERE id = ?1")
            .bind(clan_id)
            .execute(&self.pool)
            .await?;
        Ok(true)
    }

    /// Fetches public score metadata required to package a `.osr` download for `score_id`.
    pub async fn get_score_for_replay_download(
        &self,
        score_id: i64,
    ) -> Result<Option<ReplayScoreMetadata>, CoreError> {
        let row = sqlx::query_as::<_, ReplayScoreMetadata>(
            "SELECT
                s.id,
                s.mode,
                s.beatmap_md5,
                u.username,
                s.count_300,
                s.count_100,
                s.count_50,
                s.count_geki,
                s.count_katu,
                s.count_miss,
                s.score,
                s.max_combo,
                s.perfect,
                s.mods
             FROM scores s
             JOIN users u ON u.id = s.user_id
             WHERE s.id = ?1 AND u.id != 1
             LIMIT 1",
        )
        .bind(score_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Checks whether a score ID exists in the database before serving its `.osr` file.
    pub async fn score_exists(&self, score_id: i64) -> Result<bool, CoreError> {
        let row: Option<(i64,)> = sqlx::query_as("SELECT id FROM scores WHERE id = ?1 LIMIT 1")
            .bind(score_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    /// Detects duplicate score submissions within the last 60 seconds.
    pub async fn has_recent_duplicate_score(
        &self,
        user_id: i64,
        beatmap_md5: &str,
        score: i64,
        max_combo: i64,
        mods: i64,
    ) -> Result<bool, CoreError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM scores
             WHERE user_id = ?1 AND beatmap_md5 = ?2 AND score = ?3 AND max_combo = ?4 AND mods = ?5
               AND created_at >= datetime('now', '-60 seconds')
             LIMIT 1",
        )
        .bind(user_id)
        .bind(beatmap_md5)
        .bind(score)
        .bind(max_combo)
        .bind(mods)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }

    /// Counts how many active non-bot accounts currently hold Owner privileges.
    pub async fn count_owners(&self) -> Result<i64, CoreError> {
        let (count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM users WHERE id != 1 AND (privileges & 64) != 0")
                .fetch_one(&self.pool)
                .await?;
        Ok(count)
    }

    /// Lists non-bot user accounts for the staff admin panel.
    pub async fn list_users(&self, limit: i64) -> Result<Vec<UserRecord>, CoreError> {
        let rows = sqlx::query_as::<_, UserRecord>(
            "SELECT * FROM users WHERE id != 1 ORDER BY id ASC LIMIT ?1",
        )
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Updates a user's privilege bitmask unconditionally (used by CLI bootstrap).
    pub async fn update_user_privileges(
        &self,
        user_id: i64,
        privileges: i64,
    ) -> Result<Option<UserRecord>, CoreError> {
        sqlx::query("UPDATE users SET privileges = ?2 WHERE id = ?1 AND id != 1")
            .bind(user_id)
            .bind(privileges)
            .execute(&self.pool)
            .await?;
        self.get_user_by_id(user_id).await
    }

    /// Atomically updates a user's role inside a `BEGIN IMMEDIATE` SQLite transaction so
    /// concurrent requests cannot demote the last remaining Owner or allow self-demotion.
    pub async fn update_user_role_atomic(
        &self,
        actor_id: i64,
        target_id: i64,
        new_privileges: i64,
    ) -> Result<Option<UserRecord>, CoreError> {
        use crate::models::is_owner;

        if target_id == 1 {
            return Ok(None);
        }
        if actor_id == target_id && !is_owner(new_privileges) {
            return Err(CoreError::Validation(
                "owners cannot demote themselves".to_string(),
            ));
        }

        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;

        let result: Result<Option<UserRecord>, CoreError> = async {
            let target = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
                .bind(target_id)
                .fetch_optional(&mut *conn)
                .await?;
            let Some(target) = target else {
                return Ok(None);
            };

            if is_owner(target.privileges) && !is_owner(new_privileges) {
                let (owner_count,): (i64,) = sqlx::query_as(
                    "SELECT COUNT(*) FROM users WHERE id != 1 AND (privileges & 64) != 0",
                )
                .fetch_one(&mut *conn)
                .await?;
                if owner_count <= 1 {
                    return Err(CoreError::Validation(
                        "cannot remove the last owner account".to_string(),
                    ));
                }
            }

            sqlx::query("UPDATE users SET privileges = ?2 WHERE id = ?1 AND id != 1")
                .bind(target_id)
                .bind(new_privileges)
                .execute(&mut *conn)
                .await?;
            Self::insert_audit_log_on_conn(
                &mut conn,
                actor_id,
                "update_role",
                "user",
                &target_id.to_string(),
                &format!("privileges {} -> {}", target.privileges, new_privileges),
            )
            .await?;

            let updated = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
                .bind(target_id)
                .fetch_optional(&mut *conn)
                .await?;
            Ok(updated)
        }
        .await;

        match result {
            Ok(val) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(val)
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    /// Updates a cached beatmap's osu!stable ranked status (`0`, `2`, `3`, `4`, `5`).
    pub async fn update_beatmap_status(
        &self,
        md5: &str,
        status: i64,
    ) -> Result<Option<BeatmapRecord>, CoreError> {
        self.update_beatmap_status_with_audit(md5, status, None)
            .await
    }

    /// Same as `update_beatmap_status`, but the audit log row (when an
    /// actor is given) is written in the same transaction: if the audit
    /// insert fails, the status change rolls back too.
    pub async fn update_beatmap_status_with_audit(
        &self,
        md5: &str,
        status: i64,
        actor_id: Option<i64>,
    ) -> Result<Option<BeatmapRecord>, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let previous: Option<i64> = sqlx::query_scalar("SELECT status FROM beatmaps WHERE md5 = ?")
            .bind(md5)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(previous_status) = previous else {
            return Ok(None);
        };
        sqlx::query("UPDATE beatmaps SET status = ?2 WHERE md5 = ?1")
            .bind(md5)
            .bind(status)
            .execute(&mut *tx)
            .await?;
        if previous_status != status {
            Self::refresh_map_players(&mut tx, md5).await?;
        }
        if let Some(actor_id) = actor_id {
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor_id,
                "update_beatmap_status",
                "beatmap",
                md5,
                &format!("status {previous_status} -> {status}"),
            )
            .await?;
        }
        tx.commit().await?;
        self.get_beatmap_by_md5(md5).await
    }

    pub async fn get_first_places(
        &self,
        user_id: i64,
        mode: i64,
        rx: bool,
        limit: i64,
    ) -> Result<(i64, Vec<UserScoreEntry>), CoreError> {
        if rx && mode != 0 {
            return Ok((0, Vec::new()));
        }
        let pred = if rx { LOCAL_RX_PB } else { LOCAL_PB };
        let order = if rx {
            "s.pp DESC, s.score DESC, s.id ASC"
        } else {
            "s.score DESC, s.id ASC"
        };
        let eff_mode = if rx { 0 } else { mode };
        let cte = format!(
            "WITH ranked AS (
                SELECT s.id, s.user_id,
                       ROW_NUMBER() OVER (PARTITION BY s.beatmap_md5 ORDER BY {order}) AS rn
                FROM scores s
                JOIN beatmaps bm ON bm.md5 = s.beatmap_md5 AND bm.status IN (2, 3)
                WHERE s.mode = ?2
                  AND s.user_id != 1
                  AND s.user_id NOT IN (SELECT id FROM users WHERE restricted != 0)
                  AND {pred}
             )"
        );
        let count_sql = format!(
            "{cte} SELECT COUNT(*) FROM ranked WHERE ranked.rn = 1 AND ranked.user_id = ?1"
        );
        let count: i64 = sqlx::query_scalar(&count_sql)
            .bind(user_id)
            .bind(eff_mode)
            .fetch_one(&self.pool)
            .await?;
        if count == 0 {
            return Ok((0, Vec::new()));
        }
        let list_sql = format!(
            "{cte}
             SELECT s.id, s.beatmap_md5, b.set_id AS beatmap_set_id,
                    COALESCE(b.artist || ' - ' || b.title, s.beatmap_md5) AS beatmap_title,
                    COALESCE(b.version, 'Unknown') AS beatmap_version,
                    s.mode, s.score, s.max_combo, s.mods, s.grade, s.accuracy, s.pp,
                    s.status, s.verification_status, 1 AS ranking_eligible, s.created_at
             FROM ranked
             JOIN scores s ON s.id = ranked.id
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE ranked.rn = 1 AND ranked.user_id = ?1
             ORDER BY s.pp DESC, s.score DESC, s.id DESC
             LIMIT ?3"
        );
        let rows = sqlx::query_as::<_, UserScoreEntry>(&list_sql)
            .bind(user_id)
            .bind(eff_mode)
            .bind(limit.clamp(1, 50))
            .fetch_all(&self.pool)
            .await?;
        Ok((count, rows))
    }
    pub async fn has_pending_rank_request(&self, md5: &str) -> Result<bool, CoreError> {
        Ok(sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM beatmap_rank_requests WHERE beatmap_md5=?1 AND status='pending'",
        )
        .bind(md5)
        .fetch_one(&self.pool)
        .await?
            > 0)
    }
    pub async fn create_rank_request(
        &self,
        md5: &str,
        user_id: i64,
        target: i64,
        note: &str,
    ) -> Result<i64, CoreError> {
        let r=sqlx::query("INSERT INTO beatmap_rank_requests(beatmap_md5,requested_by,target_status,note) VALUES(?1,?2,?3,?4)").bind(md5).bind(user_id).bind(target).bind(note).execute(&self.pool).await?;
        Ok(r.last_insert_rowid())
    }
    pub async fn list_rank_requests(
        &self,
        all: bool,
        limit: i64,
    ) -> Result<Vec<RankRequestEntry>, CoreError> {
        let cond = if all { "1=1" } else { "r.status='pending'" };
        let sql=format!("SELECT r.id,r.beatmap_md5,b.id AS beatmap_id,b.set_id AS beatmap_set_id,b.artist,b.title,b.version,b.stars,b.mode,b.status AS current_status,r.target_status,r.note,r.requested_by,u.username AS requester_username,r.status,r.created_at,r.reviewed_by,r.reviewed_at FROM beatmap_rank_requests r JOIN beatmaps b ON b.md5=r.beatmap_md5 JOIN users u ON u.id=r.requested_by WHERE {cond} ORDER BY r.created_at DESC,r.id DESC LIMIT ?1");
        Ok(sqlx::query_as(&sql)
            .bind(limit.clamp(1, 100))
            .fetch_all(&self.pool)
            .await?)
    }
    /// Returns Ok(Some(md5)) approved/rejected, Ok(None) not found, Err Validation "conflict"
    pub async fn resolve_rank_request(
        &self,
        id: i64,
        actor: i64,
        approve: bool,
        new_status: Option<i64>,
    ) -> Result<Option<(String, i64)>, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let row:Option<(String,i64,String,i64)>=sqlx::query_as("SELECT beatmap_md5,target_status,status,(SELECT status FROM beatmaps WHERE md5=beatmap_rank_requests.beatmap_md5) FROM beatmap_rank_requests WHERE id=?1").bind(id).fetch_optional(&mut *tx).await?;
        let Some((md5, target, status, prev)) = row else {
            return Ok(None);
        };
        if status != "pending" {
            return Err(CoreError::Validation("conflict".into()));
        }
        if approve {
            let ns = new_status.unwrap_or(target);
            sqlx::query("UPDATE beatmap_rank_requests SET status='approved',reviewed_by=?2,reviewed_at=datetime('now') WHERE id=?1").bind(id).bind(actor).execute(&mut *tx).await?;
            sqlx::query("UPDATE beatmaps SET status=?2 WHERE md5=?1")
                .bind(&md5)
                .bind(ns)
                .execute(&mut *tx)
                .await?;
            if prev != ns {
                Self::refresh_map_players(&mut tx, &md5).await?;
            }
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor,
                "approve_rank_request",
                "beatmap",
                &md5,
                &format!("request {id} status {prev} -> {ns}"),
            )
            .await?;
            tx.commit().await?;
            Ok(Some((md5, ns)))
        } else {
            sqlx::query("UPDATE beatmap_rank_requests SET status='rejected',reviewed_by=?2,reviewed_at=datetime('now') WHERE id=?1").bind(id).bind(actor).execute(&mut *tx).await?;
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor,
                "reject_rank_request",
                "beatmap",
                &md5,
                &format!("request {id}"),
            )
            .await?;
            tx.commit().await?;
            Ok(Some((md5, prev)))
        }
    }
    pub async fn find_prior_replay_hash_owner(
        &self,
        md5: &str,
        hash: &str,
        user_id: i64,
    ) -> Result<Option<(i64, i64)>, CoreError> {
        Ok(sqlx::query_as("SELECT id,user_id FROM scores WHERE beatmap_md5=?1 AND replay_hash=?2 AND user_id!=?3 ORDER BY id ASC LIMIT 1").bind(md5).bind(hash).bind(user_id).fetch_optional(&self.pool).await?)
    }
    pub async fn insert_score_flag(
        &self,
        score_id: i64,
        user_id: i64,
        flag_type: &str,
        severity: &str,
        details: &str,
    ) -> Result<(), CoreError> {
        sqlx::query("INSERT INTO score_flags(score_id,user_id,flag_type,severity,details) VALUES(?1,?2,?3,?4,?5)").bind(score_id).bind(user_id).bind(flag_type).bind(severity).bind(details).execute(&self.pool).await?;
        Ok(())
    }
    pub async fn list_score_flags(
        &self,
        all: bool,
        limit: i64,
    ) -> Result<Vec<ScoreFlagEntry>, CoreError> {
        let cond = if all { "1=1" } else { "f.status='pending'" };
        let sql=format!("SELECT f.id,f.score_id,f.user_id,u.username,u.country,(u.restricted != 0) AS user_restricted,CASE WHEN (u.privileges & 64)!=0 THEN 'owner' WHEN (u.privileges & 48)!=0 THEN 'admin' ELSE 'player' END AS user_role,s.beatmap_md5,COALESCE(b.artist,'') AS artist,COALESCE(b.title,s.beatmap_md5) AS title,COALESCE(b.version,'Unknown') AS version,s.mode,s.mods,s.pp,s.accuracy,s.max_combo,s.grade,0 AS has_replay,f.flag_type,f.severity,f.details,f.status,f.created_at,f.reviewed_by,f.reviewed_at FROM score_flags f JOIN users u ON u.id=f.user_id JOIN scores s ON s.id=f.score_id LEFT JOIN beatmaps b ON b.md5=s.beatmap_md5 WHERE {cond} ORDER BY f.created_at DESC,f.id DESC LIMIT ?1");
        Ok(sqlx::query_as(&sql)
            .bind(limit.clamp(1, 100))
            .fetch_all(&self.pool)
            .await?)
    }
    /// Ok(Some(target_user_id)), Ok(None) not found, Err Validation conflict/owner/self/bot
    pub async fn resolve_score_flag(
        &self,
        id: i64,
        actor: i64,
        restrict: bool,
    ) -> Result<Option<i64>, CoreError> {
        use crate::models::is_owner;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let row: Option<(i64, String)> =
            sqlx::query_as("SELECT user_id,status FROM score_flags WHERE id=?1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((target, status)) = row else {
            return Ok(None);
        };
        if status != "pending" {
            return Err(CoreError::Validation("conflict".into()));
        }
        if restrict {
            if target == 1 {
                return Err(CoreError::Validation("cannot restrict BanchoBot".into()));
            }
            if target == actor {
                return Err(CoreError::Validation("cannot restrict yourself".into()));
            }
            let privs: i64 = sqlx::query_scalar("SELECT privileges FROM users WHERE id=?1")
                .bind(target)
                .fetch_one(&mut *tx)
                .await?;
            if is_owner(privs) {
                return Err(CoreError::Validation("cannot restrict an owner".into()));
            }
            sqlx::query("UPDATE users SET restricted=1 WHERE id=?1")
                .bind(target)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE score_flags SET status='actioned',reviewed_by=?2,reviewed_at=datetime('now') WHERE user_id=?1 AND status='pending'").bind(target).bind(actor).execute(&mut *tx).await?;
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor,
                "restrict_from_flag",
                "user",
                &target.to_string(),
                &format!("flag {id}"),
            )
            .await?;
        } else {
            sqlx::query("UPDATE score_flags SET status='dismissed',reviewed_by=?2,reviewed_at=datetime('now') WHERE id=?1").bind(id).bind(actor).execute(&mut *tx).await?;
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor,
                "dismiss_score_flag",
                "user",
                &target.to_string(),
                &format!("flag {id}"),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Some(target))
    }

    /// Lists cached beatmaps ordered by most recently added/updated.
    pub async fn list_beatmaps(&self, limit: i64) -> Result<Vec<BeatmapRecord>, CoreError> {
        let rows =
            sqlx::query_as::<_, BeatmapRecord>("SELECT * FROM beatmaps ORDER BY id DESC LIMIT ?1")
                .bind(limit.clamp(1, 500))
                .fetch_all(&self.pool)
                .await?;
        Ok(rows)
    }

    /// Searches cached beatmap metadata for the public beatmap browser.
    ///
    /// `query` is a case-insensitive substring match over title, artist,
    /// version (difficulty name) and creator; LIKE wildcards in the query are
    /// escaped so `%`, `_` and `\` match literally. `score_count` counts all
    /// scores stored on this server for the map, excluding BanchoBot
    /// (`user_id = 1`). Returns the page plus the total number of matches.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_beatmaps(
        &self,
        query: Option<&str>,
        mode: Option<i64>,
        status: Option<i64>,
        min_stars: Option<f64>,
        max_stars: Option<f64>,
        sort: Option<&str>,
        has_scores: bool,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<BeatmapSearchRow>, i64), CoreError> {
        let pattern = query.map(str::trim).filter(|q| !q.is_empty()).map(|q| {
            let escaped = q
                .replace('\\', r"\\")
                .replace('%', r"\%")
                .replace('_', r"\_");
            format!("%{escaped}%")
        });
        let limit = limit.clamp(1, 50);
        let offset = offset.max(0);
        let order_by = match sort.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("default") => {
                "score_count DESC,
                 CASE b.status WHEN 2 THEN 0 WHEN 3 THEN 1 WHEN 4 THEN 2 WHEN 5 THEN 3 ELSE 4 END ASC,
                 b.stars DESC, b.title COLLATE NOCASE ASC, b.id ASC"
            }
            Some("stars_desc") => "b.stars DESC, score_count DESC, b.title COLLATE NOCASE ASC, b.id ASC",
            Some("stars_asc") => "b.stars ASC, score_count DESC, b.title COLLATE NOCASE ASC, b.id ASC",
            Some("bpm_desc") => "b.bpm DESC, score_count DESC, b.title COLLATE NOCASE ASC, b.id ASC",
            Some("title_asc") => "b.title COLLATE NOCASE ASC, b.stars ASC, b.id ASC",
            Some(_) => {
                return Err(CoreError::Validation(
                    "unsupported beatmap sort".to_string(),
                ));
            }
        };
        // One fixed WHERE clause with nullable binds keeps every filter
        // optional without building SQL from user input.
        let where_clause = r"
            WHERE (?1 IS NULL
                   OR b.title LIKE ?1 ESCAPE '\'
                   OR b.artist LIKE ?1 ESCAPE '\'
                   OR b.version LIKE ?1 ESCAPE '\'
                   OR b.creator LIKE ?1 ESCAPE '\')
              AND (?2 IS NULL OR b.mode = ?2)
              AND (?3 IS NULL OR b.status = ?3)
              AND (?4 IS NULL OR b.stars >= ?4)
              AND (?5 IS NULL OR b.stars <= ?5)
              AND (?6 = 0 OR EXISTS (SELECT 1 FROM scores s
                                     WHERE s.beatmap_md5 = b.md5 AND s.user_id != 1))";
        let total: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM beatmaps b {where_clause}"))
                .bind(&pattern)
                .bind(mode)
                .bind(status)
                .bind(min_stars)
                .bind(max_stars)
                .bind(i64::from(has_scores))
                .fetch_one(&self.pool)
                .await?;
        let rows = sqlx::query_as::<_, BeatmapSearchRow>(&format!(
            "SELECT b.id, b.set_id, b.md5, b.title, b.artist, b.version,
                    b.creator, b.mode, b.status, b.stars, b.bpm, b.max_combo,
                    COUNT(s.id) AS score_count
             FROM beatmaps b
             LEFT JOIN scores s ON s.beatmap_md5 = b.md5 AND s.user_id != 1
             {where_clause}
             GROUP BY b.md5
             ORDER BY {order_by}
             LIMIT ?7 OFFSET ?8"
        ))
        .bind(&pattern)
        .bind(mode)
        .bind(status)
        .bind(min_stars)
        .bind(max_stars)
        .bind(i64::from(has_scores))
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        Ok((rows, total))
    }

    /// Lists configured public Bancho channels.
    pub async fn list_channels(&self) -> Result<Vec<ChannelRecord>, CoreError> {
        let channels = sqlx::query_as::<_, ChannelRecord>(
            "SELECT name, topic, auto_join FROM channels ORDER BY name ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(channels)
    }

    /// Returns aggregate counts for the dashboard overview.
    pub async fn get_overview_stats(&self) -> Result<ServerOverviewStats, CoreError> {
        let (registered_users,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM users WHERE id != 1")
                .fetch_one(&self.pool)
                .await?;
        let (total_scores,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM scores")
            .fetch_one(&self.pool)
            .await?;
        let (total_beatmaps,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM beatmaps")
            .fetch_one(&self.pool)
            .await?;

        Ok(ServerOverviewStats {
            registered_users,
            total_scores,
            total_beatmaps,
        })
    }
    // ---- Moderation: restrict + audit log ----

    pub async fn set_user_restricted(
        &self,
        user_id: i64,
        restricted: bool,
    ) -> Result<Option<UserRecord>, CoreError> {
        sqlx::query("UPDATE users SET restricted = ?2 WHERE id = ?1 AND id != 1")
            .bind(user_id)
            .bind(i64::from(restricted))
            .execute(&self.pool)
            .await?;
        self.get_user_by_id(user_id).await
    }

    async fn insert_audit_log_on_conn(
        conn: &mut sqlx::SqliteConnection,
        actor_id: i64,
        action: &str,
        target_type: &str,
        target_id: &str,
        details: &str,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO admin_audit_logs (actor_id, action, target_type, target_id, details)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(actor_id)
        .bind(action)
        .bind(target_type)
        .bind(target_id)
        .bind(details)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Restrict/unrestrict with permission checks and the audit row in one
    /// transaction. Validation messages are stable for API status mapping.
    pub async fn set_user_restricted_atomic(
        &self,
        actor_id: i64,
        target_id: i64,
        restricted: bool,
        reason: &str,
    ) -> Result<Option<UserRecord>, CoreError> {
        use crate::models::is_owner;
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let result: Result<Option<UserRecord>, CoreError> = async {
            if target_id == 1 {
                return Err(CoreError::Validation(
                    "cannot restrict BanchoBot".to_string(),
                ));
            }
            if target_id == actor_id {
                return Err(CoreError::Validation(
                    "cannot restrict yourself".to_string(),
                ));
            }
            let target = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
                .bind(target_id)
                .fetch_optional(&mut *conn)
                .await?;
            let Some(target) = target else {
                return Ok(None);
            };
            if is_owner(target.privileges) {
                return Err(CoreError::Validation(
                    "cannot restrict an owner".to_string(),
                ));
            }
            sqlx::query("UPDATE users SET restricted = ?2 WHERE id = ?1 AND id != 1")
                .bind(target_id)
                .bind(i64::from(restricted))
                .execute(&mut *conn)
                .await?;
            Self::insert_audit_log_on_conn(
                &mut conn,
                actor_id,
                if restricted {
                    "restrict_user"
                } else {
                    "unrestrict_user"
                },
                "user",
                &target_id.to_string(),
                &format!(
                    "restricted {} -> {}{}",
                    target.restricted,
                    i64::from(restricted),
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(": {reason}")
                    }
                ),
            )
            .await?;
            let updated = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
                .bind(target_id)
                .fetch_optional(&mut *conn)
                .await?;
            Ok(updated)
        }
        .await;
        match result {
            Ok(val) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(val)
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    pub async fn create_invite(
        &self,
        code: &str,
        created_by: i64,
        max_uses: i64,
        expires_hours: i64,
    ) -> Result<String, CoreError> {
        let expires: (String,) = sqlx::query_as("SELECT datetime('now', ?1)")
            .bind(format!("+{expires_hours} hours"))
            .fetch_one(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO invite_codes (code, created_by, max_uses, expires_at) VALUES (?1,?2,?3,?4)",
        )
        .bind(code)
        .bind(created_by)
        .bind(max_uses)
        .bind(&expires.0)
        .execute(&self.pool)
        .await?;
        Ok(expires.0)
    }
    pub async fn has_valid_invite(&self, code: &str) -> Result<bool, CoreError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM invite_codes
             WHERE code = ?1 AND revoked = 0 AND uses < max_uses
               AND (expires_at IS NULL OR expires_at > datetime('now'))
             LIMIT 1",
        )
        .bind(code)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }
    pub async fn list_invites(
        &self,
    ) -> Result<Vec<(String, i64, i64, Option<String>, i64, String)>, CoreError> {
        Ok(sqlx::query_as("SELECT code, max_uses, uses, expires_at, revoked, created_at FROM invite_codes ORDER BY created_at DESC")
            .fetch_all(&self.pool).await?)
    }
    pub async fn revoke_invite(&self, code: &str) -> Result<bool, CoreError> {
        Ok(
            sqlx::query("UPDATE invite_codes SET revoked=1 WHERE code=?1")
                .bind(code)
                .execute(&self.pool)
                .await?
                .rows_affected()
                > 0,
        )
    }
    pub async fn create_reset_token(
        &self,
        token_id: &str,
        token_hash: &str,
        user_id: i64,
        created_by: i64,
    ) -> Result<String, CoreError> {
        sqlx::query("UPDATE password_reset_tokens SET used_at=datetime('now') WHERE user_id=?1 AND used_at IS NULL").bind(user_id).execute(&self.pool).await?;
        let expires: (String,) = sqlx::query_as("SELECT datetime('now','+1 hour')")
            .fetch_one(&self.pool)
            .await?;
        sqlx::query("INSERT INTO password_reset_tokens (token_id, token_hash, user_id, created_by, expires_at) VALUES (?1,?2,?3,?4,?5)")
            .bind(token_id).bind(token_hash).bind(user_id).bind(created_by).bind(&expires.0).execute(&self.pool).await?;
        Ok(expires.0)
    }
    pub async fn get_reset_token(
        &self,
        token_id: &str,
    ) -> Result<Option<(String, i64, String, Option<String>)>, CoreError> {
        Ok(sqlx::query_as("SELECT token_hash, user_id, expires_at, used_at FROM password_reset_tokens WHERE token_id=?1 AND expires_at > datetime('now')")
            .bind(token_id).fetch_optional(&self.pool).await?)
    }
    pub async fn consume_reset_token_and_update_password(
        &self,
        token_id: &str,
        user_id: i64,
        new_password_hash: &str,
    ) -> Result<bool, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let token_rows = sqlx::query(
            "UPDATE password_reset_tokens SET used_at = datetime('now')
             WHERE token_id = ?1 AND user_id = ?2 AND used_at IS NULL AND expires_at > datetime('now')",
        )
        .bind(token_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if token_rows == 0 {
            return Ok(false);
        }
        let user_rows = sqlx::query("UPDATE users SET password_hash = ?1 WHERE id = ?2")
            .bind(new_password_hash)
            .bind(user_id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if user_rows == 0 {
            return Ok(false);
        }
        tx.commit().await?;
        Ok(true)
    }

    pub async fn create_web_session(
        &self,
        token_hash: &str,
        user_id: i64,
        ttl_secs: i64,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT OR REPLACE INTO web_sessions (token_hash, user_id, expires_at)
             VALUES (?1, ?2, datetime('now', '+' || ?3 || ' seconds'))",
        )
        .bind(token_hash)
        .bind(user_id)
        .bind(ttl_secs)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_web_session(&self, token_hash: &str) -> Result<Option<(i64, i64)>, CoreError> {
        let row: Option<(i64, i64)> = sqlx::query_as(
            "SELECT user_id, CAST(strftime('%s', expires_at) - strftime('%s', 'now') AS INTEGER)
             FROM web_sessions
             WHERE token_hash = ?1 AND expires_at > datetime('now')",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn delete_web_session(&self, token_hash: &str) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM web_sessions WHERE token_hash = ?1")
            .bind(token_hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_user_web_sessions(
        &self,
        user_id: i64,
        keep_token_hash: Option<&str>,
    ) -> Result<(), CoreError> {
        match keep_token_hash {
            Some(keep) => {
                sqlx::query("DELETE FROM web_sessions WHERE user_id = ?1 AND token_hash != ?2")
                    .bind(user_id)
                    .bind(keep)
                    .execute(&self.pool)
                    .await?;
            }
            None => {
                sqlx::query("DELETE FROM web_sessions WHERE user_id = ?1")
                    .bind(user_id)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn delete_expired_web_sessions(&self) -> Result<u64, CoreError> {
        let res = sqlx::query("DELETE FROM web_sessions WHERE expires_at <= datetime('now')")
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn get_live_announcement(&self) -> Result<Option<String>, CoreError> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT value FROM server_meta WHERE key = 'live_announcement'")
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(v,)| v).filter(|v| !v.trim().is_empty()))
    }

    pub async fn set_live_announcement(&self, text: Option<&str>) -> Result<(), CoreError> {
        let trimmed = text.map(str::trim).filter(|s| !s.is_empty());
        match trimmed {
            Some(msg) => {
                sqlx::query(
                    "INSERT INTO server_meta (key, value) VALUES ('live_announcement', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(msg)
                .execute(&self.pool)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM server_meta WHERE key = 'live_announcement'")
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn insert_audit_log(
        &self,
        actor_id: i64,
        action: &str,
        target_type: &str,
        target_id: &str,
        details: &str,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO admin_audit_logs (actor_id, action, target_type, target_id, details)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(actor_id)
        .bind(action)
        .bind(target_type)
        .bind(target_id)
        .bind(details)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_audit_logs(&self, limit: i64) -> Result<Vec<AdminAuditEntry>, CoreError> {
        let rows = sqlx::query_as::<_, AdminAuditEntry>(
            "SELECT a.id, a.actor_id, u.username AS actor_username, a.action,
                    a.target_type, a.target_id, a.details, a.created_at
             FROM admin_audit_logs a JOIN users u ON u.id = a.actor_id
             ORDER BY a.created_at DESC, a.id DESC LIMIT ?1",
        )
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    // ---- Multiplayer match history ----

    #[allow(clippy::too_many_arguments)]
    pub async fn record_match_game(
        &self,
        existing_match_id: Option<i64>,
        room_id: i64,
        name: &str,
        mode: i64,
        team_type: i64,
        win_condition: i64,
        beatmap_id: i64,
        beatmap_md5: &str,
        beatmap_name: &str,
        mods: i64,
        freemods: bool,
        scores: &[NewMatchScore],
    ) -> Result<i64, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let match_id = match existing_match_id {
            Some(id) => id,
            None => sqlx::query(
                "INSERT INTO multiplayer_matches (room_id, name, mode, team_type, win_condition)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .bind(room_id)
            .bind(name)
            .bind(mode)
            .bind(team_type)
            .bind(win_condition)
            .execute(&mut *tx)
            .await?
            .last_insert_rowid(),
        };
        let game_id = sqlx::query(
            "INSERT INTO multiplayer_match_games
                 (match_id, beatmap_id, beatmap_md5, beatmap_name, mode, mods, freemods)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(match_id)
        .bind(beatmap_id)
        .bind(beatmap_md5)
        .bind(beatmap_name)
        .bind(mode)
        .bind(mods)
        .bind(i64::from(freemods))
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
        for score in scores {
            sqlx::query(
                "INSERT INTO multiplayer_match_scores
                     (game_id, user_id, slot, team, mods, score, max_combo,
                      count_300, count_100, count_50, count_miss, passed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )
            .bind(game_id)
            .bind(score.user_id)
            .bind(score.slot)
            .bind(score.team)
            .bind(score.mods)
            .bind(score.score)
            .bind(score.max_combo)
            .bind(score.count_300)
            .bind(score.count_100)
            .bind(score.count_50)
            .bind(score.count_miss)
            .bind(i64::from(score.passed))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(match_id)
    }

    pub async fn end_match_history(&self, match_id: i64) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE multiplayer_matches SET ended_at = datetime('now')
             WHERE id = ?1 AND ended_at IS NULL",
        )
        .bind(match_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_match_history(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<MatchHistoryEntry>, CoreError> {
        let rows = sqlx::query_as::<_, MatchHistoryEntry>(
            "SELECT m.id, m.room_id, m.name, m.mode, m.team_type, m.win_condition,
                    (SELECT COUNT(*) FROM multiplayer_match_games g WHERE g.match_id = m.id)
                        AS game_count,
                    m.started_at, m.ended_at
             FROM multiplayer_matches m
             ORDER BY m.id DESC LIMIT ?1 OFFSET ?2",
        )
        .bind(limit.clamp(1, 100))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn get_match_history(
        &self,
        match_id: i64,
    ) -> Result<Option<(MatchHistoryEntry, Vec<MatchGameEntry>, Vec<MatchScoreEntry>)>, CoreError>
    {
        let entry = sqlx::query_as::<_, MatchHistoryEntry>(
            "SELECT m.id, m.room_id, m.name, m.mode, m.team_type, m.win_condition,
                    (SELECT COUNT(*) FROM multiplayer_match_games g WHERE g.match_id = m.id)
                        AS game_count,
                    m.started_at, m.ended_at
             FROM multiplayer_matches m WHERE m.id = ?1",
        )
        .bind(match_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(entry) = entry else {
            return Ok(None);
        };
        let games = sqlx::query_as::<_, MatchGameEntry>(
            "SELECT * FROM multiplayer_match_games WHERE match_id = ?1 ORDER BY id ASC",
        )
        .bind(match_id)
        .fetch_all(&self.pool)
        .await?;
        let scores = sqlx::query_as::<_, MatchScoreEntry>(
            "SELECT ms.id, ms.game_id, ms.user_id, u.username, u.country, ms.slot,
                    ms.team, ms.mods, ms.score, ms.max_combo, ms.count_300,
                    ms.count_100, ms.count_50, ms.count_miss, ms.passed
             FROM multiplayer_match_scores ms
             JOIN multiplayer_match_games g ON g.id = ms.game_id
             JOIN users u ON u.id = ms.user_id
             WHERE g.match_id = ?1
             ORDER BY ms.game_id ASC, ms.score DESC, ms.slot ASC",
        )
        .bind(match_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(Some((entry, games, scores)))
    }

    // ---- Background PP recalculation support ----

    /// Scores on one beatmap that may need PP recomputed after ranking:
    /// (score_id, user_id, mode, mods, max_combo, accuracy, count_miss).
    #[allow(clippy::type_complexity)]
    pub async fn scores_for_pp_recalc(
        &self,
        beatmap_md5: &str,
    ) -> Result<Vec<(i64, i64, i64, i64, i64, f64, i64)>, CoreError> {
        let rows = sqlx::query_as(
            "SELECT id, user_id, mode, mods, max_combo, accuracy, count_miss
             FROM scores
             WHERE beatmap_md5 = ?1 AND status IN (1, 2)
               AND verification_status IN ('simulated_verified', 'cursor_simulated', 'structural_only')
             ORDER BY id ASC",
        )
        .bind(beatmap_md5)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn update_score_pp(&self, score_id: i64, pp: f64) -> Result<(), CoreError> {
        sqlx::query("UPDATE scores SET pp = ?2 WHERE id = ?1")
            .bind(score_id)
            .bind(pp)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Recompute stats for every player with a score on this beatmap
    /// (vanilla modes present + RX for mode 0).
    pub async fn refresh_beatmap_players(&self, beatmap_md5: &str) -> Result<(), CoreError> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let result = Self::refresh_map_players(&mut conn, beatmap_md5).await;
        match result {
            Ok(()) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(())
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    /// Atomically apply background PP recalculation: re-checks the beatmap
    /// is still Ranked/Approved inside the write transaction, updates PP,
    /// re-selects Personal Bests and refreshes affected stats. Returns
    /// false (writing nothing) if the status changed meanwhile.
    pub async fn apply_pp_recalc(
        &self,
        beatmap_md5: &str,
        updates: &[(i64, f64)],
    ) -> Result<bool, CoreError> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;
        let result: Result<bool, CoreError> = async {
            let status: Option<i64> =
                sqlx::query_scalar("SELECT status FROM beatmaps WHERE md5 = ?")
                    .bind(beatmap_md5)
                    .fetch_optional(&mut *conn)
                    .await?;
            if !matches!(status, Some(2) | Some(3)) {
                return Ok(false);
            }
            for (score_id, pp) in updates {
                sqlx::query("UPDATE scores SET pp = ?3 WHERE id = ?1 AND beatmap_md5 = ?2")
                    .bind(score_id)
                    .bind(beatmap_md5)
                    .bind(pp)
                    .execute(&mut *conn)
                    .await?;
            }
            Self::refresh_map_players(&mut conn, beatmap_md5).await?;
            Ok(true)
        }
        .await;
        match result {
            Ok(applied) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(applied)
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::is_owner;

    #[tokio::test]
    async fn perf_index_used_for_user_scores_query() {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_rustmambo_perf_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();
        let user = db
            .create_user("PerfQA", "perf@example.com", "password123", "TH", false)
            .await
            .unwrap();
        // Seed enough rows that the planner prefers the index.
        for i in 0..200 {
            sqlx::query(
                "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
                 VALUES(?1,?2,0,1000,100,90,5,5,0,0,'S',99.0,10.0,2,'simulated_verified')",
            )
            .bind(user.id)
            .bind(format!("{i:032x}"))
            .execute(&db.pool)
            .await
            .unwrap();
        }
        sqlx::query("ANALYZE").execute(&db.pool).await.unwrap();
        let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
            "EXPLAIN QUERY PLAN SELECT s.pp, s.accuracy FROM scores s
             WHERE s.user_id = ?1 AND s.mode = ?2 AND s.status = 2
             ORDER BY s.pp DESC LIMIT 100",
        )
        .bind(user.id)
        .bind(0_i64)
        .fetch_all(&db.pool)
        .await
        .unwrap();
        let text = plan
            .iter()
            .map(|row| row.3.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("idx_scores_user_mode_status"),
            "plan should use perf index:\n{text}"
        );
        assert!(!text.contains("SCAN scores"), "full scan:\n{text}");
        // server_meta recorded after first connect; reconnect skips rebuild.
        let recorded: Option<(String,)> =
            sqlx::query_as("SELECT value FROM server_meta WHERE key = 'stats_schema_version'")
                .fetch_optional(&db.pool)
                .await
                .unwrap();
        assert_eq!(recorded.unwrap().0, Database::STATS_SCHEMA_VERSION);
        drop(db);
        let _ = std::fs::remove_file(&tmp_db);
    }

    #[tokio::test]
    async fn password_minimum_length_is_eight() {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_rustmambo_pw_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();
        let short = db
            .create_user("ShortPw", "short@example.com", "1234567", "TH", false)
            .await;
        assert!(short.is_err(), "7-char password must be rejected");
        let ok = db
            .create_user("EightPw", "eight@example.com", "12345678", "TH", false)
            .await;
        assert!(ok.is_ok(), "8-char password must be accepted");
        drop(db);
        let _ = std::fs::remove_file(&tmp_db);
    }

    #[tokio::test]
    async fn concurrent_demotion_preserves_last_owner() {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_rustmambo_conc_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();

        let owner_a = db
            .create_user("OwnerA", "a@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let owner_b = db
            .create_user("OwnerB", "b@example.com", "password123", "TH", false)
            .await
            .unwrap();
        db.update_user_privileges(owner_a.id, PRIV_FULL_OWNER)
            .await
            .unwrap();
        db.update_user_privileges(owner_b.id, PRIV_FULL_OWNER)
            .await
            .unwrap();

        // Both Owners concurrently attempt to demote the other to Player.
        let (res_a, res_b) = tokio::join!(
            db.update_user_role_atomic(owner_a.id, owner_b.id, PRIV_PLAYER),
            db.update_user_role_atomic(owner_b.id, owner_a.id, PRIV_PLAYER),
        );

        let ok_count = [res_a.is_ok(), res_b.is_ok()]
            .into_iter()
            .filter(|&x| x)
            .count();
        assert_eq!(ok_count, 1, "exactly one demotion should succeed");
        assert_eq!(
            db.count_owners().await.unwrap(),
            1,
            "last owner must remain"
        );

        let a_after = db.get_user_by_id(owner_a.id).await.unwrap().unwrap();
        let b_after = db.get_user_by_id(owner_b.id).await.unwrap().unwrap();
        assert!(is_owner(a_after.privileges) || is_owner(b_after.privileges));

        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }

    #[tokio::test]
    async fn ranking_eligibility_excludes_unverified_structural_and_relax_in_std() {
        use crate::models::{is_score_ranking_eligible, UNRANKED_MODS_MASK};

        assert_eq!(UNRANKED_MODS_MASK, 549_464_192);
        assert!(is_score_ranking_eligible(0, 2, 0, "simulated_verified"));
        assert!(!is_score_ranking_eligible(0, 2, 0, "unverified"));
        assert!(!is_score_ranking_eligible(0, 2, 0, "structural_only"));
        assert!(!is_score_ranking_eligible(0, 2, 128, "cursor_simulated"));
        assert!(!is_score_ranking_eligible(0, 2, 128, "simulated_verified"));
        assert!(!is_score_ranking_eligible(0, 1, 0, "simulated_verified"));
        assert!(!is_score_ranking_eligible(1, 2, 0, "structural_only"));
        assert!(!is_score_ranking_eligible(1, 2, 0, "unverified"));

        let tmp_db = std::env::temp_dir().join(format!(
            "osu_rustmambo_elig_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();

        let verified_user = db
            .create_user("VerifiedStd", "v@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let legacy_user = db
            .create_user("LegacyOnly", "l@example.com", "password123", "TH", false)
            .await
            .unwrap();

        // Simulate a legacy pre-hardening `unverified` 250pp score (status=2) that inflated stats
        sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 0, 500000, 300, 200, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 250.0, 2, 'unverified')",
        )
        .bind(verified_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

        // Standard `structural_only` score (missing .osu simulation) must also be excluded
        sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 0, 150000, 120, 100, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 120.0, 2, 'structural_only')",
        )
        .bind(verified_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

        // Relax `cursor_simulated` score submitted through normal flow
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: verified_user.id,
            beatmap_md5: "cccccccccccccccccccccccccccccccc".to_string(),
            mode: 0,
            score: 200_000,
            max_combo: 150,
            count_300: 140,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 10,
            perfect: true,
            mods: 128,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 0.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

        // Genuine `simulated_verified` No-Mod play (42.5pp, 80_000 ranked score)
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: verified_user.id,
            beatmap_md5: "dddddddddddddddddddddddddddddddd".to_string(),
            mode: 0,
            score: 80_000,
            max_combo: 100,
            count_300: 95,
            count_100: 5,
            count_50: 0,
            count_miss: 0,
            count_katu: 2,
            count_geki: 10,
            perfect: true,
            mods: 0,
            grade: "S".to_string(),
            accuracy: 98.5,
            pp: 42.5,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

        // Another user holds a massive `unverified` 500pp legacy score ONLY
        sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 0, 999999, 500, 400, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 500.0, 2, 'unverified')",
        )
        .bind(legacy_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

        // A third user has a genuine `simulated_verified` score with 0.0 PP (rank must use
        // eligible score existence, not `pp > 0` alone).
        let zero_pp_user = db
            .create_user("ZeroPpValid", "z@example.com", "password123", "TH", false)
            .await
            .unwrap();
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: zero_pp_user.id,
            beatmap_md5: "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".to_string(),
            mode: 0,
            score: 12_000,
            max_combo: 20,
            count_300: 15,
            count_100: 5,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 3,
            perfect: false,
            mods: 0,
            grade: "B".to_string(),
            accuracy: 83.33,
            pp: 0.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

        db.recalculate_all_ranking_stats().await.unwrap();

        let v_stats = db
            .get_user_stats(verified_user.id, 0)
            .await
            .unwrap()
            .unwrap();
        assert!((v_stats.pp - 42.5).abs() < 1e-6, "got pp={}", v_stats.pp);
        assert_eq!(v_stats.ranked_score, 80_000);
        assert!((v_stats.accuracy - 98.5).abs() < 1e-6);

        let l_stats = db.get_user_stats(legacy_user.id, 0).await.unwrap().unwrap();
        assert!((l_stats.pp - 0.0).abs() < 1e-6);
        assert_eq!(l_stats.ranked_score, 0);

        // Global rank & leaderboard must put VerifiedStd #1, ZeroPpValid #2, and LegacyOnly Unranked (None)
        assert_eq!(
            db.get_global_rank(verified_user.id, 0).await.unwrap(),
            Some(1)
        );
        assert_eq!(
            db.get_global_rank(zero_pp_user.id, 0).await.unwrap(),
            Some(2)
        );
        assert_eq!(db.get_global_rank(legacy_user.id, 0).await.unwrap(), None);
        let lb = db.get_leaderboard(0, 10, None).await.unwrap();
        assert_eq!(lb.len(), 2);
        assert_eq!(lb[0].username, "VerifiedStd");
        assert_eq!(lb[0].rank, Some(1));
        assert!(lb[0].ranking_eligible);
        assert_eq!(lb[0].ranked_score, 80_000);
        assert_eq!(lb[1].username, "ZeroPpValid");
        assert_eq!(lb[1].rank, Some(2));
        assert!(lb[1].ranking_eligible);
        assert!(!lb.iter().any(|row| row.user_id == legacy_user.id));

        // top_scores must exclude unverified, structural_only (std), and cursor_simulated scores
        let top = db
            .get_user_top_scores(verified_user.id, 0, 20)
            .await
            .unwrap();
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].verification_status, "simulated_verified");
        assert!(top[0].ranking_eligible);

        // recent_scores MUST preserve all 4 historical scores without deleting/reclassifying
        let recent = db
            .get_user_recent_scores(verified_user.id, 0, 20)
            .await
            .unwrap();
        assert_eq!(recent.len(), 4);
        assert_eq!(recent.iter().filter(|s| s.ranking_eligible).count(), 1);
        assert_eq!(recent.iter().filter(|s| !s.ranking_eligible).count(), 3);
        for status in ["unverified", "cursor_simulated", "structural_only"] {
            let row = recent
                .iter()
                .find(|s| s.verification_status == status)
                .unwrap_or_else(|| panic!("recent history must retain a {status} score"));
            assert!(
                !row.ranking_eligible,
                "{status} must remain visible but non-competitive"
            );
        }
        let recent_verified = recent
            .iter()
            .find(|s| s.verification_status == "simulated_verified")
            .expect("recent history must retain the verified score");
        assert!(recent_verified.ranking_eligible);

        // No historical rows were deleted or reclassified by the stats recalculation.
        let (raw_score_count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM scores WHERE user_id = ?1")
                .bind(verified_user.id)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(raw_score_count, 4);

        // Bancho beatmap leaderboard must exclude unverified scores on `aaaa...` and include verified on `dddd...`
        assert!(db
            .get_beatmap_scores("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 0, 50)
            .await
            .unwrap()
            .is_empty());
        assert!(db
            .get_beatmap_scores("cccccccccccccccccccccccccccccccc", 0, 50)
            .await
            .unwrap()
            .is_empty());
        let d_scores = db
            .get_beatmap_scores("dddddddddddddddddddddddddddddddd", 0, 50)
            .await
            .unwrap();
        assert_eq!(d_scores.len(), 1);
        assert_eq!(d_scores[0].score, 80_000);

        // Stale non-zero stats in `user_stats` (without recalculating) must not grant
        // a competitive rank or leaderboard presence without an eligible score.
        sqlx::query(
            "UPDATE user_stats SET pp = 500.0, ranked_score = 9999999 WHERE user_id = ?1 AND mode = 0",
        )
        .bind(legacy_user.id)
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(db.get_global_rank(legacy_user.id, 0).await.unwrap(), None);
        let stale_lb = db.get_leaderboard(0, 10, None).await.unwrap();
        assert!(!stale_lb.iter().any(|row| row.user_id == legacy_user.id));
        assert_eq!(
            db.get_global_rank(verified_user.id, 0).await.unwrap(),
            Some(1)
        );

        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }

    #[test]
    fn ranking_eligible_predicate_matches_constant() {
        assert_eq!(competitive_predicate(LOCAL_PB, "s"), VANILLA_SQL.as_str());
        assert_eq!(competitive_predicate(LOCAL_RX_PB, "s"), RELAX_SQL.as_str());
    }

    #[tokio::test]
    async fn relax_leaderboard_and_stats_stay_isolated_from_vanilla() {
        use crate::models::is_score_rx_ranking_eligible;

        assert!(is_score_rx_ranking_eligible(0, 2, 128, "cursor_simulated"));
        assert!(!is_score_rx_ranking_eligible(0, 2, 128, "unverified"));
        assert!(!is_score_rx_ranking_eligible(0, 2, 0, "simulated_verified"));
        assert!(!is_score_rx_ranking_eligible(
            0,
            2,
            128 | (1 << 29),
            "cursor_simulated"
        ));
        assert!(!is_score_rx_ranking_eligible(1, 2, 128, "cursor_simulated"));

        let tmp_db = std::env::temp_dir().join(format!(
            "osu_rustmambo_rx_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();

        let rx_player = db
            .create_user("RxStar", "rx@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let vanilla_player = db
            .create_user("VnStar", "vn@example.com", "password123", "TH", false)
            .await
            .unwrap();

        // Legacy unverified RX play must stay in RX history without inflating RX PP.
        sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, '11111111111111111111111111111111', 0, 999999, 300, 200, 0, 0, 0, 0, 0, 1, 128, 'X', 100.0, 888.0, 2, 'unverified')",
        )
        .bind(rx_player.id)
        .execute(&db.pool)
        .await
        .unwrap();

        // Genuine cursor_simulated RX score awards RX PP without polluting Vanilla.
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: rx_player.id,
            beatmap_md5: "22222222222222222222222222222222".to_string(),
            mode: 0,
            score: 120_000,
            max_combo: 120,
            count_300: 118,
            count_100: 2,
            count_50: 0,
            count_miss: 0,
            count_katu: 1,
            count_geki: 15,
            perfect: true,
            mods: 128,
            grade: "S".to_string(),
            accuracy: 98.89,
            pp: 64.5,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

        // Genuine Vanilla play on the same beatmap stays completely separate.
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: vanilla_player.id,
            beatmap_md5: "22222222222222222222222222222222".to_string(),
            mode: 0,
            score: 90_000,
            max_combo: 100,
            count_300: 95,
            count_100: 5,
            count_50: 0,
            count_miss: 0,
            count_katu: 2,
            count_geki: 12,
            perfect: true,
            mods: 0,
            grade: "S".to_string(),
            accuracy: 96.67,
            pp: 55.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

        db.recalculate_all_ranking_stats().await.unwrap();

        // RxStar: RX ranked #1 (64.5pp, 120k), Vanilla Unranked (None, 0pp, 0)
        assert_eq!(db.get_global_rank_rx(rx_player.id).await.unwrap(), Some(1));
        assert_eq!(db.get_global_rank(rx_player.id, 0).await.unwrap(), None);
        let rx_stats = db.get_user_stats_rx(rx_player.id).await.unwrap().unwrap();
        assert!((rx_stats.pp - 64.5).abs() < 1e-6);
        assert_eq!(rx_stats.ranked_score, 120_000);
        let rx_as_vanilla = db.get_user_stats(rx_player.id, 0).await.unwrap().unwrap();
        assert!((rx_as_vanilla.pp - 0.0).abs() < 1e-6);
        assert_eq!(rx_as_vanilla.ranked_score, 0);

        // VnStar: Vanilla ranked #1 (55.0pp, 90k), RX Unranked (None, 0pp, 0)
        assert_eq!(
            db.get_global_rank(vanilla_player.id, 0).await.unwrap(),
            Some(1)
        );
        assert_eq!(
            db.get_global_rank_rx(vanilla_player.id).await.unwrap(),
            None
        );

        // Separate leaderboards match respective ranks and exclude the other ruleset
        let lb_rx = db.get_leaderboard_rx(10, None).await.unwrap();
        assert_eq!(lb_rx.len(), 1);
        assert_eq!(lb_rx[0].username, "RxStar");
        assert_eq!(lb_rx[0].rank, Some(1));

        let lb_vn = db.get_leaderboard(0, 10, None).await.unwrap();
        assert_eq!(lb_vn.len(), 1);
        assert_eq!(lb_vn[0].username, "VnStar");
        assert_eq!(lb_vn[0].rank, Some(1));

        // RxStar's RX recent history keeps both unverified legacy RX and verified RX
        let rx_recent = db
            .get_user_recent_scores_for_ruleset(rx_player.id, 0, true, 10)
            .await
            .unwrap();
        assert_eq!(rx_recent.len(), 2);
        assert_eq!(rx_recent.iter().filter(|s| s.ranking_eligible).count(), 1);

        let md5 = "22222222222222222222222222222222";
        sqlx::query(
            "INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator,status)
            VALUES (1,1,?,'T','A','V','C',2)",
        )
        .bind(md5)
        .execute(&db.pool)
        .await
        .unwrap();
        for status in [4, 5] {
            db.update_beatmap_status(md5, status).await.unwrap();
            assert_eq!(db.get_global_rank_rx(rx_player.id).await.unwrap(), None);
            assert_eq!(
                db.get_global_rank(vanilla_player.id, 0).await.unwrap(),
                None
            );
            assert_eq!(
                db.get_user_stats_rx(rx_player.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .ranked_score,
                0
            );
            assert_eq!(
                db.get_user_stats(vanilla_player.id, 0)
                    .await
                    .unwrap()
                    .unwrap()
                    .ranked_score,
                0
            );
            assert_eq!(db.get_beatmap_scores(md5, 0, 10).await.unwrap().len(), 1);
            db.update_beatmap_status(md5, 3).await.unwrap();
            assert_eq!(db.get_global_rank_rx(rx_player.id).await.unwrap(), Some(1));
            assert_eq!(
                db.get_global_rank(vanilla_player.id, 0).await.unwrap(),
                Some(1)
            );
        }
        db.pool.close().await;
        for _ in 0..2 {
            let reopened = Database::connect(&url).await.unwrap();
            // Boot skips rebuild when server_meta matches; --rebuild-stats
            // (rebuild_stats_now) restores totals on demand.
            reopened.rebuild_stats_now().await.unwrap();
            let stats = reopened
                .get_user_stats_rx(rx_player.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (stats.total_score, stats.playcount, stats.ranked_score),
                (1_119_999, 2, 120_000)
            );
            reopened.pool.close().await;
        }

        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }

    #[tokio::test]
    async fn rx_pb_and_beatmap_standings_rank_by_pp_over_score() {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_rustmambo_rx_pp_pb_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();

        let p1 = db
            .create_user("RxDtHero", "rxdt@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let p2 = db
            .create_user("RxNmAcc", "rxnm@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let stale_user = db
            .create_user("StaleZero", "stale@example.com", "password123", "TH", false)
            .await
            .unwrap();

        let md5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        db.upsert_beatmap(&BeatmapRecord {
            id: 700_001,
            set_id: 700_000,
            md5: md5.to_string(),
            title: "RX PP Map".to_string(),
            artist: "Mambo".to_string(),
            version: "Insane".to_string(),
            creator: "Tester".to_string(),
            mode: 0,
            status: 2,
            stars: 4.5,
            bpm: 180.0,
            max_combo: 100,
        })
        .await
        .unwrap();

        // 1. p1 sets NM+RX 29,800 (200pp), then HDDT+RX 29,600 (450pp): lower score but higher PP must replace PB.
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: p1.id,
            beatmap_md5: md5.to_string(),
            mode: 0,
            score: 29_800,
            max_combo: 100,
            count_300: 99,
            count_100: 1,
            count_50: 0,
            count_miss: 0,
            count_katu: 1,
            count_geki: 20,
            perfect: true,
            mods: 128,
            grade: "S".to_string(),
            accuracy: 99.33,
            pp: 200.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

        let dt_outcome = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: p1.id,
                beatmap_md5: md5.to_string(),
                mode: 0,
                score: 29_600,
                max_combo: 100,
                count_300: 98,
                count_100: 2,
                count_50: 0,
                count_miss: 0,
                count_katu: 2,
                count_geki: 20,
                perfect: true,
                mods: 128 | 64 | 8,
                grade: "SH".to_string(),
                accuracy: 98.67,
                pp: 450.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "cursor_simulated".to_string(),
                replay_hash: None,
            })
            .await
            .unwrap();
        assert!(dt_outcome.is_new_best);
        let p1_stats = db.get_user_stats_rx(p1.id).await.unwrap().unwrap();
        assert!((p1_stats.pp - 450.0).abs() < 1e-6);

        // 2. p2 sets higher score (29,900) but lower PP (180pp): beatmap RX standings must still rank p1 #1.
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: p2.id,
            beatmap_md5: md5.to_string(),
            mode: 0,
            score: 29_900,
            max_combo: 100,
            count_300: 99,
            count_100: 1,
            count_50: 0,
            count_miss: 0,
            count_katu: 1,
            count_geki: 20,
            perfect: true,
            mods: 128,
            grade: "S".to_string(),
            accuracy: 99.33,
            pp: 180.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

        // 3. Even if BanchoBot (user_id=1) has a row, get_beatmap_standings must exclude it.
        sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (1, ?1, 0, 999999, 100, 100, 0, 0, 0, 128, 'X', 100.0, 999.0, 2, 'cursor_simulated')",
        )
        .bind(md5)
        .execute(&db.pool)
        .await
        .unwrap();

        let standings = db
            .get_beatmap_standings(md5, 0, true, None, Some(p2.id), 50, &StandingsScope::Global)
            .await
            .unwrap();
        assert_eq!(standings.len(), 2);
        assert_eq!(standings[0].user_id, p1.id);
        assert_eq!(standings[0].map_rank, 1);
        assert_eq!(standings[1].user_id, p2.id);
        assert_eq!(standings[1].map_rank, 2);

        // 4. Explicit rebuild (boot skips when server_meta matches) resets
        // stale mode=0 totals for users with zero mode=0 scores.
        sqlx::query(
            "UPDATE user_stats SET total_score = 12345, playcount = 7 WHERE user_id = ?1 AND mode = 0",
        )
        .bind(stale_user.id)
        .execute(&db.pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE user_stats_rx SET total_score = 54321, playcount = 9 WHERE user_id = ?1",
        )
        .bind(stale_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

        db.pool.close().await;
        let reopened = Database::connect(&url).await.unwrap();
        reopened.rebuild_stats_now().await.unwrap();
        let stale_vn = reopened
            .get_user_stats(stale_user.id, 0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((stale_vn.total_score, stale_vn.playcount), (0, 0));
        let stale_rx = reopened
            .get_user_stats_rx(stale_user.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((stale_rx.total_score, stale_rx.playcount), (0, 0));
        reopened.pool.close().await;

        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }

    #[tokio::test]
    async fn structural_only_subsidiary_beta_matrix_in_db() {
        // Beta policy regression matrix at the persistence layer:
        // - clean Taiko `structural_only` counts (recent/top/standings/stats/rank)
        // - Taiko `structural_only` + Relax never counts
        // - Catch `unverified` (no replay) never counts
        // - osu!standard `structural_only` never counts under Vanilla or RX
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_rustmambo_structbeta_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();
        let user = db
            .create_user("BetaModes", "beta@example.com", "password123", "TH", false)
            .await
            .unwrap();

        let clean_md5 = "11111111111111111111111111111111";
        let relax_md5 = "22222222222222222222222222222222";
        let unverified_md5 = "33333333333333333333333333333333";
        let std_struct_md5 = "44444444444444444444444444444444";
        let rx_struct_md5 = "55555555555555555555555555555555";
        for (id, md5, mode) in [
            (910_001_i64, clean_md5, 1_i64),
            (910_002, relax_md5, 1),
            (910_003, unverified_md5, 2),
            (910_004, std_struct_md5, 0),
            (910_005, rx_struct_md5, 0),
        ] {
            db.upsert_beatmap(&BeatmapRecord {
                id,
                set_id: 910_000,
                md5: md5.to_string(),
                title: "Beta Matrix".to_string(),
                artist: "QA".to_string(),
                version: "Insane".to_string(),
                creator: "Tester".to_string(),
                mode,
                status: 2,
                stars: 4.0,
                bpm: 180.0,
                max_combo: 100,
            })
            .await
            .unwrap();
        }

        let make_input =
            |md5: &str, mode: i64, mods: i64, verification: &str, pp: f64| NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.to_string(),
                mode,
                score: 100_000,
                max_combo: 100,
                count_300: 90,
                count_100: 5,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 5,
                perfect: false,
                mods,
                grade: "S".to_string(),
                accuracy: 97.0,
                pp,
                passed: true,
                beatmap_ranked: true,
                verification_status: verification.to_string(),
                replay_hash: None,
            };

        db.save_score_and_update_stats(&make_input(clean_md5, 1, 0, "structural_only", 12.0))
            .await
            .unwrap();
        db.save_score_and_update_stats(&make_input(relax_md5, 1, 128, "structural_only", 12.0))
            .await
            .unwrap();
        db.save_score_and_update_stats(&make_input(unverified_md5, 2, 0, "unverified", 12.0))
            .await
            .unwrap();
        db.save_score_and_update_stats(&make_input(std_struct_md5, 0, 0, "structural_only", 12.0))
            .await
            .unwrap();
        db.save_score_and_update_stats(&make_input(rx_struct_md5, 0, 128, "structural_only", 12.0))
            .await
            .unwrap();
        db.recalculate_all_ranking_stats().await.unwrap();

        let eligible = |rows: &[UserScoreEntry], md5: &str| {
            rows.iter()
                .find(|s| s.beatmap_md5 == md5)
                .unwrap_or_else(|| panic!("recent history must retain {md5}"))
                .ranking_eligible
        };

        // Taiko (mode 1): clean structural_only is Beta-eligible everywhere.
        let taiko_recent = db
            .get_user_recent_scores_for_ruleset(user.id, 1, false, 20)
            .await
            .unwrap();
        assert!(!eligible(&taiko_recent, clean_md5));
        assert!(!eligible(&taiko_recent, relax_md5));
        let taiko_top = db.get_user_top_scores(user.id, 1, 20).await.unwrap();
        assert!(!taiko_top.iter().any(|s| s.beatmap_md5 == clean_md5));
        assert!(!taiko_top.iter().any(|s| s.beatmap_md5 == relax_md5));
        assert!(db
            .get_beatmap_scores(clean_md5, 1, 10)
            .await
            .unwrap()
            .is_empty());
        assert!(db
            .get_beatmap_scores(relax_md5, 1, 10)
            .await
            .unwrap()
            .is_empty());
        let taiko_stats = db.get_user_stats(user.id, 1).await.unwrap().unwrap();
        assert_eq!(taiko_stats.ranked_score, 0);
        assert_eq!(db.get_global_rank(user.id, 1).await.unwrap(), None);

        // Catch (mode 2): unverified (no replay) never counts.
        let catch_recent = db
            .get_user_recent_scores_for_ruleset(user.id, 2, false, 20)
            .await
            .unwrap();
        assert!(!eligible(&catch_recent, unverified_md5));
        assert!(db
            .get_user_top_scores(user.id, 2, 20)
            .await
            .unwrap()
            .is_empty());
        assert!(db
            .get_beatmap_scores(unverified_md5, 2, 10)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(db.get_global_rank(user.id, 2).await.unwrap(), None);

        // osu!standard (mode 0): structural_only never counts, Vanilla or RX.
        let std_recent = db
            .get_user_recent_scores_for_ruleset(user.id, 0, false, 20)
            .await
            .unwrap();
        assert!(!eligible(&std_recent, std_struct_md5));
        assert!(!eligible(&std_recent, rx_struct_md5));
        let rx_recent = db
            .get_user_recent_scores_for_ruleset(user.id, 0, true, 20)
            .await
            .unwrap();
        assert!(!eligible(&rx_recent, rx_struct_md5));
        assert!(db
            .get_user_top_scores(user.id, 0, 20)
            .await
            .unwrap()
            .is_empty());
        assert!(db
            .get_user_top_scores_for_ruleset(user.id, 0, true, 20)
            .await
            .unwrap()
            .is_empty());
        assert!(db
            .get_beatmap_scores(std_struct_md5, 0, 10)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(db.get_global_rank(user.id, 0).await.unwrap(), None);
        assert_eq!(db.get_global_rank_rx(user.id).await.unwrap(), None);

        db.pool.close().await;
        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }

    #[tokio::test]
    async fn pp_recalc_reselects_rx_pb_and_audit_is_atomic() {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_aio_recalc_{}_{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
            .await
            .unwrap();
        let user = db
            .create_user("RecalcQA", "recalc@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let admin = db
            .create_user(
                "RecalcAdmin",
                "recalc-admin@example.com",
                "password123",
                "TH",
                false,
            )
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO beatmaps (id,set_id,md5,title,artist,version,creator,mode,status)
             VALUES (9101,9100,'recalc-md5','Song','Artist','Insane','Mapper',0,4)",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        // RX: A higher score, B higher PP after recalc. Vanilla: raw score wins.
        // Unverified C must never become PB.
        for (score, mods, status, verification) in [
            (900_000_i64, 128_i64, 2_i64, "cursor_simulated"),
            (800_000, 128, 1, "cursor_simulated"),
            (950_000, 0, 1, "simulated_verified"),
            (940_000, 0, 2, "simulated_verified"),
            (999_999, 128, 1, "unverified"),
        ] {
            sqlx::query(
                "INSERT INTO scores (user_id,beatmap_md5,mode,score,max_combo,count_300,
                 count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
                 VALUES (?1,'recalc-md5',0,?2,100,100,0,0,0,?3,'X',100,0,?4,?5)",
            )
            .bind(user.id)
            .bind(score)
            .bind(mods)
            .bind(status)
            .bind(verification)
            .execute(&db.pool)
            .await
            .unwrap();
        }
        db.update_beatmap_status("recalc-md5", 2).await.unwrap();
        let ids: Vec<(i64, i64)> = sqlx::query_as("SELECT id, score FROM scores ORDER BY id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
        let updates = vec![
            (ids[0].0, 150.0),
            (ids[1].0, 230.0),
            (ids[2].0, 100.0),
            (ids[3].0, 300.0),
        ];
        assert!(db.apply_pp_recalc("recalc-md5", &updates).await.unwrap());
        // Idempotent re-apply.
        assert!(db.apply_pp_recalc("recalc-md5", &updates).await.unwrap());
        let statuses: Vec<(i64,)> = sqlx::query_as("SELECT status FROM scores ORDER BY id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
        assert_eq!(
            statuses,
            vec![(1,), (2,), (2,), (1,), (1,)],
            "RX PB by PP, Vanilla PB by score, unverified never promoted"
        );
        // Status changed away from ranked: recalc writes nothing.
        db.update_beatmap_status("recalc-md5", 5).await.unwrap();
        assert!(!db.apply_pp_recalc("recalc-md5", &updates).await.unwrap());

        // Audit failure rolls back restrict.
        sqlx::query(
            "CREATE TRIGGER fail_audit BEFORE INSERT ON admin_audit_logs
             BEGIN SELECT RAISE(ABORT, 'audit blocked'); END",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        assert!(db
            .set_user_restricted_atomic(admin.id, user.id, true, "qa")
            .await
            .is_err());
        let after = db.get_user_by_id(user.id).await.unwrap().unwrap();
        assert_eq!(after.restricted, 0, "restrict rolled back with audit");
        sqlx::query("DROP TRIGGER fail_audit")
            .execute(&db.pool)
            .await
            .unwrap();
        db.set_user_restricted_atomic(admin.id, user.id, true, "qa")
            .await
            .unwrap();
        assert_eq!(
            db.get_user_by_id(user.id)
                .await
                .unwrap()
                .unwrap()
                .restricted,
            1
        );
        db.pool.close().await;
        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }

    #[tokio::test]
    async fn concurrent_recalc_and_submissions_keep_pb_invariants() {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_aio_conc_{}_{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
            .await
            .unwrap();
        let mut users = Vec::new();
        for i in 0..4 {
            users.push(
                db.create_user(
                    &format!("ConcQA{i}"),
                    &format!("conc{i}@example.com"),
                    "password123",
                    "TH",
                    false,
                )
                .await
                .unwrap(),
            );
        }
        sqlx::query(
            "INSERT INTO beatmaps (id,set_id,md5,title,artist,version,creator,mode,status)
             VALUES (9201,9200,'conc-md5','Song','Artist','Insane','Mapper',0,2)",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        // Concurrent submissions (Vanilla + RX, several users) racing
        // repeated PP recalcs of the same map.
        let mut handles = Vec::new();
        for (index, user) in users.iter().enumerate() {
            for round in 0..3 {
                let db = db.clone();
                let user_id = user.id;
                let rx = (index + round) % 2 == 0;
                handles.push(tokio::spawn(async move {
                    let input = crate::models::NewScoreInput {
                        user_id,
                        beatmap_md5: "conc-md5".to_string(),
                        mode: 0,
                        score: 500_000 + (round as i64) * 10_000,
                        max_combo: 100,
                        count_300: 100,
                        count_100: 0,
                        count_50: 0,
                        count_miss: 0,
                        count_katu: 0,
                        count_geki: 0,
                        perfect: false,
                        mods: if rx { 128 } else { 0 },
                        grade: "X".to_string(),
                        accuracy: 100.0,
                        pp: 100.0 + (round as f64) * 50.0,
                        passed: true,
                        beatmap_ranked: true,
                        verification_status: if rx {
                            "cursor_simulated".to_string()
                        } else {
                            "simulated_verified".to_string()
                        },
                        replay_hash: None,
                    };
                    db.save_score_and_update_stats(&input).await.unwrap();
                }));
            }
        }
        for _ in 0..3 {
            let db = db.clone();
            handles.push(tokio::spawn(async move {
                let scores = db.scores_for_pp_recalc("conc-md5").await.unwrap();
                let updates: Vec<(i64, f64)> = scores.iter().map(|s| (s.0, 200.0)).collect();
                db.apply_pp_recalc("conc-md5", &updates).await.unwrap();
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }
        // Invariant: at most one eligible PB per user+ruleset on the map.
        let dupes: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT user_id, COUNT(*) FROM scores
             WHERE beatmap_md5='conc-md5' AND status=2
               AND ((mods & 128) != 0)
             GROUP BY user_id HAVING COUNT(*) > 1",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap();
        assert!(dupes.is_empty(), "duplicate RX PBs: {dupes:?}");
        let dupes_vanilla: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT user_id, COUNT(*) FROM scores
             WHERE beatmap_md5='conc-md5' AND status=2
               AND ((mods & 128) = 0)
             GROUP BY user_id HAVING COUNT(*) > 1",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap();
        assert!(dupes_vanilla.is_empty(), "duplicate Vanilla PBs");
        let total: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE beatmap_md5='conc-md5'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(total, 12, "no submission lost");
        db.pool.close().await;
        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }
}

#[cfg(test)]
mod validation_tests {
    use super::is_valid_email;

    #[test]
    fn email_validation_cases() {
        for ok in ["docker@example.org", "user+tag@example.com", "a@b.co"] {
            assert!(is_valid_email(ok), "{ok}");
        }
        for bad in [
            "no-at.example.com",
            "a@@example.com",
            "@example.com",
            "a@",
            "a@example",
            "a@.example.com",
            "a@example..com",
            "a b@example.com",
            "a@example.com ",
        ] {
            assert!(!is_valid_email(bad), "{bad}");
        }
        let long = format!("{}@example.com", "a".repeat(250));
        assert!(!is_valid_email(&long));
    }

    #[test]
    fn username_unicode_length() {
        assert_eq!("เหมียว".chars().count(), 6);
        assert!((2..=15).contains(&"เหมียว".chars().count()));
    }
}
