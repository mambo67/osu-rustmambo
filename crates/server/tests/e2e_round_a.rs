//! Round A E2E (A3 Replay Repair, A4 Medal Recovery, A5 Atomic old_total_score).
mod common;

use std::sync::Arc;

use common::*;
use serde_json::Value;
use tokio::sync::Barrier;

async fn register_user(client: &reqwest::Client, base_url: &str, name: &str) -> (i64, String) {
    let res = client
        .post(format!("{base_url}/api/auth/register"))
        .json(&serde_json::json!({
            "username": name,
            "email": format!("{name}@example.com"),
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::CREATED);
    let j: Value = res.json().await.unwrap();
    (
        j["user"]["id"].as_i64().unwrap(),
        j["token"].as_str().unwrap().to_string(),
    )
}

fn parse_chart_field(body: &str, field: &str) -> i64 {
    let needle = format!("{field}:");
    let start = body
        .find(&needle)
        .unwrap_or_else(|| panic!("missing {field} in body: {body}"))
        + needle.len();
    let rest = &body[start..];
    let end = rest.find('|').unwrap_or(rest.len());
    rest[..end].trim().parse::<i64>().unwrap()
}

#[tokio::test]
async fn a3_missing_replay_duplicate_repair_and_guards() {
    let env = spawn_test_server("round_a_a3").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 991001, 881001).await;
    let _owner = register_user(&client, &env.base_url, "OwnerA3").await;
    let (uid, _) = register_user(&client, &env.base_url, "PlayerA3").await;
    let pass_md5 = md5_hex(b"password123");
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let other_lzma = compress_lzma(&fixture_valid_frames().replace("256|192", "255|191"));
    let osr = build_full_osr_payload(
        &md5, "PlayerA3", 10, 0, 0, 2, 0, 0, 12_000, 10, 0, &raw_lzma,
    );
    let (ct, body) = build_score_multipart(
        &md5,
        "PlayerA3",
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
        Some(&osr),
    );

    // Unrelated staged file in .staging must be preserved (A3-29)
    let staging = env.base_dir.join("data/replays/.staging");
    std::fs::create_dir_all(&staging).unwrap();
    let unrelated = staging.join("unrelated-other-req.staged");
    std::fs::write(&unrelated, b"keep-me").unwrap();

    // 1. Initial valid submission
    let r1 = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", &ct)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);
    let b1 = r1.text().await.unwrap();
    assert!(b1.contains("onlineScoreId:"), "initial submit failed: {b1}");
    let score_id = parse_chart_field(&b1, "onlineScoreId");
    let replay_path = env.base_dir.join(format!("data/replays/{score_id}.osr"));
    assert_eq!(std::fs::read(&replay_path).unwrap(), raw_lzma);

    // 2. Delete final replay (simulate missing file with no staged copy) -> A3-01..03
    std::fs::remove_file(&replay_path).unwrap();
    assert!(!replay_path.exists());
    let stats_before = env.db.get_user_stats(uid, 0).await.unwrap().unwrap();
    let medals_before = env.db.list_user_medals(uid).await.unwrap();

    let r_rep = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", &ct)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r_rep.status(), 200);
    assert_eq!(r_rep.text().await.unwrap(), "error: no");
    assert!(
        replay_path.exists() && std::fs::read(&replay_path).unwrap() == raw_lzma,
        "A3-01: duplicate retry must repair missing replay file with exact matching payload"
    );
    let stats_after = env.db.get_user_stats(uid, 0).await.unwrap().unwrap();
    let medals_after = env.db.list_user_medals(uid).await.unwrap();
    assert_eq!(stats_before.playcount, stats_after.playcount);
    assert_eq!(stats_before.total_score, stats_after.total_score);
    assert_eq!(medals_before.len(), medals_after.len());
    assert!(
        unrelated.exists(),
        "A3-29: unrelated staged file must be preserved"
    );

    // 3. Conflicting existing replay MUST NOT be overwritten (A3-05)
    std::fs::write(&replay_path, &other_lzma).unwrap();
    let r_conf = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", &ct)
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r_conf.status(), 200);
    assert_eq!(
        std::fs::read(&replay_path).unwrap(),
        other_lzma,
        "A3-05: conflicting existing replay must never be overwritten"
    );

    // 4. Symlink destination MUST be rejected and sentinel untouched (A3-14)
    #[cfg(unix)]
    {
        let sentinel = env.base_dir.join("sentinel.txt");
        std::fs::write(&sentinel, b"DO-NOT-TOUCH").unwrap();
        std::fs::remove_file(&replay_path).unwrap();
        std::os::unix::fs::symlink(&sentinel, &replay_path).unwrap();
        let _ = client
            .post(format!(
                "{}/web/osu-submit-modular-selector.php",
                env.base_url
            ))
            .header("content-type", &ct)
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"DO-NOT-TOUCH");
        assert!(std::fs::symlink_metadata(&replay_path)
            .unwrap()
            .file_type()
            .is_symlink());
    }
}

#[tokio::test]
async fn a4_medal_persistence_atomic_and_retry_recovery() {
    let env = spawn_test_server("round_a_a4").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 991002, 881002).await;
    let _owner = register_user(&client, &env.base_url, "OwnerA4").await;
    let (ctrl_uid, _) = register_user(&client, &env.base_url, "CtrlA4").await;
    let (fault_uid, _) = register_user(&client, &env.base_url, "FaultA4").await;
    let pass_md5 = md5_hex(b"password123");

    // Clean control (A4-01)
    let raw_ctrl = compress_lzma(fixture_valid_frames());
    let osr_ctrl =
        build_full_osr_payload(&md5, "CtrlA4", 10, 0, 0, 2, 0, 0, 12_000, 10, 0, &raw_ctrl);
    let (ct_c, body_c) = build_score_multipart(
        &md5,
        "CtrlA4",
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
        Some(&osr_ctrl),
    );
    let rc = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", &ct_c)
        .body(body_c)
        .send()
        .await
        .unwrap();
    assert_eq!(rc.status(), 200);
    let ctrl_medals: Vec<String> = env
        .db
        .list_user_medals(ctrl_uid)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(ctrl_medals, vec!["first_pass", "full_combo", "ss_rank"]);

    // Fault injection on user_medals insert (A4-04..07)
    let db_path = env.base_dir.join("data/test.db");
    let url = format!("sqlite://{}", db_path.display());
    let mut ctl: sqlx::SqliteConnection = sqlx::Connection::connect(&url).await.unwrap();
    sqlx::query("CREATE TRIGGER medal_fault BEFORE INSERT ON user_medals BEGIN SELECT RAISE(ABORT,'a4_fault'); END")
        .execute(&mut ctl)
        .await
        .unwrap();

    let osr_f =
        build_full_osr_payload(&md5, "FaultA4", 10, 0, 0, 2, 0, 0, 12_000, 10, 0, &raw_ctrl);
    let (ct_f, body_f) = build_score_multipart(
        &md5,
        "FaultA4",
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
        Some(&osr_f),
    );
    let _rf = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", &ct_f)
        .body(body_f.clone())
        .send()
        .await
        .unwrap();
    sqlx::query("DROP TRIGGER medal_fault")
        .execute(&mut ctl)
        .await
        .unwrap();

    // Retry after fault cleared must leave exact same medal IDs as clean control
    let _rf2 = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", &ct_f)
        .body(body_f)
        .send()
        .await
        .unwrap();
    let fault_medals: Vec<String> = env
        .db
        .list_user_medals(fault_uid)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(
        fault_medals, ctrl_medals,
        "A4: medals must match clean control after fault cleared and retry"
    );

    // A4-08: Simulate pre-existing score missing medals -> reconcile_missing_medals heals it
    sqlx::query("DELETE FROM user_medals WHERE user_id = ?1")
        .bind(fault_uid)
        .execute(&mut ctl)
        .await
        .unwrap();
    assert!(env.db.list_user_medals(fault_uid).await.unwrap().is_empty());
    let inserted = env.db.reconcile_missing_medals().await.unwrap();
    assert_eq!(
        inserted,
        ctrl_medals.len(),
        "A4-08: reconcile must restore missing medals"
    );
    assert_eq!(
        env.db.reconcile_missing_medals().await.unwrap(),
        0,
        "A4-08: second reconcile must be a no-op"
    );
    let healed: Vec<String> = env
        .db
        .list_user_medals(fault_uid)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(healed, ctrl_medals);
}

#[tokio::test]
async fn a5_atomic_old_total_score_concurrent_barrier_10_rounds() {
    let client = reqwest::Client::new();
    let pass_md5 = md5_hex(b"password123");

    for round in 0..10 {
        let env = spawn_test_server(&format!("round_a_a5_{round}")).await;
        let _owner = register_user(&client, &env.base_url, "OwnerA5").await;
        let (uid, _) = register_user(&client, &env.base_url, "RaceA5").await;

        let n = 8usize;
        let barrier = Arc::new(Barrier::new(n));
        let mut reqs = Vec::new();
        for i in 0..n {
            let md5 = seed_fixture_beatmap(&env, 992000 + i as i64, 882000 + i as i64).await;
            let raw = compress_lzma(fixture_valid_frames());
            let score = 12_000_i64;
            let osr = build_full_osr_payload(
                &md5,
                "RaceA5",
                10,
                0,
                0,
                2,
                0,
                0,
                score as i32,
                10,
                0,
                &raw,
            );
            let (ct, body) = build_score_multipart(
                &md5,
                "RaceA5",
                &pass_md5,
                "20250101",
                10,
                0,
                0,
                2,
                0,
                0,
                score,
                10,
                "X",
                0,
                Some(&osr),
            );
            reqs.push((ct, body, score));
        }

        let mut tasks = Vec::new();
        for (ct, body, score) in reqs {
            let c = client.clone();
            let url = format!("{}/web/osu-submit-modular-selector.php", env.base_url);
            let b = barrier.clone();
            tasks.push(tokio::spawn(async move {
                b.wait().await;
                let r = c
                    .post(&url)
                    .header("content-type", ct)
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 200, "unexpected HTTP status (must not hit 429)");
                let text = r.text().await.unwrap();
                assert!(
                    text.contains("totalScoreBefore:"),
                    "bad submit body: {text}"
                );
                (
                    parse_chart_field(&text, "totalScoreBefore"),
                    parse_chart_field(&text, "totalScoreAfter"),
                    score,
                )
            }));
        }

        let mut pairs = Vec::new();
        for t in tasks {
            pairs.push(t.await.unwrap());
        }
        pairs.sort_by_key(|p| (p.0, p.1));
        let final_total = env
            .db
            .get_user_stats(uid, 0)
            .await
            .unwrap()
            .unwrap()
            .total_score;
        let mut expected_prev = 0i64;
        for (before, after, score) in &pairs {
            assert_eq!(
                *before, expected_prev,
                "round {round} A5: stale/non-contiguous totalScoreBefore in {pairs:?}"
            );
            assert_eq!(*after, *before + *score);
            expected_prev = *after;
        }
        assert_eq!(expected_prev, final_total);
    }
}
