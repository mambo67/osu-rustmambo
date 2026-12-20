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
    json_error, parse_country_filter, parse_rx_flag, replay_file_exists, require_auth_user,
    require_staff, serialize_private_user, serialize_public_user, serialize_user_score,
    verify_password_blocking,
};

#[derive(Debug, Deserialize)]
pub struct RecentScoresQuery {
    pub limit: Option<i64>,
    pub rx: Option<String>,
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

#[derive(Debug, Deserialize)]
pub struct LeaderboardQuery {
    pub mode: Option<i64>,
    pub limit: Option<i64>,
    pub rx: Option<String>,
    pub country: Option<String>,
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
