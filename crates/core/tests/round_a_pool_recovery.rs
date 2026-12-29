//! Round A (A1): SQLite transaction pool recovery & cancellation regression tests.
//!
//! Note (Round A.1): The trigger tests below use `RAISE(ROLLBACK, ...)` which yields
//! SQLite error code `1811` (`SQLITE_CONSTRAINT_TRIGGER`), NOT genuine `SQLITE_FULL`
//! (error code `13`). Genuine `SQLITE_FULL` tests via `PRAGMA max_page_count` live in
//! `crates/core/src/db/tests.rs`.

use std::path::PathBuf;
use std::time::Duration;

use osu_aio_core::{Database, NewScoreInput};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::Connection;

fn temp_db_path(label: &str) -> PathBuf {
    let unique = format!(
        "round_a_pool_{label}_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    std::env::temp_dir().join(unique)
}

fn score_input(user_id: i64, md5: &str, mods: i64, hash: &str, score: i64) -> NewScoreInput {
    NewScoreInput {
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
        pp: 12.5,
        passed: true,
        beatmap_ranked: true,
        verification_status: if (mods & 128) != 0 {
            "cursor_simulated".to_string()
        } else {
            "simulated_verified".to_string()
        },
        replay_hash: Some(hash.to_string()),
    }
}

async fn check_integrity_and_fk(conn: &mut sqlx::SqliteConnection) {
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        integrity, "ok",
        "SQLite integrity_check failed: {integrity}"
    );
    let fk_errors: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    assert!(
        fk_errors.is_empty(),
        "foreign_key_check failed: {fk_errors:?}"
    );
}

#[tokio::test]
async fn a1_01_02_03_commit_explicit_rollback_and_drop() {
    let path = temp_db_path("basic");
    let url = format!("sqlite://{}", path.display());
    let opt = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opt)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE items(id INTEGER PRIMARY KEY, v TEXT)")
        .execute(&pool)
        .await
        .unwrap();

    // A1-01 Normal commit
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    sqlx::query("INSERT INTO items VALUES(1, 'ok')")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // A1-02 Explicit rollback
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    sqlx::query("INSERT INTO items VALUES(2, 'rb')")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();

    // A1-03 Rollback on drop
    {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        sqlx::query("INSERT INTO items VALUES(3, 'drop')")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    pool.close().await;

    let mut conn = sqlx::SqliteConnection::connect(&url).await.unwrap();
    check_integrity_and_fk(&mut conn).await;
    drop(conn);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a1_04_05_06_cancellations_10_rounds() {
    let path = temp_db_path("cancel");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut holder = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let user = db
        .create_user(
            "CancelUser",
            "cancel@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    let md5 = "a".repeat(32);

    // A1-04: 10 rounds cancel while waiting for writer lock
    for r in 0..10 {
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut holder)
            .await
            .unwrap();
        let db_c = db.clone();
        let inp = score_input(user.id, &md5, 0, &format!("wait-{r}"), 1000);
        let handle = tokio::spawn(async move { db_c.save_score_and_update_stats(&inp).await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!handle.is_finished());
        handle.abort();
        assert!(handle.await.unwrap_err().is_cancelled());
        sqlx::query("ROLLBACK").execute(&mut holder).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
            .fetch_one(&mut holder)
            .await
            .unwrap();
        assert_eq!(
            cnt, 0,
            "cancelled writer wait must leave 0 scores (round {r})"
        );
    }

    // Subsequent valid write succeeds
    let out = db
        .save_score_and_update_stats(&score_input(user.id, &md5, 0, "after-cancel", 5000))
        .await
        .unwrap();
    assert!(!out.duplicate);

    // A1-05/06: cancel after BEGIN IMMEDIATE and after INSERT before COMMIT (10 rounds)
    let opt = SqliteConnectOptions::new()
        .filename(&path)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opt)
        .await
        .unwrap();
    sqlx::query("CREATE TABLE cancel_probe(id INTEGER PRIMARY KEY, v BLOB)")
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..10 {
        let (tx_ready, rx_ready) = tokio::sync::oneshot::channel();
        let p = pool.clone();
        let j = tokio::spawn(async move {
            let mut tx = p.begin_with("BEGIN IMMEDIATE").await.unwrap();
            sqlx::query("INSERT INTO cancel_probe VALUES(1, zeroblob(16))")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx_ready.send(()).unwrap();
            std::future::pending::<()>().await;
            tx.commit().await.unwrap();
        });
        rx_ready.await.unwrap();
        j.abort();
        assert!(j.await.unwrap_err().is_cancelled());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cancel_probe")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rows, 0);
    }
    pool.close().await;

    check_integrity_and_fk(&mut holder).await;
    drop(holder);
    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a1_07_08_abort_control_vs_implicit_rollback() {
    let path = temp_db_path("rollback");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let user = db
        .create_user("RbUser", "rb@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "b".repeat(32);

    // A1-07: RAISE(ABORT) control must leave pool healthy (24/24 succeed)
    sqlx::query("CREATE TRIGGER fault_abort BEFORE INSERT ON scores BEGIN SELECT RAISE(ABORT,'a1_abort'); END")
        .execute(&mut ctl)
        .await
        .unwrap();
    assert!(db
        .save_score_and_update_stats(&score_input(user.id, &md5, 0, "ab0", 1000))
        .await
        .is_err());
    sqlx::query("DROP TRIGGER fault_abort")
        .execute(&mut ctl)
        .await
        .unwrap();
    for i in 0..24 {
        let res = db
            .save_score_and_update_stats(&score_input(
                user.id,
                &md5,
                0,
                &format!("ab-{i}"),
                1000 + i,
            ))
            .await;
        assert!(res.is_ok(), "after ABORT write {i} failed: {res:?}");
    }

    // A1-08: RAISE(ROLLBACK) triggers implicit SQLite rollback; pool MUST discard/replace
    // the poisoned connection so all 24 subsequent writes succeed with zero errors.
    sqlx::query(
        "CREATE TRIGGER fault_rb BEFORE INSERT ON scores BEGIN SELECT RAISE(ROLLBACK,'a1_rb'); END",
    )
    .execute(&mut ctl)
    .await
    .unwrap();
    assert!(db
        .save_score_and_update_stats(&score_input(user.id, &md5, 0, "rb0", 1000))
        .await
        .is_err());
    sqlx::query("DROP TRIGGER fault_rb")
        .execute(&mut ctl)
        .await
        .unwrap();

    let mut failures = Vec::new();
    for i in 0..24 {
        if let Err(e) = db
            .save_score_and_update_stats(&score_input(
                user.id,
                &md5,
                0,
                &format!("rb-{i}"),
                2000 + i,
            ))
            .await
        {
            failures.push((i, e.to_string()));
        }
    }
    check_integrity_and_fk(&mut ctl).await;
    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
    assert!(
        failures.is_empty(),
        "A1-08 pool poisoned after RAISE(ROLLBACK): {}/24 errors, first={:?}",
        failures.len(),
        failures.first()
    );
}

#[tokio::test]
async fn a1_09_10_raise_rollback_trigger_recovery() {
    let path = temp_db_path("full");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let _user = db
        .create_user("FullUser", "full@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "c".repeat(32);

    // Negative control (Round A.1 A2-01): RAISE(ROLLBACK, 'database or disk is full')
    // yields SQLite error code 1811 (SQLITE_CONSTRAINT_TRIGGER), NOT 13 (SQLITE_FULL).
    let full_path = temp_db_path("full_page");
    let full_url = format!("sqlite://{}", full_path.display());
    let full_db = Database::connect(&full_url).await.unwrap();
    let mut full_ctl = sqlx::SqliteConnection::connect(&full_url).await.unwrap();
    let _ = full_db
        .create_user("FullU2", "full2@example.com", "password123", "TH", false)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER full_rb BEFORE INSERT ON scores BEGIN SELECT RAISE(ROLLBACK, 'database or disk is full'); END",
    )
    .execute(&mut full_ctl)
    .await
    .unwrap();
    let trigger_err = full_db
        .save_score_and_update_stats(&score_input(2, &md5, 0, "full-hit", 1000))
        .await
        .unwrap_err();
    match &trigger_err {
        osu_aio_core::CoreError::Database(sqlx::Error::Database(db_err)) => {
            assert_eq!(
                db_err.code().as_deref(),
                Some("1811"),
                "RAISE(ROLLBACK) must report SQLITE_CONSTRAINT_TRIGGER (1811), not SQLITE_FULL (13)"
            );
            assert_ne!(db_err.code().as_deref(), Some("13"));
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
    sqlx::query("DROP TRIGGER full_rb")
        .execute(&mut full_ctl)
        .await
        .unwrap();
    let mut errs = 0;
    for i in 0..12 {
        if full_db
            .save_score_and_update_stats(&score_input(
                2,
                &md5,
                0,
                &format!("full-ok-{i}"),
                1000 + i,
            ))
            .await
            .is_err()
        {
            errs += 1;
        }
    }
    check_integrity_and_fk(&mut full_ctl).await;
    drop(full_ctl);
    drop(full_db);
    let _ = std::fs::remove_file(&full_path);
    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
    assert_eq!(
        errs, 0,
        "A1-09/10 Database pool failed to recover after RAISE(ROLLBACK) trigger: {errs}/12"
    );
}

#[tokio::test]
async fn a1_12_13_14_15_16_17_18_repeated_faults_and_concurrent_tx() {
    let path = temp_db_path("multi");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let owner = db
        .create_user("OwnerA1", "ownera1@example.com", "password123", "TH", true)
        .await
        .unwrap();
    let user = db
        .create_user("MultiA1", "multia1@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "d".repeat(32);

    // 10 repeated failure + recovery rounds (A1-13 & A1-18)
    for round in 0..10 {
        sqlx::query(
            "CREATE TRIGGER rep_rb BEFORE INSERT ON scores BEGIN SELECT RAISE(ROLLBACK,'rep'); END",
        )
        .execute(&mut ctl)
        .await
        .unwrap();
        let err = db
            .save_score_and_update_stats(&score_input(
                user.id,
                &md5,
                0,
                &format!("fail-{round}"),
                1000,
            ))
            .await;
        assert!(err.is_err());
        sqlx::query("DROP TRIGGER rep_rb")
            .execute(&mut ctl)
            .await
            .unwrap();

        // Immediately run Vanilla + RX + Admin tx in parallel after recovery
        let db1 = db.clone();
        let db2 = db.clone();
        let db3 = db.clone();
        let m1 = md5.clone();
        let m2 = md5.clone();
        let (r1, r2, r3) = tokio::join!(
            async move {
                db1.save_score_and_update_stats(&score_input(
                    user.id,
                    &m1,
                    0,
                    &format!("van-{round}"),
                    1000 + round,
                ))
                .await
            },
            async move {
                db2.save_score_and_update_stats(&score_input(
                    user.id,
                    &m2,
                    128,
                    &format!("rx-{round}"),
                    1000 + round,
                ))
                .await
            },
            async move {
                db3.set_user_restricted_atomic(owner.id, user.id, round % 2 == 1, "qa")
                    .await
            }
        );
        assert!(r1.is_ok(), "round {round} vanilla failed: {r1:?}");
        assert!(r2.is_ok(), "round {round} rx failed: {r2:?}");
        assert!(r3.is_ok(), "round {round} admin tx failed: {r3:?}");
    }

    // Ensure beatmap status=2 for apply_pp_recalc check (A1-16)
    sqlx::query("INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator,mode,status,stars,bpm,max_combo) VALUES(1,1,?,'T','A','V','C',0,2,2.0,120,10)")
        .bind(&md5)
        .execute(&mut ctl)
        .await
        .unwrap();
    let applied = db.apply_pp_recalc(&md5, &[(1, 15.0)]).await.unwrap();
    assert!(applied);

    check_integrity_and_fk(&mut ctl).await;
    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a1_11_single_connection_pool_raise_rollback_recovery() {
    let path = temp_db_path("single_conn");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect_with_max_connections(&url, 1)
        .await
        .unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let user = db
        .create_user(
            "SingleA1",
            "singlea1@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    let md5 = "e".repeat(32);

    sqlx::query(
        "CREATE TRIGGER s_rb BEFORE INSERT ON scores BEGIN SELECT RAISE(ROLLBACK,'s_rb'); END",
    )
    .execute(&mut ctl)
    .await
    .unwrap();
    assert!(db
        .save_score_and_update_stats(&score_input(user.id, &md5, 0, "s-fail", 1000))
        .await
        .is_err());
    sqlx::query("DROP TRIGGER s_rb")
        .execute(&mut ctl)
        .await
        .unwrap();

    for i in 0..12 {
        let res = db
            .save_score_and_update_stats(&score_input(
                user.id,
                &md5,
                0,
                &format!("s-ok-{i}"),
                1000 + i,
            ))
            .await;
        assert!(
            res.is_ok(),
            "A1-11 single-conn pool failed on write {i}: {res:?}"
        );
    }

    check_integrity_and_fk(&mut ctl).await;
    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
}
