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
            let available = crate::replay_availability::check(
                &state.config.data_dir,
                rows.iter().map(|s| (s.id, s.replay_hash.as_deref())),
            )
            .await;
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
                        "has_replay": available.contains(&s.id),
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

/// `GET /api/replays/{score_id}` — serves a playable `.osr` file for any score with a saved replay.
pub async fn download_replay(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(score_id): Path<i64>,
) -> Response {
    if score_id <= 0 {
        return super::with_private_no_store(json_error(
            StatusCode::BAD_REQUEST,
            "invalid score id",
        ));
    }

    let meta = match state.db.get_score_for_replay_download(score_id).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return super::with_private_no_store(json_error(
                StatusCode::NOT_FOUND,
                "score not found",
            ))
        }
        Err(e) => return super::with_private_no_store(internal_error("request failed", e)),
    };
    if meta.user_restricted && require_staff(&state, &headers, false).await.is_err() {
        return super::with_private_no_store(json_error(StatusCode::NOT_FOUND, "replay not found"));
    }

    match crate::replay_availability::read_verified_replay(
        state.config.data_dir.clone(),
        score_id,
        meta.replay_hash.clone(),
    )
    .await
    {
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
            super::with_private_no_store(res)
        }
        Err(crate::replay_availability::ReplayReadError::TooLarge) => super::with_private_no_store(
            json_error(StatusCode::PAYLOAD_TOO_LARGE, "replay file too large"),
        ),
        Err(crate::replay_availability::ReplayReadError::HashMismatch) => {
            super::with_private_no_store(json_error(StatusCode::NOT_FOUND, "replay unavailable"))
        }
        Err(_) => super::with_private_no_store(json_error(
            StatusCode::NOT_FOUND,
            "replay file not available",
        )),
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
    let available = crate::replay_availability::check(
        &state.config.data_dir,
        [(detail.id, detail.replay_hash.as_deref())],
    )
    .await;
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
        "has_replay": available.contains(&detail.id),
        "created_at": detail.created_at,
    }))
    .into_response()
}

pub async fn replay_data(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(score_id): Path<i64>,
) -> Response {
    if score_id <= 0 {
        return super::with_private_no_store(json_error(
            StatusCode::BAD_REQUEST,
            "invalid score id",
        ));
    }
    let detail = match state.db.get_score_detail(score_id).await {
        Ok(Some(d)) => d,
        _ => {
            return super::with_private_no_store(json_error(
                StatusCode::NOT_FOUND,
                "score not found",
            ))
        }
    };
    let meta = match state.db.get_score_for_replay_download(score_id).await {
        Ok(Some(m)) => m,
        _ => {
            return super::with_private_no_store(json_error(
                StatusCode::NOT_FOUND,
                "replay not found",
            ))
        }
    };
    if meta.user_restricted && require_staff(&state, &headers, false).await.is_err() {
        return super::with_private_no_store(json_error(StatusCode::NOT_FOUND, "replay not found"));
    }
    let bytes = match crate::replay_availability::read_verified_replay(
        state.config.data_dir.clone(),
        score_id,
        meta.replay_hash.clone(),
    )
    .await
    {
        Ok(b) => b,
        Err(crate::replay_availability::ReplayReadError::TooLarge) => {
            return super::with_private_no_store(json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "replay file too large",
            ))
        }
        Err(crate::replay_availability::ReplayReadError::HashMismatch) => {
            return super::with_private_no_store(json_error(
                StatusCode::NOT_FOUND,
                "replay unavailable",
            ))
        }
        Err(_) => {
            return super::with_private_no_store(json_error(
                StatusCode::NOT_FOUND,
                "replay file not available",
            ))
        }
    };
    let expected_md5 = meta.beatmap_md5.clone();
    let expected_user = meta.username.clone();
    let verified = {
        let _cpu = state.acquire_cpu_permit().await;
        tokio::task::spawn_blocking(move || {
            let expected = osu_aio_core::ExpectedReplayMeta {
                beatmap_md5: &expected_md5,
                username: &expected_user,
                mode: meta.mode as u8,
                score: meta.score as i32,
                max_combo: meta.max_combo as u16,
                count_300: meta.count_300 as u16,
                count_100: meta.count_100 as u16,
                count_50: meta.count_50 as u16,
                count_geki: meta.count_geki as u16,
                count_katu: meta.count_katu as u16,
                count_miss: meta.count_miss as u16,
                mods: meta.mods as u32,
                passed: true,
            };
            osu_aio_core::verify_replay_payload(&bytes, &expected)
        })
        .await
    };
    let verified = match verified {
        Ok(Ok(v)) => v,
        _ => {
            return super::with_private_no_store(json_error(
                StatusCode::NOT_FOUND,
                "replay unavailable",
            ))
        }
    };
    let truncated = verified.frames.len() > 60_000;
    let frames: Vec<_> = verified
        .frames
        .iter()
        .take(60_000)
        .map(|f| serde_json::json!([f.time_ms, f.x, f.y, f.keys]))
        .collect();
    // beatmap objects from cached .osu (best effort)
    let mut diff = serde_json::json!({"cs":5.0,"ar":9.0,"od":8.0,"hp":5.0});
    let mut objects = Vec::new();
    if let Ok(Some(bm)) = state.db.get_beatmap_by_md5(&detail.beatmap_md5).await {
        let osu_path = PathBuf::from(&state.config.data_dir)
            .join("beatmaps")
            .join(format!("{}.osu", bm.id));
        if let Ok(text) = tokio::fs::read_to_string(&osu_path).await {
            let mut section = "";
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    section = line;
                    continue;
                }
                if section == "[Difficulty]" {
                    if let Some((k, v)) = line.split_once(':') {
                        let key = k.trim().to_lowercase();
                        if [
                            "circlesize",
                            "approachrate",
                            "overalldifficulty",
                            "hpdrainrate",
                        ]
                        .contains(&key.as_str())
                        {
                            diff[match key.as_str() {
                                "circlesize" => "cs",
                                "approachrate" => "ar",
                                "overalldifficulty" => "od",
                                _ => "hp",
                            }] = serde_json::json!(v.trim().parse::<f64>().unwrap_or(5.0));
                        }
                    }
                }
                if section == "[HitObjects]" && !line.is_empty() {
                    let p: Vec<&str> = line.split(',').collect();
                    if p.len() >= 5 {
                        let typ = p[3].parse::<i64>().unwrap_or(0);
                        let hit_sound = p[4].parse::<i64>().unwrap_or(0);
                        let kind = if typ & 128 != 0 {
                            "hold"
                        } else if typ & 8 != 0 {
                            "spinner"
                        } else if typ & 2 != 0 {
                            "slider"
                        } else {
                            "circle"
                        };
                        let mut curve = Vec::new();
                        let mut end = None;
                        if kind == "slider" && p.len() >= 8 {
                            for pt in p[5].split('|').skip(1) {
                                if let Some((x, y)) = pt.split_once(':') {
                                    curve.push(serde_json::json!([
                                        x.parse::<f64>().unwrap_or(0.0),
                                        y.parse::<f64>().unwrap_or(0.0)
                                    ]));
                                }
                            }
                        }
                        if kind == "spinner" && p.len() >= 6 {
                            end = p[5].parse::<i64>().ok();
                        } else if kind == "hold" && p.len() >= 6 {
                            end = p[5].split(':').next().and_then(|s| s.parse::<i64>().ok());
                        }
                        objects.push(serde_json::json!({"x":p[0].parse::<f64>().unwrap_or(0.0),"y":p[1].parse::<f64>().unwrap_or(0.0),"time":p[2].parse::<i64>().unwrap_or(0),"type":kind,"curve":curve,"end_time":end,"hit_sound":hit_sound}));
                    }
                }
            }
        }
    }
    let raw_cs = diff["cs"].as_f64().unwrap_or(5.0);
    let key_count = (raw_cs.round() as i64).clamp(1, 18);
    let mut cs = raw_cs;
    let mut ar = diff["ar"].as_f64().unwrap_or(9.0);
    if detail.mode != 3 {
        if detail.mods & 16 != 0 {
            cs = (cs * 1.3).min(10.0);
            ar = (ar * 1.4).min(10.0);
        } else if detail.mods & 2 != 0 {
            cs *= 0.5;
            ar *= 0.5;
        }
    }
    let catch_scale = (1.0_f64 - 0.7_f64 * ((cs - 5.0) / 5.0)).abs();
    let catcher_width = 106.75 * catch_scale * 0.8;
    super::with_private_no_store(Json(serde_json::json!({
        "score":{"id":detail.id,"user_id":detail.user_id,"username":detail.username,"beatmap_md5":detail.beatmap_md5,"mode":detail.mode,"mods":detail.mods,"score":detail.score,"max_combo":detail.max_combo,"accuracy":detail.accuracy,"rank":detail.grade,"count_300":detail.count_300,"count_100":detail.count_100,"count_50":detail.count_50,"count_miss":detail.count_miss,"verification_status":detail.verification_status,"created_at":detail.created_at},
        "beatmap":{"cs":cs,"ar":ar,"od":diff["od"],"hp":diff["hp"],"circle_radius":54.4-4.48*cs,"approach_time_ms":if ar<5.0{1800.0-120.0*ar}else{1200.0-150.0*(ar-5.0)},"key_count":key_count,"catcher_width":catcher_width,"mods":detail.mods,"hit_objects":objects},
        "frames":frames,"truncated":truncated
    })).into_response())
}
struct SseGuard(std::sync::Arc<std::sync::atomic::AtomicU64>);
impl Drop for SseGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}
pub async fn scores_stream(State(state): State<AppState>) -> Response {
    use std::sync::atomic::Ordering;
    if *state.shutdown_tx.borrow() {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "server shutting down");
    }
    if state.sse_clients_connected.fetch_add(1, Ordering::Relaxed) >= 64 {
        state.sse_clients_connected.fetch_sub(1, Ordering::Relaxed);
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "too many stream clients");
    }
    let guard = SseGuard(state.sse_clients_connected.clone());
    let rx = state.live_score_tx.subscribe();
    let shutdown_rx = state.subscribe_shutdown();
    let stream = futures_util::stream::unfold(
        (rx, shutdown_rx, guard),
        |(mut rx, mut shutdown_rx, guard)| async move {
            if *shutdown_rx.borrow() {
                return None;
            }
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => return None,
                    recv = rx.recv() => match recv {
                        Ok(ev) => {
                            let data = serde_json::to_string(&ev).unwrap_or_default();
                            return Some((
                                Ok::<_, std::convert::Infallible>(
                                    axum::response::sse::Event::default().data(data),
                                ),
                                (rx, shutdown_rx, guard),
                            ));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        },
    );
    axum::response::sse::Sse::new(stream)
        .keep_alive(
            axum::response::sse::KeepAlive::new().interval(std::time::Duration::from_secs(15)),
        )
        .into_response()
}
pub async fn metrics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    use std::sync::atomic::Ordering;
    let token = extract_bearer_token(&headers).unwrap_or("");
    let file_ok = state
        .config
        .metrics_token()
        .map(|t| {
            let a = t.as_bytes();
            let b = token.as_bytes();
            a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
        })
        .unwrap_or(false);
    if !file_ok {
        match require_auth_user(&state, &headers).await {
            Ok(u) if super::is_active_staff(&u, false) => {}
            Ok(_) => return json_error(StatusCode::FORBIDDEN, "staff required"),
            Err(_) => return json_error(StatusCode::UNAUTHORIZED, "unauthorized"),
        }
    }
    let ov = state.db.get_overview_stats().await.ok();
    let pending_flags = state.db.count_pending_score_flags().await.unwrap_or(0);
    let body = format!(
        "# TYPE scores_submitted_total counter\nscores_submitted_total {}\n\
         # TYPE scores_rejected_total counter\nscores_rejected_total {}\n\
         # TYPE score_flags_recorded_total counter\nscore_flags_recorded_total {}\n\
         # TYPE score_flag_reconcile_failed_total counter\nscore_flag_reconcile_failed_total {}\n\
         # TYPE pending_score_flags gauge\npending_score_flags {}\n\
         # TYPE auth_failed_total counter\nauth_failed_total {}\n\
         # TYPE pp_calc_count counter\npp_calc_count {}\n\
         # TYPE pp_calc_duration_ms_sum counter\npp_calc_duration_ms_sum {}\n\
         # TYPE semaphore_wait_count counter\nsemaphore_wait_count {}\n\
         # TYPE sse_clients_connected gauge\nsse_clients_connected {}\n\
         # TYPE online_players gauge\nonline_players {}\n\
         # TYPE registered_users gauge\nregistered_users {}\n\
         # TYPE total_scores gauge\ntotal_scores {}\n\
         # TYPE total_beatmaps gauge\ntotal_beatmaps {}\n\
         # TYPE open_multiplayer_rooms gauge\nopen_multiplayer_rooms {}\n",
        state.scores_submitted_total.load(Ordering::Relaxed),
        state.scores_rejected_total.load(Ordering::Relaxed),
        state.score_flags_recorded_total.load(Ordering::Relaxed),
        state
            .score_flag_reconcile_failed_total
            .load(Ordering::Relaxed),
        pending_flags,
        state.auth_failed_total.load(Ordering::Relaxed),
        state.pp_calc_count.load(Ordering::Relaxed),
        state.pp_calc_duration_ms_sum.load(Ordering::Relaxed),
        state.semaphore_wait_count.load(Ordering::Relaxed),
        state.sse_clients_connected.load(Ordering::Relaxed),
        state.sessions.len(),
        ov.as_ref().map(|o| o.registered_users).unwrap_or(0),
        ov.as_ref().map(|o| o.total_scores).unwrap_or(0),
        ov.as_ref().map(|o| o.total_beatmaps).unwrap_or(0),
        state.matches.len()
    );
    let mut res = (StatusCode::OK, body).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    res
}
