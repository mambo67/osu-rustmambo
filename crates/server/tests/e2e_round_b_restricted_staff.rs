//! Round B (B5): Fail-closed restricted staff authorization tests (HTTP + Bancho + MP).
//!
//! Covers B5-01..B5-25 including stale in-memory Bancho sessions and direct DB restrictions.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use bancho_protocol::ClientPacketId;
use common::{
    build_full_osr_payload, compress_lzma, fixture_valid_frames, md5_hex, seed_fixture_beatmap,
    spawn_test_server,
};
use osu_aio_core::auth::sha256_hex;
use osu_aio_core::{Database, NewScoreInput, ServerConfig, PRIV_ADMIN, PRIV_FULL_OWNER};
use osu_aio_server::build_router;
use osu_aio_server::state::AppState;
use sqlx::Connection;

fn write_uleb128(buf: &mut Vec<u8>, mut v: usize) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

fn write_osu_str(buf: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        buf.push(0x00);
        return;
    }
    buf.push(0x0b);
    write_uleb128(buf, s.len());
    buf.extend_from_slice(s.as_bytes());
}

fn encode_client_packet(id: ClientPacketId, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + payload.len());
    out.extend_from_slice(&(id as u16).to_le_bytes());
    out.push(0); // compression flag
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn encode_public_msg(channel: &str, content: &str) -> Vec<u8> {
    let mut p = Vec::new();
    write_osu_str(&mut p, ""); // sender ignored by server
    write_osu_str(&mut p, content);
    write_osu_str(&mut p, channel);
    p.extend_from_slice(&0_i32.to_le_bytes()); // sender id ignored
    encode_client_packet(ClientPacketId::SendPublicMessage, &p)
}

fn encode_match_create(name: &str, beatmap_md5: &str) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&0_i16.to_le_bytes()); // match_id
    p.push(0); // in_progress
    p.push(0); // match_type
    p.extend_from_slice(&0_u32.to_le_bytes()); // mods
    write_osu_str(&mut p, name);
    write_osu_str(&mut p, ""); // password
    write_osu_str(&mut p, "QA Map");
    p.extend_from_slice(&1_i32.to_le_bytes()); // beatmap_id
    write_osu_str(&mut p, beatmap_md5);
    p.extend_from_slice(&[bancho_protocol::SLOT_OPEN; 16]); // slot statuses (Open)
    p.extend_from_slice(&[0u8; 16]); // slot teams
    p.extend_from_slice(&0_i32.to_le_bytes()); // host_id
    p.push(0); // mode
    p.push(0); // win_condition
    p.push(0); // team_type
    p.push(0); // freemods
    p.extend_from_slice(&0_i32.to_le_bytes()); // seed
    encode_client_packet(ClientPacketId::MatchCreate, &p)
}

fn encode_match_join(match_id: i32) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&match_id.to_le_bytes());
    write_osu_str(&mut p, "");
    encode_client_packet(ClientPacketId::MatchJoin, &p)
}

async fn bancho_login(client: &reqwest::Client, base: &str, user: &str, pass_md5: &str) -> String {
    let body = format!("{user}\n{pass_md5}\nb20250101|7|0|00000000000000000000000000000000:00000000000000000000000000000000:00000000000000000000000000000000|0\n");
    let res = client
        .post(format!("{base}/"))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let tok = res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        !tok.is_empty() && tok != "no",
        "bancho login failed for {user}"
    );
    tok
}

async fn bancho_send(client: &reqwest::Client, base: &str, tok: &str, packets: &[u8]) {
    let res = client
        .post(format!("{base}/"))
        .header("osu-token", tok)
        .body(packets.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
}

async fn register_user(client: &reqwest::Client, base: &str, name: &str) -> (i64, String) {
    let res = client
        .post(format!("{base}/api/auth/register"))
        .json(&serde_json::json!({
            "username": name,
            "email": format!("{name}@example.com"),
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let body: serde_json::Value = res.json().await.unwrap();
    (
        body["user"]["id"].as_i64().unwrap(),
        body["token"].as_str().unwrap().to_string(),
    )
}

#[tokio::test]
async fn b5_01_to_25_restricted_staff_denied_everywhere_http_and_bancho() {
    let env = spawn_test_server("b5_restricted_staff").await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let pass_md5 = md5_hex(b"password123");
    let md5 = seed_fixture_beatmap(&env, 9001, 19001).await;
    let db_url = format!("sqlite://{}", env.base_dir.join("data/test.db").display());
    let mut ctl = sqlx::SqliteConnection::connect(&db_url).await.unwrap();

    let (owner_id, owner_tok) = register_user(&client, &env.base_url, "B5Owner").await;
    let (admin_id, admin_tok) = register_user(&client, &env.base_url, "B5Admin").await;
    let (subj_id, _subj_tok) = register_user(&client, &env.base_url, "B5Subject").await;
    let (player_id, player_tok) = register_user(&client, &env.base_url, "B5Player").await;
    assert_eq!(owner_id, 2);

    // Promote B5Admin to admin
    let r = client
        .patch(format!("{}/api/admin/users/{admin_id}/role", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"role": "admin"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // Create a restricted replay owned by B5Subject and a replay owned by B5Admin
    let raw = compress_lzma(fixture_valid_frames());
    let sub_osr = build_full_osr_payload(&md5, "B5Subject", 10, 0, 0, 0, 0, 0, 5000, 10, 0, &raw);
    let adm_osr = build_full_osr_payload(&md5, "B5Admin", 10, 0, 0, 0, 0, 0, 6000, 10, 0, &raw);
    let sub_score = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: subj_id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 5000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some(sha256_hex(&sub_osr)),
        })
        .await
        .unwrap()
        .score_id;
    let adm_score = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: admin_id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 6000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some(sha256_hex(&adm_osr)),
        })
        .await
        .unwrap()
        .score_id;
    let rep_dir = env.base_dir.join("data/replays");
    std::fs::write(rep_dir.join(format!("{sub_score}.osr")), &sub_osr).unwrap();
    std::fs::write(rep_dir.join(format!("{adm_score}.osr")), &adm_osr).unwrap();

    // Restrict B5Subject
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{subj_id}/restrict",
                env.base_url
            ))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"restricted": true, "reason": "b5"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // B5-01, B5-02, B5-03: normal denied, active admin allowed, active owner allowed
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&player_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // B5-11..13: expired, revoked, invalid tokens -> 401
    let exp_tok = "expired-b5-token";
    sqlx::query(
        "INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES(?1,?2,'2001-01-01')",
    )
    .bind(sha256_hex(exp_tok.as_bytes()))
    .bind(admin_id)
    .execute(&mut ctl)
    .await
    .unwrap();
    let rev_tok = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "B5Admin", "password": "password123"}))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        client
            .post(format!("{}/api/auth/logout", env.base_url))
            .bearer_auth(&rev_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    for bad in [exp_tok, rev_tok.as_str(), "bogus-token"] {
        assert_eq!(
            client
                .get(format!("{}/api/admin/users", env.base_url))
                .bearer_auth(bad)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }

    // Owner cannot be restricted via API
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{owner_id}/restrict",
                env.base_url
            ))
            .bearer_auth(&admin_tok)
            .json(&serde_json::json!({"restricted": true}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    // B5-04: restrict normal player -> still denied (run before creating MP room, since restrict calls mp_leave)
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{player_id}/restrict",
                env.base_url
            ))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"restricted": true}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&player_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    // Unrestrict player for MP test clarity
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{player_id}/restrict",
                env.base_url
            ))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"restricted": false}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // Log both B5Player and B5Admin into Bancho BEFORE restricting B5Admin (stale session simulation!)
    let player_bancho = bancho_login(&client, &env.base_url, "B5Player", &pass_md5).await;
    let admin_bancho = bancho_login(&client, &env.base_url, "B5Admin", &pass_md5).await;

    // B5Player creates MP room, B5Admin joins it
    bancho_send(
        &client,
        &env.base_url,
        &player_bancho,
        &encode_match_create("B5 Room", &md5),
    )
    .await;
    let rooms: serde_json::Value = client
        .get(format!("{}/api/multiplayer", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let match_id = rooms[0]["id"].as_i64().unwrap() as i32;
    bancho_send(
        &client,
        &env.base_url,
        &admin_bancho,
        &encode_match_join(match_id),
    )
    .await;
    let rooms_joined: serde_json::Value = client
        .get(format!("{}/api/multiplayer", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        rooms_joined[0]["player_count"].as_i64().unwrap(),
        2,
        "setup: admin must join room"
    );

    // B5-05, B5-06, B5-09: Restrict B5Admin DIRECTLY in DB so cached Bancho session still has restricted=false!
    sqlx::query("UPDATE users SET restricted = 1 WHERE id = ?1")
        .bind(admin_id)
        .execute(&mut ctl)
        .await
        .unwrap();

    let audit_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_audit_logs")
        .fetch_one(&mut ctl)
        .await
        .unwrap();

    // B5-14, B5-16, B5-17, B5-18: ALL staff HTTP endpoints must return 403 for restricted Admin
    for (method, path, body) in [
        ("GET", "/api/admin/users".to_string(), None),
        ("GET", "/api/admin/audit".to_string(), None),
        ("GET", "/api/admin/invites".to_string(), None),
        (
            "POST",
            "/api/admin/invites".to_string(),
            Some(serde_json::json!({"max_uses": 1})),
        ),
        ("GET", "/api/admin/flags".to_string(), None),
        ("GET", "/api/admin/rank-requests".to_string(), None),
        (
            "PUT",
            "/api/admin/announcement".to_string(),
            Some(serde_json::json!({"message": "hacked"})),
        ),
        (
            "PATCH",
            format!("/api/admin/users/{player_id}/restrict"),
            Some(serde_json::json!({"restricted": true})),
        ),
        (
            "PATCH",
            format!("/api/admin/beatmaps/{md5}/status"),
            Some(serde_json::json!({"status": 5})),
        ),
        (
            "POST",
            "/api/admin/scores/reverify".to_string(),
            Some(serde_json::json!({"limit": 1})),
        ),
        ("POST", "/api/admin/recalculate-all-pp".to_string(), None),
        ("GET", "/metrics".to_string(), None),
    ] {
        let req = match method {
            "GET" => client.get(format!("{}{path}", env.base_url)),
            "POST" => client.post(format!("{}{path}", env.base_url)),
            "PUT" => client.put(format!("{}{path}", env.base_url)),
            "PATCH" => client.patch(format!("{}{path}", env.base_url)),
            _ => unreachable!(),
        }
        .bearer_auth(&admin_tok);
        let req = if let Some(b) = body {
            req.json(&b)
        } else {
            req
        };
        let res = req.send().await.unwrap();
        assert_eq!(
            res.status(),
            403,
            "B5-05/14: restricted Admin allowed on {method} {path}"
        );
    }

    // B5-20: Restricted Admin denied OTHER restricted user's replay on ALL 3 endpoints
    for url in [
        format!("{}/api/replays/{sub_score}", env.base_url),
        format!("{}/api/replays/{sub_score}/data", env.base_url),
        format!(
            "{}/web/osu-getreplay.php?c={sub_score}&u=B5Admin&h={pass_md5}",
            env.base_url
        ),
    ] {
        assert_eq!(
            client
                .get(&url)
                .bearer_auth(&admin_tok)
                .send()
                .await
                .unwrap()
                .status(),
            404,
            "B5-20: restricted Admin accessed other restricted replay {url}"
        );
    }
    // Own replay on osu!stable still allowed for restricted Admin
    assert_eq!(
        client
            .get(format!(
                "{}/web/osu-getreplay.php?c={adm_score}&u=B5Admin&h={pass_md5}",
                env.base_url
            ))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // B5-21: Restricted Admin denied OTHER restricted user's profile, allowed OWN profile
    assert_eq!(
        client
            .get(format!("{}/api/users/{subj_id}", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        404,
        "B5-21: restricted Admin viewed another restricted user's profile"
    );
    assert_eq!(
        client
            .get(format!("{}/api/users/{admin_id}", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // B5-22: Restricted Admin with STALE Bancho session denied !announce
    bancho_send(
        &client,
        &env.base_url,
        &admin_bancho,
        &encode_public_msg("#osu", "!announce hacked_via_bancho"),
    )
    .await;
    // B5-23: Restricted Admin with STALE Bancho session denied !mp kick & !mp mods
    bancho_send(
        &client,
        &env.base_url,
        &admin_bancho,
        &encode_public_msg("#multiplayer", "!mp kick B5Player"),
    )
    .await;
    bancho_send(
        &client,
        &env.base_url,
        &admin_bancho,
        &encode_public_msg("#multiplayer", "!mp mods HDHR"),
    )
    .await;

    // B5-24: Verify ZERO DB side effects from all denied HTTP & Bancho calls
    let audit_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_audit_logs")
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(
        audit_before, audit_after,
        "B5-24: denied action wrote audit log"
    );
    let ann: Option<(String,)> =
        sqlx::query_as("SELECT value FROM server_meta WHERE key = 'live_announcement'")
            .fetch_optional(&mut ctl)
            .await
            .unwrap();
    assert!(
        ann.is_none(),
        "B5-24: live_announcement mutated by restricted Admin: {ann:?}"
    );
    let bm_status: i64 = sqlx::query_scalar("SELECT status FROM beatmaps WHERE md5 = ?1")
        .bind(&md5)
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(
        bm_status, 2,
        "B5-24: beatmap status mutated by restricted Admin"
    );
    let p_res: i64 = sqlx::query_scalar("SELECT restricted FROM users WHERE id = ?1")
        .bind(player_id)
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(p_res, 0, "B5-24: player restricted by restricted Admin");
    let rooms_after: serde_json::Value = client
        .get(format!("{}/api/multiplayer", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        rooms_after[0]["player_count"].as_i64().unwrap(),
        2,
        "B5-23: restricted Admin kicked host"
    );
    assert_eq!(
        rooms_after[0]["mods"].as_i64().unwrap(),
        0,
        "B5-23: restricted Admin changed room mods"
    );

    // B5-15, B5-19: Restricted Owner (synthetic direct DB) denied owner-only role update
    let (res_own_id, res_own_tok) = register_user(&client, &env.base_url, "B5ResOwner").await;
    env.db
        .update_user_privileges(res_own_id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET restricted = 1 WHERE id = ?1")
        .bind(res_own_id)
        .execute(&mut ctl)
        .await
        .unwrap();
    assert_eq!(
        client
            .patch(format!("{}/api/admin/users/{player_id}/role", env.base_url))
            .bearer_auth(&res_own_tok)
            .json(&serde_json::json!({"role": "admin"}))
            .send()
            .await
            .unwrap()
            .status(),
        403,
        "B5-15/19: restricted Owner must be denied role update"
    );
    let p_priv: i64 = sqlx::query_scalar("SELECT privileges FROM users WHERE id = ?1")
        .bind(player_id)
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(p_priv, 1);

    // B5-10 & B5-25: Unrestrict B5Admin via Owner -> privileges preserved, active session works & logs audit!
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{admin_id}/restrict",
                env.base_url
            ))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"restricted": false, "reason": "cleared"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        env.db
            .get_user_by_id(admin_id)
            .await
            .unwrap()
            .unwrap()
            .privileges,
        osu_aio_core::privileges_for_role("admin").unwrap()
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .put(format!("{}/api/admin/announcement", env.base_url))
            .bearer_auth(&admin_tok)
            .json(&serde_json::json!({"message": "legit"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let audit_final: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE action = 'set_announcement' AND actor_id = ?1",
    )
    .bind(admin_id)
    .fetch_one(&mut ctl)
    .await
    .unwrap();
    assert_eq!(
        audit_final, 1,
        "B5-25: valid admin action must create audit log"
    );

    // B5-07 & B5-08: Demotion & promotion while sessions remain open (including Bancho stale session!)
    assert_eq!(
        client
            .patch(format!("{}/api/admin/users/{admin_id}/role", env.base_url))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"role": "player"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    // Re-promote directly in DB to verify Bancho & HTTP stay in sync
    sqlx::query("UPDATE users SET privileges = ?2 WHERE id = ?1")
        .bind(admin_id)
        .bind(PRIV_ADMIN)
        .execute(&mut ctl)
        .await
        .unwrap();
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // Restart check: restrict B5Admin, restart server on same DB -> still denied
    sqlx::query("UPDATE users SET restricted = 1 WHERE id = ?1")
        .bind(admin_id)
        .execute(&mut ctl)
        .await
        .unwrap();
    env.server_handle.abort();
    let cfg = ServerConfig {
        server_name: "osu!RustMambo-QA".to_string(),
        host: "127.0.0.1".to_string(),
        port: 0,
        domain: "localhost".to_string(),
        database_url: db_url,
        data_dir: env.base_dir.join("data").to_string_lossy().to_string(),
        ..Default::default()
    };
    let db2 = Database::connect(&cfg.database_url).await.unwrap();
    let app2 = build_router(AppState::new(cfg, db2));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let h2 = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app2.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    let base2 = format!("http://{addr}");
    assert_eq!(
        client
            .get(format!("{base2}/api/admin/users"))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .get(format!("{base2}/api/admin/users"))
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    h2.abort();
}

#[tokio::test]
async fn b1_3_stale_bancho_session_denied_match_create_and_join_and_db_error_fail_closed() {
    let env = spawn_test_server("b1_3_stale_mp_and_db_fail").await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let pass_md5 = md5_hex(b"password123");
    let md5 = seed_fixture_beatmap(&env, 9002, 19002).await;
    let db_url = format!("sqlite://{}", env.base_dir.join("data/test.db").display());
    let mut ctl = sqlx::SqliteConnection::connect(&db_url).await.unwrap();

    let (_owner_id, owner_tok) = register_user(&client, &env.base_url, "B1Owner").await;
    let (admin_id, admin_tok) = register_user(&client, &env.base_url, "B1Admin").await;
    let (_player_id, _player_tok) = register_user(&client, &env.base_url, "B1Host").await;

    assert_eq!(
        client
            .patch(format!("{}/api/admin/users/{admin_id}/role", env.base_url))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"role": "admin"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    let host_bancho = bancho_login(&client, &env.base_url, "B1Host", &pass_md5).await;
    let admin_bancho = bancho_login(&client, &env.base_url, "B1Admin", &pass_md5).await;

    // Host creates a room legitimately
    bancho_send(
        &client,
        &env.base_url,
        &host_bancho,
        &encode_match_create("B1 Host Room", &md5),
    )
    .await;
    let rooms_init: serde_json::Value = client
        .get(format!("{}/api/multiplayer", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rooms_init.as_array().unwrap().len(), 1);
    let room_id = rooms_init[0]["id"].as_i64().unwrap() as i32;

    // Restrict B1Admin directly in DB so cached Bancho session still has restricted=false
    sqlx::query("UPDATE users SET restricted = 1 WHERE id = ?1")
        .bind(admin_id)
        .execute(&mut ctl)
        .await
        .unwrap();

    // Stale Bancho session must NOT be able to create or join multiplayer rooms
    bancho_send(
        &client,
        &env.base_url,
        &admin_bancho,
        &encode_match_create("Restricted Should Fail", &md5),
    )
    .await;
    bancho_send(
        &client,
        &env.base_url,
        &admin_bancho,
        &encode_match_join(room_id),
    )
    .await;

    let rooms_after: serde_json::Value = client
        .get(format!("{}/api/multiplayer", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        rooms_after.as_array().unwrap().len(),
        1,
        "B1.3: restricted stale Bancho session must not create a multiplayer room"
    );
    assert_eq!(
        rooms_after[0]["player_count"].as_i64().unwrap(),
        1,
        "B1.3: restricted stale Bancho session must not join a multiplayer room"
    );

    // AUTH39: Restore admin to active, warm cache, then simulate DB lookup failure -> fail closed
    sqlx::query("UPDATE users SET restricted = 0 WHERE id = ?1")
        .bind(admin_id)
        .execute(&mut ctl)
        .await
        .unwrap();
    assert_eq!(
        client
            .get(format!("{}/api/admin/users", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    sqlx::query("ALTER TABLE users RENAME TO users_gone")
        .execute(&mut ctl)
        .await
        .unwrap();
    let res_admin = client
        .get(format!("{}/api/admin/users", env.base_url))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .unwrap();
    assert!(
        !res_admin.status().is_success(),
        "AUTH39: DB lookup failure must never grant admin API access"
    );
    bancho_send(
        &client,
        &env.base_url,
        &admin_bancho,
        &encode_public_msg("#osu", "!announce db_lookup_failure_hack"),
    )
    .await;
    sqlx::query("ALTER TABLE users_gone RENAME TO users")
        .execute(&mut ctl)
        .await
        .unwrap();
    let ann: Option<(String,)> =
        sqlx::query_as("SELECT value FROM server_meta WHERE key = 'live_announcement'")
            .fetch_optional(&mut ctl)
            .await
            .unwrap();
    assert!(ann.is_none(), "AUTH39: DB failure must not allow !announce");
}

#[tokio::test]
async fn b11_2_independent_stale_bancho_mp_and_exact_reset_token_audit() {
    let env = spawn_test_server("b11_2_stale_auth").await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let pass_md5 = md5_hex(b"password123");
    let md5 = seed_fixture_beatmap(&env, 9101, 19101).await;
    let md5_2 = seed_fixture_beatmap(&env, 9102, 19102).await;
    let db_url = format!("sqlite://{}", env.base_dir.join("data/test.db").display());
    let mut ctl = sqlx::SqliteConnection::connect(&db_url).await.unwrap();

    let (owner_id, owner_tok) = register_user(&client, &env.base_url, "B11Owner").await;
    let (admin_id, admin_tok) = register_user(&client, &env.base_url, "B11Admin").await;
    let (player_id, _player_tok) = register_user(&client, &env.base_url, "B11Player").await;

    assert_eq!(
        client
            .patch(format!("{}/api/admin/users/{admin_id}/role", env.base_url))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"role": "admin"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // Seed an existing password reset token so AUTH20/H23 verifies zero creation and preservation
    sqlx::query(
        "INSERT INTO password_reset_tokens(token_id,token_hash,user_id,created_by,expires_at) \
         VALUES('b11-seed-rt','seed-hash',?1,?2,'2099-01-01 00:00:00')",
    )
    .bind(player_id)
    .bind(owner_id)
    .execute(&mut ctl)
    .await
    .unwrap();

    // H23: Denied reset-token by restricted admin leaves password_reset_tokens & admin_audit_logs exact
    sqlx::query("UPDATE users SET restricted = 1 WHERE id = ?1")
        .bind(admin_id)
        .execute(&mut ctl)
        .await
        .unwrap();
    let audits_before: Vec<(i64, String, String, String, String)> = sqlx::query_as(
        "SELECT actor_id, action, target_type, target_id, details FROM admin_audit_logs ORDER BY id",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    let rt_before: Vec<(String, String, i64, i64, String, Option<String>)> = sqlx::query_as(
        "SELECT token_id, token_hash, user_id, created_by, expires_at, used_at FROM password_reset_tokens ORDER BY token_id",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    assert_eq!(
        client
            .post(format!(
                "{}/api/admin/users/{player_id}/reset-token",
                env.base_url
            ))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let rt_after: Vec<(String, String, i64, i64, String, Option<String>)> = sqlx::query_as(
        "SELECT token_id, token_hash, user_id, created_by, expires_at, used_at FROM password_reset_tokens ORDER BY token_id",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    let audits_after: Vec<(i64, String, String, String, String)> = sqlx::query_as(
        "SELECT actor_id, action, target_type, target_id, details FROM admin_audit_logs ORDER BY id",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    assert_eq!(
        rt_before, rt_after,
        "H23: reset-token mutation on denied call"
    );
    assert_eq!(
        audits_before, audits_after,
        "AUTH40: exact audit ledger changed on denied call"
    );
    assert_eq!(
        audits_after,
        vec![(
            owner_id,
            "update_role".to_string(),
            "user".to_string(),
            admin_id.to_string(),
            "privileges 1 -> 63".to_string(),
        )]
    );

    // Independent fresh Bancho session per command for H01/H02/H03/H06/H07/H10/H12
    let host_bancho = bancho_login(&client, &env.base_url, "B11Player", &pass_md5).await;
    bancho_send(
        &client,
        &env.base_url,
        &host_bancho,
        &encode_match_create("B11 MP Room", &md5),
    )
    .await;
    let rooms: serde_json::Value = client
        .get(format!("{}/api/multiplayer", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let room_id = rooms[0]["id"].as_i64().unwrap() as i32;

    for (cmd_label, packet) in [
        ("announce", encode_public_msg("#osu", "!announce b11_stale")),
        (
            "mp_kick",
            encode_public_msg("#multiplayer", "!mp kick B11Player"),
        ),
        (
            "mp_mods",
            encode_public_msg("#multiplayer", "!mp mods HDHR"),
        ),
        ("mp_map", encode_public_msg("#multiplayer", "!mp map 9102")),
        (
            "mp_freemod",
            encode_public_msg("#multiplayer", "!mp freemod on"),
        ),
        (
            "mp_host",
            encode_public_msg("#multiplayer", "!mp host B11Admin"),
        ),
    ] {
        // Restore active state, login fresh session, join room, restrict in DB, send FIRST packet
        sqlx::query("UPDATE users SET restricted = 0 WHERE id = ?1")
            .bind(admin_id)
            .execute(&mut ctl)
            .await
            .unwrap();
        let fresh_tok = bancho_login(&client, &env.base_url, "B11Admin", &pass_md5).await;
        if cmd_label.starts_with("mp_") {
            bancho_send(
                &client,
                &env.base_url,
                &fresh_tok,
                &encode_match_join(room_id),
            )
            .await;
        }
        sqlx::query("UPDATE users SET restricted = 1 WHERE id = ?1")
            .bind(admin_id)
            .execute(&mut ctl)
            .await
            .unwrap();
        bancho_send(&client, &env.base_url, &fresh_tok, &packet).await;
        let rm_after: serde_json::Value = client
            .get(format!("{}/api/multiplayer", env.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            rm_after[0]["mods"].as_i64().unwrap(),
            0,
            "{cmd_label}: mods changed"
        );
        assert!(
            !rm_after[0]["freemods"].as_bool().unwrap(),
            "{cmd_label}: freemod changed"
        );
        assert_eq!(
            rm_after[0]["host_id"].as_i64().unwrap(),
            player_id,
            "{cmd_label}: host changed"
        );
        assert_eq!(
            rm_after[0]["beatmap_md5"].as_str().unwrap(),
            md5,
            "{cmd_label}: map changed"
        );
        assert_ne!(rm_after[0]["beatmap_md5"].as_str().unwrap(), md5_2);
        let ann: Option<(String,)> =
            sqlx::query_as("SELECT value FROM server_meta WHERE key = 'live_announcement'")
                .fetch_optional(&mut ctl)
                .await
                .unwrap();
        assert!(ann.is_none(), "{cmd_label}: announcement mutated");
    }
}
