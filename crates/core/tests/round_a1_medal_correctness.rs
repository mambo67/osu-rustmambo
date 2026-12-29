//! Round A.1 (A1): Medal correctness on duplicate submission regression tests.
//!
//! Ensures duplicate retries NEVER grant medals based on spoofed/mismatched
//! incoming `MedalScoreInput` metadata; the original persisted score and
//! authoritative beatmap metadata are always the source of truth.

use std::path::PathBuf;
use std::sync::Arc;

use osu_aio_core::{BeatmapRecord, Database, MedalScoreInput, NewScoreInput};
use sqlx::Connection;
use tokio::sync::Barrier;

fn temp_db_path(label: &str) -> PathBuf {
    let unique = format!(
        "round_a1_medals_{label}_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    std::env::temp_dir().join(unique)
}

async fn seed_beatmap(db: &Database, id: i64, md5: &str, status: i64, stars: f64) {
    db.upsert_beatmap(&BeatmapRecord {
        id,
        set_id: id,
        md5: md5.to_string(),
        title: format!("Medal Map {id}"),
        artist: "Tester".to_string(),
        version: "Diff".to_string(),
        creator: "Mapper".to_string(),
        mode: 0,
        status,
        stars,
        bpm: 120.0,
        max_combo: 100,
    })
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn make_score(
    user_id: i64,
    md5: &str,
    mode: i64,
    mods: i64,
    score: i64,
    count_miss: i64,
    grade: &str,
    pp: f64,
    passed: bool,
    beatmap_ranked: bool,
    verification_status: &str,
    replay_hash: Option<&str>,
) -> NewScoreInput {
    NewScoreInput {
        user_id,
        beatmap_md5: md5.to_string(),
        mode,
        score,
        max_combo: 50,
        count_300: 50,
        count_100: 0,
        count_50: 0,
        count_miss,
        count_katu: 0,
        count_geki: 0,
        perfect: count_miss == 0 && passed,
        mods,
        grade: grade.to_string(),
        accuracy: if count_miss == 0 { 100.0 } else { 95.0 },
        pp,
        passed,
        beatmap_ranked,
        verification_status: verification_status.to_string(),
        replay_hash: replay_hash.map(str::to_string),
    }
}

fn spoofed_medals(verification_status: &str) -> MedalScoreInput {
    MedalScoreInput {
        passed: true,
        count_miss: 0,
        grade: "XH".to_string(),
        pp: 350.0,
        stars: Some(6.5),
        mods: 0,
        ranking_eligible: true,
        verification_status: verification_status.to_string(),
    }
}

async fn medal_ids(db: &Database, user_id: i64) -> Vec<String> {
    let mut ids: Vec<String> = db
        .list_user_medals(user_id)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn a1_01_to_09_duplicate_metadata_mismatch_cannot_grant_medals() {
    let path = temp_db_path("mismatch");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();

    // A1-01, A1-02, A1-03, A1-07, A1-08:
    // Original: miss=2, grade="A", pp=50.0, beatmap stars=3.5, ranked, simulated_verified
    // Retry: spoofed miss=0, grade="XH", pp=350.0, stars=6.5, ranking_eligible=true, cursor_simulated
    let u1 = db
        .create_user("M1User", "m1@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m1 = "1".repeat(32);
    seed_beatmap(&db, 101, &m1, 2, 3.5).await;
    let orig_1 = make_score(
        u1.id,
        &m1,
        0,
        0,
        10_000,
        2,
        "A",
        50.0,
        true,
        true,
        "simulated_verified",
        Some("hash-a1-01"),
    );
    let orig_medals_1 = MedalScoreInput {
        passed: true,
        count_miss: 2,
        grade: "A".to_string(),
        pp: 50.0,
        stars: Some(3.5),
        mods: 0,
        ranking_eligible: true,
        verification_status: "simulated_verified".to_string(),
    };
    let o1 = db
        .save_score_and_update_stats_with_medals(&orig_1, Some(&orig_medals_1))
        .await
        .unwrap();
    assert!(!o1.duplicate);
    assert_eq!(medal_ids(&db, u1.id).await, vec!["first_pass"]);

    let dup_1 = db
        .save_score_and_update_stats_with_medals(&orig_1, Some(&spoofed_medals("cursor_simulated")))
        .await
        .unwrap();
    assert!(dup_1.duplicate);
    assert_eq!(dup_1.score_id, o1.score_id);
    let got_1 = medal_ids(&db, u1.id).await;
    assert_eq!(
        got_1,
        vec!["first_pass"],
        "A1-01/02/03/07/08: spoofed retry granted unearned medals: {got_1:?}"
    );

    // Explicit A1-02 check with grade="SS" as well
    let mut ss_spoof = spoofed_medals("simulated_verified");
    ss_spoof.grade = "SS".to_string();
    assert!(
        db.save_score_and_update_stats_with_medals(&orig_1, Some(&ss_spoof))
            .await
            .unwrap()
            .duplicate
    );
    assert!(
        !medal_ids(&db, u1.id).await.contains(&"ss_rank".to_string()),
        "A1-02: retry claiming SS must not grant ss_rank"
    );

    // A1-04: Original pp=150.0 earns pp_100 only; retry claims pp=350.0
    let u4 = db
        .create_user("M4User", "m4@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m4 = "4".repeat(32);
    seed_beatmap(&db, 104, &m4, 2, 3.0).await;
    let orig_4 = make_score(
        u4.id,
        &m4,
        0,
        0,
        10_000,
        1,
        "A",
        150.0,
        true,
        true,
        "simulated_verified",
        Some("hash-a1-04"),
    );
    let om4 = MedalScoreInput {
        passed: true,
        count_miss: 1,
        grade: "A".to_string(),
        pp: 150.0,
        stars: Some(3.0),
        mods: 0,
        ranking_eligible: true,
        verification_status: "simulated_verified".to_string(),
    };
    let o4 = db
        .save_score_and_update_stats_with_medals(&orig_4, Some(&om4))
        .await
        .unwrap();
    assert!(!o4.duplicate);
    assert_eq!(medal_ids(&db, u4.id).await, vec!["first_pass", "pp_100"]);
    assert!(
        db.save_score_and_update_stats_with_medals(
            &orig_4,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let got_4 = medal_ids(&db, u4.id).await;
    assert_eq!(
        got_4,
        vec!["first_pass", "pp_100"],
        "A1-04: retry claiming pp=350 must not grant pp_200 or pp_300: {got_4:?}"
    );

    // A1-05: Original on Loved/unranked map (status=5, beatmap_ranked=false, pp=0)
    let u5 = db
        .create_user("M5User", "m5@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m5 = "5".repeat(32);
    seed_beatmap(&db, 105, &m5, 5, 3.0).await;
    let orig_5 = make_score(
        u5.id,
        &m5,
        0,
        0,
        10_000,
        1,
        "A",
        250.0,
        true,
        false,
        "simulated_verified",
        Some("hash-a1-05"),
    );
    let om5 = MedalScoreInput {
        passed: true,
        count_miss: 1,
        grade: "A".to_string(),
        pp: 250.0,
        stars: Some(3.0),
        mods: 0,
        ranking_eligible: false,
        verification_status: "simulated_verified".to_string(),
    };
    assert!(
        !db.save_score_and_update_stats_with_medals(&orig_5, Some(&om5))
            .await
            .unwrap()
            .duplicate
    );
    assert_eq!(medal_ids(&db, u5.id).await, vec!["first_pass"]);
    assert!(
        db.save_score_and_update_stats_with_medals(
            &orig_5,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let got_5 = medal_ids(&db, u5.id).await;
    assert_eq!(
        got_5,
        vec!["first_pass"],
        "A1-05: unranked map duplicate retry must not grant pp_100/pp_200/pp_300: {got_5:?}"
    );

    // A1-06a: Original unverified -> retry claims simulated_verified -> MUST stay empty
    let u6a = db
        .create_user("M6aUser", "m6a@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m6 = "6".repeat(32);
    seed_beatmap(&db, 106, &m6, 2, 3.0).await;
    let orig_6a = make_score(
        u6a.id,
        &m6,
        0,
        0,
        10_000,
        1,
        "A",
        250.0,
        true,
        true,
        "unverified",
        Some("hash-a1-06a"),
    );
    let om6a = MedalScoreInput {
        passed: true,
        count_miss: 1,
        grade: "A".to_string(),
        pp: 250.0,
        stars: Some(3.0),
        mods: 0,
        ranking_eligible: false,
        verification_status: "unverified".to_string(),
    };
    assert!(
        !db.save_score_and_update_stats_with_medals(&orig_6a, Some(&om6a))
            .await
            .unwrap()
            .duplicate
    );
    assert!(medal_ids(&db, u6a.id).await.is_empty());
    assert!(
        db.save_score_and_update_stats_with_medals(
            &orig_6a,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let got_6a = medal_ids(&db, u6a.id).await;
    assert!(
        got_6a.is_empty(),
        "A1-06a: unverified score duplicate retry must grant 0 medals: {got_6a:?}"
    );

    // A1-06b: Original structural_only -> retry claims simulated_verified & ranking_eligible
    let u6b = db
        .create_user("M6bUser", "m6b@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let orig_6b = make_score(
        u6b.id,
        &m6,
        1,
        0,
        10_000,
        1,
        "A",
        250.0,
        true,
        true,
        "structural_only",
        Some("hash-a1-06b"),
    );
    let om6b = MedalScoreInput {
        passed: true,
        count_miss: 1,
        grade: "A".to_string(),
        pp: 0.0,
        stars: Some(3.0),
        mods: 0,
        ranking_eligible: false,
        verification_status: "structural_only".to_string(),
    };
    assert!(
        !db.save_score_and_update_stats_with_medals(&orig_6b, Some(&om6b))
            .await
            .unwrap()
            .duplicate
    );
    assert_eq!(medal_ids(&db, u6b.id).await, vec!["first_pass"]);
    assert!(
        db.save_score_and_update_stats_with_medals(
            &orig_6b,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let got_6b = medal_ids(&db, u6b.id).await;
    assert_eq!(
        got_6b,
        vec!["first_pass"],
        "A1-06b: structural_only duplicate retry must not grant ranked-only/spoofed medals: {got_6b:?}"
    );

    // A1-07b: Unknown beatmap (no row in beatmaps) -> retry claims stars=6.5
    let u7 = db
        .create_user("M7User", "m7@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m7 = "7".repeat(32);
    let orig_7 = make_score(
        u7.id,
        &m7,
        0,
        0,
        10_000,
        1,
        "A",
        0.0,
        true,
        false,
        "simulated_verified",
        Some("hash-a1-07"),
    );
    assert!(
        !db.save_score_and_update_stats_with_medals(
            &orig_7,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let got_7_orig = medal_ids(&db, u7.id).await;
    assert_eq!(
        got_7_orig,
        vec!["first_pass"],
        "A1-07b: unknown beatmap must not trust incoming stars/pp/grade/miss: {got_7_orig:?}"
    );

    // A1-09: Weak duplicate matching (replay_hash = None)
    let u9 = db
        .create_user("M9User", "m9@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m9 = "9".repeat(32);
    seed_beatmap(&db, 109, &m9, 2, 3.2).await;
    let orig_9 = make_score(
        u9.id,
        &m9,
        0,
        0,
        12_345,
        2,
        "A",
        40.0,
        true,
        true,
        "simulated_verified",
        None,
    );
    let om9 = MedalScoreInput {
        passed: true,
        count_miss: 2,
        grade: "A".to_string(),
        pp: 40.0,
        stars: Some(3.2),
        mods: 0,
        ranking_eligible: true,
        verification_status: "simulated_verified".to_string(),
    };
    let o9 = db
        .save_score_and_update_stats_with_medals(&orig_9, Some(&om9))
        .await
        .unwrap();
    assert!(!o9.duplicate);
    assert!(
        db.save_score_and_update_stats_with_medals(
            &orig_9,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let got_9 = medal_ids(&db, u9.id).await;
    assert_eq!(
        got_9,
        vec!["first_pass"],
        "A1-09: no-hash weak duplicate retry must not grant spoofed medals: {got_9:?}"
    );

    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a1_10_to_13_isolation_failed_to_passed_timestamp_and_valid_heal() {
    let path = temp_db_path("heal");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();

    // A1-10: Vanilla vs RX isolation
    let u = db
        .create_user("IsoUser", "iso@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m = "a".repeat(32);
    seed_beatmap(&db, 201, &m, 2, 4.5).await;

    let van = make_score(
        u.id,
        &m,
        0,
        0,
        10_000,
        1,
        "S",
        120.0,
        true,
        true,
        "simulated_verified",
        Some("shared-rx-van"),
    );
    assert!(
        !db.save_score_and_update_stats_with_medals(
            &van,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    // Duplicate Vanilla retry claiming cursor_simulated must NOT grant rx_starter
    assert!(
        db.save_score_and_update_stats_with_medals(&van, Some(&spoofed_medals("cursor_simulated")))
            .await
            .unwrap()
            .duplicate
    );
    let van_medals = medal_ids(&db, u.id).await;
    assert_eq!(
        van_medals,
        vec!["first_pass", "pp_100", "star_4"],
        "A1-10: Vanilla retry must never grant rx_starter or spoofed medals: {van_medals:?}"
    );

    // Real RX score with same hash succeeds independently and earns rx_starter
    let rx = make_score(
        u.id,
        &m,
        0,
        128,
        10_000,
        1,
        "S",
        120.0,
        true,
        true,
        "cursor_simulated",
        Some("shared-rx-van"),
    );
    let o_rx = db
        .save_score_and_update_stats_with_medals(&rx, Some(&spoofed_medals("cursor_simulated")))
        .await
        .unwrap();
    assert!(!o_rx.duplicate);
    assert_eq!(
        medal_ids(&db, u.id).await,
        vec!["first_pass", "pp_100", "rx_starter", "star_4"]
    );

    // A1-11: Failed/Quit then Passed with same hash still saves Passed and awards valid medals
    let u11 = db
        .create_user("FpUser", "fp@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m11 = "b".repeat(32);
    seed_beatmap(&db, 202, &m11, 2, 3.0).await;
    let fail_s = make_score(
        u11.id,
        &m11,
        0,
        0,
        5_000,
        3,
        "F",
        0.0,
        false,
        true,
        "unverified",
        Some("hash-a1-11"),
    );
    let pass_s = make_score(
        u11.id,
        &m11,
        0,
        0,
        10_000,
        0,
        "S",
        50.0,
        true,
        true,
        "simulated_verified",
        Some("hash-a1-11"),
    );
    assert!(
        !db.save_score_and_update_stats_with_medals(
            &fail_s,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    assert!(
        medal_ids(&db, u11.id).await.is_empty(),
        "A1-11: failed score must not award medals"
    );
    let o_pass = db
        .save_score_and_update_stats_with_medals(
            &pass_s,
            Some(&spoofed_medals("simulated_verified")),
        )
        .await
        .unwrap();
    assert!(!o_pass.duplicate);
    assert_eq!(
        medal_ids(&db, u11.id).await,
        vec!["first_pass", "full_combo"]
    );

    // A1-12: Existing medal timestamp must NOT change on duplicate retry
    sqlx::query("UPDATE user_medals SET unlocked_at = '2020-01-01 00:00:00' WHERE user_id = ?1")
        .bind(u.id)
        .execute(&mut ctl)
        .await
        .unwrap();
    assert!(
        db.save_score_and_update_stats_with_medals(
            &van,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let ts_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT medal_id, unlocked_at FROM user_medals WHERE user_id = ?1 ORDER BY medal_id",
    )
    .bind(u.id)
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    for (mid, ts) in &ts_rows {
        assert_eq!(
            ts, "2020-01-01 00:00:00",
            "A1-12: existing unlocked_at changed for {mid}"
        );
    }

    // A1-13: Delete legitimately earned medals -> duplicate retry with spoofed metadata
    // must heal ONLY the medals justified by the original persisted score.
    let u13 = db
        .create_user("Heal13", "heal13@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m13 = "c".repeat(32);
    seed_beatmap(&db, 203, &m13, 2, 4.5).await;
    let orig_13 = make_score(
        u13.id,
        &m13,
        0,
        0,
        10_000,
        1,
        "S",
        120.0,
        true,
        true,
        "simulated_verified",
        Some("hash-a1-13"),
    );
    let om13 = MedalScoreInput {
        passed: true,
        count_miss: 1,
        grade: "S".to_string(),
        pp: 120.0,
        stars: Some(4.5),
        mods: 0,
        ranking_eligible: true,
        verification_status: "simulated_verified".to_string(),
    };
    assert!(
        !db.save_score_and_update_stats_with_medals(&orig_13, Some(&om13))
            .await
            .unwrap()
            .duplicate
    );
    sqlx::query("DELETE FROM user_medals WHERE user_id = ?1")
        .bind(u13.id)
        .execute(&mut ctl)
        .await
        .unwrap();
    assert!(medal_ids(&db, u13.id).await.is_empty());
    assert!(
        db.save_score_and_update_stats_with_medals(
            &orig_13,
            Some(&spoofed_medals("simulated_verified"))
        )
        .await
        .unwrap()
        .duplicate
    );
    let got_13 = medal_ids(&db, u13.id).await;
    assert_eq!(
        got_13,
        vec!["first_pass", "pp_100", "star_4"],
        "A1-13: duplicate heal must recover ONLY legitimate medals: {got_13:?}"
    );

    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a1_14_concurrent_8_duplicate_retries_barrier() {
    let path = temp_db_path("conc8");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let u = db
        .create_user("Conc14", "conc14@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m = "d".repeat(32);
    seed_beatmap(&db, 204, &m, 2, 4.5).await;

    let orig = make_score(
        u.id,
        &m,
        0,
        0,
        10_000,
        1,
        "S",
        120.0,
        true,
        true,
        "simulated_verified",
        Some("hash-a1-14"),
    );
    let o = db
        .save_score_and_update_stats_with_medals(&orig, None)
        .await
        .unwrap();
    assert!(!o.duplicate);
    assert!(medal_ids(&db, u.id).await.is_empty());

    let before_stats = db.get_user_stats(u.id, 0).await.unwrap().unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let d = db.clone();
        let b = barrier.clone();
        let inp = orig.clone();
        tasks.push(tokio::spawn(async move {
            b.wait().await;
            d.save_score_and_update_stats_with_medals(
                &inp,
                Some(&spoofed_medals("cursor_simulated")),
            )
            .await
            .unwrap()
        }));
    }
    for t in tasks {
        let out = t.await.unwrap();
        assert!(out.duplicate);
        assert_eq!(out.score_id, o.score_id);
    }

    let score_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id = ?1")
        .bind(u.id)
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(score_count, 1);
    let after_stats = db.get_user_stats(u.id, 0).await.unwrap().unwrap();
    assert_eq!(after_stats.playcount, before_stats.playcount);
    assert_eq!(after_stats.total_score, before_stats.total_score);
    assert!((after_stats.pp - before_stats.pp).abs() < 1e-9);

    let got = medal_ids(&db, u.id).await;
    assert_eq!(
        got,
        vec!["first_pass", "pp_100", "star_4"],
        "A1-14: concurrent duplicate retries granted wrong medals: {got:?}"
    );

    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a1_15_16_18_tx_rollback_reconcile_and_immutability() {
    let path = temp_db_path("tx_imm");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let u = db
        .create_user("ImmUser", "imm@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m = "e".repeat(32);
    seed_beatmap(&db, 205, &m, 2, 4.5).await;

    // A1-15: trigger abort on user_medals during new score rolls back score + stats + medals
    sqlx::query(
        "CREATE TRIGGER m_fault BEFORE INSERT ON user_medals BEGIN SELECT RAISE(ABORT,'medal_tx_fault'); END",
    )
    .execute(&mut ctl)
    .await
    .unwrap();
    let orig = make_score(
        u.id,
        &m,
        0,
        0,
        10_000,
        1,
        "S",
        120.0,
        true,
        true,
        "simulated_verified",
        Some("hash-a1-15"),
    );
    let om = MedalScoreInput {
        passed: true,
        count_miss: 1,
        grade: "S".to_string(),
        pp: 120.0,
        stars: Some(4.5),
        mods: 0,
        ranking_eligible: true,
        verification_status: "simulated_verified".to_string(),
    };
    assert!(db
        .save_score_and_update_stats_with_medals(&orig, Some(&om))
        .await
        .is_err());
    let sc_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id = ?1")
        .bind(u.id)
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(sc_cnt, 0, "A1-15: failed medal insert must roll back score");
    let st0 = db.get_user_stats(u.id, 0).await.unwrap().unwrap();
    assert_eq!(st0.playcount, 0);
    assert_eq!(st0.total_score, 0);
    assert!(medal_ids(&db, u.id).await.is_empty());

    // Clear trigger and insert legitimately
    sqlx::query("DROP TRIGGER m_fault")
        .execute(&mut ctl)
        .await
        .unwrap();
    let o = db
        .save_score_and_update_stats_with_medals(&orig, Some(&om))
        .await
        .unwrap();
    assert!(!o.duplicate);

    // Snapshot score row, stats, rank, rank history before duplicate retries (A1-18)
    let score_before: (i64, i64, String, i64, f64, String, Option<String>) = sqlx::query_as(
        "SELECT score, count_miss, grade, status, pp, verification_status, replay_hash FROM scores WHERE id = ?1",
    )
    .bind(o.score_id)
    .fetch_one(&mut ctl)
    .await
    .unwrap();
    let stats_before = db.get_user_stats(u.id, 0).await.unwrap().unwrap();
    let rank_before = db.get_global_rank(u.id, 0).await.unwrap();
    let hist_before = db.get_rank_history(u.id, 0, false).await.unwrap();

    // A1-15b: trigger abort during duplicate heal leaves zero partial medals
    sqlx::query("DELETE FROM user_medals WHERE user_id = ?1")
        .bind(u.id)
        .execute(&mut ctl)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER m_fault2 BEFORE INSERT ON user_medals WHEN NEW.medal_id = 'pp_100' BEGIN SELECT RAISE(ABORT,'medal_dup_fault'); END",
    )
    .execute(&mut ctl)
    .await
    .unwrap();
    assert!(db
        .save_score_and_update_stats_with_medals(&orig, Some(&om))
        .await
        .is_err());
    assert!(
        medal_ids(&db, u.id).await.is_empty(),
        "A1-15b: failed duplicate heal must roll back partial medal inserts"
    );
    sqlx::query("DROP TRIGGER m_fault2")
        .execute(&mut ctl)
        .await
        .unwrap();

    // A1-18: duplicate retry must not alter score row, stats, rank, or rank history
    let dup = db
        .save_score_and_update_stats_with_medals(&orig, Some(&spoofed_medals("simulated_verified")))
        .await
        .unwrap();
    assert!(dup.duplicate);
    let score_after: (i64, i64, String, i64, f64, String, Option<String>) = sqlx::query_as(
        "SELECT score, count_miss, grade, status, pp, verification_status, replay_hash FROM scores WHERE id = ?1",
    )
    .bind(o.score_id)
    .fetch_one(&mut ctl)
    .await
    .unwrap();
    assert_eq!(score_before, score_after);
    let stats_after = db.get_user_stats(u.id, 0).await.unwrap().unwrap();
    assert_eq!(stats_before.playcount, stats_after.playcount);
    assert_eq!(stats_before.total_score, stats_after.total_score);
    assert_eq!(stats_before.ranked_score, stats_after.ranked_score);
    assert!((stats_before.pp - stats_after.pp).abs() < 1e-9);
    assert_eq!(rank_before, db.get_global_rank(u.id, 0).await.unwrap());
    let hist_after = db.get_rank_history(u.id, 0, false).await.unwrap();
    assert_eq!(hist_before.len(), hist_after.len());
    assert_eq!(
        medal_ids(&db, u.id).await,
        vec!["first_pass", "pp_100", "star_4"]
    );

    // A1-16: Reopen DB, set explicit unlocked_at, verify reconcile_missing_medals preserves it
    // and never grants ineligible medals.
    sqlx::query("UPDATE user_medals SET unlocked_at = '2020-01-01 00:00:00' WHERE user_id = ?1")
        .bind(u.id)
        .execute(&mut ctl)
        .await
        .unwrap();
    drop(ctl);
    drop(db);

    let db2 = Database::connect(&url).await.unwrap();
    assert_eq!(db2.reconcile_missing_medals().await.unwrap(), 0);
    let mut ctl2 = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let ts_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT medal_id, unlocked_at FROM user_medals WHERE user_id = ?1 ORDER BY medal_id",
    )
    .bind(u.id)
    .fetch_all(&mut ctl2)
    .await
    .unwrap();
    assert_eq!(
        ts_rows,
        vec![
            ("first_pass".to_string(), "2020-01-01 00:00:00".to_string()),
            ("pp_100".to_string(), "2020-01-01 00:00:00".to_string()),
            ("star_4".to_string(), "2020-01-01 00:00:00".to_string()),
        ]
    );
    drop(ctl2);
    drop(db2);
    let _ = std::fs::remove_file(&path);
}
