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
async fn e2e_osu_stable_gameplay_and_replay_verification_flow() {
    let env = spawn_test_server("e2e").await;
    let client = reqwest::Client::new();
    let beatmap_md5 = seed_fixture_beatmap(&env, 990001, 880001).await;

    // 1. Register first user (Owner) and second user (TestGamer player)
    let reg_owner = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "OwnerQa",
            "email": "ownerqa@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_owner.status(), reqwest::StatusCode::CREATED);

    let reg_player = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "TestGamer",
            "email": "gamer@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_player.status(), reqwest::StatusCode::CREATED);
    let player_json: Value = reg_player.json().await.unwrap();
    let player_id = player_json["user"]["id"].as_i64().unwrap();
    let pass_md5 = md5_hex(b"password123");

    // 2. osu!stable Bancho Login (`POST /` with `User-Agent: osu!`)
    let bancho_res = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "TestGamer\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bancho_res.status(), reqwest::StatusCode::OK);
    let cho_token = bancho_res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(!cho_token.is_empty(), "Bancho login must issue cho-token");

    // 3. Pre-play Beatmap Leaderboard lookup
    let pre_lb = client
        .get(format!(
            "{}/web/osu-osz2-getscores.php?c={}&m=0&u=TestGamer&h={}",
            env.base_url, beatmap_md5, pass_md5
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(pre_lb.status(), reqwest::StatusCode::OK);
    let pre_lb_body = pre_lb.text().await.unwrap();
    assert!(pre_lb_body.starts_with("2|false|990001|880001|0|"));

    // 4. Genuine osu!stable Score + Full `.osr` Replay Submission
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let osr_bytes = build_full_osr_payload(
        &beatmap_md5,
        "TestGamer",
        10,
        0,
        0,
        2,
        0,
        0,
        12_000,
        10,
        0,
        &raw_lzma,
    );
    let (ct, mp_body) = build_score_multipart(
        &beatmap_md5,
        "TestGamer",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        12_000,
        10,
        "X",
        0,
        Some(&osr_bytes),
    );
    let submit_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct)
        .body(mp_body)
        .send()
        .await
        .unwrap();
    assert_eq!(submit_res.status(), reqwest::StatusCode::OK);
    let submit_body = submit_res.text().await.unwrap();
    assert!(submit_body.contains("onlineScoreId:"));
    let score_id: i64 = submit_body
        .split("onlineScoreId:")
        .nth(1)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(score_id > 0);
    let pp_after: f64 = submit_body
        .split("ppAfter:")
        .nth(1)
        .unwrap()
        .split('|')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(pp_after > 0.0, "ranked FC should award > 0 PP");

    // 5. Verify profile API exposes simulated_verified tier + computed PP
    let profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, player_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        profile["top_scores"][0]["verification_status"],
        "simulated_verified"
    );
    assert!(profile["stats"]["pp"].as_f64().unwrap() > 0.0);

    // 6. Verify Global Web Leaderboard & osu!stable Beatmap Leaderboard
    let web_lb: Value = client
        .get(format!("{}/api/leaderboard?mode=0", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(web_lb[0]["username"], "TestGamer");
    assert_eq!(web_lb[0]["rank"], 1);

    let post_lb = client
        .get(format!(
            "{}/web/osu-osz2-getscores.php?c={}&m=0&u=TestGamer&h={}",
            env.base_url, beatmap_md5, pass_md5
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        post_lb.contains(&format!("{score_id}|TestGamer|12000|10|")),
        "unexpected post_lb for score_id={score_id}:\n{post_lb}"
    );
    assert!(
        post_lb.trim_end().ends_with("|1"),
        "has_replay must be 1, got:\n{post_lb}"
    );

    // 7. Replay Download (`/web/osu-getreplay.php`) returns exact raw LZMA bytes
    let dl_res = client
        .get(format!(
            "{}/web/osu-getreplay.php?u=TestGamer&h={}&c={}",
            env.base_url, pass_md5, score_id
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(dl_res.status(), reqwest::StatusCode::OK);
    let dl_bytes = dl_res.bytes().await.unwrap();
    assert_eq!(dl_bytes.as_ref(), raw_lzma.as_slice());

    // 8. Negative E2E: spoofed replay cursor far from hit objects must be rejected
    let bad_lzma =
        compress_lzma("1000|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,450|10|10|1,-12345|0|0|1");
    let (bad_ct, bad_body) = build_score_multipart(
        &beatmap_md5,
        "TestGamer",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        12_500,
        10,
        "X",
        0,
        Some(&bad_lzma),
    );
    let spoof_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", bad_ct)
        .body(bad_body)
        .send()
        .await
        .unwrap();
    assert_eq!(spoof_res.status(), reqwest::StatusCode::BAD_REQUEST);

    // 9. Relax submission classifies as `cursor_simulated`, NOT `simulated_verified`
    let rx_lzma = compress_lzma(
        &fixture_valid_frames()
            .replace("|1,", "|0,")
            .replace("|2,", "|0,"),
    );
    let (rx_ct, rx_body) = build_score_multipart(
        &beatmap_md5,
        "TestGamer",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        3_000,
        10,
        "X",
        128, // MOD_RELAX
        Some(&rx_lzma),
    );
    let rx_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", rx_ct)
        .body(rx_body)
        .send()
        .await
        .unwrap();
    assert_eq!(rx_res.status(), reqwest::StatusCode::OK);
    let after_rx: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, player_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        after_rx["recent_scores"][0]["verification_status"],
        "cursor_simulated"
    );
    assert_eq!(after_rx["recent_scores"][0]["ranking_eligible"], false);
    assert_eq!(
        after_rx["recent_scores"][1]["verification_status"],
        "simulated_verified"
    );
    assert_eq!(after_rx["recent_scores"][1]["ranking_eligible"], true);

    // 10. Verify Relax score did NOT inflate Vanilla stats, total_score, playcount, or top_scores,
    //     while isolated Relax stats (`?rx=1`) record the RX score independently.
    assert_eq!(after_rx["top_scores"].as_array().unwrap().len(), 1);
    assert_eq!(after_rx["stats"]["ranked_score"], 12_000);
    assert_eq!(after_rx["stats"]["total_score"], 12_000);
    assert_eq!(after_rx["stats"]["playcount"], 1);
    assert!(
        after_rx["user"].get("email").is_none(),
        "public user profile must not leak email"
    );
    assert_eq!(after_rx["top_scores"][0]["has_replay"], true);

    let rx_profile: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, player_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rx_profile["rx"], true);
    assert_eq!(rx_profile["global_rank"], 1);
    assert_eq!(rx_profile["ranking_eligible"], true);
    assert_eq!(rx_profile["stats"]["ranked_score"], 3_000);
    assert_eq!(rx_profile["stats"]["total_score"], 3_000);
    assert_eq!(rx_profile["stats"]["playcount"], 1);
    assert!(rx_profile["stats"]["pp"].as_f64().unwrap() > 0.0);
    assert_eq!(rx_profile["top_scores"].as_array().unwrap().len(), 1);
    assert_eq!(rx_profile["top_scores"][0]["ranking_eligible"], true);
    assert_eq!(rx_profile["recent_scores"].as_array().unwrap().len(), 1);
    assert_eq!(
        rx_profile["recent_scores"][0]["verification_status"],
        "cursor_simulated"
    );
    assert_eq!(rx_profile["recent_scores"][0]["ranking_eligible"], true);

    // 11. Public `/api/scores/recent` returns only ranking-eligible plays and no private data
    let recent_public: Value = client
        .get(format!("{}/api/scores/recent?limit=5", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let recent_arr = recent_public.as_array().unwrap();
    assert_eq!(recent_arr.len(), 1);
    assert_eq!(recent_arr[0]["id"], score_id);
    assert_eq!(recent_arr[0]["has_replay"], true);
    assert!(recent_arr[0].get("email").is_none());

    // 12. Public Web `.osr` download packages a valid `.osr` header matching the stored score
    let web_osr = client
        .get(format!("{}/api/replays/{}", env.base_url, score_id))
        .send()
        .await
        .unwrap();
    assert_eq!(web_osr.status(), reqwest::StatusCode::OK);
    let osr_dl_bytes = web_osr.bytes().await.unwrap();
    let verified_dl = osu_aio_core::verify_replay_payload(
        &osr_dl_bytes,
        &osu_aio_core::ExpectedReplayMeta {
            beatmap_md5: &beatmap_md5,
            username: "TestGamer",
            mode: 0,
            score: 12_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_geki: 2,
            count_katu: 0,
            count_miss: 0,
            mods: 0,
            passed: true,
        },
    )
    .unwrap();
    assert!(verified_dl.had_osr_header);
}

#[tokio::test]
async fn e2e_profile_history_keeps_legacy_and_relax_plays_out_of_rankings() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::str::FromStr;

    let env = spawn_test_server("history").await;
    let client = reqwest::Client::new();
    let user = env
        .db
        .create_user(
            "HistoryQa",
            "history@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    let rival = env
        .db
        .create_user(
            "LegacyRival",
            "rival@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();

    let fixtures = [
        (
            "11111111111111111111111111111111",
            500_000_i64,
            500.0_f64,
            0_i64,
            "unverified",
        ),
        (
            "22222222222222222222222222222222",
            200_000,
            250.0,
            128,
            "cursor_simulated",
        ),
        (
            "33333333333333333333333333333333",
            150_000,
            120.0,
            0,
            "structural_only",
        ),
        (
            "44444444444444444444444444444444",
            80_000,
            42.5,
            0,
            "simulated_verified",
        ),
    ];

    let mut score_ids = Vec::new();
    for (md5, score, pp, mods, verification_status) in fixtures {
        let outcome = env
            .db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.to_string(),
                mode: 0,
                score,
                max_combo: 100,
                count_300: 95,
                count_100: 5,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 10,
                perfect: true,
                mods,
                grade: "S".to_string(),
                accuracy: if verification_status == "simulated_verified" {
                    98.5
                } else {
                    100.0
                },
                pp,
                passed: true,
                beatmap_ranked: true,
                verification_status: verification_status.to_string(),
                replay_hash: None,
            })
            .await
            .unwrap();
        score_ids.push(outcome.score_id);
    }

    // Insert pre-hardening legacy rows (`status = 2`, `pp > 0`, `verification_status = 'unverified'`)
    // directly into SQLite and inflate `user_stats` to verify `recalculate_all_ranking_stats`
    // excludes them without deleting or reclassifying historical records.
    let db_url = format!("sqlite://{}", env.base_dir.join("data/test.db").display());
    let connect_opts = SqliteConnectOptions::from_str(&db_url)
        .unwrap()
        .busy_timeout(std::time::Duration::from_secs(5));
    let raw_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(connect_opts)
        .await
        .unwrap();

    let legacy_insert = sqlx::query(
        "INSERT INTO scores (
            user_id, beatmap_md5, mode, score, max_combo,
            count_300, count_100, count_50, count_miss, count_katu, count_geki,
            perfect, mods, grade, accuracy, pp, status, verification_status
         ) VALUES (?1, '55555555555555555555555555555555', 0, 600000, 320, 250, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 750.0, 2, 'unverified')",
    )
    .bind(user.id)
    .execute(&raw_pool)
    .await
    .unwrap();
    let direct_legacy_id = legacy_insert.last_insert_rowid();

    sqlx::query(
        "UPDATE user_stats SET ranked_score = 680000, pp = 750.0, accuracy = 100.0 WHERE user_id = ?1 AND mode = 0",
    )
    .bind(user.id)
    .execute(&raw_pool)
    .await
    .unwrap();

    let rival_insert = sqlx::query(
        "INSERT INTO scores (
            user_id, beatmap_md5, mode, score, max_combo,
            count_300, count_100, count_50, count_miss, count_katu, count_geki,
            perfect, mods, grade, accuracy, pp, status, verification_status
         ) VALUES (?1, '66666666666666666666666666666666', 0, 999999, 500, 400, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 999.0, 2, 'unverified')",
    )
    .bind(rival.id)
    .execute(&raw_pool)
    .await
    .unwrap();
    let rival_legacy_id = rival_insert.last_insert_rowid();

    sqlx::query(
        "UPDATE user_stats SET ranked_score = 999999, pp = 999.0, accuracy = 100.0, playcount = 1, total_score = 999999 WHERE user_id = ?1 AND mode = 0",
    )
    .bind(rival.id)
    .execute(&raw_pool)
    .await
    .unwrap();

    env.db.recalculate_all_ranking_stats().await.unwrap();

    let profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, user.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let recent = profile["recent_scores"].as_array().unwrap();
    assert_eq!(
        recent.len(),
        5,
        "profile history must retain every submitted and legacy score"
    );
    for (status, eligible) in [
        ("unverified", false),
        ("cursor_simulated", false),
        ("structural_only", false),
        ("simulated_verified", true),
    ] {
        let row = recent
            .iter()
            .find(|row| row["verification_status"] == status)
            .unwrap_or_else(|| panic!("missing {status} in profile history"));
        assert_eq!(
            row["ranking_eligible"], eligible,
            "wrong eligibility for {status}"
        );
        assert!(
            row["verification_status"].is_string(),
            "every historical row must label its verification status"
        );
    }
    let direct_legacy_row = recent
        .iter()
        .find(|row| row["id"] == direct_legacy_id)
        .expect("direct legacy status=2 score must stay visible in recent_scores");
    assert_eq!(direct_legacy_row["verification_status"], "unverified");
    assert_eq!(direct_legacy_row["ranking_eligible"], false);
    assert_eq!(direct_legacy_row["score"], 600_000);
    assert!((direct_legacy_row["pp"].as_f64().unwrap() - 750.0).abs() < 1e-6);

    let top = profile["top_scores"].as_array().unwrap();
    assert_eq!(top.len(), 1, "top scores must contain only eligible plays");
    assert_eq!(top[0]["id"], score_ids[3]);
    assert_eq!(top[0]["verification_status"], "simulated_verified");
    assert_eq!(top[0]["ranking_eligible"], true);
    assert_eq!(profile["stats"]["ranked_score"], 80_000);
    assert!((profile["stats"]["pp"].as_f64().unwrap() - 42.5).abs() < 1e-6);
    assert!(
        (profile["stats"]["accuracy"].as_f64().unwrap() - 98.5).abs() < 1e-6,
        "accuracy must be computed strictly from eligible scores"
    );
    assert_eq!(profile["stats"]["total_score"], 730_000);
    assert_eq!(profile["stats"]["playcount"], 3);
    assert_eq!(
        profile["global_rank"], 1,
        "eligible 42.5pp player must rank #1 ahead of legacy unverified-only accounts"
    );
    assert_eq!(profile["ranking_eligible"], true);
    assert!(profile["user"].get("email").is_none());

    let user_rx_profile: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, user.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(user_rx_profile["rx"], true);
    assert_eq!(user_rx_profile["global_rank"], 1);
    assert_eq!(user_rx_profile["ranking_eligible"], true);
    assert_eq!(user_rx_profile["stats"]["total_score"], 200_000);
    assert_eq!(user_rx_profile["stats"]["playcount"], 1);
    assert_eq!(user_rx_profile["stats"]["ranked_score"], 200_000);
    assert!((user_rx_profile["stats"]["pp"].as_f64().unwrap() - 250.0).abs() < 1e-6);

    let rival_profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, rival.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rival_profile["recent_scores"].as_array().unwrap().len(), 1);
    assert_eq!(
        rival_profile["recent_scores"][0]["verification_status"],
        "unverified"
    );
    assert_eq!(rival_profile["recent_scores"][0]["ranking_eligible"], false);
    assert!(
        (rival_profile["recent_scores"][0]["pp"].as_f64().unwrap() - 999.0).abs() < 1e-6,
        "historical 999pp unverified score must remain visible in recent_scores"
    );
    assert!(rival_profile["top_scores"].as_array().unwrap().is_empty());
    assert!((rival_profile["stats"]["pp"].as_f64().unwrap() - 0.0).abs() < 1e-6);
    assert_eq!(rival_profile["stats"]["ranked_score"], 0);
    assert!(
        rival_profile["global_rank"].is_null(),
        "user with no ranking-eligible scores must have null global_rank (got {})",
        rival_profile["global_rank"]
    );
    assert_eq!(rival_profile["ranking_eligible"], false);

    let public_recent: Value = client
        .get(format!("{}/api/scores/recent?limit=20", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let public_recent = public_recent.as_array().unwrap();
    assert_eq!(public_recent.len(), 1, "homepage recent must stay filtered");
    assert_eq!(public_recent[0]["id"], score_ids[3]);
    assert_eq!(public_recent[0]["ranking_eligible"], true);
    assert!(public_recent[0].get("email").is_none());

    let leaderboard: Value = client
        .get(format!("{}/api/leaderboard?mode=0&limit=10", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let lb_rows = leaderboard.as_array().unwrap();
    let row = lb_rows
        .iter()
        .find(|row| row["user_id"] == user.id)
        .expect("player must appear on the leaderboard");
    assert_eq!(row["rank"], 1);
    assert_eq!(row["ranking_eligible"], true);
    assert_eq!(row["ranked_score"], 80_000);
    assert!((row["pp"].as_f64().unwrap() - 42.5).abs() < 1e-6);
    assert!((row["accuracy"].as_f64().unwrap() - 98.5).abs() < 1e-6);
    assert!(
        !lb_rows.iter().any(|row| row["user_id"] == rival.id),
        "unranked legacy-only player must not appear on competitive leaderboard"
    );

    // Confirm raw SQLite score history was neither deleted nor reclassified.
    let (raw_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM scores WHERE user_id = ?1")
        .bind(user.id)
        .fetch_one(&raw_pool)
        .await
        .unwrap();
    assert_eq!(raw_count, 5);

    for (legacy_id, expected_pp) in [(direct_legacy_id, 750.0), (rival_legacy_id, 999.0)] {
        let (status, ver_status, pp): (i64, String, f64) =
            sqlx::query_as("SELECT status, verification_status, pp FROM scores WHERE id = ?1")
                .bind(legacy_id)
                .fetch_one(&raw_pool)
                .await
                .unwrap();
        assert_eq!(status, 2);
        assert_eq!(ver_status, "unverified");
        assert!((pp - expected_pp).abs() < 1e-6);
    }

    raw_pool.close().await;
}

#[tokio::test]
async fn e2e_rx_high_score_submit_and_isolated_leaderboard() {
    check_rx_map(2).await;
}

#[tokio::test]
async fn qualified_and_loved_do_not_award_rx_rank() {
    for status in [4, 5] {
        check_rx_map(status).await;
    }
}

async fn check_rx_map(status: i64) {
    use std::fmt::Write as _;

    let env = spawn_test_server("rx_leaderboard").await;
    let client = reqwest::Client::new();

    // Seed user and compute legacy MD5 password matching osu!stable submission format.
    let player = env
        .db
        .create_user("RelaxAce", "rxace@example.com", "pw123456", "TH", false)
        .await
        .unwrap();
    let pass_md5 = md5_hex(b"pw123456");

    // Seed a 70-circle beatmap so ScoreV1 combo scaling cleanly exceeds 100,000 score.
    let mut osu_text = String::from(
        "osu file format v14\n\n\
         [General]\nMode: 0\n\n\
         [Metadata]\nTitle:RX Marathon\nArtist:RustMambo\nCreator:Tester\nVersion:Insane\n\n\
         [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
         [TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
         [HitObjects]\n",
    );
    let mut frames = String::from("0|256|192|0,-100|256|192|0,");
    let mut prev_t = -100i64;
    for i in 0..70i64 {
        let x = 100 + (i % 5) * 75;
        let y = 100 + ((i / 5) % 4) * 65;
        let t = 1000 + i * 250;
        let _ = writeln!(osu_text, "{x},{y},{t},1,0,0:0:0:0:");
        let dt = t - prev_t;
        let _ = write!(frames, "{dt}|{x}|{y}|0,");
        prev_t = t;
    }
    frames.push_str("-12345|0|0|9999");

    let beatmap_md5 = md5_hex(osu_text.as_bytes());
    let path = env.base_dir.join("data/beatmaps").join("900128.osu");
    std::fs::write(&path, &osu_text).unwrap();

    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 900_128,
            set_id: 900_100,
            md5: beatmap_md5.clone(),
            title: "RX Marathon".to_string(),
            artist: "RustMambo".to_string(),
            version: "Insane".to_string(),
            creator: "Tester".to_string(),
            mode: 0,
            status,
            stars: 3.4,
            bpm: 120.0,
            max_combo: 70,
        })
        .await
        .unwrap();

    // 1. Realistic osu!standard (RX) submission (70 * 300 = 21_000, no combo multiplier) must succeed and award Relax PP.
    let rx_lzma = compress_lzma(&frames);
    let (rx_ct, rx_body) = build_score_multipart(
        &beatmap_md5,
        "RelaxAce",
        &pass_md5,
        "20250101",
        70,
        0,
        0,
        14,
        0,
        0,
        21_000,
        70,
        "X",
        128,
        Some(&rx_lzma),
    );
    let rx_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", rx_ct)
        .body(rx_body)
        .send()
        .await
        .unwrap();
    assert_eq!(rx_res.status(), reqwest::StatusCode::OK);
    let submit_text = rx_res.text().await.unwrap();

    // Actual stable query names: h is a package checksum, ha is the player hash.
    let stable_url = format!(
        "{}/web/osu-osz2-getscores.php?c={beatmap_md5}&m=0&us=RelaxAce&ha={pass_md5}&h=package&v=1",
        env.base_url
    );
    let board = client
        .get(format!("{stable_url}&mods=128"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let lines: Vec<_> = board.lines().collect();
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[0], format!("{status}|false|900128|900100|1|0|"));
    assert_eq!(lines[4], lines[5]);
    let fields: Vec<_> = lines[4].split('|').collect();
    assert_eq!(fields.len(), 16);
    assert_eq!(
        (fields[1], fields[2], fields[11], fields[13], fields[15]),
        ("RelaxAce", "21000", "128", "1", "1")
    );

    // 2. RX profile & RX leaderboard show RelaxAce #1 with real PP; Vanilla stays empty/unranked.
    let rx_profile: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, player.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rx_profile["rx"], true);
    if matches!(status, 4 | 5) {
        assert!(submit_text.contains("rankAfter:0"), "{submit_text}");
        assert!(rx_profile["global_rank"].is_null());
        assert_eq!(rx_profile["stats"]["ranked_score"], 0);
        assert_eq!(rx_profile["stats"]["total_score"], 21_000);
        assert_eq!(rx_profile["recent_scores"][0]["ranking_eligible"], false);
        assert!(env
            .db
            .get_leaderboard_rx(10, None)
            .await
            .unwrap()
            .is_empty());
        return;
    }
    assert!(submit_text.contains("rankAfter:1"), "{submit_text}");
    assert_eq!(rx_profile["global_rank"], 1);
    assert_eq!(rx_profile["ranking_eligible"], true);
    assert_eq!(rx_profile["stats"]["ranked_score"], 21_000);
    assert_eq!(rx_profile["stats"]["total_score"], 21_000);
    assert_eq!(rx_profile["stats"]["playcount"], 1);
    assert!(rx_profile["stats"]["pp"].as_f64().unwrap() > 1.0);
    assert_eq!(rx_profile["top_scores"].as_array().unwrap().len(), 1);
    assert_eq!(
        rx_profile["top_scores"][0]["verification_status"],
        "cursor_simulated"
    );

    let vanilla_profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, player.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vanilla_profile["rx"], false);
    assert!(vanilla_profile["global_rank"].is_null());
    assert_eq!(vanilla_profile["ranking_eligible"], false);
    assert_eq!(vanilla_profile["stats"]["ranked_score"], 0);
    assert_eq!(vanilla_profile["stats"]["total_score"], 0);
    assert_eq!(vanilla_profile["stats"]["playcount"], 0);
    assert!((vanilla_profile["stats"]["pp"].as_f64().unwrap() - 0.0).abs() < 1e-6);
    assert!(vanilla_profile["top_scores"].as_array().unwrap().is_empty());

    let rx_lb: Value = client
        .get(format!(
            "{}/api/leaderboard?mode=0&rx=1&limit=10",
            env.base_url
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rx_lb_rows = rx_lb.as_array().unwrap();
    assert_eq!(rx_lb_rows.len(), 1);
    assert_eq!(rx_lb_rows[0]["user_id"], player.id);
    assert_eq!(rx_lb_rows[0]["rank"], 1);
    assert_eq!(rx_lb_rows[0]["ranking_eligible"], true);

    let vanilla_lb: Value = client
        .get(format!("{}/api/leaderboard?mode=0&limit=10", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(vanilla_lb.as_array().unwrap().is_empty());

    let rx_recent: Value = client
        .get(format!("{}/api/scores/recent?limit=5&rx=1", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rx_recent.as_array().unwrap().len(), 1);
    assert_eq!(rx_recent[0]["score"], 21_000);

    let vanilla_recent: Value = client
        .get(format!("{}/api/scores/recent?limit=5", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(vanilla_recent.as_array().unwrap().is_empty());

    // 3. Combo-inflated RX score above the real ScoreV1 Relax bound must be rejected 400.
    let (spoof_ct, spoof_body) = build_score_multipart(
        &beatmap_md5,
        "RelaxAce",
        &pass_md5,
        "20250101",
        70,
        0,
        0,
        14,
        0,
        0,
        120_000,
        70,
        "X",
        128,
        Some(&rx_lzma),
    );
    let spoof_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", spoof_ct)
        .body(spoof_body)
        .send()
        .await
        .unwrap();
    assert_eq!(spoof_res.status(), reqwest::StatusCode::BAD_REQUEST);

    // 4. RX submission without replay bytes records unverified history without inflating RX PP/ranked_score.
    let (noreplay_ct, noreplay_body) = build_score_multipart(
        &beatmap_md5,
        "RelaxAce",
        &pass_md5,
        "20250101",
        70,
        0,
        0,
        14,
        0,
        0,
        20_000,
        70,
        "X",
        128,
        None,
    );
    let noreplay_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", noreplay_ct)
        .body(noreplay_body)
        .send()
        .await
        .unwrap();
    assert_eq!(noreplay_res.status(), reqwest::StatusCode::OK);

    let after_noreplay: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, player.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_noreplay["stats"]["ranked_score"], 21_000);
    assert_eq!(after_noreplay["stats"]["total_score"], 41_000);
    assert_eq!(after_noreplay["stats"]["playcount"], 2);
    assert_eq!(
        after_noreplay["recent_scores"][0]["verification_status"],
        "unverified"
    );
    assert_eq!(
        after_noreplay["recent_scores"][0]["ranking_eligible"],
        false
    );

    let after = client
        .get(format!("{stable_url}&mods=128"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(after, board, "unverified history must not displace the PB");
}

#[tokio::test]
async fn stable_rx_switching_filters_and_off_page_personal_best() {
    let env = spawn_test_server("stable_rx").await;
    let md5 = seed_fixture_beatmap(&env, 910000, 910001).await;
    let player = env
        .db
        .create_user("Switcher", "switch@example.org", "testpass123", "TH", false)
        .await
        .unwrap();
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50)
        INSERT INTO users(username,safe_name,email,password_hash)
        SELECT 'Rival'||i,'rival'||i,i||'@example.org','!' FROM n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,status,verification_status)
        SELECT id,?,0,500,1,1,0,0,0,128,'X',100,2,'cursor_simulated' FROM users WHERE username LIKE 'Rival%' ORDER BY id")
        .bind(&md5).execute(&pool).await.unwrap();
    for (score, mods, tier) in [
        (400, 136, "cursor_simulated"),
        (100, 0, "simulated_verified"),
        (900, 128, "unverified"),
        (1000, 128 + 8192, "cursor_simulated"),
    ] {
        sqlx::query("INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,status,verification_status)
           VALUES(?,?,0,?,1,1,0,0,0,?,'X',100,2,?)")
        .bind(player.id).bind(&md5).bind(score).bind(mods).bind(tier).execute(&pool).await.unwrap();
    }
    pool.close().await;
    let hash = md5_hex(b"testpass123");
    let base = format!("{}/web/osu-osz2-getscores.php?c={md5}", env.base_url);
    let auth = format!("us=Switcher&ha={hash}&h=package");
    let client = reqwest::Client::new();
    let fetch = |params: &str| client.get(format!("{base}&{params}")).send();
    for (params, expected, count, rank) in [
        ("m=0&v=1&mods=0", 100, 1, 1),
        ("m=0&v=1&mods=136", 400, 50, 51),
        ("m=0&v=2&mods=136", 400, 1, 1),
        ("m=0", 100, 1, 1),
    ] {
        let response = fetch(&format!("{params}&{auth}"))
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        let lines: Vec<_> = response.lines().collect();
        assert_eq!(lines.len(), 5 + count);
        assert_eq!(lines[0].split('|').nth(4).unwrap(), count.to_string());
        let pb: Vec<_> = lines[4].split('|').collect();
        assert_eq!(pb[1], "Switcher");
        assert_eq!(pb[2], expected.to_string());
        assert_eq!(pb[13], rank.to_string());
        if count == 50 {
            for (i, line) in lines[5..].iter().enumerate() {
                let fields: Vec<_> = line.split('|').collect();
                assert_eq!(fields[1], format!("Rival{}", i + 1));
                assert_eq!(fields[11], "128");
                assert_eq!(fields[13], (i + 1).to_string());
            }
        } else {
            assert_eq!(lines[4], lines[5]);
        }
    }
    for (params, count) in [("m=1&mods=128", 0), ("m=0&mods=128&v=2", 50)] {
        let response = fetch(&format!("{params}&{auth}"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let lines: Vec<_> = response.lines().collect();
        assert_eq!(lines.len(), 5 + count);
        assert!(lines[4].is_empty());
    }
    assert_eq!(
        fetch("m=0&us=Switcher&ha=bad&mods=128")
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn bancho_stats_switch_between_vanilla_and_rx() {
    let env = spawn_test_server("bancho_rx_switch").await;
    let client = reqwest::Client::new();

    let reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "RxSwitchQA",
            "email": "rxswitch@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 201);
    let user_id = reg.json::<serde_json::Value>().await.unwrap()["user"]["id"]
        .as_i64()
        .unwrap() as i32;

    let map_md5 = seed_fixture_beatmap(&env, 910_001, 910_000).await;
    let map_md5_2 = seed_fixture_beatmap(&env, 910_002, 910_000).await;
    let pass_md5 = md5_hex(b"password123");

    let bancho_login_res = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "RxSwitchQA\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bancho_login_res.status(), 200);
    let cho_token = bancho_login_res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();

    let change_action_packet = |mods: u32, mode: u8| {
        let mut p = Vec::new();
        p.push(0u8); // idle
        p.push(0u8); // empty info_text
        p.push(0u8); // empty beatmap_md5
        p.extend_from_slice(&mods.to_le_bytes());
        p.push(mode);
        p.extend_from_slice(&0i32.to_le_bytes());
        let mut frame = Vec::new();
        frame.extend_from_slice(&0u16.to_le_bytes()); // ClientPacketId::ChangeAction = 0
        frame.push(0);
        frame.extend_from_slice(&(p.len() as u32).to_le_bytes());
        frame.extend_from_slice(&p);
        frame
    };

    let parse_my_user_stats = |bytes: &[u8]| -> Option<(i32, i32, u16)> {
        let mut offset = 0usize;
        let mut found = None;
        while offset + 7 <= bytes.len() {
            let pid = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let len = u32::from_le_bytes([
                bytes[offset + 3],
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
            ]) as usize;
            let payload = &bytes[offset + 7..offset + 7 + len];
            if pid == 11 && payload.len() >= 22 {
                let uid = i32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                if uid == user_id {
                    let playcount = i32::from_le_bytes([
                        payload[payload.len() - 18],
                        payload[payload.len() - 17],
                        payload[payload.len() - 16],
                        payload[payload.len() - 15],
                    ]);
                    let rank = i32::from_le_bytes([
                        payload[payload.len() - 6],
                        payload[payload.len() - 5],
                        payload[payload.len() - 4],
                        payload[payload.len() - 3],
                    ]);
                    let pp = u16::from_le_bytes([
                        payload[payload.len() - 2],
                        payload[payload.len() - 1],
                    ]);
                    found = Some((playcount, rank, pp));
                }
            }
            offset += 7 + len;
        }
        found
    };

    let send_cho = |body: Vec<u8>| {
        let client = client.clone();
        let url = format!("{}/", env.base_url);
        let tok = cho_token.clone();
        async move {
            client
                .post(url)
                .header("user-agent", "osu!")
                .header("osu-token", tok)
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec()
        }
    };

    // 1. Submit a Vanilla play so Vanilla PP > 0 while RX has no plays yet.
    let vanilla_lzma = compress_lzma(fixture_valid_frames());
    let (ct, body) = build_score_multipart(
        &map_md5,
        "RxSwitchQA",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        12_000,
        10,
        "X",
        0,
        Some(&vanilla_lzma),
    );
    let sub_v = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct)
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(sub_v.status(), 200);
    let poll_v = send_cho(vec![]).await;
    let (pc_v, rank_v, pp_v) = parse_my_user_stats(&poll_v).expect("vanilla stats push");
    assert_eq!(pc_v, 1);
    assert_eq!(rank_v, 1);
    assert!(pp_v > 0);

    // 2. Toggle Relax ON with 0 RX plays: must zero out stale Vanilla stats.
    let switch_rx_empty = send_cho(change_action_packet(128, 0)).await;
    let (pc_rx0, rank_rx0, pp_rx0) =
        parse_my_user_stats(&switch_rx_empty).expect("rx empty stats on toggle");
    assert_eq!((pc_rx0, rank_rx0, pp_rx0), (0, 0, 0));

    // 3. Submit an RX score while session has Relax ON: live session receives RX stats push.
    let rx_lzma = compress_lzma(fixture_valid_frames());
    let (ct_rx, body_rx) = build_score_multipart(
        &map_md5,
        "RxSwitchQA",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        14_000,
        10,
        "X",
        128,
        Some(&rx_lzma),
    );
    let sub_rx = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct_rx)
        .body(body_rx)
        .send()
        .await
        .unwrap();
    assert_eq!(sub_rx.status(), 200);
    let poll_rx = send_cho(vec![]).await;
    let (pc_rx1, rank_rx1, pp_rx1) = parse_my_user_stats(&poll_rx).expect("rx stats push");
    assert_eq!(pc_rx1, 1);
    assert_eq!(rank_rx1, 1);
    assert!(pp_rx1 > 0);

    // 4. Toggle Relax OFF: restores Vanilla stats; submitting another RX score while Vanilla is active
    // must NOT overwrite the Vanilla session.
    let back_to_v = send_cho(change_action_packet(0, 0)).await;
    assert_eq!(parse_my_user_stats(&back_to_v), Some((pc_v, rank_v, pp_v)));
    let (ct_rx2, body_rx2) = build_score_multipart(
        &map_md5_2,
        "RxSwitchQA",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        14_500,
        10,
        "X",
        128,
        Some(&rx_lzma),
    );
    let sub_rx2 = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct_rx2)
        .body(body_rx2)
        .send()
        .await
        .unwrap();
    assert_eq!(sub_rx2.status(), 200);
    let poll_after_mismatch = send_cho(vec![]).await;
    assert_eq!(parse_my_user_stats(&poll_after_mismatch), None);

    // Toggling Relax back ON shows playcount=2 for RX.
    let rx_again = send_cho(change_action_packet(128, 0)).await;
    let (pc_rx2, rank_rx2, pp_rx2) = parse_my_user_stats(&rx_again).expect("rx stats restored");
    assert_eq!((pc_rx2, rank_rx2), (2, 1));
    assert!(pp_rx2 > 0);
}

#[tokio::test]
async fn e2e_mania_4k_simulated_verified_leaderboard() {
    let env = spawn_test_server("mania_4k_sim").await;
    let client = reqwest::Client::new();

    // Register player
    let reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "ManiaQA",
            "email": "maniaqa@example.com",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 201);
    let pass_md5 = md5_hex(b"password123");

    // Seed a ranked 4K osu!mania beatmap
    let osu_content = "osu file format v14\n\
        [General]\nMode: 3\n\
        [Metadata]\nTitle: Mania E2E\nArtist: QA\nCreator: QA\nVersion: 4K\n\
        [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 5\n\
        [HitObjects]\n\
        64,192,1000,1,0,0:0:0:0:\n\
        192,192,1500,1,0,0:0:0:0:\n\
        320,192,2000,1,0,0:0:0:0:\n\
        448,192,2500,1,0,0:0:0:0:\n";
    let map_md5 = md5_hex(osu_content.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/990001.osu"),
        osu_content.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 990001,
            set_id: 990001,
            md5: map_md5.clone(),
            artist: "QA".to_string(),
            title: "Mania E2E".to_string(),
            version: "4K".to_string(),
            creator: "QA".to_string(),
            mode: 3,
            status: 2, // Ranked
            stars: 2.0,
            max_combo: 4,
            bpm: 120.0,
        })
        .await
        .unwrap();

    // Build valid 4K replay frames (bitmask in x: col0=1, col1=2, col2=4, col3=8)
    let replay_text = "900|0|0|0,100|1|0|0,100|0|0|0,400|2|0|0,100|0|0|0,400|4|0|0,100|0|0|0,400|8|0|0,100|0|0|0,-12345|0|0|0";
    let replay_lzma = compress_lzma(replay_text);

    // Submit with mode = 3 explicitly
    let payload = format!("{map_md5}:ManiaQA:chk:2:0:0:2:0:0:950000:4:True:X:0:True:3:20250101");
    let key = {
        let mut k = [0u8; 32];
        let s = "osu!-scoreburgr---------20250101";
        k.copy_from_slice(&s.as_bytes()[..32]);
        k
    };
    let iv = [7u8; 32];
    let cipher = rijndael256::encrypt_cbc_pkcs7(payload.as_bytes(), &key, &iv);
    let score_b64 = BASE64.encode(&cipher);
    let iv_b64 = BASE64.encode(iv);
    let boundary = "----mania-e2e-boundary";
    let mut raw = Vec::new();
    for (name, val) in [
        ("score", score_b64.as_str()),
        ("iv", iv_b64.as_str()),
        ("osuver", "20250101"),
        ("pass", pass_md5.as_str()),
        ("bmk", map_md5.as_str()),
    ] {
        raw.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n"
            )
            .as_bytes(),
        );
    }
    raw.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"score\"; filename=\"replay\"\r\nContent-Type: application/octet-stream\r\n\r\n")
            .as_bytes(),
    );
    raw.extend_from_slice(&replay_lzma);
    raw.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let sub = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(raw)
        .send()
        .await
        .unwrap();
    assert_eq!(sub.status(), 200);
    let sub_text = sub.text().await.unwrap();
    assert!(
        !sub_text.contains("error: no"),
        "mania submission rejected: {sub_text}"
    );

    // Check DB verification_status == simulated_verified and mode 3 leaderboard lists ManiaQA
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    let (v_status,): (String,) =
        sqlx::query_as("SELECT verification_status FROM scores WHERE mode = 3 LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(v_status, "simulated_verified");

    let lb: serde_json::Value = client
        .get(format!("{}/api/leaderboard?mode=3", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let arr = lb.as_array().expect("leaderboard array");
    assert!(
        arr.iter().any(|p| p["username"] == "ManiaQA"),
        "ManiaQA missing from mode=3 leaderboard: {lb}"
    );
    // Confirm atomic replay write left zero .tmp files behind.
    let replay_entries: Vec<String> = std::fs::read_dir(env.base_dir.join("data/replays"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        replay_entries.iter().any(|f| f.ends_with(".osr")),
        "expected saved .osr replay, got {replay_entries:?}"
    );
    assert!(
        replay_entries.iter().all(|f| !f.contains(".tmp.")),
        "leftover temp replay file found: {replay_entries:?}"
    );
}

#[tokio::test]
async fn submit_score_allows_over_2mb_and_rejects_over_10mb() {
    let env = spawn_test_server("submit_limits").await;
    let client = reqwest::Client::new();
    let boundary = "----limit-test-boundary";

    let build_body = |replay_len: usize| {
        let mut raw = Vec::with_capacity(replay_len + 256);
        raw.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"score\"; filename=\"replay.osr\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        raw.resize(raw.len() + replay_len, 0u8);
        raw.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        raw
    };

    // 2.5 MiB passes the route body limit (not 413 from Axum's 2 MiB default).
    let res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(build_body(2_500_000))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 400);

    // >10 MiB replay field is rejected with 413 Payload Too Large.
    let res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(build_body(10 * 1024 * 1024 + 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 413);
}

#[tokio::test]
async fn e2e_taiko_and_catch_simulated_verified_leaderboards() {
    let env = spawn_test_server("taiko_catch_sim").await;
    let client = reqwest::Client::new();

    let reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "TaikoCatchQA",
            "email": "taikocatch@example.com",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 201);
    let pass_md5 = md5_hex(b"password123");

    // Helper to build encrypted multipart submission for any mode.
    let submit_mode = |map_md5: &str,
                       mode: u8,
                       c300: i64,
                       c100: i64,
                       max_combo: i64,
                       replay_lzma: &[u8]| {
        let payload = format!(
            "{map_md5}:TaikoCatchQA:chk:{c300}:{c100}:0:0:0:0:250000:{max_combo}:True:X:0:True:{mode}:20250101"
        );
        let mut key = [0u8; 32];
        key.copy_from_slice(&"osu!-scoreburgr---------20250101".as_bytes()[..32]);
        let iv = [9u8; 32];
        let cipher = rijndael256::encrypt_cbc_pkcs7(payload.as_bytes(), &key, &iv);
        let score_b64 = BASE64.encode(&cipher);
        let iv_b64 = BASE64.encode(iv);
        let boundary = "----tc-e2e-boundary";
        let mut raw = Vec::new();
        for (name, val) in [
            ("score", score_b64.as_str()),
            ("iv", iv_b64.as_str()),
            ("osuver", "20250101"),
            ("pass", pass_md5.as_str()),
            ("bmk", map_md5),
        ] {
            raw.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n"
                )
                .as_bytes(),
            );
        }
        raw.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"score\"; filename=\"replay\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        raw.extend_from_slice(replay_lzma);
        raw.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        (format!("multipart/form-data; boundary={boundary}"), raw)
    };

    // 1. Seed a ranked native Taiko (mode=1) beatmap (8 alternating Don/Kat hits).
    let taiko_osu = "osu file format v14\n\
        [General]\nMode: 1\n\
        [Metadata]\nTitle: Taiko E2E\nArtist: QA\nCreator: QA\nVersion: Oni\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:6\nApproachRate:5\nSliderMultiplier:1.4\nSliderTickRate:1\n\
        [TimingPoints]\n0,500,4,1,0,100,1,0\n\
        [HitObjects]\n\
        256,192,1000,1,0,0:0:0:0:\n\
        256,192,1250,1,2,0:0:0:0:\n\
        256,192,1500,1,0,0:0:0:0:\n\
        256,192,1750,1,8,0:0:0:0:\n\
        256,192,2000,1,0,0:0:0:0:\n\
        256,192,2250,1,2,0:0:0:0:\n\
        256,192,2500,1,0,0:0:0:0:\n\
        256,192,2750,1,8,0:0:0:0:\n";
    let taiko_md5 = md5_hex(taiko_osu.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/990101.osu"),
        taiko_osu.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 990101,
            set_id: 990100,
            md5: taiko_md5.clone(),
            artist: "QA".to_string(),
            title: "Taiko E2E".to_string(),
            version: "Oni".to_string(),
            creator: "QA".to_string(),
            mode: 1,
            status: 2,
            stars: 2.5,
            max_combo: 8,
            bpm: 120.0,
        })
        .await
        .unwrap();

    let taiko_replay = compress_lzma(
        "0|0|0|0,1000|0|0|1,50|0|0|0,200|0|0|2,50|0|0|0,200|0|0|4,50|0|0|0,200|0|0|8,50|0|0|0,200|0|0|1,50|0|0|0,200|0|0|2,50|0|0|0,200|0|0|4,50|0|0|0,200|0|0|8,50|0|0|0,-12345|0|0|0",
    );
    let (ct1, body1) = submit_mode(&taiko_md5, 1, 8, 0, 8, &taiko_replay);
    let res1 = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct1)
        .body(body1)
        .send()
        .await
        .unwrap();
    assert_eq!(res1.status(), 200);
    let text1 = res1.text().await.unwrap();
    assert!(
        !text1.contains("error: no"),
        "taiko submit rejected: {text1}"
    );

    // 2. Seed a ranked native Catch (mode=2) beatmap (8 fruits spaced across playfield).
    let catch_osu = "osu file format v14\n\
        [General]\nMode: 2\n\
        [Metadata]\nTitle: Catch E2E\nArtist: QA\nCreator: QA\nVersion: Rain\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\
        [TimingPoints]\n0,500,4,1,0,100,1,0\n\
        [HitObjects]\n\
        80,192,1000,1,0,0:0:0:0:\n\
        420,192,1400,1,0,0:0:0:0:\n\
        100,192,1800,1,0,0:0:0:0:\n\
        400,192,2200,1,0,0:0:0:0:\n\
        120,192,2600,1,0,0:0:0:0:\n\
        380,192,3000,1,0,0:0:0:0:\n\
        140,192,3400,1,0,0:0:0:0:\n\
        360,192,3800,1,0,0:0:0:0:\n";
    let catch_md5 = md5_hex(catch_osu.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/990202.osu"),
        catch_osu.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 990202,
            set_id: 990200,
            md5: catch_md5.clone(),
            artist: "QA".to_string(),
            title: "Catch E2E".to_string(),
            version: "Rain".to_string(),
            creator: "QA".to_string(),
            mode: 2,
            status: 2,
            stars: 2.5,
            max_combo: 8,
            bpm: 120.0,
        })
        .await
        .unwrap();

    let catch_replay = compress_lzma(
        "0|256|0|0,1000|80|0|0,400|420|0|1,400|100|0|1,400|400|0|1,400|120|0|1,400|380|0|1,400|140|0|1,400|360|0|1,-12345|0|0|0",
    );
    let (ct2, body2) = submit_mode(&catch_md5, 2, 8, 0, 8, &catch_replay);
    let res2 = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct2)
        .body(body2)
        .send()
        .await
        .unwrap();
    assert_eq!(res2.status(), 200);
    let text2 = res2.text().await.unwrap();
    assert!(
        !text2.contains("error: no"),
        "catch submit rejected: {text2}"
    );

    // Verify DB verification_status == simulated_verified, pp > 0.0, and both leaderboards list TaikoCatchQA.
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    for mode in [1_i64, 2_i64] {
        let (v_status, pp): (String, f64) =
            sqlx::query_as("SELECT verification_status, pp FROM scores WHERE mode = ?1 LIMIT 1")
                .bind(mode)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(v_status, "simulated_verified", "mode={mode}");
        assert!(pp > 0.0, "mode={mode} expected pp > 0, got {pp}");

        let lb: Value = client
            .get(format!("{}/api/leaderboard?mode={mode}", env.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = lb.as_array().expect("leaderboard array");
        assert!(
            arr.iter().any(|p| p["username"] == "TaikoCatchQA"),
            "TaikoCatchQA missing from mode={mode} leaderboard: {lb}"
        );
    }
}

#[tokio::test]
async fn e2e_admin_reverify_legacy_scores() {
    let env = spawn_test_server("admin_reverify_legacy").await;
    let client = reqwest::Client::new();

    // First registered user becomes Owner; second is a regular Player.
    let owner_reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "OwnerQA",
            "email": "ownerqa@example.com",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(owner_reg.status(), 201);
    let owner_token = owner_reg.json::<Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let player_reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "PlayerQA",
            "email": "playerqa@example.com",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(player_reg.status(), 201);
    let player_json: Value = player_reg.json().await.unwrap();
    let player_token = player_json["token"].as_str().unwrap().to_string();
    let player_id = player_json["user"]["id"].as_i64().unwrap();

    // Auth and validation checks.
    assert_eq!(
        client
            .post(format!("{}/api/admin/scores/reverify", env.base_url))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .post(format!("{}/api/admin/scores/reverify", env.base_url))
            .bearer_auth(&player_token)
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(format!("{}/api/admin/scores/reverify", env.base_url))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({ "mode": 0 }))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::BAD_REQUEST
    );

    // Seed beatmaps on disk & DB.
    let taiko_osu = "osu file format v14\n\
        [General]\nMode: 1\n\
        [Metadata]\nTitle: Legacy Taiko\nArtist: QA\nCreator: QA\nVersion: Oni\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:6\nApproachRate:5\nSliderMultiplier:1.4\nSliderTickRate:1\n\
        [TimingPoints]\n0,500,4,1,0,100,1,0\n\
        [HitObjects]\n\
        256,192,1000,1,0,0:0:0:0:\n\
        256,192,1250,1,2,0:0:0:0:\n\
        256,192,1500,1,0,0:0:0:0:\n\
        256,192,1750,1,8,0:0:0:0:\n\
        256,192,2000,1,0,0:0:0:0:\n\
        256,192,2250,1,2,0:0:0:0:\n\
        256,192,2500,1,0,0:0:0:0:\n\
        256,192,2750,1,8,0:0:0:0:\n";
    let taiko_md5 = md5_hex(taiko_osu.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/991101.osu"),
        taiko_osu.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 991101,
            set_id: 991100,
            md5: taiko_md5.clone(),
            artist: "QA".to_string(),
            title: "Legacy Taiko".to_string(),
            version: "Oni".to_string(),
            creator: "QA".to_string(),
            mode: 1,
            status: 2,
            stars: 2.5,
            max_combo: 8,
            bpm: 120.0,
        })
        .await
        .unwrap();

    let catch_osu = "osu file format v14\n\
        [General]\nMode: 2\n\
        [Metadata]\nTitle: Legacy Catch\nArtist: QA\nCreator: QA\nVersion: Rain\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\
        [TimingPoints]\n0,500,4,1,0,100,1,0\n\
        [HitObjects]\n\
        80,192,1000,1,0,0:0:0:0:\n\
        420,192,1400,1,0,0:0:0:0:\n\
        100,192,1800,1,0,0:0:0:0:\n\
        400,192,2200,1,0,0:0:0:0:\n\
        120,192,2600,1,0,0:0:0:0:\n\
        380,192,3000,1,0,0:0:0:0:\n\
        140,192,3400,1,0,0:0:0:0:\n\
        360,192,3800,1,0,0:0:0:0:\n";
    let catch_md5 = md5_hex(catch_osu.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/991202.osu"),
        catch_osu.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 991202,
            set_id: 991200,
            md5: catch_md5.clone(),
            artist: "QA".to_string(),
            title: "Legacy Catch".to_string(),
            version: "Rain".to_string(),
            creator: "QA".to_string(),
            mode: 2,
            status: 2,
            stars: 2.5,
            max_combo: 8,
            bpm: 120.0,
        })
        .await
        .unwrap();

    let convert_osu_md5 = seed_fixture_beatmap(&env, 991303, 991300).await;

    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();

    let insert_legacy_score = |md5: &str,
                               mode: i64,
                               replay_bytes: Option<&[u8]>,
                               score: i64,
                               status: i64| {
        let pool = pool.clone();
        let replays_dir = env.base_dir.join("data/replays");
        let md5 = md5.to_string();
        let replay_owned = replay_bytes.map(|b| b.to_vec());
        async move {
            let hash = replay_owned.as_deref().map(osu_aio_core::auth::sha256_hex);
            let id: i64 = sqlx::query_scalar(
                    "INSERT INTO scores (
                    beatmap_md5, user_id, score, max_combo,
                    count_300, count_100, count_50, count_geki, count_katu, count_miss,
                    perfect, mods, grade, accuracy, pp, status, mode, verification_status, replay_hash
                 ) VALUES (?1, ?2, ?3, 8, 8, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 0.0, ?4, ?5, 'structural_only', ?6)
                 RETURNING id",
                )
                .bind(md5)
                .bind(player_id)
                .bind(score)
                .bind(status)
                .bind(mode)
                .bind(hash)
                .fetch_one(&pool)
                .await
                .unwrap();
            if let Some(bytes) = replay_owned {
                std::fs::create_dir_all(&replays_dir).unwrap();
                std::fs::write(replays_dir.join(format!("{id}.osr")), bytes).unwrap();
            }
            id
        }
    };

    let valid_taiko_lzma = compress_lzma(
        "0|0|0|0,1000|0|0|1,50|0|0|0,200|0|0|2,50|0|0|0,200|0|0|4,50|0|0|0,200|0|0|8,50|0|0|0,200|0|0|1,50|0|0|0,200|0|0|2,50|0|0|0,200|0|0|4,50|0|0|0,200|0|0|8,50|0|0|0,-12345|0|0|0",
    );
    let spoofed_taiko_lzma = compress_lzma("0|0|0|0,1000|0|0|0,1000|0|0|0,-12345|0|0|0");
    let valid_catch_lzma = compress_lzma(
        "0|256|0|0,1000|80|0|0,400|420|0|1,400|100|0|1,400|400|0|1,400|120|0|1,400|380|0|1,400|140|0|1,400|360|0|1,-12345|0|0|0",
    );

    let id_taiko_ok = insert_legacy_score(&taiko_md5, 1, Some(&valid_taiko_lzma), 250_000, 2).await;
    let id_catch_ok = insert_legacy_score(&catch_md5, 2, Some(&valid_catch_lzma), 260_000, 2).await;
    let id_taiko_spoof =
        insert_legacy_score(&taiko_md5, 1, Some(&spoofed_taiko_lzma), 240_000, 1).await;
    let id_catch_missing = insert_legacy_score(&catch_md5, 2, None, 230_000, 1).await;
    let id_convert =
        insert_legacy_score(&convert_osu_md5, 1, Some(&valid_taiko_lzma), 220_000, 2).await;

    // Before re-verify, PlayerQA is absent from both mode leaderboards.
    for mode in [1_i64, 2_i64] {
        let lb: Value = client
            .get(format!("{}/api/leaderboard?mode={mode}", env.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            !lb.as_array()
                .unwrap()
                .iter()
                .any(|p| p["username"] == "PlayerQA"),
            "PlayerQA should not be ranked before re-verify (mode={mode})"
        );
    }

    // A different map revision with identical hit objects would still simulate.
    // Do not promote it, even when the replay itself is valid.
    let taiko_path = env.base_dir.join("data/beatmaps/991101.osu");
    std::fs::write(
        &taiko_path,
        taiko_osu.replace("Legacy Taiko", "Other Revision"),
    )
    .unwrap();
    let wrong = client
        .post(format!("{}/api/admin/scores/reverify", env.base_url))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({"mode": 1}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 200);
    let wrong: Value = wrong.json().await.unwrap();
    assert_eq!(wrong["scanned"], 2);
    assert_eq!(wrong["promoted"], 0, "{wrong}");
    assert_eq!(wrong["failed_simulation"], 2);
    let unchanged: (String, f64) =
        sqlx::query_as("SELECT verification_status, pp FROM scores WHERE id = ?1")
            .bind(id_taiko_ok)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(unchanged, ("structural_only".into(), 0.0));
    std::fs::write(taiko_path, taiko_osu).unwrap();

    // Run re-verify as Owner with an empty body.
    let res = client
        .post(format!("{}/api/admin/scores/reverify", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let summary: Value = res.json().await.unwrap();
    assert_eq!(summary["scanned"], 4, "summary={summary}");
    assert_eq!(summary["promoted"], 2, "summary={summary}");
    assert_eq!(summary["skipped_missing_files"], 1, "summary={summary}");
    assert_eq!(summary["failed_simulation"], 1, "summary={summary}");
    assert_eq!(summary["affected_maps"], 2, "summary={summary}");

    // Verify DB state after re-verify.
    for id in [id_taiko_ok, id_catch_ok] {
        let (v_status, pp, status): (String, f64, i64) =
            sqlx::query_as("SELECT verification_status, pp, status FROM scores WHERE id = ?1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(v_status, "simulated_verified", "score_id={id}");
        assert!(pp > 0.0, "score_id={id} expected pp > 0, got {pp}");
        assert_eq!(status, 2, "score_id={id}");
    }
    for id in [id_taiko_spoof, id_catch_missing, id_convert] {
        let (v_status, pp): (String, f64) =
            sqlx::query_as("SELECT verification_status, pp FROM scores WHERE id = ?1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(v_status, "structural_only", "score_id={id}");
        assert_eq!(pp, 0.0, "score_id={id}");
    }

    // After re-verify, PlayerQA appears on both leaderboards with pp > 0.
    for mode in [1_i64, 2_i64] {
        let lb: Value = client
            .get(format!("{}/api/leaderboard?mode={mode}", env.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let entry = lb
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["username"] == "PlayerQA")
            .expect("PlayerQA missing after re-verify");
        assert!(entry["pp"].as_f64().unwrap() > 0.0, "mode={mode}");
    }

    // Audit log recorded the run.
    let audit: Value = client
        .get(format!("{}/api/admin/audit", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entry = audit
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["action"] == "reverify_legacy_scores")
        .expect("missing reverify_legacy_scores audit row");
    assert!(
        entry["details"].as_str().unwrap().contains("promoted=2"),
        "unexpected audit details: {entry}"
    );

    // Second run is idempotent.
    let res2 = client
        .post(format!("{}/api/admin/scores/reverify", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap();
    assert_eq!(res2.status(), 200);
    let summary2: Value = res2.json().await.unwrap();
    assert_eq!(summary2["promoted"], 0, "summary2={summary2}");
    assert_eq!(summary2["affected_maps"], 0, "summary2={summary2}");
}

#[tokio::test]
async fn e2e_replay_data_multimode_fields() {
    let env = spawn_test_server("replay_data_multimode").await;
    let client = reqwest::Client::new();

    let reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "ViewerQA",
            "email": "viewerqa@example.com",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 201);
    let user_id = reg.json::<Value>().await.unwrap()["user"]["id"]
        .as_i64()
        .unwrap();

    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    let replays_dir = env.base_dir.join("data/replays");
    std::fs::create_dir_all(&replays_dir).unwrap();

    let insert_score = |md5: &str, mode: i64, mods: i64, replay_lzma: &[u8]| {
        let pool = pool.clone();
        let replays_dir = replays_dir.clone();
        let md5 = md5.to_string();
        let bytes = replay_lzma.to_vec();
        async move {
            let hash = osu_aio_core::auth::sha256_hex(&bytes);
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO scores (
                    beatmap_md5, user_id, score, max_combo,
                    count_300, count_100, count_50, count_geki, count_katu, count_miss,
                    perfect, mods, grade, accuracy, pp, status, mode, verification_status, replay_hash
                 ) VALUES (?1, ?2, 100000, 4, 4, 0, 0, 0, 0, 0, 1, ?3, 'X', 100.0, 10.0, 2, ?4, 'simulated_verified', ?5)
                 RETURNING id",
            )
            .bind(md5)
            .bind(user_id)
            .bind(mods)
            .bind(mode)
            .bind(hash)
            .fetch_one(&pool)
            .await
            .unwrap();
            std::fs::write(replays_dir.join(format!("{id}.osr")), bytes).unwrap();
            id
        }
    };

    // 1. Taiko (mode=1) with Don (0), Kat (2), and Big Kat (12).
    let taiko_osu = "osu file format v14\n\
        [General]\nMode: 1\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:6\nApproachRate:5\n\
        [HitObjects]\n\
        256,192,1000,1,0,0:0:0:0:\n\
        256,192,1250,1,2,0:0:0:0:\n\
        256,192,1500,1,12,0:0:0:0:\n";
    let taiko_md5 = md5_hex(taiko_osu.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/992101.osu"),
        taiko_osu.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 992101,
            set_id: 992100,
            md5: taiko_md5.clone(),
            artist: "QA".to_string(),
            title: "Taiko Viewer".to_string(),
            version: "Oni".to_string(),
            creator: "QA".to_string(),
            mode: 1,
            status: 2,
            stars: 2.0,
            max_combo: 3,
            bpm: 120.0,
        })
        .await
        .unwrap();
    let taiko_lzma =
        compress_lzma("0|0|0|0,1000|0|0|1,50|0|0|0,200|0|0|2,50|0|0|0,200|0|0|10,-12345|0|0|0");
    let taiko_id = insert_score(&taiko_md5, 1, 0, &taiko_lzma).await;

    let t_json: Value = client
        .get(format!("{}/api/replays/{taiko_id}/data", env.base_url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(t_json["score"]["mode"], 1);
    let t_sounds: Vec<i64> = t_json["beatmap"]["hit_objects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["hit_sound"].as_i64().unwrap())
        .collect();
    assert_eq!(t_sounds, vec![0, 2, 12]);

    // 2. Catch (mode=2) with CS=4.
    let catch_osu = "osu file format v14\n\
        [General]\nMode: 2\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\n\
        [HitObjects]\n\
        120,192,1000,1,0,0:0:0:0:\n\
        380,192,1400,1,0,0:0:0:0:\n";
    let catch_md5 = md5_hex(catch_osu.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/992202.osu"),
        catch_osu.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 992202,
            set_id: 992200,
            md5: catch_md5.clone(),
            artist: "QA".to_string(),
            title: "Catch Viewer".to_string(),
            version: "Rain".to_string(),
            creator: "QA".to_string(),
            mode: 2,
            status: 2,
            stars: 2.0,
            max_combo: 2,
            bpm: 120.0,
        })
        .await
        .unwrap();
    let catch_lzma =
        compress_lzma("0|256|0|0,500|200|0|0,500|120|0|0,200|250|0|1,200|380|0|1,-12345|0|0|0");
    let catch_id = insert_score(&catch_md5, 2, 0, &catch_lzma).await;

    let c_json: Value = client
        .get(format!("{}/api/replays/{catch_id}/data", env.base_url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c_json["score"]["mode"], 2);
    assert!(c_json["beatmap"]["catcher_width"].as_f64().unwrap() > 60.0);

    // 3. Mania 4K (mode=3) with HR mod (16) and a hold note.
    let mania_osu = "osu file format v14\n\
        [General]\nMode: 3\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:5\n\
        [HitObjects]\n\
        64,192,1000,1,0,0:0:0:0:\n\
        64,192,1500,128,0,2600:0:0:0:0:\n";
    let mania_md5 = md5_hex(mania_osu.as_bytes());
    std::fs::write(
        env.base_dir.join("data/beatmaps/992303.osu"),
        mania_osu.as_bytes(),
    )
    .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 992303,
            set_id: 992300,
            md5: mania_md5.clone(),
            artist: "QA".to_string(),
            title: "Mania Viewer".to_string(),
            version: "4K".to_string(),
            creator: "QA".to_string(),
            mode: 3,
            status: 2,
            stars: 2.0,
            max_combo: 2,
            bpm: 120.0,
        })
        .await
        .unwrap();
    let mania_lzma =
        compress_lzma("0|0|0|0,1000|1|0|0,50|0|0|0,450|1|0|0,500|1|0|0,600|0|0|0,-12345|0|0|0");
    let mania_id = insert_score(&mania_md5, 3, 16, &mania_lzma).await;

    let m_json: Value = client
        .get(format!("{}/api/replays/{mania_id}/data", env.base_url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(m_json["score"]["mode"], 3);
    assert_eq!(m_json["beatmap"]["key_count"], 4);
    let hold_obj = m_json["beatmap"]["hit_objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["type"] == "hold")
        .expect("missing mania hold object");
    assert_eq!(hold_obj["end_time"], 2600);
}
