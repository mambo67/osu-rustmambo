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

    /// Inserts or updates cached beatmap metadata.
    pub async fn upsert_beatmap(&self, b: &BeatmapRecord) -> Result<(), CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        if Self::upsert_beatmap_on_conn(&mut tx, b, None).await? {
            Self::refresh_map_players(&mut tx, &b.md5).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Snapshot only the fields needed for optimistic status checks, without a page limit.
    pub async fn beatmap_sync_statuses(
        &self,
    ) -> Result<std::collections::BTreeMap<String, i64>, CoreError> {
        let rows: Vec<(String, i64)> = sqlx::query_as("SELECT md5, status FROM beatmaps")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.into_iter().collect())
    }

    /// The caller fetches mirror metadata before acquiring the SQLite writer lock.
    pub async fn sync_beatmaps_with_audit(
        &self,
        actor_id: i64,
        target: &str,
        maps: &[BeatmapRecord],
        initial: &std::collections::BTreeMap<String, i64>,
    ) -> Result<(), CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut changed = Vec::new();
        for b in maps {
            if Self::upsert_beatmap_on_conn(&mut tx, b, Some(initial)).await? {
                changed.push(&b.md5);
            }
        }
        let mut affected = std::collections::BTreeSet::new();
        for md5 in changed {
            affected.extend(Self::refresh_map_players_stats_only(&mut tx, md5).await?);
        }
        for (mode, rx) in affected {
            Self::snapshot_ruleset_rank_history_on_conn(&mut tx, mode, rx).await?;
        }
        Self::insert_audit_log_on_conn(
            &mut tx,
            actor_id,
            "sync_beatmaps",
            "beatmap",
            target,
            &format!("synced={}", maps.len()),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn upsert_beatmap_on_conn(
        conn: &mut sqlx::SqliteConnection,
        b: &BeatmapRecord,
        initial: Option<&std::collections::BTreeMap<String, i64>>,
    ) -> Result<bool, CoreError> {
        let previous: Option<i64> = sqlx::query_scalar("SELECT status FROM beatmaps WHERE md5 = ?")
            .bind(&b.md5)
            .fetch_optional(&mut *conn)
            .await?;
        if initial.is_some_and(|values| values.get(&b.md5).copied() != previous) {
            return Err(CoreError::Validation("conflict".into()));
        }
        let result = sqlx::query(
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
        .execute(&mut *conn)
        .await?;
        if result.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound.into());
        }
        Ok(previous != Some(b.status))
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

    /// Updates status for every cached difficulty in a beatmapset atomically,
    /// refreshing affected players and writing one audit log row.
    pub async fn update_beatmapset_status_with_audit(
        &self,
        set_id: i64,
        status: i64,
        actor_id: Option<i64>,
    ) -> Result<Vec<BeatmapRecord>, CoreError> {
        if set_id <= 0 {
            return Ok(Vec::new());
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT md5, status FROM beatmaps WHERE set_id = ?1")
                .bind(set_id)
                .fetch_all(&mut *tx)
                .await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query("UPDATE beatmaps SET status = ?2 WHERE set_id = ?1")
            .bind(set_id)
            .bind(status)
            .execute(&mut *tx)
            .await?;
        let mut affected_rulesets = std::collections::BTreeSet::new();
        for (md5, prev) in &rows {
            if *prev != status {
                affected_rulesets.extend(Self::refresh_map_players_stats_only(&mut tx, md5).await?);
            }
        }
        for (mode, rx) in affected_rulesets {
            Self::snapshot_ruleset_rank_history_on_conn(&mut tx, mode, rx).await?;
        }
        if let Some(actor_id) = actor_id {
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor_id,
                "update_beatmapset_status",
                "beatmapset",
                &set_id.to_string(),
                &format!("count={} status -> {status}", rows.len()),
            )
            .await?;
        }
        let updated = sqlx::query_as::<_, BeatmapRecord>(
            "SELECT * FROM beatmaps WHERE set_id = ?1 ORDER BY mode ASC, stars ASC, version COLLATE NOCASE ASC",
        )
        .bind(set_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// Marks pending rank requests for the given beatmap MD5 hashes as approved or rejected.
    pub async fn resolve_pending_rank_requests_for_md5s(
        &self,
        md5s: &[String],
        actor_id: i64,
        approved: bool,
    ) -> Result<u64, CoreError> {
        if md5s.is_empty() {
            return Ok(0);
        }
        let next_status = if approved { "approved" } else { "rejected" };
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut total = 0u64;
        for md5 in md5s {
            let res = sqlx::query(
                "UPDATE beatmap_rank_requests
                 SET status = ?2, reviewed_by = ?3, reviewed_at = datetime('now')
                 WHERE beatmap_md5 = ?1 AND status = 'pending'",
            )
            .bind(md5)
            .bind(next_status)
            .bind(actor_id)
            .execute(&mut *tx)
            .await?;
            total += res.rows_affected();
        }
        tx.commit().await?;
        Ok(total)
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
}
