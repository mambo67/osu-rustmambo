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
    calculate_pp_from_file, evaluate_replay_heuristics, format_mods, is_relax_mod,
    is_score_ranking_eligible, is_score_rx_ranking_eligible, is_valid_discord_webhook_url,
    rijndael256, simulate_replay_against_beatmap, verify_replay_payload, BeatmapScoreEntry,
    ExpectedReplayMeta, MedalScoreInput, NewScoreInput, ReplayError, ReplayVerificationTier,
    StandingsScope, UNRANKED_RX_MODS_MASK,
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

#[derive(Debug, Deserialize)]
pub struct ScoreQuery {
    // stable sends the map package hash in h, separate from the player hash ha.
    us: Option<String>,
    ha: Option<String>,
    u: Option<String>,
    h: Option<String>,
    c: Option<String>,
    m: Option<i64>,
    mods: Option<u32>,
    v: Option<u8>,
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

/// `/web/osu-osz2-getscores.php` — returns beatmap status + personal best + leaderboard scores.
pub async fn get_scores(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<ScoreQuery>,
) -> impl IntoResponse {
    let ip = client_ip(&state, peer_addr, &headers);
    let credentials = if q.us.is_some() || q.ha.is_some() {
        (q.us.as_deref(), q.ha.as_deref())
    } else {
        (q.u.as_deref(), q.h.as_deref())
    };
    let user = match credentials {
        (Some(u), Some(h)) => match state.authenticate_bancho(&ip, u, h).await {
            Ok(user) => Some(user),
            Err(e) => {
                let st = auth_status(&e);
                return (
                    st,
                    if st == StatusCode::UNAUTHORIZED {
                        "error: pass"
                    } else {
                        "error: no"
                    },
                )
                    .into_response();
            }
        },
        (None, _) => None,
        _ => return (StatusCode::UNAUTHORIZED, "error: pass").into_response(),
    };

    let beatmap_md5 = q.c.unwrap_or_default();
    if beatmap_md5.is_empty() {
        return (StatusCode::OK, "-1|false").into_response();
    }

    let mode = q.m.unwrap_or(0).clamp(0, 3);
    let beatmap = beatmap_cache::ensure_beatmap(&state, &beatmap_md5)
        .await
        .map(|(b, _)| b);

    let Some(b) = beatmap else {
        // Not submitted on Bancho
        return (StatusCode::OK, "-1|false").into_response();
    };

    let status = b.status;
    let beatmap_id = b.id;
    let set_id = b.set_id;
    let header_title = format!("{} - {}", b.artist, b.title);

    const PAGE_SIZE: i64 = 50;
    let mods = i64::from(q.mods.unwrap_or_default());
    let rx = mode == 0 && is_relax_mod(mods);
    let exact_mods = (q.v == Some(2)).then_some(mods);
    let requester = user.as_ref().map(|u| u.id);
    // v=3 Friends Ranking, v=4 Country Ranking; both need auth, and country
    // ranking additionally needs a real country (not XX). Without them the
    // tab is empty rather than leaking the global board.
    let scope = match q.v {
        Some(3) => user.as_ref().map(|u| StandingsScope::Friends(u.id)),
        Some(4) => user.as_ref().and_then(|u| {
            let country = u.country.trim().to_ascii_uppercase();
            (country.len() == 2 && country != "XX").then_some(StandingsScope::Country(country))
        }),
        _ => Some(StandingsScope::Global),
    };
    let rows = match scope {
        None => Vec::new(),
        Some(scope) => match state
            .db
            .get_beatmap_standings(
                &beatmap_md5,
                mode,
                rx,
                exact_mods,
                requester,
                PAGE_SIZE,
                &scope,
            )
            .await
        {
            Ok(rows) => rows,
            Err(e) => {
                warn!("failed to load beatmap leaderboard: {e}");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        },
    };
    let personal_best = rows
        .iter()
        .find(|s| Some(s.user_id) == requester)
        .map(|s| format_osu_score_line(&state.config.data_dir, s))
        .unwrap_or_default();
    let scores = &rows[..rows.partition_point(|s| s.map_rank <= PAGE_SIZE)];

    let mut out = format!(
        "{}|false|{}|{}|{}|0|\n0\n{}\n10.0\n{}\n",
        status,
        beatmap_id,
        set_id,
        scores.len(),
        header_title,
        personal_best
    );

    for s in scores {
        out.push_str(&format_osu_score_line(&state.config.data_dir, s));
        out.push('\n');
    }

    (StatusCode::OK, out).into_response()
}

fn format_osu_score_line(data_dir: &str, s: &BeatmapScoreEntry) -> String {
    let replay_path = PathBuf::from(data_dir)
        .join("replays")
        .join(format!("{}.osr", s.id));
    let has_replay = if replay_path.exists() { 1 } else { 0 };
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|0|{}",
        s.id,
        s.username,
        s.score,
        s.max_combo,
        s.count_50,
        s.count_100,
        s.count_300,
        s.count_miss,
        s.count_katu,
        s.count_geki,
        s.perfect,
        s.mods,
        s.user_id,
        s.map_rank,
        has_replay,
    )
}

/// `/web/osu-submit-modular-selector.php` — decrypts submitted score, computes PP via `rosu-pp`,
/// stores score & replay, updates player stats, and returns the osu!stable chart response.
pub async fn submit_score(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> impl IntoResponse {
    let ip = client_ip(&state, peer_addr, &headers);
    let mut score_b64: Option<String> = None;
    let mut iv_b64: Option<String> = None;
    let mut osuver: Option<String> = None;
    let mut pass_md5: Option<String> = None;
    let mut bmk_md5: Option<String> = None;
    let mut replay_bytes: Option<Vec<u8>> = None;
    let mut quit_flag = false;

    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or_default().to_string();
        let has_filename = field.file_name().is_some();

        match name.as_str() {
            "score" if has_filename => {
                if let Ok(bytes) = field.bytes().await {
                    replay_bytes = Some(bytes.to_vec());
                }
            }
            "score" => {
                if let Ok(text) = field.text().await {
                    score_b64 = Some(text);
                }
            }
            "iv" => {
                if let Ok(text) = field.text().await {
                    iv_b64 = Some(text);
                }
            }
            "osuver" => {
                if let Ok(text) = field.text().await {
                    osuver = Some(text);
                }
            }
            "pass" => {
                if let Ok(text) = field.text().await {
                    pass_md5 = Some(text);
                }
            }
            "bmk" => {
                if let Ok(text) = field.text().await {
                    bmk_md5 = Some(text);
                }
            }
            "x" => {
                if let Ok(text) = field.text().await {
                    quit_flag = text.trim() == "1";
                }
            }
            _ => {}
        }
    }

    let (Some(score_b64), Some(iv_b64), Some(osuver), Some(pass_md5)) =
        (score_b64, iv_b64, osuver, pass_md5)
    else {
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    };

    let Ok(cipher) = BASE64.decode(score_b64.trim()) else {
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    };
    let Ok(iv_vec) = BASE64.decode(iv_b64.trim()) else {
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    };
    let Ok(iv): Result<[u8; 32], _> = iv_vec.try_into() else {
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    };

    let key = build_score_key(&osuver);
    let plain_bytes = match rijndael256::decrypt_cbc_pkcs7(&cipher, &key, &iv) {
        Ok(p) => p,
        Err(e) => {
            warn!("failed to decrypt submitted score: {e}");
            return (StatusCode::BAD_REQUEST, "error: no").into_response();
        }
    };

    let Ok(plain_str) = std::str::from_utf8(&plain_bytes) else {
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    };
    let parts: Vec<&str> = plain_str.split(':').collect();
    if parts.len() < 16 {
        warn!(len = parts.len(), "unexpected score payload field count");
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    }

    let beatmap_md5 = parts[0].trim().to_string();
    let username = parts[1].trim();

    if let Some(ref bmk) = bmk_md5 {
        let bmk_trimmed = bmk.trim();
        if !bmk_trimmed.is_empty() && !bmk_trimmed.eq_ignore_ascii_case(&beatmap_md5) {
            warn!(username, "bmk field does not match decrypted beatmap_md5");
            return (StatusCode::BAD_REQUEST, "error: no").into_response();
        }
    }

    let user = match state
        .authenticate_bancho(&ip, username, pass_md5.trim())
        .await
    {
        Ok(u) => u,
        Err(e) => {
            let st = auth_status(&e);
            return (
                st,
                if st == StatusCode::UNAUTHORIZED {
                    "error: pass"
                } else {
                    "error: no"
                },
            )
                .into_response();
        }
    };

    if !state.allow_score_submit(user.id) {
        warn!(username = %user.username, "score submission rate limit exceeded");
        state
            .scores_rejected_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return (StatusCode::TOO_MANY_REQUESTS, "error: no").into_response();
    }

    let count_300: i64 = parts[3].parse().unwrap_or(-1);
    let count_100: i64 = parts[4].parse().unwrap_or(-1);
    let count_50: i64 = parts[5].parse().unwrap_or(-1);
    let count_geki: i64 = parts[6].parse().unwrap_or(-1);
    let count_katu: i64 = parts[7].parse().unwrap_or(-1);
    let count_miss: i64 = parts[8].parse().unwrap_or(-1);
    let score: i64 = parts[9].parse().unwrap_or(-1);
    let max_combo: i64 = parts[10].parse().unwrap_or(-1);
    let perfect = parts[11].eq_ignore_ascii_case("true") || parts[11] == "1";
    let grade = parts[12].trim().to_string();
    let mods: i64 = parts[13].parse().unwrap_or(0);
    let passed = !quit_flag && (parts[14].eq_ignore_ascii_case("true") || parts[14] == "1");
    let mode: i64 = parts[15].parse::<i64>().unwrap_or(0).clamp(0, 3);

    if let Err(reason) = validate_score_sanity(
        &beatmap_md5,
        score,
        max_combo,
        count_300,
        count_100,
        count_50,
        count_miss,
        count_katu,
        count_geki,
        mods as u32,
        &grade,
        passed,
    ) {
        warn!(username = %user.username, reason, "rejected invalid score submission");
        state
            .scores_rejected_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    }

    if state
        .db
        .has_recent_duplicate_score(user.id, &beatmap_md5, score, max_combo, mods)
        .await
        .unwrap_or(false)
    {
        warn!(username = %user.username, "rejected duplicate score submission");
        state
            .scores_rejected_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return (StatusCode::OK, "error: no").into_response();
    }

    let accuracy = compute_accuracy(
        mode, count_300, count_100, count_50, count_miss, count_katu, count_geki,
    );

    let cached_map = beatmap_cache::ensure_beatmap(&state, &beatmap_md5).await;
    let (
        beatmap_id,
        set_id,
        map_max_combo,
        beatmap_mode,
        mut leaderboard_ranked,
        mut awards_pp,
        osu_path,
        beatmap_status,
        beatmap_display,
        beatmap_stars,
    ) = match cached_map {
        Some((b, path)) => (
            b.id,
            b.set_id,
            b.max_combo,
            b.mode,
            matches!(b.status, 2..=5),
            matches!(b.status, 2 | 3),
            path,
            b.status,
            format!("{} - {} [{}]", b.artist, b.title, b.version),
            Some(b.stars),
        ),
        // Unknown beatmap (mode 0 = "unknown/convertible" here): the score is
        // already ineligible because `leaderboard_ranked` stays false.
        None => (0, 0, 0, 0, false, false, None, 0, String::new(), None),
    };

    if !beatmap_mode_permits_submission(beatmap_mode, mode) {
        warn!(
            username = %user.username,
            beatmap_mode,
            submitted_mode = mode,
            "rejected score whose mode does not match the beatmap difficulty mode"
        );
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    }

    if map_max_combo > 0 && max_combo > map_max_combo + 5 {
        warn!(
            username = %user.username,
            max_combo,
            map_max_combo,
            "rejected score exceeding beatmap max combo"
        );
        return (StatusCode::BAD_REQUEST, "error: no").into_response();
    }

    let is_std_rx = mode == 0 && is_relax_mod(mods);
    let has_unranked = if is_std_rx {
        (mods & UNRANKED_RX_MODS_MASK) != 0
    } else {
        has_unranked_mods(mods as u32)
    };
    if has_unranked {
        leaderboard_ranked = false;
        awards_pp = false;
    }

    // Verify replay payload (raw LZMA stream or full `.osr` file) + frame syntax.
    let expected_meta = ExpectedReplayMeta {
        beatmap_md5: &beatmap_md5,
        username: &user.username,
        mode: mode as u8,
        score: score.min(i32::MAX as i64) as i32,
        max_combo: max_combo.min(u16::MAX as i64) as u16,
        count_300: count_300.min(u16::MAX as i64) as u16,
        count_100: count_100.min(u16::MAX as i64) as u16,
        count_50: count_50.min(u16::MAX as i64) as u16,
        count_geki: count_geki.min(u16::MAX as i64) as u16,
        count_katu: count_katu.min(u16::MAX as i64) as u16,
        count_miss: count_miss.min(u16::MAX as i64) as u16,
        mods: mods as u32,
        passed,
    };

    let verified_replay = match replay_bytes
        .as_deref()
        .filter(|b| !b.is_empty() && b.len() <= 10 * 1024 * 1024)
    {
        Some(raw) => {
            let raw_owned = raw.to_vec();
            let meta_md5 = expected_meta.beatmap_md5.to_string();
            let meta_user = expected_meta.username.to_string();
            let (m_mode, m_score, m_combo) = (
                expected_meta.mode,
                expected_meta.score,
                expected_meta.max_combo,
            );
            let (m300, m100, m50) = (
                expected_meta.count_300,
                expected_meta.count_100,
                expected_meta.count_50,
            );
            let (mgeki, mkatu, mmiss) = (
                expected_meta.count_geki,
                expected_meta.count_katu,
                expected_meta.count_miss,
            );
            let (m_mods, m_passed) = (expected_meta.mods, expected_meta.passed);
            let _cpu = state.acquire_cpu_permit().await;
            let verify_result = tokio::task::spawn_blocking(move || {
                let meta = ExpectedReplayMeta {
                    beatmap_md5: &meta_md5,
                    username: &meta_user,
                    mode: m_mode,
                    score: m_score,
                    max_combo: m_combo,
                    count_300: m300,
                    count_100: m100,
                    count_50: m50,
                    count_geki: mgeki,
                    count_katu: mkatu,
                    count_miss: mmiss,
                    mods: m_mods,
                    passed: m_passed,
                };
                verify_replay_payload(&raw_owned, &meta)
            })
            .await
            .unwrap_or(Err(ReplayError::MalformedOsr("verification task failed")));
            match verify_result {
                Ok(v) => Some(v),
                Err(e) => {
                    warn!(username = %user.username, "rejected invalid replay payload: {e}");
                    state
                        .scores_rejected_total
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return (StatusCode::BAD_REQUEST, "error: no").into_response();
                }
            }
        }
        None => {
            if passed && leaderboard_ranked && !is_std_rx {
                warn!(username = %user.username, "rejected ranked score without replay payload");
                state
                    .scores_rejected_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return (StatusCode::BAD_REQUEST, "error: no").into_response();
            }
            if is_std_rx {
                // Allow RX scores without a replay payload to be recorded in history as unverified.
                leaderboard_ranked = false;
                awards_pp = false;
            }
            None
        }
    };

    let mut verification_status = if verified_replay.is_some() {
        ReplayVerificationTier::StructuralOnly.as_str().to_string()
    } else {
        "unverified".to_string()
    };

    let mut object_time_span_ms = None;
    let pp = if let Some(ref path) = osu_path {
        let pp_path = path.clone();
        state
            .pp_calc_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pp_start = std::time::Instant::now();
        let pp_result = {
            let _cpu = state.acquire_cpu_permit().await;
            tokio::task::spawn_blocking(move || {
                calculate_pp_from_file(
                    &pp_path,
                    mods as u32,
                    max_combo as u32,
                    accuracy,
                    count_miss as u32,
                )
            })
            .await
            .unwrap_or_else(|e| Err(osu_aio_core::CoreError::Pp(e.to_string())))
        };
        state.pp_calc_duration_ms_sum.fetch_add(
            pp_start.elapsed().as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        match pp_result {
            Ok(summary) => {
                if summary.max_combo > 0 && max_combo > summary.max_combo as i64 + 5 {
                    warn!(
                        username = %user.username,
                        max_combo,
                        beatmap_max_combo = summary.max_combo,
                        "rejected score exceeding .osu max combo"
                    );
                    return (StatusCode::BAD_REQUEST, "error: no").into_response();
                }
                if passed && mode == 0 && summary.hit_object_count > 0 {
                    let submitted_objects = count_300 + count_100 + count_50 + count_miss;
                    if submitted_objects != summary.hit_object_count as i64 {
                        warn!(
                            username = %user.username,
                            submitted_objects,
                            expected_objects = summary.hit_object_count,
                            "rejected osu!std score with mismatched hit object count"
                        );
                        return (StatusCode::BAD_REQUEST, "error: no").into_response();
                    }
                }
                if let Some(ref verified) = verified_replay {
                    let sim_result = {
                        let verified_owned = verified.clone();
                        let sim_path = path.clone();
                        let meta_md5 = expected_meta.beatmap_md5.to_string();
                        let meta_user = expected_meta.username.to_string();
                        let (m_mode, m_score, m_combo) = (
                            expected_meta.mode,
                            expected_meta.score,
                            expected_meta.max_combo,
                        );
                        let (m300, m100, m50) = (
                            expected_meta.count_300,
                            expected_meta.count_100,
                            expected_meta.count_50,
                        );
                        let (mgeki, mkatu, mmiss) = (
                            expected_meta.count_geki,
                            expected_meta.count_katu,
                            expected_meta.count_miss,
                        );
                        let (m_mods, m_passed) = (expected_meta.mods, expected_meta.passed);
                        let summary_combo = summary.max_combo;
                        let _cpu = state.acquire_cpu_permit().await;
                        tokio::task::spawn_blocking(move || {
                            let meta = ExpectedReplayMeta {
                                beatmap_md5: &meta_md5,
                                username: &meta_user,
                                mode: m_mode,
                                score: m_score,
                                max_combo: m_combo,
                                count_300: m300,
                                count_100: m100,
                                count_50: m50,
                                count_geki: mgeki,
                                count_katu: mkatu,
                                count_miss: mmiss,
                                mods: m_mods,
                                passed: m_passed,
                            };
                            simulate_replay_against_beatmap(
                                &verified_owned,
                                &sim_path,
                                &meta,
                                summary_combo,
                            )
                        })
                        .await
                        .unwrap_or(Err(ReplayError::SimulationMismatch(
                            "simulation task failed",
                        )))
                    };
                    match sim_result {
                        Ok(sim) => {
                            verification_status = sim.tier.as_str().to_string();
                            object_time_span_ms = sim.object_time_span_ms;
                        }
                        Err(e) => {
                            warn!(
                                username = %user.username,
                                "rejected score failing .osu replay simulation: {e}"
                            );
                            state
                                .scores_rejected_total
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            return (StatusCode::BAD_REQUEST, "error: no").into_response();
                        }
                    }
                }
                if passed && awards_pp {
                    summary.pp
                } else {
                    0.0
                }
            }
            Err(e) => {
                warn!(username = %user.username, "rosu-pp calculation failed: {e}");
                0.0
            }
        }
    } else {
        0.0
    };

    let replay_hash = verified_replay
        .as_ref()
        .map(|v| osu_aio_core::auth::sha256_hex(&v.raw_lzma_bytes));
    let heuristic_flags = verified_replay
        .as_ref()
        .map(|v| {
            evaluate_replay_heuristics(v, mods as u32, mode as u8, passed, object_time_span_ms)
        })
        .unwrap_or_default();
    let verified_replay_bytes = verified_replay.map(|v| v.raw_lzma_bytes);

    let old_total_score = if is_std_rx {
        state
            .db
            .get_user_stats_rx(user.id)
            .await
            .ok()
            .flatten()
            .map(|s| s.total_score)
            .unwrap_or(0)
    } else {
        state
            .db
            .get_user_stats(user.id, mode)
            .await
            .ok()
            .flatten()
            .map(|s| s.total_score)
            .unwrap_or(0)
    };

    let outcome = match state
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: beatmap_md5.clone(),
            mode,
            score,
            max_combo,
            count_300,
            count_100,
            count_50,
            count_miss,
            count_katu,
            count_geki,
            perfect,
            mods,
            grade: grade.clone(),
            accuracy,
            pp,
            passed,
            beatmap_ranked: leaderboard_ranked,
            verification_status: verification_status.clone(),
            replay_hash: replay_hash.clone(),
        })
        .await
    {
        Ok(o) => o,
        Err(e) => {
            warn!("failed to save submitted score: {e}");
            state
                .scores_rejected_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return (StatusCode::INTERNAL_SERVER_ERROR, "error: no").into_response();
        }
    };

    state
        .scores_submitted_total
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if passed && user.restricted == 0 {
        let _ = state.live_score_tx.send(crate::state::LiveScoreEvent {
            score_id: outcome.score_id,
            user_id: user.id,
            username: user.username.clone(),
            beatmap_md5: beatmap_md5.clone(),
            score,
            pp,
            grade: grade.clone(),
            mode,
        });
    }
    // Anti-cheat heuristics: flag-only, never affects the score.
    {
        let mut all_flags = heuristic_flags;
        if let Some(rhash) = &replay_hash {
            if let Ok(Some((prior_id, prior_uid))) = state
                .db
                .find_prior_replay_hash_owner(&beatmap_md5, rhash, user.id)
                .await
            {
                all_flags.push(osu_aio_core::HeuristicFlag {
                    flag_type: "replay_stealing",
                    severity: "high",
                    details: format!("prior score #{prior_id} by user #{prior_uid}"),
                });
            }
        }
        for f in all_flags {
            if let Err(e) = state
                .db
                .insert_score_flag(
                    outcome.score_id,
                    user.id,
                    f.flag_type,
                    f.severity,
                    &f.details,
                )
                .await
            {
                warn!("failed to insert score flag: {e}");
            }
        }
    }
    // Medals: evaluate on every successful submit (fail/unverified earn none).
    let ranking_eligible = passed
        && matches!(beatmap_status, 2 | 3)
        && if is_std_rx {
            is_score_rx_ranking_eligible(mode, 2, mods, &verification_status)
        } else {
            is_score_ranking_eligible(mode, 2, mods, &verification_status)
        };
    if let Err(e) = state
        .db
        .award_medals_for_score(
            user.id,
            &MedalScoreInput {
                passed,
                count_miss,
                grade: grade.clone(),
                pp,
                stars: beatmap_stars,
                mods,
                ranking_eligible,
                verification_status: verification_status.clone(),
            },
        )
        .await
    {
        warn!("medal evaluation failed: {e}");
    }

    // Discord score feed (non-blocking; never delays or fails the submit).
    if outcome.is_new_best && ranking_eligible && user.restricted == 0 {
        maybe_send_score_webhook(
            &state,
            ScoreFeedEvent {
                user_id: user.id,
                username: user.username.clone(),
                country: user.country.clone(),
                beatmap_md5: beatmap_md5.clone(),
                beatmap_display: beatmap_display.clone(),
                set_id,
                stars: beatmap_stars.unwrap_or(0.0),
                grade: grade.clone(),
                mods,
                pp,
                accuracy,
                max_combo,
                mode,
                rx: is_std_rx,
            },
        )
        .await;
    }

    if passed {
        if let Some(bytes) = verified_replay_bytes {
            let replay_path = PathBuf::from(&state.config.data_dir)
                .join("replays")
                .join(format!("{}.osr", outcome.score_id));
            if let Some(parent) = replay_path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            let _ = tokio::fs::write(&replay_path, &bytes).await;
        }
    }

    // Push updated stats to live Bancho session + peers when the score's
    // ruleset matches the session's active ruleset (keep Vanilla and RX isolated).
    let user_id_i32 = user.id as i32;
    if let Some(token) = state
        .user_tokens
        .get(&user_id_i32)
        .map(|t| t.value().clone())
    {
        let stats_packet = state.sessions.get_mut(&token).and_then(|mut s| {
            let session_is_std_rx = s.action.mode == 0 && is_relax_mod(i64::from(s.action.mods));
            if s.action.mode as i64 != mode || session_is_std_rx != is_std_rx {
                return None;
            }
            s.ranked_score = outcome.stats.ranked_score;
            s.total_score = outcome.stats.total_score;
            s.accuracy = outcome.stats.accuracy as f32;
            s.playcount = outcome.stats.playcount as i32;
            s.global_rank = outcome.new_rank;
            s.pp = outcome.stats.pp.round().clamp(0.0, u16::MAX as f64) as u16;
            Some(s.stats_data())
        });
        if let Some(pkt) = stats_packet {
            let mut w = PacketWriter::new();
            w.write_user_stats(&pkt);
            state.broadcast_except(None, &w.finish());
        }
    }

    info!(
        username = %user.username,
        beatmap_md5 = %beatmap_md5,
        score,
        pp = format!("{pp:.2}"),
        passed,
        "Score submitted"
    );

    let response_body = format!(
        "beatmapId:{beatmap_id}|beatmapSetId:{set_id}|beatmapPlaycount:1|beatmapPasscount:1|approvedDate:\n\
         chartId:overall|chartUrl:{public_url}/|chartName:Overall Ranking|rankBefore:{old_rank}|rankAfter:{new_rank}|maxComboBefore:0|maxComboAfter:{max_combo}|accuracyBefore:{old_acc:.2}|accuracyAfter:{new_acc:.2}|rankedScoreBefore:{old_rs}|rankedScoreAfter:{new_rs}|totalScoreBefore:{old_ts}|totalScoreAfter:{new_ts}|ppBefore:{old_pp:.0}|ppAfter:{new_pp:.0}|onlineScoreId:{score_id}",
        public_url = state.config.public_base_url(),
        old_rank = outcome.old_rank,
        new_rank = outcome.new_rank,
        old_acc = outcome.old_accuracy,
        new_acc = outcome.new_accuracy,
        old_rs = outcome.old_ranked_score,
        new_rs = outcome.new_ranked_score,
        old_ts = old_total_score,
        new_ts = outcome.stats.total_score,
        old_pp = outcome.old_pp,
        new_pp = outcome.new_pp,
        score_id = outcome.score_id,
    );

    (StatusCode::OK, response_body).into_response()
}

/// One ranking-eligible new PB considered for the Discord score feed.
struct ScoreFeedEvent {
    user_id: i64,
    username: String,
    country: String,
    beatmap_md5: String,
    beatmap_display: String,
    set_id: i64,
    stars: f64,
    grade: String,
    mods: i64,
    pp: f64,
    accuracy: f64,
    max_combo: i64,
    mode: i64,
    rx: bool,
}

/// Builds the Discord embed payload. Pure function for unit testing; the
/// webhook URL itself is never part of the payload or any log line.
fn build_score_feed_payload(
    event: &ScoreFeedEvent,
    clan_tag: Option<&str>,
    map_rank: i64,
    public_base_url: &str,
) -> serde_json::Value {
    let player = match clan_tag {
        Some(tag) => format!("[{tag}] {} ({})", event.username, event.country),
        None => format!("{} ({})", event.username, event.country),
    };
    let mods = format_mods(event.mods as u32);
    let mods = if mods.is_empty() {
        "NM".to_string()
    } else {
        mods
    };
    let mut embed = serde_json::json!({
        "title": format!("{player} set a new #{} score!", map_rank.max(1)),
        "description": format!(
            "{} ({:.2}\u{2605})",
            event.beatmap_display, event.stars
        ),
        "url": format!("{}/?beatmap={}", public_base_url.trim_end_matches('/'), event.beatmap_md5),
        "color": if event.rx { 0x8e44ad } else { 0xed8ea6 },
        "fields": [
            { "name": "Grade", "value": event.grade, "inline": true },
            { "name": "Mods", "value": mods, "inline": true },
            { "name": "PP", "value": format!("{:.0}pp", event.pp), "inline": true },
            { "name": "Accuracy", "value": format!("{:.2}%", event.accuracy), "inline": true },
            { "name": "Combo", "value": format!("{}x", event.max_combo), "inline": true },
            { "name": "Ruleset", "value": if event.rx { "RX" } else { "Vanilla" }, "inline": true },
        ],
    });
    if event.set_id > 0 {
        embed["thumbnail"] = serde_json::json!({
            "url": format!(
                "https://assets.ppy.sh/beatmaps/{}/covers/list.jpg",
                event.set_id
            )
        });
    }
    serde_json::json!({ "embeds": [embed] })
}

/// Posts to the Discord score feed when the PB is a new map #1, or reaches
/// the configured PP threshold. Fire-and-forget with a 5s timeout.
async fn maybe_send_score_webhook(state: &AppState, event: ScoreFeedEvent) {
    let Some(url_file) = state.config.score_webhook_url_file.clone() else {
        return;
    };
    let min_pp = state.config.score_webhook_min_pp;
    let map_rank = state
        .db
        .get_beatmap_standings(
            &event.beatmap_md5,
            event.mode,
            event.rx,
            None,
            Some(event.user_id),
            50,
            &StandingsScope::Global,
        )
        .await
        .ok()
        .and_then(|rows| {
            rows.into_iter()
                .find(|r| r.user_id == event.user_id)
                .map(|r| r.map_rank)
        })
        .unwrap_or(0);
    let is_number_one = map_rank == 1;
    if !is_number_one && !(min_pp > 0.0 && event.pp >= min_pp) {
        return;
    }
    let clan_tag = state
        .db
        .get_user_clan(event.user_id)
        .await
        .ok()
        .flatten()
        .map(|c| c.tag);
    let payload = build_score_feed_payload(
        &event,
        clan_tag.as_deref(),
        if is_number_one { 1 } else { map_rank },
        &state.config.public_base_url(),
    );
    let http = state.http.clone();
    tokio::spawn(async move {
        let raw = match tokio::fs::read_to_string(&url_file).await {
            Ok(raw) => raw,
            Err(_) => {
                warn!("score webhook url file unreadable; skipping score feed");
                return;
            }
        };
        let url = raw.trim();
        if !is_valid_discord_webhook_url(url) {
            // Never log the URL itself.
            warn!("score webhook url rejected by validation; skipping score feed");
            return;
        }
        let result = http
            .post(url)
            .timeout(std::time::Duration::from_secs(5))
            .json(&payload)
            .send()
            .await;
        if result.is_err() {
            warn!("score webhook delivery failed");
        }
    });
}

fn build_score_key(osuver: &str) -> [u8; 32] {
    let raw = format!("osu!-scoreburgr---------{}", osuver.trim());
    let mut key = [0u8; 32];
    let bytes = raw.as_bytes();
    let len = bytes.len().min(32);
    key[..len].copy_from_slice(&bytes[..len]);
    key
}

fn compute_accuracy(
    mode: i64,
    c300: i64,
    c100: i64,
    c50: i64,
    cmiss: i64,
    ckatu: i64,
    cgeki: i64,
) -> f64 {
    match mode {
        1 => {
            let total = (c300 + c100 + cmiss) as f64;
            if total == 0.0 {
                100.0
            } else {
                ((c300 as f64 + 0.5 * c100 as f64) / total) * 100.0
            }
        }
        2 => {
            let total = (c300 + c100 + c50 + ckatu + cmiss) as f64;
            if total == 0.0 {
                100.0
            } else {
                ((c300 + c100 + c50) as f64 / total) * 100.0
            }
        }
        3 => {
            let total = (cgeki + c300 + ckatu + c100 + c50 + cmiss) as f64 * 300.0;
            if total == 0.0 {
                100.0
            } else {
                ((300 * (cgeki + c300) + 200 * ckatu + 100 * c100 + 50 * c50) as f64 / total)
                    * 100.0
            }
        }
        _ => {
            let total = (c300 + c100 + c50 + cmiss) as f64 * 300.0;
            if total == 0.0 {
                100.0
            } else {
                ((300 * c300 + 100 * c100 + 50 * c50) as f64 / total) * 100.0
            }
        }
    }
}

/// `/d/{set_id}` — redirects beatmap download requests to a public osu! mirror.
pub async fn beatmap_download(State(state): State<AppState>, Path(set_id): Path<i64>) -> Response {
    let target = format!("{}/d/{set_id}", state.config.download_mirror());
    Redirect::temporary(&target).into_response()
}

#[derive(Debug, Deserialize)]
pub struct ReplayQuery {
    pub u: Option<String>,
    pub h: Option<String>,
    pub c: Option<i64>,
}

const MAX_REPLAY_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB

/// `/web/osu-getreplay.php` — serves saved `.osr` replay frames for a verified database score ID.
pub async fn get_replay(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<ReplayQuery>,
) -> Response {
    if let (Some(u), Some(h)) = (q.u.as_deref(), q.h.as_deref()) {
        if let Err(e) = state
            .authenticate_bancho(&client_ip(&state, peer_addr, &headers), u, h)
            .await
        {
            return (auth_status(&e), "").into_response();
        }
    } else {
        return (StatusCode::UNAUTHORIZED, "").into_response();
    }

    let Some(score_id) = q.c.filter(|&id| id > 0) else {
        return (StatusCode::BAD_REQUEST, "").into_response();
    };

    match state.db.score_exists(score_id).await {
        Ok(true) => {}
        Ok(false) => return (StatusCode::NOT_FOUND, "").into_response(),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "").into_response(),
    }

    let replay_path = PathBuf::from(&state.config.data_dir)
        .join("replays")
        .join(format!("{score_id}.osr"));

    let Ok(meta) = tokio::fs::metadata(&replay_path).await else {
        return (StatusCode::NOT_FOUND, "").into_response();
    };
    if meta.len() > MAX_REPLAY_BYTES {
        return (StatusCode::PAYLOAD_TOO_LARGE, "").into_response();
    }

    match tokio::fs::read(&replay_path).await {
        Ok(bytes) => {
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

#[derive(Debug, Deserialize)]
pub struct DirectSearchQuery {
    pub u: String,
    pub h: String,
    #[serde(default = "default_direct_ranked")]
    pub r: i64,
    #[serde(default)]
    pub q: String,
    #[serde(default = "default_direct_mode")]
    pub m: i64,
    #[serde(default)]
    pub p: i64,
}

fn default_direct_ranked() -> i64 {
    0
}

fn default_direct_mode() -> i64 {
    -1
}

/// `/web/osu-search.php` — osu!direct beatmapset search with short-lived cache and rate limit.
pub async fn osu_direct_search(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<DirectSearchQuery>,
) -> Response {
    let user = match state
        .authenticate_bancho(&client_ip(&state, peer_addr, &headers), &q.u, &q.h)
        .await
    {
        Ok(u) => u,
        Err(e) => return (auth_status(&e), "").into_response(),
    };

    let cache_key = format!(
        "{}|{}|{}|{}",
        q.r,
        q.m,
        q.p,
        q.q.trim().to_ascii_lowercase()
    );
    let now = std::time::Instant::now();
    if let Some(cached) = state.direct_search_cache.get(&cache_key) {
        if cached.expires_at > now {
            return (StatusCode::OK, cached.body.clone()).into_response();
        }
    }

    if !state.allow_mirror_request(user.id).await {
        return (
            StatusCode::OK,
            "-1\nRate limit exceeded. Please wait a moment before searching again.",
        )
            .into_response();
    }

    let sets = match beatmap_cache::search_beatmapsets(&state, &q.q, q.r, q.m, q.p).await {
        Ok(s) => s,
        Err(_) => {
            return (
                StatusCode::OK,
                "-1\nFailed to retrieve data from the beatmap mirror.",
            )
                .into_response()
        }
    };

    let count_header = if sets.len() >= 100 { 101 } else { sets.len() };
    let mut lines = Vec::with_capacity(sets.len() + 1);
    lines.push(count_header.to_string());
    for set in &sets {
        lines.push(format_direct_set_line(set, true));
    }
    let body = lines.join("\n");

    state.direct_search_cache.insert(
        cache_key,
        crate::state::CachedDirectSearch {
            expires_at: now + std::time::Duration::from_secs(60),
            body: body.clone(),
        },
    );

    (StatusCode::OK, body).into_response()
}

#[derive(Debug, Deserialize)]
pub struct DirectSetQuery {
    pub u: String,
    pub h: String,
    pub s: Option<i64>,
    pub b: Option<i64>,
    pub c: Option<String>,
}

/// `/web/osu-search-set.php` — osu!direct single-set lookup by set ID, beatmap ID, or MD5.
pub async fn osu_direct_search_set(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<DirectSetQuery>,
) -> Response {
    let user = match state
        .authenticate_bancho(&client_ip(&state, peer_addr, &headers), &q.u, &q.h)
        .await
    {
        Ok(u) => u,
        Err(e) => return (auth_status(&e), "").into_response(),
    };

    if !state.allow_mirror_request(user.id).await {
        return (StatusCode::TOO_MANY_REQUESTS, "").into_response();
    }

    let Some(set) =
        beatmap_cache::fetch_beatmapset_for_direct(&state, q.s, q.b, q.c.as_deref()).await
    else {
        return (StatusCode::OK, "").into_response();
    };

    (StatusCode::OK, format_direct_set_line(&set, false)).into_response()
}

fn format_direct_set_line(set: &beatmap_cache::DirectBeatmapSet, include_diffs: bool) -> String {
    let status = beatmap_cache::mirror_status_to_osu_stable(set.ranked, set.status.as_deref());
    let has_video = if set.video { 1 } else { 0 };
    let last_updated = if set.last_updated.is_empty() {
        "2026-01-01T00:00:00Z".to_string()
    } else {
        set.last_updated.clone()
    };

    let artist = sanitize_direct_field(&set.artist);
    let title = sanitize_direct_field(&set.title);
    let creator = sanitize_direct_field(&set.creator);

    let base = format!(
        "{}.osz|{}|{}|{}|{}|10.0|{}|{}|0|{}|0|0|0",
        set.id, artist, title, creator, status, last_updated, set.id, has_video
    );

    if !include_diffs {
        return base;
    }

    let diffs: Vec<String> = set
        .beatmaps
        .iter()
        .map(|bm| {
            let diff_name = sanitize_direct_field(&bm.version).replace([',', '@'], " ");
            format!(
                "[{:.2}*] {} {{cs: {} / od: {} / ar: {} / hp: {}}}@{}",
                bm.difficulty_rating, diff_name, bm.cs, bm.accuracy, bm.ar, bm.drain, bm.mode_int
            )
        })
        .collect();

    format!("{base}|{}", diffs.join(","))
}

fn sanitize_direct_field(s: &str) -> String {
    s.replace('|', " ").replace(['\r', '\n'], " ")
}

const MOD_EZ: u32 = 1 << 1;
const MOD_NF: u32 = 1 << 0;
const MOD_HR: u32 = 1 << 4;
const MOD_SD: u32 = 1 << 5;
const MOD_DT: u32 = 1 << 6;
const MOD_RELAX: u32 = 1 << 7;
const MOD_HT: u32 = 1 << 8;
const MOD_AUTOPLAY: u32 = 1 << 11;
const MOD_AUTOPILOT: u32 = 1 << 13;
const MOD_PF: u32 = 1 << 14;
const MOD_CINEMA: u32 = 1 << 22;
const MOD_TARGET: u32 = 1 << 23;
const MOD_SCOREV2: u32 = 1 << 29;

fn has_unranked_mods(mods: u32) -> bool {
    (mods & (MOD_RELAX | MOD_AUTOPILOT | MOD_TARGET | MOD_SCOREV2)) != 0
}

/// Whether a score submitted under `submitted_mode` may belong to a beatmap
/// difficulty whose recorded (mirror) mode is `beatmap_mode`.
///
/// A Taiko/Catch/Mania difficulty can only be played in its own mode, while
/// an osu!standard difficulty (`beatmap_mode == 0`, also the fallback when a
/// mirror omits `mode_int`) converts to every mode. Raw LZMA replay frames
/// carry no mode byte, so this check is what stops a subsidiary-mode score
/// from being ranked on another mode's difficulty under `structural_only`.
fn beatmap_mode_permits_submission(beatmap_mode: i64, submitted_mode: i64) -> bool {
    beatmap_mode == 0 || beatmap_mode == submitted_mode
}

#[allow(clippy::too_many_arguments)]
fn validate_score_sanity(
    beatmap_md5: &str,
    score: i64,
    max_combo: i64,
    c300: i64,
    c100: i64,
    c50: i64,
    cmiss: i64,
    ckatu: i64,
    cgeki: i64,
    mods: u32,
    grade: &str,
    passed: bool,
) -> Result<(), &'static str> {
    if beatmap_md5.len() != 32 || !beatmap_md5.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid beatmap md5");
    }

    if (mods & (MOD_AUTOPLAY | MOD_CINEMA)) != 0 {
        return Err("prohibited replay/autoplay mods");
    }

    if (mods & (MOD_EZ | MOD_HR)) == (MOD_EZ | MOD_HR)
        || (mods & (MOD_DT | MOD_HT)) == (MOD_DT | MOD_HT)
        || ((mods & MOD_NF) != 0 && (mods & (MOD_SD | MOD_PF)) != 0)
    {
        return Err("impossible mod combination");
    }

    if !(0..=2_000_000_000).contains(&score) || max_combo < 0 {
        return Err("out-of-range score or combo");
    }

    if [c300, c100, c50, cmiss, ckatu, cgeki]
        .iter()
        .any(|&v| v < 0)
    {
        return Err("negative hit counts");
    }

    if !matches!(grade, "XH" | "X" | "SH" | "S" | "A" | "B" | "C" | "D" | "F") {
        return Err("invalid grade");
    }

    if passed {
        if grade == "F" {
            return Err("passed score cannot have grade F");
        }
        if c300 + c100 + c50 + cmiss <= 0 {
            return Err("passed score has zero objects");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anti_cheat_rejects_prohibited_and_invalid_scores() {
        let md5 = "233f55099932d0696a3ef192041bc30d";
        assert!(
            validate_score_sanity(md5, 500_000, 200, 150, 10, 0, 1, 5, 20, 8 | 16, "S", true)
                .is_ok()
        );
        assert!(validate_score_sanity(
            md5,
            500_000,
            200,
            150,
            10,
            0,
            1,
            5,
            20,
            MOD_AUTOPLAY,
            "X",
            true
        )
        .is_err());
        assert!(validate_score_sanity(
            md5,
            500_000,
            200,
            150,
            10,
            0,
            1,
            5,
            20,
            MOD_EZ | MOD_HR,
            "S",
            true
        )
        .is_err());
        assert!(validate_score_sanity(md5, -1, 200, 150, 10, 0, 1, 5, 20, 0, "S", true).is_err());
        assert!(validate_score_sanity(md5, 500_000, 200, 0, 0, 0, 0, 0, 0, 0, "S", true).is_err());
        assert!(has_unranked_mods(MOD_RELAX));
        assert!(has_unranked_mods(MOD_SCOREV2));
        assert!(!has_unranked_mods(8 | 16));
    }

    #[test]
    fn score_feed_payload_has_embed_without_secrets() {
        let event = ScoreFeedEvent {
            user_id: 2,
            username: "Player".to_string(),
            country: "TH".to_string(),
            beatmap_md5: "0123456789abcdef0123456789abcdef".to_string(),
            beatmap_display: "Artist - Title [Insane]".to_string(),
            set_id: 123,
            stars: 5.25,
            grade: "S".to_string(),
            mods: 8 | 128,
            pp: 210.4,
            accuracy: 98.76,
            max_combo: 1234,
            mode: 0,
            rx: true,
        };
        let payload = build_score_feed_payload(&event, Some("ALP"), 1, "https://example.invalid");
        let text = payload.to_string();
        assert!(text.contains("[ALP] Player (TH)"), "{text}");
        assert!(text.contains("new #1"), "{text}");
        assert!(text.contains("Artist - Title [Insane]"), "{text}");
        assert!(text.contains("210pp") && text.contains("98.76%"), "{text}");
        assert!(text.contains("RX"), "{text}");
        assert!(
            text.contains("assets.ppy.sh/beatmaps/123/covers/list.jpg"),
            "{text}"
        );
        assert!(
            text.contains("https://example.invalid/?beatmap=0123456789abcdef0123456789abcdef"),
            "{text}"
        );
        assert!(!text.contains("webhooks"), "{text}");
    }

    #[test]
    fn submitted_mode_must_match_beatmap_difficulty_mode_except_std_converts() {
        // osu!standard difficulties (mode 0) convert to every mode.
        for submitted in 0..=3 {
            assert!(beatmap_mode_permits_submission(0, submitted));
        }
        // Subsidiary difficulties only permit their own mode.
        for beatmap_mode in 1..=3_i64 {
            for submitted in 0..=3_i64 {
                assert_eq!(
                    beatmap_mode_permits_submission(beatmap_mode, submitted),
                    beatmap_mode == submitted,
                    "beatmap_mode={beatmap_mode} submitted={submitted}"
                );
            }
        }
    }
}
