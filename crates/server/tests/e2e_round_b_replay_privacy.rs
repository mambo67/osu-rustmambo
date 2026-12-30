//! Round B (B2): Candidate Replay Privacy & Safe File Access HTTP integration tests.
//!
//! Covers B2-01..B2-22 and B2-26..B2-35 (deterministic TOCTOU race tests B2-23..B2-25
//! live in `crates/server/src/replay_availability.rs::b2_race_tests`).

mod common;

use std::net::SocketAddr;
#[cfg(unix)]
use std::path::Path;
use std::time::Duration;

use common::{
    build_full_osr_payload, compress_lzma, fixture_valid_frames, md5_hex, seed_fixture_beatmap,
    spawn_test_server,
};
use osu_aio_core::auth::sha256_hex;
use osu_aio_core::{Database, NewScoreInput, ServerConfig, PRIV_ADMIN};
use osu_aio_server::build_router;
use osu_aio_server::state::AppState;

const MAX_REPLAY_BYTES: u64 = 10 * 1024 * 1024;
use reqwest::header::{HeaderMap, CACHE_CONTROL};
use sqlx::Connection;

fn assert_private_no_store(headers: &HeaderMap, ctx: &str) {
    let raw = headers
        .get(CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let directives: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    assert!(
        directives.iter().any(|d| d == "private")
            && directives.iter().any(|d| d == "no-store")
            && !directives.iter().any(|d| d == "public"),
        "{ctx}: expected Cache-Control: private, no-store, got {raw:?}"
    );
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
    assert_eq!(res.status(), 201, "register {name}");
    let body: serde_json::Value = res.json().await.unwrap();
    (
        body["user"]["id"].as_i64().unwrap(),
        body["token"].as_str().unwrap().to_string(),
    )
}

async fn save_score(
    db: &Database,
    user_id: i64,
    md5: &str,
    score: i64,
    mods: i64,
    hash: Option<&str>,
) -> i64 {
    db.save_score_and_update_stats(&NewScoreInput {
        user_id,
        beatmap_md5: md5.to_string(),
        mode: 0,
        score,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 0,
        perfect: true,
        mods,
        grade: "X".to_string(),
        accuracy: 100.0,
        pp: 10.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: if mods & 128 != 0 {
            "cursor_simulated".to_string()
        } else {
            "simulated_verified".to_string()
        },
        replay_hash: hash.map(str::to_string),
    })
    .await
    .unwrap()
    .score_id
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn make_distinct_osr(
    md5: &str,
    username: &str,
    score: i32,
    mods: u32,
    tag: &str,
) -> (Vec<u8>, Vec<u8>) {
    let frames = format!(
        "{}, -12345|0|0|{tag}",
        fixture_valid_frames().trim_end_matches(",-12345|0|0|777")
    );
    let raw = compress_lzma(&frames);
    let full = build_full_osr_payload(md5, username, 10, 0, 0, 0, 0, 0, score, 10, mods, &raw);
    (raw, full)
}

#[tokio::test]
async fn b2_01_to_13_26_to_33_privacy_headers_auth_and_lifecycle() {
    let env = spawn_test_server("b2_privacy_matrix").await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let pass_md5 = md5_hex(b"password123");
    let md5 = seed_fixture_beatmap(&env, 8001, 18001).await;

    let (owner_id, owner_tok) = register_user(&client, &env.base_url, "B2Owner").await;
    let (admin_id, admin_tok) = register_user(&client, &env.base_url, "B2Admin").await;
    let (subj_id, subj_tok) = register_user(&client, &env.base_url, "B2Subject").await;
    let (_norm_id, norm_tok) = register_user(&client, &env.base_url, "B2Normal").await;
    assert_eq!(owner_id, 2);

    env.db
        .update_user_privileges(admin_id, PRIV_ADMIN)
        .await
        .unwrap();

    // Distinct payloads for Vanilla/RX and Subject/Owner (B2-01..04, B2-30, B2-31)
    let (sub_v_raw, sub_v_full) = make_distinct_osr(&md5, "B2Subject", 11001, 0, "101");
    let (sub_rx_raw, sub_rx_full) = make_distinct_osr(&md5, "B2Subject", 11002, 128, "102");
    let (own_v_raw, own_v_full) = make_distinct_osr(&md5, "B2Owner", 11003, 0, "103");
    let (own_rx_raw, own_rx_full) = make_distinct_osr(&md5, "B2Owner", 11004, 128, "104");

    let sub_v_id = save_score(
        &env.db,
        subj_id,
        &md5,
        11001,
        0,
        Some(&sha256_hex(&sub_v_full)),
    )
    .await;
    let sub_rx_id = save_score(
        &env.db,
        subj_id,
        &md5,
        11002,
        128,
        Some(&sha256_hex(&sub_rx_full)),
    )
    .await;
    let own_v_id = save_score(
        &env.db,
        owner_id,
        &md5,
        11003,
        0,
        Some(&sha256_hex(&own_v_full)),
    )
    .await;
    let own_rx_id = save_score(
        &env.db,
        owner_id,
        &md5,
        11004,
        128,
        Some(&sha256_hex(&own_rx_full)),
    )
    .await;

    let rep_dir = env.base_dir.join("data/replays");
    std::fs::write(rep_dir.join(format!("{sub_v_id}.osr")), &sub_v_full).unwrap();
    std::fs::write(rep_dir.join(format!("{sub_rx_id}.osr")), &sub_rx_full).unwrap();
    std::fs::write(rep_dir.join(format!("{own_v_id}.osr")), &own_v_full).unwrap();
    std::fs::write(rep_dir.join(format!("{own_rx_id}.osr")), &own_rx_full).unwrap();

    // B2-01, B2-02, B2-26, B2-27, B2-28: Public Vanilla & RX replays
    for (sid, raw, full) in [
        (own_v_id, &own_v_raw, &own_v_full),
        (own_rx_id, &own_rx_raw, &own_rx_full),
    ] {
        let r_dl = client
            .get(format!("{}/api/replays/{sid}", env.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(r_dl.status(), 200);
        assert_private_no_store(r_dl.headers(), &format!("public download {sid}"));
        let dl_bytes = r_dl.bytes().await.unwrap();
        assert!(contains_bytes(&dl_bytes, raw));

        let r_data = client
            .get(format!("{}/api/replays/{sid}/data", env.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(r_data.status(), 200);
        assert_private_no_store(r_data.headers(), &format!("public data {sid}"));
        let j: serde_json::Value = r_data.json().await.unwrap();
        assert!(!j["frames"].as_array().unwrap().is_empty());

        let r_st = client
            .get(format!(
                "{}/web/osu-getreplay.php?c={sid}&u=B2Normal&h={pass_md5}",
                env.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r_st.status(), 200);
        assert_private_no_store(r_st.headers(), &format!("public stable {sid}"));
        assert_eq!(r_st.bytes().await.unwrap().as_ref(), full.as_slice());
    }

    // Restrict B2Subject (B2-03, B2-04, B2-13 start)
    let r = client
        .patch(format!(
            "{}/api/admin/users/{subj_id}/restrict",
            env.base_url
        ))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"restricted": true, "reason": "b2_qa"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // Prepare expired, revoked, invalid tokens (B2-10..12)
    let login_res = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "B2Owner", "password": "password123"}))
        .send()
        .await
        .unwrap();
    let revoked_tok = login_res.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let logout_res = client
        .post(format!("{}/api/auth/logout", env.base_url))
        .bearer_auth(&revoked_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(logout_res.status(), 200);

    let db_url = format!("sqlite://{}", env.base_dir.join("data/test.db").display());
    let mut conn = sqlx::SqliteConnection::connect(&db_url).await.unwrap();
    let expired_tok = "expired-b2-token";
    sqlx::query(
        "INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES(?1,?2,'2001-01-01')",
    )
    .bind(sha256_hex(expired_tok.as_bytes()))
    .bind(owner_id)
    .execute(&mut conn)
    .await
    .unwrap();

    // B2-03..12, B2-26..29: Check restricted Vanilla & RX replays across all viewers & endpoints
    for (sid, raw, full) in [
        (sub_v_id, &sub_v_raw, &sub_v_full),
        (sub_rx_id, &sub_rx_raw, &sub_rx_full),
    ] {
        // Web download & JSON data: anonymous, normal, self, expired, revoked, invalid -> 404 + private,no-store + no bytes
        for suffix in ["", "/data"] {
            for (label, tok) in [
                ("anon", None),
                ("normal", Some(norm_tok.as_str())),
                ("self", Some(subj_tok.as_str())),
                ("expired", Some(expired_tok)),
                ("revoked", Some(revoked_tok.as_str())),
                ("invalid", Some("invalid-b2-token")),
            ] {
                let mut req = client.get(format!("{}/api/replays/{sid}{suffix}", env.base_url));
                if let Some(t) = tok {
                    req = req.bearer_auth(t);
                }
                let res = req.send().await.unwrap();
                assert_eq!(res.status(), 404, "{label} /api/replays/{sid}{suffix}");
                assert_private_no_store(
                    res.headers(),
                    &format!("{label} /api/replays/{sid}{suffix}"),
                );
                let body = res.bytes().await.unwrap();
                assert!(!contains_bytes(&body, raw), "leaked raw replay to {label}");
                assert!(
                    !contains_bytes(&body, full),
                    "leaked full replay to {label}"
                );
            }
            // Admin & Owner allowed
            for (label, tok) in [("admin", &admin_tok), ("owner", &owner_tok)] {
                let res = client
                    .get(format!("{}/api/replays/{sid}{suffix}", env.base_url))
                    .bearer_auth(tok)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(res.status(), 200, "{label} /api/replays/{sid}{suffix}");
                assert_private_no_store(
                    res.headers(),
                    &format!("{label} /api/replays/{sid}{suffix}"),
                );
                let body = res.bytes().await.unwrap();
                if suffix.is_empty() {
                    assert!(contains_bytes(&body, raw));
                } else {
                    let j: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert!(!j["frames"].as_array().unwrap().is_empty());
                }
            }
        }

        // osu!stable: anon -> 401, normal -> 404, self/admin/owner -> 200
        let anon_st = client
            .get(format!("{}/web/osu-getreplay.php?c={sid}", env.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(anon_st.status(), 401);
        assert_private_no_store(anon_st.headers(), "stable anon");
        assert!(anon_st.bytes().await.unwrap().is_empty());

        let norm_st = client
            .get(format!(
                "{}/web/osu-getreplay.php?c={sid}&u=B2Normal&h={pass_md5}",
                env.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(norm_st.status(), 404);
        assert_private_no_store(norm_st.headers(), "stable normal denied");
        assert!(norm_st.bytes().await.unwrap().is_empty());

        for uname in ["B2Subject", "B2Admin", "B2Owner"] {
            let ok_st = client
                .get(format!(
                    "{}/web/osu-getreplay.php?c={sid}&u={uname}&h={pass_md5}",
                    env.base_url
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(ok_st.status(), 200, "stable {uname} {sid}");
            assert_private_no_store(ok_st.headers(), &format!("stable {uname} {sid}"));
            assert_eq!(ok_st.bytes().await.unwrap().as_ref(), full.as_slice());
        }
    }

    // B2-32: Role demotion & promotion while sessions remain open
    let dem = client
        .patch(format!("{}/api/admin/users/{admin_id}/role", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"role": "player"}))
        .send()
        .await
        .unwrap();
    assert_eq!(dem.status(), 200);
    assert_eq!(
        client
            .get(format!("{}/api/replays/{sub_v_id}", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let prom = client
        .patch(format!("{}/api/admin/users/{admin_id}/role", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"role": "admin"}))
        .send()
        .await
        .unwrap();
    assert_eq!(prom.status(), 200);
    assert_eq!(
        client
            .get(format!("{}/api/replays/{sub_v_id}", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // B2-13: Unrestrict -> public again -> re-restrict -> hidden again
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{subj_id}/restrict",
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
    assert_eq!(
        client
            .get(format!("{}/api/replays/{sub_v_id}", env.base_url))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{subj_id}/restrict",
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
            .get(format!("{}/api/replays/{sub_v_id}", env.base_url))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    // B2-33: Restart server on same data_dir & DB -> privacy & headers still enforced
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
    let r_after = client
        .get(format!("{base2}/api/replays/{sub_v_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_after.status(), 404);
    assert_private_no_store(r_after.headers(), "after restart denied");
    let r_after_ok = client
        .get(format!("{base2}/api/replays/{sub_v_id}"))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r_after_ok.status(), 200);
    assert_private_no_store(r_after_ok.headers(), "after restart allowed");
    h2.abort();
}

#[tokio::test]
async fn b2_14_to_22_34_35_file_safety_limits_availability_and_stable_compat() {
    let env = spawn_test_server("b2_files_limits").await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let pass_md5 = md5_hex(b"password123");
    let md5 = seed_fixture_beatmap(&env, 8002, 18002).await;
    let (owner_id, _owner_tok) = register_user(&client, &env.base_url, "B2FileUser").await;
    let rep_dir = env.base_dir.join("data/replays");

    // B2-14: missing replay
    let s_missing = save_score(&env.db, owner_id, &md5, 1, 0, Some(&"a".repeat(64))).await;
    // B2-15/16: corrupted / wrong replay_hash
    let (_raw_c, full_c) = make_distinct_osr(&md5, "B2FileUser", 2, 0, "202");
    let s_wrong = save_score(&env.db, owner_id, &md5, 2, 0, Some(&sha256_hex(&full_c))).await;
    let corrupt_bytes = b"corrupted-not-valid-osr".to_vec();
    std::fs::write(rep_dir.join(format!("{s_wrong}.osr")), &corrupt_bytes).unwrap();
    // B2-17: legacy NULL replay_hash
    let (raw_null, full_null) = make_distinct_osr(&md5, "B2FileUser", 3, 0, "203");
    let s_null = save_score(&env.db, owner_id, &md5, 3, 0, None).await;
    std::fs::write(rep_dir.join(format!("{s_null}.osr")), &full_null).unwrap();
    // B2-18: symlink destination
    let sentinel = env.base_dir.join("sentinel_secret.bin");
    std::fs::write(&sentinel, b"DO-NOT-SERVE-SENTINEL").unwrap();
    let s_sym = save_score(
        &env.db,
        owner_id,
        &md5,
        4,
        0,
        Some(&sha256_hex(b"DO-NOT-SERVE-SENTINEL")),
    )
    .await;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&sentinel, rep_dir.join(format!("{s_sym}.osr"))).unwrap();
    // B2-19: directory destination
    let s_dir = save_score(&env.db, owner_id, &md5, 5, 0, None).await;
    std::fs::create_dir(rep_dir.join(format!("{s_dir}.osr"))).unwrap();
    // B2-20: non-regular FIFO file (must NOT hang!)
    let s_fifo = save_score(&env.db, owner_id, &md5, 6, 0, None).await;
    #[cfg(unix)]
    {
        let fifo_path = rep_dir.join(format!("{s_fifo}.osr"));
        let st = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .unwrap();
        assert!(st.success(), "mkfifo failed");
    }
    // B2-21: oversized replay (MAX_REPLAY_BYTES + 1)
    let over_bytes = vec![0x42u8; (MAX_REPLAY_BYTES + 1) as usize];
    let s_over = save_score(
        &env.db,
        owner_id,
        &md5,
        7,
        0,
        Some(&sha256_hex(&over_bytes)),
    )
    .await;
    std::fs::write(rep_dir.join(format!("{s_over}.osr")), &over_bytes).unwrap();
    // B2-22: exact max allowed size (MAX_REPLAY_BYTES)
    let exact_bytes = vec![0x43u8; MAX_REPLAY_BYTES as usize];
    let s_exact = save_score(
        &env.db,
        owner_id,
        &md5,
        8,
        0,
        Some(&sha256_hex(&exact_bytes)),
    )
    .await;
    std::fs::write(rep_dir.join(format!("{s_exact}.osr")), &exact_bytes).unwrap();

    // Check bad files return 404 + private,no-store + has_replay=false
    for (label, sid) in [
        ("missing", s_missing),
        ("wrong_hash", s_wrong),
        ("symlink", s_sym),
        ("directory", s_dir),
        ("fifo", s_fifo),
    ] {
        let dl = client
            .get(format!("{}/api/replays/{sid}", env.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(dl.status(), 404, "{label} download");
        assert_private_no_store(dl.headers(), &format!("{label} download"));
        let body = dl.bytes().await.unwrap();
        assert!(!contains_bytes(&body, b"DO-NOT-SERVE-SENTINEL"));

        let data = client
            .get(format!("{}/api/replays/{sid}/data", env.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(data.status(), 404, "{label} data");
        assert_private_no_store(data.headers(), &format!("{label} data"));

        let st = client
            .get(format!(
                "{}/web/osu-getreplay.php?c={sid}&u=B2FileUser&h={pass_md5}",
                env.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(st.status(), 404, "{label} stable");
        assert_private_no_store(st.headers(), &format!("{label} stable"));
        assert!(st.bytes().await.unwrap().is_empty());

        let detail: serde_json::Value = client
            .get(format!("{}/api/scores/{sid}", env.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            detail["has_replay"], false,
            "B2-34: {label} has_replay must be false"
        );
    }
    // Wrong-hash did not overwrite file or DB hash
    assert_eq!(
        std::fs::read(rep_dir.join(format!("{s_wrong}.osr"))).unwrap(),
        corrupt_bytes
    );
    assert_eq!(
        env.db
            .get_score_for_replay_download(s_wrong)
            .await
            .unwrap()
            .unwrap()
            .replay_hash
            .as_deref(),
        Some(sha256_hex(&full_c).as_str())
    );
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"DO-NOT-SERVE-SENTINEL");

    // B2-21: oversized -> 413 on all 3 endpoints
    for (ep, url) in [
        ("download", format!("{}/api/replays/{s_over}", env.base_url)),
        (
            "data",
            format!("{}/api/replays/{s_over}/data", env.base_url),
        ),
        (
            "stable",
            format!(
                "{}/web/osu-getreplay.php?c={s_over}&u=B2FileUser&h={pass_md5}",
                env.base_url
            ),
        ),
    ] {
        let r = client.get(&url).send().await.unwrap();
        assert_eq!(r.status(), 413, "oversized {ep}");
        assert_private_no_store(r.headers(), &format!("oversized {ep}"));
        assert!(r.bytes().await.unwrap().len() < 1024);
    }

    // B2-17: legacy NULL hash -> 200 on all 3 endpoints + has_replay=true
    let dl_null = client
        .get(format!("{}/api/replays/{s_null}", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(dl_null.status(), 200);
    assert_private_no_store(dl_null.headers(), "null download");
    assert!(contains_bytes(&dl_null.bytes().await.unwrap(), &raw_null));
    let data_null = client
        .get(format!("{}/api/replays/{s_null}/data", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(data_null.status(), 200);
    assert_private_no_store(data_null.headers(), "null data");
    let st_null = client
        .get(format!(
            "{}/web/osu-getreplay.php?c={s_null}&u=B2FileUser&h={pass_md5}",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(st_null.status(), 200);
    assert_private_no_store(st_null.headers(), "null stable");
    assert_eq!(
        st_null.bytes().await.unwrap().as_ref(),
        full_null.as_slice()
    );

    // B2-22: exact MAX_REPLAY_BYTES -> 200 on download and stable + has_replay=true
    let dl_exact = client
        .get(format!("{}/api/replays/{s_exact}", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(dl_exact.status(), 200);
    assert_private_no_store(dl_exact.headers(), "exact max download");
    assert!(dl_exact.bytes().await.unwrap().len() >= MAX_REPLAY_BYTES as usize);
    let st_exact = client
        .get(format!(
            "{}/web/osu-getreplay.php?c={s_exact}&u=B2FileUser&h={pass_md5}",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(st_exact.status(), 200);
    assert_private_no_store(st_exact.headers(), "exact max stable");
    assert_eq!(
        st_exact.bytes().await.unwrap().len(),
        MAX_REPLAY_BYTES as usize
    );
    let detail_exact: serde_json::Value = client
        .get(format!("{}/api/scores/{s_exact}", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail_exact["has_replay"], true);

    // B2-35: stable bad query param -> 400 + private,no-store + empty body
    let bad_c = client
        .get(format!(
            "{}/web/osu-getreplay.php?c=0&u=B2FileUser&h={pass_md5}",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_c.status(), 400);
    assert_private_no_store(bad_c.headers(), "stable bad c");
    assert!(bad_c.bytes().await.unwrap().is_empty());

    // Symlinked replays/ directory must return 404 (not follow symlink!)
    let real_moved = env.base_dir.join("data/replays_real");
    std::fs::rename(&rep_dir, &real_moved).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_moved, Path::new(&rep_dir)).unwrap();
    let dl_symdir = client
        .get(format!("{}/api/replays/{s_null}", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(
        dl_symdir.status(),
        404,
        "symlinked replays/ dir must be rejected"
    );
    assert_private_no_store(dl_symdir.headers(), "symlinked replays dir");
    let detail_symdir: serde_json::Value = client
        .get(format!("{}/api/scores/{s_null}", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail_symdir["has_replay"], false);
}
