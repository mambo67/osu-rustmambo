//! Round B (B3): Startup medal reconciliation correctness, boundary, idempotency,
//! fault-recovery, cancellation, and zero-write regression tests.

use std::path::PathBuf;
use std::time::Duration;

use osu_aio_core::{BeatmapRecord, Database, NewScoreInput};
use sqlx::Connection;

fn temp_db_path(label: &str) -> PathBuf {
    let unique = format!(
        "round_b_medal_rec_{label}_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    std::env::temp_dir().join(unique)
}

async fn seed_beatmap(db: &Database, id: i64, md5: &str, mode: i64, status: i64, stars: f64) {
    db.upsert_beatmap(&BeatmapRecord {
        id,
        set_id: id,
        md5: md5.to_string(),
        title: format!("B3 Map {id}"),
        artist: "QA".to_string(),
        version: "Diff".to_string(),
        creator: "Mapper".to_string(),
        mode,
        status,
        stars,
        bpm: 120.0,
        max_combo: 100,
    })
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
fn score_in(
    user_id: i64,
    md5: &str,
    mode: i64,
    mods: i64,
    score: i64,
    count_miss: i64,
    grade: &str,
    pp: f64,
    passed: bool,
    ranked: bool,
    verification_status: &str,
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
        beatmap_ranked: ranked,
        verification_status: verification_status.to_string(),
        replay_hash: None,
    }
}

async fn user_medals(conn: &mut sqlx::SqliteConnection, user_id: i64) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT medal_id, unlocked_at FROM user_medals WHERE user_id = ?1 ORDER BY medal_id",
    )
    .bind(user_id)
    .fetch_all(conn)
    .await
    .unwrap()
}

fn cleanup_db(path: &PathBuf) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

#[tokio::test]
async fn b3_01_to_10_16_to_19_22_23_29_correctness_preservation_and_zero_writes() {
    let path = temp_db_path("core");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();

    // B3-01: Empty DB
    assert_eq!(db.reconcile_missing_medals().await.unwrap(), 0);

    let u1 = db
        .create_user("B3U1", "b3u1@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let u2 = db
        .create_user("B3U2", "b3u2@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let u_res = db
        .create_user("B3Res", "b3res@example.com", "password123", "TH", false)
        .await
        .unwrap();
    db.set_user_restricted(u_res.id, true).await.unwrap();

    let m0 = "0".repeat(32);
    let m1 = "1".repeat(32);
    let m2 = "2".repeat(32);
    let m3 = "3".repeat(32);
    seed_beatmap(&db, 1, &m0, 0, 2, 5.2).await;
    seed_beatmap(&db, 2, &m1, 1, 2, 4.1).await;
    seed_beatmap(&db, 3, &m2, 2, 5, 3.0).await; // Loved (unranked)
    seed_beatmap(&db, 4, &m3, 3, 2, 6.3).await;

    // B3-02..06: multiple users, all 4 modes, Vanilla + RX mixed (without awarding medals initially)
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u1.id,
            &m0,
            0,
            8,
            1000,
            0,
            "X",
            250.0,
            true,
            true,
            "simulated_verified",
        ),
        None,
    )
    .await
    .unwrap();
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u1.id,
            &m0,
            0,
            128,
            1001,
            1,
            "S",
            120.0,
            true,
            true,
            "cursor_simulated",
        ),
        None,
    )
    .await
    .unwrap();
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u1.id,
            &m1,
            1,
            0,
            1002,
            1,
            "A",
            50.0,
            true,
            true,
            "structural_only",
        ),
        None,
    )
    .await
    .unwrap();
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u2.id,
            &m2,
            2,
            0,
            1003,
            0,
            "S",
            350.0,
            true,
            false,
            "simulated_verified",
        ),
        None,
    )
    .await
    .unwrap();
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u2.id,
            &m3,
            3,
            16,
            1004,
            2,
            "B",
            310.0,
            true,
            true,
            "simulated_verified",
        ),
        None,
    )
    .await
    .unwrap();

    // B3-16, B3-17: failed, unverified, prohibited mod -> must earn NOTHING
    let u_bad = db
        .create_user("B3Bad", "b3bad@example.com", "password123", "TH", false)
        .await
        .unwrap();
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u_bad.id,
            &m0,
            0,
            0,
            100,
            5,
            "F",
            0.0,
            false,
            true,
            "simulated_verified",
        ),
        None,
    )
    .await
    .unwrap();
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u_bad.id,
            &m0,
            0,
            0,
            200,
            0,
            "X",
            350.0,
            true,
            true,
            "unverified",
        ),
        None,
    )
    .await
    .unwrap();
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u_bad.id,
            &m0,
            0,
            1 << 11,
            300,
            0,
            "X",
            350.0,
            true,
            true,
            "simulated_verified",
        ),
        None,
    )
    .await
    .unwrap();

    // B3-18: restricted user with eligible score keeps existing business rule
    db.save_score_and_update_stats_with_medals(
        &score_in(
            u_res.id,
            &m1,
            1,
            0,
            500,
            1,
            "A",
            10.0,
            true,
            true,
            "structural_only",
        ),
        None,
    )
    .await
    .unwrap();

    // B3-07, B3-08: pre-seed existing medal with explicit unlocked_at timestamp
    sqlx::query("INSERT INTO user_medals(user_id, medal_id, unlocked_at) VALUES(?1, 'first_pass', '2020-01-01 00:00:00')")
        .bind(u1.id)
        .execute(&mut ctl)
        .await
        .unwrap();

    // Snapshot unrelated tables before reconciliation (B3-23)
    let scores_before: Vec<(i64, i64, f64, i64)> =
        sqlx::query_as("SELECT id, score, pp, status FROM scores ORDER BY id")
            .fetch_all(&mut ctl)
            .await
            .unwrap();
    let stats_before: Vec<(i64, i64, i64, i64, f64)> = sqlx::query_as(
        "SELECT user_id, mode, playcount, total_score, pp FROM user_stats ORDER BY user_id, mode",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    let rx_before: Vec<(i64, i64, i64, f64)> = sqlx::query_as(
        "SELECT user_id, playcount, total_score, pp FROM user_stats_rx ORDER BY user_id",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();

    let inserted = db.reconcile_missing_medals().await.unwrap();
    assert!(inserted > 0);

    // Check u1 exact medals + preserved timestamp on first_pass
    let m_u1 = user_medals(&mut ctl, u1.id).await;
    let ids_u1: Vec<&str> = m_u1.iter().map(|(id, _)| id.as_str()).collect();
    // u1 earned: first_pass, full_combo, mod_master, pp_100, pp_200, rx_starter, ss_rank, star_4, star_5
    // (structural_only on m1 is NOT ranking_eligible so no extra pp medals)
    assert_eq!(
        ids_u1,
        vec![
            "first_pass",
            "full_combo",
            "mod_master",
            "pp_100",
            "pp_200",
            "rx_starter",
            "ss_rank",
            "star_4",
            "star_5"
        ]
    );
    let fp_ts = m_u1
        .iter()
        .find(|(id, _)| id == "first_pass")
        .unwrap()
        .1
        .as_str();
    assert_eq!(
        fp_ts, "2020-01-01 00:00:00",
        "B3-08: unlocked_at must be preserved"
    );

    // Check u2: Loved map does NOT earn pp_300; m3 (6.3*, ranked, HD/HR) earns pp_100/200/300, star_4/5/6, mod_master
    let m_u2 = user_medals(&mut ctl, u2.id).await;
    let ids_u2: Vec<&str> = m_u2.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(
        ids_u2,
        vec![
            "first_pass",
            "full_combo",
            "mod_master",
            "pp_100",
            "pp_200",
            "pp_300",
            "star_4",
            "star_5",
            "star_6"
        ]
    );
    // B3-16/17: bad user earned 0
    assert!(user_medals(&mut ctl, u_bad.id).await.is_empty());
    // B3-18: restricted user retains structural_only first_pass + star_4
    let ids_res: Vec<String> = user_medals(&mut ctl, u_res.id)
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids_res, vec!["first_pass", "star_4"]);

    // B3-23: zero unintended score/stat mutations
    let scores_after: Vec<(i64, i64, f64, i64)> =
        sqlx::query_as("SELECT id, score, pp, status FROM scores ORDER BY id")
            .fetch_all(&mut ctl)
            .await
            .unwrap();
    let stats_after: Vec<(i64, i64, i64, i64, f64)> = sqlx::query_as(
        "SELECT user_id, mode, playcount, total_score, pp FROM user_stats ORDER BY user_id, mode",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    let rx_after: Vec<(i64, i64, i64, f64)> = sqlx::query_as(
        "SELECT user_id, playcount, total_score, pp FROM user_stats_rx ORDER BY user_id",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    assert_eq!(scores_before, scores_after);
    assert_eq!(stats_before, stats_after);
    assert_eq!(rx_before, rx_after);

    // B3-29: zero writes when nothing is missing (install abort trigger on INSERT/UPDATE/DELETE)
    sqlx::query("CREATE TRIGGER no_ins BEFORE INSERT ON user_medals BEGIN SELECT RAISE(ABORT,'unexpected_insert'); END")
        .execute(&mut ctl)
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER no_upd BEFORE UPDATE ON user_medals BEGIN SELECT RAISE(ABORT,'unexpected_update'); END")
        .execute(&mut ctl)
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER no_del BEFORE DELETE ON user_medals BEGIN SELECT RAISE(ABORT,'unexpected_delete'); END")
        .execute(&mut ctl)
        .await
        .unwrap();
    assert_eq!(db.reconcile_missing_medals().await.unwrap(), 0);
    for trig in ["no_ins", "no_upd", "no_del"] {
        sqlx::query(&format!("DROP TRIGGER {trig}"))
            .execute(&mut ctl)
            .await
            .unwrap();
    }

    // B3-19: Idempotent restart x3
    drop(ctl);
    drop(db);
    for _ in 0..3 {
        let d = Database::connect(&url).await.unwrap();
        assert_eq!(d.reconcile_missing_medals().await.unwrap(), 0);
        drop(d);
    }

    // B3-22: integrity & FK checks
    let mut chk = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let ic: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut chk)
        .await
        .unwrap();
    assert_eq!(ic, "ok");
    let fk: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&mut chk)
        .await
        .unwrap();
    assert!(fk.is_empty(), "FK errors: {fk:?}");
    let fp_ts_final = user_medals(&mut chk, u1.id)
        .await
        .into_iter()
        .find(|(id, _)| id == "first_pass")
        .unwrap()
        .1;
    assert_eq!(fp_ts_final, "2020-01-01 00:00:00");

    drop(chk);
    cleanup_db(&path);
}

#[tokio::test]
async fn b3_11_to_15_boundaries_sparse_ids_and_deleted_rows() {
    for count in [499_i64, 500, 501, 1500] {
        let path = temp_db_path(&format!("bound_{count}"));
        let url = format!("sqlite://{}", path.display());
        let db = Database::connect(&url).await.unwrap();
        let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
        let md5 = "a".repeat(32);
        seed_beatmap(&db, 10, &md5, 0, 2, 4.2).await;

        let mut tx = sqlx::Connection::begin(&mut ctl).await.unwrap();
        for i in 1..=count {
            let username = format!("U{i}");
            sqlx::query(
                "INSERT INTO users(id,username,safe_name,email,password_hash,privileges,country,restricted) \
                 VALUES(?1,?2,?3,?4,'!locked!',1,'TH',0)",
            )
            .bind(1 + i)
            .bind(&username)
            .bind(username.to_lowercase())
            .bind(format!("u{i}@example.com"))
            .execute(&mut *tx)
            .await
            .unwrap();
            // Sparse score IDs with gaps & deleted rows simulation
            let sid = i * 7 + if i == count { 100_000 } else { 0 };
            sqlx::query(
                "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
                 count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
                 VALUES(?1,?2,?3,0,10000,10,10,0,0,0,0,0,1,0,'S',100.0,150.0,2,'simulated_verified')",
            )
            .bind(sid)
            .bind(1 + i)
            .bind(&md5)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();

        // Each user earns first_pass, full_combo, pp_100, star_4 => 4 medals
        let inserted = db.reconcile_missing_medals().await.unwrap();
        assert_eq!(
            inserted as i64,
            count * 4,
            "count={count}: wrong medal count"
        );
        assert_eq!(
            db.reconcile_missing_medals().await.unwrap(),
            0,
            "count={count}: not idempotent"
        );

        drop(ctl);
        drop(db);
        cleanup_db(&path);
    }
}

#[tokio::test]
async fn b3_20_21_fault_retry_and_cancellation() {
    let path = temp_db_path("fault_cancel");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let md5 = "c".repeat(32);
    seed_beatmap(&db, 20, &md5, 0, 2, 4.5).await;

    let mut tx = sqlx::Connection::begin(&mut ctl).await.unwrap();
    for i in 1..=1200_i64 {
        let username = format!("C{i}");
        sqlx::query(
            "INSERT INTO users(id,username,safe_name,email,password_hash,privileges,country,restricted) \
             VALUES(?1,?2,?3,?4,'!locked!',1,'TH',0)",
        )
        .bind(1 + i)
        .bind(&username)
        .bind(username.to_lowercase())
        .bind(format!("c{i}@example.com"))
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
             count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
             VALUES(?1,?2,?3,0,10000,10,10,0,0,0,0,0,1,0,'S',100.0,110.0,2,'simulated_verified')",
        )
        .bind(i)
        .bind(1 + i)
        .bind(&md5)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    // B3-20: inject failure mid-way through user 700 -> retry must complete exact set
    sqlx::query(
        "CREATE TRIGGER b3_mid_fault BEFORE INSERT ON user_medals WHEN NEW.user_id = 701 \
         BEGIN SELECT RAISE(ABORT,'b3_fault'); END",
    )
    .execute(&mut ctl)
    .await
    .unwrap();
    assert!(db.reconcile_missing_medals().await.is_err());
    sqlx::query("DROP TRIGGER b3_mid_fault")
        .execute(&mut ctl)
        .await
        .unwrap();

    let retry_inserted = db.reconcile_missing_medals().await.unwrap();
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_medals")
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(
        total,
        1200 * 4,
        "retry_inserted={retry_inserted}, total={total}"
    );
    assert_eq!(db.reconcile_missing_medals().await.unwrap(), 0);

    // B3-21: clear and repeatedly abort reconcile_missing_medals mid-flight, then finish cleanly
    sqlx::query("DELETE FROM user_medals")
        .execute(&mut ctl)
        .await
        .unwrap();
    for delay_ms in [0_u64, 1, 2, 5, 10] {
        let d = db.clone();
        let h = tokio::spawn(async move { d.reconcile_missing_medals().await });
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        h.abort();
        let _ = h.await;
    }
    // Connection pool must remain healthy and complete cleanly
    let _ = db.reconcile_missing_medals().await.unwrap();
    let total_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_medals")
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(total_after, 1200 * 4);
    let ic: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(ic, "ok");
    let fk: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&mut ctl)
        .await
        .unwrap();
    assert!(fk.is_empty());

    drop(ctl);
    drop(db);
    cleanup_db(&path);
}

#[tokio::test]
async fn b1_5_perf05_and_perf06_medal_reconciliation_parity() {
    // PERF05: few users (50) with many scores (2,500) -> tests repeat-user lookup & timestamp preservation
    // PERF06: many users (2,500) with 1 score each -> tests wide user set & idempotency
    for (label, user_count, score_count) in [
        ("perf05_few_users", 50_i64, 2500_i64),
        ("perf06_many_users", 2500_i64, 2500_i64),
    ] {
        let path = temp_db_path(label);
        let url = format!("sqlite://{}", path.display());
        let db = Database::connect(&url).await.unwrap();
        let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
        let md5 = "d".repeat(32);
        seed_beatmap(&db, 50, &md5, 0, 2, 4.5).await;

        let mut tx = sqlx::Connection::begin(&mut ctl).await.unwrap();
        for u in 0..user_count {
            let uid = 2 + u;
            let name = format!("P{u}");
            sqlx::query(
                "INSERT INTO users(id,username,safe_name,email,password_hash,privileges,country,restricted) \
                 VALUES(?1,?2,?3,?4,'!locked!',1,'TH',0)",
            )
            .bind(uid)
            .bind(&name)
            .bind(name.to_lowercase())
            .bind(format!("p{u}@example.com"))
            .execute(&mut *tx)
            .await
            .unwrap();
            if u < user_count - 5 {
                sqlx::query(
                    "INSERT INTO user_medals(user_id,medal_id,unlocked_at) VALUES(?1,'first_pass','2022-02-02 00:00:00')",
                )
                .bind(uid)
                .execute(&mut *tx)
                .await
                .unwrap();
            }
        }
        for i in 0..score_count {
            let uid = 2 + (i % user_count);
            let is_rx = i % 5 == 0;
            let mods = if is_rx { 128 } else { 8 };
            let ver = if is_rx {
                "cursor_simulated"
            } else {
                "simulated_verified"
            };
            sqlx::query(
                "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
                 count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
                 VALUES(?1,?2,0,?3,10,10,0,0,0,0,0,1,?4,'S',100.0,120.0,2,?5)",
            )
            .bind(uid)
            .bind(&md5)
            .bind(10000 + i)
            .bind(mods)
            .bind(ver)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();

        let _ = db.reconcile_missing_medals().await.unwrap();
        assert_eq!(
            db.reconcile_missing_medals().await.unwrap(),
            0,
            "{label}: not idempotent"
        );
        let preserved: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_medals WHERE unlocked_at='2022-02-02 00:00:00'",
        )
        .fetch_one(&mut ctl)
        .await
        .unwrap();
        assert_eq!(preserved, user_count - 5, "{label}: unlocked_at lost");
        // Every user gets first_pass, full_combo, pp_100, star_4 + either rx_starter or mod_master
        // (since 5 divides 50, each user gets only RX or only HD => 5 medals per user).
        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_medals")
            .fetch_one(&mut ctl)
            .await
            .unwrap();
        assert_eq!(total, user_count * 5, "{label}: unexpected medal count");

        drop(ctl);
        drop(db);
        cleanup_db(&path);
    }
}

#[tokio::test]
async fn b11_4_single_user_mixed_vanilla_and_rx_medal_parity() {
    // Regression fixture ensuring every single user has BOTH Vanilla HD and RX scores
    // (avoiding modulo-based separation where users only ever hold one ruleset).
    let path = temp_db_path("b11_4_mixed");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let md5 = "b".repeat(32);
    seed_beatmap(&db, 60, &md5, 0, 2, 4.5).await;

    let user_count = 20_i64;
    let mut tx = sqlx::Connection::begin(&mut ctl).await.unwrap();
    for u in 0..user_count {
        let uid = 2 + u;
        let name = format!("Mix{u}");
        sqlx::query(
            "INSERT INTO users(id,username,safe_name,email,password_hash,privileges,country,restricted) \
             VALUES(?1,?2,?3,?4,'!locked!',1,'TH',0)",
        )
        .bind(uid)
        .bind(&name)
        .bind(name.to_lowercase())
        .bind(format!("mix{u}@example.com"))
        .execute(&mut *tx)
        .await
        .unwrap();
        // Round 0: Vanilla HD SS (earns first_pass, full_combo, mod_master, pp_100, ss_rank, star_4)
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
             count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
             VALUES(?1,?2,0,?3,10,10,0,0,0,0,0,1,8,'X',100.0,120.0,2,'simulated_verified')",
        )
        .bind(uid)
        .bind(&md5)
        .bind(10000 + u)
        .execute(&mut *tx)
        .await
        .unwrap();
        // Round 1: Relax S (adds rx_starter)
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
             count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
             VALUES(?1,?2,0,?3,10,10,0,0,0,0,0,1,128,'S',100.0,120.0,2,'cursor_simulated')",
        )
        .bind(uid)
        .bind(&md5)
        .bind(20000 + u)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let inserted = db
        .reconcile_missing_medals_with_stats(7, 3)
        .await
        .unwrap()
        .inserted;
    assert_eq!(inserted as i64, user_count * 7);
    let expected = vec![
        "first_pass",
        "full_combo",
        "mod_master",
        "pp_100",
        "rx_starter",
        "ss_rank",
        "star_4",
    ];
    for u in 0..user_count {
        let uid = 2 + u;
        let ids: Vec<String> = user_medals(&mut ctl, uid)
            .await
            .into_iter()
            .map(|(m, _)| m)
            .collect();
        assert_eq!(ids, expected, "mixed-mode mismatch for uid={uid}");
    }
    assert_eq!(db.reconcile_missing_medals().await.unwrap(), 0);

    drop(ctl);
    drop(db);
    cleanup_db(&path);
}
