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
