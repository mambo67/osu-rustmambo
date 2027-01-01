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
    LeaderboardQuery,
};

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
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };

    if let Some(md5) = q.md5.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !is_valid_md5(md5) {
            return json_error(StatusCode::BAD_REQUEST, "invalid beatmap md5 format");
        }
        return match crate::beatmap_cache::fetch_and_store_beatmap_by_md5(&state, md5).await {
            Some((bm, _)) => {
                if let Err(e) = state
                    .db
                    .insert_audit_log(actor.id, "sync_beatmaps", "beatmap", md5, "synced=1")
                    .await
                {
                    return internal_error("sync audit failed", e);
                }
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
    if let Err(e) = state
        .db
        .insert_audit_log(
            actor.id,
            "sync_beatmaps",
            "beatmap",
            "all",
            &format!("synced={synced}"),
        )
        .await
    {
        return internal_error("sync audit failed", e);
    }

    Json(serde_json::json!({ "synced": synced })).into_response()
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
    let available = crate::replay_availability::check(
        &state.config.data_dir,
        rows.iter().map(|s| (s.id, s.replay_hash.as_deref())),
    )
    .await;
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
                "has_replay": available.contains(&s.id),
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
