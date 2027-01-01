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
    ScoreSubmissionOutcome, ServerOverviewStats, UserRankRequestRecord, UserRecord, UserScoreEntry,
    UserStatsRecord, PRIV_FULL_OWNER, PRIV_PLAYER,
};
use crate::CoreError;

#[allow(unused_imports)]
use super::{
    competitive_predicate, compute_weighted_pp_and_acc, Database, PlayerMatch, StandingsScope,
    LOCAL_PB, LOCAL_RX_PB, RELAX_SQL, VANILLA_SQL,
};

impl Database {
    pub(super) async fn insert_score_flag_idempotent_on_conn(
        conn: &mut sqlx::SqliteConnection,
        score_id: i64,
        user_id: i64,
        flag_type: &str,
        severity: &str,
        details: &str,
    ) -> Result<bool, CoreError> {
        let res = sqlx::query(
            "INSERT INTO score_flags (score_id, user_id, flag_type, severity, details)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE NOT EXISTS (
                 SELECT 1 FROM score_flags
                 WHERE score_id = ?1 AND flag_type = ?3
             )",
        )
        .bind(score_id)
        .bind(user_id)
        .bind(flag_type)
        .bind(severity)
        .bind(details)
        .execute(&mut *conn)
        .await?;
        if res.rows_affected() == 1 {
            return Ok(true);
        }
        // A trigger may silently ignore a write. Only a pre-existing flag
        // (including a reviewed one) makes a zero-row insert safe to accept.
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM score_flags WHERE score_id = ?1 AND flag_type = ?2 AND user_id = ?3)",
        )
        .bind(score_id)
        .bind(flag_type)
        .bind(user_id)
        .fetch_one(conn)
        .await?;
        if !exists {
            return Err(sqlx::Error::RowNotFound.into());
        }
        Ok(false)
    }

    pub async fn insert_score_flag(
        &self,
        score_id: i64,
        user_id: i64,
        flag_type: &str,
        severity: &str,
        details: &str,
    ) -> Result<(), CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Self::insert_score_flag_idempotent_on_conn(
            &mut tx, score_id, user_id, flag_type, severity, details,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Counts pending moderation flags awaiting staff review.
    pub async fn count_pending_score_flags(&self) -> Result<i64, CoreError> {
        let (count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM score_flags WHERE status = 'pending'")
                .fetch_one(&self.pool)
                .await?;
        Ok(count)
    }

    /// Idempotently backfills missing `replay_stealing` flags for scores whose replay hash
    /// matches an earlier score (`p.id < s.id`) by a different user on the same beatmap.
    /// Existing flags in any status (`pending`, `dismissed`, `actioned`) are never duplicated.
    pub async fn reconcile_missing_replay_stealing_flags(&self) -> Result<usize, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let res = sqlx::query(
            "INSERT INTO score_flags (score_id, user_id, flag_type, severity, details)
             SELECT
                 s.id,
                 s.user_id,
                 'replay_stealing',
                 'high',
                 'prior score #' || prior.id || ' by user #' || prior.user_id
             FROM scores s
             JOIN scores prior ON prior.id = (
                 SELECT p.id
                 FROM scores p
                 WHERE p.beatmap_md5 = s.beatmap_md5
                   AND p.replay_hash = s.replay_hash
                   AND p.id < s.id
                 ORDER BY p.id ASC
                 LIMIT 1
             )
             WHERE s.replay_hash IS NOT NULL
               AND trim(s.replay_hash) != ''
               AND prior.user_id != s.user_id
               AND s.user_id != 1
               AND NOT EXISTS (
                   SELECT 1 FROM score_flags f
                   WHERE f.score_id = s.id AND f.flag_type = 'replay_stealing'
               )
             ORDER BY s.id ASC",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(res.rows_affected() as usize)
    }
    pub async fn list_score_flags(
        &self,
        all: bool,
        limit: i64,
    ) -> Result<Vec<ScoreFlagEntry>, CoreError> {
        let cond = if all { "1=1" } else { "f.status='pending'" };
        let sql=format!("SELECT f.id,f.score_id,f.user_id,u.username,u.country,(u.restricted != 0) AS user_restricted,CASE WHEN (u.privileges & 64)!=0 THEN 'owner' WHEN (u.privileges & 48)!=0 THEN 'admin' ELSE 'player' END AS user_role,s.beatmap_md5,COALESCE(b.artist,'') AS artist,COALESCE(b.title,s.beatmap_md5) AS title,COALESCE(b.version,'Unknown') AS version,s.mode,s.mods,s.pp,s.accuracy,s.max_combo,s.grade,s.replay_hash,0 AS has_replay,f.flag_type,f.severity,f.details,f.status,f.created_at,f.reviewed_by,f.reviewed_at FROM score_flags f JOIN users u ON u.id=f.user_id JOIN scores s ON s.id=f.score_id LEFT JOIN beatmaps b ON b.md5=s.beatmap_md5 WHERE {cond} ORDER BY f.created_at DESC,f.id DESC LIMIT ?1");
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

    pub(super) async fn insert_audit_log_on_conn(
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
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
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
                .fetch_optional(&mut *tx)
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
                .execute(&mut *tx)
                .await?;
            Self::insert_audit_log_on_conn(
                &mut tx,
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
                .fetch_optional(&mut *tx)
                .await?;
            Ok(updated)
        }
        .await;
        match result {
            Ok(val) => {
                tx.commit().await?;
                Ok(val)
            }
            Err(e) => Err(e),
        }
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

    pub async fn pp_job_history(&self) -> Result<Vec<AdminAuditEntry>, CoreError> {
        Ok(sqlx::query_as::<_, AdminAuditEntry>(
            "SELECT a.id, a.actor_id, u.username AS actor_username, a.action,
                    a.target_type, a.target_id, a.details, a.created_at
             FROM admin_audit_logs a JOIN users u ON u.id = a.actor_id
             WHERE a.action = 'recalculate_all_pp'
             ORDER BY a.id DESC LIMIT 10",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    // ---- Account export helpers ----

    pub async fn list_user_rank_requests_for_export(
        &self,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<UserRankRequestRecord>, CoreError> {
        let rows = sqlx::query_as::<_, UserRankRequestRecord>(
            "SELECT id, beatmap_md5, target_status, note, status, created_at, reviewed_at
             FROM beatmap_rank_requests
             WHERE requested_by = ?1
             ORDER BY id DESC
             LIMIT ?2",
        )
        .bind(user_id)
        .bind(limit.clamp(1, 1_000))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    // ---- Multiplayer match history ----
}
