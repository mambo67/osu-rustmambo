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
    ScoreSubmissionOutcome, ServerOverviewStats, UserMatchScoreRecord, UserRecord, UserScoreEntry,
    UserStatsRecord, PRIV_FULL_OWNER, PRIV_PLAYER,
};
use crate::CoreError;

#[allow(unused_imports)]
use super::{
    competitive_predicate, compute_weighted_pp_and_acc, Database, PlayerMatch, StandingsScope,
    LOCAL_PB, LOCAL_RX_PB, RELAX_SQL, VANILLA_SQL,
};

impl Database {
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
        let mut tx = self.pool.begin().await?;
        let entry = sqlx::query_as::<_, MatchHistoryEntry>(
            "SELECT m.id, m.room_id, m.name, m.mode, m.team_type, m.win_condition,
                    (SELECT COUNT(*) FROM multiplayer_match_games g WHERE g.match_id = m.id)
                        AS game_count,
                    m.started_at, m.ended_at
             FROM multiplayer_matches m WHERE m.id = ?1",
        )
        .bind(match_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(entry) = entry else {
            tx.commit().await?;
            return Ok(None);
        };
        let games = sqlx::query_as::<_, MatchGameEntry>(
            "SELECT * FROM multiplayer_match_games WHERE match_id = ?1 ORDER BY id ASC",
        )
        .bind(match_id)
        .fetch_all(&mut *tx)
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
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some((entry, games, scores)))
    }

    /// Reads one paginated slice of match games and their scores from a single SQLite read snapshot.
    /// Returns `(entry, games, scores, has_more)`.
    #[allow(clippy::type_complexity)]
    pub async fn get_match_history_paginated(
        &self,
        match_id: i64,
        limit: i64,
        after_game_id: Option<i64>,
        offset: i64,
    ) -> Result<
        Option<(
            MatchHistoryEntry,
            Vec<MatchGameEntry>,
            Vec<MatchScoreEntry>,
            bool,
        )>,
        CoreError,
    > {
        let limit = limit.clamp(1, 100);
        let fetch_limit = limit + 1;
        let offset = offset.max(0);
        let mut tx = self.pool.begin().await?;
        let entry = sqlx::query_as::<_, MatchHistoryEntry>(
            "SELECT m.id, m.room_id, m.name, m.mode, m.team_type, m.win_condition,
                    (SELECT COUNT(*) FROM multiplayer_match_games g WHERE g.match_id = m.id)
                        AS game_count,
                    m.started_at, m.ended_at
             FROM multiplayer_matches m WHERE m.id = ?1",
        )
        .bind(match_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(entry) = entry else {
            tx.commit().await?;
            return Ok(None);
        };
        let mut games = match after_game_id {
            Some(after) => {
                sqlx::query_as::<_, MatchGameEntry>(
                    "SELECT * FROM multiplayer_match_games
                     WHERE match_id = ?1 AND id > ?2
                     ORDER BY id ASC
                     LIMIT ?3",
                )
                .bind(match_id)
                .bind(after)
                .bind(fetch_limit)
                .fetch_all(&mut *tx)
                .await?
            }
            None => {
                sqlx::query_as::<_, MatchGameEntry>(
                    "SELECT * FROM multiplayer_match_games
                     WHERE match_id = ?1
                     ORDER BY id ASC
                     LIMIT ?2 OFFSET ?3",
                )
                .bind(match_id)
                .bind(fetch_limit)
                .bind(offset)
                .fetch_all(&mut *tx)
                .await?
            }
        };
        let has_more = games.len() > limit as usize;
        if has_more {
            games.truncate(limit as usize);
        }
        let scores = if let (Some(first), Some(last)) = (games.first(), games.last()) {
            sqlx::query_as::<_, MatchScoreEntry>(
                "SELECT ms.id, ms.game_id, ms.user_id, u.username, u.country, ms.slot,
                        ms.team, ms.mods, ms.score, ms.max_combo, ms.count_300,
                        ms.count_100, ms.count_50, ms.count_miss, ms.passed
                 FROM multiplayer_match_scores ms
                 JOIN multiplayer_match_games g ON g.id = ms.game_id
                 JOIN users u ON u.id = ms.user_id
                 WHERE g.match_id = ?1 AND g.id >= ?2 AND g.id <= ?3
                 ORDER BY ms.game_id ASC, ms.score DESC, ms.slot ASC",
            )
            .bind(match_id)
            .bind(first.id)
            .bind(last.id)
            .fetch_all(&mut *tx)
            .await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        Ok(Some((entry, games, scores, has_more)))
    }

    pub async fn list_user_match_scores(
        &self,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<UserMatchScoreRecord>, CoreError> {
        let rows = sqlx::query_as::<_, UserMatchScoreRecord>(
            "SELECT ms.id, ms.game_id, g.match_id, m.name AS match_name, g.beatmap_md5,
                    g.beatmap_name, ms.slot, ms.team, ms.mods, ms.score, ms.max_combo,
                    ms.count_300, ms.count_100, ms.count_50, ms.count_miss, ms.passed,
                    m.started_at
             FROM multiplayer_match_scores ms
             JOIN multiplayer_match_games g ON g.id = ms.game_id
             JOIN multiplayer_matches m ON m.id = g.match_id
             WHERE ms.user_id = ?1
             ORDER BY ms.id DESC
             LIMIT ?2",
        )
        .bind(user_id)
        .bind(limit.clamp(1, 10_000))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    // ---- Background PP recalculation support ----
}
