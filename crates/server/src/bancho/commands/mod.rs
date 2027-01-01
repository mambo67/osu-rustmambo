mod beatmaps;
mod clan;
mod mp;
mod ranking;
mod scores;
mod staff;
mod user;

use super::*;

#[cfg(test)]
pub(super) use beatmaps::parse_with_args;
#[cfg(test)]
pub(super) use scores::{parse_top_mode, TopModeChoice};

pub(super) struct CommandReply {
    pub text: Option<String>,
    pub hidden: bool,
}

impl CommandReply {
    pub fn public(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            hidden: false,
        }
    }

    pub fn hidden(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            hidden: true,
        }
    }

    pub fn silent() -> Self {
        Self {
            text: None,
            hidden: true,
        }
    }
}

pub(super) struct CommandCtx<'a> {
    pub state: &'a AppState,
    pub token: &'a str,
    pub user_id: i32,
    pub username: &'a str,
    pub current_md5: String,
    pub live_user: Option<osu_aio_core::UserRecord>,
}

impl<'a> CommandCtx<'a> {
    pub fn is_restricted(&self) -> bool {
        self.live_user.as_ref().is_none_or(|u| u.restricted != 0)
    }

    pub fn is_active_owner(&self) -> bool {
        self.live_user
            .as_ref()
            .is_some_and(|u| crate::api::is_active_staff(u, true))
    }

    pub fn is_active_admin(&self) -> bool {
        self.live_user
            .as_ref()
            .is_some_and(|u| crate::api::is_active_staff(u, false))
    }

    pub fn is_active_nominator(&self) -> bool {
        self.live_user
            .as_ref()
            .is_some_and(|u| u.restricted == 0 && osu_aio_core::is_nominator_or_staff(u.privileges))
    }

    pub fn is_active_supporter(&self) -> bool {
        self.live_user.as_ref().is_some_and(|u| {
            u.restricted == 0 && osu_aio_core::is_supporter_or_higher(u.privileges)
        })
    }
}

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

/// Returns true when `trimmed` is a `!mp` command (exact `!mp` or `!mp ...`).
pub(super) fn is_mp_command_prefix(trimmed: &str) -> bool {
    let mut parts = trimmed.split_whitespace();
    parts.next().is_some_and(|t| t.eq_ignore_ascii_case("!mp"))
}

/// Returns true for commands whose invocation and reply must stay private to the caller.
pub(super) fn is_hidden_command(content: &str) -> bool {
    let mut parts = content.split_whitespace();
    let cmd = parts.next().unwrap_or_default().to_ascii_lowercase();
    match cmd.as_str() {
        "!help" | "!" | "!h" | "!block" | "!unblock" | "!changename" | "!requests" | "!reqs"
        | "!user" | "!u" | "!restrict" | "!unrestrict" | "!alert" | "!alertuser" | "!alertu"
        | "!addpriv" | "!rmpriv" | "!setrole" | "!announce" | "!recalc" | "!stealth" | "!debug" => {
            true
        }
        "!mp" => matches!(
            parts
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str(),
            "force" | "f"
        ),
        _ => false,
    }
}

fn build_help_reply(ctx: &CommandCtx<'_>) -> String {
    let mut lines = vec!["Individual commands".to_string(), "-----------".to_string()];
    lines.push("!help (!, !h): Show all commands available to you".to_string());
    lines.push("!roll [max]: Roll a random number (default 100, max 32767)".to_string());
    lines.push("!block <user> / !unblock <user>: Block or unblock PMs from a player".to_string());
    lines.push("!reconnect [user]: Disconnect and reconnect (admin for others)".to_string());
    if ctx.is_active_supporter() {
        lines.push("!changename <new_name>: Change your username (Supporter+)".to_string());
    }
    lines.push(
        "!maplink (!bloodcat, !beatconnect, !chimu, !q): Download link for current map".to_string(),
    );
    lines.push("!rs [user] [rx] (!recent, !last, !r): Most recent score".to_string());
    lines.push("!top <mode> [user] (or !top [user] [rx]): Top plays".to_string());
    lines.push("!stats [user] [rx]: Rank, PP, accuracy, and playcount".to_string());
    lines.push("!np [mods] (!pp): Beatmap Star Rating & FC PP preview".to_string());
    lines.push("!with <acc/nmiss/combo/mods ...> (!w): Custom PP calculation for /np".to_string());
    lines.push("!request (!req): Request a pending beatmap for ranking".to_string());
    lines.push("!server: Server status and summary".to_string());

    if ctx.is_active_nominator() {
        lines.push("!requests (!reqs): View pending rank requests".to_string());
        lines.push(
            "!map <rank|approved|qualified|love|unrank> <map|set>: Update map/set status"
                .to_string(),
        );
    }
    if ctx.is_active_admin() {
        lines.push("!user [name] (!u): Inspect player summary".to_string());
        lines.push("!restrict <name> <reason> / !unrestrict <name> <reason>".to_string());
        lines.push("!alert <msg> / !alertuser <name> <msg> (!alertu)".to_string());
        lines.push("!sync: Re-sync selected beatmap from mirrors".to_string());
        lines.push("!rank <ranked|approved|qualified|loved|unranked>".to_string());
        lines.push("!announce <msg|clear>: Set or clear server announcement".to_string());
    }
    if ctx.is_active_owner() {
        lines.push("!recalc [all]: Recalculate PP for current map or all ranked maps".to_string());
        lines.push("!addpriv <name> <priv...> / !rmpriv <name> <priv...>".to_string());
        lines.push("!setrole <user> <role>: Assign a user role".to_string());
        lines.push("!stealth: Toggle owner stealth visibility".to_string());
        lines.push("!debug: Toggle server debug mode and inspect counters".to_string());
    }

    lines.push(String::new());
    lines.push("Command sets".to_string());
    lines.push("-----------".to_string());
    lines.push("!mp: Multiplayer room commands (!mp help)".to_string());
    lines.push("!clan: Clan management commands (!clan help)".to_string());
    lines.join("\n")
}

async fn dispatch_command(
    ctx: &CommandCtx<'_>,
    cmd: &str,
    args: &[String],
    raw_content: &str,
) -> Option<CommandReply> {
    match cmd {
        "!help" | "!" | "!h" => Some(CommandReply::hidden(build_help_reply(ctx))),
        "!np" | "!pp" => {
            let mods_override = args.first().map(|s| parse_mods_str(s));
            Some(CommandReply::public(
                beatmaps::build_np_reply(ctx.state, ctx.token, None, mods_override).await,
            ))
        }
        "!roll" => Some(CommandReply::public(user::cmd_roll(ctx.username, args))),
        "!block" => Some(CommandReply::hidden(user::cmd_block(ctx, args).await)),
        "!unblock" => Some(CommandReply::hidden(user::cmd_unblock(ctx, args).await)),
        "!reconnect" => user::cmd_reconnect(ctx, args).await,
        "!changename" => Some(CommandReply::hidden(user::cmd_changename(ctx, args).await)),
        "!maplink" | "!bloodcat" | "!beatconnect" | "!chimu" | "!q" => {
            Some(CommandReply::public(beatmaps::cmd_maplink(ctx).await))
        }
        "!rs" | "!recent" | "!last" | "!r" => {
            Some(CommandReply::public(scores::cmd_recent(ctx, args).await))
        }
        "!top" => Some(CommandReply::public(scores::cmd_top(ctx, args).await)),
        "!stats" => Some(CommandReply::public(scores::cmd_stats(ctx, args).await)),
        "!with" | "!w" => Some(CommandReply::public(beatmaps::cmd_with(ctx, args).await)),
        "!request" | "!req" => Some(CommandReply::public(beatmaps::cmd_request(ctx, args).await)),
        "!server" => Some(CommandReply::public(user::cmd_server(ctx).await)),
        "!requests" | "!reqs" => Some(CommandReply::hidden(ranking::cmd_requests(ctx, args).await)),
        "!map" => Some(CommandReply::public(ranking::cmd_map(ctx, args).await)),
        "!sync" => Some(CommandReply::public(ranking::cmd_sync(ctx).await)),
        "!rank" => Some(CommandReply::public(ranking::cmd_rank(ctx, args).await)),
        "!user" | "!u" => Some(CommandReply::hidden(staff::cmd_user(ctx, args).await)),
        "!restrict" => Some(CommandReply::hidden(staff::cmd_restrict(ctx, args).await)),
        "!unrestrict" => Some(CommandReply::hidden(staff::cmd_unrestrict(ctx, args).await)),
        "!alert" => Some(CommandReply::hidden(staff::cmd_alert(ctx, args).await)),
        "!alertuser" | "!alertu" => {
            Some(CommandReply::hidden(staff::cmd_alertuser(ctx, args).await))
        }
        "!announce" => Some(CommandReply::hidden(
            staff::cmd_announce(ctx, raw_content).await,
        )),
        "!recalc" => Some(CommandReply::hidden(ranking::cmd_recalc(ctx, args).await)),
        "!addpriv" => Some(CommandReply::hidden(staff::cmd_addpriv(ctx, args).await)),
        "!rmpriv" => Some(CommandReply::hidden(staff::cmd_rmpriv(ctx, args).await)),
        "!setrole" => Some(CommandReply::hidden(staff::cmd_setrole(ctx, args).await)),
        "!stealth" => Some(CommandReply::hidden(staff::cmd_stealth(ctx))),
        "!debug" => Some(CommandReply::hidden(staff::cmd_debug(ctx))),
        "!clan" => Some(clan::cmd_clan(ctx, args).await),
        _ => None,
    }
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
    let args: Vec<String> = parts.map(str::to_string).collect();

    let current_md5 = match state.sessions.get(token) {
        Some(s) => s.action.beatmap_md5.clone(),
        None => return,
    };
    // Fail-closed live DB authorization prevents stale cached Bancho sessions from
    // retaining staff privileges after restriction or demotion.
    let live_user = live_bancho_user(state, token, user_id).await;
    let ctx = CommandCtx {
        state,
        token,
        user_id,
        username,
        current_md5,
        live_user,
    };

    let Some(result) = dispatch_command(&ctx, &cmd, &args, content).await else {
        return;
    };
    let Some(reply) = result.text else {
        return;
    };

    let mut bot_msg = PacketWriter::new();
    bot_msg.write_send_message(&state.config.bot_name, &reply, channel, state.config.bot_id);
    let bytes = bot_msg.finish();

    if result.hidden {
        state.enqueue_for_user(user_id, &bytes);
    } else if channel == "#multiplayer" {
        if let Some(members) = state.mp_members(user_id) {
            for member in members {
                state.enqueue_for_user(member, &bytes);
            }
        } else {
            state.enqueue_for_user(user_id, &bytes);
        }
    } else if channel == "#spectator" {
        if let Some(members) = state.spectator_group(user_id) {
            for member in members {
                state.enqueue_for_user(member, &bytes);
            }
        } else {
            state.enqueue_for_user(user_id, &bytes);
        }
    } else {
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
        Some(beatmaps::build_np_reply(state, token, Some(beatmap_id), mods_from_msg).await)
    } else if is_mp_command_prefix(trimmed) {
        let live_user = live_bancho_user(state, token, user_id).await;
        if state.mp_members(user_id).is_some() {
            mp::execute_mp_command(state, user_id, username, live_user.as_ref(), trimmed)
                .await
                .and_then(|r| r.text)
        } else {
            Some("You are not currently in a multiplayer match.".to_string())
        }
    } else if trimmed.starts_with('!') {
        let mut split = trimmed.split_whitespace();
        let cmd = split.next().unwrap_or_default().to_ascii_lowercase();
        let args: Vec<String> = split.map(str::to_string).collect();
        let current_md5 = state
            .sessions
            .get(token)
            .map(|s| s.action.beatmap_md5.clone())
            .unwrap_or_default();
        let live_user = live_bancho_user(state, token, user_id).await;
        let ctx = CommandCtx {
            state,
            token,
            user_id,
            username,
            current_md5,
            live_user,
        };
        match dispatch_command(&ctx, &cmd, &args, trimmed).await {
            Some(res) => res.text,
            None => Some("Unknown command. Type !help for the command list.".to_string()),
        }
    } else {
        Some("Tip: Press /np in-game or type !help for the command list.".to_string())
    };

    if let Some(reply) = reply {
        let mut w = PacketWriter::new();
        w.write_send_message(
            &state.config.bot_name,
            &reply,
            username,
            state.config.bot_id,
        );
        state.enqueue_for_user(user_id, &w.finish());
    }
}

/// `!mp` referee commands inside `#multiplayer`.
pub(super) async fn handle_mp_command(state: &AppState, token: &str, user_id: i32, content: &str) {
    let username = state
        .sessions
        .get(token)
        .map(|s| s.username.clone())
        .unwrap_or_default();
    let live_user = live_bancho_user(state, token, user_id).await;
    let Some(result) =
        mp::execute_mp_command(state, user_id, &username, live_user.as_ref(), content).await
    else {
        return;
    };
    let Some(text) = result.text else {
        return;
    };
    let mut w = PacketWriter::new();
    w.write_send_message(
        &state.config.bot_name,
        &text,
        "#multiplayer",
        state.config.bot_id,
    );
    let bytes = w.finish();
    if result.hidden {
        state.enqueue_for_user(user_id, &bytes);
    } else if let Some(members) = state.mp_members(user_id) {
        for member in members {
            state.enqueue_for_user(member, &bytes);
        }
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
