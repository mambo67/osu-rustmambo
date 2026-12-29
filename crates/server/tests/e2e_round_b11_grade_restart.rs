//! Round B.1.1 (B1.1-1): G30 — Runtime server restart against legacy whitespace grades.

use std::net::SocketAddr;
use std::time::Duration;

use osu_aio_core::{BeatmapRecord, Database, ServerConfig};
use osu_aio_server::build_router;
use osu_aio_server::state::AppState;
use sqlx::Connection;

#[tokio::test]
async fn g30_server_restart_reconciles_legacy_whitespace_grades_idempotently() {
    let dir = std::env::temp_dir().join(format!(
        "round_b11_g30_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db_path = data_dir.join("osu_aio.db");
    let db_url = format!("sqlite://{}", db_path.display());
    let md5 = "9".repeat(32);

    // Seed legacy DB with whitespace grades and a pinned unlocked_at timestamp.
    {
        let db = Database::connect(&db_url).await.unwrap();
        db.upsert_beatmap(&BeatmapRecord {
            id: 8001,
            set_id: 8001,
            md5: md5.clone(),
            title: "Legacy Grade Map".to_string(),
            artist: "QA".to_string(),
            version: "Hard".to_string(),
            creator: "Mapper".to_string(),
            mode: 0,
            status: 2,
            stars: 4.3,
            bpm: 130.0,
            max_combo: 100,
        })
        .await
        .unwrap();
        let mut ctl = sqlx::SqliteConnection::connect(&db_url).await.unwrap();
        for (uid, uname, grade) in [
            (2_i64, "G30Txnl", "\tX\n"),
            (3_i64, "G30Crxh", "\r\nXH\t"),
            (4_i64, "G30Nbsp", "\u{00A0}SS\u{3000}"),
            (5_i64, "G30IntWs", "S S"),
        ] {
            sqlx::query(
                "INSERT INTO users(id,username,safe_name,email,password_hash,privileges,country,restricted) \
                 VALUES(?1,?2,?3,?4,'!locked!',1,'TH',0)",
            )
            .bind(uid)
            .bind(uname)
            .bind(uname.to_lowercase())
            .bind(format!("{}@example.org", uname.to_lowercase()))
            .execute(&mut ctl)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
                 count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
                 VALUES(?1,?2,?3,0,10000,50,50,0,0,0,0,0,1,0,?4,100.0,50.0,2,'simulated_verified')",
            )
            .bind(uid * 10)
            .bind(uid)
            .bind(&md5)
            .bind(grade)
            .execute(&mut ctl)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO user_medals(user_id, medal_id, unlocked_at) VALUES(2, 'first_pass', '2021-06-01 00:00:00')",
        )
        .execute(&mut ctl)
        .await
        .unwrap();
    }

    // Startup 1 + HTTP verification
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let mut after1 = Vec::new();
    for round in [1_u8, 2_u8] {
        let db = Database::connect(&db_url).await.unwrap();
        let inserted = db.reconcile_missing_medals().await.unwrap();
        if round == 2 {
            assert_eq!(inserted, 0, "G30: second startup must insert 0 medals");
        }
        let cfg = ServerConfig {
            server_name: "G30-Test".to_string(),
            host: "127.0.0.1".to_string(),
            port: 0,
            domain: "localhost".to_string(),
            database_url: db_url.clone(),
            data_dir: data_dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let app = build_router(AppState::new(cfg, db));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        for (uid, expect_ss) in [(2, true), (3, true), (4, true), (5, false)] {
            let body: serde_json::Value = client
                .get(format!("http://{addr}/api/users/{uid}"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let mut ids: Vec<String> = body["medals"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_str().unwrap().to_string())
                .collect();
            ids.sort();
            let expected = if expect_ss {
                vec!["first_pass", "full_combo", "ss_rank", "star_4"]
            } else {
                vec!["first_pass", "full_combo", "star_4"]
            };
            assert_eq!(ids, expected, "G30 round={round} uid={uid}");
        }
        handle.abort();

        let mut chk = sqlx::SqliteConnection::connect(&db_url).await.unwrap();
        let rows: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT user_id, medal_id, unlocked_at FROM user_medals ORDER BY user_id, medal_id",
        )
        .fetch_all(&mut chk)
        .await
        .unwrap();
        if round == 1 {
            after1 = rows;
        } else {
            assert_eq!(after1, rows, "G30: restart changed medal rows/timestamps");
        }
        let fp_ts: String = sqlx::query_scalar(
            "SELECT unlocked_at FROM user_medals WHERE user_id = 2 AND medal_id = 'first_pass'",
        )
        .fetch_one(&mut chk)
        .await
        .unwrap();
        assert_eq!(fp_ts, "2021-06-01 00:00:00");
        let grades: Vec<(i64, String)> = sqlx::query_as("SELECT id, grade FROM scores ORDER BY id")
            .fetch_all(&mut chk)
            .await
            .unwrap();
        assert_eq!(
            grades,
            vec![
                (20, "\tX\n".to_string()),
                (30, "\r\nXH\t".to_string()),
                (40, "\u{00A0}SS\u{3000}".to_string()),
                (50, "S S".to_string()),
            ]
        );
        let ic: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&mut chk)
            .await
            .unwrap();
        assert_eq!(ic, "ok");
        let fk: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
            .fetch_all(&mut chk)
            .await
            .unwrap();
        assert!(fk.is_empty());
    }

    let _ = std::fs::remove_dir_all(&dir);
}
