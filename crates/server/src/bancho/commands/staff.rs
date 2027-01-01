use super::*;
use osu_aio_core::{
    PRIV_ADMIN, PRIV_BAT, PRIV_DEVELOPER, PRIV_MOD, PRIV_OWNER, PRIV_PLAYER, PRIV_SUPPORTER,
};

fn expand_shorthand_reason(reason: &str) -> &str {
    match reason {
        "aa" => "having their appeal accepted",
        "cc" => "using a modified osu! client",
        "3p" => "using 3rd party programs",
        "rx" => "using 3rd party programs (relax)",
        "tw" => "using 3rd party programs (timewarp)",
        "au" => "using 3rd party programs (auto play)",
        other => other,
    }
}

fn privilege_bit(name: &str) -> Option<i64> {
    match name.to_ascii_lowercase().as_str() {
        "normal" | "player" => Some(PRIV_PLAYER),
        "bat" | "nominator" => Some(PRIV_BAT),
        "supporter" | "donator" => Some(PRIV_SUPPORTER),
        "mod" | "moderator" => Some(PRIV_MOD),
        "developer" | "dev" => Some(PRIV_DEVELOPER),
        "admin" | "administrator" => Some(PRIV_ADMIN),
        "owner" => Some(PRIV_OWNER),
        _ => None,
    }
}

pub(super) async fn cmd_user(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_admin() {
        return "Permission denied: admin or owner required.".to_string();
    }
    let target = if args.is_empty() {
        ctx.state
            .db
            .get_user_by_id(ctx.user_id as i64)
            .await
            .ok()
            .flatten()
    } else {
        ctx.state
            .db
            .get_user_by_name(&args.join(" "))
            .await
            .ok()
            .flatten()
    };
    let Some(user) = target else {
        return "Player not found.".to_string();
    };
    let clan_tag = ctx
        .state
        .db
        .get_user_clan(user.id)
        .await
        .ok()
        .flatten()
        .map(|c| format!("[{}] ", c.tag))
        .unwrap_or_default();
    let live = ctx
        .state
        .user_tokens
        .get(&(user.id as i32))
        .and_then(|t| ctx.state.sessions.get(t.value()).map(|s| s.clone()));
    let (online, channels, last_np, match_id, spec_host, stealth) = match live {
        Some(s) => {
            let mut ch: Vec<String> = s.channels.into_iter().collect();
            ch.sort();
            (
                true,
                ch.join(", "),
                s.last_np_beatmap_id
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| "none".to_string()),
                ctx.state
                    .user_match
                    .get(&(user.id as i32))
                    .map(|m| format!("#{}", *m))
                    .unwrap_or_else(|| "none".to_string()),
                ctx.state
                    .spectating
                    .get(&(user.id as i32))
                    .map(|h| h.to_string())
                    .unwrap_or_else(|| "none".to_string()),
                s.stealth,
            )
        }
        None => (
            false,
            "offline".to_string(),
            "none".to_string(),
            "none".to_string(),
            "none".to_string(),
            false,
        ),
    };
    format!(
        "[Player] {clan_tag}{} (id={})\nRole: {} (priv={}) | Restricted: {} | Online: {online} | Stealth: {stealth}\nChannels: [{channels}] | Match: {match_id} | Spectating: {spec_host} | Last /np: {last_np}",
        user.username,
        user.id,
        role_from_privileges(user.privileges),
        user.privileges,
        user.restricted != 0
    )
}

async fn cmd_set_restricted(ctx: &CommandCtx<'_>, args: &[String], restrict: bool) -> String {
    if !ctx.is_active_admin() {
        return "Permission denied: admin or owner required.".to_string();
    }
    if args.len() < 2 {
        return if restrict {
            "Invalid syntax: !restrict <name> <reason>".to_string()
        } else {
            "Invalid syntax: !unrestrict <name> <reason>".to_string()
        };
    }
    let target_name = &args[0];
    let raw_reason = args[1..].join(" ");
    let reason = expand_shorthand_reason(&raw_reason);
    let Some(target) = ctx
        .state
        .db
        .get_user_by_name(target_name)
        .await
        .ok()
        .flatten()
    else {
        return format!("\"{target_name}\" not found.");
    };
    if osu_aio_core::is_any_staff(target.privileges) && !ctx.is_active_owner() {
        return "Only owners can manage staff members.".to_string();
    }
    if restrict && target.restricted != 0 {
        return format!("{} is already restricted!", target.username);
    }
    if !restrict && target.restricted == 0 {
        return format!("{} is not restricted!", target.username);
    }
    match ctx
        .state
        .db
        .set_user_restricted_atomic(ctx.user_id as i64, target.id, restrict, reason)
        .await
    {
        Ok(Some(updated)) => {
            if restrict {
                ctx.state.mp_leave(target.id as i32);
                ctx.state.stop_spectating(target.id as i32);
                let _ = ctx.state.db.delete_user_web_sessions(target.id, None).await;
                if let Some(t_tok) = ctx
                    .state
                    .user_tokens
                    .get(&(target.id as i32))
                    .map(|t| t.value().clone())
                {
                    if let Some(mut s) = ctx.state.sessions.get_mut(&t_tok) {
                        s.restricted = true;
                    }
                }
                ctx.state.schedule_reconnect(
                    target.id as i32,
                    Some("Your account has been restricted."),
                );
                format!("{} was restricted ({reason}).", updated.username)
            } else {
                if let Some(t_tok) = ctx
                    .state
                    .user_tokens
                    .get(&(target.id as i32))
                    .map(|t| t.value().clone())
                {
                    if let Some(mut s) = ctx.state.sessions.get_mut(&t_tok) {
                        s.restricted = false;
                    }
                }
                ctx.state.schedule_reconnect(
                    target.id as i32,
                    Some("Your account has been unrestricted!"),
                );
                format!("{} was unrestricted ({reason}).", updated.username)
            }
        }
        Err(CoreError::Validation(msg)) => msg,
        _ => "Failed to update restriction status.".to_string(),
    }
}

pub(super) async fn cmd_restrict(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    cmd_set_restricted(ctx, args, true).await
}

pub(super) async fn cmd_unrestrict(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    cmd_set_restricted(ctx, args, false).await
}

pub(super) async fn cmd_alert(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_admin() {
        return "Permission denied: admin or owner required.".to_string();
    }
    let msg = args.join(" ");
    if msg.is_empty() {
        return "Invalid syntax: !alert <msg>".to_string();
    }
    if msg.chars().count() > 300 || msg.chars().any(char::is_control) {
        return "Alert must be at most 300 printable characters.".to_string();
    }
    let mut w = PacketWriter::new();
    w.write_notification(&msg);
    ctx.state.broadcast_except(None, &w.finish());
    let _ = ctx
        .state
        .db
        .insert_audit_log(ctx.user_id as i64, "bancho_alert", "server", "all", &msg)
        .await;
    "Alert sent.".to_string()
}

pub(super) async fn cmd_alertuser(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_admin() {
        return "Permission denied: admin or owner required.".to_string();
    }
    if args.len() < 2 {
        return "Invalid syntax: !alertu <name> <msg>".to_string();
    }
    let target_name = &args[0];
    let msg = args[1..].join(" ");
    if msg.chars().count() > 300 || msg.chars().any(char::is_control) {
        return "Alert must be at most 300 printable characters.".to_string();
    }
    let Some(target_id) = ctx.state.find_online_user_id(target_name) else {
        return "Could not find a user by that name.".to_string();
    };
    let mut w = PacketWriter::new();
    w.write_notification(&msg);
    ctx.state.enqueue_for_user(target_id, &w.finish());
    let _ = ctx
        .state
        .db
        .insert_audit_log(
            ctx.user_id as i64,
            "bancho_alert_user",
            "user",
            &target_id.to_string(),
            &msg,
        )
        .await;
    "Alert sent.".to_string()
}

pub(super) async fn cmd_announce(ctx: &CommandCtx<'_>, content: &str) -> String {
    if !ctx.is_active_admin() {
        return "Permission denied: admin or owner required.".to_string();
    }
    let msg = content
        .split_once(char::is_whitespace)
        .map(|(_, r)| r.trim())
        .unwrap_or("");
    if msg.is_empty() {
        "Usage: !announce <message> | !announce clear".to_string()
    } else if msg.eq_ignore_ascii_case("clear") {
        match ctx.state.db.set_live_announcement(None).await {
            Ok(()) => {
                let _ = ctx
                    .state
                    .db
                    .insert_audit_log(
                        ctx.user_id as i64,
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
        match ctx.state.db.set_live_announcement(Some(msg)).await {
            Ok(()) => {
                let _ = ctx
                    .state
                    .db
                    .insert_audit_log(
                        ctx.user_id as i64,
                        "set_announcement",
                        "server",
                        "live_announcement",
                        msg,
                    )
                    .await;
                let mut nw = PacketWriter::new();
                nw.write_notification(&format!("[Announcement] {msg}"));
                ctx.state.broadcast_except(None, &nw.finish());
                "Announcement broadcast and pinned to web banner.".to_string()
            }
            Err(e) => {
                warn!("failed to set live announcement: {e}");
                "Failed to save announcement.".to_string()
            }
        }
    }
}

async fn cmd_modify_privs(ctx: &CommandCtx<'_>, args: &[String], add: bool) -> String {
    if !ctx.is_active_owner() {
        return "Permission denied: owner required.".to_string();
    }
    if args.len() < 2 {
        return if add {
            "Invalid syntax: !addpriv <name> <role1 role2 ...>".to_string()
        } else {
            "Invalid syntax: !rmpriv <name> <role1 role2 ...>".to_string()
        };
    }
    let target_name = &args[0];
    let mut bits = 0i64;
    for role in &args[1..] {
        let Some(bit) = privilege_bit(role) else {
            return format!("Not found: {role}.");
        };
        bits |= bit;
    }
    let Some(target) = ctx
        .state
        .db
        .get_user_by_name(target_name)
        .await
        .ok()
        .flatten()
    else {
        return "Could not find user.".to_string();
    };
    if target.id == 1 {
        return "Could not find user.".to_string();
    }
    let new_privs = if add {
        target.privileges | bits | PRIV_PLAYER
    } else {
        (target.privileges & !bits) | PRIV_PLAYER
    };
    match ctx
        .state
        .db
        .update_user_role_atomic(ctx.user_id as i64, target.id, new_privs)
        .await
    {
        Ok(Some(updated)) => {
            if let Some(t_tok) = ctx
                .state
                .user_tokens
                .get(&(target.id as i32))
                .map(|v| v.value().clone())
            {
                if let Some(mut s) = ctx.state.sessions.get_mut(&t_tok) {
                    s.privileges = new_privs as i32;
                }
            }
            format!(
                "Updated {}'s privileges ({}, priv={}).",
                updated.username,
                role_from_privileges(updated.privileges).to_uppercase(),
                updated.privileges
            )
        }
        Err(CoreError::Validation(msg)) => msg,
        _ => "Failed to update user privileges.".to_string(),
    }
}

pub(super) async fn cmd_addpriv(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    cmd_modify_privs(ctx, args, true).await
}

pub(super) async fn cmd_rmpriv(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    cmd_modify_privs(ctx, args, false).await
}

pub(super) async fn cmd_setrole(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_owner() {
        return "Permission denied: owner required.".to_string();
    }
    let target_name = args.first().map(String::as_str).unwrap_or_default();
    let role_name = args.get(1).map(String::as_str).unwrap_or_default();
    match (
        ctx.state
            .db
            .get_user_by_name(target_name)
            .await
            .ok()
            .flatten(),
        privileges_for_role(role_name),
    ) {
        (Some(target), Some(new_privs)) if target.id != 1 => {
            match ctx
                .state
                .db
                .update_user_role_atomic(ctx.user_id as i64, target.id, new_privs)
                .await
            {
                Ok(Some(updated)) => {
                    if let Some(t_tok) = ctx
                        .state
                        .user_tokens
                        .get(&(target.id as i32))
                        .map(|v| v.value().clone())
                    {
                        if let Some(mut s) = ctx.state.sessions.get_mut(&t_tok) {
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
        _ => "Usage: !setrole <username> <owner|admin|mod|bat|supporter|player>".to_string(),
    }
}

pub(super) fn cmd_stealth(ctx: &CommandCtx<'_>) -> String {
    if !ctx.is_active_owner() {
        return "Permission denied: owner required.".to_string();
    }
    match ctx.state.toggle_stealth(ctx.token, ctx.user_id) {
        Some(true) => "Stealth enabled.".to_string(),
        Some(false) => "Stealth disabled.".to_string(),
        None => "Session not found.".to_string(),
    }
}

pub(super) fn cmd_debug(ctx: &CommandCtx<'_>) -> String {
    if !ctx.is_active_owner() {
        return "Permission denied: owner required.".to_string();
    }
    use std::sync::atomic::Ordering;
    let prev = ctx.state.debug_mode.fetch_xor(true, Ordering::AcqRel);
    let enabled = !prev;
    format!(
        "Debug mode {} | online={} matches={} neg_cache={} cpu_permits={}",
        if enabled { "on" } else { "off" },
        ctx.state.sessions.len(),
        ctx.state.matches.len(),
        ctx.state.beatmap_negative_cache.len(),
        ctx.state.cpu_semaphore.available_permits(),
    )
}
