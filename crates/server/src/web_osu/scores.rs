use super::*;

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

    let beatmap_md5 = q.c.unwrap_or_default().trim().to_ascii_lowercase();
    if !(beatmap_md5.len() == 32 && beatmap_md5.bytes().all(|b| b.is_ascii_hexdigit())) {
        return (StatusCode::OK, "-1|false").into_response();
    }

    let mode = q.m.unwrap_or(0).clamp(0, 3);
    let cached = state
        .db
        .get_beatmap_by_md5(&beatmap_md5)
        .await
        .ok()
        .flatten();
    let beatmap = match cached {
        Some(bm) if bm.id > 0 && bm.title != "Unknown Title" => Some(bm),
        other => match user.as_ref() {
            Some(u) if state.allow_mirror_request(u.id).await => {
                beatmap_cache::ensure_beatmap(&state, &beatmap_md5)
                    .await
                    .map(|(b, _)| b)
                    .or(other)
            }
            _ => other,
        },
    };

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
    let available = crate::replay_availability::check(
        &state.config.data_dir,
        rows.iter().map(|s| (s.id, s.replay_hash.as_deref())),
    )
    .await;
    let personal_best = rows
        .iter()
        .find(|s| Some(s.user_id) == requester)
        .map(|s| format_osu_score_line(s, available.contains(&s.id)))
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
        out.push_str(&format_osu_score_line(s, available.contains(&s.id)));
        out.push('\n');
    }

    (StatusCode::OK, out).into_response()
}

fn format_osu_score_line(s: &BeatmapScoreEntry, available: bool) -> String {
    let has_replay = u8::from(available);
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

const MAX_SUBMIT_REPLAY_BYTES: usize = 10 * 1024 * 1024; // 10 MiB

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

    loop {
        let next = multipart.next_field().await;
        let field = match next {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(err) => {
                warn!("rejected malformed or oversized multipart score submission: {err}");
                state
                    .scores_rejected_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let status = if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    StatusCode::PAYLOAD_TOO_LARGE
                } else {
                    StatusCode::BAD_REQUEST
                };
                return (status, "error: no").into_response();
            }
        };
        let name = field.name().unwrap_or_default().to_string();
        let has_filename = field.file_name().is_some();

        match name.as_str() {
            "score" if has_filename => match field.bytes().await {
                Ok(bytes) => {
                    if bytes.len() > MAX_SUBMIT_REPLAY_BYTES {
                        warn!(
                            size = bytes.len(),
                            "rejected oversized replay upload on submit_score"
                        );
                        state
                            .scores_rejected_total
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        return (StatusCode::PAYLOAD_TOO_LARGE, "error: no").into_response();
                    }
                    replay_bytes = Some(bytes.to_vec());
                }
                Err(err) => {
                    warn!("failed reading replay multipart field: {err}");
                    state
                        .scores_rejected_total
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return (StatusCode::BAD_REQUEST, "error: no").into_response();
                }
            },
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

    // Duplicate detection is atomic inside save_score_and_update_stats.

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
        let expected_md5 = beatmap_md5.clone();
        state
            .pp_calc_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pp_start = std::time::Instant::now();
        let pp_result = {
            let _cpu = state.acquire_cpu_permit().await;
            let hits = osu_aio_core::PpHitResults {
                n300: count_300 as u32,
                n100: count_100 as u32,
                n50: count_50 as u32,
                n_geki: count_geki as u32,
                n_katu: count_katu as u32,
                misses: count_miss as u32,
                legacy_total_score: Some(score),
            };
            tokio::task::spawn_blocking(move || {
                let checked =
                    osu_aio_core::CheckedBeatmap::from_file_verified(&pp_path, &expected_md5)
                        .map_err(|e| osu_aio_core::CoreError::Pp(e.to_string()))?;
                let summary = checked.calculate_for_mode_with_hits(
                    mode as u8,
                    mods as u32,
                    max_combo as u32,
                    hits,
                )?;
                Ok::<_, osu_aio_core::CoreError>((std::sync::Arc::new(checked), summary))
            })
            .await
            .unwrap_or_else(|e| Err(osu_aio_core::CoreError::Pp(e.to_string())))
        };
        state.pp_calc_duration_ms_sum.fetch_add(
            pp_start.elapsed().as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        match pp_result {
            Ok((checked, summary)) => {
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
                        let checked = std::sync::Arc::clone(&checked);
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
                            osu_aio_core::simulate_replay_against_checked_beatmap(
                                &verified_owned,
                                &checked,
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

    let ranking_eligible = passed
        && matches!(beatmap_status, 2 | 3)
        && if is_std_rx {
            is_score_rx_ranking_eligible(mode, 2, mods, &verification_status)
        } else {
            is_score_ranking_eligible(mode, 2, mods, &verification_status)
        };
    let medal_input = MedalScoreInput {
        passed,
        count_miss,
        grade: grade.clone(),
        pp,
        stars: beatmap_stars,
        mods,
        ranking_eligible,
        verification_status: verification_status.clone(),
    };

    // Stage replay durably before DB commit; failure rejects a passed
    // verified-replay submission instead of committing without replay.
    let replays_dir = PathBuf::from(&state.config.data_dir).join("replays");
    let commit_attempted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut owned_staged: Option<OwnedStagedFile> = if passed {
        if let Some(bytes) = &verified_replay_bytes {
            #[cfg(test)]
            test_hooks::hit_before_stage().await;
            #[cfg(osu_test_failpoints)]
            osu_aio_core::failpoints::hit("before_stage");
            match stage_replay_for_request(
                replays_dir.clone(),
                replay_hash.clone(),
                bytes.clone(),
                commit_attempted.clone(),
            )
            .await
            {
                Ok(owned) => Some(owned),
                Err(msg) => {
                    warn!(username = %user.username, error = %msg, "replay staging failed; rejecting submission");
                    state
                        .scores_rejected_total
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return (StatusCode::INTERNAL_SERVER_ERROR, "error: no").into_response();
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    let outcome = {
        #[cfg(test)]
        test_hooks::hit_after_stage_before_db().await;
        #[cfg(osu_test_failpoints)]
        if owned_staged.is_some() {
            osu_aio_core::failpoints::hit("after_stage_before_db");
        }
        match state
            .db
            .save_score_and_update_stats_with_medals_and_commit_flag(
                &NewScoreInput {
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
                },
                Some(&medal_input),
                &commit_attempted,
            )
            .await
        {
            Ok(o) => o,
            Err(e) => {
                // `OwnedStagedFile::drop` cleans up iff commit was NOT attempted,
                // and preserves staged evidence if commit outcome is ambiguous.
                drop(owned_staged);
                warn!("failed to save submitted score: {e}");
                state
                    .scores_rejected_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return (StatusCode::INTERNAL_SERVER_ERROR, "error: no").into_response();
            }
        }
    };

    if outcome.duplicate {
        if outcome.duplicate_repair_eligible {
            if let (Some(owned), Some(expected_hash)) = (owned_staged.take(), &replay_hash) {
                #[cfg(osu_test_failpoints)]
                osu_aio_core::failpoints::hit("during_duplicate_repair_before_publish");
                finalize_replay_locked(
                    &state,
                    &replays_dir,
                    outcome.score_id,
                    owned,
                    expected_hash.clone(),
                    true,
                )
                .await;
            }
        }
        // Non-repair duplicate drops `owned_staged`, cleaning up only our own staged file.
        drop(owned_staged);
        warn!(username = %user.username, "rejected duplicate score submission (atomic)");
        state
            .scores_rejected_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return (StatusCode::OK, "error: no").into_response();
    }
    if let (Some(mut owned), Some(expected_hash)) = (owned_staged.take(), &replay_hash) {
        // DB commit succeeded: preserve staged evidence on any subsequent cancellation.
        owned.preserve();
        #[cfg(test)]
        test_hooks::hit_after_db_commit_before_publish().await;
        #[cfg(osu_test_failpoints)]
        osu_aio_core::failpoints::hit("after_db_commit_before_publish");
        finalize_replay_locked(
            &state,
            &replays_dir,
            outcome.score_id,
            owned,
            expected_hash.clone(),
            false,
        )
        .await;
    }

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
    // Medals are now evaluated and persisted atomically inside save_score_and_update_stats_with_medals.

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
        old_ts = outcome.old_total_score,
        new_ts = outcome.stats.total_score,
        old_pp = outcome.old_pp,
        new_pp = outcome.new_pp,
        score_id = outcome.score_id,
    );

    (StatusCode::OK, response_body).into_response()
}

/// One ranking-eligible new PB considered for the Discord score feed.
pub(super) struct ScoreFeedEvent {
    pub(super) user_id: i64,
    pub(super) username: String,
    pub(super) country: String,
    pub(super) beatmap_md5: String,
    pub(super) beatmap_display: String,
    pub(super) set_id: i64,
    pub(super) stars: f64,
    pub(super) grade: String,
    pub(super) mods: i64,
    pub(super) pp: f64,
    pub(super) accuracy: f64,
    pub(super) max_combo: i64,
    pub(super) mode: i64,
    pub(super) rx: bool,
}

/// Builds the Discord embed payload. Pure function for unit testing; the
/// webhook URL itself is never part of the payload or any log line.
pub(super) fn build_score_feed_payload(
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
    let meets_pp = min_pp > 0.0 && event.pp >= min_pp;
    if !is_number_one && !meets_pp {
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

pub(super) const MOD_EZ: u32 = 1 << 1;
const MOD_NF: u32 = 1 << 0;
pub(super) const MOD_HR: u32 = 1 << 4;
const MOD_SD: u32 = 1 << 5;
const MOD_DT: u32 = 1 << 6;
pub(super) const MOD_RELAX: u32 = 1 << 7;
const MOD_HT: u32 = 1 << 8;
pub(super) const MOD_AUTOPLAY: u32 = 1 << 11;
const MOD_AUTOPILOT: u32 = 1 << 13;
const MOD_PF: u32 = 1 << 14;
const MOD_CINEMA: u32 = 1 << 22;
const MOD_TARGET: u32 = 1 << 23;
pub(super) const MOD_SCOREV2: u32 = 1 << 29;

pub(super) fn has_unranked_mods(mods: u32) -> bool {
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
pub(super) fn beatmap_mode_permits_submission(beatmap_mode: i64, submitted_mode: i64) -> bool {
    beatmap_mode == 0 || beatmap_mode == submitted_mode
}

#[allow(clippy::too_many_arguments)]
pub(super) fn validate_score_sanity(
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

use crate::replay_availability::OwnedStagedFile;

pub(super) async fn stage_replay_for_request(
    replays_dir: PathBuf,
    replay_hash: Option<String>,
    bytes: Vec<u8>,
    commit_attempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<OwnedStagedFile, String> {
    #[cfg(test)]
    test_hooks::record_commit_arc(std::sync::Arc::downgrade(&commit_attempted));
    let stage_jh = tokio::task::spawn_blocking(move || {
        crate::replay_availability::stage_replay_payload_owned(
            &replays_dir,
            replay_hash.as_deref(),
            &bytes,
            commit_attempted,
        )
    });
    #[cfg(test)]
    test_hooks::hit_before_stage_join_poll(&stage_jh).await;
    match stage_jh.await {
        Ok(Ok(owned)) => {
            #[cfg(osu_test_failpoints)]
            osu_aio_core::failpoints::hit("after_worker_return_before_handler_use");
            Ok(owned)
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// Runs replay publication, journal management, and owned-staged cleanup while
/// holding the per-score lock so concurrent submissions for the same score cannot
/// race on `.pending` evidence. For duplicate repairs, cancellation while awaiting
/// the lock OR before ownership transfer into the blocking task cleans up ONLY this
/// request's own staged file. The [`OwnedStagedFile`] guard itself is moved directly
/// into the blocking worker so there is zero unowned `PathBuf` window.
async fn finalize_replay_locked(
    state: &AppState,
    replays_dir: &std::path::Path,
    score_id: i64,
    owned_staged: OwnedStagedFile,
    expected_hash: String,
    is_repair: bool,
) {
    #[cfg(test)]
    test_hooks::hit_before_lock_acquire().await;
    let lock = state.acquire_replay_score_lock(score_id);
    let lock_guard = match lock.clone().try_lock_owned() {
        Ok(g) => g,
        Err(_) => {
            #[cfg(test)]
            test_hooks::LOCK_WAITERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            #[cfg(test)]
            test_hooks::hit_waiting_for_lock().await;
            lock.lock_owned().await
        }
    };
    #[cfg(test)]
    test_hooks::hit_after_lock_acquire_before_spawn().await;
    // Move the RAII guard itself into the blocking task, which runs to completion
    // even if the HTTP request future is dropped after spawn.
    let rep_dir = replays_dir.to_path_buf();
    let res = tokio::task::spawn_blocking(move || {
        let _guard = lock_guard;
        // Declare after `_guard` so `OwnedStagedFile` always drops before
        // the per-score lock is released (including during unwind).
        let mut owned_staged = owned_staged;
        let staged = owned_staged
            .path()
            .expect("owned staged path present")
            .to_path_buf();
        let outcome = crate::replay_availability::finalize_replay_for_score_locked(
            &rep_dir,
            score_id,
            &staged,
            &expected_hash,
        );
        owned_staged.disarm_handled();
        outcome
    });
    #[cfg(test)]
    test_hooks::hit_after_spawn_transferred().await;
    let res = res.await;

    let result = match res {
        Ok(r) => r,
        Err(e) => {
            warn!(
                score_id,
                is_repair,
                error = %e,
                "replay finalize worker failed"
            );
            return;
        }
    };

    match &result.publish {
        crate::replay_availability::ReplayPublishOutcome::Created => {
            if is_repair {
                info!(score_id, "repaired missing replay on duplicate submission");
            }
        }
        crate::replay_availability::ReplayPublishOutcome::AlreadyMatching => {}
        crate::replay_availability::ReplayPublishOutcome::Conflict => {
            warn!(
                score_id,
                is_repair,
                kept_owned_staged = result.kept_owned_staged,
                "replay publish conflicted; existing destination preserved"
            );
        }
        crate::replay_availability::ReplayPublishOutcome::IoError(e) => {
            warn!(
                score_id,
                is_repair,
                kept_owned_staged = result.kept_owned_staged,
                error = %e,
                "replay publish io error; existing destination preserved"
            );
        }
    }
    if let Some(jw) = &result.journal_write {
        match jw {
            crate::replay_availability::PendingJournalOutcome::Written
            | crate::replay_availability::PendingJournalOutcome::ExistingValidPreserved => {}
            crate::replay_availability::PendingJournalOutcome::UnsafeTarget => {
                warn!(
                    score_id,
                    is_repair,
                    kept_owned_staged = result.kept_owned_staged,
                    "replay journal target unsafe; existing target untouched"
                );
            }
            crate::replay_availability::PendingJournalOutcome::IoError(e) => {
                warn!(
                    score_id,
                    is_repair,
                    kept_owned_staged = result.kept_owned_staged,
                    error = %e,
                    "replay journal write failed"
                );
            }
        }
    }
    if let Some(jc) = &result.journal_cleanup {
        match jc {
            crate::replay_availability::JournalCleanupOutcome::Removed
            | crate::replay_availability::JournalCleanupOutcome::NotPresent => {}
            crate::replay_availability::JournalCleanupOutcome::SkippedUnsafeOrUnverified => {
                warn!(
                    score_id,
                    is_repair,
                    "replay journal cleanup skipped because target was unsafe or unverified"
                );
            }
            crate::replay_availability::JournalCleanupOutcome::IoError(e) => {
                warn!(
                    score_id,
                    is_repair,
                    error = %e,
                    "replay journal cleanup failed"
                );
            }
        }
    }
    if let Some(e) = &result.staged_cleanup_error {
        warn!(score_id, is_repair, error = %e, "staged replay cleanup failed");
    }
}

#[cfg(test)]
pub(super) mod test_hooks {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Mutex, OnceLock};
    use tokio::sync::oneshot;

    type AsyncHookFn = Box<dyn FnOnce() -> (oneshot::Sender<()>, oneshot::Receiver<()>) + Send>;

    #[derive(Default)]
    struct State {
        before_stage: Option<AsyncHookFn>,
        before_stage_join_poll: Option<(oneshot::Sender<()>, oneshot::Receiver<()>, bool)>,
        after_stage_before_db: Option<AsyncHookFn>,
        after_db_commit_before_publish: Option<AsyncHookFn>,
        before_lock_acquire: Option<AsyncHookFn>,
        waiting_for_lock: Option<AsyncHookFn>,
        after_lock_acquire_before_spawn: Option<AsyncHookFn>,
        after_spawn_transferred: Option<AsyncHookFn>,
        commit_arcs: Vec<std::sync::Weak<std::sync::atomic::AtomicBool>>,
    }

    pub(crate) static LOCK_WAITERS: AtomicUsize = AtomicUsize::new(0);

    fn state() -> &'static Mutex<State> {
        static S: OnceLock<Mutex<State>> = OnceLock::new();
        S.get_or_init(|| Mutex::new(State::default()))
    }

    pub(crate) fn clear() {
        *state().lock().unwrap_or_else(|e| e.into_inner()) = State::default();
        crate::replay_availability::test_hooks::reset_owned_guard_tracking();
        LOCK_WAITERS.store(0, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn record_commit_arc(w: std::sync::Weak<std::sync::atomic::AtomicBool>) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .commit_arcs
            .push(w);
    }

    pub(crate) fn live_stage_arc_count() -> usize {
        crate::replay_availability::test_hooks::live_guard_probes()
    }

    pub(crate) fn recorded_stage_arc_count() -> usize {
        crate::replay_availability::test_hooks::recorded_guard_probes()
    }

    pub(crate) fn live_owned_guards() -> usize {
        crate::replay_availability::test_hooks::LIVE_OWNED_STAGED_GUARDS
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn dropped_cleaned() -> usize {
        crate::replay_availability::test_hooks::DROPPED_CLEANED
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn dropped_preserved() -> usize {
        crate::replay_availability::test_hooks::DROPPED_PRESERVED
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn live_commit_arc_count() -> usize {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .commit_arcs
            .iter()
            .filter(|w| w.upgrade().is_some())
            .count()
    }

    pub(crate) fn arm_before_stage_join_poll(
        wait_finished: bool,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (atx, arx) = oneshot::channel();
        let (rtx, rrx) = oneshot::channel();
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_stage_join_poll = Some((atx, rrx, wait_finished));
        (arx, rtx)
    }

    pub(crate) async fn hit_before_stage_join_poll<T>(jh: &tokio::task::JoinHandle<T>) {
        let entry = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_stage_join_poll
            .take();
        if let Some((atx, rrx, wait_finished)) = entry {
            if wait_finished {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !jh.is_finished() && std::time::Instant::now() < deadline {
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
            }
            let _ = atx.send(());
            let _ = rrx.await;
        }
    }

    macro_rules! hook_pair {
        ($arm:ident, $hit:ident, $field:ident) => {
            pub(crate) fn $arm() -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
                let (atx, arx) = oneshot::channel();
                let (rtx, rrx) = oneshot::channel();
                state().lock().unwrap_or_else(|e| e.into_inner()).$field =
                    Some(Box::new(move || (atx, rrx)));
                (arx, rtx)
            }
            pub(crate) async fn $hit() {
                let f = state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .$field
                    .take();
                if let Some(f) = f {
                    let (atx, rrx) = f();
                    let _ = atx.send(());
                    let _ = rrx.await;
                }
            }
        };
    }

    hook_pair!(arm_before_stage, hit_before_stage, before_stage);
    hook_pair!(
        arm_after_stage_before_db,
        hit_after_stage_before_db,
        after_stage_before_db
    );
    hook_pair!(
        arm_after_db_commit_before_publish,
        hit_after_db_commit_before_publish,
        after_db_commit_before_publish
    );
    hook_pair!(
        arm_before_lock_acquire,
        hit_before_lock_acquire,
        before_lock_acquire
    );
    hook_pair!(arm_waiting_for_lock, hit_waiting_for_lock, waiting_for_lock);
    hook_pair!(
        arm_after_lock_acquire_before_spawn,
        hit_after_lock_acquire_before_spawn,
        after_lock_acquire_before_spawn
    );
    hook_pair!(
        arm_after_spawn_transferred,
        hit_after_spawn_transferred,
        after_spawn_transferred
    );
}
