use super::*;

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
