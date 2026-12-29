//! Round A.1 E2E tests: A1-17 HTTP medal heal & A3 replay journal atomicity,
//! symlink/traversal safety, concurrent repair ownership, and HTTP consistency.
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

fn submit_req(
    client: &reqwest::Client,
    base_url: &str,
    ct: &str,
    body: Vec<u8>,
) -> impl std::future::Future<Output = reqwest::Response> {
    let url = format!("{base_url}/web/osu-submit-modular-selector.php");
    let ct = ct.to_string();
    let c = client.clone();
    async move {
        c.post(url)
            .header("content-type", ct)
            .body(body)
            .send()
            .await
            .unwrap()
    }
}

fn make_submission(
    md5: &str,
    username: &str,
    pass_md5: &str,
    mods: u32,
    raw_lzma: &[u8],
) -> (String, Vec<u8>) {
    let osr = build_full_osr_payload(md5, username, 10, 0, 0, 2, 0, 0, 12_000, 10, mods, raw_lzma);
    build_score_multipart(
        md5,
        username,
        pass_md5,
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
        mods,
        Some(&osr),
    )
}

#[tokio::test]
async fn a1_17_http_valid_submission_and_duplicate_medal_heal() {
    let env = spawn_test_server("round_a1_a1_17").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 993001, 883001).await;
    let _owner = register_user(&client, &env.base_url, "OwnerA117").await;
    let (uid, _) = register_user(&client, &env.base_url, "PlayA117").await;
    let pass_md5 = md5_hex(b"password123");
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let (ct, body) = make_submission(&md5, "PlayA117", &pass_md5, 0, &raw_lzma);

    let r1 = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r1.status(), 200);
    let b1 = r1.text().await.unwrap();
    assert!(b1.contains("onlineScoreId:"), "initial submit failed: {b1}");
    let score_id = parse_chart_field(&b1, "onlineScoreId");
    let mut initial_medals: Vec<String> = env
        .db
        .list_user_medals(uid)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    initial_medals.sort();
    assert_eq!(initial_medals, vec!["first_pass", "full_combo", "ss_rank"]);

    let stats_before = env.db.get_user_stats(uid, 0).await.unwrap().unwrap();
    let rank_before = env.db.get_global_rank(uid, 0).await.unwrap();
    let hash_before = env.db.score_replay_hash(score_id).await.unwrap();

    // Remove medals, then retry valid duplicate HTTP submission
    let db_path = env.base_dir.join("data/test.db");
    let mut ctl: sqlx::SqliteConnection =
        sqlx::Connection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
    sqlx::query("DELETE FROM user_medals WHERE user_id = ?1")
        .bind(uid)
        .execute(&mut ctl)
        .await
        .unwrap();

    let r2 = submit_req(&client, &env.base_url, &ct, body).await;
    assert_eq!(r2.status(), 200);
    assert_eq!(r2.text().await.unwrap(), "error: no");
    let mut healed: Vec<String> = env
        .db
        .list_user_medals(uid)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    healed.sort();
    assert_eq!(healed, initial_medals);
    let stats_after = env.db.get_user_stats(uid, 0).await.unwrap().unwrap();
    assert_eq!(stats_before.playcount, stats_after.playcount);
    assert_eq!(stats_before.total_score, stats_after.total_score);
    assert_eq!(rank_before, env.db.get_global_rank(uid, 0).await.unwrap());
    assert_eq!(
        hash_before,
        env.db.score_replay_hash(score_id).await.unwrap()
    );
}

#[tokio::test]
async fn a3_01_to_06_normal_repair_matching_conflict_and_journal_preservation() {
    let env = spawn_test_server("round_a1_a3_basic").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 993002, 883002).await;
    let _owner = register_user(&client, &env.base_url, "OwnerA3b").await;
    let _u = register_user(&client, &env.base_url, "PlayA3b").await;
    let pass_md5 = md5_hex(b"password123");
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let conflict_lzma = compress_lzma(&fixture_valid_frames().replace("256|192", "255|191"));
    let (ct, body) = make_submission(&md5, "PlayA3b", &pass_md5, 0, &raw_lzma);

    let replays = env.base_dir.join("data/replays");
    let staging = replays.join(".staging");

    // A3-01: Normal submission leaves exact hash and no lingering journal/staged
    let r1 = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r1.status(), 200);
    let b1 = r1.text().await.unwrap();
    assert!(b1.contains("onlineScoreId:"), "{b1}");
    let score_id = parse_chart_field(&b1, "onlineScoreId");
    let dest = replays.join(format!("{score_id}.osr"));
    assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);
    assert_eq!(std::fs::read_dir(&staging).unwrap().count(), 0);

    // A3-03: Matching existing replay is untouched (inode unchanged)
    #[cfg(unix)]
    let orig_ino = {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(&dest).unwrap().ino()
    };
    let r_match = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r_match.status(), 200);
    assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::symlink_metadata(&dest).unwrap().ino(), orig_ino);
    }

    // A3-02: Missing destination repaired by duplicate retry
    std::fs::remove_file(&dest).unwrap();
    let r_rep = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r_rep.status(), 200);
    assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);
    assert_eq!(std::fs::read_dir(&staging).unwrap().count(), 0);

    // A3-04 & A3-05: Conflict preserved + existing valid journal NOT overwritten by subsequent retry
    std::fs::write(&dest, &conflict_lzma).unwrap();
    let orig_staged_name = "orig-evidence.staged";
    std::fs::write(staging.join(orig_staged_name), &raw_lzma).unwrap();
    let journal = staging.join(format!("{score_id}.pending"));
    std::fs::write(&journal, orig_staged_name).unwrap();

    let r_c1 = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r_c1.status(), 200);
    assert_eq!(std::fs::read(&dest).unwrap(), conflict_lzma);
    assert_eq!(std::fs::read_to_string(&journal).unwrap(), orig_staged_name);
    assert_eq!(
        std::fs::read(staging.join(orig_staged_name)).unwrap(),
        raw_lzma
    );
    // Retry must have cleaned up its own staged file
    let staged_files: Vec<_> = std::fs::read_dir(&staging)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "staged"))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(staged_files, vec![orig_staged_name]);

    // A3-06: Existing invalid journal (traversal path) is NOT trusted and cannot modify external sentinel
    let sentinel = env.base_dir.join("outside-sentinel.txt");
    std::fs::write(&sentinel, b"KEEP-ME").unwrap();
    std::fs::write(&journal, "../outside-sentinel.txt").unwrap();
    let r_c2 = submit_req(&client, &env.base_url, &ct, body).await;
    assert_eq!(r_c2.status(), 200);
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"KEEP-ME");
    assert_eq!(std::fs::read(&dest).unwrap(), conflict_lzma);
    // New journal should now reference a valid local .staged filename (not ../outside-sentinel.txt)
    let j_after = std::fs::read_to_string(&journal).unwrap();
    assert!(
        j_after.ends_with(".staged") && !j_after.contains('/'),
        "A3-06: invalid journal content remained: {j_after:?}"
    );
    assert!(staging.join(j_after.trim()).is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn a3_07_to_12_symlink_dir_traversal_and_unsafe_targets() {
    let env = spawn_test_server("round_a1_a3_sym").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 993003, 883003).await;
    let _owner = register_user(&client, &env.base_url, "OwnerA3s").await;
    let _u = register_user(&client, &env.base_url, "PlayA3s").await;
    let pass_md5 = md5_hex(b"password123");
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let conflict_lzma = compress_lzma(&fixture_valid_frames().replace("256|192", "255|191"));
    let (ct, body) = make_submission(&md5, "PlayA3s", &pass_md5, 0, &raw_lzma);

    let replays = env.base_dir.join("data/replays");
    let staging = replays.join(".staging");

    let r1 = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r1.status(), 200);
    let score_id = parse_chart_field(&r1.text().await.unwrap(), "onlineScoreId");
    let dest = replays.join(format!("{score_id}.osr"));
    let journal = staging.join(format!("{score_id}.pending"));

    // A3-07: .pending is a symlink to sentinel file (even with content pointing to a real .staged!)
    let sentinel = env.base_dir.join("pending-sentinel.txt");
    let valid_staged = staging.join("real-backup.staged");
    std::fs::write(&valid_staged, &raw_lzma).unwrap();
    std::fs::write(&sentinel, "real-backup.staged").unwrap();
    std::os::unix::fs::symlink(&sentinel, &journal).unwrap();
    std::fs::write(&dest, &conflict_lzma).unwrap();

    let _ = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap(),
        "real-backup.staged",
        "A3-07: sentinel target of .pending symlink must not be modified"
    );
    assert!(
        std::fs::symlink_metadata(&journal)
            .unwrap()
            .file_type()
            .is_symlink(),
        "A3-07: .pending symlink must remain a symlink (never replaced/deleted)"
    );
    // Because symlinked .pending MUST NOT be trusted as valid evidence, retry must retain
    // its own staged file instead of trusting the symlink target and dropping it!
    let staged_count = std::fs::read_dir(&staging)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "staged"))
        .count();
    assert!(
        staged_count >= 2,
        "A3-07: symlinked .pending was wrongly trusted as valid evidence (staged_count={staged_count})"
    );

    // Also test A3-07 delete prevention when dest is valid
    std::fs::remove_file(&dest).unwrap();
    std::fs::write(&dest, &raw_lzma).unwrap();
    let _ = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert!(
        std::fs::symlink_metadata(&journal)
            .unwrap()
            .file_type()
            .is_symlink(),
        "A3-07: repair must not delete a .pending symlink"
    );
    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap(),
        "real-backup.staged"
    );
    std::fs::remove_file(&journal).unwrap();

    // A3-11: .pending is a directory -> must fail safely without hang/panic and keep staged
    std::fs::write(&dest, &conflict_lzma).unwrap();
    std::fs::create_dir(&journal).unwrap();
    let r_dir = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r_dir.status(), 200);
    assert!(
        journal.is_dir(),
        "A3-11: .pending directory must stay intact"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), conflict_lzma);
    std::fs::remove_dir(&journal).unwrap();

    // A3-10: destination .osr is a symlink to sentinel -> sentinel untouched
    let dest_sentinel = env.base_dir.join("dest-sentinel.txt");
    std::fs::write(&dest_sentinel, b"DEST-KEEP").unwrap();
    std::fs::remove_file(&dest).unwrap();
    std::os::unix::fs::symlink(&dest_sentinel, &dest).unwrap();
    let _ = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(std::fs::read(&dest_sentinel).unwrap(), b"DEST-KEEP");
    assert!(std::fs::symlink_metadata(&dest)
        .unwrap()
        .file_type()
        .is_symlink());
    std::fs::remove_file(&dest).unwrap();

    // A3-12: .pending contains absolute path outside replay root
    let abs_sentinel = env.base_dir.join("abs-outside.staged");
    std::fs::write(&abs_sentinel, &raw_lzma).unwrap();
    std::fs::write(&dest, &conflict_lzma).unwrap();
    std::fs::write(&journal, abs_sentinel.to_string_lossy().as_bytes()).unwrap();
    let _ = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(std::fs::read(&abs_sentinel).unwrap(), raw_lzma);
    assert_eq!(std::fs::read(&dest).unwrap(), conflict_lzma);

    // A3-09: .staging directory itself is a symlink to outside dir -> submit MUST fail safely
    let outside_dir = env.base_dir.join("outside-staging");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let md5_2 = seed_fixture_beatmap(&env, 993004, 883004).await;
    let (ct2, body2) = make_submission(&md5_2, "PlayA3s", &pass_md5, 0, &raw_lzma);
    std::fs::remove_dir_all(&staging).unwrap();
    std::os::unix::fs::symlink(&outside_dir, &staging).unwrap();
    let r_sym_dir = submit_req(&client, &env.base_url, &ct2, body2).await;
    assert_eq!(
        r_sym_dir.status(),
        500,
        "A3-09: symlinked .staging directory must be rejected with 500"
    );
    assert_eq!(
        std::fs::read_dir(&outside_dir).unwrap().count(),
        0,
        "A3-09: server must NOT write into symlinked .staging target directory"
    );
}

#[tokio::test]
async fn a3_13_14_15_16_24_concurrent_repair_barrier_shared_and_cancel() {
    let client = reqwest::Client::new();
    let pass_md5 = md5_hex(b"password123");
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let conflict_lzma = compress_lzma(&fixture_valid_frames().replace("256|192", "255|191"));

    // A3-13: 8 concurrent duplicate repairs for missing replay (fresh server -> no rate limit)
    {
        let env = spawn_test_server("round_a1_a3_13").await;
        let md5 = seed_fixture_beatmap(&env, 993005, 883005).await;
        let _owner = register_user(&client, &env.base_url, "OwnerA313").await;
        let (uid, _) = register_user(&client, &env.base_url, "PlayA313").await;
        let (ct_v, body_v) = make_submission(&md5, "PlayA313", &pass_md5, 0, &raw_lzma);
        let replays = env.base_dir.join("data/replays");
        let staging = replays.join(".staging");

        let r_v = submit_req(&client, &env.base_url, &ct_v, body_v.clone()).await;
        let score_v = parse_chart_field(&r_v.text().await.unwrap(), "onlineScoreId");
        let dest_v = replays.join(format!("{score_v}.osr"));
        assert_eq!(std::fs::read(&dest_v).unwrap(), raw_lzma);

        std::fs::remove_file(&dest_v).unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let c = client.clone();
            let url = env.base_url.clone();
            let ct = ct_v.clone();
            let b = body_v.clone();
            let bar = barrier.clone();
            tasks.push(tokio::spawn(async move {
                bar.wait().await;
                let r = submit_req(&c, &url, &ct, b).await;
                assert_eq!(r.status(), 200, "A3-13 must not hit 429");
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(std::fs::read(&dest_v).unwrap(), raw_lzma);
        assert_eq!(
            std::fs::read_dir(&staging).unwrap().count(),
            0,
            "A3-13: concurrent repair left unexpected staging artifacts"
        );
        assert_eq!(
            env.db
                .get_user_stats(uid, 0)
                .await
                .unwrap()
                .unwrap()
                .playcount,
            1
        );
    }

    // A3-14: 8 concurrent duplicate repairs while conflict + valid existing journal exist
    {
        let env = spawn_test_server("round_a1_a3_14").await;
        let md5 = seed_fixture_beatmap(&env, 993015, 883015).await;
        let _owner = register_user(&client, &env.base_url, "OwnerA314").await;
        let (uid, _) = register_user(&client, &env.base_url, "PlayA314").await;
        let (ct_v, body_v) = make_submission(&md5, "PlayA314", &pass_md5, 0, &raw_lzma);
        let replays = env.base_dir.join("data/replays");
        let staging = replays.join(".staging");

        let r_v = submit_req(&client, &env.base_url, &ct_v, body_v.clone()).await;
        let score_v = parse_chart_field(&r_v.text().await.unwrap(), "onlineScoreId");
        let dest_v = replays.join(format!("{score_v}.osr"));
        std::fs::write(&dest_v, &conflict_lzma).unwrap();
        let orig_name = "orig-keep.staged";
        std::fs::write(staging.join(orig_name), &raw_lzma).unwrap();
        let journal = staging.join(format!("{score_v}.pending"));
        std::fs::write(&journal, orig_name).unwrap();

        let barrier = Arc::new(Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let c = client.clone();
            let url = env.base_url.clone();
            let ct = ct_v.clone();
            let b = body_v.clone();
            let bar = barrier.clone();
            tasks.push(tokio::spawn(async move {
                bar.wait().await;
                let r = submit_req(&c, &url, &ct, b).await;
                assert_eq!(r.status(), 200, "A3-14 must not hit 429");
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(std::fs::read(&dest_v).unwrap(), conflict_lzma);
        assert_eq!(std::fs::read_to_string(&journal).unwrap(), orig_name);
        assert_eq!(std::fs::read(staging.join(orig_name)).unwrap(), raw_lzma);
        let left_staged: Vec<_> = std::fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "staged"))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            left_staged,
            vec![orig_name],
            "A3-14: concurrent conflict repair leaked or replaced staged files: {left_staged:?}"
        );
        assert_eq!(
            env.db
                .get_user_stats(uid, 0)
                .await
                .unwrap()
                .unwrap()
                .playcount,
            1
        );
    }

    // A3-15, A3-16, A3-24: Vanilla + RX shared payload repair & cancel safety
    {
        let env = spawn_test_server("round_a1_a3_16").await;
        let md5 = seed_fixture_beatmap(&env, 993025, 883025).await;
        let _owner = register_user(&client, &env.base_url, "OwnerA316").await;
        let (uid, _) = register_user(&client, &env.base_url, "PlayA316").await;
        let (ct_v, body_v) = make_submission(&md5, "PlayA316", &pass_md5, 0, &raw_lzma);
        let (ct_rx, body_rx) = make_submission(&md5, "PlayA316", &pass_md5, 128, &raw_lzma);
        let replays = env.base_dir.join("data/replays");
        let staging = replays.join(".staging");

        let r_v = submit_req(&client, &env.base_url, &ct_v, body_v.clone()).await;
        let score_v = parse_chart_field(&r_v.text().await.unwrap(), "onlineScoreId");
        let r_rx = submit_req(&client, &env.base_url, &ct_rx, body_rx.clone()).await;
        let score_rx = parse_chart_field(&r_rx.text().await.unwrap(), "onlineScoreId");
        let dest_v = replays.join(format!("{score_v}.osr"));
        let dest_rx = replays.join(format!("{score_rx}.osr"));
        assert_eq!(std::fs::read(&dest_v).unwrap(), raw_lzma);
        assert_eq!(std::fs::read(&dest_rx).unwrap(), raw_lzma);

        // A3-16: both deleted -> repaired independently
        std::fs::remove_file(&dest_v).unwrap();
        std::fs::remove_file(&dest_rx).unwrap();
        assert_eq!(
            submit_req(&client, &env.base_url, &ct_v, body_v.clone())
                .await
                .status(),
            200
        );
        assert_eq!(
            submit_req(&client, &env.base_url, &ct_rx, body_rx.clone())
                .await
                .status(),
            200
        );
        assert_eq!(std::fs::read(&dest_v).unwrap(), raw_lzma);
        assert_eq!(std::fs::read(&dest_rx).unwrap(), raw_lzma);

        // A3-24: abort repair tasks mid-flight while existing evidence exists
        let orig_name = "orig-keep.staged";
        let journal = staging.join(format!("{score_v}.pending"));
        std::fs::write(&dest_v, &conflict_lzma).unwrap();
        std::fs::write(staging.join(orig_name), &raw_lzma).unwrap();
        std::fs::write(&journal, orig_name).unwrap();
        let mut aborts = Vec::new();
        for _ in 0..4 {
            let c = client.clone();
            let url = env.base_url.clone();
            let ct = ct_v.clone();
            let b = body_v.clone();
            aborts.push(tokio::spawn(async move {
                let _ = submit_req(&c, &url, &ct, b).await;
            }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        for h in aborts {
            h.abort();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(std::fs::read_to_string(&journal).unwrap(), orig_name);
        assert_eq!(std::fs::read(staging.join(orig_name)).unwrap(), raw_lzma);
        assert_eq!(std::fs::read(&dest_v).unwrap(), conflict_lzma);

        // A3-15: remove conflict -> retry repairs valid replay cleanly
        std::fs::remove_file(&dest_v).unwrap();
        assert_eq!(
            submit_req(&client, &env.base_url, &ct_v, body_v)
                .await
                .status(),
            200
        );
        assert_eq!(std::fs::read(&dest_v).unwrap(), raw_lzma);
        assert_eq!(
            env.db
                .get_user_stats(uid, 0)
                .await
                .unwrap()
                .unwrap()
                .playcount,
            1
        );
        assert_eq!(
            env.db
                .get_user_stats_rx(uid)
                .await
                .unwrap()
                .unwrap()
                .playcount,
            1
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a3_21_23_27_29_permissions_http_consistency_and_legacy() {
    use std::os::unix::fs::PermissionsExt;

    let env = spawn_test_server("round_a1_a3_perm").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 993006, 883006).await;
    let _owner = register_user(&client, &env.base_url, "OwnerA3p").await;
    let (uid, _) = register_user(&client, &env.base_url, "PlayA3p").await;
    let pass_md5 = md5_hex(b"password123");
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let conflict_lzma = compress_lzma(&fixture_valid_frames().replace("256|192", "255|191"));
    let (ct, body) = make_submission(&md5, "PlayA3p", &pass_md5, 0, &raw_lzma);

    let r1 = submit_req(&client, &env.base_url, &ct, body.clone()).await;
    assert_eq!(r1.status(), 200);
    let score_id = parse_chart_field(&r1.text().await.unwrap(), "onlineScoreId");
    let replays = env.base_dir.join("data/replays");
    let staging = replays.join(".staging");
    let dest = replays.join(format!("{score_id}.osr"));

    // A3-27: HTTP consistency (valid -> missing -> conflict)
    for (state, expected_avail) in [("valid", true), ("missing", false), ("conflict", false)] {
        match state {
            "valid" => std::fs::write(&dest, &raw_lzma).unwrap(),
            "missing" => std::fs::remove_file(&dest).unwrap(),
            "conflict" => std::fs::write(&dest, &conflict_lzma).unwrap(),
            _ => unreachable!(),
        }
        let prof: Value = client
            .get(format!("{}/api/users/{uid}", env.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            prof["recent_scores"][0]["has_replay"].as_bool(),
            Some(expected_avail),
            "A3-27 profile has_replay mismatch for {state}"
        );
        let dl = client
            .get(format!("{}/api/replays/{score_id}", env.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            dl.status().as_u16(),
            if expected_avail { 200 } else { 404 },
            "A3-27 /api/replays mismatch for {state}"
        );
        let data = client
            .get(format!("{}/api/replays/{score_id}/data", env.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            data.status().as_u16(),
            if expected_avail { 200 } else { 404 },
            "A3-27 /api/replays/data mismatch for {state}"
        );
    }

    // A3-29: Legacy score with replay_hash=NULL
    let db_path = env.base_dir.join("data/test.db");
    let mut ctl: sqlx::SqliteConnection =
        sqlx::Connection::connect(&format!("sqlite://{}", db_path.display()))
            .await
            .unwrap();
    sqlx::query("UPDATE scores SET replay_hash = NULL WHERE id = ?1")
        .bind(score_id)
        .execute(&mut ctl)
        .await
        .unwrap();
    std::fs::write(&dest, &raw_lzma).unwrap();
    let legacy_dl = client
        .get(format!("{}/api/replays/{score_id}", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(legacy_dl.status(), 200);
    let legacy_prof: Value = client
        .get(format!("{}/api/users/{uid}", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        legacy_prof["recent_scores"][0]["has_replay"].as_bool(),
        Some(true)
    );

    // A3-21/23: Read-only .staging dir permission denial rejects safely without modifying dest
    struct RestorePerm(std::path::PathBuf);
    impl Drop for RestorePerm {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }
    let _guard = RestorePerm(staging.clone());
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::write(&dest, &conflict_lzma).unwrap();
    let r_ro = submit_req(&client, &env.base_url, &ct, body).await;
    assert_eq!(
        r_ro.status(),
        500,
        "A3-23: read-only .staging must return 500"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), conflict_lzma);
}

#[tokio::test]
async fn a3_30_stress_10_rounds_concurrent_repair_and_conflict() {
    let client = reqwest::Client::new();
    let pass_md5 = md5_hex(b"password123");
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let conflict_lzma = compress_lzma(&fixture_valid_frames().replace("256|192", "255|191"));

    // 10 independent rounds with a fresh server/DB per round so neither auth nor
    // score rate limits are hit (and production rate limits stay completely untouched).
    for round in 0..10 {
        let env = spawn_test_server(&format!("round_a1_a3_stress_{round}")).await;
        let replays = env.base_dir.join("data/replays");
        let staging = replays.join(".staging");
        let _owner = register_user(&client, &env.base_url, "OwnerSt").await;
        let uname = format!("StUser{round}");
        let _ = register_user(&client, &env.base_url, &uname).await;
        let md5 = seed_fixture_beatmap(&env, 994000 + round, 884000 + round).await;
        let (ct, body) = make_submission(&md5, &uname, &pass_md5, 0, &raw_lzma);
        let r1 = submit_req(&client, &env.base_url, &ct, body.clone()).await;
        assert_eq!(r1.status(), 200, "stress round {round} init failed");
        let b1 = r1.text().await.unwrap();
        let score_id = parse_chart_field(&b1, "onlineScoreId");
        let dest = replays.join(format!("{score_id}.osr"));
        let journal = staging.join(format!("{score_id}.pending"));

        // Phase A: missing -> 4 concurrent repairs
        std::fs::remove_file(&dest).unwrap();
        let bar = Arc::new(Barrier::new(4));
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let c = client.clone();
            let url = env.base_url.clone();
            let ct_c = ct.clone();
            let b_c = body.clone();
            let bar_c = bar.clone();
            tasks.push(tokio::spawn(async move {
                bar_c.wait().await;
                let r = submit_req(&c, &url, &ct_c, b_c).await;
                assert_eq!(r.status(), 200);
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);

        // Phase B: conflict -> 4 concurrent retries preserve conflict + single journal/staged
        std::fs::write(&dest, &conflict_lzma).unwrap();
        let orig_name = format!("st-{round}.staged");
        std::fs::write(staging.join(&orig_name), &raw_lzma).unwrap();
        std::fs::write(&journal, &orig_name).unwrap();
        let bar2 = Arc::new(Barrier::new(4));
        let mut tasks2 = Vec::new();
        for _ in 0..4 {
            let c = client.clone();
            let url = env.base_url.clone();
            let ct_c = ct.clone();
            let b_c = body.clone();
            let bar_c = bar2.clone();
            tasks2.push(tokio::spawn(async move {
                bar_c.wait().await;
                let r = submit_req(&c, &url, &ct_c, b_c).await;
                assert_eq!(r.status(), 200);
            }));
        }
        for t in tasks2 {
            t.await.unwrap();
        }
        assert_eq!(std::fs::read(&dest).unwrap(), conflict_lzma);
        assert_eq!(std::fs::read_to_string(&journal).unwrap(), orig_name);
        assert_eq!(std::fs::read(staging.join(&orig_name)).unwrap(), raw_lzma);
        println!("A3_30_STRESS round={round} score_id={score_id} status=OK");
    }
}
