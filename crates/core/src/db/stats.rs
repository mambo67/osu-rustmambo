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
    /// Rebuilds stats only when `server_meta` does not yet record the
    /// current stats schema version, so restarts are fast. Use
    /// `--rebuild-stats` (or `rebuild_stats_now`) to force a rebuild.
    pub(super) async fn rebuild_stats_if_needed(&self) -> Result<(), CoreError> {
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

    pub(super) async fn recompute_user_mode_stats_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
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

        Ok((weighted_pp, ranked_score_sum, new_accuracy))
    }

    pub(super) async fn recompute_user_rx_stats_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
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

        Ok((weighted_pp, ranked_score_sum, new_accuracy))
    }

    /// Upserts today's (UTC) rank/PP snapshot for every eligible player in `(mode, rx)`
    /// using a single set-based `ROW_NUMBER()` pass over the finalized stats, and prunes
    /// history rows older than 90 days for that ruleset.
    pub(super) async fn snapshot_ruleset_rank_history_on_conn(
        conn: &mut sqlx::SqliteConnection,
        mode: i64,
        rx: bool,
    ) -> Result<(), CoreError> {
        if rx && mode != 0 {
            return Ok(());
        }
        let (stats_table, mode_filter, pred_es) = if rx {
            (
                "user_stats_rx",
                "1 = 1",
                competitive_predicate(LOCAL_RX_PB, "es"),
            )
        } else {
            (
                "user_stats",
                "s.mode = ?1",
                competitive_predicate(LOCAL_PB, "es"),
            )
        };
        let upsert_sql = format!(
            "WITH ranked AS (
                SELECT
                    u.id AS user_id,
                    ROW_NUMBER() OVER (ORDER BY s.pp DESC, s.ranked_score DESC, u.id ASC) AS global_rank,
                    s.pp,
                    s.accuracy
                FROM {stats_table} s
                JOIN users u ON u.id = s.user_id
                WHERE {mode_filter}
                  AND u.id != 1
                  AND u.restricted = 0
                  AND EXISTS (
                      SELECT 1 FROM scores es
                      WHERE es.user_id = u.id AND es.mode = ?1 AND {pred_es}
                  )
            )
            INSERT INTO user_rank_history (user_id, mode, rx, day, global_rank, pp, accuracy)
            SELECT user_id, ?1, ?2, date('now'), global_rank, pp, accuracy
            FROM ranked
            WHERE 1 = 1
            ON CONFLICT(user_id, mode, rx, day) DO UPDATE SET
                global_rank = excluded.global_rank,
                pp = excluded.pp,
                accuracy = excluded.accuracy
            WHERE user_rank_history.global_rank IS NOT excluded.global_rank
               OR user_rank_history.pp IS NOT excluded.pp
               OR user_rank_history.accuracy IS NOT excluded.accuracy"
        );
        sqlx::query(&upsert_sql)
            .bind(mode)
            .bind(i64::from(rx))
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "DELETE FROM user_rank_history
             WHERE mode = ?1 AND rx = ?2
               AND day < date('now', '-90 days')",
        )
        .bind(mode)
        .bind(i64::from(rx))
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Upserts today's (UTC) rank/PP snapshot using a pre-computed rank and
    /// prunes points older than 90 days for that `(mode, rx)`.
    pub(super) async fn snapshot_rank_history_with_rank_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
        rank: Option<i32>,
        pp: f64,
        accuracy: f64,
    ) -> Result<(), CoreError> {
        if user_id == 1 {
            return Ok(());
        }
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

    /// Upserts today's (UTC) rank/PP snapshot when the player is ranked and
    /// prunes points older than 90 days for that `(mode, rx)`.
    #[allow(dead_code)]
    pub(super) async fn snapshot_rank_history_on_conn(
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
        Self::snapshot_rank_history_with_rank_on_conn(conn, user_id, mode, rx, rank, pp, accuracy)
            .await
    }

    /// Recalculates `pp`, `ranked_score`, and `accuracy` for all players strictly from ranking-eligible scores.
    /// Does not delete or modify historical `scores`, `total_score`, or `playcount`.
    pub async fn recalculate_all_ranking_stats(&self) -> Result<(), CoreError> {
        self.rebuild_stats(false).await
    }

    pub(super) async fn rebuild_stats(&self, rebuild_totals: bool) -> Result<(), CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let res: Result<(), CoreError> = async {
            if rebuild_totals {
                sqlx::raw_sql(include_str!("../rebuild_standard_totals.sql"))
                    .execute(&mut *tx)
                    .await?;
            }
            let rows: Vec<(i64, i64)> = sqlx::query_as(
                "SELECT us.user_id, us.mode FROM user_stats us
                 WHERE us.user_id != 1
                   AND (
                     us.pp != 0 OR us.ranked_score != 0 OR us.playcount != 0
                     OR EXISTS (
                       SELECT 1 FROM scores s
                       WHERE s.user_id = us.user_id AND s.mode = us.mode
                     )
                   )",
            )
            .fetch_all(&mut *tx)
            .await?;
            let mut vanilla_modes = std::collections::BTreeSet::new();
            if rebuild_totals {
                vanilla_modes.extend(0..=3);
            }
            for (user_id, mode) in rows {
                Self::recompute_user_mode_stats_on_conn(&mut tx, user_id, mode).await?;
                vanilla_modes.insert(mode);
            }
            let rx_users: Vec<(i64,)> = sqlx::query_as(
                "SELECT rx.user_id FROM user_stats_rx rx
                 WHERE rx.user_id != 1
                   AND (
                     rx.pp != 0 OR rx.ranked_score != 0 OR rx.playcount != 0
                     OR EXISTS (
                       SELECT 1 FROM scores s
                       WHERE s.user_id = rx.user_id AND s.mode = 0 AND (s.mods & 128) != 0
                     )
                   )",
            )
            .fetch_all(&mut *tx)
            .await?;
            let has_rx = rebuild_totals || !rx_users.is_empty();
            for (user_id,) in rx_users {
                Self::recompute_user_rx_stats_on_conn(&mut tx, user_id).await?;
            }
            // Phase 2: snapshot ranks from the finalized stats inside the same transaction.
            for mode in vanilla_modes {
                Self::snapshot_ruleset_rank_history_on_conn(&mut tx, mode, false).await?;
            }
            if has_rx {
                Self::snapshot_ruleset_rank_history_on_conn(&mut tx, 0, true).await?;
            }
            Ok(())
        }
        .await;

        match res {
            Ok(()) => {
                tx.commit().await?;
                Ok(())
            }
            Err(e) => Err(e),
        }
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

    async fn fetch_rank_target_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<Option<(String, f64, i64)>, CoreError> {
        if user_id == 1 || (rx && mode != 0) {
            return Ok(None);
        }
        let pred_sc = if rx {
            competitive_predicate(LOCAL_RX_PB, "sc")
        } else {
            competitive_predicate(LOCAL_PB, "sc")
        };
        let (stats_table, join_mode) = if rx {
            ("user_stats_rx", "")
        } else {
            ("user_stats", "AND s.mode = ?2")
        };
        let target_sql = format!(
            "SELECT UPPER(u.country), u.restricted,
                    COALESCE(s.pp, 0.0), COALESCE(s.ranked_score, 0),
                    EXISTS(
                      SELECT 1 FROM scores sc
                      WHERE sc.user_id = u.id AND sc.mode = ?2 AND {pred_sc}
                    )
             FROM users u
             LEFT JOIN {stats_table} s ON s.user_id = u.id {join_mode}
             WHERE u.id = ?1",
        );
        let target: Option<(String, i64, f64, i64, i64)> = sqlx::query_as(&target_sql)
            .bind(user_id)
            .bind(mode)
            .fetch_optional(&mut *conn)
            .await?;
        let Some((country, restricted, pp, ranked_score, has_eligible)) = target else {
            return Ok(None);
        };
        if restricted != 0 || has_eligible == 0 {
            return Ok(None);
        }
        Ok(Some((country, pp, ranked_score)))
    }

    pub(super) async fn compute_global_rank_for_ruleset_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<Option<i32>, CoreError> {
        Self::compute_rank_for_ruleset_on_conn(conn, user_id, mode, rx, false).await
    }

    /// Same ranking-eligibility rules and tie-breaking as the global rank,
    /// optionally restricted to players in the same country as `user_id`.
    pub(super) async fn compute_rank_for_ruleset_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
        country_only: bool,
    ) -> Result<Option<i32>, CoreError> {
        let Some((country, target_pp, target_ranked_score)) =
            Self::fetch_rank_target_on_conn(conn, user_id, mode, rx).await?
        else {
            return Ok(None);
        };

        let pred_es = if rx {
            competitive_predicate(LOCAL_RX_PB, "es")
        } else {
            competitive_predicate(LOCAL_PB, "es")
        };
        let (stats_table, mode_filter) = if rx {
            ("user_stats_rx", "1 = 1")
        } else {
            ("user_stats", "s.mode = ?1")
        };
        let country_filter = if country_only {
            "AND UPPER(u.country) = ?5"
        } else {
            ""
        };
        let rank_sql = format!(
            "SELECT COUNT(*) + 1
             FROM {stats_table} s
             JOIN users u ON u.id = s.user_id
             WHERE {mode_filter}
               AND s.pp >= ?3
               AND u.id != 1 AND u.restricted = 0
               {country_filter}
               AND (
                 s.pp > ?3
                 OR (s.pp = ?3 AND s.ranked_score > ?4)
                 OR (s.pp = ?3 AND s.ranked_score = ?4 AND u.id < ?2)
               )
               AND EXISTS (
                 SELECT 1 FROM scores es
                 WHERE es.user_id = u.id AND es.mode = ?1 AND {pred_es}
               )"
        );
        let mut query = sqlx::query_as::<_, (i64,)>(&rank_sql)
            .bind(mode)
            .bind(user_id)
            .bind(target_pp)
            .bind(target_ranked_score);
        if country_only {
            query = query.bind(country);
        }
        let row = query.fetch_optional(&mut *conn).await?;

        Ok(row.map(|r| r.0 as i32))
    }

    /// Computes both 1-based global and country rank in a single candidate pass.
    pub(super) async fn compute_global_and_country_ranks_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<(Option<i32>, Option<i32>), CoreError> {
        let Some((country, target_pp, target_ranked_score)) =
            Self::fetch_rank_target_on_conn(conn, user_id, mode, rx).await?
        else {
            return Ok((None, None));
        };

        let pred_es = if rx {
            competitive_predicate(LOCAL_RX_PB, "es")
        } else {
            competitive_predicate(LOCAL_PB, "es")
        };
        let (stats_table, mode_filter) = if rx {
            ("user_stats_rx", "1 = 1")
        } else {
            ("user_stats", "s.mode = ?1")
        };
        let rank_sql = format!(
            "SELECT
                 COUNT(*),
                 COALESCE(SUM(CASE WHEN UPPER(u.country) = ?5 THEN 1 ELSE 0 END), 0)
             FROM {stats_table} s
             JOIN users u ON u.id = s.user_id
             WHERE {mode_filter}
               AND s.pp >= ?3
               AND u.id != 1 AND u.restricted = 0
               AND (
                 s.pp > ?3
                 OR (s.pp = ?3 AND s.ranked_score > ?4)
                 OR (s.pp = ?3 AND s.ranked_score = ?4 AND u.id < ?2)
               )
               AND EXISTS (
                 SELECT 1 FROM scores es
                 WHERE es.user_id = u.id AND es.mode = ?1 AND {pred_es}
               )"
        );
        let (global_ahead, country_ahead): (i64, i64) = sqlx::query_as(&rank_sql)
            .bind(mode)
            .bind(user_id)
            .bind(target_pp)
            .bind(target_ranked_score)
            .bind(country)
            .fetch_one(&mut *conn)
            .await?;

        Ok((
            Some((global_ahead + 1) as i32),
            Some((country_ahead + 1) as i32),
        ))
    }

    pub(super) async fn compute_global_rank_on_conn(
        conn: &mut sqlx::SqliteConnection,
        user_id: i64,
        mode: i64,
    ) -> Result<Option<i32>, CoreError> {
        Self::compute_global_rank_for_ruleset_on_conn(conn, user_id, mode, false).await
    }

    /// Computes both global and country rank from one consistent read snapshot.
    pub async fn get_global_and_country_ranks(
        &self,
        user_id: i64,
        mode: i64,
        rx: bool,
    ) -> Result<(Option<i32>, Option<i32>), CoreError> {
        let mut tx = self.pool.begin().await?;
        let ranks =
            Self::compute_global_and_country_ranks_on_conn(&mut tx, user_id, mode, rx).await;
        tx.commit().await?;
        ranks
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

    pub(super) async fn get_leaderboard_for_ruleset(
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
}
