use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

use crate::auth::{hash_plaintext_password, to_safe_name, verify_osu_md5, verify_plaintext_password};
use crate::models::{
    BeatmapRecord, BeatmapScoreEntry, ChannelRecord, LeaderboardEntry, NewScoreInput,
    ScoreSubmissionOutcome, ServerOverviewStats, UserRecord, UserScoreEntry, UserStatsRecord,
    PRIV_FULL_OWNER, PRIV_PLAYER,
};
use crate::CoreError;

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
        Ok(Self { pool })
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
        let username = username.trim();
        let email = email.trim();
        if username.len() < 2 || username.len() > 15 {
            return Err(CoreError::Validation(
                "username must be between 2 and 15 characters".to_string(),
            ));
        }
        if !email.contains('@') {
            return Err(CoreError::Validation("invalid email address".to_string()));
        }
        if password_plaintext.len() < 6 {
            return Err(CoreError::Validation(
                "password must be at least 6 characters".to_string(),
            ));
        }

        let safe_name = to_safe_name(username);
        let password_hash = hash_plaintext_password(password_plaintext)?;
        let country = if country.trim().len() == 2 {
            country.trim().to_uppercase()
        } else {
            "TH".to_string()
        };

        let mut tx = self.pool.begin().await?;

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
        .bind(&password_hash)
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

        let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok(user)
    }

    /// Authenticates a Bancho client login using the MD5 password digest sent by osu!stable.
    pub async fn authenticate_bancho(
        &self,
        username: &str,
        password_md5: &str,
    ) -> Result<UserRecord, CoreError> {
        let user = self
            .get_user_by_name(username)
            .await?
            .ok_or(CoreError::InvalidCredentials)?;

        if user.id == 1 || !verify_osu_md5(password_md5, &user.password_hash) {
            return Err(CoreError::InvalidCredentials);
        }

        Ok(user)
    }

    /// Authenticates a Web UI login using a plaintext password.
    pub async fn authenticate_web(
        &self,
        username: &str,
        password_plaintext: &str,
    ) -> Result<UserRecord, CoreError> {
        let user = self
            .get_user_by_name(username)
            .await?
            .ok_or(CoreError::InvalidCredentials)?;

        if user.id == 1 || !verify_plaintext_password(password_plaintext, &user.password_hash) {
            return Err(CoreError::InvalidCredentials);
        }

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

    /// Computes a player's 1-based global PP rank for a mode.
    pub async fn get_global_rank(&self, user_id: i64, mode: i64) -> Result<i32, CoreError> {
        let row: Option<(i64,)> = sqlx::query_as(
            "SELECT COUNT(*) + 1
             FROM user_stats s
             JOIN users u ON u.id = s.user_id
             WHERE s.mode = ?1
               AND u.id != 1
               AND s.pp > COALESCE((SELECT pp FROM user_stats WHERE user_id = ?2 AND mode = ?1), 0)",
        )
        .bind(mode)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| r.0 as i32).unwrap_or(0))
    }

    /// Returns the top players sorted by PP for the requested game mode.
    pub async fn get_leaderboard(
        &self,
        mode: i64,
        limit: i64,
    ) -> Result<Vec<LeaderboardEntry>, CoreError> {
        let limit = limit.clamp(1, 100);
        let rows = sqlx::query_as::<_, LeaderboardEntry>(
            "SELECT
                ROW_NUMBER() OVER (ORDER BY s.pp DESC, s.ranked_score DESC, u.id ASC) AS rank,
                u.id AS user_id,
                u.username,
                u.country,
                u.privileges,
                s.mode,
                s.pp,
                s.accuracy,
                s.playcount,
                s.ranked_score,
                s.total_score
             FROM user_stats s
             JOIN users u ON u.id = s.user_id
             WHERE s.mode = ?1 AND u.id != 1
             ORDER BY s.pp DESC, s.ranked_score DESC, u.id ASC
             LIMIT ?2",
        )
        .bind(mode)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows)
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

    /// Inserts or updates cached beatmap metadata.
    pub async fn upsert_beatmap(&self, b: &BeatmapRecord) -> Result<(), CoreError> {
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
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Fetches the top scores on a beatmap (status = 2 personal best per player).
    pub async fn get_beatmap_scores(
        &self,
        beatmap_md5: &str,
        mode: i64,
        limit: i64,
    ) -> Result<Vec<BeatmapScoreEntry>, CoreError> {
        let rows = sqlx::query_as::<_, BeatmapScoreEntry>(
            "SELECT
                s.id,
                s.user_id,
                u.username,
                s.score,
                s.max_combo,
                s.count_50,
                s.count_100,
                s.count_300,
                s.count_miss,
                s.count_katu,
                s.count_geki,
                s.perfect,
                s.mods,
                s.pp,
                s.verification_status,
                s.created_at
             FROM scores s
             JOIN users u ON u.id = s.user_id
             WHERE s.beatmap_md5 = ?1 AND s.mode = ?2 AND s.status = 2
             ORDER BY s.score DESC, s.id ASC
             LIMIT ?3",
        )
        .bind(beatmap_md5)
        .bind(mode)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Fetches a specific player's personal best score on a beatmap.
    pub async fn get_user_beatmap_best(
        &self,
        user_id: i64,
        beatmap_md5: &str,
        mode: i64,
    ) -> Result<Option<BeatmapScoreEntry>, CoreError> {
        let row = sqlx::query_as::<_, BeatmapScoreEntry>(
            "SELECT
                s.id,
                s.user_id,
                u.username,
                s.score,
                s.max_combo,
                s.count_50,
                s.count_100,
                s.count_300,
                s.count_miss,
                s.count_katu,
                s.count_geki,
                s.perfect,
                s.mods,
                s.pp,
                s.verification_status,
                s.created_at
             FROM scores s
             JOIN users u ON u.id = s.user_id
             WHERE s.user_id = ?1 AND s.beatmap_md5 = ?2 AND s.mode = ?3 AND s.status = 2
             LIMIT 1",
        )
        .bind(user_id)
        .bind(beatmap_md5)
        .bind(mode)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Persists a submitted score, updates personal best status, and recalculates PP/acc/ranks.
    pub async fn save_score_and_update_stats(
        &self,
        input: &NewScoreInput,
    ) -> Result<ScoreSubmissionOutcome, CoreError> {
        let mut conn = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await?;

        let result: Result<ScoreSubmissionOutcome, CoreError> = async {
            let old_rank: i32 = sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) + 1 FROM user_stats s
                 JOIN users u ON u.id = s.user_id
                 WHERE s.mode = ?1 AND u.id != 1
                   AND s.pp > COALESCE((SELECT pp FROM user_stats WHERE user_id = ?2 AND mode = ?1), 0.0)",
            )
            .bind(input.mode)
            .bind(input.user_id)
            .fetch_one(&mut *conn)
            .await
            .map(|(r,)| r as i32)?;

            let old_stats = sqlx::query_as::<_, UserStatsRecord>(
                "SELECT user_id, mode, total_score, ranked_score, playcount, accuracy, pp
                 FROM user_stats WHERE user_id = ?1 AND mode = ?2",
            )
            .bind(input.user_id)
            .bind(input.mode)
            .fetch_optional(&mut *conn)
            .await?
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
            let score_status: i64 = if !input.passed {
                0
            } else if !input.beatmap_ranked {
                1
            } else {
                let prev_best: Option<(i64, i64)> = sqlx::query_as(
                    "SELECT id, score FROM scores
                     WHERE user_id = ?1 AND beatmap_md5 = ?2 AND mode = ?3 AND status = 2
                     LIMIT 1",
                )
                .bind(input.user_id)
                .bind(&input.beatmap_md5)
                .bind(input.mode)
                .fetch_optional(&mut *conn)
                .await?;

                match prev_best {
                    Some((prev_id, prev_score)) if input.score > prev_score => {
                        sqlx::query("UPDATE scores SET status = 1 WHERE id = ?1")
                            .bind(prev_id)
                            .execute(&mut *conn)
                            .await?;
                        is_new_best = true;
                        2
                    }
                    Some(_) => 1,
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
                    perfect, mods, grade, accuracy, pp, status, verification_status
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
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
            .bind(input.pp)
            .bind(score_status)
            .bind(&input.verification_status)
            .execute(&mut *conn)
            .await?;

            let score_id = insert_res.last_insert_rowid();

            let top_scores: Vec<(f64, f64, i64)> = sqlx::query_as(
                "SELECT pp, accuracy, score FROM scores
                 WHERE user_id = ?1 AND mode = ?2 AND status = 2
                 ORDER BY pp DESC, score DESC
                 LIMIT 100",
            )
            .bind(input.user_id)
            .bind(input.mode)
            .fetch_all(&mut *conn)
            .await?;

            let (ranked_score_sum,): (i64,) = sqlx::query_as(
                "SELECT COALESCE(SUM(score), 0) FROM scores
                 WHERE user_id = ?1 AND mode = ?2 AND status = 2",
            )
            .bind(input.user_id)
            .bind(input.mode)
            .fetch_one(&mut *conn)
            .await?;

            let mut weighted_pp = 0.0_f64;
            let mut weighted_acc_num = 0.0_f64;
            let mut weighted_acc_den = 0.0_f64;
            for (idx, (pp, acc, _)) in top_scores.iter().enumerate() {
                let weight = 0.95_f64.powi(idx as i32);
                weighted_pp += pp * weight;
                weighted_acc_num += acc * weight;
                weighted_acc_den += weight;
            }
            let new_accuracy = if weighted_acc_den > 0.0 {
                weighted_acc_num / weighted_acc_den
            } else {
                old_stats.accuracy
            };

            let new_total_score = old_stats.total_score + input.score;
            let new_playcount = old_stats.playcount + 1;

            sqlx::query(
                "UPDATE user_stats
                 SET total_score = ?3,
                     ranked_score = ?4,
                     playcount = ?5,
                     accuracy = ?6,
                     pp = ?7
                 WHERE user_id = ?1 AND mode = ?2",
            )
            .bind(input.user_id)
            .bind(input.mode)
            .bind(new_total_score)
            .bind(ranked_score_sum)
            .bind(new_playcount)
            .bind(new_accuracy)
            .bind(weighted_pp)
            .execute(&mut *conn)
            .await?;

            let new_rank: i32 = sqlx::query_as::<_, (i64,)>(
                "SELECT COUNT(*) + 1 FROM user_stats s
                 JOIN users u ON u.id = s.user_id
                 WHERE s.mode = ?1 AND u.id != 1
                   AND s.pp > COALESCE((SELECT pp FROM user_stats WHERE user_id = ?2 AND mode = ?1), 0.0)",
            )
            .bind(input.mode)
            .bind(input.user_id)
            .fetch_one(&mut *conn)
            .await
            .map(|(r,)| r as i32)?;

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
                new_rank,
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
            Ok(outcome) => {
                sqlx::query("COMMIT").execute(&mut *conn).await?;
                Ok(outcome)
            }
            Err(e) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
                Err(e)
            }
        }
    }

    /// Returns a player's top PP plays for their Web UI profile.
    pub async fn get_user_top_scores(
        &self,
        user_id: i64,
        mode: i64,
        limit: i64,
    ) -> Result<Vec<UserScoreEntry>, CoreError> {
        let rows = sqlx::query_as::<_, UserScoreEntry>(
            "SELECT
                s.id,
                s.beatmap_md5,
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
                s.created_at
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.user_id = ?1 AND s.mode = ?2 AND s.status = 2
             ORDER BY s.pp DESC, s.score DESC
             LIMIT ?3",
        )
        .bind(user_id)
        .bind(mode)
        .bind(limit.clamp(1, 50))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Returns a player's most recent submitted plays.
    pub async fn get_user_recent_scores(
        &self,
        user_id: i64,
        mode: i64,
        limit: i64,
    ) -> Result<Vec<UserScoreEntry>, CoreError> {
        let rows = sqlx::query_as::<_, UserScoreEntry>(
            "SELECT
                s.id,
                s.beatmap_md5,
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
                s.created_at
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.beatmap_md5
             WHERE s.user_id = ?1 AND s.mode = ?2
             ORDER BY s.id DESC
             LIMIT ?3",
        )
        .bind(user_id)
        .bind(mode)
        .bind(limit.clamp(1, 50))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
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
        let (count,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM users WHERE id != 1 AND (privileges & 64) != 0",
        )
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
        sqlx::query("UPDATE beatmaps SET status = ?2 WHERE md5 = ?1")
            .bind(md5)
            .bind(status)
            .execute(&self.pool)
            .await?;
        self.get_beatmap_by_md5(md5).await
    }

    /// Lists cached beatmaps ordered by most recently added/updated.
    pub async fn list_beatmaps(&self, limit: i64) -> Result<Vec<BeatmapRecord>, CoreError> {
        let rows = sqlx::query_as::<_, BeatmapRecord>(
            "SELECT * FROM beatmaps ORDER BY id DESC LIMIT ?1",
        )
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::is_owner;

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

        let ok_count = [res_a.is_ok(), res_b.is_ok()].into_iter().filter(|&x| x).count();
        assert_eq!(ok_count, 1, "exactly one demotion should succeed");
        assert_eq!(db.count_owners().await.unwrap(), 1, "last owner must remain");

        let a_after = db.get_user_by_id(owner_a.id).await.unwrap().unwrap();
        let b_after = db.get_user_by_id(owner_b.id).await.unwrap().unwrap();
        assert!(is_owner(a_after.privileges) || is_owner(b_after.privileges));

        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }
}
