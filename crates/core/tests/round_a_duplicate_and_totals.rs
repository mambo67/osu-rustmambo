//! Round A (A2 & A5 core): Failed/Passed duplicate collision & atomic total_score tests.

use std::path::PathBuf;
use std::sync::Arc;

use osu_aio_core::{Database, NewScoreInput};
use sqlx::Connection;
use tokio::sync::Barrier;

fn temp_db_path(label: &str) -> PathBuf {
    let unique = format!(
        "round_a_dup_{label}_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    std::env::temp_dir().join(unique)
}

fn make_score(
    user_id: i64,
    md5: &str,
    mode: i64,
    mods: i64,
    score: i64,
    passed: bool,
    hash: Option<&str>,
) -> NewScoreInput {
    NewScoreInput {
        user_id,
        beatmap_md5: md5.to_string(),
        mode,
        score,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: if passed { 0 } else { 1 },
        count_katu: 0,
        count_geki: 0,
        perfect: passed,
        mods,
        grade: if passed { "X" } else { "F" }.to_string(),
        accuracy: if passed { 100.0 } else { 90.0 },
        pp: if passed { 15.0 } else { 0.0 },
        passed,
        beatmap_ranked: true,
        verification_status: if !passed {
            "unverified".to_string()
        } else if mode == 0 && (mods & 128) != 0 {
            "cursor_simulated".to_string()
        } else {
            "simulated_verified".to_string()
        },
        replay_hash: hash.map(str::to_string),
    }
}

#[tokio::test]
async fn a2_01_to_05_passed_failed_quit_duplicate_matrix() {
    let path = temp_db_path("matrix");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let u = db
        .create_user("DupUser", "dup@example.com", "password123", "TH", false)
        .await
        .unwrap();

    // A2-01: Passed -> Passed identical retry = duplicate
    let m1 = "1".repeat(32);
    let o1 = db
        .save_score_and_update_stats(&make_score(u.id, &m1, 0, 0, 12000, true, Some("h-p1")))
        .await
        .unwrap();
    assert!(!o1.duplicate);
    let o1_dup = db
        .save_score_and_update_stats(&make_score(u.id, &m1, 0, 0, 12000, true, Some("h-p1")))
        .await
        .unwrap();
    assert!(o1_dup.duplicate);
    assert_eq!(o1_dup.score_id, o1.score_id);

    // A2-02: Failed -> Passed same hash MUST NOT collide!
    let m2 = "2".repeat(32);
    let f2 = db
        .save_score_and_update_stats(&make_score(u.id, &m2, 0, 0, 5000, false, Some("h-fp")))
        .await
        .unwrap();
    assert!(!f2.duplicate);
    let p2 = db
        .save_score_and_update_stats(&make_score(u.id, &m2, 0, 0, 12000, true, Some("h-fp")))
        .await
        .unwrap();
    assert!(
        !p2.duplicate,
        "A2-02: failed score must not block a subsequent passed score with the same replay hash"
    );
    assert!(p2.is_new_best);
    let rows_m2: Vec<(i64,)> =
        sqlx::query_as("SELECT status FROM scores WHERE beatmap_md5=?1 ORDER BY id")
            .bind(&m2)
            .fetch_all(&mut ctl)
            .await
            .unwrap();
    assert_eq!(
        rows_m2,
        vec![(0,), (2,)],
        "failed row must be preserved alongside passed PB"
    );

    // A2-03: Quit -> Passed same hash on RX MUST NOT collide!
    let m3 = "3".repeat(32);
    let q3 = db
        .save_score_and_update_stats(&make_score(u.id, &m3, 0, 128, 3000, false, Some("h-rx")))
        .await
        .unwrap();
    assert!(!q3.duplicate);
    let p3 = db
        .save_score_and_update_stats(&make_score(u.id, &m3, 0, 128, 3000, true, Some("h-rx")))
        .await
        .unwrap();
    assert!(
        !p3.duplicate,
        "A2-03: quit RX score must not block passed RX score"
    );

    // A2-04: Passed -> Failed same hash must not downgrade PB
    let f1 = db
        .save_score_and_update_stats(&make_score(u.id, &m1, 0, 0, 12000, false, Some("h-p1")))
        .await
        .unwrap();
    let s1_status: i64 = sqlx::query_scalar("SELECT status FROM scores WHERE id=?1")
        .bind(o1.score_id)
        .fetch_one(&mut ctl)
        .await
        .unwrap();
    assert_eq!(s1_status, 2);
    assert!(!f1.is_new_best);

    // A2-05: Failed -> Failed same hash = duplicate
    let f2_dup = db
        .save_score_and_update_stats(&make_score(u.id, &m2, 0, 0, 5000, false, Some("h-fp")))
        .await
        .unwrap();
    assert!(
        f2_dup.duplicate,
        "A2-05: repeated failed submission must deduplicate"
    );

    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a2_06_to_13_scope_mods_and_no_hash_fallback() {
    let path = temp_db_path("scope");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let u1 = db
        .create_user("ScopeA", "scopea@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let u2 = db
        .create_user("ScopeB", "scopeb@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let m1 = "4".repeat(32);
    let m2 = "5".repeat(32);

    let base = make_score(u1.id, &m1, 0, 0, 12000, true, Some("h-shared"));
    assert!(
        !db.save_score_and_update_stats(&base)
            .await
            .unwrap()
            .duplicate
    );

    // A2-06: same score/combo different hash
    let mut d = base.clone();
    d.replay_hash = Some("h-diff".into());
    assert!(!db.save_score_and_update_stats(&d).await.unwrap().duplicate);

    // A2-07: same hash different user
    let mut d = base.clone();
    d.user_id = u2.id;
    assert!(!db.save_score_and_update_stats(&d).await.unwrap().duplicate);

    // A2-08: same hash different beatmap
    let mut d = base.clone();
    d.beatmap_md5 = m2.clone();
    assert!(!db.save_score_and_update_stats(&d).await.unwrap().duplicate);

    // A2-09: same hash different mode
    let mut d = base.clone();
    d.mode = 1;
    assert!(!db.save_score_and_update_stats(&d).await.unwrap().duplicate);

    // A2-10: same replay Vanilla vs RX
    let mut d = base.clone();
    d.mods = 128;
    d.verification_status = "cursor_simulated".into();
    assert!(!db.save_score_and_update_stats(&d).await.unwrap().duplicate);

    // A2-11: same hash different relevant mods (NM vs HD=8)
    let mut d = base.clone();
    d.mods = 8;
    assert!(
        !db.save_score_and_update_stats(&d).await.unwrap().duplicate,
        "A2-11: different relevant mods must not collide as duplicate"
    );

    // A2-12: No replay_hash fallback: Failed -> Passed must NOT collide!
    let m3 = "6".repeat(32);
    let nf = make_score(u1.id, &m3, 0, 0, 12000, false, None);
    let np = make_score(u1.id, &m3, 0, 0, 12000, true, None);
    assert!(!db.save_score_and_update_stats(&nf).await.unwrap().duplicate);
    assert!(
        !db.save_score_and_update_stats(&np).await.unwrap().duplicate,
        "A2-12: no-hash failed score must not block subsequent passed score"
    );
    assert!(db.save_score_and_update_stats(&np).await.unwrap().duplicate);

    // A2-13: outside 60s window
    sqlx::query("UPDATE scores SET created_at = datetime('now','-120 seconds') WHERE beatmap_md5=?1 AND replay_hash='h-shared' AND mods=0")
        .bind(&m1)
        .execute(&mut ctl)
        .await
        .unwrap();
    assert!(
        !db.save_score_and_update_stats(&base)
            .await
            .unwrap()
            .duplicate,
        "A2-13: replay outside 60s window must not be treated as duplicate"
    );

    drop(ctl);
    drop(db);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a2_14_15_16_concurrent_barrier_10_rounds() {
    for round in 0..10 {
        let path = temp_db_path(&format!("conc-{round}"));
        let url = format!("sqlite://{}", path.display());
        let db = Database::connect(&url).await.unwrap();
        let u = db
            .create_user("ConcU", "concu@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let md5 = "7".repeat(32);

        // A2-14: 4 concurrent identical Passed submissions
        let b1 = Arc::new(Barrier::new(4));
        let mut tasks = Vec::new();
        for _ in 0..4 {
            let d = db.clone();
            let b = b1.clone();
            let inp = make_score(u.id, &md5, 0, 0, 12000, true, Some("h-conc-pass"));
            tasks.push(tokio::spawn(async move {
                b.wait().await;
                d.save_score_and_update_stats(&inp).await.unwrap()
            }));
        }
        let mut inserted = 0;
        let mut dups = 0;
        for t in tasks {
            if t.await.unwrap().duplicate {
                dups += 1;
            } else {
                inserted += 1;
            }
        }
        assert_eq!((inserted, dups), (1, 3), "round {round} A2-14");

        // A2-15: concurrent Failed + Passed with same hash
        let md5_fp = "8".repeat(32);
        let b2 = Arc::new(Barrier::new(2));
        let (d_f, d_p) = (db.clone(), db.clone());
        let (b_f, b_p) = (b2.clone(), b2.clone());
        let md5_f = md5_fp.clone();
        let md5_p = md5_fp.clone();
        let tf = tokio::spawn(async move {
            b_f.wait().await;
            d_f.save_score_and_update_stats(&make_score(
                u.id,
                &md5_f,
                0,
                0,
                12000,
                false,
                Some("h-race-fp"),
            ))
            .await
            .unwrap()
        });
        let tp = tokio::spawn(async move {
            b_p.wait().await;
            d_p.save_score_and_update_stats(&make_score(
                u.id,
                &md5_p,
                0,
                0,
                12000,
                true,
                Some("h-race-fp"),
            ))
            .await
            .unwrap()
        });
        let rf = tf.await.unwrap();
        let rp = tp.await.unwrap();
        assert!(
            !rf.duplicate && !rp.duplicate,
            "round {round} A2-15: rf={rf:?} rp={rp:?}"
        );

        drop(db);
        let _ = std::fs::remove_file(&path);
    }
}
