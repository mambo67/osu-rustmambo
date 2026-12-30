use super::*;

#[derive(Debug, Clone, PartialEq)]
pub(in crate::bancho) struct WithArgs {
    pub acc: Option<f64>,
    pub misses: Option<u32>,
    pub combo: Option<u32>,
    pub mods: Option<u32>,
    pub mods_explicit_nm: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::bancho) enum TopModeChoice {
    Ranked {
        mode: i64,
        rx: bool,
        label: &'static str,
    },
    Impossible,
    Unranked(&'static str),
}

pub(in crate::bancho) fn parse_top_mode(raw: &str) -> Option<TopModeChoice> {
    match raw.to_ascii_lowercase().as_str() {
        "vn!std" => Some(TopModeChoice::Ranked {
            mode: 0,
            rx: false,
            label: "vn!std",
        }),
        "vn!taiko" => Some(TopModeChoice::Ranked {
            mode: 1,
            rx: false,
            label: "vn!taiko",
        }),
        "vn!catch" => Some(TopModeChoice::Ranked {
            mode: 2,
            rx: false,
            label: "vn!catch",
        }),
        "vn!mania" => Some(TopModeChoice::Ranked {
            mode: 3,
            rx: false,
            label: "vn!mania",
        }),
        "rx!std" => Some(TopModeChoice::Ranked {
            mode: 0,
            rx: true,
            label: "rx!std",
        }),
        "rx!mania" | "ap!taiko" | "ap!catch" | "ap!mania" => Some(TopModeChoice::Impossible),
        "rx!taiko" => Some(TopModeChoice::Unranked("rx!taiko")),
        "rx!catch" => Some(TopModeChoice::Unranked("rx!catch")),
        "ap!std" => Some(TopModeChoice::Unranked("ap!std")),
        _ => None,
    }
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

pub(super) fn cmd_roll(username: &str, args: &[String]) -> String {
    let max: u128 = match args.first() {
        Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse::<u128>().unwrap_or(100).min(0x7FFF)
        }
        _ => 100,
    };
    if max == 0 {
        return "Roll what?".to_string();
    }
    let roll = (Uuid::new_v4().as_u128() % max) + 1;
    format!("{username} rolls {roll} points!")
}

pub(super) async fn cmd_block(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    let name = args.join(" ");
    if name.trim().is_empty() {
        return "Usage: !block <username>".to_string();
    }
    let Some(target) = ctx
        .state
        .db
        .get_user_by_name(name.trim())
        .await
        .ok()
        .flatten()
    else {
        return "User not found.".to_string();
    };
    if target.id == 1 || target.id as i32 == ctx.user_id {
        return "What?".to_string();
    }
    let Some(mut session) = ctx.state.sessions.get_mut(ctx.token) else {
        return "Session not found.".to_string();
    };
    if session.blocked_users.contains(&(target.id as i32)) {
        return format!("{} already blocked!", target.username);
    }
    if session.blocked_users.len() >= 200 {
        return "Block list is full (200 users max).".to_string();
    }
    session.blocked_users.insert(target.id as i32);
    format!("Added {} to blocked users.", target.username)
}

pub(super) async fn cmd_unblock(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    let name = args.join(" ");
    if name.trim().is_empty() {
        return "Usage: !unblock <username>".to_string();
    }
    let Some(target) = ctx
        .state
        .db
        .get_user_by_name(name.trim())
        .await
        .ok()
        .flatten()
    else {
        return "User not found.".to_string();
    };
    if target.id == 1 || target.id as i32 == ctx.user_id {
        return "What?".to_string();
    }
    let Some(mut session) = ctx.state.sessions.get_mut(ctx.token) else {
        return "Session not found.".to_string();
    };
    if !session.blocked_users.remove(&(target.id as i32)) {
        return format!("{} not blocked!", target.username);
    }
    format!("Removed {} from blocked users.", target.username)
}

pub(super) async fn cmd_reconnect(ctx: &CommandCtx<'_>, args: &[String]) -> Option<CommandReply> {
    if args.is_empty() {
        ctx.state.schedule_reconnect(ctx.user_id, None);
        return Some(CommandReply::silent());
    }
    if !ctx.is_active_admin() {
        return Some(CommandReply::hidden(
            "Permission denied: admin or owner required.",
        ));
    }
    let target_name = args.join(" ");
    let Some(target_id) = ctx.state.find_online_user_id(&target_name) else {
        return Some(CommandReply::hidden("Player not found."));
    };
    ctx.state.schedule_reconnect(target_id, None);
    Some(CommandReply::hidden(format!("Reconnecting {target_name}.")))
}

pub(super) async fn cmd_changename(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_supporter() {
        return "Permission denied: supporter role required.".to_string();
    }
    let raw_name = args.join(" ");
    if raw_name.trim().is_empty() {
        return "Usage: !changename <new_name>".to_string();
    }
    match ctx
        .state
        .db
        .change_username_atomic(ctx.user_id as i64, &raw_name)
        .await
    {
        Ok(updated) => {
            ctx.state.schedule_reconnect(
                ctx.user_id,
                Some(&format!(
                    "Your username has been changed to {}!",
                    updated.username
                )),
            );
            format!(
                "Your username has been changed to {}! Reconnecting...",
                updated.username
            )
        }
        Err(CoreError::Validation(msg)) => msg,
        Err(e) => {
            warn!("changename failed for user {}: {e}", ctx.user_id);
            "Failed to change username.".to_string()
        }
    }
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

/// Splits `[username] [rx]` arguments: a standalone `rx` token selects the
/// Relax ruleset, the remaining tokens form the (possibly spaced) username.
fn parse_target_args(args: &[String]) -> (Option<String>, bool) {
    let mut rx = false;
    let mut name_parts: Vec<&str> = Vec::new();
    for arg in args {
        if arg.eq_ignore_ascii_case("rx") {
            rx = true;
        } else {
            name_parts.push(arg);
        }
    }
    let name = name_parts.join(" ");
    (if name.is_empty() { None } else { Some(name) }, rx)
}

async fn resolve_command_target(
    ctx: &CommandCtx<'_>,
    args: &[String],
) -> Result<(i64, String, bool), String> {
    let (name, rx) = parse_target_args(args);
    match name {
        None => Ok((ctx.user_id as i64, ctx.username.to_string(), rx)),
        Some(name) => resolve_named_user(ctx, &name)
            .await
            .map(|u| (u.id, u.username, rx)),
    }
}

async fn resolve_named_user(
    ctx: &CommandCtx<'_>,
    name: &str,
) -> Result<osu_aio_core::UserRecord, String> {
    let Some(user) = ctx.state.db.get_user_by_name(name).await.ok().flatten() else {
        return Err(format!("User not found: {name}"));
    };
    if user.id == 1 {
        return Err(format!("User not found: {name}"));
    }
    // Never reveal restricted non-self users to non-staff callers.
    if user.restricted != 0 && user.id != ctx.user_id as i64 && !ctx.is_active_admin() {
        return Err("Player not found.".to_string());
    }
    Ok(user)
}

pub(super) async fn cmd_recent(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    let (target_id, target_name, rx) = match resolve_command_target(ctx, args).await {
        Ok(v) => v,
        Err(msg) => return msg,
    };
    match ctx.state.db.get_latest_score(target_id, rx).await {
        Ok(Some(s)) => {
            let status = if rx {
                "RX"
            } else if s.ranking_eligible {
                "Ranked"
            } else {
                "Unranked"
            };
            let title_display = match ctx
                .state
                .db
                .get_beatmap_by_md5(&s.beatmap_md5)
                .await
                .ok()
                .flatten()
            {
                Some(bm) if bm.id > 0 => format!(
                    "[https://{}/b/{} {} - {} [{}]]",
                    ctx.state.config.domain, bm.id, bm.artist, bm.title, bm.version
                ),
                _ => format!("{} [{}]", s.beatmap_title, s.beatmap_version),
            };
            format!(
                "{target_name} recent{}: {title_display} {} | {} {:.2}% {}x | {:.0}pp ({status})",
                if rx { " (RX)" } else { "" },
                format_mods(s.mods as u32),
                s.grade,
                s.accuracy,
                s.max_combo,
                s.pp
            )
        }
        Ok(None) => format!(
            "{target_name} has no {} scores yet.",
            if rx { "Relax" } else { "recent" }
        ),
        Err(_) => "Could not load recent score.".to_string(),
    }
}

pub(super) async fn cmd_top(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    // Akatsuki syntax: `!top <mode> [player]` when first arg contains `!`.
    if let Some(first) = args.first().filter(|s| s.contains('!')) {
        let Some(choice) = parse_top_mode(first) else {
            return "Valid gamemodes: vn!std, vn!taiko, vn!catch, vn!mania, rx!std.".to_string();
        };
        let (mode, rx, label) = match choice {
            TopModeChoice::Ranked { mode, rx, label } => (mode, rx, label),
            TopModeChoice::Impossible => return "Impossible gamemode combination.".to_string(),
            TopModeChoice::Unranked(m) => return format!("No ranked leaderboard for {m}."),
        };
        let (target_id, target_name) = if args.len() >= 2 {
            let name = args[1..].join(" ");
            match resolve_named_user(ctx, &name).await {
                Ok(u) => (u.id, u.username),
                Err(msg) => return msg,
            }
        } else {
            (ctx.user_id as i64, ctx.username.to_string())
        };
        return match ctx
            .state
            .db
            .get_user_top_scores_for_ruleset(target_id, mode, rx, 10)
            .await
        {
            Ok(scores) if !scores.is_empty() => {
                let mut lines = vec![format!(
                    "{target_name} top plays ({label}) — Top {}:",
                    scores.len()
                )];
                for (i, s) in scores.iter().enumerate() {
                    let link = match ctx
                        .state
                        .db
                        .get_beatmap_by_md5(&s.beatmap_md5)
                        .await
                        .ok()
                        .flatten()
                    {
                        Some(bm) if bm.id > 0 => format!(
                            "[https://{}/b/{} {} - {} [{}]]",
                            ctx.state.config.domain, bm.id, bm.artist, bm.title, bm.version
                        ),
                        _ => format!("{} [{}]", s.beatmap_title, s.beatmap_version),
                    };
                    lines.push(format!(
                        "{}. ({:.2}pp) {link} {} {:.2}%",
                        i + 1,
                        s.pp,
                        format_mods(s.mods as u32),
                        s.accuracy
                    ));
                }
                lines.join("\n")
            }
            Ok(_) => format!("{target_name} has no ranking-eligible {label} plays yet."),
            Err(_) => "Could not load top plays.".to_string(),
        };
    }

    // Backward-compatible RustMambo syntax: `!top [user] [rx]`.
    let (target_id, target_name, rx) = match resolve_command_target(ctx, args).await {
        Ok(v) => v,
        Err(msg) => return msg,
    };
    match ctx
        .state
        .db
        .get_user_top_scores_for_ruleset(target_id, 0, rx, 3)
        .await
    {
        Ok(scores) if !scores.is_empty() => {
            let plays: Vec<String> = scores
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    format!(
                        "#{} {} [{}] {} {:.2}% {:.0}pp",
                        i + 1,
                        s.beatmap_title,
                        s.beatmap_version,
                        format_mods(s.mods as u32),
                        s.accuracy,
                        s.pp
                    )
                })
                .collect();
            format!(
                "{target_name} top plays{}: {}",
                if rx { " (RX)" } else { "" },
                plays.join(" | ")
            )
        }
        Ok(_) => format!(
            "{target_name} has no ranking-eligible {} plays yet.",
            if rx { "Relax" } else { "osu!standard" }
        ),
        Err(_) => "Could not load top plays.".to_string(),
    }
}

pub(super) async fn cmd_stats(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    let (target_id, target_name, rx) = match resolve_command_target(ctx, args).await {
        Ok(v) => v,
        Err(msg) => return msg,
    };
    let user = ctx.state.db.get_user_by_id(target_id).await.ok().flatten();
    let country = user.map(|u| u.country).unwrap_or_else(|| "XX".to_string());
    let stats = if rx {
        ctx.state
            .db
            .get_user_stats_rx(target_id)
            .await
            .ok()
            .flatten()
    } else {
        ctx.state
            .db
            .get_user_stats(target_id, 0)
            .await
            .ok()
            .flatten()
    };
    let global_rank = if rx {
        ctx.state
            .db
            .get_global_rank_rx(target_id)
            .await
            .ok()
            .flatten()
    } else {
        ctx.state
            .db
            .get_global_rank(target_id, 0)
            .await
            .ok()
            .flatten()
    };
    let country_rank = if global_rank.is_some() {
        ctx.state
            .db
            .get_country_rank(target_id, 0, rx)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let global_text = match global_rank {
        Some(rank) => format!("#{rank}"),
        None => "Unranked".to_string(),
    };
    let country_text = match country_rank {
        Some(rank) => format!("#{rank} {country}"),
        None => "Unranked".to_string(),
    };
    format!(
        "{target_name} stats (osu!standard{}): Global Rank {global_text} | Country Rank {country_text} | {:.0}pp | {:.2}% | {} plays",
        if rx { " RX" } else { "" },
        stats.as_ref().map(|s| s.pp).unwrap_or(0.0),
        stats.as_ref().map(|s| s.accuracy).unwrap_or(100.0),
        stats.as_ref().map(|s| s.playcount).unwrap_or(0)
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

pub(super) async fn cmd_server(ctx: &CommandCtx<'_>) -> String {
    let uptime_secs = ctx.state.started_at.elapsed().as_secs();
    let hours = uptime_secs / 3600;
    let mins = (uptime_secs % 3600) / 60;
    let secs = uptime_secs % 60;
    let online = ctx.state.sessions.len();
    let (reg, maps, scores) = ctx
        .state
        .db
        .get_overview_stats()
        .await
        .map(|s| (s.registered_users, s.total_beatmaps, s.total_scores))
        .unwrap_or((0, 0, 0));
    format!(
        "{} v{} ({}) | Uptime: {}h {}m {}s | Online: {} | Users: {} | Beatmaps: {} | Scores: {}",
        ctx.state.config.server_name,
        env!("CARGO_PKG_VERSION"),
        ctx.state.config.domain,
        hours,
        mins,
        secs,
        online,
        reg,
        maps,
        scores
    )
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
