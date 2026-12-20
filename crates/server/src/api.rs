use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use osu_aio_core::auth::{hash_plaintext_password, verify_plaintext_password};
use osu_aio_core::{
    encode_osr_file, is_admin_or_owner, is_owner, privileges_for_role, role_from_privileges,
    CoreError, UserRecord, UserScoreEntry,
};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

#[derive(Debug, Serialize)]
struct ApiError {
    error: String,
}

fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(ApiError { error: msg.into() })).into_response()
}

/// Public user projection (never exposes `email`).
fn serialize_public_user(user: &UserRecord) -> serde_json::Value {
    serde_json::json!({
        "id": user.id,
        "username": user.username,
        "safe_name": user.safe_name,
        "privileges": user.privileges,
        "role": role_from_privileges(user.privileges),
        "country": user.country,
        "bio": user.bio,
        "created_at": user.created_at,
    })
}

/// Logs the real error server-side and returns a generic 500 body so
/// internal details never leak to clients.
fn internal_error(context: &str, err: impl std::fmt::Display) -> Response {
    tracing::error!(error = %err, "{context}");
    json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
}

async fn hash_password_blocking(state: &AppState, plaintext: String) -> Result<String, String> {
    let _cpu = state.cpu_semaphore.clone().acquire_owned().await.ok();
    tokio::task::spawn_blocking(move || hash_plaintext_password(&plaintext))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

async fn verify_password_blocking(
    state: &AppState,
    plaintext: String,
    stored_hash: String,
) -> bool {
    let _cpu = state.cpu_semaphore.clone().acquire_owned().await.ok();
    tokio::task::spawn_blocking(move || verify_plaintext_password(&plaintext, &stored_hash))
        .await
        .unwrap_or(false)
}

/// Private user projection for authenticated self/staff responses only.
fn serialize_private_user(user: &UserRecord) -> serde_json::Value {
    serde_json::json!({
        "id": user.id,
        "username": user.username,
        "safe_name": user.safe_name,
        "email": user.email,
        "privileges": user.privileges,
        "role": role_from_privileges(user.privileges),
        "country": user.country,
        "bio": user.bio,
        "restricted": user.restricted != 0,
        "created_at": user.created_at,
    })
}

fn ip_matches_entry(peer_ip: IpAddr, entry: &str) -> bool {
    let entry = entry.trim();
    if let Some((base, prefix)) = entry.split_once('/') {
        let Ok(prefix) = prefix.parse::<u8>() else {
            return false;
        };
        return match (peer_ip, base.parse::<IpAddr>()) {
            (IpAddr::V4(peer), Ok(IpAddr::V4(base))) if prefix <= 32 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    !0u32 << (32 - prefix)
                };
                u32::from(peer) & mask == u32::from(base) & mask
            }
            (IpAddr::V6(peer), Ok(IpAddr::V6(base))) if prefix <= 128 => {
                let mask = if prefix == 0 {
                    0
                } else {
                    !0u128 << (128 - prefix)
                };
                u128::from(peer) & mask == u128::from(base) & mask
            }
            _ => false,
        };
    }
    entry.parse::<IpAddr>().ok() == Some(peer_ip)
}
fn is_trusted_proxy(peer_ip: IpAddr, trusted_proxies: &[String]) -> bool {
    if peer_ip.is_loopback() {
        return true;
    }
    trusted_proxies.iter().any(|p| ip_matches_entry(peer_ip, p))
}

/// Resolves the real client IP for rate limiting:
/// trusts `CF-Connecting-IP` / `X-Forwarded-For` ONLY when the TCP peer is a configured trusted proxy.
pub(crate) fn extract_client_ip(
    peer_ip: IpAddr,
    headers: &HeaderMap,
    trusted_proxies: &[String],
) -> String {
    if is_trusted_proxy(peer_ip, trusted_proxies) {
        if let Some(ip) = headers
            .get("cf-connecting-ip")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| s.parse::<IpAddr>().is_ok())
        {
            return ip.to_string();
        }
        if let Some(first) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|s| s.parse::<IpAddr>().is_ok())
        {
            return first.to_string();
        }
    }
    peer_ip.to_string()
}

fn is_valid_md5(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

async fn require_auth_user(state: &AppState, headers: &HeaderMap) -> Result<UserRecord, Response> {
    let Some(token) = extract_bearer_token(headers) else {
        return Err(json_error(StatusCode::UNAUTHORIZED, "missing bearer token"));
    };
    let Some(user_id) = state.resolve_web_session(token).await else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "invalid or expired session",
        ));
    };
    match state.db.get_user_by_id(user_id).await {
        Ok(Some(u)) if u.id != 1 => Ok(u),
        _ => Err(json_error(StatusCode::UNAUTHORIZED, "account not found")),
    }
}

async fn require_staff(
    state: &AppState,
    headers: &HeaderMap,
    owner_only: bool,
) -> Result<UserRecord, Response> {
    let user = require_auth_user(state, headers).await?;
    let allowed = if owner_only {
        is_owner(user.privileges)
    } else {
        is_admin_or_owner(user.privileges)
    };
    if !allowed {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            if owner_only {
                "owner privileges required"
            } else {
                "admin or owner privileges required"
            },
        ));
    }
    Ok(user)
}

/// Fallback for unknown `/api/*` routes. Keeps the SPA fallback from masking
/// API mistakes with an HTML 200 response.
pub async fn not_found() -> Response {
    json_error(StatusCode::NOT_FOUND, "API route not found")
}

/// `GET /api/health`
pub async fn health(State(state): State<AppState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "status": "ok",
        "server_name": state.config.server_name,
        "domain": state.config.domain,
        "port": state.config.port,
        "commit": env!("OSU_GIT_COMMIT"),
    }))
}

/// `GET /api/stats`
pub async fn server_stats(State(state): State<AppState>) -> Response {
    match state.db.get_overview_stats().await {
        Ok(overview) => {
            let discord_url = state
                .config
                .discord_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let live_announcement = state.db.get_live_announcement().await.ok().flatten();
            Json(serde_json::json!({
                "server_name": state.config.server_name,
                "domain": state.config.domain,
                "online_users": state.sessions.len(),
                "registered_users": overview.registered_users,
                "total_scores": overview.total_scores,
                "total_beatmaps": overview.total_beatmaps,
                "registration_enabled": state.config.registration_enabled,
                "require_invite": state.config.require_invite,
                "discord_url": discord_url,
                "announcements": state.config.announcements,
                "live_announcement": live_announcement,
            }))
            .into_response()
        }
        Err(e) => internal_error("request failed", e),
    }
}

fn replay_file_exists(data_dir: &str, score_id: i64) -> bool {
    PathBuf::from(data_dir)
        .join("replays")
        .join(format!("{score_id}.osr"))
        .is_file()
}

fn serialize_user_score(data_dir: &str, s: &UserScoreEntry) -> serde_json::Value {
    serde_json::json!({
        "id": s.id,
        "beatmap_md5": s.beatmap_md5,
        "beatmap_set_id": s.beatmap_set_id,
        "beatmap_title": s.beatmap_title,
        "beatmap_version": s.beatmap_version,
        "mode": s.mode,
        "score": s.score,
        "max_combo": s.max_combo,
        "mods": s.mods,
        "grade": s.grade,
        "accuracy": s.accuracy,
        "pp": s.pp,
        "status": s.status,
        "verification_status": s.verification_status,
        "ranking_eligible": s.ranking_eligible,
        "has_replay": replay_file_exists(data_dir, s.id),
        "created_at": s.created_at,
    })
}

#[derive(Debug, Deserialize)]
pub struct RecentScoresQuery {
    pub limit: Option<i64>,
    pub rx: Option<String>,
}

fn parse_rx_flag(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some("1" | "true" | "TRUE"))
}

/// `GET /api/scores/recent?limit=5` (add `&rx=1` for osu!standard Relax)
pub async fn recent_scores(
    State(state): State<AppState>,
    Query(q): Query<RecentScoresQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(5).clamp(1, 20);
    let rx = parse_rx_flag(q.rx.as_deref());
    match state
        .db
        .get_recent_eligible_scores_for_ruleset(rx, limit)
        .await
    {
        Ok(rows) => {
            let enriched: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|s| {
                    serde_json::json!({
                        "id": s.id,
                        "user_id": s.user_id,
                        "username": s.username,
                        "country": s.country,
                        "beatmap_md5": s.beatmap_md5,
                        "beatmap_set_id": s.beatmap_set_id,
                        "beatmap_title": s.beatmap_title,
                        "beatmap_version": s.beatmap_version,
                        "mode": s.mode,
                        "score": s.score,
                        "max_combo": s.max_combo,
                        "mods": s.mods,
                        "grade": s.grade,
                        "accuracy": s.accuracy,
                        "pp": s.pp,
                        "verification_status": s.verification_status,
                        "ranking_eligible": s.ranking_eligible,
                        "has_replay": replay_file_exists(&state.config.data_dir, s.id),
                        "created_at": s.created_at,
                        "clan_tag": s.clan_tag,
                    })
                })
                .collect();
            Json(enriched).into_response()
        }
        Err(e) => internal_error("request failed", e),
    }
}

const MAX_PUBLIC_REPLAY_BYTES: u64 = 10 * 1024 * 1024;

/// `GET /api/replays/{score_id}` — serves a playable `.osr` file for any score with a saved replay.
pub async fn download_replay(State(state): State<AppState>, Path(score_id): Path<i64>) -> Response {
    if score_id <= 0 {
        return json_error(StatusCode::BAD_REQUEST, "invalid score id");
    }

    let meta = match state.db.get_score_for_replay_download(score_id).await {
        Ok(Some(m)) => m,
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "score not found"),
        Err(e) => return internal_error("request failed", e),
    };

    let replay_path = PathBuf::from(&state.config.data_dir)
        .join("replays")
        .join(format!("{score_id}.osr"));

    let Ok(file_meta) = tokio::fs::metadata(&replay_path).await else {
        return json_error(StatusCode::NOT_FOUND, "replay file not available");
    };
    if file_meta.len() > MAX_PUBLIC_REPLAY_BYTES {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "replay file too large");
    }

    match tokio::fs::read(&replay_path).await {
        Ok(bytes) => {
            let osr = encode_osr_file(&meta, &bytes);
            let mut res = (StatusCode::OK, osr).into_response();
            res.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-osu-replay"),
            );
            if let Ok(cd) = HeaderValue::from_str(&format!(
                "attachment; filename=\"osu-rustmambo-replay-{score_id}.osr\""
            )) {
                res.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
            }
            res
        }
        Err(_) => json_error(StatusCode::NOT_FOUND, "replay file not available"),
    }
}

/// `GET /api/online`
pub async fn online_players(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.online_players())
}

#[derive(Debug, Deserialize)]
pub struct LeaderboardQuery {
    pub mode: Option<i64>,
    pub limit: Option<i64>,
    pub rx: Option<String>,
    pub country: Option<String>,
}

/// Validates an optional leaderboard country filter: trimmed, uppercased,
/// exactly two ASCII letters. `Ok(None)` means no filter.
fn parse_country_filter(raw: Option<&str>) -> Result<Option<String>, Response> {
    let Some(raw) = raw.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let country = raw.to_ascii_uppercase();
    if country.len() == 2 && country.bytes().all(|b| b.is_ascii_alphabetic()) {
        Ok(Some(country))
    } else {
        Err(json_error(
            StatusCode::BAD_REQUEST,
            "invalid country (expected a 2-letter code)",
        ))
    }
}

/// `GET /api/leaderboard?mode=0&limit=50` (add `&rx=1` for osu!standard Relax)
pub async fn leaderboard(
    State(state): State<AppState>,
    Query(q): Query<LeaderboardQuery>,
) -> Response {
    let mode = q.mode.unwrap_or(0).clamp(0, 3);
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let rx = mode == 0 && parse_rx_flag(q.rx.as_deref());
    let country = match parse_country_filter(q.country.as_deref()) {
        Ok(country) => country,
        Err(response) => return response,
    };

    let rows_result = if rx {
        state.db.get_leaderboard_rx(limit, country.as_deref()).await
    } else {
        state
            .db
            .get_leaderboard(mode, limit, country.as_deref())
            .await
    };
    match rows_result {
        Ok(rows) => {
            let enriched: Vec<serde_json::Value> = rows
                .into_iter()
                .map(|r| {
                    serde_json::json!({
                        "rank": r.rank,
                        "ranking_eligible": r.ranking_eligible,
                        "user_id": r.user_id,
                        "username": r.username,
                        "country": r.country,
                        "privileges": r.privileges,
                        "role": role_from_privileges(r.privileges),
                        "mode": r.mode,
                        "pp": r.pp,
                        "accuracy": r.accuracy,
                        "playcount": r.playcount,
                        "ranked_score": r.ranked_score,
                        "total_score": r.total_score,
                        "clan_tag": r.clan_tag,
                    })
                })
                .collect();
            Json(enriched).into_response()
        }
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct UserProfileQuery {
    pub mode: Option<i64>,
    pub rx: Option<String>,
}

/// `GET /api/users/{id}?mode=0` (add `&rx=1` for osu!standard Relax)
pub async fn get_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(q): Query<UserProfileQuery>,
) -> Response {
    let mode = q.mode.unwrap_or(0).clamp(0, 3);
    let rx = mode == 0 && parse_rx_flag(q.rx.as_deref());
    let user = match state.db.get_user_by_id(id).await {
        Ok(Some(u)) if u.id != 1 => u,
        Ok(_) => return json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(e) => return internal_error("request failed", e),
    };
    // Restricted profiles are hidden from the public; only the account
    // owner or Admin/Owner (authenticated) may view them.
    let viewer = require_auth_user(&state, &headers).await.ok();
    let can_view_restricted = viewer
        .as_ref()
        .is_some_and(|v| v.id == user.id || is_admin_or_owner(v.privileges));
    if user.restricted != 0 && !can_view_restricted {
        return json_error(StatusCode::NOT_FOUND, "user not found");
    }
    let mut public_user = serialize_public_user(&user);
    if can_view_restricted {
        public_user["restricted"] = serde_json::json!(user.restricted != 0);
    }

    let stats = if rx {
        state.db.get_user_stats_rx(user.id).await.ok().flatten()
    } else {
        state.db.get_user_stats(user.id, mode).await.ok().flatten()
    };
    let rank_result = if rx {
        state.db.get_global_rank_rx(user.id).await
    } else {
        state.db.get_global_rank(user.id, mode).await
    };
    let global_rank = match rank_result {
        Ok(rank) => rank,
        Err(e) => {
            tracing::warn!(
                user_id = user.id,
                mode,
                rx,
                "failed to compute global_rank: {e}"
            );
            None
        }
    };
    // Country rank uses the same eligibility rules as the global rank and
    // is always null for Unranked players.
    let country_rank = if global_rank.is_some() {
        state
            .db
            .get_country_rank(user.id, mode, rx)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let grade_counts = state
        .db
        .get_grade_counts(user.id, mode, rx)
        .await
        .unwrap_or_default();
    let has_banner = crate::assets::banner_path(&state, user.id).is_file();
    let rank_history = state
        .db
        .get_rank_history(user.id, mode, rx)
        .await
        .unwrap_or_default();
    let medals = state.db.list_user_medals(user.id).await.unwrap_or_default();
    let clan = state
        .db
        .get_user_clan(user.id)
        .await
        .ok()
        .flatten()
        .map(|c| serde_json::json!({ "id": c.id, "tag": c.tag, "name": c.name }));
    let top_scores: Vec<serde_json::Value> = state
        .db
        .get_user_top_scores_for_ruleset(user.id, mode, rx, 10)
        .await
        .unwrap_or_default()
        .iter()
        .map(|s| serialize_user_score(&state.config.data_dir, s))
        .collect();
    let recent_scores: Vec<serde_json::Value> = state
        .db
        .get_user_recent_scores_for_ruleset(user.id, mode, rx, 10)
        .await
        .unwrap_or_default()
        .iter()
        .map(|s| serialize_user_score(&state.config.data_dir, s))
        .collect();

    let (first_place_count, first_places_raw) = state
        .db
        .get_first_places(user.id, mode, rx, 10)
        .await
        .unwrap_or_default();
    let first_places: Vec<serde_json::Value> = first_places_raw
        .iter()
        .map(|s| serialize_user_score(&state.config.data_dir, s))
        .collect();
    Json(serde_json::json!({
        "first_place_count": first_place_count,
        "first_places": first_places,
        "user": public_user,
        "mode": mode,
        "rx": rx,
        "stats": stats,
        "global_rank": global_rank,
        "country_rank": country_rank,
        "grade_counts": grade_counts,
        "has_banner": has_banner,
        "rank_history": rank_history,
        "medals": medals,
        "clan": clan,
        "ranking_eligible": global_rank.is_some(),
        "online": state.user_tokens.contains_key(&(user.id as i32)),
        "top_scores": top_scores,
        "recent_scores": recent_scores,
    }))
    .into_response()
}

#[derive(Debug, Deserialize)]
pub struct UpdateProfileRequest {
    pub bio: Option<String>,
    pub country: Option<String>,
}

/// `PATCH /api/users/me/profile` — edit own bio and/or country.
pub async fn update_my_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<UpdateProfileRequest>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    let bio = match &req.bio {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.chars().count() > 500 {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "bio must be at most 500 characters",
                );
            }
            if trimmed.chars().any(|c| c.is_control() && c != '\n') {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "bio must not contain control characters",
                );
            }
            Some(trimmed.to_string())
        }
        None => None,
    };
    let country = match &req.country {
        Some(raw) => {
            let code = raw.trim().to_ascii_uppercase();
            if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_uppercase()) || code == "XX" {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid country (expected a 2-letter code)",
                );
            }
            Some(code)
        }
        None => None,
    };
    match state
        .db
        .update_user_profile(me.id, bio.as_deref(), country.as_deref())
        .await
    {
        Ok(Some(updated)) => {
            if let Some(code) = &country {
                state.update_session_country(updated.id as i32, code);
            }
            Json(serde_json::json!({
                "ok": true,
                "user": serialize_private_user(&updated),
            }))
            .into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

/// `POST /api/users/me/password` — verify current password, rehash, and
/// revoke the user's other web sessions (the current token stays valid).
pub async fn change_my_password(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ChangePasswordRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    if !verify_password_blocking(
        &state,
        req.current_password.clone(),
        me.password_hash.clone(),
    )
    .await
    {
        return json_error(StatusCode::UNAUTHORIZED, "current password is incorrect");
    }
    let new_len = req.new_password.chars().count();
    if !(8..=128).contains(&new_len) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "new password must be between 8 and 128 characters",
        );
    }
    let password_hash = match hash_password_blocking(&state, req.new_password.clone()).await {
        Ok(hash) => hash,
        Err(e) => return internal_error("request failed", e),
    };
    match state
        .db
        .update_user_password_hash(me.id, &password_hash)
        .await
    {
        Ok(true) => {
            let current_token = extract_bearer_token(&headers);
            state.revoke_user_web_sessions(me.id, current_token).await;
            state.disconnect_user(me.id as i32);
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Ok(false) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/scores/{id}` — full public score detail (never email).
pub async fn score_detail(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    if id <= 0 {
        return json_error(StatusCode::BAD_REQUEST, "invalid score id");
    }
    let detail = match state.db.get_score_detail(id).await {
        Ok(Some(d)) => d,
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "score not found"),
        Err(e) => return internal_error("request failed", e),
    };
    let rx = detail.mode == 0 && (detail.mods & 128) != 0;
    let map_ok = detail
        .beatmap_status
        .map(|status| status == 2 || status == 3)
        .unwrap_or(true);
    let ranking_eligible = map_ok
        && if rx {
            osu_aio_core::is_score_rx_ranking_eligible(
                detail.mode,
                detail.status,
                detail.mods,
                &detail.verification_status,
            )
        } else {
            osu_aio_core::is_score_ranking_eligible(
                detail.mode,
                detail.status,
                detail.mods,
                &detail.verification_status,
            )
        };
    Json(serde_json::json!({
        "id": detail.id,
        "user_id": detail.user_id,
        "username": detail.username,
        "country": detail.country,
        "beatmap_md5": detail.beatmap_md5,
        "beatmap_set_id": detail.beatmap_set_id,
        "beatmap_title": detail.beatmap_title,
        "beatmap_artist": detail.beatmap_artist,
        "beatmap_version": detail.beatmap_version,
        "beatmap_stars": detail.beatmap_stars,
        "beatmap_max_combo": detail.beatmap_max_combo,
        "beatmap_status": detail.beatmap_status,
        "mode": detail.mode,
        "rx": rx,
        "score": detail.score,
        "max_combo": detail.max_combo,
        "count_300": detail.count_300,
        "count_100": detail.count_100,
        "count_50": detail.count_50,
        "count_miss": detail.count_miss,
        "mods": detail.mods,
        "grade": detail.grade,
        "accuracy": detail.accuracy,
        "pp": detail.pp,
        "verification_status": detail.verification_status,
        "ranking_eligible": ranking_eligible,
        "has_replay": replay_file_exists(&state.config.data_dir, detail.id),
        "created_at": detail.created_at,
    }))
    .into_response()
}

/// `GET /api/users/me/friends` — own friends with online/mutual flags.
pub async fn my_friends(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    match state.db.list_friends(me.id).await {
        Ok(friends) => Json(
            friends
                .iter()
                .map(|f| {
                    serde_json::json!({
                        "id": f.id,
                        "username": f.username,
                        "country": f.country,
                        "role": role_from_privileges(f.privileges),
                        "online": state.user_tokens.contains_key(&(f.id as i32)),
                        "mutual": f.mutual,
                    })
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => internal_error("request failed", e),
    }
}

async fn sync_bancho_friends(state: &AppState, user_id: i64) {
    if let Ok(ids) = state.db.list_friend_ids(user_id).await {
        state.enqueue_friends_list(user_id as i32, &ids);
    }
}

/// `POST /api/users/{id}/friend` — add a friend and sync Bancho if online.
pub async fn add_friend(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    if id <= 1 || id == me.id {
        return json_error(StatusCode::BAD_REQUEST, "invalid friend target");
    }
    match state.db.get_user_by_id(id).await {
        Ok(Some(_)) => {}
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(e) => return internal_error("request failed", e),
    }
    match state.db.add_friend(me.id, id).await {
        Ok(mutual) => {
            sync_bancho_friends(&state, me.id).await;
            Json(serde_json::json!({ "ok": true, "friend": true, "mutual": mutual }))
                .into_response()
        }
        Err(e) => internal_error("request failed", e),
    }
}

/// `DELETE /api/users/{id}/friend` — remove a friend and sync Bancho.
pub async fn remove_friend(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    if id <= 1 || id == me.id {
        return json_error(StatusCode::BAD_REQUEST, "invalid friend target");
    }
    match state.db.remove_friend(me.id, id).await {
        Ok(()) => {
            sync_bancho_friends(&state, me.id).await;
            Json(serde_json::json!({ "ok": true, "friend": false, "mutual": false }))
                .into_response()
        }
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub email: String,
    pub password: String,
    #[serde(default = "default_country")]
    pub country: String,
    #[serde(default)]
    pub invite_code: Option<String>,
}

fn default_country() -> String {
    "TH".to_string()
}

/// `POST /api/auth/register`
pub async fn register(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }

    if !state.config.registration_enabled {
        return json_error(StatusCode::FORBIDDEN, "registration is currently disabled");
    }

    if !(2..=15).contains(&req.username.trim().chars().count()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "username must be between 2 and 15 characters",
        );
    }
    if !osu_aio_core::db::is_valid_email(req.email.trim()) {
        return json_error(StatusCode::BAD_REQUEST, "invalid email address");
    }
    if !(8..=128).contains(&req.password.chars().count()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "password must be between 8 and 128 characters",
        );
    }

    let invite_code = if state.config.require_invite {
        let Some(code) = req
            .invite_code
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        else {
            return json_error(StatusCode::BAD_REQUEST, "invite code required");
        };
        match state.db.has_valid_invite(code).await {
            Ok(true) => Some(code.to_string()),
            Ok(false) => return json_error(StatusCode::BAD_REQUEST, "invalid invite code"),
            Err(e) => return internal_error("invite check failed", e),
        }
    } else {
        None
    };
    let password_hash = match hash_password_blocking(&state, req.password.clone()).await {
        Ok(hash) => hash,
        Err(e) => return internal_error("register hash failed", e),
    };
    match state
        .db
        .create_user_with_hash_and_invite(
            &req.username,
            &req.email,
            &password_hash,
            req.password.chars().count(),
            &req.country,
            state.config.auto_owner_first_user,
            invite_code.as_deref(),
        )
        .await
    {
        Ok(user) => {
            let token = state.create_web_session(user.id).await;
            (
                StatusCode::CREATED,
                Json(serde_json::json!({
                    "token": token,
                    "user": serialize_private_user(&user),
                    "message": "Account created! You can now log in with osu!stable."
                })),
            )
                .into_response()
        }
        Err(CoreError::UserAlreadyExists) => {
            json_error(StatusCode::CONFLICT, "username or email already exists")
        }
        Err(CoreError::Validation(msg)) => json_error(StatusCode::BAD_REQUEST, msg),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

/// `POST /api/auth/login`
pub async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }

    match state.authenticate_web(&req.username, &req.password).await {
        Ok(user) => {
            let token = state.create_web_session(user.id).await;
            let stats = state.db.get_user_stats(user.id, 0).await.ok().flatten();
            Json(serde_json::json!({
                "token": token,
                "user": serialize_private_user(&user),
                "stats": stats,
            }))
            .into_response()
        }
        Err(CoreError::InvalidCredentials) => {
            json_error(StatusCode::UNAUTHORIZED, "invalid username or password")
        }
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/auth/me`
pub async fn auth_me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_auth_user(&state, &headers).await {
        Ok(user) => {
            Json(serde_json::json!({ "user": serialize_private_user(&user) })).into_response()
        }
        Err(err_res) => err_res,
    }
}

/// `POST /api/auth/logout`
pub async fn auth_logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = extract_bearer_token(&headers) {
        state.revoke_web_session(token).await;
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(Debug, Deserialize)]
pub struct BeatmapSyncQuery {
    pub md5: Option<String>,
}

/// `GET /api/beatmaps`
pub async fn list_beatmaps(State(state): State<AppState>) -> Response {
    match state.db.list_beatmaps(100).await {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct BeatmapSearchQuery {
    pub q: Option<String>,
    pub mode: Option<i64>,
    pub status: Option<i64>,
    pub min_stars: Option<f64>,
    pub max_stars: Option<f64>,
    pub sort: Option<String>,
    pub has_scores: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// `GET /api/beatmaps/search`
///
/// Public beatmap browser over locally cached metadata only; this handler
/// never queries a mirror. Response items contain public map fields plus
/// `score_count` (scores stored on this server, excluding BanchoBot).
pub async fn search_beatmaps(
    State(state): State<AppState>,
    Query(q): Query<BeatmapSearchQuery>,
) -> Response {
    if let Some(mode) = q.mode {
        if !(0..=3).contains(&mode) {
            return json_error(StatusCode::BAD_REQUEST, "invalid mode (expected 0..=3)");
        }
    }
    if let Some(status) = q.status {
        if !matches!(status, 0 | 2 | 3 | 4 | 5) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid status (allowed: 0=Pending, 2=Ranked, 3=Approved, 4=Qualified, 5=Loved)",
            );
        }
    }
    for stars in [q.min_stars, q.max_stars].into_iter().flatten() {
        if !stars.is_finite() || stars < 0.0 {
            return json_error(
                StatusCode::BAD_REQUEST,
                "min_stars/max_stars must be finite and >= 0",
            );
        }
    }
    if let (Some(min), Some(max)) = (q.min_stars, q.max_stars) {
        if min > max {
            return json_error(
                StatusCode::BAD_REQUEST,
                "min_stars must not exceed max_stars",
            );
        }
    }
    let sort = q
        .sort
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(ref sort_key) = sort {
        if !matches!(
            sort_key.as_str(),
            "default" | "stars_desc" | "stars_asc" | "bpm_desc" | "title_asc"
        ) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid sort (allowed: default, stars_desc, stars_asc, bpm_desc, title_asc)",
            );
        }
    }
    let limit = q.limit.unwrap_or(24).clamp(1, 50);
    let offset = q.offset.unwrap_or(0).max(0);
    match state
        .db
        .search_beatmaps(
            q.q.as_deref(),
            q.mode,
            q.status,
            q.min_stars,
            q.max_stars,
            sort.as_deref(),
            parse_rx_flag(q.has_scores.as_deref()),
            limit,
            offset,
        )
        .await
    {
        Ok((items, total)) => Json(serde_json::json!({
            "items": items,
            "total": total,
            "limit": limit,
            "offset": offset,
        }))
        .into_response(),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Beatmap search unavailable",
        ),
    }
}

/// `POST /api/beatmaps/sync` (Admin/Owner required; optionally `?md5=...`)
pub async fn sync_beatmaps(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<BeatmapSyncQuery>,
) -> Response {
    if let Err(err_res) = require_staff(&state, &headers, false).await {
        return err_res;
    }

    if let Some(md5) = q.md5.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !is_valid_md5(md5) {
            return json_error(StatusCode::BAD_REQUEST, "invalid beatmap md5 format");
        }
        return match crate::beatmap_cache::fetch_and_store_beatmap_by_md5(&state, md5).await {
            Some((bm, _)) => {
                Json(serde_json::json!({ "synced": 1, "beatmap": bm })).into_response()
            }
            None => json_error(StatusCode::NOT_FOUND, "beatmap not found on Bancho mirror"),
        };
    }

    let existing = match state.db.list_beatmaps(500).await {
        Ok(rows) => rows,
        Err(e) => return internal_error("request failed", e),
    };

    let mut synced = 0usize;
    for bm in existing {
        if crate::beatmap_cache::fetch_and_store_beatmap_by_md5(&state, &bm.md5)
            .await
            .is_some()
        {
            synced += 1;
        }
    }

    Json(serde_json::json!({ "synced": synced })).into_response()
}

/// `GET /api/admin/users` (Admin/Owner only)
pub async fn admin_list_users(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(err_res) = require_staff(&state, &headers, false).await {
        return err_res;
    }

    match state.db.list_users(500).await {
        Ok(users) => {
            let list: Vec<serde_json::Value> = users.iter().map(serialize_private_user).collect();
            Json(list).into_response()
        }
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateRoleRequest {
    pub role: String,
}

/// `PATCH /api/admin/users/{id}/role` (Owner only)
pub async fn admin_update_user_role(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<UpdateRoleRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, true).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };

    let Some(new_privs) = privileges_for_role(&req.role) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid role (expected: owner, admin, mod, bat, supporter, player)",
        );
    };

    match state
        .db
        .update_user_role_atomic(actor.id, id, new_privs)
        .await
    {
        Ok(Some(updated)) => {
            if let Some(token) = state
                .user_tokens
                .get(&(id as i32))
                .map(|t| t.value().clone())
            {
                if let Some(mut session) = state.sessions.get_mut(&token) {
                    session.privileges = new_privs as i32;
                }
            }
            Json(serde_json::json!({ "user": serialize_private_user(&updated) })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(CoreError::Validation(msg)) => json_error(StatusCode::BAD_REQUEST, msg),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateBeatmapStatusRequest {
    pub status: i64,
}

/// `PATCH /api/admin/beatmaps/{md5}/status` (Admin/Owner only)
pub async fn admin_update_beatmap_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(md5): Path<String>,
    Json(req): Json<UpdateBeatmapStatusRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };

    if !is_valid_md5(&md5) {
        return json_error(StatusCode::BAD_REQUEST, "invalid beatmap md5 format");
    }

    if !matches!(req.status, 0 | 2 | 3 | 4 | 5) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid status (allowed: 0=Pending, 2=Ranked, 3=Approved, 4=Qualified, 5=Loved)",
        );
    }

    match state
        .db
        .update_beatmap_status_with_audit(&md5, req.status, Some(actor.id))
        .await
    {
        Ok(Some(bm)) => {
            if matches!(req.status, 2 | 3) {
                spawn_pp_recalc(state.clone(), md5.clone());
            }
            Json(serde_json::json!({ "beatmap": bm })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "beatmap not found"),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: Option<String>,
    limit: Option<i64>,
}

pub async fn search_players(
    State(state): State<AppState>,
    Query(q): Query<SearchQuery>,
) -> Response {
    let Ok(players) = state
        .db
        .search_players(q.q.as_deref().unwrap_or_default(), q.limit.unwrap_or(10))
        .await
    else {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Player search unavailable",
        );
    };
    Json(
        players
            .into_iter()
            .map(|p| {
                serde_json::json!({
                    "id":p.id,"username":p.username,"country":p.country,
                    "role":role_from_privileges(p.privileges),"pp":p.pp,
                    "global_rank":p.global_rank,"ranking_eligible":p.global_rank.is_some()
                })
            })
            .collect::<Vec<_>>(),
    )
    .into_response()
}

pub async fn beatmap_board(
    State(state): State<AppState>,
    Path(md5): Path<String>,
    Query(q): Query<LeaderboardQuery>,
) -> Response {
    let missing = || json_error(StatusCode::NOT_FOUND, "Beatmap not found");
    if md5.len() != 32
        || !md5
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return missing();
    }
    let map = match state.db.get_beatmap_by_md5(&md5).await {
        Ok(Some(m)) => m,
        Ok(None) => return missing(),
        Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Map unavailable"),
    };
    let mode = q.mode.unwrap_or(0);
    let rx = parse_rx_flag(q.rx.as_deref());
    if !(0..=3).contains(&mode) || (rx && mode != 0) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid ruleset");
    }
    let Ok(rows) = state
        .db
        .get_beatmap_standings(
            &md5,
            mode,
            rx,
            None,
            None,
            q.limit.unwrap_or(50).clamp(1, 100),
            &osu_aio_core::StandingsScope::Global,
        )
        .await
    else {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Leaderboard unavailable");
    };
    // Map-local PBs on Qualified/Loved maps do not contribute to global rank.
    let scores = rows
        .into_iter()
        .map(|s| {
            serde_json::json!({
                "rank": s.map_rank,
                "score_id": s.id,
                "user_id": s.user_id,
                "username": s.username,
                "country": s.country,
                "score": s.score,
                "max_combo": s.max_combo,
                "count_300": s.count_300,
                "count_100": s.count_100,
                "count_50": s.count_50,
                "count_miss": s.count_miss,
                "accuracy": s.accuracy,
                "mods": s.mods,
                "pp": s.pp,
                "grade": s.grade,
                "verification_status": s.verification_status,
                "created_at": s.created_at,
                "ranking_eligible": matches!(map.status, 2 | 3),
                "has_replay": replay_file_exists(&state.config.data_dir, s.id),
            })
        })
        .collect::<Vec<_>>();
    // Difficulty switcher data: cached difficulties of the same set only.
    // Like the rest of this public endpoint, this never queries a mirror.
    let difficulties = state
        .db
        .get_beatmap_difficulties(map.set_id)
        .await
        .unwrap_or_default();
    let pending_rank_request = state
        .db
        .has_pending_rank_request(&md5)
        .await
        .unwrap_or(false);
    Json(serde_json::json!({
        "beatmap": map, "mode": mode, "rx": rx, "scores": scores,
        "difficulties": difficulties, "pending_rank_request": pending_rank_request
    }))
    .into_response()
}

pub const AVATAR_LIMIT: usize = 2 * 1024 * 1024;
pub const BANNER_LIMIT: usize = 4 * 1024 * 1024;

/// Reads an uploaded image from a multipart field or a raw body, enforcing
/// `limit` bytes either way.
async fn image_bytes(
    req: axum::extract::Request,
    field_name: &'static str,
    limit: usize,
    too_large_msg: &'static str,
) -> Result<axum::body::Bytes, Response> {
    use axum::extract::{FromRequest, Multipart};
    let too_large = || json_error(StatusCode::PAYLOAD_TOO_LARGE, too_large_msg);
    if req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("multipart/form-data"))
    {
        let mut form = Multipart::from_request(req, &())
            .await
            .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Invalid multipart form"))?;
        let invalid = |e: axum::extract::multipart::MultipartError| {
            json_error(e.status(), "Invalid or oversized multipart form")
        };
        let mut image = None;
        while let Some(field) = form.next_field().await.map_err(invalid)? {
            if field.name() == Some(field_name) {
                let bytes = field.bytes().await.map_err(invalid)?;
                if bytes.len() > limit {
                    return Err(too_large());
                }
                image = Some(bytes);
            }
        }
        image.ok_or_else(|| {
            json_error(
                StatusCode::BAD_REQUEST,
                format!("Missing {field_name} field"),
            )
        })
    } else {
        axum::body::to_bytes(req.into_body(), limit)
            .await
            .map_err(|_| too_large())
    }
}

/// Shared avatar/banner upload: magic-byte check (PNG/JPEG/WebP only),
/// bounded decode in `spawn_blocking`, center-crop + resize to
/// `width`x`height`, encode as PNG, and store atomically (`.tmp` + rename)
/// at an extensionless per-user path. The original upload is never stored.
#[allow(clippy::too_many_arguments)]
async fn upload_profile_image(
    state: AppState,
    req: axum::extract::Request,
    field_name: &'static str,
    limit: usize,
    too_large_msg: &'static str,
    width: u32,
    height: u32,
    path_for: fn(&AppState, i64) -> PathBuf,
    url_prefix: &'static str,
    url_key: &'static str,
    save_error_msg: &'static str,
) -> Response {
    let user = match require_auth_user(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let data = match image_bytes(req, field_name, limit, too_large_msg).await {
        Ok(data) => data,
        Err(r) => return r,
    };
    let invalid = || {
        json_error(
            StatusCode::BAD_REQUEST,
            "Expected a valid PNG, JPEG or WebP image",
        )
    };
    let Some(fmt) = crate::assets::avatar_format(&data) else {
        return invalid();
    };
    let decoded = tokio::task::spawn_blocking(move || {
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&data), fmt);
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 * 1024 * 1024);
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        reader.limits(limits);
        let image = reader.decode().ok()?;
        let resized = image.resize_to_fill(width, height, image::imageops::FilterType::Lanczos3);
        let mut png = std::io::Cursor::new(Vec::new());
        resized.write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(png.into_inner())
    })
    .await;
    let Ok(Some(data)) = decoded else {
        return invalid();
    };
    // A single extensionless file per player makes format changes atomic too.
    let path = path_for(&state, user.id);
    let version = uuid::Uuid::new_v4();
    let tmp = path.with_extension(format!("{version}.tmp"));
    let save = async {
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        tokio::fs::write(&tmp, data).await?;
        tokio::fs::rename(&tmp, &path).await
    }
    .await;
    if save.is_err() {
        let _ = tokio::fs::remove_file(tmp).await;
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, save_error_msg);
    }
    Json(serde_json::json!({"ok":true,url_key:format!("{url_prefix}/{}?v={version}",user.id)}))
        .into_response()
}

async fn reset_profile_image(
    state: AppState,
    headers: HeaderMap,
    path_for: fn(&AppState, i64) -> PathBuf,
    error_msg: &'static str,
) -> Response {
    let user = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(e) = tokio::fs::remove_file(path_for(&state, user.id)).await {
        if e.kind() != std::io::ErrorKind::NotFound {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, error_msg);
        }
    }
    Json(serde_json::json!({"ok":true})).into_response()
}

/// Avatars are normalized to a center-cropped 256x256 PNG, supported by both
/// the web UI and the osu!stable client, keeping PNG/WebP transparency.
pub async fn upload_avatar(State(state): State<AppState>, req: axum::extract::Request) -> Response {
    upload_profile_image(
        state,
        req,
        "avatar",
        AVATAR_LIMIT,
        "Avatar exceeds 2 MiB",
        256,
        256,
        crate::assets::avatar_path,
        "/a",
        "avatar_url",
        "Could not save avatar",
    )
    .await
}

pub async fn reset_avatar(State(state): State<AppState>, headers: HeaderMap) -> Response {
    reset_profile_image(
        state,
        headers,
        crate::assets::avatar_path,
        "Could not reset avatar",
    )
    .await
}

/// Profile banners are normalized to a center-cropped 1200x320 PNG.
pub async fn upload_banner(State(state): State<AppState>, req: axum::extract::Request) -> Response {
    upload_profile_image(
        state,
        req,
        "banner",
        BANNER_LIMIT,
        "Banner exceeds 4 MiB",
        1200,
        320,
        crate::assets::banner_path,
        "/b",
        "banner_url",
        "Could not save banner",
    )
    .await
}

pub async fn reset_banner(State(state): State<AppState>, headers: HeaderMap) -> Response {
    reset_profile_image(
        state,
        headers,
        crate::assets::banner_path,
        "Could not reset banner",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cidr_trusted_proxy_entries() {
        let m = |ip: &str, e: &str| ip_matches_entry(ip.parse().unwrap(), e);
        assert!(m("172.17.0.1", "172.16.0.0/12"));
        assert!(m("172.31.255.254", "172.16.0.0/12"));
        assert!(!m("172.32.0.1", "172.16.0.0/12"));
        assert!(m("fd12::1", "fd00::/8"));
        assert!(m("8.8.8.8", "0.0.0.0/0"));
        assert!(m("10.0.0.1", "10.0.0.1/32"));
        assert!(!m("10.0.0.2", "10.0.0.1/32"));
        assert!(!m("10.0.0.1", "10.0.0.0/99"));
        assert!(!m("10.0.0.1", "bad/24"));
        assert!(m("10.0.0.1", "10.0.0.1"));
    }
    #[test]
    fn trusted_proxy_controls_cf_ip_trust() {
        let trusted = vec!["127.0.0.1".to_string(), "::1".to_string()];
        let mut headers = HeaderMap::new();
        headers.insert("cf-connecting-ip", "203.0.113.42".parse().unwrap());
        headers.insert("x-forwarded-for", "198.51.100.7".parse().unwrap());

        // Behind local cloudflared tunnel -> trusts CF-Connecting-IP
        let via_tunnel = extract_client_ip("127.0.0.1".parse().unwrap(), &headers, &trusted);
        assert_eq!(via_tunnel, "203.0.113.42");

        // Untrusted direct peer trying to spoof CF-Connecting-IP -> ignored, uses peer IP
        let direct_spoof = extract_client_ip("192.0.2.99".parse().unwrap(), &headers, &trusted);
        assert_eq!(direct_spoof, "192.0.2.99");
    }
}

// ---------------------------------------------------------------------------
// Clans
// ---------------------------------------------------------------------------

fn serialize_clan(c: &osu_aio_core::ClanSummary) -> serde_json::Value {
    serde_json::json!({
        "id": c.id,
        "name": c.name,
        "tag": c.tag,
        "description": c.description,
        "owner_id": c.owner_id,
        "owner_username": c.owner_username,
        "member_count": c.member_count,
        "total_pp": c.total_pp,
        "created_at": c.created_at,
    })
}

/// `GET /api/clans` — public clan leaderboard.
pub async fn list_clans(State(state): State<AppState>) -> Response {
    match state.db.list_clans().await {
        Ok(rows) => Json(rows.iter().map(serialize_clan).collect::<Vec<_>>()).into_response(),
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/clans/{id}` — public clan detail + members (never email).
pub async fn get_clan(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let clan = match state.db.get_clan(id).await {
        Ok(Some(c)) => c,
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "clan not found"),
        Err(e) => return internal_error("request failed", e),
    };
    let members: Vec<serde_json::Value> = state
        .db
        .list_clan_members(id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            serde_json::json!({
                "user_id": m.user_id,
                "username": m.username,
                "country": m.country,
                "role": role_from_privileges(m.privileges),
                "clan_role": m.clan_role,
                "pp": m.pp,
                "online": state.user_tokens.contains_key(&(m.user_id as i32)),
                "joined_at": m.joined_at,
            })
        })
        .collect();
    let mut body = serialize_clan(&clan);
    body["members"] = serde_json::json!(members);
    Json(body).into_response()
}

#[derive(Debug, Deserialize)]
pub struct CreateClanRequest {
    pub name: String,
    pub tag: String,
    pub description: Option<String>,
}

/// `POST /api/clans` — create a clan (creator becomes owner).
pub async fn create_clan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateClanRequest>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    let name = req.name.trim().to_string();
    let tag = req.tag.trim().to_string();
    let description = req.description.unwrap_or_default().trim().to_string();
    if !(3..=24).contains(&name.chars().count()) || name.chars().any(|c| c.is_control()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "clan name must be 3-24 characters without control characters",
        );
    }
    if !(2..=6).contains(&tag.len()) || !tag.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "clan tag must be 2-6 ASCII letters or digits",
        );
    }
    if description.chars().count() > 200 || description.chars().any(|c| c.is_control() && c != '\n')
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "clan description must be at most 200 characters",
        );
    }
    match state.db.create_clan(me.id, &name, &tag, &description).await {
        Ok(clan) => (StatusCode::CREATED, Json(serialize_clan(&clan))).into_response(),
        Err(CoreError::Validation(msg)) if msg == "conflict" => json_error(
            StatusCode::CONFLICT,
            "clan name/tag already taken or you already belong to a clan",
        ),
        Err(e) => internal_error("request failed", e),
    }
}

/// `POST /api/clans/{id}/join`
pub async fn join_clan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    match state.db.join_clan(me.id, id).await {
        Ok(true) => Json(serde_json::json!({ "ok": true, "clan_id": id })).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "clan not found"),
        Err(CoreError::Validation(msg)) if msg == "conflict" => {
            json_error(StatusCode::CONFLICT, "you already belong to a clan")
        }
        Err(e) => internal_error("request failed", e),
    }
}

/// `POST /api/clans/leave`
pub async fn leave_clan(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    match state.db.leave_clan(me.id).await {
        Ok(Some(clan_id)) => {
            Json(serde_json::json!({ "ok": true, "clan_id": clan_id })).into_response()
        }
        Ok(None) => json_error(StatusCode::BAD_REQUEST, "you do not belong to a clan"),
        Err(e) => internal_error("request failed", e),
    }
}

/// `DELETE /api/clans/{id}` — owner only.
pub async fn delete_clan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    match state.db.delete_clan(me.id, id).await {
        Ok(true) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "clan not found"),
        Err(CoreError::Validation(msg)) if msg == "forbidden" => json_error(
            StatusCode::FORBIDDEN,
            "only the clan owner can disband the clan",
        ),
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/multiplayer` — live multiplayer rooms (public; the room
/// password is never returned, only `has_password`).
pub async fn list_multiplayer_rooms(State(state): State<AppState>) -> Response {
    let identity: std::collections::HashMap<i32, (String, String)> = state
        .sessions
        .iter()
        .map(|s| (s.user_id, (s.username.clone(), s.country.clone())))
        .collect();
    let rooms: Vec<serde_json::Value> = state
        .mp_list()
        .into_iter()
        .map(|data| {
            let slots: Vec<serde_json::Value> = (0..16)
                .map(|slot| {
                    let status = data.slots_status[slot];
                    let user_id = data.slots_user_id[slot];
                    let has_user = status & bancho_protocol::SLOT_HAS_USER_MASK != 0 && user_id > 0;
                    let (username, country) = if has_user {
                        identity
                            .get(&user_id)
                            .cloned()
                            .unwrap_or_else(|| (String::new(), "XX".to_string()))
                    } else {
                        (String::new(), "XX".to_string())
                    };
                    serde_json::json!({
                        "slot": slot,
                        "status": status,
                        "team": data.slots_team[slot],
                        "user_id": if has_user { Some(user_id) } else { None },
                        "username": if has_user { Some(username) } else { None },
                        "country": if has_user { Some(country) } else { None },
                        "mods": data.slot_mods[slot],
                    })
                })
                .collect();
            let player_count = crate::multiplayer::members_of(&data).len();
            let open_slots = data
                .slots_status
                .iter()
                .filter(|&&s| s == bancho_protocol::SLOT_OPEN)
                .count();
            serde_json::json!({
                "id": data.match_id,
                "name": data.name,
                "in_progress": data.in_progress,
                "has_password": !data.password.is_empty(),
                "mode": data.mode,
                "mods": data.mods,
                "win_condition": data.win_condition,
                "team_type": data.team_type,
                "freemods": data.freemods,
                "beatmap_id": data.beatmap_id,
                "beatmap_name": data.beatmap_name,
                "beatmap_md5": data.beatmap_md5,
                "host_id": data.host_id,
                "host_username": identity.get(&data.host_id).map(|(u, _)| u.clone()),
                "player_count": player_count,
                "open_slots": open_slots,
                "slots": slots,
            })
        })
        .collect();
    Json(rooms).into_response()
}

// ---- Match history (public, never email / room password) ----

#[derive(Debug, Deserialize)]
pub struct MatchesQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// `GET /api/matches?limit=20&offset=0`
pub async fn list_matches(
    State(state): State<AppState>,
    Query(q): Query<MatchesQuery>,
) -> Response {
    match state
        .db
        .list_match_history(q.limit.unwrap_or(20), q.offset.unwrap_or(0))
        .await
    {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/matches/{id}` — match + games + per-game scores.
pub async fn get_match(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    match state.db.get_match_history(id).await {
        Ok(Some((entry, games, scores))) => {
            let games_json: Vec<serde_json::Value> = games
                .iter()
                .map(|game| {
                    let game_scores: Vec<serde_json::Value> = scores
                        .iter()
                        .filter(|s| s.game_id == game.id)
                        .map(|s| {
                            serde_json::json!({
                                "user_id": s.user_id,
                                "username": s.username,
                                "country": s.country,
                                "slot": s.slot,
                                "team": s.team,
                                "mods": s.mods,
                                "score": s.score,
                                "max_combo": s.max_combo,
                                "count_300": s.count_300,
                                "count_100": s.count_100,
                                "count_50": s.count_50,
                                "count_miss": s.count_miss,
                                "passed": s.passed != 0,
                            })
                        })
                        .collect();
                    serde_json::json!({
                        "id": game.id,
                        "beatmap_id": game.beatmap_id,
                        "beatmap_md5": game.beatmap_md5,
                        "beatmap_name": game.beatmap_name,
                        "mode": game.mode,
                        "mods": game.mods,
                        "freemods": game.freemods != 0,
                        "played_at": game.played_at,
                        "scores": game_scores,
                    })
                })
                .collect();
            Json(serde_json::json!({
                "id": entry.id,
                "name": entry.name,
                "mode": entry.mode,
                "team_type": entry.team_type,
                "win_condition": entry.win_condition,
                "game_count": entry.game_count,
                "started_at": entry.started_at,
                "ended_at": entry.ended_at,
                "games": games_json,
            }))
            .into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "match not found"),
        Err(e) => internal_error("request failed", e),
    }
}

// ---- Admin restrict / audit ----

#[derive(Debug, Deserialize)]
pub struct RestrictRequest {
    pub restricted: bool,
    pub reason: Option<String>,
}

/// `PATCH /api/admin/users/{id}/restrict` (Admin/Owner only)
pub async fn admin_restrict_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<RestrictRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    // Permission/target checks + update + audit row are one transaction.
    match state
        .db
        .set_user_restricted_atomic(
            actor.id,
            id,
            req.restricted,
            req.reason.as_deref().unwrap_or(""),
        )
        .await
    {
        Ok(Some(updated)) => {
            if req.restricted {
                // Leave multiplayer/spectator and notify if online.
                state.mp_leave(id as i32);
                state.stop_spectating(id as i32);
                if let Some(token) = state
                    .user_tokens
                    .get(&(id as i32))
                    .map(|t| t.value().clone())
                {
                    if let Some(mut session) = state.sessions.get_mut(&token) {
                        session.restricted = true;
                        let mut w = bancho_protocol::PacketWriter::new();
                        w.write_notification(
                            "Your account has been restricted. Public chat and multiplayer are disabled.",
                        );
                        session.enqueue(&w.finish());
                    }
                }
            } else if let Some(token) = state
                .user_tokens
                .get(&(id as i32))
                .map(|t| t.value().clone())
            {
                if let Some(mut session) = state.sessions.get_mut(&token) {
                    session.restricted = false;
                }
            }
            Json(serde_json::json!({ "user": serialize_private_user(&updated) })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(CoreError::Validation(msg)) => json_error(
            if msg.contains("owner") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            },
            msg,
        ),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    pub limit: Option<i64>,
}

/// `GET /api/admin/audit?limit=50` (Admin/Owner only)
pub async fn admin_audit_log(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AuditQuery>,
) -> Response {
    if let Err(err_res) = require_staff(&state, &headers, false).await {
        return err_res;
    }
    match state.db.list_audit_logs(q.limit.unwrap_or(50)).await {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => internal_error("request failed", e),
    }
}

/// Background PP recalculation after a beatmap becomes Ranked/Approved.
/// Never blocks the admin response; CPU work is semaphore-gated.
pub(crate) fn spawn_pp_recalc(state: AppState, beatmap_md5: String) {
    // Dedupe concurrent recalcs of the same map.
    if !state.pp_recalc_inflight.insert(beatmap_md5.clone()) {
        return;
    }
    tokio::spawn(async move {
        let result = pp_recalc_inner(&state, &beatmap_md5).await;
        state.pp_recalc_inflight.remove(&beatmap_md5);
        if let Err(message) = result {
            tracing::warn!(beatmap_md5 = %beatmap_md5, "pp recalc skipped: {message}");
        }
    });
}

async fn pp_recalc_inner(state: &AppState, beatmap_md5: &str) -> Result<(), String> {
    let bm = state
        .db
        .get_beatmap_by_md5(beatmap_md5)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("beatmap not cached")?;
    let ensured = crate::beatmap_cache::ensure_beatmap(state, beatmap_md5).await;
    let path = match ensured {
        Some((_, Some(path))) => path,
        _ => crate::beatmap_cache::cached_osu_path(&state.config.data_dir, bm.id),
    };
    if !path.exists() {
        return Err("beatmap file missing".to_string());
    }
    let scores = state
        .db
        .scores_for_pp_recalc(beatmap_md5)
        .await
        .map_err(|e| e.to_string())?;
    // Compute everything first (no DB transaction held); any failure aborts
    // the whole recalculation so no half-updated PP is written.
    let mut updates = Vec::with_capacity(scores.len());
    for (score_id, _user_id, _mode, mods, max_combo, accuracy, count_miss) in scores {
        let _cpu = state.cpu_semaphore.clone().acquire_owned().await.ok();
        let calc_path = path.clone();
        let summary = tokio::task::spawn_blocking(move || {
            osu_aio_core::calculate_pp_from_file(
                &calc_path,
                mods as u32,
                max_combo as u32,
                accuracy,
                count_miss as u32,
            )
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        updates.push((score_id, summary.pp));
    }
    let applied = state
        .db
        .apply_pp_recalc(beatmap_md5, &updates)
        .await
        .map_err(|e| e.to_string())?;
    if !applied {
        return Err("beatmap status changed during recalc".to_string());
    }
    Ok(())
}

#[derive(serde::Deserialize)]
pub struct CreateInviteRequest {
    #[serde(default)]
    pub max_uses: Option<i64>,
    #[serde(default)]
    pub expires_in_hours: Option<i64>,
}

pub async fn admin_create_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateInviteRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let max_uses = req.max_uses.unwrap_or(1);
    let hours = req.expires_in_hours.unwrap_or(168);
    if !(1..=100).contains(&max_uses) || !(1..=720).contains(&hours) {
        return json_error(StatusCode::BAD_REQUEST, "invalid invite parameters");
    }
    let code = uuid::Uuid::new_v4().to_string();
    match state
        .db
        .create_invite(&code, actor.id, max_uses, hours)
        .await
    {
        Ok(expires_at) => {
            let _ = state
                .db
                .insert_audit_log(actor.id, "create_invite", "invite", &code, "")
                .await;
            Json(serde_json::json!({
                "code": code,
                "max_uses": max_uses,
                "expires_at": expires_at,
            }))
            .into_response()
        }
        Err(e) => internal_error("create invite failed", e),
    }
}

pub async fn admin_list_invites(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_staff(&state, &headers, false).await {
        return r;
    }
    match state.db.list_invites().await {
        Ok(rows) => Json(serde_json::json!({"invites": rows.iter().map(|r| serde_json::json!({"code":r.0,"max_uses":r.1,"uses":r.2,"expires_at":r.3,"revoked":r.4!=0,"created_at":r.5})).collect::<Vec<_>>()})).into_response(),
        Err(e) => internal_error("list invites failed", e),
    }
}

pub async fn admin_revoke_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.db.revoke_invite(&code).await {
        Ok(true) => {
            let _ = state
                .db
                .insert_audit_log(actor.id, "revoke_invite", "invite", &code, "")
                .await;
            Json(serde_json::json!({"ok":true})).into_response()
        }
        Ok(false) => json_error(StatusCode::NOT_FOUND, "invite not found"),
        Err(e) => internal_error("revoke invite failed", e),
    }
}

pub async fn admin_reset_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if id == 1 {
        return json_error(StatusCode::BAD_REQUEST, "cannot reset bot account");
    }
    let target = match state.db.get_user_by_id(id).await {
        Ok(Some(u)) => u,
        _ => return json_error(StatusCode::NOT_FOUND, "user not found"),
    };
    if !is_owner(actor.privileges) && is_admin_or_owner(target.privileges) {
        return json_error(StatusCode::FORBIDDEN, "admin cannot reset admin or owner");
    }
    let token_id = uuid::Uuid::new_v4().to_string();
    let secret = uuid::Uuid::new_v4().to_string();
    let hash = match hash_password_blocking(&state, secret.clone()).await {
        Ok(h) => h,
        Err(e) => return internal_error("reset token hash failed", e),
    };
    match state
        .db
        .create_reset_token(&token_id, &hash, id, actor.id)
        .await
    {
        Ok(expires_at) => {
            let _ = state
                .db
                .insert_audit_log(actor.id, "create_reset_token", "user", &id.to_string(), "")
                .await;
            Json(serde_json::json!({"token": format!("{token_id}.{secret}"), "expires_at": expires_at})).into_response()
        }
        Err(e) => internal_error("create reset token failed", e),
    }
}

#[derive(serde::Deserialize)]
pub struct ResetPasswordRequest {
    pub token: String,
    pub new_password: String,
}

pub async fn reset_password(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ResetPasswordRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }
    if !(8..=128).contains(&req.new_password.chars().count()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "new password must be between 8 and 128 characters",
        );
    }
    let Some((token_id, secret)) = req.token.trim().split_once('.') else {
        return json_error(StatusCode::BAD_REQUEST, "invalid reset token");
    };
    let row = match state.db.get_reset_token(token_id).await {
        Ok(Some(r)) => r,
        _ => return json_error(StatusCode::BAD_REQUEST, "invalid reset token"),
    };
    if row.3.is_some() {
        return json_error(StatusCode::BAD_REQUEST, "invalid reset token");
    }
    if !verify_password_blocking(&state, secret.to_string(), row.0.clone()).await {
        return json_error(StatusCode::BAD_REQUEST, "invalid reset token");
    }
    let hash = match hash_password_blocking(&state, req.new_password.clone()).await {
        Ok(h) => h,
        Err(e) => return internal_error("reset password hash failed", e),
    };
    match state
        .db
        .consume_reset_token_and_update_password(token_id, row.1, &hash)
        .await
    {
        Ok(true) => {
            state.revoke_user_web_sessions(row.1, None).await;
            state.disconnect_user(row.1 as i32);
            Json(serde_json::json!({"ok": true})).into_response()
        }
        Ok(false) => json_error(StatusCode::BAD_REQUEST, "invalid or expired reset token"),
        Err(e) => internal_error("reset password failed", e),
    }
}

#[derive(serde::Deserialize)]
pub struct SetAnnouncementRequest {
    pub message: Option<String>,
}

/// `PUT /api/admin/announcement` — sets or clears the live server announcement banner and broadcasts via Bancho.
pub async fn admin_set_announcement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SetAnnouncementRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let trimmed = req
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(msg) = trimmed {
        if msg.chars().count() > 300 || msg.chars().any(char::is_control) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "announcement must be at most 300 printable characters",
            );
        }
    }
    if let Err(e) = state.db.set_live_announcement(trimmed).await {
        return internal_error("failed to update announcement", e);
    }
    match trimmed {
        Some(msg) => {
            let _ = state
                .db
                .insert_audit_log(
                    actor.id,
                    "set_announcement",
                    "server",
                    "live_announcement",
                    msg,
                )
                .await;
            let mut nw = bancho_protocol::PacketWriter::new();
            nw.write_notification(&format!("[Announcement] {msg}"));
            state.broadcast_except(None, &nw.finish());
        }
        None => {
            let _ = state
                .db
                .insert_audit_log(
                    actor.id,
                    "clear_announcement",
                    "server",
                    "live_announcement",
                    "",
                )
                .await;
        }
    }
    Json(serde_json::json!({ "ok": true, "live_announcement": trimmed })).into_response()
}

#[derive(Debug, Deserialize)]
pub struct RankRequestBody {
    pub target_status: Option<i64>,
    pub note: Option<String>,
}
pub async fn create_rank_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(md5): Path<String>,
    Json(req): Json<RankRequestBody>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if me.restricted != 0 {
        return json_error(
            StatusCode::FORBIDDEN,
            "restricted users cannot request ranking",
        );
    }
    if !state.allow_rank_request(me.id) {
        return json_error(StatusCode::TOO_MANY_REQUESTS, "too many rank requests");
    }
    if !is_valid_md5(&md5) {
        return json_error(StatusCode::BAD_REQUEST, "invalid beatmap md5");
    }
    let bm = match state.db.get_beatmap_by_md5(&md5).await {
        Ok(Some(b)) => b,
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "beatmap not found"),
        Err(e) => return internal_error("request failed", e),
    };
    let target = req.target_status.unwrap_or(2);
    if !matches!(target, 2 | 5) {
        return json_error(StatusCode::BAD_REQUEST, "target_status must be 2 or 5");
    }
    let note = req.note.unwrap_or_default();
    let note = note.trim().to_string();
    if note.chars().count() > 140 || note.chars().any(char::is_control) {
        return json_error(StatusCode::BAD_REQUEST, "invalid note");
    }
    if (matches!(bm.status, 2 | 3) && target == 2) || bm.status == target {
        return json_error(StatusCode::BAD_REQUEST, "beatmap already has that status");
    }
    match state.db.create_rank_request(&md5,me.id,target,&note).await {
        Ok(id)=>(StatusCode::CREATED, Json(serde_json::json!({"id":id,"beatmap_md5":md5,"target_status":target,"note":note,"status":"pending"}))).into_response(),
        Err(e) if e.to_string().contains("UNIQUE")=>json_error(StatusCode::CONFLICT,"a rank request is already pending for this beatmap"),
        Err(e)=>internal_error("request failed",e),
    }
}
#[derive(Debug, Deserialize)]
pub struct QueueQuery {
    pub status: Option<String>,
    pub limit: Option<i64>,
}
pub async fn admin_list_rank_requests(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<QueueQuery>,
) -> Response {
    if let Err(r) = require_staff(&state, &headers, false).await {
        return r;
    }
    match state
        .db
        .list_rank_requests(q.status.as_deref() == Some("all"), q.limit.unwrap_or(50))
        .await
    {
        Ok(rows) => Json(serde_json::json!({"requests":rows})).into_response(),
        Err(e) => internal_error("request failed", e),
    }
}
#[derive(Debug, Deserialize)]
pub struct ResolveRankRequest {
    pub action: String,
    pub status: Option<i64>,
}
pub async fn admin_resolve_rank_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<ResolveRankRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let approve = match req.action.as_str() {
        "approve" => true,
        "reject" => false,
        _ => return json_error(StatusCode::BAD_REQUEST, "invalid action"),
    };
    if approve {
        if let Some(st) = req.status {
            if !matches!(st, 2 | 3 | 5) {
                return json_error(StatusCode::BAD_REQUEST, "invalid status");
            }
        }
    }
    match state
        .db
        .resolve_rank_request(id, actor.id, approve, req.status)
        .await
    {
        Ok(Some((md5, ns))) => {
            if approve && matches!(ns, 2 | 3) {
                spawn_pp_recalc(state.clone(), md5);
            }
            Json(serde_json::json!({"ok":true})).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "rank request not found"),
        Err(osu_aio_core::CoreError::Validation(m)) if m == "conflict" => {
            json_error(StatusCode::CONFLICT, "rank request already resolved")
        }
        Err(e) => internal_error("request failed", e),
    }
}
pub async fn admin_list_flags(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<QueueQuery>,
) -> Response {
    if let Err(r) = require_staff(&state, &headers, false).await {
        return r;
    }
    match state
        .db
        .list_score_flags(q.status.as_deref() == Some("all"), q.limit.unwrap_or(50))
        .await
    {
        Ok(mut rows) => {
            for f in &mut rows {
                f.has_replay = replay_file_exists(&state.config.data_dir, f.score_id);
            }
            Json(serde_json::json!({"flags":rows})).into_response()
        }
        Err(e) => internal_error("request failed", e),
    }
}
#[derive(Debug, Deserialize)]
pub struct ResolveFlag {
    pub action: String,
}
pub async fn admin_resolve_flag(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<ResolveFlag>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let restrict = match req.action.as_str() {
        "restrict" => true,
        "dismiss" => false,
        _ => return json_error(StatusCode::BAD_REQUEST, "invalid action"),
    };
    match state.db.resolve_score_flag(id, actor.id, restrict).await {
        Ok(Some(target)) => {
            if restrict {
                if let Some(token) = state
                    .user_tokens
                    .get(&(target as i32))
                    .map(|t| t.value().clone())
                {
                    if let Some(mut sess) = state.sessions.get_mut(&token) {
                        sess.restricted = true;
                        let mut w = bancho_protocol::PacketWriter::new();
                        w.write_notification("Your account has been restricted.");
                        sess.enqueue(&w.finish());
                    }
                }
                state.disconnect_user(target as i32);
            }
            Json(serde_json::json!({"ok":true})).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "flag not found"),
        Err(osu_aio_core::CoreError::Validation(m)) if m == "conflict" => {
            json_error(StatusCode::CONFLICT, "flag already resolved")
        }
        Err(osu_aio_core::CoreError::Validation(m)) => json_error(
            if m.contains("owner") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            },
            m,
        ),
        Err(e) => internal_error("request failed", e),
    }
}
