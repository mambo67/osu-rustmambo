mod beatmaps;
mod clans;
mod matches;
mod moderation;
mod scores;
mod sessions;
mod stats;
#[cfg(test)]
mod tests;
mod users;

use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteTransactionManager,
};
use sqlx::{Connection, SqlitePool, TransactionManager};

use crate::models::{ChannelRecord, ServerOverviewStats};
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

fn build_sqlite_pool_options(max_connections: u32) -> SqlitePoolOptions {
    SqlitePoolOptions::new()
        .max_connections(max_connections.max(1))
        .after_release(|conn, _meta| {
            Box::pin(async move {
                // Synchronize with the FIFO SQLite worker thread so any queued
                // Transaction::drop rollback completes before inspecting depth.
                conn.ping().await?;
                let depth = SqliteTransactionManager::get_transaction_depth(conn);
                if depth != 0 {
                    tracing::warn!(
                        transaction_depth = depth,
                        "discarding SQLite connection with stale transaction state on release"
                    );
                    return Ok(false);
                }
                Ok(true)
            })
        })
        .before_acquire(|conn, _meta| {
            Box::pin(async move {
                conn.ping().await?;
                let depth = SqliteTransactionManager::get_transaction_depth(conn);
                if depth != 0 {
                    tracing::warn!(
                        transaction_depth = depth,
                        "discarding SQLite connection with stale transaction state before acquire"
                    );
                    return Ok(false);
                }
                Ok(true)
            })
        })
}

impl Database {
    /// Connects to SQLite, creates the database file if missing, enables WAL, and runs migrations.
    pub async fn connect(database_url: &str) -> Result<Self, CoreError> {
        Self::connect_with_max_connections(database_url, 8).await
    }

    /// Connects to SQLite with an explicit pool size and transaction-state hygiene hooks.
    pub async fn connect_with_max_connections(
        database_url: &str,
        max_connections: u32,
    ) -> Result<Self, CoreError> {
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

        let pool = build_sqlite_pool_options(max_connections)
            .connect_with(options)
            .await?;

        sqlx::migrate!("./migrations").run(&pool).await?;
        let db = Self { pool };
        db.rebuild_stats_if_needed().await?;
        Ok(db)
    }

    /// Stats schema version recorded in `server_meta` after a boot rebuild.
    pub const STATS_SCHEMA_VERSION: &'static str = "6";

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

    /// Atomically updates or clears the live announcement banner and records an audit entry.
    pub async fn set_live_announcement_with_audit(
        &self,
        actor_id: i64,
        text: Option<&str>,
    ) -> Result<(), CoreError> {
        let trimmed = text.map(str::trim).filter(|s| !s.is_empty());
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        match trimmed {
            Some(msg) => {
                sqlx::query(
                    "INSERT INTO server_meta (key, value) VALUES ('live_announcement', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )
                .bind(msg)
                .execute(&mut *tx)
                .await?;
                Self::insert_audit_log_on_conn(
                    &mut tx,
                    actor_id,
                    "set_announcement",
                    "server",
                    "live_announcement",
                    msg,
                )
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM server_meta WHERE key = 'live_announcement'")
                    .execute(&mut *tx)
                    .await?;
                Self::insert_audit_log_on_conn(
                    &mut tx,
                    actor_id,
                    "clear_announcement",
                    "server",
                    "live_announcement",
                    "",
                )
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}
