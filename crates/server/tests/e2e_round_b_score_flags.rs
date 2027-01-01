mod common;

use common::{
    build_full_osr_payload, build_score_multipart, compress_lzma, fixture_valid_frames,
    seed_fixture_beatmap, spawn_test_server,
};
use osu_aio_core::auth::md5_hex;
use serde_json::Value;

async fn register_and_login(
    client: &reqwest::Client,
    base_url: &str,
    username: &str,
    password: &str,
) -> (i64, String) {
    let reg = client
        .post(format!("{base_url}/api/auth/register"))
        .json(&serde_json::json!({
            "username": username,
            "email": format!("{username}@example.org"),
            "password": password,
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 201);
    let body: Value = reg.json().await.unwrap();
    let uid = body["user"]["id"].as_i64().unwrap();
    let token = body["token"].as_str().unwrap_or_default().to_string();
    if !token.is_empty() {
        return (uid, token);
    }
    let login = client
        .post(format!("{base_url}/api/auth/login"))
        .json(&serde_json::json!({ "username": username, "password": password }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), 200);
    let lbody: Value = login.json().await.unwrap();
    (uid, lbody["token"].as_str().unwrap().to_string())
}

fn parse_online_score_id(body: &str) -> i64 {
    body.split('|')
        .find_map(|part| part.strip_prefix("onlineScoreId:"))
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or_else(|| panic!("missing onlineScoreId in submit body: {body}"))
}

#[tokio::test]
async fn e2e_concurrent_replay_stealing_flags_only_later_score_and_never_rejects() {
    let env = spawn_test_server("round_b_conc_flags").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 996101, 886101).await;

    let pw = "password123";
    let pass_md5 = md5_hex(pw.as_bytes());
    let (_owner_id, owner_tok) = register_and_login(&client, &env.base_url, "RbOwnerA", pw).await;
    let (u_a, _tok_a) = register_and_login(&client, &env.base_url, "RbPlayerA", pw).await;
    let (u_b, _tok_b) = register_and_login(&client, &env.base_url, "RbPlayerB", pw).await;

    let raw_lzma = compress_lzma(fixture_valid_frames());
    let submit_for = |name: &'static str| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        let md5 = md5.clone();
        let pass_md5 = pass_md5.clone();
        let raw_lzma = raw_lzma.clone();
        async move {
            let osr =
                build_full_osr_payload(&md5, name, 10, 0, 0, 2, 0, 0, 12000, 10, 0, &raw_lzma);
            let (ct, body) = build_score_multipart(
                &md5,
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
            let res = client
                .post(format!("{base_url}/web/osu-submit-modular-selector.php"))
                .header("content-type", ct)
                .body(body)
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            res.text().await.unwrap()
        }
    };

    let (body_a, body_b) = tokio::join!(submit_for("RbPlayerA"), submit_for("RbPlayerB"));
    let score_a = parse_online_score_id(&body_a);
    let score_b = parse_online_score_id(&body_b);
    assert_ne!(score_a, score_b);

    // Flag-only policy: neither player is restricted.
    assert_eq!(
        env.db
            .get_user_by_id(u_a)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        0
    );
    assert_eq!(
        env.db
            .get_user_by_id(u_b)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        0
    );

    let (min_score, first_uid, max_score, second_uid, second_name) = if score_a < score_b {
        (score_a, u_a, score_b, u_b, "RbPlayerB")
    } else {
        (score_b, u_b, score_a, u_a, "RbPlayerA")
    };

    let flags_res: Value = client
        .get(format!("{}/api/admin/flags?status=all", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let flags = flags_res["flags"].as_array().unwrap();
    assert_eq!(flags.len(), 1, "expected exactly 1 flag: {flags_res}");
    let flag = &flags[0];
    let flag_id = flag["id"].as_i64().unwrap();
    assert_eq!(flag["flag_type"], "replay_stealing");
    assert_eq!(flag["status"], "pending");
    assert_eq!(flag["score_id"], max_score);
    assert_eq!(flag["user_id"], second_uid);
    assert_eq!(
        flag["details"],
        format!("prior score #{min_score} by user #{first_uid}")
    );
    assert!(flags.iter().all(|f| f["score_id"] != min_score));

    // Duplicate retry within 60s returns error: no without duplicating score or flag.
    let dup_body = submit_for(second_name).await;
    assert_eq!(dup_body, "error: no");
    assert_eq!(env.db.list_score_flags(true, 100).await.unwrap().len(), 1);
    assert_eq!(env.db.get_overview_stats().await.unwrap().total_scores, 2);

    let metrics: String = client
        .get(format!("{}/metrics", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics.contains("pending_score_flags 1\n"), "{metrics}");
    assert!(
        metrics.contains("score_flags_recorded_total 1\n"),
        "{metrics}"
    );
    assert!(
        metrics.contains("score_flag_reconcile_failed_total 0\n"),
        "{metrics}"
    );

    // Dismissing the flag keeps it dismissed across reconcile and duplicate retries.
    let resolve = client
        .post(format!(
            "{}/api/admin/flags/{flag_id}/resolve",
            env.base_url
        ))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "action": "dismiss" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resolve.status(), 200);
    assert_eq!(
        env.db
            .reconcile_missing_replay_stealing_flags()
            .await
            .unwrap(),
        0
    );
    assert_eq!(submit_for(second_name).await, "error: no");

    let all_after = env.db.list_score_flags(true, 100).await.unwrap();
    assert_eq!(all_after.len(), 1);
    assert_eq!(all_after[0].status, "dismissed");

    let metrics_after: String = client
        .get(format!("{}/metrics", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        metrics_after.contains("pending_score_flags 0\n"),
        "{metrics_after}"
    );
}

#[tokio::test]
async fn e2e_heuristic_flag_persisted_atomically_and_deduplicated_on_retry() {
    let env = spawn_test_server("round_b_heur_flags").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 996102, 886102).await;

    let pw = "password123";
    let pass_md5 = md5_hex(pw.as_bytes());
    let (_owner_id, owner_tok) = register_and_login(&client, &env.base_url, "RbOwnerH", pw).await;
    let (u_id, _tok) = register_and_login(&client, &env.base_url, "RbTeleporter", pw).await;

    // Start with valid 10-circle frames, strip trailing seed, append 10 rapid teleport frames
    // (>= 240px within 2ms), keeping total frame count well below 80 so timewarp does not fire.
    let base = fixture_valid_frames()
        .strip_suffix(",-12345|0|0|777")
        .unwrap();
    let mut frames = String::from(base);
    for i in 0..10 {
        let (x, y) = if i % 2 == 0 { (10, 10) } else { (450, 350) };
        frames.push_str(&format!(",2|{x}|{y}|0"));
    }
    frames.push_str(",-12345|0|0|777");
    let raw_lzma = compress_lzma(&frames);

    let submit_once = || {
        let client = client.clone();
        let base_url = env.base_url.clone();
        let md5 = md5.clone();
        let pass_md5 = pass_md5.clone();
        let raw_lzma = raw_lzma.clone();
        async move {
            let osr = build_full_osr_payload(
                &md5,
                "RbTeleporter",
                10,
                0,
                0,
                2,
                0,
                0,
                12000,
                10,
                0,
                &raw_lzma,
            );
            let (ct, body) = build_score_multipart(
                &md5,
                "RbTeleporter",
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
            let res = client
                .post(format!("{base_url}/web/osu-submit-modular-selector.php"))
                .header("content-type", ct)
                .body(body)
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            res.text().await.unwrap()
        }
    };

    let body = submit_once().await;
    let score_id = parse_online_score_id(&body);
    assert_eq!(
        env.db
            .get_user_by_id(u_id)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        0
    );

    let flags_res: Value = client
        .get(format!("{}/api/admin/flags?status=all", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let flags = flags_res["flags"].as_array().unwrap();
    assert_eq!(
        flags.len(),
        1,
        "expected 1 cursor_teleport flag: {flags_res}"
    );
    assert_eq!(flags[0]["flag_type"], "cursor_teleport");
    assert_eq!(flags[0]["score_id"], score_id);
    assert_eq!(flags[0]["status"], "pending");

    let metrics: String = client
        .get(format!("{}/metrics", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(metrics.contains("pending_score_flags 1\n"), "{metrics}");
    assert!(
        metrics.contains("score_flags_recorded_total 1\n"),
        "{metrics}"
    );

    // Duplicate retry within 60s must not insert a duplicate score or flag.
    assert_eq!(submit_once().await, "error: no");
    assert_eq!(env.db.get_overview_stats().await.unwrap().total_scores, 1);
    assert_eq!(env.db.list_score_flags(true, 100).await.unwrap().len(), 1);
}

#[tokio::test]
async fn e2e_round_e_zero_dt_teleport_flagged_and_touchdevice_clean() {
    let env = spawn_test_server("round_e_heur_flags").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 996103, 886103).await;

    let pw = "password123";
    let pass_md5 = md5_hex(pw.as_bytes());
    let (_owner_id, owner_tok) = register_and_login(&client, &env.base_url, "ReOwnerE", pw).await;
    let (u_zero, _tok_zero) = register_and_login(&client, &env.base_url, "ReZeroDt", pw).await;
    let (u_td, _tok_td) = register_and_login(&client, &env.base_url, "ReTouchDev", pw).await;

    let base = fixture_valid_frames()
        .strip_suffix(",-12345|0|0|777")
        .unwrap();
    let build_tele_lzma = |seed: i64| {
        let mut frames = String::from(base);
        for i in 0..10 {
            let (x, y) = if i % 2 == 0 { (10, 10) } else { (450, 350) };
            frames.push_str(&format!(",0|{x}|{y}|0"));
        }
        frames.push_str(&format!(",-12345|0|0|{seed}"));
        compress_lzma(&frames)
    };

    let submit = |username: &'static str, mods: u32, raw_lzma: Vec<u8>| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        let md5 = md5.clone();
        let pass_md5 = pass_md5.clone();
        async move {
            let osr = build_full_osr_payload(
                &md5, username, 10, 0, 0, 2, 0, 0, 12000, 10, mods, &raw_lzma,
            );
            let (ct, body) = build_score_multipart(
                &md5,
                username,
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
                mods,
                Some(&osr),
            );
            let res = client
                .post(format!("{base_url}/web/osu-submit-modular-selector.php"))
                .header("content-type", ct)
                .body(body)
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            res.text().await.unwrap()
        }
    };

    let zero_body = submit("ReZeroDt", 0, build_tele_lzma(777)).await;
    let zero_score_id = parse_online_score_id(&zero_body);
    let _td_body = submit("ReTouchDev", 4, build_tele_lzma(778)).await;

    // Flag-only policy: neither account is auto-restricted.
    assert_eq!(
        env.db
            .get_user_by_id(u_zero)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        0
    );
    assert_eq!(
        env.db
            .get_user_by_id(u_td)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        0
    );

    let flags_res: Value = client
        .get(format!("{}/api/admin/flags?status=all", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let flags = flags_res["flags"].as_array().unwrap();
    let zero_flags: Vec<&Value> = flags.iter().filter(|f| f["user_id"] == u_zero).collect();
    let td_flags: Vec<&Value> = flags.iter().filter(|f| f["user_id"] == u_td).collect();
    assert_eq!(
        zero_flags.len(),
        1,
        "expected 1 cursor_teleport flag for dt=0 user: {flags_res}"
    );
    assert_eq!(zero_flags[0]["flag_type"], "cursor_teleport");
    assert_eq!(zero_flags[0]["score_id"], zero_score_id);
    assert_eq!(zero_flags[0]["status"], "pending");
    assert!(
        td_flags.is_empty(),
        "expected 0 flags for TouchDevice user: {flags_res}"
    );
}
