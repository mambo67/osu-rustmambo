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
}
