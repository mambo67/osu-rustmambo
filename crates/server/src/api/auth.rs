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

#[derive(Debug, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

/// `POST /api/users/me/password` — verify current password, rehash, and
/// revoke the user's other web sessions (the current token stays valid).
pub async fn change_my_password(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ChangePasswordRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }
    let me = match require_auth_user(&state, &headers).await {
        Ok(u) => u,
        Err(err_res) => return err_res,
    };
    if !verify_password_blocking(
        &state,
        req.current_password.clone(),
        me.password_hash.clone(),
    )
    .await
    {
        return json_error(StatusCode::UNAUTHORIZED, "current password is incorrect");
    }
    let new_len = req.new_password.chars().count();
    if !(8..=128).contains(&new_len) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "new password must be between 8 and 128 characters",
        );
    }
    let password_hash = match hash_password_blocking(&state, req.new_password.clone()).await {
        Ok(hash) => hash,
        Err(e) => return internal_error("request failed", e),
    };
    match state
        .db
        .update_user_password_hash(me.id, &password_hash)
        .await
    {
        Ok(true) => {
            state.invalidate_auth_cache(me.id);
            let current_token = extract_bearer_token(&headers);
            state.revoke_user_web_sessions(me.id, current_token).await;
            state.disconnect_user(me.id as i32);
            Json(serde_json::json!({ "ok": true })).into_response()
        }
        Ok(false) => json_error(StatusCode::NOT_FOUND, "user not found"),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub username: String,
    pub email: String,
    pub password: String,
    #[serde(default = "default_country")]
    pub country: String,
    #[serde(default)]
    pub invite_code: Option<String>,
}

fn default_country() -> String {
    "TH".to_string()
}

/// `POST /api/auth/register`
pub async fn register(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }

    if !state.config.registration_enabled {
        return json_error(StatusCode::FORBIDDEN, "registration is currently disabled");
    }

    if !(2..=15).contains(&req.username.trim().chars().count()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "username must be between 2 and 15 characters",
        );
    }
    if !osu_aio_core::db::is_valid_email(req.email.trim()) {
        return json_error(StatusCode::BAD_REQUEST, "invalid email address");
    }
    if !(8..=128).contains(&req.password.chars().count()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "password must be between 8 and 128 characters",
        );
    }

    let invite_code = if state.config.require_invite {
        let Some(code) = req
            .invite_code
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
        else {
            return json_error(StatusCode::BAD_REQUEST, "invite code required");
        };
        match state.db.has_valid_invite(code).await {
            Ok(true) => Some(code.to_string()),
            Ok(false) => return json_error(StatusCode::BAD_REQUEST, "invalid invite code"),
            Err(e) => return internal_error("invite check failed", e),
        }
    } else {
        None
    };
    let password_hash = match hash_password_blocking(&state, req.password.clone()).await {
        Ok(hash) => hash,
        Err(e) => return internal_error("register hash failed", e),
    };
    match state
        .db
        .create_user_with_hash_and_invite(
            &req.username,
            &req.email,
            &password_hash,
            req.password.chars().count(),
            &req.country,
            state.config.auto_owner_first_user,
            invite_code.as_deref(),
        )
        .await
    {
        Ok(user) => {
            let token = state.create_web_session(user.id).await;
            (
                StatusCode::CREATED,
                Json(serde_json::json!({
                    "token": token,
                    "user": serialize_private_user(&user),
                    "message": "Account created! You can now log in with osu!stable."
                })),
            )
                .into_response()
        }
        Err(CoreError::UserAlreadyExists) => {
            json_error(StatusCode::CONFLICT, "username or email already exists")
        }
        Err(CoreError::Validation(msg)) => json_error(StatusCode::BAD_REQUEST, msg),
        Err(e) => internal_error("request failed", e),
    }
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

/// `POST /api/auth/login`
pub async fn login(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }

    match state.authenticate_web(&req.username, &req.password).await {
        Ok(user) => {
            let token = state.create_web_session(user.id).await;
            let stats = state.db.get_user_stats(user.id, 0).await.ok().flatten();
            Json(serde_json::json!({
                "token": token,
                "user": serialize_private_user(&user),
                "stats": stats,
            }))
            .into_response()
        }
        Err(CoreError::InvalidCredentials) => {
            json_error(StatusCode::UNAUTHORIZED, "invalid username or password")
        }
        Err(e) => internal_error("request failed", e),
    }
}

/// `GET /api/auth/me`
pub async fn auth_me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_auth_user(&state, &headers).await {
        Ok(user) => {
            Json(serde_json::json!({ "user": serialize_private_user(&user) })).into_response()
        }
        Err(err_res) => err_res,
    }
}

/// `POST /api/auth/logout`
pub async fn auth_logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = extract_bearer_token(&headers) {
        state.revoke_web_session(token).await;
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

#[derive(serde::Deserialize)]
pub struct ResetPasswordRequest {
    pub token: String,
    pub new_password: String,
}

pub async fn reset_password(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<ResetPasswordRequest>,
) -> Response {
    let client_key = extract_client_ip(peer_addr.ip(), &headers, &state.config.trusted_proxies);
    if !state.allow_auth_request(&client_key) {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too many authentication attempts, please wait a minute",
        );
    }
    if !(8..=128).contains(&req.new_password.chars().count()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "new password must be between 8 and 128 characters",
        );
    }
    let Some((token_id, secret)) = req.token.trim().split_once('.') else {
        return json_error(StatusCode::BAD_REQUEST, "invalid reset token");
    };
    let row = match state.db.get_reset_token(token_id).await {
        Ok(Some(r)) => r,
        _ => return json_error(StatusCode::BAD_REQUEST, "invalid reset token"),
    };
    if row.3.is_some() {
        return json_error(StatusCode::BAD_REQUEST, "invalid reset token");
    }
    if !verify_password_blocking(&state, secret.to_string(), row.0.clone()).await {
        return json_error(StatusCode::BAD_REQUEST, "invalid reset token");
    }
    let hash = match hash_password_blocking(&state, req.new_password.clone()).await {
        Ok(h) => h,
        Err(e) => return internal_error("reset password hash failed", e),
    };
    match state
        .db
        .consume_reset_token_and_update_password(token_id, row.1, &hash)
        .await
    {
        Ok(true) => {
            state.invalidate_auth_cache(row.1);
            state.revoke_user_web_sessions(row.1, None).await;
            state.disconnect_user(row.1 as i32);
            Json(serde_json::json!({"ok": true})).into_response()
        }
        Ok(false) => json_error(StatusCode::BAD_REQUEST, "invalid or expired reset token"),
        Err(e) => internal_error("reset password failed", e),
    }
}
