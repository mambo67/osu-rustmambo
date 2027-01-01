use super::*;
#[derive(Debug, Clone, PartialEq)]
pub(in crate::bancho) struct WithArgs {
    pub acc: Option<f64>,
    pub misses: Option<u32>,
    pub combo: Option<u32>,
    pub mods: Option<u32>,
    pub mods_explicit_nm: bool,
}

fn is_valid_mod_token(token: &str) -> bool {
    matches!(
        token,
        "NF" | "EZ"
            | "TD"
            | "HD"
            | "HR"
            | "SD"
            | "DT"
            | "RX"
            | "HT"
            | "NC"
            | "FL"
            | "SO"
            | "AP"
            | "PF"
            | "4K"
            | "5K"
            | "6K"
            | "7K"
            | "8K"
            | "9K"
            | "FI"
            | "RN"
            | "MR"
            | "V2"
    )
}

pub(in crate::bancho) fn parse_with_args(args: &[String]) -> Result<WithArgs, String> {
    if args.is_empty() || args.len() > 4 {
        return Err("Invalid syntax: !with <acc/nmiss/combo/mods ...>".to_string());
    }
    let mut acc: Option<f64> = None;
    let mut misses: Option<u32> = None;
    let mut combo: Option<u32> = None;
    let mut mods: Option<u32> = None;
    let mut mods_explicit_nm = false;

    for raw in args {
        let lower = raw.trim().to_ascii_lowercase();
        if combo.is_none()
            && lower.ends_with('x')
            && !lower[..lower.len() - 1].is_empty()
            && lower[..lower.len() - 1].bytes().all(|b| b.is_ascii_digit())
        {
            combo = Some(
                lower[..lower.len() - 1]
                    .parse::<u32>()
                    .map_err(|_| "Invalid combo.".to_string())?,
            );
        } else if misses.is_none()
            && lower.ends_with('m')
            && !lower[..lower.len() - 1].is_empty()
            && lower[..lower.len() - 1].bytes().all(|b| b.is_ascii_digit())
        {
            misses = Some(
                lower[..lower.len() - 1]
                    .parse::<u32>()
                    .map_err(|_| "Invalid misscount.".to_string())?,
            );
        } else {
            let stripped = lower
                .strip_prefix('+')
                .unwrap_or(&lower)
                .strip_suffix('%')
                .unwrap_or(lower.strip_prefix('+').unwrap_or(&lower));
            let upper = stripped.to_ascii_uppercase();
            if mods.is_none()
                && !upper.is_empty()
                && upper.bytes().all(|b| b.is_ascii_alphabetic())
                && (upper == "NOMOD"
                    || (upper.len().is_multiple_of(2)
                        && (upper == "NM"
                            || upper.as_bytes().chunks(2).all(|pair| {
                                is_valid_mod_token(std::str::from_utf8(pair).unwrap_or(""))
                            }))))
            {
                if upper == "NM" || upper == "NOMOD" {
                    mods = Some(0);
                    mods_explicit_nm = true;
                } else {
                    mods = Some(parse_mods_str(&upper));
                }
            } else if acc.is_none()
                && stripped
                    .replace('.', "")
                    .bytes()
                    .all(|b| b.is_ascii_digit())
                && !stripped.is_empty()
            {
                let parsed: f64 = stripped
                    .parse()
                    .map_err(|_| format!("Unknown argument: {raw}"))?;
                if !parsed.is_finite() || !(0.0..=100.0).contains(&parsed) {
                    return Err("Invalid accuracy.".to_string());
                }
                acc = Some(parsed);
            } else {
                return Err(format!("Unknown argument: {raw}"));
            }
        }
    }

    Ok(WithArgs {
        acc,
        misses,
        combo,
        mods,
        mods_explicit_nm,
    })
}

pub(super) async fn resolve_context_beatmap(
    state: &AppState,
    token: &str,
    user_id: i32,
) -> Option<(osu_aio_core::BeatmapRecord, Option<std::path::PathBuf>, u8)> {
    let (last_np_id, last_np_mode, action_id, action_md5, action_mode) = state
        .sessions
        .get(token)
        .map(|s| {
            (
                s.last_np_beatmap_id,
                s.last_np_mode,
                s.action.beatmap_id,
                s.action.beatmap_md5.clone(),
                s.action.mode,
            )
        })
        .unwrap_or_default();

    let resolved = if let Some(bid) = last_np_id.filter(|&id| id > 0) {
        crate::beatmap_cache::ensure_beatmap_by_id(state, bid).await
    } else if action_id > 0 {
        crate::beatmap_cache::ensure_beatmap_by_id(state, action_id as i64).await
    } else if !action_md5.is_empty() {
        crate::beatmap_cache::ensure_beatmap(state, &action_md5).await
    } else {
        None
    };
    let _ = user_id;
    let (bm, path) = resolved?;
    let effective_mode = if bm.mode == 0 {
        last_np_mode.unwrap_or(action_mode).min(3)
    } else {
        bm.mode.clamp(0, 3) as u8
    };
    Some((bm, path, effective_mode))
}

pub(super) async fn cmd_maplink(ctx: &CommandCtx<'_>) -> String {
    // Priority: multiplayer room map -> spectating host map -> last /np or selected map
    let mut candidate: Option<(i64, String)> = ctx
        .state
        .mp_current_map(ctx.user_id)
        .map(|(id, md5)| (id as i64, md5));

    if candidate.is_none() {
        if let Some(host_id) = ctx.state.spectating.get(&ctx.user_id).map(|h| *h) {
            if let Some(host_tok) = ctx
                .state
                .user_tokens
                .get(&host_id)
                .map(|t| t.value().clone())
            {
                if let Some(s) = ctx.state.sessions.get(&host_tok) {
                    if s.action.beatmap_id > 0 || !s.action.beatmap_md5.is_empty() {
                        candidate =
                            Some((s.action.beatmap_id as i64, s.action.beatmap_md5.clone()));
                    }
                }
            }
        }
    }

    let resolved = if let Some((bid, md5)) = candidate {
        if bid > 0 {
            crate::beatmap_cache::ensure_beatmap_by_id(ctx.state, bid).await
        } else {
            crate::beatmap_cache::ensure_beatmap(ctx.state, &md5).await
        }
    } else {
        resolve_context_beatmap(ctx.state, ctx.token, ctx.user_id)
            .await
            .map(|(bm, path, _)| (bm, path))
    };

    let Some((bm, _)) = resolved else {
        return "No map found!".to_string();
    };
    format!(
        "[https://{}/d/{} {} - {} [{}]]",
        ctx.state.config.domain, bm.set_id, bm.artist, bm.title, bm.version
    )
}

pub(super) async fn cmd_with(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    let parsed = match parse_with_args(args) {
        Ok(p) => p,
        Err(msg) => return msg,
    };

    // Preserve multi-accuracy breakdown when only mods are supplied.
    if parsed.acc.is_none() && parsed.combo.is_none() && parsed.misses.is_none() {
        let mods = parsed.mods.unwrap_or(0);
        let (last_np, action_id, action_md5) = ctx
            .state
            .sessions
            .get(ctx.token)
            .map(|s| {
                (
                    s.last_np_beatmap_id,
                    s.action.beatmap_id,
                    s.action.beatmap_md5.clone(),
                )
            })
            .unwrap_or_default();
        return if let Some(beatmap_id) = last_np.filter(|id| *id > 0) {
            build_np_reply(ctx.state, ctx.token, Some(beatmap_id), Some(mods)).await
        } else if action_id > 0 {
            build_np_reply(ctx.state, ctx.token, Some(action_id as i64), Some(mods)).await
        } else if !action_md5.is_empty() {
            build_np_reply(ctx.state, ctx.token, None, Some(mods)).await
        } else {
            "Please /np a map first!".to_string()
        };
    }

    let Some((bm, osu_path, effective_mode)) =
        resolve_context_beatmap(ctx.state, ctx.token, ctx.user_id).await
    else {
        return "Please /np a map first!".to_string();
    };
    let Some(path) = osu_path else {
        return format!(
            "{} - {} [{}] ({:.2}★) — .osu file unavailable for PP calculation.",
            bm.artist, bm.title, bm.version, bm.stars
        );
    };

    let mods = parsed.mods.unwrap_or(0);
    let acc = parsed.acc.unwrap_or(100.0);
    let misses = parsed.misses.unwrap_or(0);
    let combo = parsed.combo;
    let _cpu = ctx.state.acquire_cpu_permit().await;
    let pp_result = tokio::task::spawn_blocking(move || {
        osu_aio_core::calculate_pp_for_mode_optional_combo(
            &path,
            effective_mode,
            mods,
            combo,
            acc,
            misses,
        )
    })
    .await
    .unwrap_or_else(|e| Err(CoreError::Pp(e.to_string())));

    match pp_result {
        Ok(res) => {
            let mut fields = Vec::new();
            if parsed.mods.is_some() {
                fields.push(if parsed.mods_explicit_nm {
                    "NM".to_string()
                } else {
                    format_mods(mods)
                });
            }
            if let Some(m) = parsed.misses.filter(|&m| m > 0) {
                fields.push(format!("{m}m"));
            }
            if let Some(c) = parsed.combo {
                fields.push(format!("{c}x"));
            }
            if let Some(a) = parsed.acc {
                fields.push(format!("{a:.2}%"));
            }
            let summary = fields.join(" ");
            format!(
                "[https://{}/b/{} {} - {} [{}]] {summary}: {:.2}pp ({:.2}★)",
                ctx.state.config.domain, bm.id, bm.artist, bm.title, bm.version, res.pp, res.stars
            )
        }
        Err(e) => format!(
            "Failed to calculate PP for {} - {}: {e}",
            bm.artist, bm.title
        ),
    }
}

pub(super) async fn cmd_request(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if ctx.is_restricted() {
        return "Restricted accounts cannot submit rank requests.".to_string();
    }
    if !args.is_empty() {
        return "Invalid syntax: !request".to_string();
    }
    let Some((bm, _, _)) = resolve_context_beatmap(ctx.state, ctx.token, ctx.user_id).await else {
        return "Please /np a map first!".to_string();
    };
    if bm.status != 0 {
        return "Only pending maps may be requested for status change.".to_string();
    }
    if ctx
        .state
        .db
        .has_pending_rank_request(&bm.md5)
        .await
        .unwrap_or(false)
    {
        return "There is already an active nomination request for that map.".to_string();
    }
    match ctx
        .state
        .db
        .create_rank_request(&bm.md5, ctx.user_id as i64, 2, "In-game !request")
        .await
    {
        Ok(_) => "Request submitted.".to_string(),
        Err(e) => {
            warn!("failed to submit in-game rank request: {e}");
            "Failed to submit request.".to_string()
        }
    }
}

pub(super) async fn build_np_reply(
    state: &AppState,
    token: &str,
    beatmap_id: Option<i64>,
    mods_override: Option<u32>,
) -> String {
    let (session_md5, session_id, session_mods, session_mode) = state
        .sessions
        .get(token)
        .map(|s| {
            (
                s.action.beatmap_md5.clone(),
                s.action.beatmap_id,
                s.action.mods,
                s.action.mode,
            )
        })
        .unwrap_or_default();

    let mods = mods_override.unwrap_or(session_mods);

    let resolved = if let Some(bid) = beatmap_id {
        crate::beatmap_cache::ensure_beatmap_by_id(state, bid).await
    } else if !session_md5.is_empty() {
        crate::beatmap_cache::ensure_beatmap(state, &session_md5).await
    } else if session_id > 0 {
        crate::beatmap_cache::ensure_beatmap_by_id(state, session_id as i64).await
    } else {
        None
    };

    let Some((bm, osu_path)) = resolved else {
        return "Could not find beatmap metadata. Select a beatmap or share a /np link."
            .to_string();
    };
    let effective_mode = if bm.mode == 0 && session_mode <= 3 {
        session_mode
    } else {
        bm.mode.clamp(0, 3) as u8
    };
    if bm.id > 0 {
        if let Some(mut session) = state.sessions.get_mut(token) {
            session.last_np_beatmap_id = Some(bm.id);
            session.last_np_mode = Some(effective_mode);
        }
    }

    let Some(path) = osu_path else {
        return format!(
            "{} - {} [{}] ({:.2}★) — .osu file unavailable for PP calculation.",
            bm.artist, bm.title, bm.version, bm.stars
        );
    };

    let _cpu = state.acquire_cpu_permit().await;
    let pp_result = tokio::task::spawn_blocking(move || {
        osu_aio_core::calculate_pp_breakdown_for_mode(&path, effective_mode, mods)
    })
    .await
    .unwrap_or_else(|e| Err(CoreError::Pp(e.to_string())));
    match pp_result {
        Ok(pp) => format!(
            "[https://osu.ppy.sh/b/{} {} - {} [{}]] {} ({:.2}★) | 100%: {:.0}pp | 99%: {:.0}pp | 98%: {:.0}pp | 95%: {:.0}pp",
            bm.id,
            bm.artist,
            bm.title,
            bm.version,
            format_mods(mods),
            pp.stars,
            pp.pp_100,
            pp.pp_99,
            pp.pp_98,
            pp.pp_95
        ),
        Err(e) => format!("Failed to calculate PP for {} - {}: {e}", bm.artist, bm.title),
    }
}
