mod common;

#[allow(unused_imports)]
use std::sync::Arc;

#[allow(unused_imports)]
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
#[allow(unused_imports)]
use osu_aio_core::{
    rijndael256, BeatmapRecord, Database, NewScoreInput, ServerConfig, PRIV_FULL_OWNER,
};
#[allow(unused_imports)]
use serde_json::Value;

#[allow(unused_imports)]
use common::*;

#[tokio::test]
async fn stress_concurrent_login_score_submit_and_owner_role_updates() {
    let env = Arc::new(spawn_test_server("stress").await);
    let client = reqwest::Client::new();

    // Seed 24 users (Owner1, Owner2, plus 22 gamers) and 20 beatmaps.
    let owner1 = env
        .db
        .create_user("StressOwnerA", "oa@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let owner2 = env
        .db
        .create_user("StressOwnerB", "ob@example.com", "password123", "TH", false)
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner1.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner2.id, PRIV_FULL_OWNER)
        .await
        .unwrap();

    let mut gamer_creds = Vec::new();
    for i in 0..24 {
        let uname = format!("StressUser{i:02}");
        if i >= 2 {
            env.db
                .create_user(
                    &uname,
                    &format!("u{i}@example.com"),
                    "password123",
                    "TH",
                    false,
                )
                .await
                .unwrap();
            gamer_creds.push(uname);
        } else {
            gamer_creds.push(if i == 0 {
                "StressOwnerA".to_string()
            } else {
                "StressOwnerB".to_string()
            });
        }
    }

    let mut map_md5s = Vec::new();
    for i in 0..20 {
        map_md5s.push(seed_fixture_beatmap(&env, 991000 + i, 891000 + i).await);
    }

    // A. 24 concurrent logins across distinct CF-Connecting-IP headers (all must return 200 OK).
    let mut login_tasks = Vec::new();
    for (idx, uname) in gamer_creds.iter().cloned().enumerate() {
        let c = client.clone();
        let url = format!("{}/api/auth/login", env.base_url);
        login_tasks.push(tokio::spawn(async move {
            let res = c
                .post(url)
                .header("cf-connecting-ip", format!("198.51.100.{}", idx + 10))
                .json(&serde_json::json!({
                    "username": uname,
                    "password": "password123"
                }))
                .send()
                .await
                .unwrap();
            let status = res.status();
            let body: Value = res.json().await.unwrap();
            (
                uname,
                status,
                body["token"].as_str().unwrap_or("").to_string(),
            )
        }));
    }

    let mut tokens = std::collections::HashMap::new();
    for t in login_tasks {
        let (uname, status, tok) = t.await.unwrap();
        assert_eq!(status, reqwest::StatusCode::OK, "login failed for {uname}");
        assert!(!tok.is_empty());
        tokens.insert(uname, tok);
    }

    // B. Trusted-proxy rate limit isolation: hammer IP 203.0.113.55 while 203.0.113.56 stays unaffected.
    let mut saw_429 = false;
    for _ in 0..25 {
        let res = client
            .post(format!("{}/api/auth/login", env.base_url))
            .header("cf-connecting-ip", "203.0.113.55")
            .json(&serde_json::json!({
                "username": "StressUser02",
                "password": "wrongpassword"
            }))
            .send()
            .await
            .unwrap();
        if res.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
    }
    assert!(
        saw_429,
        "repeated failed logins from single CF IP must hit 429"
    );

    let clean_ip_res = client
        .post(format!("{}/api/auth/login", env.base_url))
        .header("cf-connecting-ip", "203.0.113.56")
        .json(&serde_json::json!({
            "username": "StressUser02",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clean_ip_res.status(), reqwest::StatusCode::OK);

    // C. 20 concurrent osu!stable score submissions with replay simulation.
    let pass_md5 = Arc::new(md5_hex(b"password123"));
    let shared_lzma = Arc::new(compress_lzma(fixture_valid_frames()));
    let mut submit_tasks = Vec::new();
    for (idx, md5) in map_md5s.into_iter().enumerate() {
        let c = client.clone();
        let url = format!("{}/web/osu-submit-modular-selector.php", env.base_url);
        let uname = gamer_creds[idx + 2].clone();
        let pmd5 = pass_md5.clone();
        let lzma = shared_lzma.clone();
        submit_tasks.push(tokio::spawn(async move {
            let (ct, body) = build_score_multipart(
                &md5,
                &uname,
                &pmd5,
                "20250101",
                10,
                0,
                0,
                2,
                0,
                0,
                12_000 + idx as i64,
                10,
                "X",
                0,
                Some(&lzma),
            );
            // Busy (503) is retryable, as a real client would.
            let mut attempt = 0;
            loop {
                let res = c
                    .post(&url)
                    .header("content-type", &ct)
                    .body(body.clone())
                    .send()
                    .await
                    .unwrap();
                let status = res.status();
                let text = res.text().await.unwrap();
                if status != reqwest::StatusCode::SERVICE_UNAVAILABLE || attempt >= 20 {
                    break (status, text);
                }
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        }));
    }
    for t in submit_tasks {
        let (status, body) = t.await.unwrap();
        assert_eq!(
            status,
            reqwest::StatusCode::OK,
            "concurrent score submit failed: {body}"
        );
        assert!(body.contains("onlineScoreId:"));
    }

    // D. 12 concurrent Owner demotion HTTP calls against each other -> Last Owner must remain!
    let tok_a = tokens.get("StressOwnerA").unwrap().clone();
    let tok_b = tokens.get("StressOwnerB").unwrap().clone();
    let mut role_tasks = Vec::new();
    for round in 0..6 {
        let c1 = client.clone();
        let u1 = format!("{}/api/admin/users/{}/role", env.base_url, owner2.id);
        let t1 = tok_a.clone();
        role_tasks.push(tokio::spawn(async move {
            let r = c1
                .patch(u1)
                .bearer_auth(t1)
                .json(&serde_json::json!({ "role": "player" }))
                .send()
                .await
                .unwrap();
            (round * 2, r.status())
        }));

        let c2 = client.clone();
        let u2 = format!("{}/api/admin/users/{}/role", env.base_url, owner1.id);
        let t2 = tok_b.clone();
        role_tasks.push(tokio::spawn(async move {
            let r = c2
                .patch(u2)
                .bearer_auth(t2)
                .json(&serde_json::json!({ "role": "player" }))
                .send()
                .await
                .unwrap();
            (round * 2 + 1, r.status())
        }));
    }

    let mut ok_calls = 0usize;
    let mut denied_or_blocked = 0usize;
    for t in role_tasks {
        let (_, status) = t.await.unwrap();
        assert!(
            !status.is_server_error(),
            "role update must never 500 under contention (got {status})"
        );
        if status == reqwest::StatusCode::OK {
            ok_calls += 1;
        } else if status == reqwest::StatusCode::FORBIDDEN
            || status == reqwest::StatusCode::BAD_REQUEST
        {
            denied_or_blocked += 1;
        }
    }
    assert!(ok_calls >= 1, "one owner demotion should succeed");
    assert!(
        denied_or_blocked >= 6,
        "demoted/last owner requests must be blocked, got denied_or_blocked={denied_or_blocked}"
    );
    assert_eq!(
        env.db.count_owners().await.unwrap(),
        1,
        "at least 1 Owner must survive concurrent demotions"
    );
}

#[tokio::test]
async fn failed_auth_rate_limit_bancho_and_replay() {
    let env = spawn_test_server("faillimit").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    for name in ["FailLimitQA", "ReplayLimitQA"] {
        let res = client
            .post(format!("{base}/auth/register"))
            .json(&serde_json::json!({
                "username": name,
                "email": format!("{name}@example.org"),
                "password": "password123",
                "country": "TH"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201, "register {name}");
    }

    async fn bancho_login(
        client: &reqwest::Client,
        url: &str,
        username: &str,
        password: &str,
    ) -> String {
        let body = format!(
            "{username}\n{}\nb20250101|7|0|deadbeef|\n",
            md5_hex(password.as_bytes())
        );
        let bytes = client
            .post(url)
            .header("user-agent", "osu!")
            .body(body)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).to_string()
    }

    // 10 failed Bancho logins for the username trip the limit; even the
    // correct password is then refused without Argon2.
    for _ in 0..10 {
        let text = bancho_login(&client, &env.base_url, "FailLimitQA", "wrongpass1").await;
        assert!(text.contains("Invalid username or password"), "{text}");
    }
    let text = bancho_login(&client, &env.base_url, "FailLimitQA", "password123").await;
    assert!(
        text.contains("Too many failed login attempts"),
        "limited login: {text}"
    );

    // getreplay: the shared per-IP budget (15/min, 10 already spent on
    // Bancho failures) allows 5 more failures, then 429.
    let wrong = md5_hex(b"wrongpass1");
    for _ in 0..5 {
        let res = client
            .get(format!(
                "{}/web/osu-getreplay.php?c=1&u=ReplayLimitQA&h={wrong}",
                env.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401);
    }
    let res = client
        .get(format!(
            "{}/web/osu-getreplay.php?c=1&u=ReplayLimitQA&h={}",
            env.base_url,
            md5_hex(b"password123")
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 429, "replay auth limited");
}

#[tokio::test]
async fn admin_restrict_audit_match_history_and_pp_recalc() {
    let env = spawn_test_server("moderation").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 990777, 880777).await;

    let owner = env
        .db
        .create_user(
            "ModOwnerQA",
            "modowner@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let target = env
        .db
        .create_user(
            "RestrictMeQA",
            "restrictme@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();

    let login = |username: &'static str| {
        let client = client.clone();
        let base = env.base_url.clone();
        async move {
            let body: Value = client
                .post(format!("{base}/api/auth/login"))
                .json(&serde_json::json!({"username": username, "password": "password123"}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            body["token"].as_str().unwrap().to_string()
        }
    };
    let owner_token = login("ModOwnerQA").await;
    let target_token = login("RestrictMeQA").await;

    // Eligible score so target appears on the leaderboard.
    env.db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: target.id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 900_000,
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
            pp: 0.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

    let lb: Value = client
        .get(format!("{}/api/leaderboard", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        lb.to_string().contains("RestrictMeQA"),
        "leaderboard before restrict: {lb}"
    );

    // Guards: no token 401, self 400, bot 400, owner target 403.
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, target.id
        ))
        .json(&serde_json::json!({"restricted": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 401);
    for (id, expected) in [(owner.id, 400), (1, 400)] {
        let res = client
            .patch(format!("{}/api/admin/users/{id}/restrict", env.base_url))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({"restricted": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), expected, "restrict guard {id}");
    }
    // Owner cannot be restricted by an admin either: make target admin, try
    // restricting owner with target token.
    env.db
        .update_user_privileges(target.id, osu_aio_core::PRIV_ADMIN)
        .await
        .unwrap();
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, owner.id
        ))
        .bearer_auth(&target_token)
        .json(&serde_json::json!({"restricted": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403, "cannot restrict owner");
    env.db
        .update_user_privileges(target.id, osu_aio_core::PRIV_PLAYER)
        .await
        .unwrap();

    // Restrict target.
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, target.id
        ))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({"restricted": true, "reason": "qa"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["user"]["restricted"], true);

    // Hidden from leaderboard + search + public profile; owner/self can view.
    let lb: Value = client
        .get(format!("{}/api/leaderboard", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !lb.to_string().contains("RestrictMeQA"),
        "leaderboard after: {lb}"
    );
    let search: Value = client
        .get(format!("{}/api/users/search?q=RestrictMe", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !search.to_string().contains("RestrictMeQA"),
        "search after: {search}"
    );
    let res = client
        .get(format!("{}/api/users/{}", env.base_url, target.id))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404, "public profile hidden");
    for token in [&owner_token, &target_token] {
        let res = client
            .get(format!("{}/api/users/{}", env.base_url, target.id))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["user"]["restricted"], true);
        assert!(body["global_rank"].is_null(), "rank hidden: {body}");
    }
    // Admin list carries restricted flag.
    let users: Value = client
        .get(format!("{}/api/admin/users", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        users.to_string().contains("\"restricted\":true"),
        "admin users: {users}"
    );

    // Audit: admin can read, anonymous 401, player 403.
    let res = client
        .get(format!("{}/api/admin/audit", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 401);
    let res = client
        .get(format!("{}/api/admin/audit", env.base_url))
        .bearer_auth(&target_token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    let audit: Value = client
        .get(format!("{}/api/admin/audit?limit=10", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        audit.to_string().contains("restrict_user") && audit.to_string().contains("ModOwnerQA"),
        "audit: {audit}"
    );

    // Match history persistence + public API privacy.
    let match_id = env
        .db
        .record_match_game(
            None,
            7,
            "QA History Room",
            0,
            0,
            0,
            990777,
            &md5,
            "RustMambo - QA Map 990777 [Insane]",
            0,
            false,
            &[osu_aio_core::NewMatchScore {
                user_id: target.id,
                slot: 0,
                team: 0,
                mods: 0,
                score: 900_000,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                passed: true,
            }],
        )
        .await
        .unwrap();
    let list: Value = client
        .get(format!("{}/api/matches", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        list.to_string().contains("QA History Room"),
        "matches: {list}"
    );
    let detail: Value = client
        .get(format!("{}/api/matches/{match_id}", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["games"][0]["scores"][0]["username"], "RestrictMeQA");
    assert!(
        !detail.to_string().contains("example.com"),
        "no email: {detail}"
    );
    let res = client
        .get(format!("{}/api/matches/999999", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);

    // Background PP recalc: unrank then re-rank, PP should be filled in.
    env.db.update_beatmap_status(&md5, 0).await.unwrap();
    let res = client
        .patch(format!("{}/api/admin/beatmaps/{md5}/status", env.base_url))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({"status": 2}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let mut pp = 0.0_f64;
    for _ in 0..40 {
        if pp > 0.0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let scores = env.db.scores_for_pp_recalc(&md5).await.unwrap();
        assert_eq!(scores.len(), 1);
        let stats = env.db.get_user_stats(target.id, 0).await.unwrap().unwrap();
        pp = stats.pp;
    }
    assert!(pp > 0.0, "pp recalc filled stats pp");

    // Unrestrict restores visibility + audit entry.
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, target.id
        ))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({"restricted": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let res = client
        .get(format!("{}/api/users/{}", env.base_url, target.id))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let audit: Value = client
        .get(format!("{}/api/admin/audit?limit=10", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        audit.to_string().contains("unrestrict_user"),
        "audit: {audit}"
    );
    assert!(
        audit.to_string().contains("update_beatmap_status"),
        "audit: {audit}"
    );
}

#[tokio::test]
async fn security_headers_present_on_web_and_api() {
    let env = spawn_test_server("sec_headers").await;
    let client = reqwest::Client::new();
    for path in ["/", "/api/health"] {
        let res = client
            .get(format!("{}{}", env.base_url, path))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200, "{path}");
        let h = res.headers();
        assert_eq!(
            h.get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            h.get("x-frame-options").and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            h.get("referrer-policy").and_then(|v| v.to_str().ok()),
            Some("strict-origin-when-cross-origin")
        );
        assert!(h.get("permissions-policy").is_some());
        let csp = h
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        for needed in [
            "font-src 'self'",
            "assets.ppy.sh",
            "b.ppy.sh",
            "style-src-elem",
            "style-src-attr 'unsafe-inline'",
        ] {
            assert!(csp.contains(needed), "CSP missing {needed}: {csp}");
        }
        assert!(!csp.contains("style-src 'self' 'unsafe-inline'"));
        assert!(!csp.contains("fonts.googleapis.com"));
        assert!(!csp.contains("fonts.gstatic.com"));
    }
    let res = client
        .request(
            reqwest::Method::OPTIONS,
            format!("{}/api/health", env.base_url),
        )
        .header("Origin", "https://example.com")
        .header("Access-Control-Request-Method", "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(
        res.headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert!(res.headers().get("content-security-policy").is_some());
}

#[tokio::test]
async fn web_endpoints_rate_limit_failed_auth_per_ip() {
    let env = spawn_test_server("webauthlimit").await;
    let client = reqwest::Client::new();
    let mut last = 0;
    for _ in 0..11 {
        let res = client
            .get(format!(
                "{}/web/osu-getfriends.php?u=NoSuchUser&h=deadbeef",
                env.base_url
            ))
            .header("cf-connecting-ip", "198.51.100.77")
            .send()
            .await
            .unwrap();
        last = res.status().as_u16();
    }
    assert_eq!(last, 429);
    let res = client
        .get(format!(
            "{}/web/osu-osz2-getscores.php?c=abc&us=NoSuchUser&ha=deadbeef",
            env.base_url
        ))
        .header("cf-connecting-ip", "198.51.100.78")
        .send()
        .await
        .unwrap();
    assert_ne!(res.status().as_u16(), 429);
}

#[tokio::test]
async fn invites_and_password_reset_lifecycle() {
    let env = spawn_test_server("invites_reset").await;
    let client = reqwest::Client::new();

    let stats: Value = client
        .get(format!("{}/api/stats", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stats["require_invite"], false);

    let owner = env
        .db
        .create_user(
            "InvOwner",
            "invowner@example.org",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let target = env
        .db
        .create_user(
            "ResetTarget",
            "reset@example.org",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();

    let owner_tok = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "InvOwner", "password": "password123"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let target_tok = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "ResetTarget", "password": "password123"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Non-staff player cannot create invites or issue reset tokens.
    let forbid_inv = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&target_tok)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(forbid_inv.status(), 403);
    let forbid_rst = client
        .post(format!(
            "{}/api/admin/users/{}/reset-token",
            env.base_url, owner.id
        ))
        .bearer_auth(&target_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(forbid_rst.status(), 403);

    // Create, list, revoke invite; test atomic invite consumption.
    let inv: Value = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"max_uses": 1, "expires_in_hours": 24}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code1 = inv["code"].as_str().unwrap().to_string();
    assert!(inv["expires_at"].as_str().is_some());

    let listed: Value = client
        .get(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed["invites"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["code"] == code1));

    let rev = client
        .delete(format!("{}/api/admin/invites/{}", env.base_url, code1))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), 200);

    let hash = osu_aio_core::auth::hash_plaintext_password("password123").unwrap();
    assert!(env
        .db
        .create_user_with_hash_and_invite(
            "RevokedUser",
            "revoked@example.org",
            &hash,
            11,
            "TH",
            false,
            Some(&code1),
        )
        .await
        .is_err());

    let code2 = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"max_uses": 1}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();

    // Duplicate user failure must NOT consume the 1-use invite.
    assert!(env
        .db
        .create_user_with_hash_and_invite(
            "ResetTarget",
            "dup@example.org",
            &hash,
            11,
            "TH",
            false,
            Some(&code2),
        )
        .await
        .is_err());
    assert!(env.db.has_valid_invite(&code2).await.unwrap());
    assert!(env
        .db
        .create_user_with_hash_and_invite(
            "InvitedFriend",
            "friend@example.org",
            &hash,
            11,
            "TH",
            false,
            Some(&code2),
        )
        .await
        .is_ok());
    assert!(!env.db.has_valid_invite(&code2).await.unwrap());

    // Cannot reset BanchoBot (id=1).
    let bot_rst = client
        .post(format!("{}/api/admin/users/1/reset-token", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(bot_rst.status(), 400);

    // Log ResetTarget into Bancho before resetting password.
    let cho_login = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "ResetTarget\n{}\nb20250101|420|0|deadbeef|\n",
            md5_hex(b"password123")
        ))
        .send()
        .await
        .unwrap();
    let old_cho = cho_login
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert!(!old_cho.is_empty() && old_cho != "no");

    let rst: Value = client
        .post(format!(
            "{}/api/admin/users/{}/reset-token",
            env.base_url, target.id
        ))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reset_token = rst["token"].as_str().unwrap().to_string();

    // Wrong secret rejected without burning token.
    let bad_secret = format!(
        "{}.00000000-0000-0000-0000-000000000000",
        reset_token.split('.').next().unwrap()
    );
    let wrong_res = client
        .post(format!("{}/api/auth/reset-password", env.base_url))
        .json(&serde_json::json!({"token": bad_secret, "new_password": "newpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_res.status(), 400);

    // Valid token resets password, revokes web + Bancho sessions, and is single-use.
    let ok_res = client
        .post(format!("{}/api/auth/reset-password", env.base_url))
        .json(&serde_json::json!({"token": reset_token, "new_password": "newpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_res.status(), 200);

    let reuse_res = client
        .post(format!("{}/api/auth/reset-password", env.base_url))
        .json(&serde_json::json!({"token": reset_token, "new_password": "otherpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(reuse_res.status(), 400);

    let old_web = client
        .get(format!("{}/api/auth/me", env.base_url))
        .bearer_auth(&target_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(old_web.status(), 401);

    let kicked_cho = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .header("osu-token", &old_cho)
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(
        kicked_cho
            .headers()
            .get("cho-token")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );

    let new_login = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "ResetTarget", "password": "newpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(new_login.status(), 200);
}

#[tokio::test]
async fn web_sessions_persist_and_announcements_work() {
    let env = spawn_test_server("sess_announce").await;
    let client = reqwest::Client::new();

    // Register first user (becomes owner because auto_owner_first_user = true in test env)
    // and second user (normal player).
    let reg1 = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "AnnounceOwner",
            "email": "ao@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg1.status(), 201);
    let owner_tok = reg1.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let reg2 = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "AnnounceUser",
            "email": "au@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg2.status(), 201);
    let user_tok1 = reg2.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Login a second session for AnnounceUser so we can verify password change keeps current token
    // and revokes other persisted tokens.
    let login2 = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({
            "username": "AnnounceUser",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(login2.status(), 200);
    let user_tok2 = login2.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Both tokens exist hashed in SQLite (`web_sessions`).
    let tok1_hash = osu_aio_core::auth::sha256_hex(user_tok1.as_bytes());
    let tok2_hash = osu_aio_core::auth::sha256_hex(user_tok2.as_bytes());
    assert!(env.db.get_web_session(&tok1_hash).await.unwrap().is_some());
    assert!(env.db.get_web_session(&tok2_hash).await.unwrap().is_some());

    // Changing password with tok1 keeps tok1 in SQLite and revokes tok2.
    let pw_res = client
        .post(format!("{}/api/users/me/password", env.base_url))
        .bearer_auth(&user_tok1)
        .json(&serde_json::json!({
            "current_password": "password123",
            "new_password": "password456"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(pw_res.status(), 200);
    assert!(env.db.get_web_session(&tok1_hash).await.unwrap().is_some());
    assert!(env.db.get_web_session(&tok2_hash).await.unwrap().is_none());
    let me2 = client
        .get(format!("{}/api/auth/me", env.base_url))
        .bearer_auth(&user_tok2)
        .send()
        .await
        .unwrap();
    assert_eq!(me2.status(), 401);

    // Logout removes tok1 from SQLite and returns 401.
    let logout_res = client
        .post(format!("{}/api/auth/logout", env.base_url))
        .bearer_auth(&user_tok1)
        .send()
        .await
        .unwrap();
    assert_eq!(logout_res.status(), 200);
    assert!(env.db.get_web_session(&tok1_hash).await.unwrap().is_none());
    let me1 = client
        .get(format!("{}/api/auth/me", env.base_url))
        .bearer_auth(&user_tok1)
        .send()
        .await
        .unwrap();
    assert_eq!(me1.status(), 401);

    // Announcements: 401 unauthenticated, 403 non-staff, 200 owner set & clear.
    let unauth = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .json(&serde_json::json!({"message": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let login_user = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "AnnounceUser", "password": "password456"}))
        .send()
        .await
        .unwrap();
    let user_tok3 = login_user.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let non_staff = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&user_tok3)
        .json(&serde_json::json!({"message": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(non_staff.status(), 403);

    let set_res = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"message": "Maintenance at 12:00 UTC"}))
        .send()
        .await
        .unwrap();
    assert_eq!(set_res.status(), 200);
    let stats_set = client
        .get(format!("{}/api/stats", env.base_url))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(
        stats_set["live_announcement"].as_str(),
        Some("Maintenance at 12:00 UTC")
    );

    let clear_res = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"message": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_res.status(), 200);
    let stats_cleared = client
        .get(format!("{}/api/stats", env.base_url))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert!(stats_cleared["live_announcement"].is_null());
}

#[tokio::test]
async fn e2e_community_pack_and_anticheat_queue() {
    let env = spawn_test_server("community").await;
    let client = reqwest::Client::new();
    let mut tokens = std::collections::HashMap::new();
    let mut ids = std::collections::HashMap::new();
    for name in ["OwnerCp", "PlayerA", "PlayerB"] {
        let r = client.post(format!("{}/api/auth/register", env.base_url))
            .json(&serde_json::json!({"username":name,"email":format!("{name}@example.com"),"password":"password123","country":"TH"}))
            .send().await.unwrap();
        assert_eq!(r.status(), 201, "{name}");
        let j: Value = r.json().await.unwrap();
        tokens.insert(name, j["token"].as_str().unwrap_or_default().to_string());
        ids.insert(name, j["user"]["id"].as_i64().unwrap());
    }
    // login to get tokens if register didn't return one
    for name in ["OwnerCp", "PlayerA", "PlayerB"] {
        if tokens[name].is_empty() {
            let r = client
                .post(format!("{}/api/auth/login", env.base_url))
                .json(&serde_json::json!({"username":name,"password":"password123"}))
                .send()
                .await
                .unwrap();
            let j: Value = r.json().await.unwrap();
            tokens.insert(name, j["token"].as_str().unwrap_or_default().to_string());
        }
    }
    let ranked = seed_fixture_beatmap(&env, 990101, 880101).await;
    let loved = seed_fixture_beatmap(&env, 990102, 880102).await;
    let pending = seed_fixture_beatmap(&env, 990103, 880103).await;
    for (md5, st) in [(&loved, 5), (&pending, 0)] {
        let mut bm = env.db.get_beatmap_by_md5(md5).await.unwrap().unwrap();
        bm.status = st;
        env.db.upsert_beatmap(&bm).await.unwrap();
    }
    let mk = |uid: i64, md5: &str, score: i64, mods: i64, ver: &str| NewScoreInput {
        user_id: uid,
        beatmap_md5: md5.to_string(),
        mode: 0,
        score,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 2,
        perfect: true,
        mods,
        grade: "X".into(),
        accuracy: 100.0,
        pp: score as f64 / 100.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: ver.to_string(),
        replay_hash: None,
    };
    env.db
        .save_score_and_update_stats(&mk(ids["PlayerA"], &ranked, 13000, 0, "simulated_verified"))
        .await
        .unwrap();
    env.db
        .save_score_and_update_stats(&mk(ids["PlayerB"], &ranked, 12500, 0, "simulated_verified"))
        .await
        .unwrap();
    env.db
        .save_score_and_update_stats(&mk(ids["PlayerA"], &loved, 12000, 0, "simulated_verified"))
        .await
        .unwrap();
    let prof: Value = client
        .get(format!("{}/api/users/{}", env.base_url, ids["PlayerA"]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prof["first_place_count"], 1, "{prof}");
    assert!(!prof.to_string().contains("@example.com"));
    // restrict A -> #1 shifts to B
    env.db
        .set_user_restricted_atomic(ids["OwnerCp"], ids["PlayerA"], true, "test")
        .await
        .unwrap();
    let prof_b: Value = client
        .get(format!("{}/api/users/{}", env.base_url, ids["PlayerB"]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prof_b["first_place_count"], 1, "{prof_b}");
    env.db
        .set_user_restricted_atomic(ids["OwnerCp"], ids["PlayerA"], false, "")
        .await
        .unwrap();
    // rank request
    let r = client
        .post(format!(
            "{}/api/beatmaps/{pending}/rank-request",
            env.base_url
        ))
        .bearer_auth(&tokens["PlayerB"])
        .json(&serde_json::json!({"target_status":2,"note":"please"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let r = client
        .post(format!(
            "{}/api/beatmaps/{pending}/rank-request",
            env.base_url
        ))
        .bearer_auth(&tokens["PlayerB"])
        .json(&serde_json::json!({"target_status":2}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let r = client
        .get(format!("{}/api/admin/rank-requests", env.base_url))
        .bearer_auth(&tokens["PlayerB"])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let j: Value = client
        .get(format!("{}/api/admin/rank-requests", env.base_url))
        .bearer_auth(&tokens["OwnerCp"])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let req_id = j["requests"][0]["id"].as_i64().unwrap();
    let r = client
        .post(format!(
            "{}/api/admin/rank-requests/{req_id}/resolve",
            env.base_url
        ))
        .bearer_auth(&tokens["OwnerCp"])
        .json(&serde_json::json!({"action":"approve"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        env.db
            .get_beatmap_by_md5(&pending)
            .await
            .unwrap()
            .unwrap()
            .status,
        2
    );
    // replay stealing: same replay submitted by A then B on ranked map
    let pass_md5 = md5_hex(b"password123");
    let raw = compress_lzma(fixture_valid_frames());
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    for name in ["PlayerA", "PlayerB"] {
        let osr = build_full_osr_payload(&ranked, name, 10, 0, 0, 2, 0, 0, 12000, 10, 0, &raw);
        let (ct, body) = build_score_multipart(
            &ranked,
            name,
            &pass_md5,
            "20250101",
            10,
            0,
            0,
            2,
            0,
            0,
            12000,
            10,
            "X",
            0,
            Some(&osr),
        );
        if name == "PlayerB" {
            sqlx::query("CREATE TRIGGER fail_reuse BEFORE INSERT ON score_flags WHEN NEW.flag_type='replay_stealing' BEGIN SELECT RAISE(ABORT,'evidence unavailable'); END").execute(&pool).await.unwrap();
            let failed = client
                .post(format!(
                    "{}/web/osu-submit-modular-selector.php",
                    env.base_url
                ))
                .header("content-type", ct.clone())
                .body(body.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(failed.status(), 500);
            let scores: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM scores WHERE user_id=? AND replay_hash IS NOT NULL",
            )
            .bind(ids[name])
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(scores, 0);
            sqlx::query("DROP TRIGGER fail_reuse")
                .execute(&pool)
                .await
                .unwrap();
        }
        let r = client
            .post(format!(
                "{}/web/osu-submit-modular-selector.php",
                env.base_url
            ))
            .header("content-type", ct)
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "{name} submit must not be auto-rejected");
        let body = r.text().await.unwrap();
        assert!(
            body.contains("onlineScoreId:"),
            "{name} submit body: {body}"
        );
    }
    let j: Value = client
        .get(format!("{}/api/admin/flags", env.base_url))
        .bearer_auth(&tokens["OwnerCp"])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let flag = j["flags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["flag_type"] == "replay_stealing")
        .unwrap_or_else(|| panic!("replay_stealing flag missing: {j}"));
    let flag_id = flag["id"].as_i64().unwrap();
    assert_eq!(flag["user_id"], ids["PlayerB"]);
    assert_eq!(
        j["flags"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["flag_type"] == "replay_stealing")
            .count(),
        1
    );
    assert_eq!(flag["severity"], "high");
    assert_eq!(flag["status"], "pending");
    let prior: i64 = sqlx::query_scalar(
        "SELECT MIN(id) FROM scores WHERE user_id=? AND replay_hash IS NOT NULL",
    )
    .bind(ids["PlayerA"])
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        flag["details"],
        format!("prior score #{prior} by user #{}", ids["PlayerA"])
    );
    let score_id = flag["score_id"].as_i64().unwrap();
    for (token, expected) in [(None, 401), (Some(&tokens["PlayerA"]), 403)] {
        for mut req in [
            client.get(format!("{}/api/admin/flags", env.base_url)),
            client
                .post(format!(
                    "{}/api/admin/flags/{flag_id}/resolve",
                    env.base_url
                ))
                .json(&serde_json::json!({"action":"restrict"})),
        ] {
            if let Some(token) = token {
                req = req.bearer_auth(token);
            }
            assert_eq!(req.send().await.unwrap().status(), expected);
        }
    }
    assert!(!j.to_string().contains("@example.com"));
    let r = client
        .post(format!(
            "{}/api/admin/flags/{flag_id}/resolve",
            env.base_url
        ))
        .bearer_auth(&tokens["OwnerCp"])
        .json(&serde_json::json!({"action":"dismiss"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // A dismissed review cannot be reused to restrict the player.
    let resolve = |id| {
        client
            .post(format!("{}/api/admin/flags/{id}/resolve", env.base_url))
            .bearer_auth(&tokens["OwnerCp"])
            .json(&serde_json::json!({"action":"restrict"}))
    };
    assert_eq!(resolve(flag_id).send().await.unwrap().status(), 409);
    let profile = format!("{}/api/users/{}", env.base_url, ids["PlayerB"]);
    assert_eq!(client.get(&profile).send().await.unwrap().status(), 200);

    // A fresh review can be actioned once, with an audit record and immediate
    // removal of the public profile.
    env.db
        .insert_score_flag(score_id, ids["PlayerB"], "qa_review", "medium", "fixture")
        .await
        .unwrap();
    let pending = env.db.list_score_flags(false, 100).await.unwrap();
    let review = pending.iter().find(|f| f.flag_type == "qa_review").unwrap();
    assert_eq!(resolve(review.id).send().await.unwrap().status(), 200);
    assert_eq!(resolve(review.id).send().await.unwrap().status(), 409);
    assert_eq!(client.get(&profile).send().await.unwrap().status(), 404);
    let all = env.db.list_score_flags(true, 100).await.unwrap();
    for (id, expected) in [(flag_id, "dismissed"), (review.id, "actioned")] {
        let item = all.iter().find(|f| f.id == id).unwrap();
        assert_eq!(item.status, expected);
        assert_eq!(item.reviewed_by, Some(ids["OwnerCp"]));
    }
    let audit = env.db.list_audit_logs(100).await.unwrap();
    for action in ["dismiss_score_flag", "restrict_from_flag"] {
        assert_eq!(
            audit
                .iter()
                .filter(|a| a.action == action
                    && a.actor_id == ids["OwnerCp"]
                    && a.target_id == ids["PlayerB"].to_string())
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn metrics_export_delete_and_replay_data() {
    let env = spawn_test_server("metrics_export").await;
    let client = reqwest::Client::new();
    // unauthenticated metrics 401 even loopback
    assert_eq!(
        client
            .get(format!("{}/metrics", env.base_url))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let mut tokens = std::collections::HashMap::new();
    for name in ["OwnerMx", "PlayerMx"] {
        let r=client.post(format!("{}/api/auth/register",env.base_url)).json(&serde_json::json!({"username":name,"email":format!("{name}@example.com"),"password":"password123","country":"TH"})).send().await.unwrap();
        assert_eq!(r.status(), 201);
        let j: Value = r.json().await.unwrap();
        tokens.insert(name, j["token"].as_str().unwrap_or_default().to_string());
    }
    for name in ["OwnerMx", "PlayerMx"] {
        if tokens[name].is_empty() {
            let r = client
                .post(format!("{}/api/auth/login", env.base_url))
                .json(&serde_json::json!({"username":name,"password":"password123"}))
                .send()
                .await
                .unwrap();
            let j: Value = r.json().await.unwrap();
            tokens.insert(name, j["token"].as_str().unwrap_or_default().to_string());
        }
    }
    assert_eq!(
        client
            .get(format!("{}/metrics", env.base_url))
            .bearer_auth(&tokens["PlayerMx"])
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let r = client
        .get(format!("{}/metrics", env.base_url))
        .bearer_auth(&tokens["OwnerMx"])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("scores_submitted_total"));
    // export sanitized
    let r = client
        .get(format!("{}/api/users/me/export", env.base_url))
        .bearer_auth(&tokens["PlayerMx"])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r
        .headers()
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("account-export-"));
    let body = r.text().await.unwrap();
    assert!(!body.contains("password_hash"));
    assert!(!body.contains("OwnerMx@example.com"));
    // replay data missing
    assert_eq!(
        client
            .get(format!("{}/api/replays/999999/data", env.base_url))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    // delete wrong password, then owner rejected, then player deletes
    let r = client
        .delete(format!("{}/api/users/me", env.base_url))
        .bearer_auth(&tokens["PlayerMx"])
        .json(&serde_json::json!({"password":"wrongpass1","confirm_username":"PlayerMx"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = client
        .delete(format!("{}/api/users/me", env.base_url))
        .bearer_auth(&tokens["OwnerMx"])
        .json(&serde_json::json!({"password":"password123","confirm_username":"OwnerMx"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = client
        .delete(format!("{}/api/users/me", env.base_url))
        .bearer_auth(&tokens["PlayerMx"])
        .json(&serde_json::json!({"password":"password123","confirm_username":"PlayerMx"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    let fk: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(fk.is_empty(), "foreign key violations after delete: {fk:?}");
}

#[tokio::test]
async fn metrics_token_file_and_restricted_delete_guard() {
    let unique = format!(
        "osu_rustmambo_mtok_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let base_dir = std::env::temp_dir().join(unique);
    let data_dir = base_dir.join("data");
    std::fs::create_dir_all(data_dir.join("beatmaps")).unwrap();
    std::fs::create_dir_all(data_dir.join("replays")).unwrap();
    let token_path = base_dir.join("metrics.token");
    std::fs::write(&token_path, "secret-metrics-token-qa\n").unwrap();

    let db_path = data_dir.join("test.db");
    let config = osu_aio_core::ServerConfig {
        server_name: "osu!RustMambo-QA".to_string(),
        host: "127.0.0.1".to_string(),
        port: 0,
        domain: "localhost".to_string(),
        database_url: format!("sqlite://{}", db_path.display()),
        data_dir: data_dir.to_string_lossy().to_string(),
        registration_enabled: true,
        auto_owner_first_user: true,
        metrics_token_file: Some(token_path.to_string_lossy().to_string()),
        ..Default::default()
    };
    let db = osu_aio_core::Database::connect(&config.database_url)
        .await
        .unwrap();
    let state = osu_aio_server::state::AppState::new(config, db.clone());
    let app = osu_aio_server::build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let base_url = format!("http://{addr}");
    let client = reqwest::Client::new();

    // Wrong token -> 401
    let r = client
        .get(format!("{base_url}/metrics"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    // Valid metrics_token_file -> 200 with Prometheus TYPE header
    let r = client
        .get(format!("{base_url}/metrics"))
        .bearer_auth("secret-metrics-token-qa")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(body.contains("# TYPE scores_submitted_total counter"));
    assert!(body.contains("scores_rejected_total"));
    assert!(body.contains("semaphore_wait_count"));

    // Restricted user cannot self-delete (ban evasion guard)
    let mut tokens = std::collections::HashMap::new();
    for name in ["OwnerRd", "RestrictedRd"] {
        let r = client
            .post(format!("{base_url}/api/auth/register"))
            .json(&serde_json::json!({
                "username": name,
                "email": format!("{name}@example.com"),
                "password": "password123"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
        let j: serde_json::Value = r.json().await.unwrap();
        tokens.insert(name, j["token"].as_str().unwrap().to_string());
    }
    let restricted_user = db.get_user_by_name("RestrictedRd").await.unwrap().unwrap();
    db.set_user_restricted(restricted_user.id, true)
        .await
        .unwrap();
    let r = client
        .delete(format!("{base_url}/api/users/me"))
        .bearer_auth(&tokens["RestrictedRd"])
        .json(&serde_json::json!({"password":"password123","confirm_username":"RestrictedRd"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);

    handle.abort();
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn graceful_shutdown_closes_active_sse_stream_promptly() {
    use std::sync::atomic::Ordering;

    let unique = format!(
        "osu_rustmambo_sse_shutdown_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let base_dir = std::env::temp_dir().join(unique);
    let data_dir = base_dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("test.db");
    let config = osu_aio_core::ServerConfig {
        server_name: "osu!RustMambo-QA".to_string(),
        host: "127.0.0.1".to_string(),
        port: 0,
        domain: "localhost".to_string(),
        database_url: format!("sqlite://{}", db_path.display()),
        data_dir: data_dir.to_string_lossy().to_string(),
        ..Default::default()
    };
    let db = osu_aio_core::Database::connect(&config.database_url)
        .await
        .unwrap();
    let state = osu_aio_server::state::AppState::new(config, db);
    let app = osu_aio_server::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_state = state.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
            shutdown_state.signal_shutdown();
        })
        .await;
    });

    let client = reqwest::Client::new();
    let mut sse_res = client
        .get(format!("http://{addr}/api/scores/stream"))
        .send()
        .await
        .unwrap();
    assert_eq!(sse_res.status(), 200);
    assert_eq!(state.sse_clients_connected.load(Ordering::Relaxed), 1);

    let _ = shutdown_tx.send(());
    tokio::time::timeout(std::time::Duration::from_secs(2), server)
        .await
        .expect("server must shut down promptly with active SSE client")
        .unwrap();

    // Stream must terminate cleanly with EOF and release the gauge.
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), sse_res.chunk())
            .await
            .expect("SSE stream must close promptly")
            .unwrap()
            .is_none()
    );
    drop(sse_res);
    assert_eq!(state.sse_clients_connected.load(Ordering::Relaxed), 0);

    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn get_scores_rejects_traversal_and_restricted_replays_require_staff() {
    let env = spawn_test_server("security_audit").await;
    let client = reqwest::Client::new();

    // Path traversal / non-MD5 beatmap hash must short-circuit to -1|false without hitting mirrors.
    let res = client
        .get(format!(
            "{}/web/osu-osz2-getscores.php?c=..%2F..%2F..%2Fanything%3Fx%3D1",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().await.unwrap(), "-1|false");

    // Register owner (id 2) and player (id 3).
    let owner_res = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "StaffOwner",
            "email": "owner@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let owner_token = owner_res["token"].as_str().unwrap().to_string();

    let player_res = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "RestrPlayer",
            "email": "restr@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let player_id = player_res["user"]["id"].as_i64().unwrap();
    let player_token = player_res["token"].as_str().unwrap().to_string();

    // Insert a score + matching replay file for player_id.
    let md5 = seed_fixture_beatmap(&env, 999100, 899100).await;
    let replay_bytes = b"synthetic-replay-bytes";
    let replay_hash = osu_aio_core::auth::sha256_hex(replay_bytes);
    let score_id = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player_id,
            beatmap_md5: md5,
            mode: 0,
            score: 10_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "SS".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some(replay_hash),
        })
        .await
        .unwrap()
        .score_id;
    let replays_dir = env.base_dir.join("data").join("replays");
    std::fs::create_dir_all(&replays_dir).unwrap();
    std::fs::write(replays_dir.join(format!("{score_id}.osr")), replay_bytes).unwrap();

    // Restrict the player.
    let restrict_res = client
        .patch(format!(
            "{}/api/admin/users/{player_id}/restrict",
            env.base_url
        ))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({ "restricted": true, "reason": "qa" }))
        .send()
        .await
        .unwrap();
    assert_eq!(restrict_res.status(), 200);

    // Unauthenticated & non-staff replay downloads must return 404.
    let anon = client
        .get(format!("{}/api/replays/{score_id}", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(anon.status(), 404);

    let self_dl = client
        .get(format!("{}/api/replays/{score_id}", env.base_url))
        .bearer_auth(&player_token)
        .send()
        .await
        .unwrap();
    assert_eq!(self_dl.status(), 404);

    // Staff download with Bearer token succeeds.
    let staff_dl = client
        .get(format!("{}/api/replays/{score_id}", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(staff_dl.status(), 200);

    // In-game /web/osu-getreplay.php allows staff and blocks unrelated player.
    let pass_md5 = md5_hex(b"password123");
    let third = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "OtherUser",
            "email": "other@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(third.status(), 201);

    let other_ingame = client
        .get(format!(
            "{}/web/osu-getreplay.php?c={score_id}&u=OtherUser&h={pass_md5}",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(other_ingame.status(), 404);

    let staff_ingame = client
        .get(format!(
            "{}/web/osu-getreplay.php?c={score_id}&u=StaffOwner&h={pass_md5}",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(staff_ingame.status(), 200);
}

#[tokio::test]
async fn export_dedupes_rx_scores_and_includes_rank_requests() {
    let env = spawn_test_server("export_dedupe_rank_req").await;
    let client = reqwest::Client::new();

    let reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "ExportTester",
            "email": "exporttester@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 201);
    let reg_json: Value = reg.json().await.unwrap();
    let token = reg_json["token"].as_str().unwrap().to_string();
    let user_id = reg_json["user"]["id"].as_i64().unwrap();

    let map_md5 = "abcdef0123456789abcdef0123456789";
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 770001,
            set_id: 770000,
            md5: map_md5.to_string(),
            artist: "QA".to_string(),
            title: "Export Map".to_string(),
            version: "Insane".to_string(),
            creator: "Mapper".to_string(),
            mode: 0,
            status: 0, // Pending so user can request Ranked
            stars: 4.5,
            max_combo: 100,
            bpm: 180.0,
        })
        .await
        .unwrap();

    // Insert 1 Vanilla score and 1 RX score in mode 0.
    let v_out = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id,
            beatmap_md5: map_md5.to_string(),
            mode: 0,
            score: 100_000,
            max_combo: 50,
            count_300: 50,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 10,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 0.0,
            passed: true,
            beatmap_ranked: false,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some("hash_vanilla_1".to_string()),
        })
        .await
        .unwrap();
    let rx_out = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id,
            beatmap_md5: map_md5.to_string(),
            mode: 0,
            score: 90_000,
            max_combo: 50,
            count_300: 50,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 10,
            perfect: true,
            mods: 128,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 0.0,
            passed: true,
            beatmap_ranked: false,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: Some("hash_rx_1".to_string()),
        })
        .await
        .unwrap();

    // Submit a rank request for the pending map.
    let req_res = client
        .post(format!(
            "{}/api/beatmaps/{map_md5}/rank-request",
            env.base_url
        ))
        .bearer_auth(&token)
        .json(&serde_json::json!({
            "target_status": 2,
            "note": "please rank this"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(req_res.status(), 201);

    // Export and verify no RX duplication + rank_requests present + sanitized.
    let exp_res = client
        .get(format!("{}/api/users/me/export", env.base_url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(exp_res.status(), 200);
    let raw_text = exp_res.text().await.unwrap();
    assert!(!raw_text.contains("password_hash"));

    let exp: Value = serde_json::from_str(&raw_text).unwrap();
    let scores = exp["scores"].as_array().expect("scores array");
    assert_eq!(scores.len(), 2, "expected 2 unique scores, got {scores:?}");
    let mut ids: Vec<i64> = scores
        .iter()
        .map(|s| s["score"]["id"].as_i64().unwrap())
        .collect();
    ids.sort();
    let mut expected_ids = vec![v_out.score_id, rx_out.score_id];
    expected_ids.sort();
    assert_eq!(ids, expected_ids, "export must not duplicate RX scores");
    let rx_flags: Vec<bool> = scores.iter().map(|s| s["rx"].as_bool().unwrap()).collect();
    assert_eq!(rx_flags.iter().filter(|&&b| b).count(), 1);
    assert_eq!(rx_flags.iter().filter(|&&b| !b).count(), 1);

    let rank_requests = exp["rank_requests"]
        .as_array()
        .expect("rank_requests array");
    assert_eq!(rank_requests.len(), 1);
    assert_eq!(rank_requests[0]["beatmap_md5"], map_md5);
    assert_eq!(rank_requests[0]["target_status"], 2);
    assert_eq!(rank_requests[0]["note"], "please rank this");
    assert_eq!(rank_requests[0]["status"], "pending");
}

#[tokio::test]
async fn admin_bulk_recalculate_all_pp_updates_vanilla_and_akatsuki_rx() {
    use osu_aio_core::{
        calculate_pp_for_mode_with_hits, privileges_for_role, PpHitResults, MOD_AUTOPILOT,
        MOD_RELAX,
    };

    let env = spawn_test_server("bulk_pp_recalc").await;
    let client = reqwest::Client::new();

    let map_a_id = 995100;
    let map_a_md5 = seed_fixture_beatmap(&env, map_a_id, 895100).await;
    let map_a_path = env
        .base_dir
        .join("data/beatmaps")
        .join(format!("{map_a_id}.osu"));

    let map_b_id = 995101;
    let map_b_md5 = seed_fixture_beatmap(&env, map_b_id, 895101).await;
    let map_b_path = env
        .base_dir
        .join("data/beatmaps")
        .join(format!("{map_b_id}.osu"));
    std::fs::remove_file(&map_b_path).unwrap();

    let owner = env
        .db
        .create_user(
            "BulkOwner",
            "bulkowner@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let admin = env
        .db
        .create_user(
            "BulkAdmin",
            "bulkadmin@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(admin.id, privileges_for_role("admin").unwrap())
        .await
        .unwrap();
    let player = env
        .db
        .create_user(
            "BulkPlayer",
            "bulkplayer@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();

    let login = |username: &'static str| {
        let client = client.clone();
        let base = env.base_url.clone();
        async move {
            let body: Value = client
                .post(format!("{base}/api/auth/login"))
                .json(&serde_json::json!({"username": username, "password": "password123"}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            body["token"].as_str().unwrap().to_string()
        }
    };
    let owner_tok = login("BulkOwner").await;
    let admin_tok = login("BulkAdmin").await;
    let player_tok = login("BulkPlayer").await;

    // Map A: 1 Vanilla score (stale PP), 2 Standard RX scores (stale PP, testing PB reselection),
    // and 1 unranked Autopilot score (must remain 0.0 and excluded from recalc).
    let vanilla = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player.id,
            beatmap_md5: map_a_md5.clone(),
            mode: 0,
            score: 50_000,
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
            pp: 1.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();
    let rx_choke = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player.id,
            beatmap_md5: map_a_md5.clone(),
            mode: 0,
            score: 30_000,
            max_combo: 6,
            count_300: 8,
            count_100: 1,
            count_50: 0,
            count_miss: 1,
            count_katu: 0,
            count_geki: 0,
            perfect: false,
            mods: MOD_RELAX,
            grade: "A".to_string(),
            accuracy: 83.33,
            pp: 2.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();
    let rx_ss = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player.id,
            beatmap_md5: map_a_md5.clone(),
            mode: 0,
            score: 60_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: MOD_RELAX,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 1.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();
    let autopilot = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player.id,
            beatmap_md5: map_a_md5.clone(),
            mode: 0,
            score: 55_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: MOD_AUTOPILOT,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 0.0,
            passed: true,
            beatmap_ranked: false,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();
    // Map B: missing .osu file on disk -> skipped gracefully.
    let map_b_score = env
        .db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player.id,
            beatmap_md5: map_b_md5.clone(),
            mode: 0,
            score: 50_000,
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
            pp: 5.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

    // Auth checks: anon -> 401, player -> 403, admin -> 403.
    let url = format!("{}/api/admin/recalculate-all-pp", env.base_url);
    assert_eq!(client.post(&url).send().await.unwrap().status(), 401);
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&player_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    // Owner triggers bulk PP recalc (fetch_missing=false default).
    let res = client
        .post(&url)
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["maps_scanned"], 2);
    assert_eq!(body["maps_updated"], 1);
    assert_eq!(body["scores_updated"], 3);
    assert_eq!(body["maps_skipped_missing_file"], 1);
    assert_eq!(body["maps_failed"], 0);

    let expected_vanilla = calculate_pp_for_mode_with_hits(
        &map_a_path,
        0,
        0,
        10,
        PpHitResults {
            n300: 10,
            legacy_total_score: Some(50_000),
            ..Default::default()
        },
    )
    .unwrap()
    .pp;
    let expected_rx_ss = calculate_pp_for_mode_with_hits(
        &map_a_path,
        0,
        MOD_RELAX as u32,
        10,
        PpHitResults {
            n300: 10,
            legacy_total_score: Some(60_000),
            ..Default::default()
        },
    )
    .unwrap()
    .pp;
    let expected_rx_choke = calculate_pp_for_mode_with_hits(
        &map_a_path,
        0,
        MOD_RELAX as u32,
        6,
        PpHitResults {
            n300: 8,
            n100: 1,
            misses: 1,
            legacy_total_score: Some(30_000),
            ..Default::default()
        },
    )
    .unwrap()
    .pp;

    let read_pp = |score_id: i64| {
        let db = env.db.clone();
        async move { db.get_score_detail(score_id).await.unwrap().unwrap().pp }
    };
    assert!((read_pp(vanilla.score_id).await - expected_vanilla).abs() < 1e-6);
    assert!((read_pp(rx_ss.score_id).await - expected_rx_ss).abs() < 1e-6);
    assert!((read_pp(rx_choke.score_id).await - expected_rx_choke).abs() < 1e-6);
    assert_eq!(read_pp(autopilot.score_id).await, 0.0);
    assert_eq!(read_pp(map_b_score.score_id).await, 5.0);

    // Ensure RX PB switched to the higher-PP SS play and stats refreshed.
    let rx_detail = env
        .db
        .get_score_detail(rx_ss.score_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rx_detail.status, 2);
    let vanilla_stats = env.db.get_user_stats(player.id, 0).await.unwrap().unwrap();
    let rx_stats = env.db.get_user_stats_rx(player.id).await.unwrap().unwrap();
    assert!(vanilla_stats.pp > 0.0);
    assert!(rx_stats.pp > 0.0);

    // Audit row recorded.
    let audit: Value = client
        .get(format!("{}/api/admin/audit?limit=20", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        audit
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["action"] == "recalculate_all_pp"),
        "missing recalculate_all_pp audit row: {audit}"
    );

    let jobs = format!("{}/api/admin/pp-jobs", env.base_url);
    let history = format!("{jobs}/history");
    assert_eq!(client.get(&jobs).send().await.unwrap().status(), 401);
    for token in [&player_tok, &admin_tok] {
        for endpoint in [
            client.get(&jobs),
            client.post(&jobs),
            client.get(&history),
            client.post(format!("{jobs}/fake/cancel")),
        ] {
            assert_eq!(
                endpoint.bearer_auth(token).send().await.unwrap().status(),
                403
            );
        }
    }
    let status = client
        .get(&jobs)
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(status.headers()["cache-control"], "private, no-store");
    let snapshot: Value = status.json().await.unwrap();
    assert_eq!(snapshot["job"]["processed"], 2);
    assert_eq!(snapshot["missing"][0], map_b_id);
    let previous = &snapshot["job"]["id"];
    for (kind, code) in [("failed", 409), ("typo", 400), ("missing", 202)] {
        let reply = client
            .post(&jobs)
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"retry":kind,"job_id":previous}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), code);
    }
    let mut latest = Value::Null;
    for _ in 0..100 {
        latest = client
            .get(&jobs)
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if latest["job"]["phase"] == "completed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_ne!(latest["job"]["id"], *previous);
    assert_eq!(latest["job"]["phase"], "completed");
    assert_eq!(latest["job"]["maps_scanned"], 1);
    assert_eq!(latest["job"]["scores_updated"], 0);
    assert_eq!(latest["missing_count"], 1);
    let rows: Value = client
        .get(&history)
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(rows[0]["details"]
        .as_str()
        .unwrap()
        .contains("scope=missing"));
    assert_eq!(rows[0]["actor_id"], owner.id);
    assert_eq!(
        client
            .post(&jobs)
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({"retry":"missing","job_id":previous}))
            .send()
            .await
            .unwrap()
            .status(),
        409
    );

    // Offline CLI helper yields matching idempotent summary.
    let offline = osu_aio_server::recalculate_all_ranked_pp_offline(
        &env.db,
        env.base_dir.join("data").to_str().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(offline.maps_scanned, 2);
    assert_eq!(offline.maps_updated, 1);
    assert_eq!(offline.scores_updated, 3);
    assert_eq!(offline.maps_skipped_missing_file, 1);
    assert_eq!(offline.maps_failed, 0);
    assert!((read_pp(vanilla.score_id).await - expected_vanilla).abs() < 1e-6);
    assert!((read_pp(rx_ss.score_id).await - expected_rx_ss).abs() < 1e-6);
    // Same ID, different bytes. Neither online nor offline jobs may overwrite the last known PP.
    let original = std::fs::read(&map_a_path).unwrap();
    let mut changed = original.clone();
    changed.extend_from_slice(b"\n// different revision\n");
    std::fs::write(&map_a_path, changed).unwrap();
    env.db
        .update_score_pp(vanilla.score_id, 123.0)
        .await
        .unwrap();
    let bad: Value = client
        .post(&url)
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(bad["maps_failed"], 1);
    assert_eq!(bad["scores_updated"], 0);
    assert_eq!(read_pp(vanilla.score_id).await, 123.0);
    let bad_offline = osu_aio_server::recalculate_all_ranked_pp_offline(
        &env.db,
        env.base_dir.join("data").to_str().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(bad_offline.maps_failed, 1);
    assert_eq!(bad_offline.scores_updated, 0);
    assert_eq!(read_pp(vanilla.score_id).await, 123.0);
    let snapshot: Value = client
        .get(&jobs)
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snapshot["mismatch"][0], map_a_id);
    std::fs::write(&map_a_path, original).unwrap();
    let retry = client
        .post(&jobs)
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"retry":"failed","job_id":snapshot["job"]["id"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(retry.status(), 202);
    for _ in 0..100 {
        let now: Value = client
            .get(&jobs)
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if now["job"]["phase"] == "completed" {
            assert_eq!(now["mismatch_count"], 0);
            assert_eq!(now["job"]["scores_updated"], 3);
            assert_eq!(now["job"]["maps_scanned"], 1);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!((read_pp(vanilla.score_id).await - expected_vanilla).abs() < 1e-6);
}
