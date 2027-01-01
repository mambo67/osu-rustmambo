use super::*;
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
