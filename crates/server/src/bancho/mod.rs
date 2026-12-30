mod commands;
#[cfg(test)]
mod tests;

use std::net::SocketAddr;

use axum::{
    body::Bytes,
    extract::{ConnectInfo, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
};
use bancho_protocol::{
    packets::decode_client_packets, ClientPacket, LoginPayload, PacketWriter, UserAction,
};
use chrono::Utc;
use osu_aio_core::{
    format_mods, is_relax_mod, parse_mods_str, privileges_for_role, role_from_privileges, CoreError,
};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::state::AppState;

const BANCHO_PROTOCOL_VERSION: i32 = 19;

/// Handles browser/health GET requests directed at the Bancho host (`c.*`).
pub async fn handle_bancho_get(State(state): State<AppState>) -> impl IntoResponse {
    let online = state.sessions.len();
    Html(format!(
        "<h1>{} Bancho</h1><p>Online players: {}</p>",
        state.config.server_name, online
    ))
}

/// Handles all Bancho `POST /` traffic (both initial login and subsequent packet polling).
pub async fn handle_bancho_post(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let token = headers
        .get("osu-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match token {
        None => handle_login(state, peer_addr, &headers, &body).await,
        Some(token) => handle_packets(state, token, &body).await,
    }
}

async fn handle_login(
    state: AppState,
    peer_addr: SocketAddr,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    let payload = match LoginPayload::parse(body) {
        Ok(p) => p,
        Err(e) => {
            warn!("malformed Bancho login payload: {e}");
            return bancho_error_response(-5, "Malformed login request");
        }
    };

    let client_ip =
        crate::api::extract_client_ip(peer_addr.ip(), headers, &state.config.trusted_proxies);
    let user = match state
        .authenticate_bancho(&client_ip, &payload.username, &payload.password_md5)
        .await
    {
        Ok(u) => u,
        Err(crate::state::BanchoAuthError::RateLimited) => {
            return bancho_error_response(
                -1,
                "Too many failed login attempts. Please wait a minute.",
            )
        }
        Err(crate::state::BanchoAuthError::Busy) => {
            return bancho_error_response(-5, "Server is busy, please try again shortly.")
        }
        Err(crate::state::BanchoAuthError::InvalidCredentials) => {
            return bancho_error_response(-1, "Invalid username or password")
        }
        Err(crate::state::BanchoAuthError::Core(e)) => {
            warn!("database error during Bancho login: {e}");
            return bancho_error_response(-5, "Internal server error");
        }
    };

    let user_id = user.id as i32;
    let stats = state.db.get_user_stats(user.id, 0).await.ok().flatten();
    let global_rank = match state.db.get_global_rank(user.id, 0).await {
        Ok(rank) => rank.unwrap_or(0),
        Err(e) => {
            tracing::warn!(
                user_id = user.id,
                mode = 0,
                "failed to compute global_rank on login: {e}"
            );
            0
        }
    };

    // Replace any stale session for this user.
    state.disconnect_user(user_id);

    let cf_country = headers
        .get("cf-ipcountry")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|c| c.len() == 2 && !c.eq_ignore_ascii_case("xx") && !c.eq_ignore_ascii_case("t1"))
        .map(|c| c.to_ascii_uppercase());

    let effective_country = cf_country.unwrap_or_else(|| user.country.clone());
    let cf_lat = headers
        .get("cf-iplatitude")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(0.0);
    let cf_lon = headers
        .get("cf-iplongitude")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(0.0);

    let token = Uuid::new_v4().to_string();
    let mut session = AppState::build_session(
        user_id,
        user.username.clone(),
        effective_country,
        cf_lat,
        cf_lon,
        payload.utc_offset,
        user.privileges as i32,
        stats.as_ref().map(|s| s.ranked_score).unwrap_or(0),
        stats.as_ref().map(|s| s.total_score).unwrap_or(0),
        stats.as_ref().map(|s| s.accuracy as f32).unwrap_or(100.0),
        stats.as_ref().map(|s| s.playcount as i32).unwrap_or(0),
        global_rank,
        stats
            .as_ref()
            .map(|s| s.pp.round().clamp(0.0, u16::MAX as f64) as u16)
            .unwrap_or(0),
    );
    session.restricted = user.restricted != 0;

    let mut writer = PacketWriter::new();
    writer.write_user_id(user_id);
    writer.write_protocol_version(BANCHO_PROTOCOL_VERSION);
    writer.write_login_permissions(session.privileges);

    let presence = session.presence_data();
    let stats_pkt = session.stats_data();
    writer.write_user_presence(&presence);
    writer.write_user_stats(&stats_pkt);

    // Send public channels and auto-join defaults.
    if let Ok(channels) = state.db.list_channels().await {
        for ch in &channels {
            writer.write_channel_info(&ch.name, &ch.topic, 1);
            if ch.auto_join != 0 {
                session.channels.insert(ch.name.clone());
                writer.write_channel_join_success(&ch.name);
            }
        }
    }
    writer.write_channel_info_end();

    // Send BanchoBot presence + welcome notification.
    writer.write_user_presence(&bancho_protocol::UserPresenceData {
        user_id: state.config.bot_id,
        username: state.config.bot_name.clone(),
        utc_offset: 7,
        country_code: osu_aio_core::models::country_code_to_id("TH"),
        bancho_privileges: 31,
        mode: 0,
        longitude: 100.5018,
        latitude: 13.7563,
        global_rank: 0,
    });
    let friend_ids = state.db.list_friend_ids(user.id).await.unwrap_or_default();
    writer.write_friends_list(&friend_ids);
    writer.write_notification(&format!(
        "Welcome to {}! Running pure-Rust single-package server.",
        state.config.server_name
    ));

    // Send already-online players to the newly connected player (hiding stealth owners from non-staff).
    let viewer_is_staff = osu_aio_core::is_admin_or_owner(user.privileges) && user.restricted == 0;
    for peer in state.sessions.iter() {
        if peer.stealth && !viewer_is_staff {
            continue;
        }
        writer.write_user_presence(&peer.presence_data());
        writer.write_user_stats(&peer.stats_data());
    }

    // Broadcast the newly connected player to all other online sessions.
    let mut peer_announce = PacketWriter::new();
    peer_announce.write_user_presence(&presence);
    peer_announce.write_user_stats(&stats_pkt);
    state.broadcast_except(Some(user_id), &peer_announce.finish());

    state.user_tokens.insert(user_id, token.clone());
    state.sessions.insert(token.clone(), session);

    info!(
        username = %user.username,
        user_id,
        version = %payload.osu_version,
        "Bancho player logged in"
    );

    bancho_ok_response(&token, writer.finish())
}

async fn handle_packets(state: AppState, token: &str, body: &[u8]) -> Response {
    let Some((user_id, username)) = state
        .sessions
        .get(token)
        .map(|s| (s.user_id, s.username.clone()))
    else {
        // Ask the client to reconnect cleanly if session expired or server restarted.
        let mut writer = PacketWriter::new();
        writer.write_restart(0);
        return bancho_ok_response("no", writer.finish());
    };

    if let Some(mut s) = state.sessions.get_mut(token) {
        s.last_ping = Utc::now();
    }

    let incoming = match decode_client_packets(body) {
        Ok(pkts) => pkts,
        Err(e) => {
            warn!(user_id, "failed to decode Bancho client packets: {e}");
            Vec::new()
        }
    };

    let mut logout_requested = false;

    for packet in incoming {
        match packet {
            ClientPacket::Pong => {}
            ClientPacket::Logout => {
                logout_requested = true;
            }
            ClientPacket::ChangeAction(action) => {
                handle_change_action(&state, token, user_id, action).await;
            }
            ClientPacket::RequestStatusUpdate => {
                if let Some(mut session) = state.sessions.get_mut(token) {
                    let mut w = PacketWriter::new();
                    w.write_user_stats(&session.stats_data());
                    session.enqueue(&w.finish());
                }
            }
            ClientPacket::SendPublicMessage { channel, content } => {
                debug!(%username, %channel, %content, "public chat message");
                let is_restricted = state.sessions.get(token).is_some_and(|s| s.restricted);
                if is_restricted {
                    let mut w = PacketWriter::new();
                    w.write_notification(
                        "Your account is restricted: public chat is disabled. You can still PM BanchoBot.",
                    );
                    let _ = state.try_enqueue_for_user(user_id, &w.finish());
                    continue;
                }
                if content.len() > crate::state::MAX_CHAT_MESSAGE_BYTES {
                    let mut w = PacketWriter::new();
                    w.write_notification("Message is too long.");
                    let _ = state.try_enqueue_for_user(user_id, &w.finish());
                    continue;
                }
                if !state.allow_chat_message(user_id) {
                    let mut w = PacketWriter::new();
                    w.write_notification("You are sending messages too fast.");
                    let _ = state.try_enqueue_for_user(user_id, &w.finish());
                    continue;
                }
                let mut w = PacketWriter::new();
                w.write_send_message(&username, &content, &channel, user_id);
                let bytes = w.finish();
                let trimmed = content.trim();
                let is_cmd = trimmed.starts_with('!');
                let hide_msg = is_cmd && is_hidden_command(trimmed);
                if channel == "#multiplayer" {
                    // Isolated per room: only members of the same match.
                    if let Some(members) = state.mp_members(user_id) {
                        if !hide_msg {
                            for member in members {
                                if member != user_id {
                                    let _ = state.try_enqueue_for_user(member, &bytes);
                                }
                            }
                        }
                        if is_mp_command_prefix(trimmed) {
                            handle_mp_command(&state, token, user_id, &content).await;
                        } else if is_cmd {
                            handle_chat_command(
                                &state, token, user_id, &username, &channel, &content,
                            )
                            .await;
                        }
                    }
                } else if channel == "#spectator" {
                    // Isolated per host: only that host + its spectators.
                    if let Some(members) = state.spectator_group(user_id) {
                        if !hide_msg {
                            for member in members {
                                if member != user_id {
                                    let _ = state.try_enqueue_for_user(member, &bytes);
                                }
                            }
                        }
                        if is_cmd {
                            handle_chat_command(
                                &state, token, user_id, &username, &channel, &content,
                            )
                            .await;
                        }
                    }
                } else {
                    if !hide_msg {
                        state.broadcast_channel_drop_on_full(&channel, user_id, &bytes);
                    }
                    if is_cmd {
                        handle_chat_command(&state, token, user_id, &username, &channel, &content)
                            .await;
                    }
                }
            }
            ClientPacket::SendPrivateMessage { target, content } => {
                if content.len() > crate::state::MAX_CHAT_MESSAGE_BYTES {
                    let mut w = PacketWriter::new();
                    w.write_notification("Message is too long.");
                    let _ = state.try_enqueue_for_user(user_id, &w.finish());
                    continue;
                }
                if !state.allow_chat_message(user_id) {
                    let mut w = PacketWriter::new();
                    w.write_notification("You are sending messages too fast.");
                    let _ = state.try_enqueue_for_user(user_id, &w.finish());
                    continue;
                }
                if target.eq_ignore_ascii_case(&state.config.bot_name) {
                    handle_bot_pm(&state, token, user_id, &username, &content).await;
                } else if let Some(target_id) = state.find_online_user_id(&target) {
                    let sender_is_staff = state.sessions.get(token).is_some_and(|s| {
                        !s.restricted && osu_aio_core::is_admin_or_owner(s.privileges as i64)
                    });
                    let blocked = !sender_is_staff
                        && state
                            .user_tokens
                            .get(&target_id)
                            .and_then(|t| {
                                state
                                    .sessions
                                    .get(t.value())
                                    .map(|s| s.blocked_users.contains(&user_id))
                            })
                            .unwrap_or(false);
                    if !blocked {
                        let mut w = PacketWriter::new();
                        w.write_send_message(&username, &content, &username, user_id);
                        let _ = state.try_enqueue_for_user(target_id, &w.finish());
                    }
                }
            }
            ClientPacket::ChannelJoin(channel) => {
                let special = matches!(channel.as_str(), "#lobby" | "#multiplayer" | "#spectator");
                let known_db_channel = !special
                    && state
                        .db
                        .list_channels()
                        .await
                        .map(|list| list.iter().any(|c| c.name == channel))
                        .unwrap_or(false);
                let decision = decide_channel_join(
                    &channel,
                    state.mp_members(user_id).is_some(),
                    state.spectator_group(user_id).is_some(),
                    known_db_channel,
                );
                if decision == ChannelJoinDecision::Ignore {
                    continue;
                }
                if let Some(mut session) = state.sessions.get_mut(token) {
                    let mut w = PacketWriter::new();
                    if decision == ChannelJoinDecision::Join {
                        session.channels.insert(channel.clone());
                        w.write_channel_join_success(&channel);
                    } else {
                        w.write_channel_kick(&channel);
                    }
                    session.enqueue(&w.finish());
                }
            }
            ClientPacket::StartSpectating(host_id) => {
                state.start_spectating(user_id, host_id);
            }
            ClientPacket::StopSpectating => {
                state.stop_spectating(user_id);
            }
            ClientPacket::SpectateFrames(raw) => {
                if raw.len() <= crate::state::MAX_SPECTATE_FRAME_BYTES
                    && state.allow_spectate_frame(user_id)
                {
                    state.forward_spectate_frames(user_id, &raw);
                }
            }
            ClientPacket::CantSpectate => {
                state.spectator_cant_spectate(user_id);
            }
            ClientPacket::LobbyJoin => state.mp_lobby_join(user_id),
            ClientPacket::LobbyPart => state.mp_lobby_part(user_id),
            ClientPacket::MatchCreate(data) => {
                let restricted = live_bancho_user(&state, token, user_id)
                    .await
                    .is_none_or(|u| u.restricted != 0);
                if restricted {
                    let mut w = PacketWriter::new();
                    w.write_match_join_fail();
                    w.write_notification("Restricted accounts cannot create multiplayer rooms.");
                    state.enqueue_for_user(user_id, &w.finish());
                } else {
                    state.mp_create(user_id, *data);
                }
            }
            ClientPacket::MatchJoin { match_id, password } => {
                let restricted = live_bancho_user(&state, token, user_id)
                    .await
                    .is_none_or(|u| u.restricted != 0);
                if restricted {
                    let mut w = PacketWriter::new();
                    w.write_match_join_fail();
                    w.write_notification("Restricted accounts cannot join multiplayer rooms.");
                    state.enqueue_for_user(user_id, &w.finish());
                } else {
                    state.mp_join(user_id, match_id, &password);
                }
            }
            ClientPacket::MatchPart => state.mp_leave(user_id),
            ClientPacket::MatchChangeSlot(slot) => state.mp_change_slot(user_id, slot),
            ClientPacket::MatchReady => state.mp_set_status(user_id, bancho_protocol::SLOT_READY),
            ClientPacket::MatchLock(slot) => state.mp_lock(user_id, slot),
            ClientPacket::MatchChangeSettings(data) => {
                state.mp_change_settings(user_id, *data, false)
            }
            ClientPacket::MatchStart => state.mp_start(user_id),
            ClientPacket::MatchScoreUpdate(raw) => state.mp_score_update(user_id, &raw),
            ClientPacket::MatchComplete => state.mp_complete(user_id),
            ClientPacket::MatchChangeMods(mods) => state.mp_change_mods(user_id, mods),
            ClientPacket::MatchLoadComplete => state.mp_load_complete(user_id),
            ClientPacket::MatchNoBeatmap => {
                state.mp_set_status(user_id, bancho_protocol::SLOT_NO_MAP)
            }
            ClientPacket::MatchNotReady => {
                state.mp_set_status(user_id, bancho_protocol::SLOT_NOT_READY)
            }
            ClientPacket::MatchFailed => state.mp_failed(user_id),
            ClientPacket::MatchHasBeatmap => {
                state.mp_set_status(user_id, bancho_protocol::SLOT_NOT_READY)
            }
            ClientPacket::MatchSkipRequest => state.mp_skip_request(user_id),
            ClientPacket::MatchTransferHost(slot) => state.mp_transfer_host(user_id, slot),
            ClientPacket::MatchChangeTeam => state.mp_change_team(user_id),
            ClientPacket::MatchInvite(target_id) => state.mp_invite(user_id, &username, target_id),
            ClientPacket::MatchChangePassword(data) => {
                state.mp_change_settings(user_id, *data, true)
            }
            ClientPacket::FriendAdd(target_id) => {
                handle_friend_change(&state, user_id, target_id, true).await;
            }
            ClientPacket::FriendRemove(target_id) => {
                handle_friend_change(&state, user_id, target_id, false).await;
            }
            ClientPacket::ChannelPart(channel) => {
                if let Some(mut session) = state.sessions.get_mut(token) {
                    session.channels.remove(&channel);
                }
            }
            ClientPacket::UserStatsRequest(ids) => {
                let mut w = PacketWriter::new();
                for target_id in ids {
                    if let Some(target_token) = state.user_tokens.get(&target_id) {
                        if let Some(target_session) = state.sessions.get(target_token.value()) {
                            w.write_user_stats(&target_session.stats_data());
                        }
                    }
                }
                if let Some(mut session) = state.sessions.get_mut(token) {
                    session.enqueue(&w.finish());
                }
            }
            ClientPacket::UserPresenceRequest(ids) => {
                let mut w = PacketWriter::new();
                for target_id in ids {
                    if let Some(target_token) = state.user_tokens.get(&target_id) {
                        if let Some(target_session) = state.sessions.get(target_token.value()) {
                            w.write_user_presence(&target_session.presence_data());
                        }
                    }
                }
                if let Some(mut session) = state.sessions.get_mut(token) {
                    session.enqueue(&w.finish());
                }
            }
            ClientPacket::UserPresenceRequestAll => {
                let viewer_is_staff = state.sessions.get(token).is_some_and(|s| {
                    !s.restricted && osu_aio_core::is_admin_or_owner(s.privileges as i64)
                });
                let mut w = PacketWriter::new();
                for peer in state.sessions.iter() {
                    if peer.stealth && peer.user_id != user_id && !viewer_is_staff {
                        continue;
                    }
                    w.write_user_presence(&peer.presence_data());
                }
                if let Some(mut session) = state.sessions.get_mut(token) {
                    session.enqueue(&w.finish());
                }
            }
            ClientPacket::Unknown { id, len } => {
                debug!(
                    user_id,
                    packet_id = id,
                    len,
                    "ignored unimplemented client packet"
                );
            }
        }
    }

    if logout_requested {
        state.disconnect_user(user_id);
        info!(%username, user_id, "Bancho player logged out");
        return bancho_ok_response(token, Vec::new());
    }

    let (outgoing, disconnect_now) = state
        .sessions
        .get_mut(token)
        .map(|mut s| (s.drain_queue(), s.disconnect_after_drain))
        .unwrap_or_default();

    if disconnect_now {
        state.disconnect_user(user_id);
        return bancho_ok_response("no", outgoing);
    }

    bancho_ok_response(token, outgoing)
}

use commands::{
    handle_bot_pm, handle_chat_command, handle_mp_command, is_hidden_command, is_mp_command_prefix,
    live_bancho_user,
};
/// Bancho `FriendAdd` / `FriendRemove` packets: persist, then echo the fresh
/// friends list back to the client.
async fn handle_friend_change(state: &AppState, user_id: i32, target_id: i32, add: bool) {
    if target_id <= 1 || target_id == user_id {
        return;
    }
    if add {
        match state.db.get_user_by_id(target_id as i64).await {
            Ok(Some(_)) => {}
            _ => return,
        }
        let _ = state.db.add_friend(user_id as i64, target_id as i64).await;
    } else {
        let _ = state
            .db
            .remove_friend(user_id as i64, target_id as i64)
            .await;
    }
    if let Ok(ids) = state.db.list_friend_ids(user_id as i64).await {
        state.enqueue_friends_list(user_id, &ids);
    }
}

async fn handle_change_action(state: &AppState, token: &str, user_id: i32, action: UserAction) {
    let mode = action.mode as i64;
    let is_std_rx = mode == 0 && is_relax_mod(i64::from(action.mods));
    let db_stats = if is_std_rx {
        state.db.get_user_stats_rx(user_id as i64).await
    } else {
        state.db.get_user_stats(user_id as i64, mode).await
    }
    .ok()
    .flatten();
    let rank_res = if is_std_rx {
        state.db.get_global_rank_rx(user_id as i64).await
    } else {
        state.db.get_global_rank(user_id as i64, mode).await
    };
    let global_rank = match rank_res {
        Ok(rank) => rank.unwrap_or(0),
        Err(e) => {
            tracing::warn!(
                user_id,
                mode,
                is_std_rx,
                "failed to compute global_rank on action change: {e}"
            );
            0
        }
    };

    let stats_packet = {
        let Some(mut session) = state.sessions.get_mut(token) else {
            return;
        };
        session.action = action;
        if let Some(s) = db_stats {
            session.ranked_score = s.ranked_score;
            session.total_score = s.total_score;
            session.accuracy = s.accuracy as f32;
            session.playcount = s.playcount as i32;
            session.pp = s.pp.round().clamp(0.0, u16::MAX as f64) as u16;
        } else {
            session.ranked_score = 0;
            session.total_score = 0;
            session.accuracy = 0.0;
            session.playcount = 0;
            session.pp = 0;
        }
        session.global_rank = global_rank;
        session.stats_data()
    };

    let mut w = PacketWriter::new();
    w.write_user_stats(&stats_packet);
    state.broadcast_except(None, &w.finish());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelJoinDecision {
    Join,
    /// Silently ignore (no kick), e.g. room-scoped channel requested outside a room.
    Ignore,
    Kick,
}

/// Decides how to answer a client `ChannelJoin`. `#lobby` is always allowed
/// (osu!stable joins it when opening the multiplayer lobby); `#multiplayer` /
/// `#spectator` are server-managed and only accepted while the user is actually
/// in a match / spectator group, otherwise ignored so the client tab is not
/// force-closed. Everything else must be a configured DB channel.
fn decide_channel_join(
    channel: &str,
    in_match: bool,
    in_spectator_group: bool,
    known_db_channel: bool,
) -> ChannelJoinDecision {
    match channel {
        "#lobby" => ChannelJoinDecision::Join,
        "#multiplayer" if in_match => ChannelJoinDecision::Join,
        "#multiplayer" => ChannelJoinDecision::Ignore,
        "#spectator" if in_spectator_group => ChannelJoinDecision::Join,
        "#spectator" => ChannelJoinDecision::Ignore,
        _ if known_db_channel => ChannelJoinDecision::Join,
        _ => ChannelJoinDecision::Kick,
    }
}

fn bancho_ok_response(token: &str, bytes: Vec<u8>) -> Response {
    let mut res = (StatusCode::OK, bytes).into_response();
    if let Ok(val) = HeaderValue::from_str(token) {
        res.headers_mut().insert("cho-token", val);
    }
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    res
}

fn bancho_error_response(code: i32, message: &str) -> Response {
    let mut writer = PacketWriter::new();
    writer.write_user_id(code);
    writer.write_notification(message);
    bancho_ok_response("no", writer.finish())
}
