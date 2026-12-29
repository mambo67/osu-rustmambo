//! Round B.1.1 (B1.1-1): Permanent G01–G29 grade normalization & reconciliation tests.
//!
//! Expected medal sets are derived independently from the medal catalog rules and
//! Rust `str::trim()` + ASCII case-insensitive SS/SSH matching — never by calling
//! the production grade helper itself.

use std::collections::BTreeMap;
use std::path::PathBuf;

use osu_aio_core::medals::{evaluate_medals, MedalScoreInput};
use osu_aio_core::{BeatmapRecord, Database};
use sqlx::Connection;

fn temp_db_path(label: &str) -> PathBuf {
    let unique = format!(
        "round_b11_grade_{label}_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    std::env::temp_dir().join(unique)
}

fn cleanup_db(path: &PathBuf) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

async fn seed_beatmap(db: &Database, md5: &str) {
    db.upsert_beatmap(&BeatmapRecord {
        id: 7001,
        set_id: 7001,
        md5: md5.to_string(),
        title: "B11 Grade Song".to_string(),
        artist: "QA".to_string(),
        version: "Insane".to_string(),
        creator: "Mapper".to_string(),
        mode: 0,
        status: 2,
        stars: 4.5,
        bpm: 140.0,
        max_combo: 100,
    })
    .await
    .unwrap();
}

async fn insert_user(conn: &mut sqlx::SqliteConnection, uid: i64, name: &str) {
    sqlx::query(
        "INSERT INTO users(id,username,safe_name,email,password_hash,privileges,country,restricted) \
         VALUES(?1,?2,?3,?4,'!locked!',1,'TH',0)",
    )
    .bind(uid)
    .bind(name)
    .bind(name.to_lowercase())
    .bind(format!("{}@example.org", name.to_lowercase()))
    .execute(conn)
    .await
    .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn insert_raw_score(
    conn: &mut sqlx::SqliteConnection,
    sid: i64,
    uid: i64,
    md5: &str,
    mods: i64,
    count_miss: i64,
    grade: &str,
    pp: f64,
    status: i64,
    ver: &str,
) {
    sqlx::query(
        "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
         count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
         VALUES(?1,?2,?3,0,10000,50,50,0,0,?4,0,0,1,?5,?6,100.0,?7,?8,?9)",
    )
    .bind(sid)
    .bind(uid)
    .bind(md5)
    .bind(count_miss)
    .bind(mods)
    .bind(grade)
    .bind(pp)
    .bind(status)
    .bind(ver)
    .execute(conn)
    .await
    .unwrap();
}

struct GradeCase {
    id: &'static str,
    grade: &'static str,
    mods: i64,
    count_miss: i64,
    pp: f64,
    status: i64,
    ver: &'static str,
    expected: &'static [&'static str],
}

fn g01_to_g26_cases() -> Vec<GradeCase> {
    vec![
        GradeCase {
            id: "G01_X",
            grade: "X",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G02_XH",
            grade: "XH",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G03_SS",
            grade: "SS",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G04_SSH",
            grade: "SSH",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G05_x",
            grade: "x",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G06_xh",
            grade: "xh",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G07_ss",
            grade: "ss",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G08_ssh",
            grade: "ssh",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G09_ascii_spaces_x",
            grade: "   X   ",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G09_ascii_spaces_ss",
            grade: "  SS  ",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G10_leading_tab",
            grade: "\tX",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G11_trailing_nl",
            grade: "X\n",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G12_tab_x_nl",
            grade: "\tX\n",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G13_crlf_xh_tab",
            grade: "\r\nXH\t",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G14_mixed_ws_ss",
            grade: " \t\r\nSS\t\n ",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G15_mixed_ws_ssh",
            grade: "\r \tSSH\n\t ",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G16_unicode_ws",
            grade: "\u{000B}\u{2003}X\u{3000}\u{000C}",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G17_nbsp_xh",
            grade: "\u{00A0}XH\u{00A0}",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G18_empty",
            grade: "",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G19_ws_only",
            grade: " \t\r\n\u{00A0}",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G20_invalid_xx",
            grade: "XX",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G20_invalid_sss",
            grade: "SSS",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G20_invalid_x1",
            grade: "X1",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G21_internal_space_ss",
            grade: "S S",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G21_internal_space_xh",
            grade: "X H",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G21_internal_tab_ss",
            grade: "S\tS",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G22_S",
            grade: "S",
            mods: 0,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "star_4"],
        },
        GradeCase {
            id: "G22_SH",
            grade: "SH",
            mods: 8,
            count_miss: 0,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "mod_master", "star_4"],
        },
        GradeCase {
            id: "G22_A",
            grade: "A",
            mods: 0,
            count_miss: 1,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "star_4"],
        },
        GradeCase {
            id: "G22_B",
            grade: "B",
            mods: 0,
            count_miss: 2,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "star_4"],
        },
        GradeCase {
            id: "G22_C",
            grade: "C",
            mods: 0,
            count_miss: 3,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "star_4"],
        },
        GradeCase {
            id: "G22_D",
            grade: "D",
            mods: 0,
            count_miss: 4,
            pp: 50.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "star_4"],
        },
        GradeCase {
            id: "G22_F_passed_flag_0",
            grade: "F",
            mods: 0,
            count_miss: 5,
            pp: 0.0,
            status: 0,
            ver: "simulated_verified",
            expected: &[],
        },
        GradeCase {
            id: "G23_unverified_txnl",
            grade: "\tX\n",
            mods: 0,
            count_miss: 0,
            pp: 150.0,
            status: 2,
            ver: "unverified",
            expected: &[],
        },
        GradeCase {
            id: "G24_failed_txnl",
            grade: "\tX\n",
            mods: 0,
            count_miss: 0,
            pp: 0.0,
            status: 0,
            ver: "simulated_verified",
            expected: &[],
        },
        GradeCase {
            id: "G25_prohibited_11",
            grade: "\tX\n",
            mods: 1 << 11,
            count_miss: 0,
            pp: 150.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[],
        },
        GradeCase {
            id: "G25_prohibited_13",
            grade: "\tX\n",
            mods: 1 << 13,
            count_miss: 0,
            pp: 150.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[],
        },
        GradeCase {
            id: "G25_prohibited_22",
            grade: "\tX\n",
            mods: 1 << 22,
            count_miss: 0,
            pp: 150.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[],
        },
        GradeCase {
            id: "G25_prohibited_23",
            grade: "\tX\n",
            mods: 1 << 23,
            count_miss: 0,
            pp: 150.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[],
        },
        GradeCase {
            id: "G25_prohibited_29",
            grade: "\tX\n",
            mods: 1 << 29,
            count_miss: 0,
            pp: 150.0,
            status: 2,
            ver: "simulated_verified",
            expected: &[],
        },
        GradeCase {
            id: "G26_vanilla_ws_ss",
            grade: "\tX\n",
            mods: 0,
            count_miss: 0,
            pp: 120.0,
            status: 2,
            ver: "simulated_verified",
            expected: &["first_pass", "full_combo", "pp_100", "ss_rank", "star_4"],
        },
        GradeCase {
            id: "G26_rx_ws_ss",
            grade: "\tX\n",
            mods: 128,
            count_miss: 0,
            pp: 120.0,
            status: 2,
            ver: "cursor_simulated",
            expected: &[
                "first_pass",
                "full_combo",
                "pp_100",
                "rx_starter",
                "ss_rank",
                "star_4",
            ],
        },
        GradeCase {
            id: "G26_rx_nbsp_ssh",
            grade: "\u{00A0}ssh\u{3000}",
            mods: 128 | 8,
            count_miss: 0,
            pp: 120.0,
            status: 2,
            ver: "cursor_simulated",
            expected: &[
                "first_pass",
                "full_combo",
                "mod_master",
                "pp_100",
                "rx_starter",
                "ss_rank",
                "star_4",
            ],
        },
    ]
}

#[tokio::test]
async fn g01_to_g28_grade_whitespace_parity_preservation_and_zero_writes() {
    let path = temp_db_path("g01_g28");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let md5 = "e".repeat(32);
    seed_beatmap(&db, &md5).await;

    let cases = g01_to_g26_cases();
    let mut expected_by_uid: BTreeMap<i64, (&'static str, Vec<&'static str>)> = BTreeMap::new();
    for (idx, c) in cases.iter().enumerate() {
        let uid = 2 + idx as i64;
        insert_user(&mut ctl, uid, c.id).await;
        insert_raw_score(
            &mut ctl,
            100 + idx as i64,
            uid,
            &md5,
            c.mods,
            c.count_miss,
            c.grade,
            c.pp,
            c.status,
            c.ver,
        )
        .await;
        let mut exp = c.expected.to_vec();
        exp.sort_unstable();
        expected_by_uid.insert(uid, (c.id, exp));

        // Verify live evaluator matches the independently derived literal expectation.
        let mut live = evaluate_medals(&MedalScoreInput {
            passed: c.status > 0,
            count_miss: c.count_miss,
            grade: c.grade.to_string(),
            pp: c.pp,
            stars: Some(4.5),
            mods: c.mods,
            ranking_eligible: c.status > 0,
            verification_status: c.ver.to_string(),
        });
        live.sort_unstable();
        assert_eq!(live, expected_by_uid[&uid].1, "live mismatch on {}", c.id);
    }

    // G27: Pre-seed first_pass with pinned timestamp on G01 (uid=2) and G12 (txnl)
    let g12_uid = 2 + cases.iter().position(|c| c.id == "G12_tab_x_nl").unwrap() as i64;
    for uid in [2_i64, g12_uid] {
        sqlx::query(
            "INSERT INTO user_medals(user_id, medal_id, unlocked_at) VALUES(?1, 'first_pass', '2020-01-01 00:00:00')",
        )
        .bind(uid)
        .execute(&mut ctl)
        .await
        .unwrap();
    }

    let scores_before: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, grade FROM scores ORDER BY id")
            .fetch_all(&mut ctl)
            .await
            .unwrap();

    let _inserted = db.reconcile_missing_medals().await.unwrap();

    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT user_id, medal_id, unlocked_at FROM user_medals ORDER BY user_id, medal_id",
    )
    .fetch_all(&mut ctl)
    .await
    .unwrap();
    let mut got_by_uid: BTreeMap<i64, Vec<(String, String)>> = BTreeMap::new();
    for (uid, mid, ts) in rows {
        got_by_uid.entry(uid).or_default().push((mid, ts));
    }

    let mut failures = Vec::new();
    for (uid, (cid, exp)) in &expected_by_uid {
        let got: Vec<&str> = got_by_uid
            .get(uid)
            .map(|v| v.iter().map(|(m, _)| m.as_str()).collect())
            .unwrap_or_default();
        if got != *exp {
            failures.push(format!(
                "{cid} (uid={uid}): expected={exp:?} actual={got:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "G01–G26 reconciliation mismatches ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );

    // G27: unlocked_at preserved verbatim
    for uid in [2_i64, g12_uid] {
        let fp_ts = got_by_uid[&uid]
            .iter()
            .find(|(m, _)| m == "first_pass")
            .unwrap()
            .1
            .as_str();
        assert_eq!(
            fp_ts, "2020-01-01 00:00:00",
            "G27: unlocked_at lost for uid={uid}"
        );
    }

    // Grade column must NEVER be modified automatically
    let scores_after: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, grade FROM scores ORDER BY id")
            .fetch_all(&mut ctl)
            .await
            .unwrap();
    assert_eq!(
        scores_before, scores_after,
        "scores.grade must remain immutable"
    );

    // G28: Repeated reconciliation idempotency and zero-write invariant
    sqlx::query("CREATE TRIGGER g28_no_ins BEFORE INSERT ON user_medals BEGIN SELECT RAISE(ABORT,'g28_ins'); END")
        .execute(&mut ctl)
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER g28_no_upd BEFORE UPDATE ON user_medals BEGIN SELECT RAISE(ABORT,'g28_upd'); END")
        .execute(&mut ctl)
        .await
        .unwrap();
    sqlx::query("CREATE TRIGGER g28_no_del BEFORE DELETE ON user_medals BEGIN SELECT RAISE(ABORT,'g28_del'); END")
        .execute(&mut ctl)
        .await
        .unwrap();
    assert_eq!(db.reconcile_missing_medals().await.unwrap(), 0);
    assert_eq!(db.reconcile_missing_medals().await.unwrap(), 0);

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
async fn g29_mixed_whitespace_grades_across_pagination_and_cache_eviction() {
    let path = temp_db_path("g29");
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    let mut ctl = sqlx::SqliteConnection::connect(&url).await.unwrap();
    let md5 = "f".repeat(32);
    seed_beatmap(&db, &md5).await;

    let grades = [
        ("X", true),
        ("\tX\n", true),
        ("\r\nXH\t", true),
        ("\u{00A0}ss\u{3000}", true),
        ("S S", false),
        (" \t ", false),
    ];
    let users = 12_i64;
    let mut expected: BTreeMap<i64, Vec<&'static str>> = BTreeMap::new();
    let mut sid = 1_i64;
    for u in 0..users {
        let uid = 2 + u;
        insert_user(&mut ctl, uid, &format!("G29U{u}")).await;
        let (grade, is_ss) = grades[(u as usize) % grades.len()];
        // Give every user both a Vanilla score (with grade variant) and an RX score so mixed mode is covered.
        insert_raw_score(
            &mut ctl,
            sid,
            uid,
            &md5,
            8,
            0,
            grade,
            120.0,
            2,
            "simulated_verified",
        )
        .await;
        sid += 3;
        insert_raw_score(
            &mut ctl,
            sid,
            uid,
            &md5,
            128,
            0,
            "S",
            120.0,
            2,
            "cursor_simulated",
        )
        .await;
        sid += 5;
        let mut meds = vec![
            "first_pass",
            "full_combo",
            "mod_master",
            "pp_100",
            "rx_starter",
            "star_4",
        ];
        if is_ss {
            meds.push("ss_rank");
        }
        meds.sort_unstable();
        expected.insert(uid, meds);
    }

    for (bs, cap) in [(3_usize, 2_usize), (7, 3)] {
        sqlx::query("DELETE FROM user_medals")
            .execute(&mut ctl)
            .await
            .unwrap();
        let _ = db
            .reconcile_missing_medals_with_stats(bs, cap)
            .await
            .unwrap();
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT user_id, medal_id FROM user_medals ORDER BY user_id, medal_id")
                .fetch_all(&mut ctl)
                .await
                .unwrap();
        let mut got: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        for (uid, mid) in rows {
            got.entry(uid).or_default().push(mid);
        }
        for (uid, exp) in &expected {
            let actual: Vec<&str> = got
                .get(uid)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default();
            assert_eq!(actual, *exp, "G29 bs={bs} cap={cap} uid={uid}");
        }
        // Idempotent zero-write pass
        assert_eq!(
            db.reconcile_missing_medals_with_stats(bs, cap)
                .await
                .unwrap()
                .inserted,
            0
        );
    }

    drop(ctl);
    drop(db);
    cleanup_db(&path);
}
