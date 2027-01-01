mod admin;
pub(crate) use admin::pp_jobs::Tracker as PpTracker;
mod auth;
mod beatmaps;
mod community;
mod scores;
mod users;

pub(crate) use admin::spawn_pp_recalc;
pub use admin::*;
pub use auth::*;
pub use beatmaps::*;
pub use community::*;
pub use scores::*;
pub use users::*;

use std::net::IpAddr;

use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use osu_aio_core::auth::{hash_plaintext_password, verify_plaintext_password};
use osu_aio_core::{is_admin_or_owner, is_owner, role_from_privileges, UserRecord, UserScoreEntry};
use serde::Serialize;

use crate::state::AppState;

#[derive(Debug, Serialize)]
struct ApiError {
    error: String,
}

fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(ApiError { error: msg.into() })).into_response()
}

/// Ensures sensitive or replay responses are never stored in shared or public caches.
pub(crate) fn with_private_no_store(mut res: Response) -> Response {
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res
}

/// Returns `true` only when `user` is non-bot, NOT restricted, and holds the required staff privilege.
pub(crate) fn is_active_staff(user: &UserRecord, owner_only: bool) -> bool {
    if user.id == 1 || user.restricted != 0 {
        return false;
    }
    if owner_only {
        is_owner(user.privileges)
    } else {
        is_admin_or_owner(user.privileges)
    }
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
    let _auth = state.acquire_auth_permit().await;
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
    let _auth = state.acquire_auth_permit().await;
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

/// Minimal staff-list user projection (omits `email` and `bio`).
fn serialize_admin_user_summary(user: &UserRecord) -> serde_json::Value {
    serde_json::json!({
        "id": user.id,
        "username": user.username,
        "safe_name": user.safe_name,
        "privileges": user.privileges,
        "role": role_from_privileges(user.privileges),
        "country": user.country,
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
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            let mut leftmost_valid: Option<IpAddr> = None;
            for part in xff.rsplit(',') {
                let Ok(ip) = part.trim().parse::<IpAddr>() else {
                    continue;
                };
                leftmost_valid = Some(ip);
                if !is_trusted_proxy(ip, trusted_proxies) {
                    return ip.to_string();
                }
            }
            if let Some(ip) = leftmost_valid {
                return ip.to_string();
            }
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
    if user.restricted != 0 {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "restricted accounts cannot perform staff actions",
        ));
    }
    if !is_active_staff(&user, owner_only) {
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

fn serialize_user_score(s: &UserScoreEntry, has_replay: bool) -> serde_json::Value {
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
        "has_replay": has_replay,
        "created_at": s.created_at,
    })
}

fn parse_rx_flag(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some("1" | "true" | "TRUE"))
}

/// `GET /api/online`
pub async fn online_players(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.online_players())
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

    #[test]
    fn x_forwarded_for_uses_rightmost_untrusted_ip() {
        let trusted = vec!["127.0.0.1".to_string(), "10.0.0.0/8".to_string()];
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "1.2.3.4, 203.0.113.5".parse().unwrap());
        let ip = extract_client_ip("127.0.0.1".parse().unwrap(), &headers, &trusted);
        assert_eq!(ip, "203.0.113.5");

        headers.insert(
            "x-forwarded-for",
            "1.2.3.4, 203.0.113.5, 10.0.0.5".parse().unwrap(),
        );
        let ip = extract_client_ip("127.0.0.1".parse().unwrap(), &headers, &trusted);
        assert_eq!(ip, "203.0.113.5");
    }
}

// ---------------------------------------------------------------------------
// Clans
// ---------------------------------------------------------------------------
