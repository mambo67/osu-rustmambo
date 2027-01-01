mod auth;
#[cfg(test)]
mod tests;

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicI32, AtomicU64};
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
    /// Effective mode captured with the latest `/np` / `!np`.
    pub last_np_mode: Option<u8>,
    /// In-memory per-session blocked user IDs (`!block` / `!unblock`).
    pub blocked_users: HashSet<i32>,
    /// Owner stealth flag (`!stealth`): hides presence from non-staff players.
    pub stealth: bool,
    /// When true, `handle_packets` drains outgoing packets then disconnects this session.
    pub disconnect_after_drain: bool,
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

/// TTL for cached successful Bancho/web_osu Argon2 password checks.
pub const BANCHO_AUTH_CACHE_TTL: Duration = Duration::from_secs(300);
/// Hard upper bound for in-memory Bancho auth cache entries.
pub const BANCHO_AUTH_CACHE_CAPACITY: usize = 4096;

/// Cached successful Argon2 check bound to the stored password hash and SHA-256 of the osu! MD5.
#[derive(Debug, Clone)]
pub struct CachedBanchoAuth {
    pub password_hash: String,
    pub md5_sha256: String,
    pub cached_at: Instant,
}

/// Maximum outgoing Bancho queue per session (1 MiB).
pub const MAX_SESSION_QUEUE_BYTES: usize = 1024 * 1024;
/// Maximum UTF-8 byte length of a Bancho chat message.
pub const MAX_CHAT_MESSAGE_BYTES: usize = 1024;
/// Maximum simultaneous spectators watching a single host.
pub const MAX_SPECTATORS_PER_HOST: usize = 32;
/// Maximum raw byte size of a single `SpectateFrames` packet.
pub const MAX_SPECTATE_FRAME_BYTES: usize = 64 * 1024;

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
    /// Gates CPU-heavy work (replay simulation, PP) concurrency.
    pub cpu_semaphore: Arc<tokio::sync::Semaphore>,
    /// Dedicated semaphore for Argon2 auth work so heavy replay jobs cannot block logins.
    pub auth_semaphore: Arc<tokio::sync::Semaphore>,
    /// Bounded cache of recent successful Bancho/web_osu Argon2 checks.
    pub auth_cache: Arc<DashMap<i64, CachedBanchoAuth>>,
    /// Per-user chat rate limit (10 messages / 10s).
    pub chat_rate_limits: Arc<DashMap<i32, VecDeque<std::time::Instant>>>,
    /// Per-host spectator frame forwarding rate limit (30 batches / 10s).
    pub spectate_frame_limits: Arc<DashMap<i32, VecDeque<std::time::Instant>>>,
    /// Failed Bancho/replay auth attempts per client IP (15/min).
    pub failed_auth_ip_limits: Arc<DashMap<String, VecDeque<std::time::Instant>>>,
    /// Failed Bancho/replay auth attempts per normalized username (10/min).
    pub failed_auth_user_limits: Arc<DashMap<String, VecDeque<std::time::Instant>>>,
    /// Multiplayer action rate limits keyed by `action:user_id`.
    pub mp_rate_limits: Arc<DashMap<String, VecDeque<std::time::Instant>>>,
    pub rank_request_limits: Arc<DashMap<i64, VecDeque<std::time::Instant>>>,
    pub pp_recalc_inflight: Arc<DashSet<String>>,
    pub(crate) pp_jobs: Arc<std::sync::Mutex<crate::api::PpTracker>>,
    pub bulk_pp_recalc_inflight: Arc<std::sync::atomic::AtomicBool>,
    pub reverify_inflight: Arc<std::sync::atomic::AtomicBool>,
    /// Per-score locks serializing replay publish/journal/cleanup without a global lock.
    pub replay_score_locks: Arc<DashMap<i64, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    pub scores_submitted_total: Arc<AtomicU64>,
    pub scores_rejected_total: Arc<AtomicU64>,
    pub score_flags_recorded_total: Arc<AtomicU64>,
    pub score_flag_reconcile_failed_total: Arc<AtomicU64>,
    pub auth_failed_total: Arc<AtomicU64>,
    pub pp_calc_count: Arc<AtomicU64>,
    pub pp_calc_duration_ms_sum: Arc<AtomicU64>,
    pub semaphore_wait_count: Arc<AtomicU64>,
    pub sse_clients_connected: Arc<AtomicU64>,
    pub live_score_tx: tokio::sync::broadcast::Sender<LiveScoreEvent>,
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
    /// Serializes match-history writes per room lifetime (match_id, generation).
    pub mp_persist_locks: MpPersistLocks,
    pub mp_room_generation: Arc<std::sync::atomic::AtomicU64>,
    pub mp_workers: Arc<std::sync::atomic::AtomicUsize>,
    pub mp_workers_done: Arc<tokio::sync::Notify>,
    pub mp_persist_failed: Arc<std::sync::atomic::AtomicBool>,
    pub started_at: Instant,
    pub debug_mode: Arc<std::sync::atomic::AtomicBool>,
}

impl AppState {
    pub fn new(config: ServerConfig, db: Database) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 2 {
                    return attempt.error("too many redirects");
                }
                let url = attempt.url();
                if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
                {
                    return attempt.stop();
                }
                let Some(host) = url.host_str() else {
                    return attempt.stop();
                };
                let h = host.to_ascii_lowercase();
                if h == "localhost" || h.ends_with(".local") || h.ends_with(".internal") {
                    return attempt.stop();
                }
                if let Ok(ip) = h.parse::<std::net::IpAddr>() {
                    let blocked = match ip {
                        std::net::IpAddr::V4(v4) => {
                            v4.is_loopback()
                                || v4.is_private()
                                || v4.is_link_local()
                                || v4.is_unspecified()
                                || v4.is_multicast()
                        }
                        std::net::IpAddr::V6(v6) => {
                            let seg0 = v6.segments()[0];
                            v6.is_loopback()
                                || v6.is_unspecified()
                                || v6.is_multicast()
                                || (seg0 & 0xfe00) == 0xfc00
                                || (seg0 & 0xffc0) == 0xfe80
                        }
                    };
                    if blocked {
                        return attempt.stop();
                    }
                }
                attempt.follow()
            }))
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
            auth_semaphore: Arc::new(tokio::sync::Semaphore::new(8)),
            auth_cache: Arc::new(DashMap::new()),
            chat_rate_limits: Arc::new(DashMap::new()),
            spectate_frame_limits: Arc::new(DashMap::new()),
            failed_auth_ip_limits: Arc::new(DashMap::new()),
            failed_auth_user_limits: Arc::new(DashMap::new()),
            mp_rate_limits: Arc::new(DashMap::new()),
            rank_request_limits: Arc::new(DashMap::new()),
            pp_recalc_inflight: Arc::new(DashSet::new()),
            pp_jobs: Default::default(),
            bulk_pp_recalc_inflight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            reverify_inflight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            replay_score_locks: Arc::new(DashMap::new()),
            scores_submitted_total: Arc::new(AtomicU64::new(0)),
            scores_rejected_total: Arc::new(AtomicU64::new(0)),
            score_flags_recorded_total: Arc::new(AtomicU64::new(0)),
            score_flag_reconcile_failed_total: Arc::new(AtomicU64::new(0)),
            auth_failed_total: Arc::new(AtomicU64::new(0)),
            pp_calc_count: Arc::new(AtomicU64::new(0)),
            pp_calc_duration_ms_sum: Arc::new(AtomicU64::new(0)),
            semaphore_wait_count: Arc::new(AtomicU64::new(0)),
            sse_clients_connected: Arc::new(AtomicU64::new(0)),
            live_score_tx: tokio::sync::broadcast::channel(64).0,
            shutdown_tx: tokio::sync::watch::channel(false).0,
            mp_persist_locks: Arc::new(DashMap::new()),
            mp_room_generation: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            mp_workers: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            mp_workers_done: Arc::new(tokio::sync::Notify::new()),
            mp_persist_failed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            started_at: Instant::now(),
            debug_mode: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn signal_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub fn subscribe_shutdown(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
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
    /// to protect upstream beatmap mirrors from abuse. Per-user is checked first so a single
    /// throttled user cannot exhaust the shared global mirror quota.
    pub async fn allow_mirror_request(&self, user_id: i64) -> bool {
        let window = std::time::Duration::from_secs(60);
        {
            let mut entry = self.mirror_rate_limits.entry(user_id).or_default();
            if !check_sliding_window(&mut entry, 20, window) {
                return false;
            }
        }
        let mut global = self.mirror_global_window.lock().await;
        check_sliding_window(&mut global, 60, window)
    }

    /// Checks a per-user chat rate limit (10 messages / 10s).
    pub fn allow_chat_message(&self, user_id: i32) -> bool {
        let mut entry = self.chat_rate_limits.entry(user_id).or_default();
        check_sliding_window(&mut entry, 10, std::time::Duration::from_secs(10))
    }

    /// Checks a per-host spectator frame forwarding rate limit (30 batches / 10s).
    pub fn allow_spectate_frame(&self, host_id: i32) -> bool {
        let mut entry = self.spectate_frame_limits.entry(host_id).or_default();
        check_sliding_window(&mut entry, 30, std::time::Duration::from_secs(10))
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

    /// Enqueues serialized packets for members joined to `channel`, excluding `sender_id`.
    /// Drops delivery for recipients whose outgoing queue is full instead of disconnecting them.
    pub fn broadcast_channel_drop_on_full(&self, channel: &str, sender_id: i32, bytes: &[u8]) {
        for mut entry in self.sessions.iter_mut() {
            if entry.user_id != sender_id && entry.channels.contains(channel) {
                let _ = entry.enqueue(bytes);
            }
        }
    }

    /// Enqueues serialized packets for a specific online user ID if connected.
    /// Returns `false` if disconnected or queue full WITHOUT disconnecting the recipient.
    pub fn try_enqueue_for_user(&self, user_id: i32, bytes: &[u8]) -> bool {
        let Some(token_ref) = self.user_tokens.get(&user_id) else {
            return false;
        };
        let Some(mut session) = self.sessions.get_mut(token_ref.value()) else {
            return false;
        };
        session.enqueue(bytes)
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

    /// Queues an optional notification + `Restart(0)` packet and disconnects the
    /// session cleanly after its outgoing queue is drained.
    pub fn schedule_reconnect(&self, user_id: i32, notification: Option<&str>) -> bool {
        let Some(token) = self.user_tokens.get(&user_id).map(|t| t.value().clone()) else {
            return false;
        };
        let Some(mut session) = self.sessions.get_mut(&token) else {
            return false;
        };
        let mut w = PacketWriter::new();
        if let Some(msg) = notification {
            w.write_notification(msg);
        }
        w.write_restart(0);
        session.enqueue(&w.finish());
        session.disconnect_after_drain = true;
        true
    }

    /// Toggles stealth mode for an owner session and updates non-staff visibility.
    pub fn toggle_stealth(&self, token: &str, user_id: i32) -> Option<bool> {
        let (enabled, presence, stats) = {
            let mut session = self.sessions.get_mut(token)?;
            session.stealth = !session.stealth;
            (
                session.stealth,
                session.presence_data(),
                session.stats_data(),
            )
        };
        if enabled {
            let mut w = PacketWriter::new();
            w.write_user_logout(user_id);
            let bytes = w.finish();
            for mut peer in self.sessions.iter_mut() {
                if peer.user_id != user_id
                    && (peer.restricted || !osu_aio_core::is_admin_or_owner(peer.privileges as i64))
                {
                    let _ = peer.enqueue(&bytes);
                }
            }
        } else {
            let mut w = PacketWriter::new();
            w.write_user_presence(&presence);
            w.write_user_stats(&stats);
            self.broadcast_except(Some(user_id), &w.finish());
        }
        Some(enabled)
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
        if self
            .spectators
            .get(&host_id)
            .is_some_and(|set| set.len() >= MAX_SPECTATORS_PER_HOST && !set.contains(&user_id))
        {
            return false;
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
            let _ = self.try_enqueue_for_user(target, &bytes);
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
}
