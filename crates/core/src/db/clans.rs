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

    pub async fn get_clan_by_tag(&self, tag: &str) -> Result<Option<ClanSummary>, CoreError> {
        let sql = format!(
            "{} WHERE UPPER(c.tag) = UPPER(?1) LIMIT 1",
            Self::CLAN_SUMMARY_SELECT
        );
        Ok(sqlx::query_as::<_, ClanSummary>(&sql)
            .bind(tag.trim())
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn list_clan_members(&self, clan_id: i64) -> Result<Vec<ClanMemberEntry>, CoreError> {
        self.list_clan_members_visible(clan_id, true, 0).await
    }

    /// Lists clan members while hiding restricted non-self users from non-staff callers.
    pub async fn list_clan_members_visible(
        &self,
        clan_id: i64,
        include_restricted: bool,
        viewer_id: i64,
    ) -> Result<Vec<ClanMemberEntry>, CoreError> {
        let visibility = if include_restricted {
            ""
        } else {
            " AND (u.restricted = 0 OR u.id = ?2)"
        };
        let sql = format!(
            "SELECT cm.user_id, u.username, u.country, u.privileges,
                    cm.role AS clan_role, COALESCE(st.pp, 0) AS pp, cm.joined_at
             FROM clan_members cm
             JOIN users u ON u.id = cm.user_id
             LEFT JOIN user_stats st ON st.user_id = cm.user_id AND st.mode = 0
             WHERE cm.clan_id = ?1{visibility}
             ORDER BY CASE cm.role WHEN 'owner' THEN 0 ELSE 1 END,
                      pp DESC, cm.joined_at ASC, cm.user_id ASC"
        );
        let mut q = sqlx::query_as::<_, ClanMemberEntry>(&sql).bind(clan_id);
        if !include_restricted {
            q = q.bind(viewer_id);
        }
        Ok(q.fetch_all(&self.pool).await?)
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
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result: Result<i64, CoreError> = async {
            let existing: Option<(i64,)> =
                sqlx::query_as("SELECT clan_id FROM clan_members WHERE user_id = ?1")
                    .bind(owner_id)
                    .fetch_optional(&mut *tx)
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
            .execute(&mut *tx)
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
            .execute(&mut *tx)
            .await?;
            Ok(clan_id)
        }
        .await;
        match result {
            Ok(clan_id) => {
                tx.commit().await?;
                self.get_clan(clan_id)
                    .await?
                    .ok_or_else(|| CoreError::Validation("clan vanished".to_string()))
            }
            Err(e) => Err(e),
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
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result: Result<Option<i64>, CoreError> = async {
            let membership: Option<(i64, String)> =
                sqlx::query_as("SELECT clan_id, role FROM clan_members WHERE user_id = ?1")
                    .bind(user_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            let Some((clan_id, role)) = membership else {
                return Ok(None);
            };
            sqlx::query("DELETE FROM clan_members WHERE user_id = ?1")
                .bind(user_id)
                .execute(&mut *tx)
                .await?;
            let next: Option<(i64,)> = sqlx::query_as(
                "SELECT user_id FROM clan_members WHERE clan_id = ?1
                 ORDER BY joined_at ASC, user_id ASC LIMIT 1",
            )
            .bind(clan_id)
            .fetch_optional(&mut *tx)
            .await?;
            match next {
                None => {
                    sqlx::query("DELETE FROM clans WHERE id = ?1")
                        .bind(clan_id)
                        .execute(&mut *tx)
                        .await?;
                }
                Some((next_owner,)) if role == "owner" => {
                    sqlx::query(
                        "UPDATE clan_members SET role = 'owner'
                         WHERE clan_id = ?1 AND user_id = ?2",
                    )
                    .bind(clan_id)
                    .bind(next_owner)
                    .execute(&mut *tx)
                    .await?;
                    sqlx::query("UPDATE clans SET owner_id = ?2 WHERE id = ?1")
                        .bind(clan_id)
                        .bind(next_owner)
                        .execute(&mut *tx)
                        .await?;
                }
                Some(_) => {}
            }
            Ok(Some(clan_id))
        }
        .await;
        match result {
            Ok(v) => {
                tx.commit().await?;
                Ok(v)
            }
            Err(e) => Err(e),
        }
    }

    /// Atomically transfers ownership of the caller's clan to another member of that clan.
    pub async fn transfer_clan_ownership(
        &self,
        owner_id: i64,
        target_username: &str,
    ) -> Result<(ClanSummary, UserRecord), CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let owned: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM clans WHERE owner_id = ?1 LIMIT 1")
                .bind(owner_id)
                .fetch_optional(&mut *tx)
                .await?;
        let Some((clan_id,)) = owned else {
            return Err(CoreError::Validation("not_owner".to_string()));
        };
        let safe = to_safe_name(target_username.trim());
        let target: Option<UserRecord> = sqlx::query_as(
            "SELECT * FROM users WHERE (username = ?1 OR safe_name = ?2) AND id != 1 LIMIT 1",
        )
        .bind(target_username.trim())
        .bind(&safe)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(target) = target else {
            return Err(CoreError::Validation("target_not_member".to_string()));
        };
        if target.id == owner_id {
            return Err(CoreError::Validation("already_owner".to_string()));
        }
        let in_clan: Option<(i64,)> =
            sqlx::query_as("SELECT clan_id FROM clan_members WHERE clan_id = ?1 AND user_id = ?2")
                .bind(clan_id)
                .bind(target.id)
                .fetch_optional(&mut *tx)
                .await?;
        if in_clan.is_none() {
            return Err(CoreError::Validation("target_not_member".to_string()));
        }
        sqlx::query("UPDATE clan_members SET role = 'member' WHERE clan_id = ?1 AND user_id = ?2")
            .bind(clan_id)
            .bind(owner_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE clan_members SET role = 'owner' WHERE clan_id = ?1 AND user_id = ?2")
            .bind(clan_id)
            .bind(target.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE clans SET owner_id = ?2 WHERE id = ?1")
            .bind(clan_id)
            .bind(target.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let clan = self
            .get_clan(clan_id)
            .await?
            .ok_or_else(|| CoreError::Validation("clan vanished".to_string()))?;
        Ok((clan, target))
    }

    /// Deletes a clan atomically when `user_id` is its owner.
    /// `Ok(true)` deleted, `Ok(false)` not found, `Err(Validation("forbidden"))`
    /// when the clan exists but the user is not the owner.
    pub async fn delete_clan(&self, user_id: i64, clan_id: i64) -> Result<bool, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let owner: Option<(i64,)> = sqlx::query_as("SELECT owner_id FROM clans WHERE id = ?1")
            .bind(clan_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some((owner_id,)) = owner else {
            return Ok(false);
        };
        if owner_id != user_id {
            return Err(CoreError::Validation("forbidden".to_string()));
        }
        sqlx::query("DELETE FROM clan_members WHERE clan_id = ?1")
            .bind(clan_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM clans WHERE id = ?1")
            .bind(clan_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Disbands any clan atomically as staff and records an audit log entry.
    pub async fn disband_clan_by_staff(
        &self,
        actor_id: i64,
        clan_id: i64,
    ) -> Result<Option<ClanSummary>, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let sql = format!("{} WHERE c.id = ?1", Self::CLAN_SUMMARY_SELECT);
        let clan: Option<ClanSummary> = sqlx::query_as(&sql)
            .bind(clan_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(clan) = clan else {
            return Ok(None);
        };
        sqlx::query("DELETE FROM clan_members WHERE clan_id = ?1")
            .bind(clan_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM clans WHERE id = ?1")
            .bind(clan_id)
            .execute(&mut *tx)
            .await?;
        Self::insert_audit_log_on_conn(
            &mut tx,
            actor_id,
            "disband_clan",
            "clan",
            &clan_id.to_string(),
            &format!("[{}] {}", clan.tag, clan.name),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(clan))
    }
}
