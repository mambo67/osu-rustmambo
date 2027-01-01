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
    competitive_predicate, compute_weighted_pp_and_acc, is_valid_email, Database, PlayerMatch,
    StandingsScope, LOCAL_PB, LOCAL_RX_PB, RELAX_SQL, VANILLA_SQL,
};

impl Database {
    /// Registers a new user and initializes stats rows for modes 0..=3.
    pub async fn create_user(
        &self,
        username: &str,
        email: &str,
        password_plaintext: &str,
        country: &str,
        auto_owner_first_user: bool,
    ) -> Result<UserRecord, CoreError> {
        let password_hash = hash_plaintext_password(password_plaintext)?;
        self.create_user_with_hash(
            username,
            email,
            &password_hash,
            password_plaintext.chars().count(),
            country,
            auto_owner_first_user,
        )
        .await
    }

    pub async fn create_user_with_hash(
        &self,
        username: &str,
        email: &str,
        password_hash: &str,
        password_len: usize,
        country: &str,
        auto_owner_first_user: bool,
    ) -> Result<UserRecord, CoreError> {
        self.create_user_with_hash_and_invite(
            username,
            email,
            password_hash,
            password_len,
            country,
            auto_owner_first_user,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_user_with_hash_and_invite(
        &self,
        username: &str,
        email: &str,
        password_hash: &str,
        password_len: usize,
        country: &str,
        auto_owner_first_user: bool,
        invite_code: Option<&str>,
    ) -> Result<UserRecord, CoreError> {
        let raw_username = username;
        if raw_username != raw_username.trim() {
            return Err(CoreError::Validation(
                "username contains invalid characters".to_string(),
            ));
        }
        let username = raw_username.trim();
        let email = email.trim();
        if !(2..=15).contains(&username.chars().count()) {
            return Err(CoreError::Validation(
                "username must be between 2 and 15 characters".to_string(),
            ));
        }
        if username.chars().any(|c| c.is_control() || c == '|') || to_safe_name(username).is_empty()
        {
            return Err(CoreError::Validation(
                "username contains invalid characters".to_string(),
            ));
        }
        if !is_valid_email(email) {
            return Err(CoreError::Validation("invalid email address".to_string()));
        }
        if !(8..=128).contains(&password_len) {
            return Err(CoreError::Validation(
                "password must be between 8 and 128 characters".to_string(),
            ));
        }

        let safe_name = to_safe_name(username);
        let country = if country.trim().len() == 2 {
            country.trim().to_uppercase()
        } else {
            "TH".to_string()
        };

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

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

        if let Some(code) = invite_code {
            let updated = sqlx::query(
                "UPDATE invite_codes SET uses = uses + 1
                 WHERE code = ?1 AND revoked = 0 AND uses < max_uses
                   AND (expires_at IS NULL OR expires_at > datetime('now'))",
            )
            .bind(code)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if updated == 0 {
                return Err(CoreError::Validation("invalid invite code".to_string()));
            }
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
        .bind(password_hash)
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
        sqlx::query("INSERT INTO user_stats_rx (user_id) VALUES (?1)")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;

        let user = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;

        tx.commit().await?;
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

    /// Updates bio and/or country (`None` leaves the column unchanged).
    pub async fn update_user_profile(
        &self,
        user_id: i64,
        bio: Option<&str>,
        country: Option<&str>,
    ) -> Result<Option<UserRecord>, CoreError> {
        let user = sqlx::query_as::<_, UserRecord>(
            "UPDATE users
             SET bio = COALESCE(?2, bio), country = COALESCE(?3, country)
             WHERE id = ?1
             RETURNING *",
        )
        .bind(user_id)
        .bind(bio)
        .bind(country)
        .fetch_optional(&self.pool)
        .await?;
        Ok(user)
    }

    /// Replaces the stored password hash (already hashed by the caller).
    pub async fn update_user_password_hash(
        &self,
        user_id: i64,
        password_hash: &str,
    ) -> Result<bool, CoreError> {
        let result = sqlx::query("UPDATE users SET password_hash = ?2 WHERE id = ?1")
            .bind(user_id)
            .bind(password_hash)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Friend IDs for Bancho login / `osu-getfriends.php`, ascending.
    pub async fn list_friend_ids(&self, user_id: i64) -> Result<Vec<i32>, CoreError> {
        let rows: Vec<(i64,)> = sqlx::query_as(
            "SELECT friend_id FROM user_friends WHERE user_id = ?1 ORDER BY friend_id ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|(id,)| id as i32).collect())
    }

    /// Friends with public identity fields and the mutual flag (no email).
    pub async fn list_friends(&self, user_id: i64) -> Result<Vec<FriendEntry>, CoreError> {
        let rows = sqlx::query_as::<_, FriendEntry>(
            "SELECT u.id, u.username, u.country, u.privileges,
                    EXISTS (SELECT 1 FROM user_friends r
                            WHERE r.user_id = u.id AND r.friend_id = ?1) AS mutual
             FROM user_friends f
             JOIN users u ON u.id = f.friend_id
             WHERE f.user_id = ?1
             ORDER BY u.username COLLATE NOCASE ASC, u.id ASC",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Adds a friend (idempotent); returns whether it is mutual afterwards.
    pub async fn add_friend(&self, user_id: i64, friend_id: i64) -> Result<bool, CoreError> {
        sqlx::query("INSERT OR IGNORE INTO user_friends (user_id, friend_id) VALUES (?1, ?2)")
            .bind(user_id)
            .bind(friend_id)
            .execute(&self.pool)
            .await?;
        let (mutual,): (i64,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM user_friends WHERE user_id = ?2 AND friend_id = ?1)",
        )
        .bind(user_id)
        .bind(friend_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(mutual != 0)
    }

    /// Removes a friend (idempotent).
    pub async fn remove_friend(&self, user_id: i64, friend_id: i64) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM user_friends WHERE user_id = ?1 AND friend_id = ?2")
            .bind(user_id)
            .bind(friend_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn search_players(
        &self,
        query: &str,
        limit: i64,
    ) -> Result<Vec<PlayerMatch>, CoreError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let escaped = query
            .replace('\\', r"\\")
            .replace('%', r"\%")
            .replace('_', r"\_");
        // Compute ranks before filtering the names so a single result keeps its global position.
        let sql = format!(
            r"WITH ranks AS (
            SELECT st.user_id, ROW_NUMBER() OVER (
                ORDER BY st.pp DESC, st.ranked_score DESC, st.user_id ASC
            ) AS global_rank FROM user_stats st
            WHERE st.mode=0 AND st.user_id != 1
              AND st.user_id NOT IN (SELECT id FROM users WHERE restricted != 0)
              AND EXISTS (
                SELECT 1 FROM scores s WHERE s.user_id=st.user_id AND s.mode=0 AND {}
            )
        )
        SELECT u.id,u.username,u.country,u.privileges,CASE WHEN r.global_rank IS NULL THEN 0.0 ELSE COALESCE(st.pp,0.0) END AS pp,r.global_rank
        FROM users u LEFT JOIN user_stats st ON st.user_id=u.id AND st.mode=0
        LEFT JOIN ranks r ON r.user_id=u.id
        WHERE u.id != 1 AND u.restricted = 0 AND (u.username LIKE ?1 ESCAPE '\' OR u.safe_name LIKE ?1 ESCAPE '\')
        ORDER BY u.username COLLATE NOCASE,u.id LIMIT ?2",
            VANILLA_SQL.as_str()
        );
        Ok(sqlx::query_as(&sql)
            .bind(format!("%{escaped}%"))
            .bind(limit.clamp(1, 20))
            .fetch_all(&self.pool)
            .await?)
    }

    /// Counts how many active non-bot accounts currently hold Owner privileges.
    pub async fn count_owners(&self) -> Result<i64, CoreError> {
        let (count,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM users WHERE id != 1 AND (privileges & 64) != 0")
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

    /// Server-side paginated and filtered staff user listing inside a single read snapshot.
    /// Role predicates match `crate::models::role_from_privileges` bit precedence.
    pub async fn list_users_paginated(
        &self,
        query: Option<&str>,
        role: Option<&str>,
        restricted: Option<bool>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<UserRecord>, i64), CoreError> {
        use sqlx::QueryBuilder;

        let limit = limit.clamp(1, 100);
        let offset = offset.max(0);
        let role_clause = match role {
            Some("owner") => Some("(privileges & 64) != 0"),
            Some("admin") => Some("(privileges & 64) = 0 AND (privileges & 48) != 0"),
            Some("mod") => Some("(privileges & 112) = 0 AND (privileges & 8) != 0"),
            Some("bat") => Some("(privileges & 120) = 0 AND (privileges & 2) != 0"),
            Some("supporter") => Some("(privileges & 122) = 0 AND (privileges & 4) != 0"),
            Some("player") => Some("(privileges & 126) = 0"),
            Some(_) => return Err(CoreError::Validation("invalid role filter".to_string())),
            None => None,
        };

        let trimmed_q = query.map(str::trim).filter(|s| !s.is_empty());
        let like_pattern = trimmed_q.map(|q| {
            let escaped = q
                .replace('\\', r"\\")
                .replace('%', r"\%")
                .replace('_', r"\_");
            format!("%{escaped}%")
        });
        let id_query = trimmed_q
            .and_then(|q| q.strip_prefix('#').unwrap_or(q).parse::<i64>().ok())
            .filter(|id| *id > 0);

        let mut tx = self.pool.begin().await?;

        let mut count_qb =
            QueryBuilder::<sqlx::Sqlite>::new("SELECT COUNT(*) FROM users WHERE id != 1");
        let mut data_qb = QueryBuilder::<sqlx::Sqlite>::new("SELECT * FROM users WHERE id != 1");

        if let Some(clause) = role_clause {
            count_qb.push(" AND ").push(clause);
            data_qb.push(" AND ").push(clause);
        }
        if let Some(flag) = restricted {
            let clause = if flag {
                " AND restricted != 0"
            } else {
                " AND restricted = 0"
            };
            count_qb.push(clause);
            data_qb.push(clause);
        }
        if let Some(pattern) = &like_pattern {
            if let Some(id) = id_query {
                count_qb
                    .push(" AND (id = ")
                    .push_bind(id)
                    .push(" OR username LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\' OR safe_name LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\')");
                data_qb
                    .push(" AND (id = ")
                    .push_bind(id)
                    .push(" OR username LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\' OR safe_name LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\')");
            } else {
                count_qb
                    .push(" AND (username LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\' OR safe_name LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\')");
                data_qb
                    .push(" AND (username LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\' OR safe_name LIKE ")
                    .push_bind(pattern.as_str())
                    .push(" ESCAPE '\\')");
            }
        }

        let total: i64 = count_qb.build_query_scalar().fetch_one(&mut *tx).await?;
        data_qb
            .push(" ORDER BY id ASC LIMIT ")
            .push_bind(limit)
            .push(" OFFSET ")
            .push_bind(offset);
        let rows: Vec<UserRecord> = data_qb.build_query_as().fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok((rows, total))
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

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;

        let result: Result<Option<UserRecord>, CoreError> = async {
            let target = sqlx::query_as::<_, UserRecord>("SELECT * FROM users WHERE id = ?1")
                .bind(target_id)
                .fetch_optional(&mut *tx)
                .await?;
            let Some(target) = target else {
                return Ok(None);
            };

            if is_owner(target.privileges) && !is_owner(new_privileges) {
                let (owner_count,): (i64,) = sqlx::query_as(
                    "SELECT COUNT(*) FROM users WHERE id != 1 AND (privileges & 64) != 0",
                )
                .fetch_one(&mut *tx)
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
                .execute(&mut *tx)
                .await?;
            Self::insert_audit_log_on_conn(
                &mut tx,
                actor_id,
                "update_role",
                "user",
                &target_id.to_string(),
                &format!("privileges {} -> {}", target.privileges, new_privileges),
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

    /// Validates a requested username change using Akatsuki rules.
    pub fn validate_new_username(raw: &str) -> Result<String, &'static str> {
        let name = raw.trim();
        let len = name.chars().count();
        if !(2..=15).contains(&len) {
            return Err("Must be 2-15 characters in length.");
        }
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_' | b'-' | b'[' | b']'))
        {
            return Err("Username may only contain ASCII letters, digits, spaces, _, -, [, ].");
        }
        if name.contains("  ") {
            return Err("Username may not contain consecutive spaces.");
        }
        if name.contains('_') && name.contains(' ') {
            return Err("May contain \"_\" and \" \", but not both.");
        }
        if matches!(
            name.to_ascii_lowercase().as_str(),
            "banchobot" | "peppy" | "admin" | "moderator" | "system" | "root" | "staff" | "owner"
        ) {
            return Err("Disallowed username; pick another.");
        }
        if to_safe_name(name).is_empty() {
            return Err("Invalid username.");
        }
        Ok(name.to_string())
    }

    /// Atomically changes a user's username, checking uniqueness and recording an audit entry.
    pub async fn change_username_atomic(
        &self,
        user_id: i64,
        new_username: &str,
    ) -> Result<UserRecord, CoreError> {
        if user_id == 1 {
            return Err(CoreError::Validation(
                "Cannot rename BanchoBot.".to_string(),
            ));
        }
        let validated = Self::validate_new_username(new_username)
            .map_err(|msg| CoreError::Validation(msg.to_string()))?;
        let new_safe = to_safe_name(&validated);

        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let current: Option<UserRecord> = sqlx::query_as("SELECT * FROM users WHERE id = ?1")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(current) = current else {
            return Err(CoreError::Validation("User not found.".to_string()));
        };
        if current.restricted != 0 {
            return Err(CoreError::Validation(
                "Restricted accounts cannot change username.".to_string(),
            ));
        }
        let taken: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM users WHERE (username = ?1 OR safe_name = ?2) AND id != ?3 LIMIT 1",
        )
        .bind(&validated)
        .bind(&new_safe)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?;
        if taken.is_some() {
            return Err(CoreError::Validation(
                "Username already taken by another player.".to_string(),
            ));
        }
        sqlx::query("UPDATE users SET username = ?1, safe_name = ?2 WHERE id = ?3")
            .bind(&validated)
            .bind(&new_safe)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        Self::insert_audit_log_on_conn(
            &mut tx,
            user_id,
            "change_username",
            "user",
            &user_id.to_string(),
            &format!("{} -> {}", current.username, validated),
        )
        .await?;
        let updated: UserRecord = sqlx::query_as("SELECT * FROM users WHERE id = ?1")
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(updated)
    }

    pub async fn delete_user_account(&self, user_id: i64) -> Result<Vec<i64>, CoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let score_ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM scores WHERE user_id=?1")
            .bind(user_id)
            .fetch_all(&mut *tx)
            .await?;
        for q in [
            "DELETE FROM password_reset_tokens WHERE user_id=?1 OR created_by=?1",
            "DELETE FROM score_flags WHERE user_id=?1",
            "UPDATE score_flags SET reviewed_by=NULL WHERE reviewed_by=?1",
            "DELETE FROM beatmap_rank_requests WHERE requested_by=?1",
            "UPDATE beatmap_rank_requests SET reviewed_by=NULL WHERE reviewed_by=?1",
            "DELETE FROM invite_codes WHERE created_by=?1 AND uses=0",
            "UPDATE invite_codes SET created_by=1 WHERE created_by=?1",
            "DELETE FROM users WHERE id=?1",
        ] {
            sqlx::query(q).bind(user_id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(score_ids)
    }
}
