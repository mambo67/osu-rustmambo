use super::*;

pub(super) async fn execute_mp_command(
    state: &AppState,
    user_id: i32,
    username: &str,
    live_user: Option<&osu_aio_core::UserRecord>,
    content: &str,
) -> Option<CommandReply> {
    let mut parts = content.split_whitespace();
    let _ = parts.next(); // !mp
    let cmd = parts.next().unwrap_or("help").to_ascii_lowercase();
    let args: Vec<String> = parts.map(str::to_string).collect();

    let is_restricted = live_user.is_none_or(|u| u.restricted != 0);
    if is_restricted && !matches!(cmd.as_str(), "help" | "h" | "settings" | "listref") {
        return None;
    }
    let is_admin = live_user.is_some_and(|u| crate::api::is_active_staff(u, false));
    let denied = "Host or admin only (and not while a game is in progress).".to_string();

    let text = match cmd.as_str() {
        "help" | "h" => Some(mp_help_text(is_admin)),
        "settings" => state.mp_settings_text(user_id),
        "abort" | "a" => Some(if state.mp_abort(user_id, is_admin) {
            "Match aborted.".to_string()
        } else {
            "Abort what? (host/ref/admin only while in progress)".to_string()
        }),
        "host" => {
            let target = args.join(" ");
            Some(
                if !target.is_empty() && state.mp_host_by_name(user_id, is_admin, &target) {
                    format!("Host transferred to {target}.")
                } else {
                    "Usage: !mp host <username> (host/ref/admin only, player must be in the room)"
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
                        if state.mp_set_map(user_id, is_admin, bm.id, name.clone(), bm.md5, bm.mode)
                        {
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
        "freemod" | "freemods" | "fm" | "fmods" => {
            match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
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
                _ => Some("Usage: !mp freemods <on|off>".to_string()),
            }
        }
        "kick" => {
            let target = args.join(" ");
            match state.mp_kick_by_name(user_id, is_admin, &target) {
                Some(name) => Some(format!("{name} was kicked from the room.")),
                None => Some("Usage: !mp kick <username> (host/ref/admin only)".to_string()),
            }
        }
        "start" | "st" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
            None => Some(match state.mp_start_cmd(user_id, is_admin, false) {
                Ok(()) => "Good luck!".to_string(),
                Err(msg) => msg.to_string(),
            }),
            Some("force") | Some("f") => Some(match state.mp_start_cmd(user_id, is_admin, true) {
                Ok(()) => "Good luck!".to_string(),
                Err(msg) => msg.to_string(),
            }),
            Some("cancel") | Some("c") => Some(if state.mp_cancel_start(user_id, is_admin) {
                "Match timer cancelled.".to_string()
            } else {
                denied
            }),
            Some(secs_str) => match secs_str.parse::<u64>() {
                Ok(secs) if (1..=300).contains(&secs) => {
                    Some(if state.mp_timer(user_id, is_admin, secs, true) {
                        format!("Match will start in {secs} second(s). !mp start cancel to cancel.")
                    } else {
                        denied
                    })
                }
                _ => Some("Usage: !mp start [force|cancel|1-300 seconds]".to_string()),
            },
        },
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
        "randpw" => Some(if state.mp_randpw(user_id, is_admin) {
            "Match password randomized.".to_string()
        } else {
            denied
        }),
        "invite" | "inv" => {
            let target = args.join(" ");
            if target.is_empty() {
                Some("Invalid syntax: !mp invite <name>".to_string())
            } else {
                Some(
                    match state.mp_invite_by_name(user_id, is_admin, username, &target) {
                        Ok(name) => format!("Invited {name} to the match."),
                        Err(msg) => msg.to_string(),
                    },
                )
            }
        }
        "addref" => {
            let target = args.join(" ");
            if target.is_empty() {
                Some("Invalid syntax: !mp addref <name>".to_string())
            } else {
                Some(match state.mp_addref(user_id, is_admin, &target) {
                    Ok(msg) | Err(msg) => msg,
                })
            }
        }
        "rmref" => {
            let target = args.join(" ");
            if target.is_empty() {
                Some("Invalid syntax: !mp rmref <name>".to_string())
            } else {
                Some(match state.mp_rmref(user_id, is_admin, &target) {
                    Ok(msg) | Err(msg) => msg,
                })
            }
        }
        "listref" => state
            .mp_listref(user_id)
            .map(|names| format!("{}.", names.join(", "))),
        "lock" => Some(if state.mp_lock_all(user_id, is_admin) {
            "All unused slots locked.".to_string()
        } else {
            denied
        }),
        "unlock" => Some(if state.mp_unlock_all(user_id, is_admin) {
            "All locked slots unlocked.".to_string()
        } else {
            denied
        }),
        "teams" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
            Some("ffa" | "freeforall" | "head-to-head") => {
                Some(if state.mp_set_teams(user_id, is_admin, 0) {
                    "Match team type updated.".to_string()
                } else {
                    denied
                })
            }
            Some("tag" | "coop" | "co-op" | "tag-coop") => {
                Some(if state.mp_set_teams(user_id, is_admin, 1) {
                    "Match team type updated.".to_string()
                } else {
                    denied
                })
            }
            Some("teams" | "team-vs" | "teams-vs") => {
                Some(if state.mp_set_teams(user_id, is_admin, 2) {
                    "Match team type updated.".to_string()
                } else {
                    denied
                })
            }
            Some("tag-teams" | "tag-team-vs" | "tag-teams-vs") => {
                Some(if state.mp_set_teams(user_id, is_admin, 3) {
                    "Match team type updated.".to_string()
                } else {
                    denied
                })
            }
            _ => Some("Unknown team type. (ffa, tag, teams, tag-teams)".to_string()),
        },
        "condition" | "cond" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
            Some("score") => Some(
                match state.mp_set_condition(user_id, is_admin, Some(0), false) {
                    Ok(()) => "Match win condition updated.".to_string(),
                    Err(msg) => msg.to_string(),
                },
            ),
            Some("accuracy" | "acc") => Some(
                match state.mp_set_condition(user_id, is_admin, Some(1), false) {
                    Ok(()) => "Match win condition updated.".to_string(),
                    Err(msg) => msg.to_string(),
                },
            ),
            Some("combo") => Some(
                match state.mp_set_condition(user_id, is_admin, Some(2), false) {
                    Ok(()) => "Match win condition updated.".to_string(),
                    Err(msg) => msg.to_string(),
                },
            ),
            Some("scorev2" | "v2") => Some(
                match state.mp_set_condition(user_id, is_admin, Some(3), false) {
                    Ok(()) => "Match win condition updated.".to_string(),
                    Err(msg) => msg.to_string(),
                },
            ),
            Some("pp") => Some(
                match state.mp_set_condition(user_id, is_admin, None, true) {
                    Ok(()) => "Match win condition updated.".to_string(),
                    Err(msg) => msg.to_string(),
                },
            ),
            _ => Some("Invalid win condition. (score, acc, combo, scorev2, *pp)".to_string()),
        },
        "scrim" | "autoref" => {
            let Some(raw) = args.first() else {
                return Some(CommandReply::public("Invalid syntax: !mp scrim <bo#>"));
            };
            let lower = raw.to_ascii_lowercase();
            let digits = lower.strip_prefix("bo").unwrap_or(&lower);
            let Ok(bo) = digits.parse::<u32>() else {
                return Some(CommandReply::public("Invalid syntax: !mp scrim <bo#>"));
            };
            Some(
                match state.mp_scrim_start(user_id, is_admin, username, bo) {
                    Ok(msg) => msg,
                    Err(msg) => msg.to_string(),
                },
            )
        }
        "endscrim" | "end" => Some(match state.mp_scrim_end(user_id, is_admin) {
            Ok(msg) => msg,
            Err(msg) => msg.to_string(),
        }),
        "rematch" | "rm" => Some(match state.mp_scrim_rematch(user_id, is_admin, username) {
            Ok(msg) | Err(msg) => msg,
        }),
        "force" | "f" => {
            if !is_admin {
                return Some(CommandReply::hidden(
                    "Permission denied: admin or owner required.",
                ));
            }
            let target = args.join(" ");
            if target.is_empty() {
                return Some(CommandReply::hidden("Invalid syntax: !mp force <name>"));
            }
            let msg = match state.mp_force_join(user_id, is_admin, &target) {
                Ok(m) => m,
                Err(e) => e.to_string(),
            };
            return Some(CommandReply::hidden(msg));
        }
        _ => Some("Unknown command. Try !mp help.".to_string()),
    };

    text.map(CommandReply::public)
}

fn mp_help_text(is_admin: bool) -> String {
    let mut lines = vec![
        "!mp settings | !mp map <id> | !mp mods <mods|freemod> | !mp freemods <on|off> (fm, fmods)",
        "!mp start [force|cancel|secs] (st) | !mp abort (a) | !mp timer <secs> | !mp aborttimer",
        "!mp host <user> | !mp kick <user> | !mp hostrotate <on|off> | !mp randpw | !mp invite <user> (inv)",
        "!mp addref <user> | !mp rmref <user> | !mp listref | !mp lock | !mp unlock",
        "!mp teams <ffa|tag|teams|tag-teams> | !mp condition <score|acc|combo|scorev2|pp> (cond)",
        "!mp scrim <bo#> (autoref) | !mp endscrim (end) | !mp rematch (rm)",
    ];
    if is_admin {
        lines.push("!mp force <user> (f): Force player into room (Admin/Owner)");
    }
    lines.join("\n")
}
