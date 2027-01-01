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

fn serialize_clan(c: &osu_aio_core::ClanSummary) -> serde_json::Value {
    serde_json::json!({
        "id": c.id,
        "name": c.name,
        "tag": c.tag,
        "description": c.description,
        "owner_id": c.owner_id,
        "owner_username": c.owner_username,
        "member_count": c.member_count,
        "total_pp": c.total_pp,
        "created_at": c.created_at,
    })
}

/// `GET /api/clans` — public clan leaderboard.
pub async fn list_clans(State(state): State<AppState>) -> Response {
    match state.db.list_clans().await {
        Ok(rows) => Json(rows.iter().map(serialize_clan).collect::<Vec<_>>()).into_response(),
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/clans/{id}` — public clan detail + members (never email).
pub async fn get_clan(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    let clan = match state.db.get_clan(id).await {
        Ok(Some(c)) => c,
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "clan not found"),
        Err(e) => return internal_error("request failed", e),
    };
    let members: Vec<serde_json::Value> = state
        .db
        .list_clan_members(id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|m| {
            serde_json::json!({
                "user_id": m.user_id,
                "username": m.username,
                "country": m.country,
                "role": role_from_privileges(m.privileges),
                "clan_role": m.clan_role,
                "pp": m.pp,
                "online": state.user_tokens.contains_key(&(m.user_id as i32)),
                "joined_at": m.joined_at,
            })
        })
        .collect();
    let mut body = serialize_clan(&clan);
    body["members"] = serde_json::json!(members);
    Json(body).into_response()
}

#[derive(Debug, Deserialize)]
pub struct CreateClanRequest {
    pub name: String,
    pub tag: String,
    pub description: Option<String>,
}

/// `POST /api/clans` — create a clan (creator becomes owner).
pub async fn create_clan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateClanRequest>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    let name = req.name.trim().to_string();
    let tag = req.tag.trim().to_string();
    let description = req.description.unwrap_or_default().trim().to_string();
    if !(3..=24).contains(&name.chars().count()) || name.chars().any(|c| c.is_control()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "clan name must be 3-24 characters without control characters",
        );
    }
    if !(2..=6).contains(&tag.len()) || !tag.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "clan tag must be 2-6 ASCII letters or digits",
        );
    }
    if description.chars().count() > 200 || description.chars().any(|c| c.is_control() && c != '\n')
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "clan description must be at most 200 characters",
        );
    }
    match state.db.create_clan(me.id, &name, &tag, &description).await {
        Ok(clan) => (StatusCode::CREATED, Json(serialize_clan(&clan))).into_response(),
        Err(CoreError::Validation(msg)) if msg == "conflict" => json_error(
            StatusCode::CONFLICT,
            "clan name/tag already taken or you already belong to a clan",
        ),
        Err(e) => internal_error("request failed", e),
    }
}

/// `POST /api/clans/{id}/join`
pub async fn join_clan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    match state.db.join_clan(me.id, id).await {
        Ok(true) => Json(serde_json::json!({ "ok": true, "clan_id": id })).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "clan not found"),
        Err(CoreError::Validation(msg)) if msg == "conflict" => {
            json_error(StatusCode::CONFLICT, "you already belong to a clan")
        }
        Err(e) => internal_error("request failed", e),
    }
}

/// `POST /api/clans/leave`
pub async fn leave_clan(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    match state.db.leave_clan(me.id).await {
        Ok(Some(clan_id)) => {
            Json(serde_json::json!({ "ok": true, "clan_id": clan_id })).into_response()
        }
        Ok(None) => json_error(StatusCode::BAD_REQUEST, "you do not belong to a clan"),
        Err(e) => internal_error("request failed", e),
    }
}

/// `DELETE /api/clans/{id}` — owner only.
pub async fn delete_clan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    match state.db.delete_clan(me.id, id).await {
        Ok(true) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "clan not found"),
        Err(CoreError::Validation(msg)) if msg == "forbidden" => json_error(
            StatusCode::FORBIDDEN,
            "only the clan owner can disband the clan",
        ),
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/multiplayer` — live multiplayer rooms (public; the room
/// password is never returned, only `has_password`).
pub async fn list_multiplayer_rooms(State(state): State<AppState>) -> Response {
    let identity: std::collections::HashMap<i32, (String, String)> = state
        .sessions
        .iter()
        .map(|s| (s.user_id, (s.username.clone(), s.country.clone())))
        .collect();
    let rooms: Vec<serde_json::Value> = state
        .mp_list()
        .into_iter()
        .map(|data| {
            let slots: Vec<serde_json::Value> = (0..16)
                .map(|slot| {
                    let status = data.slots_status[slot];
                    let user_id = data.slots_user_id[slot];
                    let has_user = status & bancho_protocol::SLOT_HAS_USER_MASK != 0 && user_id > 0;
                    let (username, country) = if has_user {
                        identity
                            .get(&user_id)
                            .cloned()
                            .unwrap_or_else(|| (String::new(), "XX".to_string()))
                    } else {
                        (String::new(), "XX".to_string())
                    };
                    serde_json::json!({
                        "slot": slot,
                        "status": status,
                        "team": data.slots_team[slot],
                        "user_id": if has_user { Some(user_id) } else { None },
                        "username": if has_user { Some(username) } else { None },
                        "country": if has_user { Some(country) } else { None },
                        "mods": data.slot_mods[slot],
                    })
                })
                .collect();
            let player_count = crate::multiplayer::members_of(&data).len();
            let open_slots = data
                .slots_status
                .iter()
                .filter(|&&s| s == bancho_protocol::SLOT_OPEN)
                .count();
            serde_json::json!({
                "id": data.match_id,
                "name": data.name,
                "in_progress": data.in_progress,
                "has_password": !data.password.is_empty(),
                "mode": data.mode,
                "mods": data.mods,
                "win_condition": data.win_condition,
                "team_type": data.team_type,
                "freemods": data.freemods,
                "beatmap_id": data.beatmap_id,
                "beatmap_name": data.beatmap_name,
                "beatmap_md5": data.beatmap_md5,
                "host_id": data.host_id,
                "host_username": identity.get(&data.host_id).map(|(u, _)| u.clone()),
                "player_count": player_count,
                "open_slots": open_slots,
                "slots": slots,
            })
        })
        .collect();
    Json(rooms).into_response()
}

// ---- Match history (public, never email / room password) ----

#[derive(Debug, Deserialize)]
pub struct MatchesQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// `GET /api/matches?limit=20&offset=0`
pub async fn list_matches(
    State(state): State<AppState>,
    Query(q): Query<MatchesQuery>,
) -> Response {
    match state
        .db
        .list_match_history(q.limit.unwrap_or(20), q.offset.unwrap_or(0))
        .await
    {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct MatchDetailQuery {
    pub limit: Option<i64>,
    pub after_game_id: Option<i64>,
    pub offset: Option<i64>,
}

/// `GET /api/matches/{id}?limit=50&after_game_id=&offset=0` — match + paginated games + per-game scores.
pub async fn get_match(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<MatchDetailQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(50).clamp(1, 100);
    let offset = q.offset.unwrap_or(0).max(0);
    match state
        .db
        .get_match_history_paginated(id, limit, q.after_game_id, offset)
        .await
    {
        Ok(Some((entry, games, scores, has_more))) => {
            let mut scores_by_game: std::collections::HashMap<i64, Vec<serde_json::Value>> =
                std::collections::HashMap::with_capacity(games.len());
            for s in scores {
                scores_by_game
                    .entry(s.game_id)
                    .or_default()
                    .push(serde_json::json!({
                        "user_id": s.user_id,
                        "username": s.username,
                        "country": s.country,
                        "slot": s.slot,
                        "team": s.team,
                        "mods": s.mods,
                        "score": s.score,
                        "max_combo": s.max_combo,
                        "count_300": s.count_300,
                        "count_100": s.count_100,
                        "count_50": s.count_50,
                        "count_miss": s.count_miss,
                        "passed": s.passed != 0,
                    }));
            }
            let next_after_game_id = if has_more {
                games.last().map(|g| g.id)
            } else {
                None
            };
            let games_json: Vec<serde_json::Value> = games
                .iter()
                .map(|game| {
                    let game_scores = scores_by_game.remove(&game.id).unwrap_or_default();
                    serde_json::json!({
                        "id": game.id,
                        "beatmap_id": game.beatmap_id,
                        "beatmap_md5": game.beatmap_md5,
                        "beatmap_name": game.beatmap_name,
                        "mode": game.mode,
                        "mods": game.mods,
                        "freemods": game.freemods != 0,
                        "played_at": game.played_at,
                        "scores": game_scores,
                    })
                })
                .collect();
            Json(serde_json::json!({
                "id": entry.id,
                "name": entry.name,
                "mode": entry.mode,
                "team_type": entry.team_type,
                "win_condition": entry.win_condition,
                "game_count": entry.game_count,
                "started_at": entry.started_at,
                "ended_at": entry.ended_at,
                "limit": limit,
                "has_more": has_more,
                "next_after_game_id": next_after_game_id,
                "games": games_json,
            }))
            .into_response()
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "match not found"),
        Err(e) => internal_error("request failed", e),
    }
}

// ---- Admin restrict / audit ----
