use super::*;
use osu_aio_core::{Database, ServerConfig};

async fn test_state(label: &str) -> AppState {
    let tmp = std::env::temp_dir().join(format!(
        "osu_rustmambo_state_{label}_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp.display()))
        .await
        .unwrap();
    AppState::new(ServerConfig::default(), db)
}

fn add_session(state: &AppState, user_id: i32, last_ping: DateTime<Utc>) {
    let mut session = AppState::build_session(
        user_id,
        format!("User{user_id}"),
        "TH".to_string(),
        0.0,
        0.0,
        7,
        1,
        0,
        0,
        100.0,
        0,
        0,
        0,
    );
    session.last_ping = last_ping;
    let token = format!("token{user_id}");
    state.sessions.insert(token.clone(), session);
    state.user_tokens.insert(user_id, token);
}

#[tokio::test]
async fn reaper_disconnects_stale_sessions_only() {
    let state = test_state("reaper").await;
    add_session(&state, 2, Utc::now() - chrono::Duration::seconds(200));
    add_session(&state, 3, Utc::now());
    let reaped = state.reap_stale_sessions(chrono::Duration::seconds(90));
    assert_eq!(reaped, 1);
    assert!(!state.user_tokens.contains_key(&2));
    assert!(state.user_tokens.contains_key(&3));
}

#[tokio::test]
async fn queue_over_cap_disconnects_session() {
    let state = test_state("queuecap").await;
    add_session(&state, 2, Utc::now());
    let big = vec![0u8; MAX_SESSION_QUEUE_BYTES + 1];
    state.enqueue_for_user(2, &big);
    assert!(
        !state.user_tokens.contains_key(&2),
        "oversized queue disconnects"
    );
}

#[tokio::test]
async fn sweep_expired_state_clears_expired_entries() {
    let state = test_state("sweep").await;
    state.web_tokens.insert(
        "expired".to_string(),
        WebSession {
            user_id: 2,
            expires_at: std::time::Instant::now() - std::time::Duration::from_secs(1),
        },
    );
    let token = state.create_web_session(1).await;
    let token_hash = osu_aio_core::auth::sha256_hex(token.as_bytes());
    state
        .auth_rate_limits
        .entry("1.2.3.4".to_string())
        .or_default()
        .push_back(std::time::Instant::now() - std::time::Duration::from_secs(120));
    state.sweep_expired_state();
    assert!(!state.web_tokens.contains_key("expired"));
    assert!(state.web_tokens.contains_key(&token_hash));
    assert!(state.auth_rate_limits.is_empty());

    // Simulating server restart: clearing in-memory cache still resolves from SQLite.
    state.web_tokens.clear();
    assert_eq!(state.resolve_web_session(&token).await, Some(1));
    assert!(state.web_tokens.contains_key(&token_hash));
}

#[tokio::test]
async fn failed_auth_limits_by_ip_and_username() {
    let state = test_state("faillimit").await;
    for _ in 0..10 {
        state.record_failed_auth("1.2.3.4", "SomeUser");
    }
    assert!(state.failed_auth_limited("1.2.3.4", "someuser"));
    assert!(!state.failed_auth_limited("9.9.9.9", "someuser"));
    assert!(!state.failed_auth_limited("1.2.3.4", "other"));
    for _ in 0..5 {
        state.record_failed_auth("1.2.3.4", "another");
    }
    assert!(state.failed_auth_limited("1.2.3.4", "whoever"));
}

#[tokio::test]
async fn mirror_rate_limit_checks_user_before_global() {
    let state = test_state("mirror_quota").await;
    let mut user1_ok = 0;
    for _ in 0..60 {
        if state.allow_mirror_request(10).await {
            user1_ok += 1;
        }
    }
    assert_eq!(user1_ok, 20);
    // User 10's 40 rejected requests must NOT consume user 11's global quota.
    assert!(state.allow_mirror_request(11).await);
}

#[tokio::test]
async fn chat_rate_limit_and_drop_on_full_do_not_disconnect_victim() {
    let state = test_state("chat_flood").await;
    for _ in 0..10 {
        assert!(state.allow_chat_message(2));
    }
    assert!(!state.allow_chat_message(2));
    assert!(state.allow_chat_message(3));

    let mut victim = AppState::build_session(
        3,
        "Victim".into(),
        "TH".into(),
        0.0,
        0.0,
        7,
        1,
        0,
        0,
        100.0,
        0,
        0,
        0,
    );
    victim.channels.insert("#osu".into());
    state.user_tokens.insert(3, "tok-victim".into());
    state.sessions.insert("tok-victim".into(), victim);

    let big = vec![b'x'; MAX_SESSION_QUEUE_BYTES + 1];
    state.broadcast_channel_drop_on_full("#osu", 2, &big);
    assert!(
        state.sessions.contains_key("tok-victim"),
        "broadcast overflow must not disconnect victim"
    );
    assert!(!state.try_enqueue_for_user(3, &big));
    assert!(
        state.sessions.contains_key("tok-victim"),
        "try_enqueue_for_user overflow must not disconnect victim"
    );
}

#[tokio::test]
async fn spectate_enforces_max_spectators_per_host() {
    let state = test_state("spec_cap").await;
    let host = AppState::build_session(
        2,
        "Host".into(),
        "TH".into(),
        0.0,
        0.0,
        7,
        1,
        0,
        0,
        100.0,
        0,
        0,
        0,
    );
    state.user_tokens.insert(2, "tok-host".into());
    state.sessions.insert("tok-host".into(), host);
    for i in 0..MAX_SPECTATORS_PER_HOST {
        let uid = 100 + i as i32;
        let s = AppState::build_session(
            uid,
            format!("S{uid}"),
            "TH".into(),
            0.0,
            0.0,
            7,
            1,
            0,
            0,
            100.0,
            0,
            0,
            0,
        );
        state.user_tokens.insert(uid, format!("tok-{uid}"));
        state.sessions.insert(format!("tok-{uid}"), s);
        assert!(state.start_spectating(uid, 2));
    }
    let extra = 200;
    let s = AppState::build_session(
        extra,
        "Extra".into(),
        "TH".into(),
        0.0,
        0.0,
        7,
        1,
        0,
        0,
        100.0,
        0,
        0,
        0,
    );
    state.user_tokens.insert(extra, "tok-extra".into());
    state.sessions.insert("tok-extra".into(), s);
    assert!(!state.start_spectating(extra, 2));
}

#[tokio::test]
async fn auth_cache_hits_invalidates_on_password_change_and_sweeps_expired() {
    let state = test_state("authcache").await;
    let user = state
        .db
        .create_user("CacheUser", "c@example.com", "old-password", "TH", false)
        .await
        .unwrap();
    let old = osu_aio_core::auth::plaintext_to_osu_md5("old-password");
    let wrong = osu_aio_core::auth::plaintext_to_osu_md5("wrong-password");

    // BanchoBot (id == 1) must never authenticate or populate auth_cache.
    assert!(state
        .authenticate_bancho("1.1.1.1", "BanchoBot", &old)
        .await
        .is_err());
    assert!(!state.auth_cache.contains_key(&1));

    // Valid logins populate and reuse the cache.
    for _ in 0..2 {
        assert!(state
            .authenticate_bancho("1.1.1.2", "CacheUser", &old)
            .await
            .is_ok());
    }
    assert!(state.auth_cache.contains_key(&user.id));

    // Wrong password still fails and records a failed-auth attempt.
    let failed_before = state
        .auth_failed_total
        .load(std::sync::atomic::Ordering::Relaxed);
    assert!(state
        .authenticate_bancho("1.1.1.2", "CacheUser", &wrong)
        .await
        .is_err());
    assert!(
        state
            .auth_failed_total
            .load(std::sync::atomic::Ordering::Relaxed)
            > failed_before
    );

    // Changing password_hash in DB immediately invalidates old MD5 even while cached.
    let new_hash = osu_aio_core::auth::hash_plaintext_password("new-password").unwrap();
    state
        .db
        .update_user_password_hash(user.id, &new_hash)
        .await
        .unwrap();
    assert!(state
        .authenticate_bancho("1.1.1.2", "CacheUser", &old)
        .await
        .is_err());

    // Explicit invalidation removes the cache entry.
    state.invalidate_auth_cache(user.id);
    assert!(!state.auth_cache.contains_key(&user.id));

    // sweep_expired_state removes expired cache entries.
    state.auth_cache.insert(
        user.id,
        CachedBanchoAuth {
            password_hash: new_hash,
            md5_sha256: "expired".to_string(),
            cached_at: Instant::now() - (BANCHO_AUTH_CACHE_TTL + Duration::from_secs(1)),
        },
    );
    state.sweep_expired_state();
    assert!(!state.auth_cache.contains_key(&user.id));
}
