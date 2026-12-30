#[allow(unused_imports)]
use std::net::{IpAddr, SocketAddr};
#[allow(unused_imports)]
use std::path::PathBuf;

#[allow(unused_imports)]
use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
#[allow(unused_imports)]
use osu_aio_core::auth::{hash_plaintext_password, verify_plaintext_password};
#[allow(unused_imports)]
use osu_aio_core::{
    encode_osr_file, is_admin_or_owner, is_owner, privileges_for_role, role_from_privileges,
    CoreError, UserRecord, UserScoreEntry,
};
#[allow(unused_imports)]
use serde::{Deserialize, Serialize};

use crate::state::AppState;

#[allow(unused_imports)]
use super::{
    extract_bearer_token, extract_client_ip, hash_password_blocking, internal_error, is_valid_md5,
    json_error, parse_country_filter, parse_rx_flag, require_auth_user, require_staff,
    serialize_private_user, serialize_public_user, serialize_user_score, verify_password_blocking,
};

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
        .is_some_and(|v| v.id == user.id || super::is_active_staff(v, false));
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
    let top = state
        .db
        .get_user_top_scores_for_ruleset(user.id, mode, rx, 10)
        .await
        .unwrap_or_default();
    let recent = state
        .db
        .get_user_recent_scores_for_ruleset(user.id, mode, rx, 10)
        .await
        .unwrap_or_default();
    let (first_place_count, first) = state
        .db
        .get_first_places(user.id, mode, rx, 10)
        .await
        .unwrap_or_default();
    let available = crate::replay_availability::check(
        &state.config.data_dir,
        top.iter()
            .chain(&recent)
            .chain(&first)
            .map(|s| (s.id, s.replay_hash.as_deref())),
    )
    .await;
    let render = |s: &UserScoreEntry| serialize_user_score(s, available.contains(&s.id));
    let top_scores: Vec<_> = top.iter().map(render).collect();
    let recent_scores: Vec<_> = recent.iter().map(render).collect();
    let first_places: Vec<_> = first.iter().map(render).collect();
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

pub async fn export_my_data(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let mut stats = Vec::new();
    let mut history = Vec::new();
    for mode in 0..4 {
        if let Ok(Some(st)) = state.db.get_user_stats(me.id, mode).await {
            stats.push(serde_json::json!({"mode":mode,"stats":st}));
        }
        if let Ok(h) = state.db.get_rank_history(me.id, mode, false).await {
            if !h.is_empty() {
                history.push(serde_json::json!({"mode": mode, "rx": false, "points": h}));
            }
        }
    }
    let rx = state.db.get_user_stats_rx(me.id).await.ok().flatten();
    if let Ok(rx_hist) = state.db.get_rank_history(me.id, 0, true).await {
        if !rx_hist.is_empty() {
            history.push(serde_json::json!({"mode": 0, "rx": true, "points": rx_hist}));
        }
    }
    let scores: Vec<serde_json::Value> = state
        .db
        .list_user_scores_for_export(me.id, 10_000)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|s| {
            let is_rx = s.mode == 0 && osu_aio_core::is_relax_mod(s.mods);
            serde_json::json!({"mode": s.mode, "rx": is_rx, "score": s})
        })
        .collect();
    let medals = state.db.list_user_medals(me.id).await.unwrap_or_default();
    let clan = state.db.get_user_clan(me.id).await.ok().flatten();
    let friends = state.db.list_friends(me.id).await.unwrap_or_default();
    let match_scores = state
        .db
        .list_user_match_scores(me.id, 10_000)
        .await
        .unwrap_or_default();
    let rank_requests = state
        .db
        .list_user_rank_requests_for_export(me.id, 1_000)
        .await
        .unwrap_or_default();
    let body = serde_json::json!({
        "profile": serialize_private_user(&me),
        "stats": stats,
        "rx_stats": rx,
        "scores": scores,
        "medals": medals,
        "clan": clan,
        "rank_history": history,
        "friends": friends,
        "match_scores": match_scores,
        "rank_requests": rank_requests,
    });
    let mut res = Json(body).into_response();
    if let Ok(cd) = HeaderValue::from_str(&format!(
        "attachment; filename=\"account-export-{}.json\"",
        me.id
    )) {
        res.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    }
    res
}
#[derive(Debug, Deserialize)]
pub struct DeleteAccountRequest {
    pub password: String,
    pub confirm_username: String,
}
pub async fn delete_my_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<DeleteAccountRequest>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if me.id == 1 || is_owner(me.privileges) || me.restricted != 0 {
        return json_error(StatusCode::FORBIDDEN, "account cannot be deleted");
    }
    if req.confirm_username != me.username {
        return json_error(StatusCode::BAD_REQUEST, "username confirmation mismatch");
    }
    if !verify_password_blocking(&state, req.password, me.password_hash.clone()).await {
        return json_error(StatusCode::FORBIDDEN, "invalid password");
    }
    let score_ids = match state.db.delete_user_account(me.id).await {
        Ok(v) => v,
        Err(e) => return internal_error("request failed", e),
    };
    state.invalidate_auth_cache(me.id);
    state.disconnect_user(me.id as i32);
    state.web_tokens.retain(|_, s| s.user_id != me.id);
    let base = PathBuf::from(&state.config.data_dir);
    for p in [
        base.join("avatars").join(format!("{}.png", me.id)),
        base.join("banners").join(format!("{}.png", me.id)),
    ] {
        let _ = tokio::fs::remove_file(p).await;
    }
    for id in score_ids {
        let _ = tokio::fs::remove_file(base.join("replays").join(format!("{id}.osr"))).await;
    }
    Json(serde_json::json!({"ok":true})).into_response()
}
