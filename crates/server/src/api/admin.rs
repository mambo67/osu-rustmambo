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
    serialize_private_user, serialize_public_user, serialize_user_score, verify_password_blocking,
};

/// `GET /api/admin/users` (Admin/Owner only)
pub async fn admin_list_users(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(err_res) = require_staff(&state, &headers, false).await {
        return err_res;
    }

    match state.db.list_users(500).await {
        Ok(users) => {
            let list: Vec<serde_json::Value> = users.iter().map(serialize_private_user).collect();
            Json(list).into_response()
        }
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
        Ok(rows) => Json(rows).into_response(),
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

async fn pp_recalc_inner(state: &AppState, beatmap_md5: &str) -> Result<(), String> {
    let bm = state
        .db
        .get_beatmap_by_md5(beatmap_md5)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("beatmap not cached")?;
    let ensured = crate::beatmap_cache::ensure_beatmap(state, beatmap_md5).await;
    let path = match ensured {
        Some((_, Some(path))) => path,
        _ => crate::beatmap_cache::cached_osu_path(&state.config.data_dir, bm.id),
    };
    if !path.exists() {
        return Err("beatmap file missing".to_string());
    }
    let scores = state
        .db
        .scores_for_pp_recalc(beatmap_md5)
        .await
        .map_err(|e| e.to_string())?;
    // Compute everything first (no DB transaction held); any failure aborts
    // the whole recalculation so no half-updated PP is written.
    let mut updates = Vec::with_capacity(scores.len());
    for score in scores {
        let _cpu = state.acquire_cpu_permit().await;
        let calc_path = path.clone();
        let hits = osu_aio_core::PpHitResults {
            n300: score.count_300.max(0) as u32,
            n100: score.count_100.max(0) as u32,
            n50: score.count_50.max(0) as u32,
            n_geki: score.count_geki.max(0) as u32,
            n_katu: score.count_katu.max(0) as u32,
            misses: score.count_miss.max(0) as u32,
        };
        let summary = tokio::task::spawn_blocking(move || {
            osu_aio_core::calculate_pp_from_file_with_hits(
                &calc_path,
                score.mods as u32,
                score.max_combo.max(0) as u32,
                hits,
            )
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        updates.push((score.id, summary.pp));
    }
    let applied = state
        .db
        .apply_pp_recalc(beatmap_md5, &updates)
        .await
        .map_err(|e| e.to_string())?;
    if !applied {
        return Err("beatmap status changed during recalc".to_string());
    }
    Ok(())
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
        .create_invite(&code, actor.id, max_uses, hours)
        .await
    {
        Ok(expires_at) => {
            let _ = state
                .db
                .insert_audit_log(actor.id, "create_invite", "invite", &code, "")
                .await;
            Json(serde_json::json!({
                "code": code,
                "max_uses": max_uses,
                "expires_at": expires_at,
            }))
            .into_response()
        }
        Err(e) => internal_error("create invite failed", e),
    }
}

pub async fn admin_list_invites(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_staff(&state, &headers, false).await {
        return r;
    }
    match state.db.list_invites().await {
        Ok(rows) => Json(serde_json::json!({"invites": rows.iter().map(|r| serde_json::json!({"code":r.0,"max_uses":r.1,"uses":r.2,"expires_at":r.3,"revoked":r.4!=0,"created_at":r.5})).collect::<Vec<_>>()})).into_response(),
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
    match state.db.revoke_invite(&code).await {
        Ok(true) => {
            let _ = state
                .db
                .insert_audit_log(actor.id, "revoke_invite", "invite", &code, "")
                .await;
            Json(serde_json::json!({"ok":true})).into_response()
        }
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
        .create_reset_token(&token_id, &hash, id, actor.id)
        .await
    {
        Ok(expires_at) => {
            let _ = state
                .db
                .insert_audit_log(actor.id, "create_reset_token", "user", &id.to_string(), "")
                .await;
            Json(serde_json::json!({"token": format!("{token_id}.{secret}"), "expires_at": expires_at})).into_response()
        }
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
    if let Err(e) = state.db.set_live_announcement(trimmed).await {
        return internal_error("failed to update announcement", e);
    }
    match trimmed {
        Some(msg) => {
            let _ = state
                .db
                .insert_audit_log(
                    actor.id,
                    "set_announcement",
                    "server",
                    "live_announcement",
                    msg,
                )
                .await;
            let mut nw = bancho_protocol::PacketWriter::new();
            nw.write_notification(&format!("[Announcement] {msg}"));
            state.broadcast_except(None, &nw.finish());
        }
        None => {
            let _ = state
                .db
                .insert_audit_log(
                    actor.id,
                    "clear_announcement",
                    "server",
                    "live_announcement",
                    "",
                )
                .await;
        }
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
        Ok(rows) => Json(serde_json::json!({"requests":rows})).into_response(),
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
            Json(serde_json::json!({"flags":rows})).into_response()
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

            let hits = osu_aio_core::PpHitResults {
                n300: cand.count_300.max(0) as u32,
                n100: cand.count_100.max(0) as u32,
                n50: cand.count_50.max(0) as u32,
                n_geki: cand.count_geki.max(0) as u32,
                n_katu: cand.count_katu.max(0) as u32,
                misses: cand.count_miss.max(0) as u32,
            };
            let Ok(summary) = osu_aio_core::calculate_pp_from_file_with_hits(
                &osu_path,
                cand.mods.max(0) as u32,
                cand.max_combo.max(0) as u32,
                hits,
            ) else {
                return ReverifyOutcome::FailedSimulation;
            };
            if summary.max_combo > 0 && cand.max_combo > summary.max_combo as i64 + 5 {
                return ReverifyOutcome::FailedSimulation;
            }

            match osu_aio_core::simulate_replay_against_beatmap(
                &verified,
                &osu_path,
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
