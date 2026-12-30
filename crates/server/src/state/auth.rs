use super::*;
use std::sync::atomic::Ordering;

fn ct_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let mut diff = ab.len() ^ bb.len();
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

impl AppState {
    pub fn invalidate_auth_cache(&self, user_id: i64) {
        self.auth_cache.remove(&user_id);
    }

    pub async fn authenticate_bancho(
        &self,
        client_ip: &str,
        username: &str,
        password_md5: &str,
    ) -> Result<osu_aio_core::models::UserRecord, BanchoAuthError> {
        if self.failed_auth_limited(client_ip, username) {
            return Err(BanchoAuthError::RateLimited);
        }
        let user = match self.db.get_user_by_name(username).await {
            Ok(Some(u)) => u,
            Ok(None) => {
                self.record_failed_auth(client_ip, username);
                return Err(BanchoAuthError::InvalidCredentials);
            }
            Err(e) => return Err(BanchoAuthError::Core(e)),
        };
        if user.id == 1 {
            self.record_failed_auth(client_ip, username);
            return Err(BanchoAuthError::InvalidCredentials);
        }
        // Skip Argon2 if this exact password passed recently. Bound to both the
        // stored Argon2 hash and the SHA-256 of the osu! MD5 so password changes
        // invalidate immediately even before explicit cache eviction.
        let digest = osu_aio_core::auth::sha256_hex(password_md5.as_bytes());
        let cached = self.auth_cache.get(&user.id).is_some_and(|e| {
            ct_eq(&e.password_hash, &user.password_hash)
                && ct_eq(&e.md5_sha256, &digest)
                && e.cached_at.elapsed() < BANCHO_AUTH_CACHE_TTL
        });
        if cached {
            return Ok(user);
        }
        let _auth = match self.auth_semaphore.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                self.semaphore_wait_count.fetch_add(1, Ordering::Relaxed);
                match tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    self.auth_semaphore.clone().acquire_owned(),
                )
                .await
                {
                    Ok(Ok(p)) => p,
                    _ => return Err(BanchoAuthError::Busy),
                }
            }
            Err(_) => return Err(BanchoAuthError::Busy),
        };
        let md5 = password_md5.to_string();
        let hash = user.password_hash.clone();
        let ok =
            tokio::task::spawn_blocking(move || osu_aio_core::auth::verify_osu_md5(&md5, &hash))
                .await
                .unwrap_or(false);
        if !ok {
            self.record_failed_auth(client_ip, username);
            return Err(BanchoAuthError::InvalidCredentials);
        }
        if self.auth_cache.len() >= BANCHO_AUTH_CACHE_CAPACITY
            && !self.auth_cache.contains_key(&user.id)
        {
            self.auth_cache
                .retain(|_, e| e.cached_at.elapsed() < BANCHO_AUTH_CACHE_TTL);
        }
        if self.auth_cache.len() < BANCHO_AUTH_CACHE_CAPACITY
            || self.auth_cache.contains_key(&user.id)
        {
            self.auth_cache.insert(
                user.id,
                CachedBanchoAuth {
                    password_hash: user.password_hash.clone(),
                    md5_sha256: digest,
                    cached_at: Instant::now(),
                },
            );
        }
        Ok(user)
    }

    pub async fn authenticate_web(
        &self,
        username: &str,
        password_plaintext: &str,
    ) -> Result<osu_aio_core::models::UserRecord, osu_aio_core::CoreError> {
        let user = self
            .db
            .get_user_by_name(username)
            .await?
            .ok_or(osu_aio_core::CoreError::InvalidCredentials)?;
        let plain = password_plaintext.to_string();
        let hash = user.password_hash.clone();
        let _auth = self.acquire_auth_permit().await;
        let ok = tokio::task::spawn_blocking(move || {
            osu_aio_core::auth::verify_plaintext_password(&plain, &hash)
        })
        .await
        .unwrap_or(false);
        if user.id == 1 || !ok {
            return Err(osu_aio_core::CoreError::InvalidCredentials);
        }
        Ok(user)
    }

    /// Disconnects any existing session for `user_id` and notifies peers.
    pub fn disconnect_user(&self, user_id: i32) {
        // Multiplayer cleanup: leave room (host transfer / disband) + lobby.
        self.mp_leave(user_id);
        self.lobby_users.remove(&user_id);
        // Spectator cleanup: leave any host we watch, and if we are a host,
        // clear all spectators with a clean channel kick.
        self.stop_spectating(user_id);
        if let Some((_, watchers)) = self.spectators.remove(&user_id) {
            for watcher in watchers {
                self.spectating.remove(&watcher);
                self.set_spectator_channel(watcher, false);
                self.enqueue_packet(watcher, |w| w.write_channel_kick("#spectator"));
            }
        }
        if let Some((_, old_token)) = self.user_tokens.remove(&user_id) {
            self.sessions.remove(&old_token);
            let mut writer = PacketWriter::new();
            writer.write_user_logout(user_id);
            self.broadcast_except(Some(user_id), &writer.finish());
        }
    }

    fn window_count(
        map: &DashMap<String, VecDeque<std::time::Instant>>,
        key: &str,
        window: std::time::Duration,
    ) -> usize {
        let now = std::time::Instant::now();
        map.get(key)
            .map(|deque| {
                deque
                    .iter()
                    .filter(|t| now.duration_since(**t) <= window)
                    .count()
            })
            .unwrap_or(0)
    }

    /// True when failed-auth attempts exceed 15/min per IP or 10/min per
    /// normalized username. Only failures are recorded, so normal players
    /// logging in / downloading replays repeatedly are never blocked.
    pub fn failed_auth_limited(&self, client_ip: &str, username: &str) -> bool {
        let window = std::time::Duration::from_secs(60);
        Self::window_count(&self.failed_auth_ip_limits, client_ip, window) >= 15
            || Self::window_count(
                &self.failed_auth_user_limits,
                &format!("{client_ip}|{}", username.trim().to_lowercase()),
                window,
            ) >= 10
    }

    pub async fn acquire_cpu_permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        match self.cpu_semaphore.clone().try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                self.semaphore_wait_count.fetch_add(1, Ordering::Relaxed);
                self.cpu_semaphore.clone().acquire_owned().await.ok()
            }
            Err(_) => None,
        }
    }

    pub async fn acquire_auth_permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        match self.auth_semaphore.clone().try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                self.semaphore_wait_count.fetch_add(1, Ordering::Relaxed);
                self.auth_semaphore.clone().acquire_owned().await.ok()
            }
            Err(_) => None,
        }
    }

    pub fn record_failed_auth(&self, client_ip: &str, username: &str) {
        self.auth_failed_total.fetch_add(1, Ordering::Relaxed);
        let now = std::time::Instant::now();
        self.failed_auth_ip_limits
            .entry(client_ip.to_string())
            .or_default()
            .push_back(now);
        self.failed_auth_user_limits
            .entry(format!("{client_ip}|{}", username.trim().to_lowercase()))
            .or_default()
            .push_back(now);
    }

    /// Sliding-window limiter for multiplayer actions (`mp_create`, invite).
    pub fn allow_mp_action(
        &self,
        action: &str,
        user_id: i32,
        max_calls: usize,
        window: std::time::Duration,
    ) -> bool {
        let mut entry = self
            .mp_rate_limits
            .entry(format!("{action}:{user_id}"))
            .or_default();
        check_sliding_window(&mut entry, max_calls, window)
    }

    pub fn allow_rank_request(&self, user_id: i64) -> bool {
        let mut e = self.rank_request_limits.entry(user_id).or_default();
        check_sliding_window(&mut e, 5, std::time::Duration::from_secs(60))
    }

    /// Returns a per-score mutex used to serialize replay publication, journal writes,
    /// and cleanup for one score without blocking submissions for other scores.
    pub fn acquire_replay_score_lock(&self, score_id: i64) -> Arc<tokio::sync::Mutex<()>> {
        if let Some(existing) = self
            .replay_score_locks
            .get(&score_id)
            .and_then(|w| w.upgrade())
        {
            return existing;
        }
        if self.replay_score_locks.len() >= 1024 {
            self.replay_score_locks.retain(|_, w| w.strong_count() > 0);
        }
        let mut entry = self.replay_score_locks.entry(score_id).or_default();
        if let Some(existing) = entry.upgrade() {
            return existing;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        *entry = Arc::downgrade(&lock);
        lock
    }
    /// Disconnects sessions idle longer than `timeout` (spectator and
    /// multiplayer cleanup happens inside `disconnect_user`).
    pub fn reap_stale_sessions(&self, timeout: chrono::Duration) -> usize {
        let now = Utc::now();
        let stale: Vec<i32> = self
            .sessions
            .iter()
            .filter(|s| now - s.last_ping > timeout)
            .map(|s| s.user_id)
            .collect();
        let count = stale.len();
        for user_id in stale {
            self.disconnect_user(user_id);
        }
        count
    }

    /// Periodic cleanup of expired web sessions, rate-limit windows and
    /// the direct-search cache.
    pub fn sweep_expired_state(&self) {
        let now = std::time::Instant::now();
        self.web_tokens.retain(|_, s| s.expires_at > now);
        self.direct_search_cache.retain(|_, c| c.expires_at > now);
        self.auth_cache
            .retain(|_, e| now.saturating_duration_since(e.cached_at) < BANCHO_AUTH_CACHE_TTL);
        fn prune<K: Eq + std::hash::Hash>(
            map: &DashMap<K, VecDeque<std::time::Instant>>,
            now: std::time::Instant,
            max_age: std::time::Duration,
        ) {
            map.retain(|_, deque| {
                while deque
                    .front()
                    .is_some_and(|t| now.duration_since(*t) > max_age)
                {
                    deque.pop_front();
                }
                !deque.is_empty()
            });
        }
        let minute = std::time::Duration::from_secs(60);
        prune(&self.auth_rate_limits, now, minute);
        prune(&self.failed_auth_ip_limits, now, minute);
        prune(&self.failed_auth_user_limits, now, minute);
        prune(&self.score_rate_limits, now, minute);
        prune(&self.rank_request_limits, now, minute);
        prune(&self.mirror_rate_limits, now, minute);
        prune(
            &self.chat_rate_limits,
            now,
            std::time::Duration::from_secs(10),
        );
        prune(
            &self.spectate_frame_limits,
            now,
            std::time::Duration::from_secs(10),
        );
        prune(
            &self.mp_rate_limits,
            now,
            std::time::Duration::from_secs(300),
        );
        self.replay_score_locks.retain(|_, w| w.strong_count() > 0);
    }

    /// Lists all currently online players for the Web API.
    pub fn online_players(&self) -> Vec<OnlinePlayerSummary> {
        self.sessions
            .iter()
            .map(|s| OnlinePlayerSummary {
                user_id: s.user_id,
                username: s.username.clone(),
                country: s.country.clone(),
                role: role_from_privileges(s.privileges as i64),
                mode: s.action.mode,
                action: s.action.action,
                info_text: s.action.info_text.clone(),
                pp: s.pp,
                global_rank: s.global_rank,
            })
            .collect()
    }

    /// Creates a new `BanchoSession` struct from DB records and login metadata.
    #[allow(clippy::too_many_arguments)]
    pub fn build_session(
        user_id: i32,
        username: String,
        country: String,
        latitude: f32,
        longitude: f32,
        utc_offset: i8,
        privileges: i32,
        ranked_score: i64,
        total_score: i64,
        accuracy: f32,
        playcount: i32,
        global_rank: i32,
        pp: u16,
    ) -> BanchoSession {
        let (def_lat, def_lon) = default_coords_for_country(&country);
        BanchoSession {
            user_id,
            username,
            country_code: country_code_to_id(&country),
            country,
            latitude: if latitude != 0.0 { latitude } else { def_lat },
            longitude: if longitude != 0.0 { longitude } else { def_lon },
            utc_offset,
            privileges,
            action: UserAction::default(),
            ranked_score,
            total_score,
            accuracy,
            playcount,
            global_rank,
            pp,
            channels: HashSet::new(),
            last_np_beatmap_id: None,
            last_np_mode: None,
            blocked_users: HashSet::new(),
            stealth: false,
            disconnect_after_drain: false,
            restricted: false,
            queue: Vec::new(),
            last_ping: Utc::now(),
        }
    }
}
