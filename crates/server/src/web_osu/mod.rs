mod direct;
mod scores;
#[cfg(test)]
mod tests;

pub use direct::{beatmap_download, osu_direct_search, osu_direct_search_set};
pub use scores::{get_scores, submit_score};

use std::net::SocketAddr;
use std::path::PathBuf;

use axum::{
    extract::{ConnectInfo, Multipart, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use bancho_protocol::PacketWriter;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use osu_aio_core::{
    evaluate_replay_heuristics, format_mods, is_relax_mod, is_score_ranking_eligible,
    is_score_rx_ranking_eligible, is_valid_discord_webhook_url, rijndael256,
    simulate_replay_against_beatmap, verify_replay_payload, BeatmapScoreEntry, ExpectedReplayMeta,
    MedalScoreInput, NewScoreInput, ReplayError, ReplayVerificationTier, StandingsScope,
    UNRANKED_RX_MODS_MASK,
};
use serde::Deserialize;
use tracing::{info, warn};

use crate::beatmap_cache;
use crate::state::{AppState, BanchoAuthError};
fn auth_status(e: &BanchoAuthError) -> StatusCode {
    match e {
        BanchoAuthError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        BanchoAuthError::Busy => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::UNAUTHORIZED,
    }
}
fn client_ip(state: &AppState, peer: SocketAddr, headers: &HeaderMap) -> String {
    crate::api::extract_client_ip(peer.ip(), headers, &state.config.trusted_proxies)
}

#[derive(Debug, Deserialize)]
pub struct AuthQuery {
    pub u: Option<String>,
    pub h: Option<String>,
}

/// `/web/osu-getfriends.php` — returns newline-separated friend IDs.
pub async fn get_friends(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<AuthQuery>,
) -> impl IntoResponse {
    if let (Some(u), Some(h)) = (q.u.as_deref(), q.h.as_deref()) {
        match state
            .authenticate_bancho(&client_ip(&state, peer_addr, &headers), u, h)
            .await
        {
            Ok(user) => {
                let ids = state.db.list_friend_ids(user.id).await.unwrap_or_default();
                let body = ids
                    .iter()
                    .map(i32::to_string)
                    .collect::<Vec<_>>()
                    .join("\n");
                return (StatusCode::OK, body).into_response();
            }
            Err(e) => return (auth_status(&e), "").into_response(),
        }
    }
    (StatusCode::OK, "").into_response()
}

/// `/web/bancho_connect.php` — client pre-connect check.
pub async fn bancho_connect() -> impl IntoResponse {
    (StatusCode::OK, "th")
}

/// `/web/check-updates.php` — stub returning empty update list so client doesn't stall.
pub async fn check_updates() -> impl IntoResponse {
    (StatusCode::OK, "[]")
}

#[derive(Debug, Deserialize)]
pub struct ReplayQuery {
    pub u: Option<String>,
    pub h: Option<String>,
    pub c: Option<i64>,
}

use crate::replay_availability::MAX_REPLAY_BYTES;

/// `/web/osu-getreplay.php` — serves saved `.osr` replay frames for a verified database score ID.
pub async fn get_replay(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<ReplayQuery>,
) -> Response {
    let requester = if let (Some(u), Some(h)) = (q.u.as_deref(), q.h.as_deref()) {
        match state
            .authenticate_bancho(&client_ip(&state, peer_addr, &headers), u, h)
            .await
        {
            Ok(user) => user,
            Err(e) => return (auth_status(&e), "").into_response(),
        }
    } else {
        return (StatusCode::UNAUTHORIZED, "").into_response();
    };

    let Some(score_id) = q.c.filter(|&id| id > 0) else {
        return (StatusCode::BAD_REQUEST, "").into_response();
    };

    let meta = match state.db.get_score_for_replay_download(score_id).await {
        Ok(Some(m)) => m,
        Ok(None) => return (StatusCode::NOT_FOUND, "").into_response(),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    };
    if meta.user_restricted
        && requester.id != meta.user_id
        && !osu_aio_core::is_admin_or_owner(requester.privileges)
    {
        return (StatusCode::NOT_FOUND, "").into_response();
    }
    let expected_hash = meta.replay_hash;

    let replay_path = PathBuf::from(&state.config.data_dir)
        .join("replays")
        .join(format!("{score_id}.osr"));

    let Ok(meta) = tokio::fs::symlink_metadata(&replay_path).await else {
        return (StatusCode::NOT_FOUND, "").into_response();
    };
    if !meta.is_file() {
        return (StatusCode::NOT_FOUND, "").into_response();
    }
    if meta.len() > MAX_REPLAY_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, "").into_response();
    }

    match tokio::fs::read(&replay_path).await {
        Ok(bytes) => {
            if let Some(expected) = &expected_hash {
                if &osu_aio_core::auth::sha256_hex(&bytes) != expected {
                    return (StatusCode::NOT_FOUND, "").into_response();
                }
            }
            let mut res = (StatusCode::OK, bytes).into_response();
            res.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            res
        }
        Err(_) => (StatusCode::NOT_FOUND, "").into_response(),
    }
}
