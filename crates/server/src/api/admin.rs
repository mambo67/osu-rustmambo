#[allow(unused_imports)]
use std::net::{IpAddr, SocketAddr};
#[allow(unused_imports)]
use std::path::PathBuf;

#[allow(unused_imports)]
use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
#[allow(unused_imports)]
use osu_aio_core::auth::{hash_plaintext_password, verify_plaintext_password};
#[allow(unused_imports)]
use osu_aio_core::{
    encode_osr_file, is_admin_or_owner, is_owner, privileges_for_role, role_from_privileges,
    CoreError, UserRecord, UserScoreEntry,
};
#[allow(unused_imports)]
use serde::{Deserialize, Serialize};

use crate::state::AppState;

#[allow(unused_imports)]
use super::{
    extract_bearer_token, extract_client_ip, hash_password_blocking, internal_error, is_valid_md5,
    json_error, parse_country_filter, parse_rx_flag, require_auth_user, require_staff,
    serialize_admin_user_summary, serialize_private_user, serialize_public_user,
    serialize_user_score, verify_password_blocking, with_private_no_store,
};

#[derive(Debug, Default, Deserialize)]
pub struct AdminUsersQuery {
    pub q: Option<String>,
    pub role: Option<String>,
    pub restricted: Option<String>,
    pub page: Option<i64>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// `GET /api/admin/users` (Admin/Owner only) — paginated, minimal payload (no email/bio).
pub async fn admin_list_users(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AdminUsersQuery>,
) -> Response {
    if let Err(err_res) = require_staff(&state, &headers, false).await {
        return err_res;
    }

    let role = match q.role.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("all") => None,
        Some(r) => {
            let lower = r.to_ascii_lowercase();
            if !matches!(
                lower.as_str(),
                "owner" | "admin" | "mod" | "bat" | "supporter" | "player"
            ) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid role filter (expected: owner, admin, mod, bat, supporter, player)",
                );
            }
            Some(lower)
        }
    };

    let restricted = match q
        .restricted
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None | Some("all") => None,
        Some(v) if v.eq_ignore_ascii_case("true") || v == "1" => Some(true),
        Some(v) if v.eq_ignore_ascii_case("false") || v == "0" => Some(false),
        Some(_) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid restricted filter (expected: true, false, 1, 0, or all)",
            );
        }
    };

    let limit = q.limit.unwrap_or(25).clamp(1, 100);
    let (page, offset) = match q.offset {
        Some(off) => {
            let clamped = off.max(0);
            ((clamped / limit) + 1, clamped)
        }
        None => {
            let p = q.page.unwrap_or(1).max(1);
            (p, (p - 1).saturating_mul(limit))
        }
    };

    match state
        .db
        .list_users_paginated(q.q.as_deref(), role.as_deref(), restricted, limit, offset)
        .await
    {
        Ok((users, total)) => {
            let list: Vec<serde_json::Value> =
                users.iter().map(serialize_admin_user_summary).collect();
            let total_pages = if total == 0 {
                1
            } else {
                (total + limit - 1) / limit
            };
            with_private_no_store(
                Json(serde_json::json!({
                    "items": list,
                    "total": total,
                    "page": page,
                    "limit": limit,
                    "offset": offset,
                    "total_pages": total_pages,
                }))
                .into_response(),
            )
        }
        Err(CoreError::Validation(msg)) => json_error(StatusCode::BAD_REQUEST, msg),
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/admin/users/{id}` (Admin/Owner only) — full private user detail including email.
pub async fn admin_get_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    if let Err(err_res) = require_staff(&state, &headers, false).await {
        return err_res;
    }
    if id <= 1 {
        return json_error(StatusCode::NOT_FOUND, "user not found");
    }
    match state.db.get_user_by_id(id).await {
        Ok(Some(user)) => with_private_no_store(
            Json(serde_json::json!({ "user": serialize_private_user(&user) })).into_response(),
        ),
        Ok(None) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateRoleRequest {
    pub role: String,
}

/// `PATCH /api/admin/users/{id}/role` (Owner only)
pub async fn admin_update_user_role(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<UpdateRoleRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, true).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };

    let Some(new_privs) = privileges_for_role(&req.role) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid role (expected: owner, admin, mod, bat, supporter, player)",
        );
    };

    match state
        .db
        .update_user_role_atomic(actor.id, id, new_privs)
        .await
    {
        Ok(Some(updated)) => {
            if let Some(token) = state
                .user_tokens
                .get(&(id as i32))
                .map(|t| t.value().clone())
            {
                if let Some(mut session) = state.sessions.get_mut(&token) {
                    session.privileges = new_privs as i32;
                }
            }
            Json(serde_json::json!({ "user": serialize_private_user(&updated) })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(CoreError::Validation(msg)) => json_error(StatusCode::BAD_REQUEST, msg),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateBeatmapStatusRequest {
    pub status: i64,
}

/// `PATCH /api/admin/beatmaps/{md5}/status` (Admin/Owner only)
pub async fn admin_update_beatmap_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(md5): Path<String>,
    Json(req): Json<UpdateBeatmapStatusRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };

    if !is_valid_md5(&md5) {
        return json_error(StatusCode::BAD_REQUEST, "invalid beatmap md5 format");
    }

    if !matches!(req.status, 0 | 2 | 3 | 4 | 5) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid status (allowed: 0=Pending, 2=Ranked, 3=Approved, 4=Qualified, 5=Loved)",
        );
    }

    match state
        .db
        .update_beatmap_status_with_audit(&md5, req.status, Some(actor.id))
        .await
    {
        Ok(Some(bm)) => {
            if matches!(req.status, 2 | 3) {
                spawn_pp_recalc(state.clone(), md5.clone());
            }
            Json(serde_json::json!({ "beatmap": bm })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "beatmap not found"),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct RestrictRequest {
    pub restricted: bool,
    pub reason: Option<String>,
}

/// `PATCH /api/admin/users/{id}/restrict` (Admin/Owner only)
pub async fn admin_restrict_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<RestrictRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    // Permission/target checks + update + audit row are one transaction.
    match state
        .db
        .set_user_restricted_atomic(
            actor.id,
            id,
            req.restricted,
            req.reason.as_deref().unwrap_or(""),
        )
        .await
    {
        Ok(Some(updated)) => {
            if req.restricted {
                // Leave multiplayer/spectator and notify if online.
                state.mp_leave(id as i32);
                state.stop_spectating(id as i32);
                if let Some(token) = state
                    .user_tokens
                    .get(&(id as i32))
                    .map(|t| t.value().clone())
                {
                    if let Some(mut session) = state.sessions.get_mut(&token) {
                        session.restricted = true;
                        let mut w = bancho_protocol::PacketWriter::new();
                        w.write_notification(
                            "Your account has been restricted. Public chat and multiplayer are disabled.",
                        );
                        session.enqueue(&w.finish());
                    }
                }
            } else if let Some(token) = state
                .user_tokens
                .get(&(id as i32))
                .map(|t| t.value().clone())
            {
                if let Some(mut session) = state.sessions.get_mut(&token) {
                    session.restricted = false;
                }
            }
            Json(serde_json::json!({ "user": serialize_private_user(&updated) })).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(CoreError::Validation(msg)) => json_error(
            if msg.contains("owner") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            },
            msg,
        ),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct AuditQuery {
    pub limit: Option<i64>,
}

/// `GET /api/admin/audit?limit=50` (Admin/Owner only)
pub async fn admin_audit_log(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<AuditQuery>,
) -> Response {
    if let Err(err_res) = require_staff(&state, &headers, false).await {
        return err_res;
    }
    match state.db.list_audit_logs(q.limit.unwrap_or(50)).await {
        Ok(rows) => with_private_no_store(Json(rows).into_response()),
        Err(e) => internal_error("request failed", e),
    }
}

/// Background PP recalculation after a beatmap becomes Ranked/Approved.
/// Never blocks the admin response; CPU work is semaphore-gated.
pub(crate) fn spawn_pp_recalc(state: AppState, beatmap_md5: String) {
    // Dedupe concurrent recalcs of the same map.
    if !state.pp_recalc_inflight.insert(beatmap_md5.clone()) {
        return;
    }
    tokio::spawn(async move {
        let result = pp_recalc_inner(&state, &beatmap_md5).await;
        state.pp_recalc_inflight.remove(&beatmap_md5);
        if let Err(message) = result {
            tracing::warn!(beatmap_md5 = %beatmap_md5, "pp recalc skipped: {message}");
        }
    });
}

fn score_to_pp_hits(score: &osu_aio_core::PpRecalcScoreRow) -> osu_aio_core::PpHitResults {
    osu_aio_core::PpHitResults {
        n300: score.count_300.max(0) as u32,
        n100: score.count_100.max(0) as u32,
        n50: score.count_50.max(0) as u32,
        n_geki: score.count_geki.max(0) as u32,
        n_katu: score.count_katu.max(0) as u32,
        misses: score.count_miss.max(0) as u32,
        legacy_total_score: Some(score.score),
    }
}

enum MapRecalcOutcome {
    Updated(usize),
    NoScores,
    Md5Mismatch,
    MissingFile,
    StatusChanged,
    AlreadyInflight,
    Failed(String),
}

async fn load_checked_beatmap_for_recalc(
    state: Option<&AppState>,
    data_dir: &str,
    beatmap_id: i64,
    md5: &str,
    fetch_missing: bool,
) -> Result<std::sync::Arc<osu_aio_core::CheckedBeatmap>, osu_aio_core::BeatmapLoadError> {
    let local_path = crate::beatmap_cache::cached_osu_path(data_dir, beatmap_id);
    let expected_md5 = md5.to_string();
    let local_res = tokio::task::spawn_blocking(move || {
        osu_aio_core::CheckedBeatmap::from_file_verified(&local_path, &expected_md5)
    })
    .await
    .map_err(|e| osu_aio_core::BeatmapLoadError::Invalid(e.to_string()))?;

    match local_res {
        Ok(checked) => Ok(std::sync::Arc::new(checked)),
        Err(first_err) => {
            if fetch_missing {
                if let Some(st) = state {
                    if let Some((_, Some(fetched))) =
                        crate::beatmap_cache::ensure_beatmap(st, md5).await
                    {
                        let expected_md5 = md5.to_string();
                        let fetched_res = tokio::task::spawn_blocking(move || {
                            osu_aio_core::CheckedBeatmap::from_file_verified(
                                &fetched,
                                &expected_md5,
                            )
                        })
                        .await
                        .map_err(|e| osu_aio_core::BeatmapLoadError::Invalid(e.to_string()))?;
                        return match fetched_res {
                            Ok(checked) => Ok(std::sync::Arc::new(checked)),
                            Err(osu_aio_core::BeatmapLoadError::Missing) => Err(first_err),
                            Err(e) => Err(e),
                        };
                    }
                }
            }
            Err(first_err)
        }
    }
}

async fn compute_map_pp_updates(
    state: Option<&AppState>,
    checked: std::sync::Arc<osu_aio_core::CheckedBeatmap>,
    scores: Vec<osu_aio_core::PpRecalcScoreRow>,
) -> Result<Vec<(i64, f64)>, String> {
    match state {
        Some(st) => {
            let mut updates = Vec::with_capacity(scores.len());
            for score in scores {
                let _cpu = st.acquire_cpu_permit().await;
                let checked = std::sync::Arc::clone(&checked);
                let mode = score.mode.clamp(0, 3) as u8;
                let mods = score.mods.max(0) as u32;
                let combo = score.max_combo.max(0) as u32;
                let hits = score_to_pp_hits(&score);
                let score_id = score.id;
                let summary = tokio::task::spawn_blocking(move || {
                    checked.calculate_for_mode_with_hits(mode, mods, combo, hits)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
                updates.push((score_id, summary.pp));
            }
            Ok(updates)
        }
        None => tokio::task::spawn_blocking(move || {
            let mut updates = Vec::with_capacity(scores.len());
            for score in scores {
                let pp = checked
                    .calculate_for_mode_with_hits(
                        score.mode.clamp(0, 3) as u8,
                        score.mods.max(0) as u32,
                        score.max_combo.max(0) as u32,
                        score_to_pp_hits(&score),
                    )
                    .map_err(|e| e.to_string())?
                    .pp;
                updates.push((score.id, pp));
            }
            Ok::<Vec<(i64, f64)>, String>(updates)
        })
        .await
        .map_err(|e| e.to_string())?,
    }
}

async fn recalc_beatmap_pp_once(
    state: Option<&AppState>,
    db: &osu_aio_core::Database,
    data_dir: &str,
    beatmap_id: i64,
    md5: &str,
    fetch_missing: bool,
) -> MapRecalcOutcome {
    let checked = match load_checked_beatmap_for_recalc(
        state,
        data_dir,
        beatmap_id,
        md5,
        fetch_missing,
    )
    .await
    {
        Ok(c) => c,
        Err(osu_aio_core::BeatmapLoadError::Missing) => return MapRecalcOutcome::MissingFile,
        Err(osu_aio_core::BeatmapLoadError::Md5Mismatch) => return MapRecalcOutcome::Md5Mismatch,
        Err(osu_aio_core::BeatmapLoadError::Invalid(msg)) => {
            return MapRecalcOutcome::Failed(msg);
        }
    };

    let scores = match db.scores_for_pp_recalc(md5).await {
        Ok(rows) => rows,
        Err(e) => return MapRecalcOutcome::Failed(e.to_string()),
    };
    if scores.is_empty() {
        return MapRecalcOutcome::NoScores;
    }

    // Compute everything from the single verified snapshot with no DB lock held.
    let updates = match compute_map_pp_updates(state, checked, scores).await {
        Ok(u) => u,
        Err(e) => return MapRecalcOutcome::Failed(e),
    };
    let count = updates.len();
    match db.apply_pp_recalc(md5, &updates).await {
        Ok(true) => MapRecalcOutcome::Updated(count),
        Ok(false) => MapRecalcOutcome::StatusChanged,
        Err(e) => MapRecalcOutcome::Failed(e.to_string()),
    }
}

async fn pp_recalc_inner(state: &AppState, beatmap_md5: &str) -> Result<(), String> {
    let cached = state
        .db
        .get_beatmap_by_md5(beatmap_md5)
        .await
        .map_err(|e| e.to_string())?;
    let bm = match cached {
        Some(bm) if bm.id > 0 && bm.title != "Unknown Title" => bm,
        _ => match crate::beatmap_cache::ensure_beatmap(state, beatmap_md5).await {
            Some((bm, _)) if bm.id > 0 => bm,
            _ => return Err("beatmap not cached".to_string()),
        },
    };
    match recalc_beatmap_pp_once(
        Some(state),
        &state.db,
        &state.config.data_dir,
        bm.id,
        beatmap_md5,
        true,
    )
    .await
    {
        MapRecalcOutcome::Updated(_) | MapRecalcOutcome::NoScores => Ok(()),
        MapRecalcOutcome::MissingFile => Err("beatmap file missing".to_string()),
        MapRecalcOutcome::StatusChanged => Err("beatmap status changed during recalc".to_string()),
        MapRecalcOutcome::AlreadyInflight => Err("beatmap recalculation already in flight".into()),
        MapRecalcOutcome::Md5Mismatch => Err("beatmap MD5 mismatch".into()),
        MapRecalcOutcome::Failed(msg) => Err(msg),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct BulkPpRecalcRequest {
    #[serde(default)]
    pub fetch_missing: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BulkPpRecalcSummary {
    pub maps_scanned: usize,
    pub maps_updated: usize,
    pub scores_updated: usize,
    pub maps_skipped_missing_file: usize,
    pub maps_skipped_status_changed: usize,
    #[serde(default)]
    pub maps_skipped_inflight: usize,
    pub maps_failed: usize,
}

struct MapRecalcGuard {
    inflight: std::sync::Arc<dashmap::DashSet<String>>,
    md5: String,
}

impl Drop for MapRecalcGuard {
    fn drop(&mut self) {
        self.inflight.remove(&self.md5);
    }
}

/// Offline bulk PP recalculation across all Ranked/Approved beatmaps that have
/// eligible scores and locally cached `.osu` files (used by `--recalc-all-pp`).
pub async fn recalculate_all_ranked_pp_offline(
    db: &osu_aio_core::Database,
    data_dir: &str,
) -> Result<BulkPpRecalcSummary, CoreError> {
    let beatmaps = db.list_ranked_beatmaps_for_pp_recalc().await?;
    let mut summary = BulkPpRecalcSummary {
        maps_scanned: beatmaps.len(),
        ..Default::default()
    };

    for (beatmap_id, md5) in beatmaps {
        match recalc_beatmap_pp_once(None, db, data_dir, beatmap_id, &md5, false).await {
            MapRecalcOutcome::Updated(count) => {
                summary.maps_updated += 1;
                summary.scores_updated += count;
            }
            MapRecalcOutcome::NoScores => {}
            MapRecalcOutcome::MissingFile => {
                summary.maps_skipped_missing_file += 1;
            }
            MapRecalcOutcome::StatusChanged => {
                summary.maps_skipped_status_changed += 1;
            }
            MapRecalcOutcome::AlreadyInflight => {
                summary.maps_skipped_inflight += 1;
            }
            MapRecalcOutcome::Md5Mismatch => {
                tracing::warn!(beatmap_id, "beatmap MD5 mismatch");
                summary.maps_failed += 1;
            }
            MapRecalcOutcome::Failed(e) => {
                tracing::warn!(beatmap_md5 = %md5, error = %e, "bulk pp recalc failed for beatmap");
                summary.maps_failed += 1;
            }
        }
    }

    Ok(summary)
}

pub(crate) mod pp_jobs;
pub(crate) use pp_jobs::execute_bulk_pp_recalc;
pub use pp_jobs::{cancel_pp_job, pp_history, pp_status, start_pp_job};

/// `POST /api/admin/recalculate-all-pp` (Owner only)
/// Recomputes PP for every Ranked/Approved beatmap with eligible scores using
/// the Akatsuki-parity calculators, updating each beatmap atomically without
/// holding database write locks during CPU calculation.
pub async fn admin_recalculate_all_pp(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_staff(&state, &headers, true).await {
        Ok(u) => u,
        Err(r) => return r,
    };

    let req: BulkPpRecalcRequest = if body.is_empty() {
        BulkPpRecalcRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "invalid JSON payload"),
        }
    };

    match execute_bulk_pp_recalc(&state, actor.id, req.fetch_missing).await {
        Ok(summary) => Json(summary).into_response(),
        Err((status, msg)) => json_error(status, msg),
    }
}

#[derive(serde::Deserialize)]
pub struct CreateInviteRequest {
    #[serde(default)]
    pub max_uses: Option<i64>,
    #[serde(default)]
    pub expires_in_hours: Option<i64>,
}

pub async fn admin_create_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateInviteRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let max_uses = req.max_uses.unwrap_or(1);
    let hours = req.expires_in_hours.unwrap_or(168);
    if !(1..=100).contains(&max_uses) || !(1..=720).contains(&hours) {
        return json_error(StatusCode::BAD_REQUEST, "invalid invite parameters");
    }
    let code = uuid::Uuid::new_v4().to_string();
    match state
        .db
        .create_invite_with_audit(&code, actor.id, max_uses, hours)
        .await
    {
        Ok(expires_at) => with_private_no_store(
            Json(serde_json::json!({
                "code": code,
                "max_uses": max_uses,
                "expires_at": expires_at,
            }))
            .into_response(),
        ),
        Err(e) => internal_error("create invite failed", e),
    }
}

pub async fn admin_list_invites(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_staff(&state, &headers, false).await {
        return r;
    }
    match state.db.list_invites().await {
        Ok(rows) => with_private_no_store(Json(serde_json::json!({"invites": rows.iter().map(|r| serde_json::json!({"code":r.0,"max_uses":r.1,"uses":r.2,"expires_at":r.3,"revoked":r.4!=0,"created_at":r.5})).collect::<Vec<_>>()})).into_response()),
        Err(e) => internal_error("list invites failed", e),
    }
}

pub async fn admin_revoke_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.db.revoke_invite_with_audit(&code, actor.id).await {
        Ok(true) => Json(serde_json::json!({"ok":true})).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "invite not found"),
        Err(e) => internal_error("revoke invite failed", e),
    }
}

pub async fn admin_reset_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if id == 1 {
        return json_error(StatusCode::BAD_REQUEST, "cannot reset bot account");
    }
    let target = match state.db.get_user_by_id(id).await {
        Ok(Some(u)) => u,
        _ => return json_error(StatusCode::NOT_FOUND, "user not found"),
    };
    if !is_owner(actor.privileges) && is_admin_or_owner(target.privileges) {
        return json_error(StatusCode::FORBIDDEN, "admin cannot reset admin or owner");
    }
    let token_id = uuid::Uuid::new_v4().to_string();
    let secret = uuid::Uuid::new_v4().to_string();
    let hash = match hash_password_blocking(&state, secret.clone()).await {
        Ok(h) => h,
        Err(e) => return internal_error("reset token hash failed", e),
    };
    match state
        .db
        .create_reset_token_with_audit(&token_id, &hash, id, actor.id)
        .await
    {
        Ok(expires_at) => with_private_no_store(
            Json(serde_json::json!({"token": format!("{token_id}.{secret}"), "expires_at": expires_at}))
                .into_response(),
        ),
        Err(e) => internal_error("create reset token failed", e),
    }
}

#[derive(serde::Deserialize)]
pub struct SetAnnouncementRequest {
    pub message: Option<String>,
}

/// `PUT /api/admin/announcement` — sets or clears the live server announcement banner and broadcasts via Bancho.
pub async fn admin_set_announcement(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SetAnnouncementRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let trimmed = req
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(msg) = trimmed {
        if msg.chars().count() > 300 || msg.chars().any(char::is_control) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "announcement must be at most 300 printable characters",
            );
        }
    }
    if let Err(e) = state
        .db
        .set_live_announcement_with_audit(actor.id, trimmed)
        .await
    {
        return internal_error("failed to update announcement", e);
    }
    if let Some(msg) = trimmed {
        let mut nw = bancho_protocol::PacketWriter::new();
        nw.write_notification(&format!("[Announcement] {msg}"));
        state.broadcast_except(None, &nw.finish());
    }
    Json(serde_json::json!({ "ok": true, "live_announcement": trimmed })).into_response()
}

#[derive(Debug, Deserialize)]
pub struct QueueQuery {
    pub status: Option<String>,
    pub limit: Option<i64>,
}
pub async fn admin_list_rank_requests(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<QueueQuery>,
) -> Response {
    if let Err(r) = require_staff(&state, &headers, false).await {
        return r;
    }
    match state
        .db
        .list_rank_requests(q.status.as_deref() == Some("all"), q.limit.unwrap_or(50))
        .await
    {
        Ok(rows) => {
            with_private_no_store(Json(serde_json::json!({"requests":rows})).into_response())
        }
        Err(e) => internal_error("request failed", e),
    }
}
#[derive(Debug, Deserialize)]
pub struct ResolveRankRequest {
    pub action: String,
    pub status: Option<i64>,
}
pub async fn admin_resolve_rank_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<ResolveRankRequest>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let approve = match req.action.as_str() {
        "approve" => true,
        "reject" => false,
        _ => return json_error(StatusCode::BAD_REQUEST, "invalid action"),
    };
    if approve {
        if let Some(st) = req.status {
            if !matches!(st, 2 | 3 | 5) {
                return json_error(StatusCode::BAD_REQUEST, "invalid status");
            }
        }
    }
    match state
        .db
        .resolve_rank_request(id, actor.id, approve, req.status)
        .await
    {
        Ok(Some((md5, ns))) => {
            if approve && matches!(ns, 2 | 3) {
                spawn_pp_recalc(state.clone(), md5);
            }
            Json(serde_json::json!({"ok":true})).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "rank request not found"),
        Err(osu_aio_core::CoreError::Validation(m)) if m == "conflict" => {
            json_error(StatusCode::CONFLICT, "rank request already resolved")
        }
        Err(e) => internal_error("request failed", e),
    }
}
pub async fn admin_list_flags(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<QueueQuery>,
) -> Response {
    if let Err(r) = require_staff(&state, &headers, false).await {
        return r;
    }
    match state
        .db
        .list_score_flags(q.status.as_deref() == Some("all"), q.limit.unwrap_or(50))
        .await
    {
        Ok(mut rows) => {
            let available = crate::replay_availability::check(
                &state.config.data_dir,
                rows.iter().map(|s| (s.score_id, s.replay_hash.as_deref())),
            )
            .await;
            for f in &mut rows {
                f.has_replay = available.contains(&f.score_id);
            }
            with_private_no_store(Json(serde_json::json!({"flags":rows})).into_response())
        }
        Err(e) => internal_error("request failed", e),
    }
}
#[derive(Debug, Deserialize)]
pub struct ResolveFlag {
    pub action: String,
}
pub async fn admin_resolve_flag(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<ResolveFlag>,
) -> Response {
    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let restrict = match req.action.as_str() {
        "restrict" => true,
        "dismiss" => false,
        _ => return json_error(StatusCode::BAD_REQUEST, "invalid action"),
    };
    match state.db.resolve_score_flag(id, actor.id, restrict).await {
        Ok(Some(target)) => {
            if restrict {
                if let Some(token) = state
                    .user_tokens
                    .get(&(target as i32))
                    .map(|t| t.value().clone())
                {
                    if let Some(mut sess) = state.sessions.get_mut(&token) {
                        sess.restricted = true;
                        let mut w = bancho_protocol::PacketWriter::new();
                        w.write_notification("Your account has been restricted.");
                        sess.enqueue(&w.finish());
                    }
                }
                state.disconnect_user(target as i32);
            }
            Json(serde_json::json!({"ok":true})).into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "flag not found"),
        Err(osu_aio_core::CoreError::Validation(m)) if m == "conflict" => {
            json_error(StatusCode::CONFLICT, "flag already resolved")
        }
        Err(osu_aio_core::CoreError::Validation(m)) => json_error(
            if m.contains("owner") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            },
            m,
        ),
        Err(e) => internal_error("request failed", e),
    }
}

struct ReverifyGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for ReverifyGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ReverifyScoresRequest {
    #[serde(default)]
    pub mode: Option<i64>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ReverifyScoresResponse {
    pub scanned: usize,
    pub promoted: usize,
    pub skipped_missing_files: usize,
    pub failed_simulation: usize,
    pub affected_maps: usize,
}

enum ReverifyOutcome {
    Promoted(f64),
    MissingFiles,
    FailedSimulation,
}

/// `POST /api/admin/scores/reverify` (Admin/Owner only)
/// Re-simulates legacy passed `structural_only` native Taiko/Catch/Mania scores
/// against stored `.osr` replays and locally cached `.osu` beatmaps.
pub async fn admin_reverify_legacy_scores(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    use std::io::{ErrorKind, Read};
    use std::sync::atomic::Ordering;

    let actor = match require_staff(&state, &headers, false).await {
        Ok(u) => u,
        Err(r) => return r,
    };

    let req: ReverifyScoresRequest = if body.is_empty() {
        ReverifyScoresRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(parsed) => parsed,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "invalid JSON payload"),
        }
    };

    if let Some(m) = req.mode {
        if !matches!(m, 1..=3) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid mode (expected: 1=Taiko, 2=Catch, 3=Mania)",
            );
        }
    }
    let limit = req.limit.unwrap_or(500).clamp(1, 2000);

    if state
        .reverify_inflight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return json_error(
            StatusCode::CONFLICT,
            "legacy score re-verification is already running",
        );
    }
    let _guard = ReverifyGuard(state.reverify_inflight.clone());

    let candidates = match state
        .db
        .list_legacy_reverify_candidates(req.mode, limit)
        .await
    {
        Ok(rows) => rows,
        Err(e) => return internal_error("request failed", e),
    };

    let scanned = candidates.len();
    let mut skipped_missing_files = 0usize;
    let mut failed_simulation = 0usize;
    let mut promotions: Vec<(i64, String, f64)> = Vec::new();
    let replay_root = PathBuf::from(&state.config.data_dir).join("replays");

    for cand in candidates {
        let osu_path =
            crate::beatmap_cache::cached_osu_path(&state.config.data_dir, cand.beatmap_id);
        let replay_path = replay_root.join(format!("{}.osr", cand.score_id));
        let score_id = cand.score_id;
        let beatmap_md5 = cand.beatmap_md5.clone();

        let _cpu = state.acquire_cpu_permit().await;
        let outcome = tokio::task::spawn_blocking(move || {
            let osu_meta = match osu_path.symlink_metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == ErrorKind::NotFound => return ReverifyOutcome::MissingFiles,
                Err(_) => return ReverifyOutcome::FailedSimulation,
            };
            let replay_meta = match replay_path.symlink_metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == ErrorKind::NotFound => return ReverifyOutcome::MissingFiles,
                Err(_) => return ReverifyOutcome::FailedSimulation,
            };
            if !osu_meta.is_file()
                || !replay_meta.is_file()
                || replay_meta.len() > crate::replay_availability::MAX_REPLAY_BYTES
            {
                return ReverifyOutcome::FailedSimulation;
            }

            let mut raw_bytes = Vec::new();
            let read_ok = std::fs::File::open(&replay_path)
                .and_then(|f| {
                    f.take(crate::replay_availability::MAX_REPLAY_BYTES + 1)
                        .read_to_end(&mut raw_bytes)
                })
                .is_ok();
            if !read_ok || raw_bytes.len() as u64 > crate::replay_availability::MAX_REPLAY_BYTES {
                return ReverifyOutcome::FailedSimulation;
            }

            if let Some(expected_hash) = cand.replay_hash.as_deref() {
                if osu_aio_core::auth::sha256_hex(&raw_bytes) != expected_hash {
                    return ReverifyOutcome::FailedSimulation;
                }
            }

            let meta = osu_aio_core::ExpectedReplayMeta {
                beatmap_md5: &cand.beatmap_md5,
                username: &cand.username,
                mode: cand.mode.max(0) as u8,
                score: cand.score.max(0) as i32,
                max_combo: cand.max_combo.max(0) as u16,
                count_300: cand.count_300.max(0) as u16,
                count_100: cand.count_100.max(0) as u16,
                count_50: cand.count_50.max(0) as u16,
                count_geki: cand.count_geki.max(0) as u16,
                count_katu: cand.count_katu.max(0) as u16,
                count_miss: cand.count_miss.max(0) as u16,
                mods: cand.mods.max(0) as u32,
                passed: true,
            };

            let Ok(verified) = osu_aio_core::verify_replay_payload(&raw_bytes, &meta) else {
                return ReverifyOutcome::FailedSimulation;
            };

            let checked = match osu_aio_core::CheckedBeatmap::from_file_verified(
                &osu_path,
                &cand.beatmap_md5,
            ) {
                Ok(c) => c,
                Err(osu_aio_core::BeatmapLoadError::Missing) => {
                    return ReverifyOutcome::MissingFiles;
                }
                Err(
                    osu_aio_core::BeatmapLoadError::Invalid(_)
                    | osu_aio_core::BeatmapLoadError::Md5Mismatch,
                ) => {
                    return ReverifyOutcome::FailedSimulation;
                }
            };

            let hits = osu_aio_core::PpHitResults {
                n300: cand.count_300.max(0) as u32,
                n100: cand.count_100.max(0) as u32,
                n50: cand.count_50.max(0) as u32,
                n_geki: cand.count_geki.max(0) as u32,
                n_katu: cand.count_katu.max(0) as u32,
                misses: cand.count_miss.max(0) as u32,
                legacy_total_score: Some(cand.score),
            };
            let Ok(summary) = checked.calculate_for_mode_with_hits(
                cand.mode.clamp(0, 3) as u8,
                cand.mods.max(0) as u32,
                cand.max_combo.max(0) as u32,
                hits,
            ) else {
                return ReverifyOutcome::FailedSimulation;
            };
            if summary.max_combo > 0 && cand.max_combo > summary.max_combo as i64 + 5 {
                return ReverifyOutcome::FailedSimulation;
            }

            match osu_aio_core::simulate_replay_against_checked_beatmap(
                &verified,
                &checked,
                &meta,
                summary.max_combo,
            ) {
                Ok(sim) if sim.tier == osu_aio_core::ReplayVerificationTier::SimulatedVerified => {
                    ReverifyOutcome::Promoted(summary.pp)
                }
                _ => ReverifyOutcome::FailedSimulation,
            }
        })
        .await
        .unwrap_or(ReverifyOutcome::FailedSimulation);

        match outcome {
            ReverifyOutcome::Promoted(pp) => promotions.push((score_id, beatmap_md5, pp)),
            ReverifyOutcome::MissingFiles => skipped_missing_files += 1,
            ReverifyOutcome::FailedSimulation => failed_simulation += 1,
        }
    }

    match state
        .db
        .apply_legacy_score_reverification(
            actor.id,
            &promotions,
            scanned,
            skipped_missing_files,
            failed_simulation,
        )
        .await
    {
        Ok((promoted, affected_maps)) => Json(ReverifyScoresResponse {
            scanned,
            promoted,
            skipped_missing_files,
            failed_simulation,
            affected_maps,
        })
        .into_response(),
        Err(e) => internal_error("request failed", e),
    }
}
