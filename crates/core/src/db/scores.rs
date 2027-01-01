#[allow(unused_imports)]
use crate::auth::{hash_plaintext_password, to_safe_name};
#[allow(unused_imports)]
use crate::medals::{evaluate_medals, medal_by_id, MedalEntry, MedalScoreInput};
#[allow(unused_imports)]
use crate::models::{
    is_relax_mod, is_score_ranking_eligible, is_score_rx_ranking_eligible, AdminAuditEntry,
    BeatmapDifficulty, BeatmapRecord, BeatmapScoreEntry, BeatmapSearchRow, ChannelRecord,
    ClanMemberEntry, ClanSummary, FriendEntry, GradeCounts, LeaderboardEntry,
    LegacyReverifyCandidate, MatchGameEntry, MatchHistoryEntry, MatchScoreEntry, NewMatchScore,
    NewScoreInput, PpRecalcScoreRow, RankHistoryPoint, RankRequestEntry, RecentScoreActivity,
    ReplayScoreMetadata, ScoreDetail, ScoreFlagEntry, ScoreSubmissionOutcome, ServerOverviewStats,
    UserRecord, UserScoreEntry, UserStatsRecord, MOD_RELAX, PRIV_FULL_OWNER, PRIV_PLAYER,
    UNRANKED_MODS_MASK, UNRANKED_RX_MODS_MASK,
};
use crate::CoreError;

#[allow(unused_imports)]
use super::{
    competitive_predicate, compute_weighted_pp_and_acc, Database, PlayerMatch, StandingsScope,
    LOCAL_PB, LOCAL_RX_PB, RELAX_SQL, VANILLA_SQL,
};

#[allow(clippy::too_many_arguments)]
fn medal_input_from_persisted(
    mode: i64,
    status: i64,
    mods: i64,
    count_miss: i64,
    grade: String,
    pp: f64,
    verification_status: String,
    beatmap_stars: Option<f64>,
    beatmap_status: Option<i64>,
) -> MedalScoreInput {
    let passed = status > 0;
    let is_std_rx = mode == 0 && is_relax_mod(mods);
    let map_ranked = matches!(beatmap_status, Some(2) | Some(3));
    let ranking_eligible = passed
        && map_ranked
        && if is_std_rx {
            is_score_rx_ranking_eligible(mode, 2, mods, &verification_status)
        } else {
            is_score_ranking_eligible(mode, 2, mods, &verification_status)
        };
    MedalScoreInput {
        passed,
        count_miss,
        grade,
        pp,
        stars: beatmap_stars,
        mods,
        ranking_eligible,
        verification_status,
    }
}

/// Execution counters for startup medal reconciliation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MedalReconcileStats {
    pub inserted: usize,
    pub score_batches: usize,
    pub scores_scanned: usize,
    pub medal_lookup_queries: usize,
    pub medal_rows_fetched: usize,
}

impl Database {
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
                s.verification_status, s.created_at, s.replay_hash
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
                s.created_at, s.replay_hash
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

    /// Re-select Personal Bests on one beatmap for every player, separately
    /// for Vanilla (score DESC, id ASC) and RX (pp DESC, score DESC, id ASC).
    /// Only scores that would be ranking-eligible as PBs are candidates;
    /// failed/unverified/unranked-mod scores are never promoted.
    pub(super) async fn reselect_personal_bests_on_conn(
        conn: &mut sqlx::SqliteConnection,
        md5: &str,
    ) -> Result<(), CoreError> {
        #[allow(clippy::type_complexity)]
        let rows: Vec<(i64, i64, i64, i64, String, f64, i64, i64)> = sqlx::query_as(
            "SELECT id, user_id, mode, mods, verification_status, pp, score, status
             FROM scores
             WHERE beatmap_md5 = ?1 AND status IN (1, 2)",
        )
        .bind(md5)
        .fetch_all(&mut *conn)
        .await?;

        struct PbCandidate {
            id: i64,
            pp: f64,
            score: i64,
            status: i64,
        }

        // Group eligible candidates by (user_id, mode, rx).
        let mut groups: std::collections::BTreeMap<(i64, i64, bool), Vec<PbCandidate>> =
            std::collections::BTreeMap::new();
        for (id, user_id, mode, mods, verification_status, pp, score, status) in rows {
            if mode == 0
                && (mods & MOD_RELAX) != 0
                && (mods & UNRANKED_RX_MODS_MASK) == 0
                && verification_status == "cursor_simulated"
            {
                groups
                    .entry((user_id, mode, true))
                    .or_default()
                    .push(PbCandidate {
                        id,
                        pp,
                        score,
                        status,
                    });
            } else if (mods & UNRANKED_MODS_MASK) == 0
                && verification_status == "simulated_verified"
            {
                groups
                    .entry((user_id, mode, false))
                    .or_default()
                    .push(PbCandidate {
                        id,
                        pp,
                        score,
                        status,
                    });
            }
        }

        let mut updates: Vec<(i64, i64)> = Vec::new();
        for ((_, _, rx), mut items) in groups {
            if rx {
                items.sort_by(|a, b| {
                    b.pp.total_cmp(&a.pp)
                        .then_with(|| b.score.cmp(&a.score))
                        .then_with(|| a.id.cmp(&b.id))
                });
            } else {
                items.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
            }
            for (index, item) in items.into_iter().enumerate() {
                let desired_status = if index == 0 { 2 } else { 1 };
                if item.status != desired_status {
                    updates.push((item.id, desired_status));
                }
            }
        }

        for (score_id, desired_status) in updates {
            sqlx::query("UPDATE scores SET status = ?2 WHERE id = ?1")
                .bind(score_id)
                .bind(desired_status)
                .execute(&mut *conn)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn refresh_map_players_stats_only(
        conn: &mut sqlx::SqliteConnection,
        md5: &str,
    ) -> Result<std::collections::BTreeSet<(i64, bool)>, CoreError> {
        Self::reselect_personal_bests_on_conn(conn, md5).await?;
        let players: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT DISTINCT user_id, mode FROM scores WHERE beatmap_md5 = ? AND status = 2",
        )
        .bind(md5)
        .fetch_all(&mut *conn)
        .await?;
        let mut affected_rulesets = std::collections::BTreeSet::new();
        for (id, mode) in players {
            Self::recompute_user_mode_stats_on_conn(conn, id, mode).await?;
            affected_rulesets.insert((mode, false));
            if mode == 0 {
                Self::recompute_user_rx_stats_on_conn(conn, id).await?;
                affected_rulesets.insert((0, true));
            }
        }
        Ok(affected_rulesets)
    }

    pub(super) async fn refresh_map_players(
        conn: &mut sqlx::SqliteConnection,
        md5: &str,
    ) -> Result<(), CoreError> {
        let affected_rulesets = Self::refresh_map_players_stats_only(conn, md5).await?;
        for (mode, rx) in affected_rulesets {
            Self::snapshot_ruleset_rank_history_on_conn(conn, mode, rx).await?;
        }
        Ok(())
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
        self.save_score_and_update_stats_with_medals(input, None)
            .await
    }

    /// Persists a submitted score and (when provided) evaluates/inserts earned medals inside
    /// the same `BEGIN IMMEDIATE` transaction using persisted score state and authoritative
    /// beatmap metadata. Duplicate passed retries ignore incoming medal metadata and only
    /// idempotently heal medals justified by the original persisted score while preserving
    /// existing `unlocked_at` timestamps.
    pub async fn save_score_and_update_stats_with_medals(
        &self,
        input: &NewScoreInput,
        medals: Option<&MedalScoreInput>,
    ) -> Result<ScoreSubmissionOutcome, CoreError> {
        let flag = std::sync::atomic::AtomicBool::new(false);
        self.save_score_and_update_stats_with_medals_and_commit_flag(input, medals, &flag)
            .await
    }

    /// Same as [`Self::save_score_and_update_stats_with_medals`], but sets `commit_attempted`
    /// with `Release` ordering immediately before calling `tx.commit()` for a non-duplicate
    /// score so callers can safely decide whether to preserve staged replay evidence on cancel.
    pub async fn save_score_and_update_stats_with_medals_and_commit_flag(
        &self,
        input: &NewScoreInput,
        medals: Option<&MedalScoreInput>,
        commit_attempted: &std::sync::atomic::AtomicBool,
    ) -> Result<ScoreSubmissionOutcome, CoreError> {
        self.save_score_and_update_stats_with_medals_flags_and_commit_flag(
            input,
            medals,
            &[],
            commit_attempted,
        )
        .await
    }

    /// Same as [`Self::save_score_and_update_stats_with_medals_and_commit_flag`], while also
    /// persisting heuristic and `replay_stealing` moderation flags atomically inside the same
    /// `BEGIN IMMEDIATE` transaction (and idempotently healing missing flags on duplicate retries).
    pub async fn save_score_and_update_stats_with_medals_flags_and_commit_flag(
        &self,
        input: &NewScoreInput,
        medals: Option<&MedalScoreInput>,
        heuristic_flags: &[crate::replay::HeuristicFlag],
        commit_attempted: &std::sync::atomic::AtomicBool,
    ) -> Result<ScoreSubmissionOutcome, CoreError> {
        let is_std_rx = input.mode == 0 && is_relax_mod(input.mods);
        #[cfg(test)]
        test_hooks::notify_entering_begin_immediate();
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        // Compute old_rank inside the BEGIN IMMEDIATE transaction so rank delta matches the committed snapshot.
        let old_rank = Self::compute_global_rank_for_ruleset_on_conn(
            &mut tx,
            input.user_id,
            input.mode,
            is_std_rx,
        )
        .await?
        .unwrap_or(0);

        #[derive(sqlx::FromRow)]
        struct DupScoreRow {
            id: i64,
            status: i64,
            replay_hash: Option<String>,
            mode: i64,
            mods: i64,
            count_miss: i64,
            grade: String,
            pp: f64,
            verification_status: String,
            beatmap_stars: Option<f64>,
            beatmap_status: Option<i64>,
        }

        let result: Result<ScoreSubmissionOutcome, CoreError> = async {
            // Atomic duplicate check inside BEGIN IMMEDIATE: separate failed/quit (status=0)
            // from passed (status>0) and match exact mods so a prior quit or different mod set
            // never hides a valid passed submission.
            let status_filter = if input.passed {
                "s.status > 0"
            } else {
                "s.status = 0"
            };
            let dup_row: Option<DupScoreRow> = if let Some(hash) = &input.replay_hash {
                let sql = format!(
                    "SELECT s.id, s.status, s.replay_hash, s.mode, s.mods, s.count_miss,
                            s.grade, s.pp, s.verification_status,
                            b.stars AS beatmap_stars, b.status AS beatmap_status
                     FROM scores s
                     LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
                     WHERE s.user_id=?1 AND s.beatmap_md5=?2 AND s.mode=?3 AND s.replay_hash=?4
                       AND s.mods=?5 AND {status_filter}
                       AND s.created_at >= datetime('now','-60 seconds')
                     ORDER BY s.id DESC LIMIT 1"
                );
                sqlx::query_as(&sql)
                    .bind(input.user_id)
                    .bind(&input.beatmap_md5)
                    .bind(input.mode)
                    .bind(hash)
                    .bind(input.mods)
                    .fetch_optional(&mut *tx)
                    .await?
            } else {
                let sql = format!(
                    "SELECT s.id, s.status, s.replay_hash, s.mode, s.mods, s.count_miss,
                            s.grade, s.pp, s.verification_status,
                            b.stars AS beatmap_stars, b.status AS beatmap_status
                     FROM scores s
                     LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
                     WHERE s.user_id=?1 AND s.beatmap_md5=?2 AND s.mode=?3
                       AND s.score=?4 AND s.max_combo=?5 AND s.mods=?6 AND {status_filter}
                       AND s.created_at >= datetime('now','-60 seconds')
                     ORDER BY s.id DESC LIMIT 1"
                );
                sqlx::query_as(&sql)
                    .bind(input.user_id)
                    .bind(&input.beatmap_md5)
                    .bind(input.mode)
                    .bind(input.score)
                    .bind(input.max_combo)
                    .bind(input.mods)
                    .fetch_optional(&mut *tx)
                    .await?
            };
            if let Some(existing) = dup_row {
                if medals.is_some() && input.passed && existing.status > 0 && input.user_id != 1 {
                    let persisted_medal_input = medal_input_from_persisted(
                        existing.mode,
                        existing.status,
                        existing.mods,
                        existing.count_miss,
                        existing.grade,
                        existing.pp,
                        existing.verification_status,
                        existing.beatmap_stars,
                        existing.beatmap_status,
                    );
                    for medal_id in evaluate_medals(&persisted_medal_input) {
                        sqlx::query(
                            "INSERT OR IGNORE INTO user_medals (user_id, medal_id) VALUES (?1, ?2)",
                        )
                        .bind(input.user_id)
                        .bind(medal_id)
                        .execute(&mut *tx)
                        .await?;
                    }
                }
                let duplicate_repair_eligible = input.passed
                    && existing.status > 0
                    && input.replay_hash.is_some()
                    && existing.replay_hash.as_deref() == input.replay_hash.as_deref();
                let flags_for_dup = if duplicate_repair_eligible {
                    heuristic_flags
                } else {
                    &[]
                };
                let flags_recorded = Self::persist_score_flags_on_conn(
                    &mut tx,
                    existing.id,
                    input.user_id,
                    &input.beatmap_md5,
                    existing.replay_hash.as_deref(),
                    flags_for_dup,
                )
                .await?;
                let stats = if is_std_rx {
                    sqlx::query_as::<_, UserStatsRecord>("SELECT user_id, 0 AS mode, total_score, ranked_score, playcount, accuracy, pp FROM user_stats_rx WHERE user_id=?1").bind(input.user_id).fetch_optional(&mut *tx).await?
                } else {
                    sqlx::query_as::<_, UserStatsRecord>("SELECT user_id, mode, total_score, ranked_score, playcount, accuracy, pp FROM user_stats WHERE user_id=?1 AND mode=?2").bind(input.user_id).bind(input.mode).fetch_optional(&mut *tx).await?
                }.unwrap_or(UserStatsRecord{user_id:input.user_id,mode:input.mode,total_score:0,ranked_score:0,playcount:0,accuracy:100.0,pp:0.0});
                return Ok(ScoreSubmissionOutcome {
                    score_id: existing.id,
                    is_new_best: false,
                    old_rank,
                    new_rank: old_rank,
                    old_pp: stats.pp,
                    new_pp: stats.pp,
                    old_ranked_score: stats.ranked_score,
                    new_ranked_score: stats.ranked_score,
                    old_total_score: stats.total_score,
                    old_accuracy: stats.accuracy,
                    new_accuracy: stats.accuracy,
                    stats,
                    duplicate: true,
                    duplicate_repair_eligible,
                    flags_recorded,
                });
            }

            let old_stats = if is_std_rx {
                sqlx::query_as::<_, UserStatsRecord>(
                    "SELECT user_id, 0 AS mode, total_score, ranked_score, playcount, accuracy, pp
                     FROM user_stats_rx WHERE user_id = ?1",
                )
                .bind(input.user_id)
                .fetch_optional(&mut *tx)
                .await?
            } else {
                sqlx::query_as::<_, UserStatsRecord>(
                    "SELECT user_id, mode, total_score, ranked_score, playcount, accuracy, pp
                     FROM user_stats WHERE user_id = ?1 AND mode = ?2",
                )
                .bind(input.user_id)
                .bind(input.mode)
                .fetch_optional(&mut *tx)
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
                    .fetch_optional(&mut *tx)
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
                                .execute(&mut *tx)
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
            .execute(&mut *tx)
            .await?;

            let score_id = insert_res.last_insert_rowid();

            let (weighted_pp, ranked_score_sum, new_accuracy) = if is_std_rx {
                Self::recompute_user_rx_stats_on_conn(&mut tx, input.user_id).await?
            } else {
                Self::recompute_user_mode_stats_on_conn(&mut tx, input.user_id, input.mode).await?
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
                .execute(&mut *tx)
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
                .execute(&mut *tx)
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

            if medals.is_some() && input.user_id != 1 {
                let stored_pp = if new_eligible { input.pp } else { 0.0 };
                let beatmap_meta: Option<(f64, i64)> =
                    sqlx::query_as("SELECT stars, status FROM beatmaps WHERE md5 = ?1")
                        .bind(&input.beatmap_md5)
                        .fetch_optional(&mut *tx)
                        .await?;
                let mut persisted_medal_input = medal_input_from_persisted(
                    input.mode,
                    score_status,
                    input.mods,
                    input.count_miss,
                    input.grade.clone(),
                    stored_pp,
                    input.verification_status.clone(),
                    beatmap_meta.map(|(stars, _)| stars),
                    beatmap_meta.map(|(_, status)| status),
                );
                persisted_medal_input.ranking_eligible &= new_eligible;
                for medal_id in evaluate_medals(&persisted_medal_input) {
                    sqlx::query(
                        "INSERT OR IGNORE INTO user_medals (user_id, medal_id) VALUES (?1, ?2)",
                    )
                    .bind(input.user_id)
                    .bind(medal_id)
                    .execute(&mut *tx)
                    .await?;
                }
            }

            let flags_recorded = Self::persist_score_flags_on_conn(
                &mut tx,
                score_id,
                input.user_id,
                &input.beatmap_md5,
                input.replay_hash.as_deref(),
                heuristic_flags,
            )
            .await?;

            Ok(ScoreSubmissionOutcome {
                score_id,
                is_new_best,
                old_rank,
                new_rank: 0, // filled in below before commit
                old_pp: old_stats.pp,
                new_pp: weighted_pp,
                old_ranked_score: old_stats.ranked_score,
                new_ranked_score: ranked_score_sum,
                old_total_score: old_stats.total_score,
                old_accuracy: old_stats.accuracy,
                new_accuracy,
                stats: updated_stats,
                duplicate: false,
                duplicate_repair_eligible: false,
                flags_recorded,
            })
        }
        .await;

        match result {
            Ok(mut outcome) => {
                if !outcome.duplicate {
                    let computed_rank = Self::compute_global_rank_for_ruleset_on_conn(
                        &mut tx,
                        input.user_id,
                        input.mode,
                        is_std_rx,
                    )
                    .await?;
                    outcome.new_rank = computed_rank.unwrap_or(0);
                    Self::snapshot_rank_history_with_rank_on_conn(
                        &mut tx,
                        input.user_id,
                        input.mode,
                        is_std_rx,
                        computed_rank,
                        outcome.new_pp,
                        outcome.new_accuracy,
                    )
                    .await?;
                    #[cfg(test)]
                    test_hooks::hit_before_commit().await;
                    #[cfg(osu_test_failpoints)]
                    crate::failpoints::hit("during_db_tx_before_commit");
                    commit_attempted.store(true, std::sync::atomic::Ordering::Release);
                }
                tx.commit().await?;
                Ok(outcome)
            }
            Err(e) => Err(e),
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
                s.created_at, s.replay_hash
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
                s.created_at, s.replay_hash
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

    /// Returns a player's scores across all modes and rulesets for account export,
    /// without duplicating `osu!standard` Relax plays.
    pub async fn list_user_scores_for_export(
        &self,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<UserScoreEntry>, CoreError> {
        let relax_pred = RELAX_SQL.as_str();
        let vanilla_pred = VANILLA_SQL.as_str();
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
                CASE WHEN s.mode = 0 AND (s.mods & 128) != 0 THEN ({relax_pred}) ELSE ({vanilla_pred}) END AS ranking_eligible,
                s.created_at, s.replay_hash
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.user_id = ?1
             ORDER BY s.id DESC
             LIMIT ?2"
        );
        let rows = sqlx::query_as::<_, UserScoreEntry>(&sql)
            .bind(user_id)
            .bind(limit.clamp(1, 10_000))
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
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
                s.created_at, s.replay_hash,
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

    /// Default keyset batch size for startup medal reconciliation.
    pub const MEDAL_RECONCILE_BATCH_SIZE: usize = 2_000;

    /// Bounded in-memory cache of already-known user medal bitmasks.
    pub const MEDAL_RECONCILE_MAX_CACHED_USERS: usize = 16_384;

    /// Idempotently reconciles any missing medals for passed verified scores
    /// (e.g. from historical post-commit medal failures), preserving existing
    /// `unlocked_at` timestamps and performing zero writes when nothing is missing.
    ///
    /// Uses bounded keyset pagination (`s.id > ? ORDER BY s.id ASC LIMIT ?`),
    /// zero-allocation bitmask evaluation, and a bounded per-user medal cache so
    /// repeated users across batches are never re-queried redundantly while peak
    /// memory stays strictly bounded regardless of table size.
    pub async fn reconcile_missing_medals(&self) -> Result<usize, CoreError> {
        Ok(self
            .reconcile_missing_medals_with_stats(
                Self::MEDAL_RECONCILE_BATCH_SIZE,
                Self::MEDAL_RECONCILE_MAX_CACHED_USERS,
            )
            .await?
            .inserted)
    }

    /// Keyset-paginated startup medal reconciliation with configurable batch size.
    pub async fn reconcile_missing_medals_with_batch_size(
        &self,
        batch_size: usize,
    ) -> Result<usize, CoreError> {
        Ok(self
            .reconcile_missing_medals_with_stats(batch_size, Self::MEDAL_RECONCILE_MAX_CACHED_USERS)
            .await?
            .inserted)
    }

    /// Keyset-paginated startup medal reconciliation returning detailed execution stats.
    pub async fn reconcile_missing_medals_with_stats(
        &self,
        batch_size: usize,
        max_cached_users: usize,
    ) -> Result<MedalReconcileStats, CoreError> {
        use std::collections::HashMap;

        const USER_MEDALS_IN_CHUNK: usize = 200;

        #[derive(sqlx::FromRow)]
        struct Row {
            id: i64,
            user_id: i64,
            mode: i64,
            status: i64,
            mods: i64,
            count_miss: i64,
            grade_fast: i64,
            grade_raw: Option<String>,
            pp: f64,
            ver_code: i64,
            beatmap_stars: Option<f64>,
            beatmap_status: Option<i64>,
        }

        let batch_limit = batch_size.clamp(1, 5_000) as i64;
        let cache_cap = max_cached_users.max(1);
        let mut last_id = i64::MIN;
        let mut known_medals: HashMap<i64, u32> = HashMap::new();
        let mut stats = MedalReconcileStats::default();

        loop {
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT s.id, s.user_id, s.mode, s.status, s.mods, s.count_miss,
                        CASE
                            WHEN s.grade IN ('S', 'SH', 'A', 'B', 'C', 'D', 'F') THEN 0
                            WHEN s.grade IN ('X', 'XH', 'SS', 'SSH') THEN 1
                            ELSE 2
                        END AS grade_fast,
                        CASE
                            WHEN s.grade IN ('S', 'SH', 'A', 'B', 'C', 'D', 'F', 'X', 'XH', 'SS', 'SSH') THEN NULL
                            ELSE s.grade
                        END AS grade_raw,
                        s.pp,
                        CASE s.verification_status
                            WHEN 'simulated_verified' THEN 1
                            WHEN 'cursor_simulated' THEN 2
                            WHEN 'structural_only' THEN 3
                            ELSE 0
                        END AS ver_code,
                        b.stars AS beatmap_stars, b.status AS beatmap_status
                 FROM scores s
                 LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
                 WHERE s.id > ?1
                   AND s.user_id != 1
                   AND s.status IN (1, 2)
                   AND s.verification_status IN ('simulated_verified', 'cursor_simulated', 'structural_only')
                 ORDER BY s.id ASC
                 LIMIT ?2",
            )
            .bind(last_id)
            .bind(batch_limit)
            .fetch_all(&self.pool)
            .await?;

            if rows.is_empty() {
                break;
            }
            stats.score_batches += 1;
            stats.scores_scanned += rows.len();
            last_id = rows.last().expect("non-empty batch").id;

            let mut batch_candidates: HashMap<i64, u32> = HashMap::new();
            for s in rows {
                let ver = match s.ver_code {
                    1 => "simulated_verified",
                    2 => "cursor_simulated",
                    3 => "structural_only",
                    _ => continue,
                };
                let passed = s.status > 0;
                let is_ss_grade = match s.grade_fast {
                    0 => false,
                    1 => true,
                    _ => s
                        .grade_raw
                        .as_deref()
                        .is_some_and(crate::medals::is_ss_grade),
                };
                let is_std_rx = s.mode == 0 && is_relax_mod(s.mods);
                let map_ranked = matches!(s.beatmap_status, Some(2) | Some(3));
                let ranking_eligible = passed
                    && map_ranked
                    && if is_std_rx {
                        is_score_rx_ranking_eligible(s.mode, 2, s.mods, ver)
                    } else {
                        is_score_ranking_eligible(s.mode, 2, s.mods, ver)
                    };
                let earned_mask = crate::medals::evaluate_medals_mask_raw(
                    passed,
                    s.count_miss,
                    is_ss_grade,
                    s.pp,
                    s.beatmap_stars,
                    s.mods,
                    ranking_eligible,
                    ver,
                );
                if earned_mask == 0 {
                    continue;
                }
                if let Some(&known) = known_medals.get(&s.user_id) {
                    if earned_mask & !known == 0 {
                        continue;
                    }
                }
                *batch_candidates.entry(s.user_id).or_insert(0) |= earned_mask;
            }

            if batch_candidates.is_empty() {
                continue;
            }

            // Snapshot already-cached users in this batch BEFORE any cache eviction so
            // existing masks are never lost mid-batch (preserving the zero-write invariant).
            let mut batch_known: HashMap<i64, u32> = HashMap::with_capacity(batch_candidates.len());
            let mut uncached_users: Vec<i64> = Vec::new();
            for &uid in batch_candidates.keys() {
                if let Some(&mask) = known_medals.get(&uid) {
                    batch_known.insert(uid, mask);
                } else {
                    uncached_users.push(uid);
                }
            }
            if !uncached_users.is_empty() {
                uncached_users.sort_unstable();
                if known_medals.len().saturating_add(uncached_users.len()) > cache_cap {
                    known_medals.clear();
                }
                let can_cache = uncached_users.len() <= cache_cap;
                let mut fetched_batch: HashMap<i64, u32> = HashMap::new();
                for chunk in uncached_users.chunks(USER_MEDALS_IN_CHUNK) {
                    let placeholders = std::iter::repeat_n("?", chunk.len())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let sql = format!(
                        "SELECT user_id, medal_id FROM user_medals WHERE user_id IN ({placeholders})"
                    );
                    let mut q = sqlx::query_as::<_, (i64, String)>(&sql);
                    for &uid in chunk {
                        q = q.bind(uid);
                    }
                    let found = q.fetch_all(&self.pool).await?;
                    stats.medal_lookup_queries += 1;
                    stats.medal_rows_fetched += found.len();
                    for (uid, mid) in found {
                        if let Some(bit) = crate::medals::medal_bit(&mid) {
                            *fetched_batch.entry(uid).or_insert(0) |= 1u32 << bit;
                        }
                    }
                }
                for uid in uncached_users {
                    let mask = fetched_batch.remove(&uid).unwrap_or(0);
                    batch_known.insert(uid, mask);
                    if can_cache {
                        known_medals.insert(uid, mask);
                    }
                }
            }

            let mut sorted_users: Vec<i64> = batch_candidates.keys().copied().collect();
            sorted_users.sort_unstable();
            let mut missing: Vec<(i64, &'static str)> = Vec::new();
            let mut newly_earned: Vec<(i64, u32)> = Vec::new();
            for uid in sorted_users {
                let need = batch_candidates[&uid];
                let have = batch_known.get(&uid).copied().unwrap_or(0);
                let diff = need & !have;
                if diff != 0 {
                    for (i, def) in crate::medals::MEDAL_CATALOG.iter().enumerate() {
                        if diff & (1u32 << i) != 0 {
                            missing.push((uid, def.id));
                        }
                    }
                    newly_earned.push((uid, diff));
                }
            }
            if missing.is_empty() {
                continue;
            }

            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            for (user_id, medal_id) in missing {
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO user_medals (user_id, medal_id) VALUES (?1, ?2)",
                )
                .bind(user_id)
                .bind(medal_id)
                .execute(&mut *tx)
                .await?;
                stats.inserted += res.rows_affected() as usize;
            }
            tx.commit().await?;
            for (uid, diff) in newly_earned {
                if let Some(entry) = known_medals.get_mut(&uid) {
                    *entry |= diff;
                }
            }
        }

        Ok(stats)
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

    /// Fetches public score metadata required to package a `.osr` download for `score_id`.
    pub async fn get_score_for_replay_download(
        &self,
        score_id: i64,
    ) -> Result<Option<ReplayScoreMetadata>, CoreError> {
        let row = sqlx::query_as::<_, ReplayScoreMetadata>(
            "SELECT
                s.id,
                s.user_id,
                (u.restricted != 0) AS user_restricted,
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
                s.mods,
                s.replay_hash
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
                    s.status, s.verification_status, 1 AS ranking_eligible, s.created_at, s.replay_hash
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
    pub async fn score_replay_hash(
        &self,
        score_id: i64,
    ) -> Result<Option<Option<String>>, CoreError> {
        Ok(
            sqlx::query_scalar::<_, Option<String>>("SELECT replay_hash FROM scores WHERE id=?1")
                .bind(score_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }
    pub async fn score_status_and_replay_hash(
        &self,
        score_id: i64,
    ) -> Result<Option<(i64, Option<String>)>, CoreError> {
        Ok(sqlx::query_as::<_, (i64, Option<String>)>(
            "SELECT status, replay_hash FROM scores WHERE id=?1",
        )
        .bind(score_id)
        .fetch_optional(&self.pool)
        .await?)
    }
    pub async fn score_ids_by_replay_hash(&self, hash: &str) -> Result<Vec<i64>, CoreError> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM scores WHERE replay_hash=?1 AND status>0 ORDER BY id",
        )
        .bind(hash)
        .fetch_all(&self.pool)
        .await?)
    }
    pub(super) async fn find_prior_replay_hash_owner_on_conn(
        conn: &mut sqlx::SqliteConnection,
        md5: &str,
        hash: &str,
        user_id: i64,
        before_score_id: i64,
    ) -> Result<Option<(i64, i64)>, CoreError> {
        if hash.trim().is_empty() {
            return Ok(None);
        }
        // Compare users only after choosing the earliest score. Otherwise a
        // later copy can implicate the first submitter on their next play.
        let first = sqlx::query_as::<_, (i64, i64)>(
            "SELECT id, user_id FROM scores
             WHERE beatmap_md5 = ?1 AND replay_hash = ?2 AND id < ?3
             ORDER BY id LIMIT 1",
        )
        .bind(md5)
        .bind(hash)
        .bind(before_score_id)
        .fetch_optional(conn)
        .await?;
        Ok(first.filter(|&(_, owner)| owner != user_id))
    }

    pub async fn find_prior_replay_hash_owner(
        &self,
        md5: &str,
        hash: &str,
        user_id: i64,
        before_score_id: i64,
    ) -> Result<Option<(i64, i64)>, CoreError> {
        let mut conn = self.pool.acquire().await?;
        Self::find_prior_replay_hash_owner_on_conn(&mut conn, md5, hash, user_id, before_score_id)
            .await
    }

    pub(super) async fn persist_score_flags_on_conn(
        conn: &mut sqlx::SqliteConnection,
        score_id: i64,
        user_id: i64,
        beatmap_md5: &str,
        replay_hash: Option<&str>,
        heuristic_flags: &[crate::replay::HeuristicFlag],
    ) -> Result<usize, CoreError> {
        if user_id == 1 {
            return Ok(0);
        }
        let mut recorded = 0usize;
        for flag in heuristic_flags {
            if Self::insert_score_flag_idempotent_on_conn(
                conn,
                score_id,
                user_id,
                flag.flag_type,
                flag.severity,
                &flag.details,
            )
            .await?
            {
                recorded += 1;
            }
        }
        if let Some(rhash) = replay_hash.filter(|h| !h.is_empty()) {
            if let Some((prior_id, prior_uid)) = Self::find_prior_replay_hash_owner_on_conn(
                conn,
                beatmap_md5,
                rhash,
                user_id,
                score_id,
            )
            .await?
            {
                let details = format!("prior score #{prior_id} by user #{prior_uid}");
                if Self::insert_score_flag_idempotent_on_conn(
                    conn,
                    score_id,
                    user_id,
                    "replay_stealing",
                    "high",
                    &details,
                )
                .await?
                {
                    recorded += 1;
                }
            }
        }
        Ok(recorded)
    }
    /// Scores on one beatmap that may need PP recomputed after ranking:
    /// Loads ranking-eligible (or RX-eligible) scores with exact hit counts
    /// and total score, excluding unranked mods (Autopilot, Autoplay, Cinema,
    /// Target, ScoreV2, and non-standard Relax).
    pub async fn scores_for_pp_recalc(
        &self,
        beatmap_md5: &str,
    ) -> Result<Vec<PpRecalcScoreRow>, CoreError> {
        let rows = sqlx::query_as::<_, PpRecalcScoreRow>(
            "SELECT id, user_id, mode, mods, score, max_combo,
                    count_300, count_100, count_50, count_geki, count_katu, count_miss
             FROM scores
             WHERE beatmap_md5 = ?1 AND status IN (1, 2)
               AND verification_status IN ('simulated_verified', 'cursor_simulated', 'structural_only')
               AND (
                   (mode = 0 AND (mods & ?2) != 0 AND (mods & ?3) = 0)
                   OR (mods & ?4) = 0
               )
             ORDER BY id ASC",
        )
        .bind(beatmap_md5)
        .bind(MOD_RELAX)
        .bind(UNRANKED_RX_MODS_MASK)
        .bind(UNRANKED_MODS_MASK)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Lists distinct Ranked/Approved beatmaps `(beatmap_id, md5)` that have at
    /// least one score eligible for PP recalculation.
    pub async fn list_ranked_beatmaps_for_pp_recalc(
        &self,
    ) -> Result<Vec<(i64, String)>, CoreError> {
        let rows = sqlx::query_as::<_, (i64, String)>(
            "SELECT DISTINCT b.id, b.md5
             FROM beatmaps b
             JOIN scores s ON s.beatmap_md5 = b.md5
             WHERE b.status IN (2, 3)
               AND s.status IN (1, 2)
               AND s.verification_status IN ('simulated_verified', 'cursor_simulated', 'structural_only')
               AND (
                   (s.mode = 0 AND (s.mods & ?1) != 0 AND (s.mods & ?2) = 0)
                   OR (s.mods & ?3) = 0
               )
             ORDER BY b.id ASC",
        )
        .bind(MOD_RELAX)
        .bind(UNRANKED_RX_MODS_MASK)
        .bind(UNRANKED_MODS_MASK)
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
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result = Self::refresh_map_players(&mut tx, beatmap_md5).await;
        match result {
            Ok(()) => {
                tx.commit().await?;
                Ok(())
            }
            Err(e) => Err(e),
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
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result: Result<bool, CoreError> = async {
            let status: Option<i64> =
                sqlx::query_scalar("SELECT status FROM beatmaps WHERE md5 = ?")
                    .bind(beatmap_md5)
                    .fetch_optional(&mut *tx)
                    .await?;
            if !matches!(status, Some(2) | Some(3)) {
                return Ok(false);
            }
            for (score_id, pp) in updates {
                sqlx::query("UPDATE scores SET pp = ?3 WHERE id = ?1 AND beatmap_md5 = ?2")
                    .bind(score_id)
                    .bind(beatmap_md5)
                    .bind(pp)
                    .execute(&mut *tx)
                    .await?;
            }
            Self::refresh_map_players(&mut tx, beatmap_md5).await?;
            Ok(true)
        }
        .await;
        match result {
            Ok(applied) => {
                tx.commit().await?;
                Ok(applied)
            }
            Err(e) => Err(e),
        }
    }

    /// Lists passed legacy `structural_only` native non-standard scores (`mode IN (1, 2, 3)`
    /// matching `beatmaps.mode = scores.mode`, excluding BanchoBot and unranked mods) for
    /// staff-triggered replay re-verification.
    pub async fn list_legacy_reverify_candidates(
        &self,
        mode: Option<i64>,
        limit: i64,
    ) -> Result<Vec<LegacyReverifyCandidate>, CoreError> {
        let rows = sqlx::query_as::<_, LegacyReverifyCandidate>(
            "SELECT
                s.id AS score_id,
                s.user_id,
                u.username,
                b.id AS beatmap_id,
                s.beatmap_md5,
                b.status AS beatmap_status,
                s.mode,
                s.score,
                s.max_combo,
                s.count_300,
                s.count_100,
                s.count_50,
                s.count_geki,
                s.count_katu,
                s.count_miss,
                s.mods,
                s.replay_hash
             FROM scores s
             JOIN users u ON u.id = s.user_id
             JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.verification_status = 'structural_only'
               AND s.status IN (1, 2)
               AND s.user_id != 1
               AND s.mode IN (1, 2, 3)
               AND b.mode = s.mode
               AND (s.mods & ?1) = 0
               AND (?2 IS NULL OR s.mode = ?2)
             ORDER BY s.id ASC
             LIMIT ?3",
        )
        .bind(UNRANKED_MODS_MASK)
        .bind(mode)
        .bind(limit.clamp(1, 2000))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Atomically promotes re-verified legacy `structural_only` scores to `simulated_verified`,
    /// recomputing PP only for beatmaps currently Ranked/Approved, refreshing PBs and player stats
    /// for every affected beatmap, and recording an admin audit log row.
    /// Returns `(promoted_count, affected_maps_count)`.
    pub async fn apply_legacy_score_reverification(
        &self,
        actor_id: i64,
        promotions: &[(i64, String, f64)],
        scanned: usize,
        skipped_missing_files: usize,
        failed_simulation: usize,
    ) -> Result<(usize, usize), CoreError> {
        use std::collections::{BTreeSet, HashMap};

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result: Result<(usize, usize), CoreError> = async {
            let mut status_cache: HashMap<String, Option<i64>> = HashMap::new();
            let mut promoted: usize = 0;
            let mut affected_maps: BTreeSet<String> = BTreeSet::new();

            for (score_id, md5, computed_pp) in promotions {
                let status = if let Some(cached) = status_cache.get(md5) {
                    *cached
                } else {
                    let s: Option<i64> =
                        sqlx::query_scalar("SELECT status FROM beatmaps WHERE md5 = ?1")
                            .bind(md5)
                            .fetch_optional(&mut *tx)
                            .await?;
                    status_cache.insert(md5.clone(), s);
                    s
                };
                let final_pp = if matches!(status, Some(2) | Some(3)) {
                    *computed_pp
                } else {
                    0.0
                };
                let res = sqlx::query(
                    "UPDATE scores
                     SET verification_status = 'simulated_verified', pp = ?3
                     WHERE id = ?1 AND beatmap_md5 = ?2 AND verification_status = 'structural_only'",
                )
                .bind(score_id)
                .bind(md5)
                .bind(final_pp)
                .execute(&mut *tx)
                .await?;
                if res.rows_affected() > 0 {
                    promoted += 1;
                    affected_maps.insert(md5.clone());
                }
            }

            let mut affected_rulesets = std::collections::BTreeSet::new();
            for md5 in &affected_maps {
                affected_rulesets.extend(Self::refresh_map_players_stats_only(&mut tx, md5).await?);
            }
            for (mode, rx) in affected_rulesets {
                Self::snapshot_ruleset_rank_history_on_conn(&mut tx, mode, rx).await?;
            }

            let details = format!(
                "scanned={scanned} promoted={promoted} skipped_missing_files={skipped_missing_files} failed_simulation={failed_simulation} affected_maps={}",
                affected_maps.len()
            );
            sqlx::query(
                "INSERT INTO admin_audit_logs (actor_id, action, target_type, target_id, details)
                 VALUES (?1, 'reverify_legacy_scores', 'scores', 'legacy_structural_only', ?2)",
            )
            .bind(actor_id)
            .bind(details)
            .execute(&mut *tx)
            .await?;

            Ok((promoted, affected_maps.len()))
        }
        .await;

        match result {
            Ok(counts) => {
                tx.commit().await?;
                Ok(counts)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::{Mutex, OnceLock};
    use tokio::sync::oneshot;

    type HookFn = Box<dyn FnOnce() -> (oneshot::Sender<()>, oneshot::Receiver<()>) + Send>;

    struct State {
        before_commit: Option<HookFn>,
        entering_begin_immediate: Option<oneshot::Sender<()>>,
    }

    fn state() -> &'static Mutex<State> {
        static S: OnceLock<Mutex<State>> = OnceLock::new();
        S.get_or_init(|| {
            Mutex::new(State {
                before_commit: None,
                entering_begin_immediate: None,
            })
        })
    }

    /// Installs a one-shot async pause right before `tx.commit()` on a non-duplicate score insert.
    /// Returns `(arrived_rx, release_tx)`.
    pub(crate) fn arm_before_commit() -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (arrived_tx, arrived_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        s.before_commit = Some(Box::new(move || (arrived_tx, release_rx)));
        (arrived_rx, release_tx)
    }

    pub(crate) fn arm_entering_begin_immediate() -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        s.entering_begin_immediate = Some(tx);
        rx
    }

    pub(crate) fn notify_entering_begin_immediate() {
        let tx = {
            let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
            s.entering_begin_immediate.take()
        };
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
    }

    pub(crate) fn clear() {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        s.before_commit = None;
        s.entering_begin_immediate = None;
    }

    pub(crate) async fn hit_before_commit() {
        let hook = {
            let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
            s.before_commit.take()
        };
        if let Some(f) = hook {
            let (arrived_tx, release_rx) = f();
            let _ = arrived_tx.send(());
            let _ = release_rx.await;
        }
    }
}
