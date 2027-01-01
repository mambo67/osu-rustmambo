#[allow(unused_imports)]
use crate::auth::{hash_plaintext_password, to_safe_name};
#[allow(unused_imports)]
use crate::medals::{evaluate_medals, medal_by_id, MedalEntry, MedalScoreInput};
#[allow(unused_imports)]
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

#[allow(unused_imports)]
use super::{
    competitive_predicate, compute_weighted_pp_and_acc, Database, PlayerMatch, StandingsScope,
    LOCAL_PB, LOCAL_RX_PB, RELAX_SQL, VANILLA_SQL,
};

impl Database {
    /// Returns a deterministic, non-secret audit identifier for an invite code.
    pub fn invite_audit_ref(code: &str) -> String {
        format!("sha256:{}", &crate::auth::sha256_hex(code.as_bytes())[..12])
    }

    /// Returns a deterministic, non-secret audit identifier for a password reset token ID.
    pub fn token_audit_ref(token_id: &str) -> String {
        format!(
            "sha256:{}",
            &crate::auth::sha256_hex(token_id.as_bytes())[..12]
        )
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

    /// Atomically creates an invite code and records a redacted audit log entry.
    pub async fn create_invite_with_audit(
        &self,
        code: &str,
        actor_id: i64,
        max_uses: i64,
        expires_hours: i64,
    ) -> Result<String, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let expires: (String,) = sqlx::query_as("SELECT datetime('now', ?1)")
            .bind(format!("+{expires_hours} hours"))
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO invite_codes (code, created_by, max_uses, expires_at) VALUES (?1,?2,?3,?4)",
        )
        .bind(code)
        .bind(actor_id)
        .bind(max_uses)
        .bind(&expires.0)
        .execute(&mut *tx)
        .await?;
        Self::insert_audit_log_on_conn(
            &mut tx,
            actor_id,
            "create_invite",
            "invite",
            &Self::invite_audit_ref(code),
            &format!("max_uses={max_uses} expires_in_hours={expires_hours}"),
        )
        .await?;
        tx.commit().await?;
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

    /// Atomically revokes an invite code and records a redacted audit log entry.
    pub async fn revoke_invite_with_audit(
        &self,
        code: &str,
        actor_id: i64,
    ) -> Result<bool, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let changed = sqlx::query("UPDATE invite_codes SET revoked=1 WHERE code=?1")
            .bind(code)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
        if changed {
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor_id,
                "revoke_invite",
                "invite",
                &Self::invite_audit_ref(code),
                "",
            )
            .await?;
        }
        tx.commit().await?;
        Ok(changed)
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

    /// Atomically invalidates prior unused reset tokens, stores the new hash, and logs a redacted audit entry.
    pub async fn create_reset_token_with_audit(
        &self,
        token_id: &str,
        token_hash: &str,
        user_id: i64,
        actor_id: i64,
    ) -> Result<String, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "UPDATE password_reset_tokens SET used_at=datetime('now')
             WHERE user_id=?1 AND used_at IS NULL",
        )
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        let expires: (String,) = sqlx::query_as("SELECT datetime('now','+1 hour')")
            .fetch_one(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO password_reset_tokens (token_id, token_hash, user_id, created_by, expires_at)
             VALUES (?1,?2,?3,?4,?5)",
        )
        .bind(token_id)
        .bind(token_hash)
        .bind(user_id)
        .bind(actor_id)
        .bind(&expires.0)
        .execute(&mut *tx)
        .await?;
        Self::insert_audit_log_on_conn(
            &mut tx,
            actor_id,
            "create_reset_token",
            "user",
            &user_id.to_string(),
            &format!("token_ref={}", Self::token_audit_ref(token_id)),
        )
        .await?;
        tx.commit().await?;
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
}
