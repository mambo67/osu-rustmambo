use super::*;

pub(super) async fn live_bancho_user(
    state: &AppState,
    token: &str,
    user_id: i32,
) -> Option<osu_aio_core::UserRecord> {
    let user = state
        .db
        .get_user_by_id(user_id as i64)
        .await
        .ok()
        .flatten()?;
    if user.id == 1 {
        return None;
    }
    if let Some(mut s) = state.sessions.get_mut(token) {
        s.privileges = user.privileges as i32;
        s.restricted = user.restricted != 0;
    }
    Some(user)
}

pub(super) async fn handle_chat_command(
    state: &AppState,
    token: &str,
    user_id: i32,
    username: &str,
    channel: &str,
    content: &str,
) {
    let mut parts = content.split_whitespace();
    let cmd = parts.next().unwrap_or_default().to_ascii_lowercase();

    let current_md5 = match state.sessions.get(token) {
        Some(s) => s.action.beatmap_md5.clone(),
        None => return,
    };
    // Fail-closed live DB authorization prevents stale cached Bancho sessions from
    // retaining staff privileges after restriction or demotion.
    let live_user = live_bancho_user(state, token, user_id).await;
    let is_active_owner = live_user
        .as_ref()
        .is_some_and(|u| crate::api::is_active_staff(u, true));
    let is_active_admin = live_user
        .as_ref()
        .is_some_and(|u| crate::api::is_active_staff(u, false));

    let reply = match cmd.as_str() {
        "!help" => {
            if is_active_owner {
                "Commands: !np [mods] | !rs [user] [rx] | !top [user] [rx] | !stats [user] [rx] | !with <mods> | !roll [max] | !sync | !rank <ranked|approved|qualified|loved|unranked> | !announce <msg|clear> | !setrole <user> <role> (or /np in PM to BanchoBot)".to_string()
            } else if is_active_admin {
                "Commands: !np [mods] | !rs [user] [rx] | !top [user] [rx] | !stats [user] [rx] | !with <mods> | !roll [max] | !sync | !rank <ranked|approved|qualified|loved|unranked> | !announce <msg|clear> (or /np in PM to BanchoBot)"
                    .to_string()
            } else {
                "Commands: !help | !np [mods] | !rs [user] [rx] | !top [user] [rx] | !stats [user] [rx] | !with <mods> | !roll [max] (or send /np in PM to BanchoBot)"
                    .to_string()
            }
        }
        "!np" | "!pp" => {
            let mods_override = parts.next().map(parse_mods_str);
            build_np_reply(state, token, None, mods_override).await
        }
        "!rs" | "!last" | "!top" | "!stats" | "!with" => {
            let args: Vec<String> = parts.map(str::to_string).collect();
            bot_command_reply(state, token, user_id, username, &cmd, &args).await
        }
        "!roll" => {
            let max = parts
                .next()
                .and_then(|s| s.parse::<u128>().ok())
                .filter(|&m| m > 0 && m <= 1_000_000)
                .unwrap_or(100);
            let roll = (Uuid::new_v4().as_u128() % max) + 1;
            format!("{username} rolls {roll} point(s)!")
        }
        "!sync" => {
            if !is_active_admin {
                "Permission denied: admin or owner required.".to_string()
            } else if current_md5.is_empty() {
                "Select a beatmap in osu! first, then run !sync.".to_string()
            } else {
                match crate::beatmap_cache::fetch_and_store_beatmap_by_md5(state, &current_md5)
                    .await
                {
                    Some((bm, _)) => format!(
                        "Synced {} - {} [{}] (status={})",
                        bm.artist, bm.title, bm.version, bm.status
                    ),
                    None => "Beatmap not found on Bancho mirror.".to_string(),
                }
            }
        }
        "!rank" => {
            if !is_active_admin {
                "Permission denied: admin or owner required.".to_string()
            } else if current_md5.is_empty() {
                "Select a beatmap in osu! first, then run !rank <status>.".to_string()
            } else {
                let status_arg = parts.next().unwrap_or_default().to_ascii_lowercase();
                let new_status = match status_arg.as_str() {
                    "ranked" | "2" => Some(2),
                    "approved" | "3" => Some(3),
                    "qualified" | "4" => Some(4),
                    "loved" | "5" => Some(5),
                    "unranked" | "pending" | "0" => Some(0),
                    _ => None,
                };
                match new_status {
                    Some(st) => {
                        let _ = crate::beatmap_cache::ensure_beatmap(state, &current_md5).await;
                        match state
                            .db
                            .update_beatmap_status_with_audit(
                                &current_md5,
                                st,
                                Some(user_id as i64),
                            )
                            .await
                        {
                            Ok(Some(bm)) => {
                                if matches!(st, 2 | 3) {
                                    crate::api::spawn_pp_recalc(state.clone(), current_md5.clone());
                                }
                                format!(
                                    "Updated {} - {} [{}] status to {status_arg} ({st}).",
                                    bm.artist, bm.title, bm.version
                                )
                            }
                            _ => "Beatmap must be cached first before changing status.".to_string(),
                        }
                    }
                    None => "Usage: !rank <ranked|approved|qualified|loved|unranked>".to_string(),
                }
            }
        }
        "!announce" => {
            if !is_active_admin {
                "Permission denied: admin or owner required.".to_string()
            } else {
                let msg = content
                    .split_once(char::is_whitespace)
                    .map(|(_, r)| r.trim())
                    .unwrap_or("");
                if msg.is_empty() {
                    "Usage: !announce <message> | !announce clear".to_string()
                } else if msg.eq_ignore_ascii_case("clear") {
                    match state.db.set_live_announcement(None).await {
                        Ok(()) => {
                            let _ = state
                                .db
                                .insert_audit_log(
                                    user_id as i64,
                                    "clear_announcement",
                                    "server",
                                    "live_announcement",
                                    "",
                                )
                                .await;
                            "Live announcement cleared.".to_string()
                        }
                        Err(e) => {
                            warn!("failed to clear live announcement: {e}");
                            "Failed to clear announcement.".to_string()
                        }
                    }
                } else if msg.chars().count() > 300 || msg.chars().any(char::is_control) {
                    "Announcement must be at most 300 printable characters.".to_string()
                } else {
                    match state.db.set_live_announcement(Some(msg)).await {
                        Ok(()) => {
                            let _ = state
                                .db
                                .insert_audit_log(
                                    user_id as i64,
                                    "set_announcement",
                                    "server",
                                    "live_announcement",
                                    msg,
                                )
                                .await;
                            let mut nw = PacketWriter::new();
                            nw.write_notification(&format!("[Announcement] {msg}"));
                            state.broadcast_except(None, &nw.finish());
                            "Announcement broadcast and pinned to web banner.".to_string()
                        }
                        Err(e) => {
                            warn!("failed to set live announcement: {e}");
                            "Failed to save announcement.".to_string()
                        }
                    }
                }
            }
        }
        "!setrole" => {
            if !is_active_owner {
                "Permission denied: owner required.".to_string()
            } else {
                let target_name = parts.next().unwrap_or_default();
                let role_name = parts.next().unwrap_or_default();
                match (
                    state.db.get_user_by_name(target_name).await.ok().flatten(),
                    privileges_for_role(role_name),
                ) {
                    (Some(target), Some(new_privs)) if target.id != 1 => {
                        match state
                            .db
                            .update_user_role_atomic(user_id as i64, target.id, new_privs)
                            .await
                        {
                            Ok(Some(updated)) => {
                                if let Some(t_tok) = state
                                    .user_tokens
                                    .get(&(target.id as i32))
                                    .map(|v| v.value().clone())
                                {
                                    if let Some(mut s) = state.sessions.get_mut(&t_tok) {
                                        s.privileges = new_privs as i32;
                                    }
                                }
                                format!(
                                    "Updated {} role to {}.",
                                    updated.username,
                                    role_from_privileges(updated.privileges).to_uppercase()
                                )
                            }
                            Err(CoreError::Validation(msg)) => msg,
                            _ => "Failed to update user role.".to_string(),
                        }
                    }
                    _ => "Usage: !setrole <username> <owner|admin|mod|bat|supporter|player>"
                        .to_string(),
                }
            }
        }
        _ => return,
    };

    let mut bot_msg = PacketWriter::new();
    bot_msg.write_send_message(&state.config.bot_name, &reply, channel, state.config.bot_id);
    let bytes = bot_msg.finish();
    state.broadcast_channel(channel, state.config.bot_id, &bytes);
    // Also ensure sender receives the bot response even if they haven't explicitly joined the channel.
    if state
        .sessions
        .get(token)
        .map(|s| !s.channels.contains(channel))
        .unwrap_or(false)
    {
        state.enqueue_for_user(user_id, &bytes);
    }
}

pub(super) async fn handle_bot_pm(
    state: &AppState,
    token: &str,
    user_id: i32,
    username: &str,
    content: &str,
) {
    let trimmed = content.trim();
    let reply = if let Some((beatmap_id, mods_from_msg)) = parse_np_message(trimmed) {
        build_np_reply(state, token, Some(beatmap_id), mods_from_msg).await
    } else if trimmed.eq_ignore_ascii_case("!np")
        || trimmed.to_ascii_lowercase().starts_with("!np ")
        || trimmed.eq_ignore_ascii_case("!pp")
        || trimmed.to_ascii_lowercase().starts_with("!pp ")
    {
        let mods_arg = trimmed.split_whitespace().nth(1).map(parse_mods_str);
        build_np_reply(state, token, None, mods_arg).await
    } else if trimmed.eq_ignore_ascii_case("!help") {
        "Commands: /np or !np [mods] | !rs [user] [rx] | !top [user] [rx] | !stats [user] [rx] | !with <mods> | !roll [max] — e.g. !np +HDHR, !with HDDT, !rs, !top rx"
            .to_string()
    } else if is_bot_info_command(trimmed) {
        let mut split = trimmed.split_whitespace();
        let cmd = split.next().unwrap_or_default().to_ascii_lowercase();
        let args: Vec<String> = split.map(str::to_string).collect();
        bot_command_reply(state, token, user_id, username, &cmd, &args).await
    } else if trimmed.to_ascii_lowercase().starts_with("!roll") {
        let max = trimmed
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u128>().ok())
            .filter(|&m| m > 0 && m <= 1_000_000)
            .unwrap_or(100);
        let roll = (Uuid::new_v4().as_u128() % max) + 1;
        format!("{username} rolls {roll} point(s)!")
    } else {
        "Tip: Press /np in-game or type !np [mods] to inspect PP values!".to_string()
    };

    let mut w = PacketWriter::new();
    w.write_send_message(
        &state.config.bot_name,
        &reply,
        username,
        state.config.bot_id,
    );
    state.enqueue_for_user(user_id, &w.finish());
}

fn is_bot_info_command(trimmed: &str) -> bool {
    let cmd = trimmed
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(cmd.as_str(), "!rs" | "!last" | "!top" | "!stats" | "!with")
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
    state: &AppState,
    user_id: i32,
    username: &str,
    args: &[String],
) -> Result<(i64, String, bool), String> {
    let (name, rx) = parse_target_args(args);
    match name {
        None => Ok((user_id as i64, username.to_string(), rx)),
        Some(name) => match state.db.get_user_by_name(&name).await {
            Ok(Some(user)) if user.id != 1 => Ok((user.id, user.username, rx)),
            _ => Err(format!("User not found: {name}")),
        },
    }
}

/// Shared BanchoBot info commands for public chat and PM: `!rs`, `!top`,
/// `!stats`, `!with`. Never exposes email or other private fields.
async fn bot_command_reply(
    state: &AppState,
    token: &str,
    user_id: i32,
    username: &str,
    cmd: &str,
    args: &[String],
) -> String {
    match cmd {
        "!rs" | "!last" => {
            let (target_id, target_name, rx) =
                match resolve_command_target(state, user_id, username, args).await {
                    Ok(v) => v,
                    Err(msg) => return msg,
                };
            match state.db.get_latest_score(target_id, rx).await {
                Ok(Some(s)) => {
                    let status = if rx {
                        "RX"
                    } else if s.ranking_eligible {
                        "Ranked"
                    } else {
                        "Unranked"
                    };
                    format!(
                        "{target_name} recent{}: {} [{}] {} | {} {:.2}% {}x | {:.0}pp ({status})",
                        if rx { " (RX)" } else { "" },
                        s.beatmap_title,
                        s.beatmap_version,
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
        "!top" => {
            let (target_id, target_name, rx) =
                match resolve_command_target(state, user_id, username, args).await {
                    Ok(v) => v,
                    Err(msg) => return msg,
                };
            match state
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
        "!stats" => {
            let (target_id, target_name, rx) =
                match resolve_command_target(state, user_id, username, args).await {
                    Ok(v) => v,
                    Err(msg) => return msg,
                };
            let user = state.db.get_user_by_id(target_id).await.ok().flatten();
            let country = user.map(|u| u.country).unwrap_or_else(|| "XX".to_string());
            let stats = if rx {
                state.db.get_user_stats_rx(target_id).await.ok().flatten()
            } else {
                state.db.get_user_stats(target_id, 0).await.ok().flatten()
            };
            let global_rank = if rx {
                state.db.get_global_rank_rx(target_id).await.ok().flatten()
            } else {
                state.db.get_global_rank(target_id, 0).await.ok().flatten()
            };
            let country_rank = if global_rank.is_some() {
                state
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
        "!with" => {
            let Some(mods_arg) = args.first() else {
                return "Usage: !with <mods> (e.g. !with HDDT, !with +HRRX, !with NM)".to_string();
            };
            let mods = parse_mods_str(mods_arg);
            let cleaned = mods_arg.trim().trim_start_matches('+').to_ascii_uppercase();
            if mods == 0 && cleaned != "NM" && cleaned != "NOMOD" {
                return "Usage: !with <mods> (e.g. !with HDDT, !with +HRRX, !with NM)".to_string();
            }
            let (last_np, action_id, action_md5) = state
                .sessions
                .get(token)
                .map(|s| {
                    (
                        s.last_np_beatmap_id,
                        s.action.beatmap_id,
                        s.action.beatmap_md5.clone(),
                    )
                })
                .unwrap_or_default();
            if let Some(beatmap_id) = last_np.filter(|id| *id > 0) {
                build_np_reply(state, token, Some(beatmap_id), Some(mods)).await
            } else if action_id > 0 {
                build_np_reply(state, token, Some(action_id as i64), Some(mods)).await
            } else if !action_md5.is_empty() {
                build_np_reply(state, token, None, Some(mods)).await
            } else {
                "Select a beatmap in osu! or send /np first, then use !with <mods>.".to_string()
            }
        }
        _ => "Unknown command. Type !help for the command list.".to_string(),
    }
}

async fn build_np_reply(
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
    if bm.id > 0 {
        if let Some(mut session) = state.sessions.get_mut(token) {
            session.last_np_beatmap_id = Some(bm.id);
        }
    }

    let Some(path) = osu_path else {
        return format!(
            "{} - {} [{}] ({:.2}★) — .osu file unavailable for PP calculation.",
            bm.artist, bm.title, bm.version, bm.stars
        );
    };

    let effective_mode = if bm.mode == 0 && session_mode <= 3 {
        session_mode
    } else {
        bm.mode.clamp(0, 3) as u8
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

/// Extracts `(beatmap_id, optional_mods)` from an osu! `/np` chat message.
pub(super) fn parse_np_message(msg: &str) -> Option<(i64, Option<u32>)> {
    let beatmap_id = extract_beatmap_id_from_text(msg)?;
    let mods = msg
        .split_whitespace()
        .rev()
        .find(|w| w.starts_with('+') && w.len() >= 3)
        .map(parse_mods_str);
    Some((beatmap_id, mods))
}

fn extract_beatmap_id_from_text(text: &str) -> Option<i64> {
    for marker in [
        "/b/",
        "/beatmaps/",
        "#osu/",
        "#taiko/",
        "#fruits/",
        "#mania/",
    ] {
        if let Some(pos) = text.find(marker) {
            let after = &text[pos + marker.len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(id) = digits.parse::<i64>() {
                if id > 0 {
                    return Some(id);
                }
            }
        }
    }
    None
}

/// `!mp` referee commands inside `#multiplayer`.
pub(super) async fn handle_mp_command(state: &AppState, token: &str, user_id: i32, content: &str) {
    let mut parts = content.split_whitespace();
    let _ = parts.next(); // !mp
    let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
    let args: Vec<String> = parts.map(str::to_string).collect();
    let live_user = live_bancho_user(state, token, user_id).await;
    let is_restricted = live_user.as_ref().is_none_or(|u| u.restricted != 0);
    if is_restricted && cmd != "help" && cmd != "settings" {
        return;
    }
    let is_admin = live_user
        .as_ref()
        .is_some_and(|u| crate::api::is_active_staff(u, false));
    let denied = "Host or admin only (and not while a game is in progress).".to_string();
    let reply = match cmd.as_str() {
        "help" => Some(
            "Commands: !mp settings | !mp map <beatmap_id> | !mp mods <mods|freemod> | !mp freemod <on|off> | !mp kick <username> | !mp start [seconds] | !mp timer <seconds> | !mp aborttimer | !mp abort | !mp host <username> | !mp hostrotate <on|off>"
                .to_string(),
        ),
        "settings" => state.mp_settings_text(user_id),
        "abort" => Some(if state.mp_abort(user_id) {
            "Match aborted.".to_string()
        } else {
            "Only the host can abort an in-progress match.".to_string()
        }),
        "host" => {
            let target = args.join(" ");
            Some(
                if !target.is_empty() && state.mp_host_by_name(user_id, is_admin, &target) {
                    format!("Host transferred to {target}.")
                } else {
                    "Usage: !mp host <username> (host/admin only, player must be in the room)"
                        .to_string()
                },
            )
        }
        "map" => {
            let beatmap_id = args.first().and_then(|a| a.parse::<i64>().ok());
            match beatmap_id {
                Some(id) => match crate::beatmap_cache::ensure_beatmap_by_id(state, id).await {
                    Some((bm, _)) => {
                        let name = format!("{} - {} [{}]", bm.artist, bm.title, bm.version);
                        if state.mp_set_map(
                            user_id,
                            is_admin,
                            bm.id,
                            name.clone(),
                            bm.md5,
                            bm.mode,
                        ) {
                            Some(format!("Beatmap changed to {name}."))
                        } else {
                            Some(denied)
                        }
                    }
                    None => Some(format!("Beatmap {id} not found.")),
                },
                None => Some("Usage: !mp map <beatmap_id>".to_string()),
            }
        }
        "mods" => {
            let arg = args.first().map(|a| a.to_ascii_lowercase());
            match arg.as_deref() {
                Some("freemod") => Some(if state.mp_set_mods_cmd(user_id, is_admin, None) {
                    "Freemods enabled.".to_string()
                } else {
                    denied
                }),
                Some(mods_str) => {
                    let mods = parse_mods_str(mods_str);
                    Some(if state.mp_set_mods_cmd(user_id, is_admin, Some(mods)) {
                        format!("Mods set to {}.", format_mods(mods))
                    } else {
                        denied
                    })
                }
                None => Some("Usage: !mp mods <mods|freemod> (e.g. !mp mods HDHR)".to_string()),
            }
        }
        "freemod" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
            Some("on") => Some(if state.mp_set_freemod(user_id, is_admin, true) {
                "Freemods on.".to_string()
            } else {
                denied
            }),
            Some("off") => Some(if state.mp_set_freemod(user_id, is_admin, false) {
                "Freemods off.".to_string()
            } else {
                denied
            }),
            _ => Some("Usage: !mp freemod <on|off>".to_string()),
        },
        "kick" => {
            let target = args.join(" ");
            match state.mp_kick_by_name(user_id, is_admin, &target) {
                Some(name) => Some(format!("{name} was kicked from the room.")),
                None => Some("Usage: !mp kick <username> (host/admin only)".to_string()),
            }
        }
        "start" => {
            let seconds = args.first().and_then(|a| a.parse::<u64>().ok());
            match seconds {
                None => Some(if state.mp_start_referee(user_id, is_admin) {
                    "Match started.".to_string()
                } else {
                    denied
                }),
                Some(secs) if (1..=120).contains(&secs) => {
                    Some(if state.mp_timer(user_id, is_admin, secs, true) {
                        format!("Match will start in {secs} second(s). !mp aborttimer to cancel.")
                    } else {
                        denied
                    })
                }
                Some(_) => Some("Usage: !mp start [1-120 seconds]".to_string()),
            }
        }
        "timer" => {
            let seconds = args.first().and_then(|a| a.parse::<u64>().ok());
            match seconds {
                Some(secs) if (1..=300).contains(&secs) => {
                    Some(if state.mp_timer(user_id, is_admin, secs, false) {
                        format!("Timer set for {secs} second(s).")
                    } else {
                        denied
                    })
                }
                _ => Some("Usage: !mp timer <1-300 seconds>".to_string()),
            }
        }
        "aborttimer" => Some(if state.mp_abort_timer(user_id, is_admin) {
            "Timer aborted.".to_string()
        } else {
            denied
        }),
        "hostrotate" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
            Some("on") => Some(if state.mp_set_hostrotate(user_id, is_admin, true) {
                "Auto-host rotate on.".to_string()
            } else {
                denied
            }),
            Some("off") => Some(if state.mp_set_hostrotate(user_id, is_admin, false) {
                "Auto-host rotate off.".to_string()
            } else {
                denied
            }),
            _ => Some("Usage: !mp hostrotate <on|off>".to_string()),
        },
        _ => Some("Unknown command. Try !mp help.".to_string()),
    };
    if let (Some(text), Some(members)) = (reply, state.mp_members(user_id)) {
        let mut w = PacketWriter::new();
        w.write_send_message(
            &state.config.bot_name,
            &text,
            "#multiplayer",
            state.config.bot_id,
        );
        let bytes = w.finish();
        for member in members {
            state.enqueue_for_user(member, &bytes);
        }
    }
}
