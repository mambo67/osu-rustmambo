use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bancho_protocol::{PacketWriter, UserAction, UserPresenceData, UserStatsData};
use chrono::{DateTime, Utc};
use dashmap::{DashMap, DashSet};
use osu_aio_core::models::{country_code_to_id, default_coords_for_country, role_from_privileges};
use osu_aio_core::{Database, ServerConfig};
use serde::Serialize;
use tokio::sync::Mutex;

pub enum BanchoAuthError {
    RateLimited,
    Busy,
    InvalidCredentials,
    Core(osu_aio_core::CoreError),
}

/// Public summary of an online player exposed to the Web API.
#[derive(Debug, Clone, Serialize)]
pub struct OnlinePlayerSummary {
    pub user_id: i32,
    pub username: String,
    pub country: String,
    pub role: &'static str,
    pub mode: u8,
    pub action: u8,
    pub info_text: String,
    pub pp: u16,
    pub global_rank: i32,
}

/// Active Bancho player session held in memory.
#[derive(Debug, Clone)]
pub struct BanchoSession {
    pub user_id: i32,
    pub username: String,
    pub country: String,
    pub country_code: u8,
    pub latitude: f32,
    pub longitude: f32,
    pub utc_offset: i8,
    pub privileges: i32,
    pub action: UserAction,
    pub ranked_score: i64,
    pub total_score: i64,
    pub accuracy: f32,
    pub playcount: i32,
    pub global_rank: i32,
    pub pp: u16,
    pub channels: HashSet<String>,
    /// Beatmap from the player's latest `/np` / `!np`, for `!with`.
    pub last_np_beatmap_id: Option<i64>,
    pub restricted: bool,
    pub queue: Vec<u8>,
    pub last_ping: DateTime<Utc>,
}

impl BanchoSession {
    /// Builds a Bancho `UserPresenceData` snapshot from this session.
    pub fn presence_data(&self) -> UserPresenceData {
        UserPresenceData {
            user_id: self.user_id,
            username: self.username.clone(),
            utc_offset: self.utc_offset,
            country_code: self.country_code,
            bancho_privileges: (self.privileges & 0x1f) as u8,
            mode: self.action.mode,
            longitude: self.longitude,
            latitude: self.latitude,
            global_rank: self.global_rank,
        }
    }

    /// Builds a Bancho `UserStatsData` snapshot from this session.
    pub fn stats_data(&self) -> UserStatsData {
        UserStatsData {
            user_id: self.user_id,
            action: self.action.clone(),
            ranked_score: self.ranked_score,
            accuracy: self.accuracy,
            playcount: self.playcount,
            total_score: self.total_score,
            global_rank: self.global_rank,
            pp: self.pp,
        }
    }

    /// Appends serialized bytes into this session's outgoing packet queue.
    /// Returns false when the queue would exceed the cap (caller should
    /// disconnect this session instead of growing memory without bound).
    pub fn enqueue(&mut self, bytes: &[u8]) -> bool {
        if self.queue.len() + bytes.len() > MAX_SESSION_QUEUE_BYTES {
            return false;
        }
        self.queue.extend_from_slice(bytes);
        true
    }

    /// Drains and returns all queued outgoing packets for the HTTP response.
    pub fn drain_queue(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.queue)
    }
}

/// Cached osu!direct search response with expiration timestamp.
#[derive(Debug, Clone)]
pub struct CachedDirectSearch {
    pub expires_at: std::time::Instant,
    pub body: String,
}

/// Web UI bearer session with expiration timestamp.
#[derive(Debug, Clone, Copy)]
pub struct WebSession {
    pub user_id: i64,
    pub expires_at: std::time::Instant,
}

/// Classification of a failed upstream mirror lookup stored in the negative cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegativeCacheKind {
    /// Every mirror definitively answered 404/410; safe to cache for a while.
    NotFound,
    /// Network/timeout, 429, 5xx, or unparsable mirror response; cache only briefly.
    TransientError,
}

impl NegativeCacheKind {
    /// TTL for this failure kind: medium for definitive `NotFound` (15m) and
    /// very short for `TransientError` (30s) so a briefly broken mirror does
    /// not lock out a valid beatmap for long.
    pub fn ttl(self) -> Duration {
        match self {
            Self::NotFound => Duration::from_secs(900),
            Self::TransientError => Duration::from_secs(30),
        }
    }
}

/// One negative-cache entry recording a failed mirror lookup and its expiry.
#[derive(Debug, Clone, Copy)]
pub struct NegativeCacheEntry {
    pub kind: NegativeCacheKind,
    pub expires_at: Instant,
}

/// Hard upper bound for the beatmap negative cache so randomly sprayed MD5s /
/// IDs cannot grow in-memory state without limit.
pub const NEGATIVE_CACHE_CAPACITY: usize = 4096;

/// Maximum outgoing Bancho queue per session (1 MiB).
pub const MAX_SESSION_QUEUE_BYTES: usize = 1024 * 1024;

fn check_sliding_window(
    deque: &mut VecDeque<std::time::Instant>,
    max_calls: usize,
    window: std::time::Duration,
) -> bool {
    let now = std::time::Instant::now();
    while deque
        .front()
        .is_some_and(|t| now.duration_since(*t) > window)
    {
        deque.pop_front();
    }
    if deque.len() >= max_calls {
        return false;
    }
    deque.push_back(now);
    true
}

/// Match-history persistence state, independent of the live room so it
/// survives disband until every queued round is written.
#[derive(Default)]
pub struct MpPersistState {
    pub db_match_id: Option<i64>,
    pub persisted_rounds: std::collections::HashSet<u64>,
    pub in_flight_rounds: std::collections::HashSet<u64>,
    pub queue: std::collections::VecDeque<crate::multiplayer::PendingMatchGame>,
    pub worker_running: bool,
    pub closed: bool,
}

pub type MpPersistLocks = Arc<DashMap<(i32, u64), Arc<std::sync::Mutex<MpPersistState>>>>;

/// Shared application state passed to all Axum handlers.
#[derive(Debug, Clone, Serialize)]
pub struct LiveScoreEvent {
    pub score_id: i64,
    pub user_id: i64,
    pub username: String,
    pub beatmap_md5: String,
    pub score: i64,
    pub pp: f64,
    pub grade: String,
    pub mode: i64,
}
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub db: Database,
    pub http: reqwest::Client,
    /// Active Bancho sessions keyed by `osu-token`.
    pub sessions: Arc<DashMap<String, BanchoSession>>,
    /// Reverse lookup from `user_id` to active `osu-token`.
    pub user_tokens: Arc<DashMap<i32, String>>,
    /// Active Web UI bearer tokens mapped to `WebSession` (with 24h TTL).
    pub web_tokens: Arc<DashMap<String, WebSession>>,
    /// Sliding-window timestamps per user ID for mirror/osu!direct rate limiting.
    pub mirror_rate_limits: Arc<DashMap<i64, VecDeque<std::time::Instant>>>,
    /// Global sliding-window timestamps for shared mirror calls.
    pub mirror_global_window: Arc<Mutex<VecDeque<std::time::Instant>>>,
    /// Sliding-window timestamps per client IP/key for Web auth endpoints.
    pub auth_rate_limits: Arc<DashMap<String, VecDeque<std::time::Instant>>>,
    /// Sliding-window timestamps per user ID for score submissions.
    pub score_rate_limits: Arc<DashMap<i64, VecDeque<std::time::Instant>>>,
    /// Short-lived cache for osu!direct search results.
    pub direct_search_cache: Arc<DashMap<String, CachedDirectSearch>>,
    /// Negative results from beatmap mirrors, keyed by namespaced keys such as
    /// `md5:<lowercase_md5>`, `id:<beatmap_id>`, `osu:<beatmap_id>`, and
    /// `set:<set_id>`. Prevents repeated upstream calls for maps/files that
    /// mirrors do not have (or recently failed to serve).
    pub beatmap_negative_cache: Arc<DashMap<String, NegativeCacheEntry>>,
    /// Spectator relations: spectator user_id -> host user_id.
    pub spectating: Arc<DashMap<i32, i32>>,
    /// Spectator relations: host user_id -> set of spectator user_ids.
    pub spectators: Arc<DashMap<i32, HashSet<i32>>>,
    /// Players currently in the multiplayer lobby.
    pub lobby_users: Arc<DashSet<i32>>,
    /// Live multiplayer rooms by match_id (in-memory only).
    pub matches: Arc<DashMap<i32, crate::multiplayer::MultiplayerMatch>>,
    /// user_id -> match_id for players inside a room.
    pub user_match: Arc<DashMap<i32, i32>>,
    pub next_match_id: Arc<AtomicI32>,
    /// Gates CPU-heavy work (Argon2, replay simulation, PP) concurrency.
    pub cpu_semaphore: Arc<tokio::sync::Semaphore>,
    /// Failed Bancho/replay auth attempts per client IP (15/min).
    pub failed_auth_ip_limits: Arc<DashMap<String, VecDeque<std::time::Instant>>>,
    /// Failed Bancho/replay auth attempts per normalized username (10/min).
    pub failed_auth_user_limits: Arc<DashMap<String, VecDeque<std::time::Instant>>>,
    /// Multiplayer action rate limits keyed by `action:user_id`.
    pub mp_rate_limits: Arc<DashMap<String, VecDeque<std::time::Instant>>>,
    pub rank_request_limits: Arc<DashMap<i64, VecDeque<std::time::Instant>>>,
    pub pp_recalc_inflight: Arc<DashSet<String>>,
    pub scores_submitted_total: Arc<AtomicU64>,
    pub scores_rejected_total: Arc<AtomicU64>,
    pub auth_failed_total: Arc<AtomicU64>,
    pub pp_calc_count: Arc<AtomicU64>,
    pub pp_calc_duration_ms_sum: Arc<AtomicU64>,
    pub semaphore_wait_count: Arc<AtomicU64>,
    pub sse_clients_connected: Arc<AtomicU64>,
    pub live_score_tx: tokio::sync::broadcast::Sender<LiveScoreEvent>,
    /// Serializes match-history writes per room lifetime (match_id, generation).
    pub mp_persist_locks: MpPersistLocks,
    pub mp_room_generation: Arc<std::sync::atomic::AtomicU64>,
    pub mp_workers: Arc<std::sync::atomic::AtomicUsize>,
    pub mp_workers_done: Arc<tokio::sync::Notify>,
    pub mp_persist_failed: Arc<std::sync::atomic::AtomicBool>,
}

impl AppState {
    pub fn new(config: ServerConfig, db: Database) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .user_agent(format!(
                "osu-aio-server/{} (https://{})",
                env!("CARGO_PKG_VERSION"),
                config.domain
            ))
            .build()
            .unwrap_or_default();

        Self {
            config: Arc::new(config),
            db,
            http,
            sessions: Arc::new(DashMap::new()),
            user_tokens: Arc::new(DashMap::new()),
            web_tokens: Arc::new(DashMap::new()),
            mirror_rate_limits: Arc::new(DashMap::new()),
            mirror_global_window: Arc::new(Mutex::new(VecDeque::new())),
            auth_rate_limits: Arc::new(DashMap::new()),
            score_rate_limits: Arc::new(DashMap::new()),
            direct_search_cache: Arc::new(DashMap::new()),
            beatmap_negative_cache: Arc::new(DashMap::new()),
            spectating: Arc::new(DashMap::new()),
            spectators: Arc::new(DashMap::new()),
            lobby_users: Arc::new(DashSet::new()),
            matches: Arc::new(DashMap::new()),
            user_match: Arc::new(DashMap::new()),
            next_match_id: Arc::new(AtomicI32::new(1)),
            cpu_semaphore: Arc::new(tokio::sync::Semaphore::new(8)),
            failed_auth_ip_limits: Arc::new(DashMap::new()),
            failed_auth_user_limits: Arc::new(DashMap::new()),
            mp_rate_limits: Arc::new(DashMap::new()),
            rank_request_limits: Arc::new(DashMap::new()),
            pp_recalc_inflight: Arc::new(DashSet::new()),
            scores_submitted_total: Arc::new(AtomicU64::new(0)),
            scores_rejected_total: Arc::new(AtomicU64::new(0)),
            auth_failed_total: Arc::new(AtomicU64::new(0)),
            pp_calc_count: Arc::new(AtomicU64::new(0)),
            pp_calc_duration_ms_sum: Arc::new(AtomicU64::new(0)),
            semaphore_wait_count: Arc::new(AtomicU64::new(0)),
            sse_clients_connected: Arc::new(AtomicU64::new(0)),
            live_score_tx: tokio::sync::broadcast::channel(64).0,
            mp_persist_locks: Arc::new(DashMap::new()),
            mp_room_generation: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            mp_workers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            mp_workers_done: Arc::new(tokio::sync::Notify::new()),
            mp_persist_failed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Returns the cached failure kind for `key` if present and unexpired.
    /// Expired entries are removed lazily.
    pub fn negative_cache_get(&self, key: &str) -> Option<NegativeCacheKind> {
        let now = Instant::now();
        let expired = match self.beatmap_negative_cache.get(key) {
            Some(entry) if entry.expires_at > now => return Some(entry.kind),
            Some(_) => true,
            None => false,
        };
        if expired {
            self.beatmap_negative_cache
                .remove_if(key, |_, entry| entry.expires_at <= now);
        }
        None
    }

    /// Stores a negative result for `key` with the TTL implied by `kind`.
    /// Expired entries are pruned on every insert, and the cache never grows
    /// past [`NEGATIVE_CACHE_CAPACITY`]: when full (after pruning) the entry
    /// expiring soonest is evicted to make room.
    pub fn negative_cache_put(&self, key: String, kind: NegativeCacheKind) {
        let now = Instant::now();
        let expires_at = now + kind.ttl();
        self.beatmap_negative_cache
            .retain(|_, entry| entry.expires_at > now);
        if !self.beatmap_negative_cache.contains_key(&key)
            && self.beatmap_negative_cache.len() >= NEGATIVE_CACHE_CAPACITY
        {
            let oldest_key = self
                .beatmap_negative_cache
                .iter()
                .min_by_key(|entry| entry.expires_at)
                .map(|entry| entry.key().clone());
            if let Some(oldest_key) = oldest_key {
                self.beatmap_negative_cache.remove(&oldest_key);
            }
        }
        self.beatmap_negative_cache
            .insert(key, NegativeCacheEntry { kind, expires_at });
    }

    /// Removes any negative-cache entry for `key` (e.g. after a successful fetch).
    pub fn negative_cache_evict(&self, key: &str) {
        self.beatmap_negative_cache.remove(key);
    }

    /// Creates a new 24-hour web session token for `user_id` and persists its SHA-256 hash in SQLite.
    pub async fn create_web_session(&self, user_id: i64) -> String {
        let token = uuid::Uuid::new_v4().to_string();
        let hash = osu_aio_core::auth::sha256_hex(token.as_bytes());
        let ttl_secs = 24 * 60 * 60;
        let session = WebSession {
            user_id,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(ttl_secs),
        };
        self.web_tokens.insert(hash.clone(), session);
        if let Err(e) = self
            .db
            .create_web_session(&hash, user_id, ttl_secs as i64)
            .await
        {
            tracing::warn!(user_id, "failed to persist web session: {e}");
        }
        token
    }

    /// Resolves a bearer token from cache or SQLite if present and not expired.
    pub async fn resolve_web_session(&self, token: &str) -> Option<i64> {
        let hash = osu_aio_core::auth::sha256_hex(token.as_bytes());
        let now = std::time::Instant::now();
        if let Some(entry) = self.web_tokens.get(&hash) {
            if entry.expires_at > now {
                return Some(entry.user_id);
            }
        }
        self.web_tokens.remove(&hash);

        if let Ok(Some((user_id, remaining))) = self.db.get_web_session(&hash).await {
            if remaining > 0 {
                self.web_tokens.insert(
                    hash,
                    WebSession {
                        user_id,
                        expires_at: now + std::time::Duration::from_secs(remaining as u64),
                    },
                );
                return Some(user_id);
            }
        }
        None
    }

    /// Revokes a single web session token from memory and SQLite.
    pub async fn revoke_web_session(&self, token: &str) {
        let hash = osu_aio_core::auth::sha256_hex(token.as_bytes());
        self.web_tokens.remove(&hash);
        if let Err(e) = self.db.delete_web_session(&hash).await {
            tracing::warn!("failed to delete web session: {e}");
        }
    }

    /// Revokes all web sessions for `user_id` except `keep_token` (if provided).
    pub async fn revoke_user_web_sessions(&self, user_id: i64, keep_token: Option<&str>) {
        let keep_hash = keep_token.map(|t| osu_aio_core::auth::sha256_hex(t.as_bytes()));
        self.web_tokens
            .retain(|hash, session| session.user_id != user_id || Some(hash) == keep_hash.as_ref());
        if let Err(e) = self
            .db
            .delete_user_web_sessions(user_id, keep_hash.as_deref())
            .await
        {
            tracing::warn!(user_id, "failed to revoke user web sessions: {e}");
        }
    }

    /// Checks a per-user sliding-window rate limit (20 requests / 60s) and global cap (60 / 60s)
    /// to protect upstream beatmap mirrors from abuse.
    pub async fn allow_mirror_request(&self, user_id: i64) -> bool {
        let window = std::time::Duration::from_secs(60);
        {
            let mut global = self.mirror_global_window.lock().await;
            if !check_sliding_window(&mut global, 60, window) {
                return false;
            }
        }
        let mut entry = self.mirror_rate_limits.entry(user_id).or_default();
        check_sliding_window(&mut entry, 20, window)
    }

    /// Checks a per-client rate limit (10 attempts / 60s) for login/register endpoints.
    pub fn allow_auth_request(&self, client_key: &str) -> bool {
        let window = std::time::Duration::from_secs(60);
        let mut entry = self
            .auth_rate_limits
            .entry(client_key.to_string())
            .or_default();
        check_sliding_window(&mut entry, 10, window)
    }

    /// Checks a per-user rate limit (12 submissions / 60s) for score submission.
    pub fn allow_score_submit(&self, user_id: i64) -> bool {
        let window = std::time::Duration::from_secs(60);
        let mut entry = self.score_rate_limits.entry(user_id).or_default();
        check_sliding_window(&mut entry, 12, window)
    }

    /// Enqueues serialized packets for every online session except `exclude_user_id`.
    pub fn broadcast_except(&self, exclude_user_id: Option<i32>, bytes: &[u8]) {
        let mut overflow = Vec::new();
        for mut entry in self.sessions.iter_mut() {
            if Some(entry.user_id) != exclude_user_id && !entry.enqueue(bytes) {
                overflow.push(entry.user_id);
            }
        }
        for user_id in overflow {
            self.disconnect_user(user_id);
        }
    }

    /// Enqueues serialized packets for members joined to `channel`, excluding `sender_id`.
    pub fn broadcast_channel(&self, channel: &str, sender_id: i32, bytes: &[u8]) {
        let mut overflow = Vec::new();
        for mut entry in self.sessions.iter_mut() {
            if entry.user_id != sender_id
                && entry.channels.contains(channel)
                && !entry.enqueue(bytes)
            {
                overflow.push(entry.user_id);
            }
        }
        for user_id in overflow {
            self.disconnect_user(user_id);
        }
    }

    /// Enqueues serialized packets for a specific online user ID if connected.
    pub fn enqueue_for_user(&self, user_id: i32, bytes: &[u8]) {
        let overflow = {
            let Some(token_ref) = self.user_tokens.get(&user_id) else {
                return;
            };
            let Some(mut session) = self.sessions.get_mut(token_ref.value()) else {
                return;
            };
            !session.enqueue(bytes)
        };
        if overflow {
            self.disconnect_user(user_id);
        }
    }

    /// Pushes a fresh `FriendsList` packet to an online user (web friend sync).
    pub fn enqueue_friends_list(&self, user_id: i32, friend_ids: &[i32]) {
        let mut writer = PacketWriter::new();
        writer.write_friends_list(friend_ids);
        self.enqueue_for_user(user_id, &writer.finish());
    }

    /// Updates the country shown for an online session (profile country edit).
    pub fn update_session_country(&self, user_id: i32, country: &str) {
        if let Some(token_ref) = self.user_tokens.get(&user_id) {
            if let Some(mut session) = self.sessions.get_mut(token_ref.value()) {
                session.country = country.to_string();
                session.country_code = country_code_to_id(country);
            }
        }
    }

    /// Finds an online user's ID by username (case-insensitive).
    pub fn find_online_user_id(&self, username: &str) -> Option<i32> {
        self.sessions
            .iter()
            .find(|s| s.username.eq_ignore_ascii_case(username))
            .map(|s| s.user_id)
    }

    fn enqueue_packet(&self, user_id: i32, build: impl FnOnce(&mut PacketWriter)) {
        let mut w = PacketWriter::new();
        build(&mut w);
        self.enqueue_for_user(user_id, &w.finish());
    }

    fn set_spectator_channel(&self, user_id: i32, joined: bool) {
        if let Some(token_ref) = self.user_tokens.get(&user_id) {
            if let Some(mut session) = self.sessions.get_mut(token_ref.value()) {
                if joined {
                    session.channels.insert("#spectator".to_string());
                } else {
                    session.channels.remove("#spectator");
                }
            }
        }
    }

    /// Starts spectating `host_id`. Rejects bot/self/offline hosts; switching
    /// hosts first leaves the previous host cleanly.
    pub fn start_spectating(&self, user_id: i32, host_id: i32) -> bool {
        if host_id <= 1 || host_id == user_id || !self.user_tokens.contains_key(&host_id) {
            return false;
        }
        if self.spectating.get(&user_id).map(|h| *h) == Some(host_id) {
            return true;
        }
        self.stop_spectating(user_id);
        let existing: Vec<i32> = self
            .spectators
            .get(&host_id)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        self.spectating.insert(user_id, host_id);
        self.spectators.entry(host_id).or_default().insert(user_id);

        if existing.is_empty() {
            self.set_spectator_channel(host_id, true);
            self.enqueue_packet(host_id, |w| w.write_channel_join_success("#spectator"));
        }
        self.enqueue_packet(host_id, |w| w.write_spectator_joined(user_id));
        for fellow in &existing {
            self.enqueue_packet(*fellow, |w| w.write_fellow_spectator_joined(user_id));
        }
        self.set_spectator_channel(user_id, true);
        self.enqueue_packet(user_id, |w| {
            w.write_channel_join_success("#spectator");
            for fellow in &existing {
                w.write_fellow_spectator_joined(*fellow);
            }
        });
        true
    }

    /// Stops spectating (if any), notifying host and fellow spectators and
    /// closing the `#spectator` channel when the last spectator leaves.
    pub fn stop_spectating(&self, user_id: i32) -> Option<i32> {
        let (_, host_id) = self.spectating.remove(&user_id)?;
        let remaining: Vec<i32> = {
            let mut entry = self.spectators.get_mut(&host_id)?;
            entry.remove(&user_id);
            entry.iter().copied().collect()
        };
        self.enqueue_packet(host_id, |w| w.write_spectator_left(user_id));
        for fellow in &remaining {
            self.enqueue_packet(*fellow, |w| w.write_fellow_spectator_left(user_id));
        }
        self.set_spectator_channel(user_id, false);
        self.enqueue_packet(user_id, |w| w.write_channel_kick("#spectator"));
        if remaining.is_empty() {
            self.spectators.remove(&host_id);
            self.set_spectator_channel(host_id, false);
            self.enqueue_packet(host_id, |w| w.write_channel_kick("#spectator"));
        }
        Some(host_id)
    }

    /// Forwards raw spectator frames from a host to all of its spectators.
    pub fn forward_spectate_frames(&self, host_id: i32, raw: &[u8]) {
        let targets: Vec<i32> = self
            .spectators
            .get(&host_id)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        let mut w = PacketWriter::new();
        w.write_spectate_frames(raw);
        let bytes = w.finish();
        for target in targets {
            self.enqueue_for_user(target, &bytes);
        }
    }

    /// Tells the host that this spectator cannot spectate right now.
    pub fn spectator_cant_spectate(&self, user_id: i32) {
        if let Some(host_id) = self.spectating.get(&user_id).map(|h| *h) {
            self.enqueue_packet(host_id, |w| w.write_spectator_cant_spectate(user_id));
        }
    }

    /// Members of the `#spectator` group `user_id` belongs to (host +
    /// spectators of that one host), or `None` when not in any group. This
    /// keeps spectator chat isolated per host.
    pub fn spectator_group(&self, user_id: i32) -> Option<Vec<i32>> {
        let host_id = if self.spectators.contains_key(&user_id) {
            user_id
        } else {
            self.spectating.get(&user_id).map(|h| *h)?
        };
        let mut members = vec![host_id];
        if let Some(set) = self.spectators.get(&host_id) {
            members.extend(set.iter().copied());
        }
        Some(members)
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
        let _cpu = match self.cpu_semaphore.clone().try_acquire_owned() {
            Ok(p) => p,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                self.semaphore_wait_count.fetch_add(1, Ordering::Relaxed);
                match tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    self.cpu_semaphore.clone().acquire_owned(),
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
        if user.id == 1 || !ok {
            self.record_failed_auth(client_ip, username);
            return Err(BanchoAuthError::InvalidCredentials);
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
        let _cpu = self.acquire_cpu_permit().await;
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
            &self.mp_rate_limits,
            now,
            std::time::Duration::from_secs(300),
        );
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
            restricted: false,
            queue: Vec::new(),
            last_ping: Utc::now(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osu_aio_core::{Database, ServerConfig};

    async fn test_state(label: &str) -> AppState {
        let tmp = std::env::temp_dir().join(format!(
            "osu_rustmambo_state_{label}_{}.db",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let db = Database::connect(&format!("sqlite://{}", tmp.display()))
            .await
            .unwrap();
        AppState::new(ServerConfig::default(), db)
    }

    fn add_session(state: &AppState, user_id: i32, last_ping: DateTime<Utc>) {
        let mut session = AppState::build_session(
            user_id,
            format!("User{user_id}"),
            "TH".to_string(),
            0.0,
            0.0,
            7,
            1,
            0,
            0,
            100.0,
            0,
            0,
            0,
        );
        session.last_ping = last_ping;
        let token = format!("token{user_id}");
        state.sessions.insert(token.clone(), session);
        state.user_tokens.insert(user_id, token);
    }

    #[tokio::test]
    async fn reaper_disconnects_stale_sessions_only() {
        let state = test_state("reaper").await;
        add_session(&state, 2, Utc::now() - chrono::Duration::seconds(200));
        add_session(&state, 3, Utc::now());
        let reaped = state.reap_stale_sessions(chrono::Duration::seconds(90));
        assert_eq!(reaped, 1);
        assert!(!state.user_tokens.contains_key(&2));
        assert!(state.user_tokens.contains_key(&3));
    }

    #[tokio::test]
    async fn queue_over_cap_disconnects_session() {
        let state = test_state("queuecap").await;
        add_session(&state, 2, Utc::now());
        let big = vec![0u8; MAX_SESSION_QUEUE_BYTES + 1];
        state.enqueue_for_user(2, &big);
        assert!(
            !state.user_tokens.contains_key(&2),
            "oversized queue disconnects"
        );
    }

    #[tokio::test]
    async fn sweep_expired_state_clears_expired_entries() {
        let state = test_state("sweep").await;
        state.web_tokens.insert(
            "expired".to_string(),
            WebSession {
                user_id: 2,
                expires_at: std::time::Instant::now() - std::time::Duration::from_secs(1),
            },
        );
        let token = state.create_web_session(1).await;
        let token_hash = osu_aio_core::auth::sha256_hex(token.as_bytes());
        state
            .auth_rate_limits
            .entry("1.2.3.4".to_string())
            .or_default()
            .push_back(std::time::Instant::now() - std::time::Duration::from_secs(120));
        state.sweep_expired_state();
        assert!(!state.web_tokens.contains_key("expired"));
        assert!(state.web_tokens.contains_key(&token_hash));
        assert!(state.auth_rate_limits.is_empty());

        // Simulating server restart: clearing in-memory cache still resolves from SQLite.
        state.web_tokens.clear();
        assert_eq!(state.resolve_web_session(&token).await, Some(1));
        assert!(state.web_tokens.contains_key(&token_hash));
    }

    #[tokio::test]
    async fn failed_auth_limits_by_ip_and_username() {
        let state = test_state("faillimit").await;
        for _ in 0..10 {
            state.record_failed_auth("1.2.3.4", "SomeUser");
        }
        assert!(state.failed_auth_limited("1.2.3.4", "someuser"));
        assert!(!state.failed_auth_limited("9.9.9.9", "someuser"));
        assert!(!state.failed_auth_limited("1.2.3.4", "other"));
        for _ in 0..5 {
            state.record_failed_auth("1.2.3.4", "another");
        }
        assert!(state.failed_auth_limited("1.2.3.4", "whoever"));
    }
}
