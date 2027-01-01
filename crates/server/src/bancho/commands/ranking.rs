use super::beatmaps::resolve_context_beatmap;
use super::*;

pub(super) async fn cmd_requests(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_nominator() {
        return "Permission denied: nominator or staff required.".to_string();
    }
    if !args.is_empty() {
        return "Invalid syntax: !requests".to_string();
    }
    match ctx.state.db.list_rank_requests(false, 20).await {
        Ok(rows) if rows.is_empty() => "The queue is clean! (0 map request(s))".to_string(),
        Ok(rows) => {
            let mut lines = vec![format!("Total pending rank requests: {}", rows.len())];
            for r in rows {
                lines.push(format!(
                    "#{} [https://{}/b/{} {} - {} [{}]] by {} (target={})",
                    r.id,
                    ctx.state.config.domain,
                    r.beatmap_id,
                    r.artist,
                    r.title,
                    r.version,
                    r.requester_username,
                    r.target_status
                ));
            }
            lines.join("\n")
        }
        Err(_) => "Failed to load rank requests.".to_string(),
    }
}

pub(super) async fn cmd_map(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_nominator() {
        return "Permission denied: nominator or staff required.".to_string();
    }
    if args.len() != 2 {
        return "Invalid syntax: !map <rank|approved|qualified|love|unrank> <map|set>".to_string();
    }
    let status_name = args[0].to_ascii_lowercase();
    let scope = args[1].to_ascii_lowercase();
    let new_status = match status_name.as_str() {
        "rank" | "ranked" => 2,
        "approved" | "approve" => 3,
        "qualified" | "qualify" => 4,
        "love" | "loved" => 5,
        "unrank" | "pending" => 0,
        _ => {
            return "Invalid syntax: !map <rank|approved|qualified|love|unrank> <map|set>"
                .to_string();
        }
    };
    if scope != "map" && scope != "set" {
        return "Invalid syntax: !map <rank|approved|qualified|love|unrank> <map|set>".to_string();
    }

    let Some((bm, _, _)) = resolve_context_beatmap(ctx.state, ctx.token, ctx.user_id).await else {
        return "Please /np a map first!".to_string();
    };

    if scope == "map" {
        match ctx
            .state
            .db
            .update_beatmap_status_with_audit(&bm.md5, new_status, Some(ctx.user_id as i64))
            .await
        {
            Ok(Some(updated)) => {
                let _ = ctx
                    .state
                    .db
                    .resolve_pending_rank_requests_for_md5s(
                        std::slice::from_ref(&updated.md5),
                        ctx.user_id as i64,
                        new_status != 0,
                    )
                    .await;
                if matches!(new_status, 2 | 3) {
                    crate::api::spawn_pp_recalc(ctx.state.clone(), updated.md5.clone());
                }
                format!(
                    "[https://{}/b/{} {} - {} [{}]] updated to {status_name} ({new_status}).",
                    ctx.state.config.domain,
                    updated.id,
                    updated.artist,
                    updated.title,
                    updated.version
                )
            }
            _ => "Beatmap must be cached first before changing status.".to_string(),
        }
    } else {
        match ctx
            .state
            .db
            .update_beatmapset_status_with_audit(bm.set_id, new_status, Some(ctx.user_id as i64))
            .await
        {
            Ok(updated) if !updated.is_empty() => {
                let md5s: Vec<String> = updated.iter().map(|b| b.md5.clone()).collect();
                let _ = ctx
                    .state
                    .db
                    .resolve_pending_rank_requests_for_md5s(
                        &md5s,
                        ctx.user_id as i64,
                        new_status != 0,
                    )
                    .await;
                if matches!(new_status, 2 | 3) {
                    for md5 in md5s {
                        crate::api::spawn_pp_recalc(ctx.state.clone(), md5);
                    }
                }
                format!(
                    "Beatmapset {} ({} map(s)) updated to {status_name} ({new_status}).",
                    bm.set_id,
                    updated.len()
                )
            }
            Ok(_) => "No cached maps found for that beatmapset.".to_string(),
            Err(_) => "Failed to update beatmapset status.".to_string(),
        }
    }
}

pub(super) async fn cmd_sync(ctx: &CommandCtx<'_>) -> String {
    if !ctx.is_active_admin() {
        "Permission denied: admin or owner required.".to_string()
    } else if ctx.current_md5.is_empty() {
        "Select a beatmap in osu! first, then run !sync.".to_string()
    } else {
        match crate::beatmap_cache::fetch_and_store_beatmap_by_md5(ctx.state, &ctx.current_md5)
            .await
        {
            Some((bm, _)) => {
                if let Err(e) = ctx
                    .state
                    .db
                    .insert_audit_log(
                        ctx.user_id as i64,
                        "sync_beatmaps",
                        "beatmap",
                        &bm.md5,
                        "synced=1",
                    )
                    .await
                {
                    tracing::warn!("failed to record !sync audit log: {e}");
                }
                format!(
                    "Synced {} - {} [{}] (status={})",
                    bm.artist, bm.title, bm.version, bm.status
                )
            }
            None => "Beatmap not found on Bancho mirror.".to_string(),
        }
    }
}

pub(super) async fn cmd_rank(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_admin() {
        return "Permission denied: admin or owner required.".to_string();
    }
    if ctx.current_md5.is_empty() {
        return "Select a beatmap in osu! first, then run !rank <status>.".to_string();
    }
    let status_arg = args
        .first()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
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
            let _ = crate::beatmap_cache::ensure_beatmap(ctx.state, &ctx.current_md5).await;
            match ctx
                .state
                .db
                .update_beatmap_status_with_audit(&ctx.current_md5, st, Some(ctx.user_id as i64))
                .await
            {
                Ok(Some(bm)) => {
                    if matches!(st, 2 | 3) {
                        crate::api::spawn_pp_recalc(ctx.state.clone(), ctx.current_md5.clone());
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

pub(super) async fn cmd_recalc(ctx: &CommandCtx<'_>, args: &[String]) -> String {
    if !ctx.is_active_owner() {
        return "Permission denied: owner required.".to_string();
    }
    if args.first().is_some_and(|a| a.eq_ignore_ascii_case("all")) {
        if ctx
            .state
            .bulk_pp_recalc_inflight
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return "Bulk PP recalculation is already running.".to_string();
        }
        let state = ctx.state.clone();
        let actor_id = ctx.user_id;
        let username = ctx.username.to_string();
        tokio::spawn(async move {
            let reply =
                match crate::api::execute_bulk_pp_recalc(&state, actor_id as i64, false).await {
                    Ok(s) => format!(
                        "Bulk PP recalc done: scanned={} updated={} scores={} missing={} failed={}",
                        s.maps_scanned,
                        s.maps_updated,
                        s.scores_updated,
                        s.maps_skipped_missing_file,
                        s.maps_failed
                    ),
                    Err((_, msg)) => format!("Bulk PP recalc aborted: {msg}"),
                };
            let mut w = PacketWriter::new();
            w.write_send_message(
                &state.config.bot_name,
                &reply,
                &username,
                state.config.bot_id,
            );
            state.enqueue_for_user(actor_id, &w.finish());
        });
        return "Started bulk PP recalculation in background. You will receive a PM when finished."
            .to_string();
    }

    let Some((bm, _, _)) = resolve_context_beatmap(ctx.state, ctx.token, ctx.user_id).await else {
        return "Please /np a map first, or use !recalc all.".to_string();
    };
    if !matches!(bm.status, 2 | 3) {
        return "Only ranked or approved beatmaps can be recalculated.".to_string();
    }
    crate::api::spawn_pp_recalc(ctx.state.clone(), bm.md5.clone());
    format!(
        "Queued PP recalculation for {} - {} [{}].",
        bm.artist, bm.title, bm.version
    )
}
