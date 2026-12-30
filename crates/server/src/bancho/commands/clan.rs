use super::*;

pub(super) async fn cmd_clan(ctx: &CommandCtx<'_>, args: &[String]) -> CommandReply {
    let sub = args
        .first()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "help".to_string());
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };

    let reply = match sub.as_str() {
        "help" | "h" => return CommandReply::hidden(clan_help()),
        "create" | "c" => clan_create(ctx, rest).await,
        "disband" | "delete" | "d" => clan_disband(ctx, rest).await,
        "transfer" | "t" => clan_transfer(ctx, rest).await,
        "info" | "i" => clan_info(ctx, rest).await,
        "leave" => clan_leave(ctx).await,
        "join" => clan_join(ctx, rest).await,
        "list" | "l" => clan_list(ctx, rest).await,
        _ => "Unknown clan command. Try !clan help.".to_string(),
    };
    CommandReply::public(reply)
}

fn clan_help() -> String {
    [
        "!clan help (h): Show clan commands",
        "!clan create <tag> <name> (c): Create a clan",
        "!clan disband [tag] (delete, d): Disband your clan (or any clan as staff)",
        "!clan transfer <username> (t): Transfer clan ownership",
        "!clan info <tag> (i): View clan information and members",
        "!clan join <tag>: Join an existing clan",
        "!clan leave: Leave your current clan",
        "!clan list [page] (l): List existing clans",
    ]
    .join("\n")
}

async fn clan_create(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if ctx.is_restricted() {
        return "Restricted accounts cannot create clans.".to_string();
    }
    if args.len() < 2 {
        return "Invalid syntax: !clan create <tag> <name>".to_string();
    }
    let tag = args[0].trim();
    let name = args[1..].join(" ");
    let name = name.trim();
    if !(2..=6).contains(&tag.len()) || !tag.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return "Clan tag must be 2-6 ASCII letters or digits.".to_string();
    }
    if !(3..=24).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return "Clan name must be 3-24 printable characters.".to_string();
    }
    match ctx
        .state
        .db
        .create_clan(ctx.user_id as i64, name, tag, "")
        .await
    {
        Ok(clan) => format!("[{}] {} founded.", clan.tag, clan.name),
        Err(CoreError::Validation(msg)) if msg == "conflict" => {
            "Clan name/tag already taken or you already belong to a clan.".to_string()
        }
        Err(_) => "Failed to create clan.".to_string(),
    }
}

async fn clan_disband(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if ctx.is_restricted() {
        return "Restricted accounts cannot disband clans.".to_string();
    }
    if !args.is_empty() {
        if !ctx.is_active_admin() {
            return "Only staff members may disband the clans of others.".to_string();
        }
        let tag = args.join(" ");
        let Some(clan) = ctx.state.db.get_clan_by_tag(&tag).await.ok().flatten() else {
            return "Could not find a clan by that tag.".to_string();
        };
        return match ctx
            .state
            .db
            .disband_clan_by_staff(ctx.user_id as i64, clan.id)
            .await
        {
            Ok(Some(c)) => format!("[{}] {} disbanded.", c.tag, c.name),
            Ok(None) => "Could not find a clan by that tag.".to_string(),
            Err(_) => "Failed to disband clan.".to_string(),
        };
    }

    let Some(clan) = ctx
        .state
        .db
        .get_user_clan(ctx.user_id as i64)
        .await
        .ok()
        .flatten()
    else {
        return "You're not a member of a clan!".to_string();
    };
    match ctx.state.db.delete_clan(ctx.user_id as i64, clan.id).await {
        Ok(true) => format!("[{}] {} disbanded.", clan.tag, clan.name),
        Err(CoreError::Validation(msg)) if msg == "forbidden" => {
            "Only the clan owner can disband this clan.".to_string()
        }
        _ => "Failed to disband clan.".to_string(),
    }
}

async fn clan_transfer(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if ctx.is_restricted() {
        return "Restricted accounts cannot manage clans.".to_string();
    }
    if args.is_empty() {
        return "Invalid syntax: !clan transfer <username>".to_string();
    }
    let target_name = args.join(" ");
    match ctx
        .state
        .db
        .transfer_clan_ownership(ctx.user_id as i64, &target_name)
        .await
    {
        Ok((clan, target)) => format!(
            "Ownership of [{}] {} was transferred to {}.",
            clan.tag, clan.name, target.username
        ),
        Err(CoreError::Validation(msg)) if msg == "not_owner" => {
            "You must own a clan to transfer its ownership.".to_string()
        }
        Err(CoreError::Validation(msg)) if msg == "already_owner" => {
            "You already own your clan!".to_string()
        }
        Err(CoreError::Validation(msg)) if msg == "target_not_member" => {
            "Could not find a member of your clan by that name.".to_string()
        }
        Err(_) => "Failed to transfer clan ownership.".to_string(),
    }
}

async fn clan_info(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if args.is_empty() {
        return "Invalid syntax: !clan info <tag>".to_string();
    }
    let tag = args.join(" ");
    let Some(clan) = ctx.state.db.get_clan_by_tag(&tag).await.ok().flatten() else {
        return "Could not find a clan by that tag.".to_string();
    };
    let members = ctx
        .state
        .db
        .list_clan_members_visible(clan.id, ctx.is_active_admin(), ctx.user_id as i64)
        .await
        .unwrap_or_default();
    let mut lines = vec![format!(
        "[{}] {} | Founded {} | {:.0}pp",
        clan.tag, clan.name, clan.created_at, clan.total_pp
    )];
    for m in members {
        let label = if m.clan_role == "owner" {
            "Owner"
        } else {
            "Member"
        };
        lines.push(format!("[{label}] {}", m.username));
    }
    lines.join("\n")
}

async fn clan_join(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if ctx.is_restricted() {
        return "Restricted accounts cannot join clans.".to_string();
    }
    if args.is_empty() {
        return "Invalid syntax: !clan join <tag>".to_string();
    }
    let tag = args.join(" ");
    let Some(clan) = ctx.state.db.get_clan_by_tag(&tag).await.ok().flatten() else {
        return "Could not find a clan by that tag.".to_string();
    };
    match ctx.state.db.join_clan(ctx.user_id as i64, clan.id).await {
        Ok(true) => format!("Joined [{}] {}.", clan.tag, clan.name),
        Ok(false) => "Could not find a clan by that tag.".to_string(),
        Err(CoreError::Validation(msg)) if msg == "conflict" => {
            "You already belong to a clan!".to_string()
        }
        Err(_) => "Failed to join clan.".to_string(),
    }
}

async fn clan_leave(ctx: &CommandCtx<'_>) -> String {
    if ctx.is_restricted() {
        return "Restricted accounts cannot leave clans.".to_string();
    }
    let Some(clan) = ctx
        .state
        .db
        .get_user_clan(ctx.user_id as i64)
        .await
        .ok()
        .flatten()
    else {
        return "You're not in a clan.".to_string();
    };
    if clan.owner_id == ctx.user_id as i64 && clan.member_count > 1 {
        return "You must transfer your clan's ownership before leaving it. Alternatively, you can use !clan disband."
            .to_string();
    }
    match ctx.state.db.leave_clan(ctx.user_id as i64).await {
        Ok(Some(_)) => format!("You have successfully left [{}] {}.", clan.tag, clan.name),
        Ok(None) => "You're not in a clan.".to_string(),
        Err(_) => "Failed to leave clan.".to_string(),
    }
}

async fn clan_list(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    let offset = match args.first() {
        None => 0usize,
        Some(p) if args.len() == 1 && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            let page: usize = p.parse().unwrap_or(0);
            if page == 0 {
                0
            } else {
                (page - 1) * 25
            }
        }
        _ => return "Invalid syntax: !clan list [page]".to_string(),
    };
    let clans = ctx.state.db.list_clans().await.unwrap_or_default();
    if offset >= clans.len() {
        return "No clans found.".to_string();
    }
    let mut lines = vec![format!(
        "{} clans listing ({} total).",
        ctx.state.config.server_name,
        clans.len()
    )];
    for (i, c) in clans.iter().skip(offset).take(25).enumerate() {
        lines.push(format!(
            "{}. [{}] {} ({} member(s), {:.0}pp)",
            offset + i + 1,
            c.tag,
            c.name,
            c.member_count,
            c.total_pp
        ));
    }
    lines.join("\n")
}
