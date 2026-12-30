use super::scores::*;

#[test]
fn anti_cheat_rejects_prohibited_and_invalid_scores() {
    let md5 = "233f55099932d0696a3ef192041bc30d";
    assert!(
        validate_score_sanity(md5, 500_000, 200, 150, 10, 0, 1, 5, 20, 8 | 16, "S", true).is_ok()
    );
    assert!(validate_score_sanity(
        md5,
        500_000,
        200,
        150,
        10,
        0,
        1,
        5,
        20,
        MOD_AUTOPLAY,
        "X",
        true
    )
    .is_err());
    assert!(validate_score_sanity(
        md5,
        500_000,
        200,
        150,
        10,
        0,
        1,
        5,
        20,
        MOD_EZ | MOD_HR,
        "S",
        true
    )
    .is_err());
    assert!(validate_score_sanity(md5, -1, 200, 150, 10, 0, 1, 5, 20, 0, "S", true).is_err());
    assert!(validate_score_sanity(md5, 500_000, 200, 0, 0, 0, 0, 0, 0, 0, "S", true).is_err());
    assert!(has_unranked_mods(MOD_RELAX));
    assert!(has_unranked_mods(MOD_SCOREV2));
    assert!(!has_unranked_mods(8 | 16));
}

#[test]
fn score_feed_payload_has_embed_without_secrets() {
    let event = ScoreFeedEvent {
        user_id: 2,
        username: "Player".to_string(),
        country: "TH".to_string(),
        beatmap_md5: "0123456789abcdef0123456789abcdef".to_string(),
        beatmap_display: "Artist - Title [Insane]".to_string(),
        set_id: 123,
        stars: 5.25,
        grade: "S".to_string(),
        mods: 8 | 128,
        pp: 210.4,
        accuracy: 98.76,
        max_combo: 1234,
        mode: 0,
        rx: true,
    };
    let payload = build_score_feed_payload(&event, Some("ALP"), 1, "https://example.invalid");
    let text = payload.to_string();
    assert!(text.contains("[ALP] Player (TH)"), "{text}");
    assert!(text.contains("new #1"), "{text}");
    assert!(text.contains("Artist - Title [Insane]"), "{text}");
    assert!(text.contains("210pp") && text.contains("98.76%"), "{text}");
    assert!(text.contains("RX"), "{text}");
    assert!(
        text.contains("assets.ppy.sh/beatmaps/123/covers/list.jpg"),
        "{text}"
    );
    assert!(
        text.contains("https://example.invalid/?beatmap=0123456789abcdef0123456789abcdef"),
        "{text}"
    );
    assert!(!text.contains("webhooks"), "{text}");
}

#[test]
fn submitted_mode_must_match_beatmap_difficulty_mode_except_std_converts() {
    // osu!standard difficulties (mode 0) convert to every mode.
    for submitted in 0..=3 {
        assert!(beatmap_mode_permits_submission(0, submitted));
    }
    // Subsidiary difficulties only permit their own mode.
    for beatmap_mode in 1..=3_i64 {
        for submitted in 0..=3_i64 {
            assert_eq!(
                beatmap_mode_permits_submission(beatmap_mode, submitted),
                beatmap_mode == submitted,
                "beatmap_mode={beatmap_mode} submitted={submitted}"
            );
        }
    }
}

mod h2_tests {
    use std::io::BufReader;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use axum::extract::{ConnectInfo, FromRequest, Multipart, State};
    use axum::http::{header, Request};
    use axum::response::IntoResponse;
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use osu_aio_core::{rijndael256, BeatmapRecord, Database, ServerConfig};
    use tokio::sync::{Barrier, Notify};

    use crate::state::AppState;
    use crate::web_osu::scores::{stage_replay_for_request, submit_score, test_hooks};

    async fn h2_serial() -> tokio::sync::MutexGuard<'static, ()> {
        static L: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
        L.get_or_init(|| tokio::sync::Mutex::new(())).lock().await
    }

    struct TempEnv {
        base: PathBuf,
        data: PathBuf,
        db: Database,
        state: AppState,
        md5: String,
    }

    impl Drop for TempEnv {
        fn drop(&mut self) {
            test_hooks::clear();
            crate::replay_availability::test_hooks::clear();
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    fn md5_hex(data: &[u8]) -> String {
        format!("{:x}", md5::compute(data))
    }

    fn compress_lzma(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        lzma_rs::lzma_compress(&mut BufReader::new(text.as_bytes()), &mut out).unwrap();
        out
    }

    fn write_osu_string(buf: &mut Vec<u8>, s: &str) {
        if s.is_empty() {
            buf.push(0x00);
            return;
        }
        buf.push(0x0b);
        let mut len = s.len();
        loop {
            let mut b = (len & 0x7f) as u8;
            len >>= 7;
            if len != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if len == 0 {
                break;
            }
        }
        buf.extend_from_slice(s.as_bytes());
    }

    fn valid_frames() -> &'static str {
        "0|256|192|0,-100|256|192|0,\
         1100|100|100|1,50|100|100|0,\
         450|200|100|2,50|200|100|0,\
         450|300|100|1,50|300|100|0,\
         450|400|100|2,50|400|100|0,\
         450|100|200|1,50|100|200|0,\
         450|200|200|2,50|200|200|0,\
         450|300|200|1,50|300|200|0,\
         450|400|200|2,50|400|200|0,\
         450|100|300|1,50|100|300|0,\
         450|200|300|2,50|200|300|0,\
         -12345|0|0|777"
    }

    fn build_submission(md5: &str, username: &str, pass_md5: &str) -> (String, Vec<u8>, Vec<u8>) {
        let raw_lzma = compress_lzma(valid_frames());
        let mut osr = Vec::new();
        osr.push(0);
        osr.extend_from_slice(&20250101_i32.to_le_bytes());
        write_osu_string(&mut osr, md5);
        write_osu_string(&mut osr, username);
        write_osu_string(&mut osr, "0123456789abcdef0123456789abcdef");
        for v in [10u16, 0, 0, 2, 0, 0] {
            osr.extend_from_slice(&v.to_le_bytes());
        }
        osr.extend_from_slice(&12_000_i32.to_le_bytes());
        osr.extend_from_slice(&10_u16.to_le_bytes());
        osr.push(1);
        osr.extend_from_slice(&0_u32.to_le_bytes());
        write_osu_string(&mut osr, "");
        osr.extend_from_slice(&0_i64.to_le_bytes());
        osr.extend_from_slice(&(raw_lzma.len() as i32).to_le_bytes());
        osr.extend_from_slice(&raw_lzma);
        osr.extend_from_slice(&1_i64.to_le_bytes());

        let osuver = "20250101";
        let raw_score =
            format!("{md5}:{username}:chk:10:0:0:2:0:0:12000:10:True:X:0:True:0:{osuver}");
        let key_raw = format!("osu!-scoreburgr---------{osuver}");
        let mut key = [0u8; 32];
        key[..key_raw.len().min(32)].copy_from_slice(&key_raw.as_bytes()[..key_raw.len().min(32)]);
        let iv = [0x5au8; 32];
        let cipher = rijndael256::encrypt_cbc_pkcs7(raw_score.as_bytes(), &key, &iv);
        let score_b64 = BASE64.encode(&cipher);
        let iv_b64 = BASE64.encode(iv);

        let boundary = "----h2Boundary999";
        let mut body = Vec::new();
        for (k, v) in [
            ("score", score_b64.as_str()),
            ("iv", iv_b64.as_str()),
            ("osuver", osuver),
            ("pass", pass_md5),
            ("bmk", md5),
            ("x", "0"),
        ] {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"score\"; filename=\"replay.osr\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(&osr);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        (
            format!("multipart/form-data; boundary={boundary}"),
            body,
            raw_lzma,
        )
    }

    async fn setup_env(label: &str) -> TempEnv {
        let base = std::env::temp_dir().join(format!(
            "osu_h2_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let data = base.join("data");
        std::fs::create_dir_all(data.join("beatmaps")).unwrap();
        std::fs::create_dir_all(data.join("replays/.staging")).unwrap();
        let osu_text = "osu file format v14\n\n[General]\nMode: 0\n\n[Metadata]\nTitle:QA H2 Map\nArtist:RustMambo\nCreator:Tester\nVersion:Insane\n\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,500,4,1,0,100,1,0\n\n[HitObjects]\n100,100,1000,1,0,0:0:0:0:\n200,100,1500,1,0,0:0:0:0:\n300,100,2000,1,0,0:0:0:0:\n400,100,2500,1,0,0:0:0:0:\n100,200,3000,1,0,0:0:0:0:\n200,200,3500,1,0,0:0:0:0:\n300,200,4000,1,0,0:0:0:0:\n400,200,4500,1,0,0:0:0:0:\n100,300,5000,1,0,0:0:0:0:\n200,300,5500,1,0,0:0:0:0:\n";
        let md5 = md5_hex(osu_text.as_bytes());
        std::fs::write(data.join("beatmaps/995001.osu"), osu_text).unwrap();
        let cfg = ServerConfig {
            domain: "localhost".to_string(),
            data_dir: data.to_string_lossy().to_string(),
            database_url: format!("sqlite://{}", data.join("test.db").display()),
            ..Default::default()
        };
        let db = Database::connect(&cfg.database_url).await.unwrap();
        db.upsert_beatmap(&BeatmapRecord {
            id: 995001,
            set_id: 885001,
            md5: md5.clone(),
            title: "QA H2 Map".to_string(),
            artist: "RustMambo".to_string(),
            version: "Insane".to_string(),
            creator: "Tester".to_string(),
            mode: 0,
            status: 2,
            stars: 2.5,
            bpm: 120.0,
            max_combo: 10,
        })
        .await
        .unwrap();
        let _ = db
            .create_user("PlayH2", "playh2@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let state = AppState::new(cfg, db.clone());
        TempEnv {
            base,
            data,
            db,
            state,
            md5,
        }
    }

    async fn spawn_submit(
        state: AppState,
        ct: String,
        body: Vec<u8>,
    ) -> tokio::task::JoinHandle<(axum::http::StatusCode, String)> {
        let req = Request::builder()
            .method("POST")
            .uri("/web/osu-submit-modular-selector.php")
            .header(header::CONTENT_TYPE, &ct)
            .body(axum::body::Body::from(body))
            .unwrap();
        let mp = Multipart::from_request(req, &state).await.unwrap();
        let addr: SocketAddr = "127.0.0.1:40000".parse().unwrap();
        tokio::spawn(async move {
            let resp = submit_score(
                State(state),
                ConnectInfo(addr),
                axum::http::HeaderMap::new(),
                mp,
            )
            .await
            .into_response();
            let st = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            (st, String::from_utf8_lossy(&bytes).to_string())
        })
    }

    fn count_ext(dir: &std::path::Path, ext: &str) -> usize {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == ext))
                    .count()
            })
            .unwrap_or(0)
    }

    async fn db_counts(env: &TempEnv) -> (i64, i64, i64) {
        let mut conn: sqlx::SqliteConnection =
            sqlx::Connection::connect(&format!("sqlite://{}", env.data.join("test.db").display()))
                .await
                .unwrap();
        let scores: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        let medals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_medals")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        let rh: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_rank_history")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        (scores, medals, rh)
    }

    #[tokio::test]
    async fn h2_01_02_03_04_05_pre_and_post_commit_cancellations() {
        let _serial = h2_serial().await;
        let pass_md5 = md5_hex(b"password123");

        // H2-01: cancel before stage
        {
            let env = setup_env("01").await;
            let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
            let (arrived, _release) = test_hooks::arm_before_stage();
            let h = spawn_submit(env.state.clone(), ct, body).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            assert_eq!(db_counts(&env).await, (0, 0, 0));
            assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 0);
            assert_eq!(count_ext(&env.data.join("replays"), "osr"), 0);
        }

        // H2-02: cancel while blocking stage task is mid-flight
        {
            let env = setup_env("02").await;
            let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
            let arrived = Arc::new(std::sync::Mutex::new(false));
            let pair = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
            let arr_c = arrived.clone();
            let pair_c = pair.clone();
            crate::replay_availability::test_hooks::set_during_stage_tmp_write(move || {
                *arr_c.lock().unwrap() = true;
                let (lock, cv) = &*pair_c;
                let mut rel = lock.lock().unwrap();
                while !*rel {
                    rel = cv.wait(rel).unwrap();
                }
            });
            let h = spawn_submit(env.state.clone(), ct, body).await;
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !*arrived.lock().unwrap() {
                assert!(std::time::Instant::now() < deadline, "H2-02 hook timeout");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            {
                let (lock, cv) = &*pair;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            }
            // Give blocking task time to finish unwinding
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(db_counts(&env).await, (0, 0, 0));
            assert_eq!(
                count_ext(&env.data.join("replays/.staging"), "staged"),
                0,
                "H2-02: cancelled staging left orphan .staged file!"
            );
        }

        // H2-03: cancel after stage succeeds, before DB tx
        {
            test_hooks::clear();
            let env = setup_env("03").await;
            let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
            let (arrived, _release) = test_hooks::arm_after_stage_before_db();
            let h = spawn_submit(env.state.clone(), ct, body).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 1);
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            assert_eq!(db_counts(&env).await, (0, 0, 0));
            assert_eq!(
                count_ext(&env.data.join("replays/.staging"), "staged"),
                0,
                "H2-03: cancel after stage before DB left orphan .staged file!"
            );
            assert!(
                test_hooks::dropped_cleaned() >= 1,
                "H2-13: expected DROPPED_CLEANED >= 1 after H2-03"
            );
        }

        // H2-04: cancel while DB writer lock prevents commit
        {
            test_hooks::clear();
            let env = setup_env("04").await;
            let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
            let mut holder: sqlx::SqliteConnection = sqlx::Connection::connect(&format!(
                "sqlite://{}",
                env.data.join("test.db").display()
            ))
            .await
            .unwrap();
            sqlx::query("BEGIN IMMEDIATE")
                .execute(&mut holder)
                .await
                .unwrap();
            let (arrived, release) = test_hooks::arm_after_stage_before_db();
            let h = spawn_submit(env.state.clone(), ct, body).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            let _ = release.send(());
            tokio::time::sleep(Duration::from_millis(50)).await;
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            sqlx::query("ROLLBACK").execute(&mut holder).await.unwrap();
            assert_eq!(db_counts(&env).await, (0, 0, 0));
            assert_eq!(
                count_ext(&env.data.join("replays/.staging"), "staged"),
                0,
                "H2-04: cancel during DB tx left orphan .staged file!"
            );
            assert!(
                test_hooks::dropped_cleaned() >= 1,
                "H2-13: expected DROPPED_CLEANED >= 1 after H2-04"
            );
        }

        // H2-05: cancel AFTER DB commit, before publish -> staged MUST be preserved and recoverable!
        {
            test_hooks::clear();
            let env = setup_env("05").await;
            let (ct, body, raw_lzma) = build_submission(&env.md5, "PlayH2", &pass_md5);
            let (arrived, _release) = test_hooks::arm_after_db_commit_before_publish();
            let h = spawn_submit(env.state.clone(), ct, body).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            assert_eq!(db_counts(&env).await.0, 1);
            assert_eq!(count_ext(&env.data.join("replays"), "osr"), 0);
            assert_eq!(
                count_ext(&env.data.join("replays/.staging"), "staged"),
                1,
                "H2-05: post-commit cancel MUST preserve staged replay!"
            );
            assert!(
                test_hooks::dropped_preserved() >= 1,
                "H2-13: expected DROPPED_PRESERVED >= 1 after H2-05"
            );
            let report =
                crate::replay_availability::recover_pending_replays(&env.state.config, &env.db)
                    .await;
            assert_eq!(report.recovered, 1);
            assert_eq!(
                std::fs::read(env.data.join("replays/1.osr")).unwrap(),
                raw_lzma
            );
        }
    }

    #[tokio::test]
    async fn h2_06_to_16_lock_cancel_transfer_registry_and_recovery() {
        let _serial = h2_serial().await;
        let pass_md5 = md5_hex(b"password123");

        // Setup once with committed score 1 and deleted 1.osr for repair tests
        let env = setup_env("locks").await;
        let (ct, body, raw_lzma) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let h1 = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
        let (st1, b1) = h1.await.unwrap();
        assert_eq!(st1, 200);
        assert!(b1.contains("onlineScoreId:1"));
        let dest = env.data.join("replays/1.osr");
        let staging = env.data.join("replays/.staging");
        assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);
        std::fs::remove_file(&dest).unwrap();

        // H2-06: cancel duplicate repair before lock acquire -> own staged cleaned
        {
            test_hooks::clear();
            let (arrived, _rel) = test_hooks::arm_before_lock_acquire();
            let h = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            assert_eq!(count_ext(&staging, "staged"), 0, "H2-06 leaked staged");
            assert!(
                test_hooks::dropped_cleaned() >= 1,
                "H2-13: expected DROPPED_CLEANED >= 1 after H2-06"
            );
        }

        // H2-07 & H2-14: cancel duplicate repair deterministically while awaiting per-score lock
        {
            test_hooks::clear();
            let held = env.state.acquire_replay_score_lock(1).lock_owned().await;
            let (arrived, _rel) = test_hooks::arm_waiting_for_lock();
            let h = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            drop(held);
            assert_eq!(count_ext(&staging, "staged"), 0, "H2-07 leaked staged");
            assert!(
                test_hooks::dropped_cleaned() >= 1,
                "H2-13: expected DROPPED_CLEANED >= 1 after H2-07"
            );
            // H2-14: lock immediately acquirable
            let _next = tokio::time::timeout(
                Duration::from_millis(500),
                env.state.acquire_replay_score_lock(1).lock_owned(),
            )
            .await
            .expect("H2-14 lock deadlocked after cancel");
        }

        // H2-08: cancel duplicate repair AFTER acquiring lock, BEFORE spawn_blocking -> own staged cleaned!
        {
            test_hooks::clear();
            let (arrived, _rel) = test_hooks::arm_after_lock_acquire_before_spawn();
            let h = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            assert_eq!(
                count_ext(&staging, "staged"),
                0,
                "H2-08: cancel after lock acquire before spawn leaked staged!"
            );
            assert!(
                test_hooks::dropped_cleaned() >= 1,
                "H2-13: expected DROPPED_CLEANED >= 1 after H2-08"
            );
            // Lock must be released cleanly
            let _next = tokio::time::timeout(
                Duration::from_millis(500),
                env.state.acquire_replay_score_lock(1).lock_owned(),
            )
            .await
            .expect("H2-08/14 lock not released");
        }

        // H2-09: cancel AFTER ownership transferred to blocking worker -> replay STILL finalized!
        {
            test_hooks::clear();
            let (arrived, _rel) = test_hooks::arm_after_spawn_transferred();
            let h = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            // Wait for blocking task to finish holding the lock
            let _done = tokio::time::timeout(
                Duration::from_secs(5),
                env.state.acquire_replay_score_lock(1).lock_owned(),
            )
            .await
            .expect("H2-09 blocking worker stuck");
            assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);
            assert_eq!(count_ext(&staging, "staged"), 0);
        }

        // H2-10: cancel duplicate repair while conflict + existing valid journal exist -> untouched!
        {
            test_hooks::clear();
            std::fs::write(&dest, b"CONFLICT").unwrap();
            let orig_staged = staging.join("orig-keep.staged");
            std::fs::write(&orig_staged, &raw_lzma).unwrap();
            let journal = staging.join("1.pending");
            std::fs::write(&journal, "orig-keep.staged").unwrap();
            let held = env.state.acquire_replay_score_lock(1).lock_owned().await;
            let (arrived, _rel) = test_hooks::arm_waiting_for_lock();
            let h = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            drop(held);
            assert_eq!(
                std::fs::read_to_string(&journal).unwrap(),
                "orig-keep.staged"
            );
            assert_eq!(std::fs::read(&orig_staged).unwrap(), raw_lzma);
            assert_eq!(count_ext(&staging, "staged"), 1);
            std::fs::remove_file(&journal).unwrap();
            std::fs::remove_file(&orig_staged).unwrap();
        }

        // H2-12: per-score isolation (holding lock for score 1 does NOT block lock for score 2)
        {
            let _l1 = env.state.acquire_replay_score_lock(1).lock_owned().await;
            let _l2 = tokio::time::timeout(
                Duration::from_millis(200),
                env.state.acquire_replay_score_lock(2).lock_owned(),
            )
            .await
            .expect("H2-12: global lock detected across different scores!");
        }

        // H2-15: lock registry cleanup keeps memory bounded
        for id in 1000..2500 {
            let _g = env.state.acquire_replay_score_lock(id);
        }
        assert!(
            env.state.replay_score_locks.len() < 1500,
            "H2-15: dead weak refs grew unboundedly (len={})",
            env.state.replay_score_locks.len()
        );
        env.state.sweep_expired_state();
        assert_eq!(env.state.replay_score_locks.len(), 0);

        // H2-16: DB integrity & FK
        let mut conn: sqlx::SqliteConnection =
            sqlx::Connection::connect(&format!("sqlite://{}", env.data.join("test.db").display()))
                .await
                .unwrap();
        let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(integrity, "ok");
        let fk: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
            .fetch_all(&mut conn)
            .await
            .unwrap();
        assert!(fk.is_empty());
    }

    #[tokio::test]
    async fn h2_11_concurrent_8_repairs_with_4_cancelled() {
        let _serial = h2_serial().await;
        let env = setup_env("h2_11").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, raw_lzma) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let h1 = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
        assert_eq!(h1.await.unwrap().0, 200);
        let dest = env.data.join("replays/1.osr");
        let _staging = env.data.join("replays/.staging");
        std::fs::remove_file(&dest).unwrap();

        test_hooks::clear();
        let held = env.state.acquire_replay_score_lock(1).lock_owned().await;
        let bar = Arc::new(Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let st = env.state.clone();
            let ctc = ct.clone();
            let bc = body.clone();
            let b = bar.clone();
            tasks.push(tokio::spawn(async move {
                let req = Request::builder()
                    .method("POST")
                    .uri("/web/osu-submit-modular-selector.php")
                    .header(header::CONTENT_TYPE, &ctc)
                    .body(axum::body::Body::from(bc))
                    .unwrap();
                let mp = Multipart::from_request(req, &st).await.unwrap();
                let addr: SocketAddr = "127.0.0.1:40000".parse().unwrap();
                b.wait().await;
                let resp = submit_score(
                    State(st),
                    ConnectInfo(addr),
                    axum::http::HeaderMap::new(),
                    mp,
                )
                .await
                .into_response();
                let status = resp.status();
                let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                    .await
                    .unwrap();
                (status, String::from_utf8_lossy(&bytes).to_string())
            }));
        }
        // Wait for all 8 submissions to reach the per-score lock before aborting
        // so aborted tasks are never still inside detached `spawn_blocking` staging.
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while test_hooks::LOCK_WAITERS.load(std::sync::atomic::Ordering::SeqCst) < 8 {
            assert!(
                std::time::Instant::now() < deadline,
                "H2-11 timed out waiting for 8 lock waiters"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut cancelled = 0;
        for h in tasks.iter().take(4) {
            h.abort();
            cancelled += 1;
        }
        for h in tasks.iter_mut().take(4) {
            let _ = h.await;
        }
        assert_eq!(cancelled, 4);
        drop(held);
        for h in tasks.into_iter().skip(4) {
            let (st, _) = h.await.unwrap();
            assert_eq!(st, 200);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);
        assert_eq!(
            env.db
                .get_user_stats(2, 0)
                .await
                .unwrap()
                .unwrap()
                .playcount,
            1
        );
    }

    #[tokio::test]
    async fn h2_17_stress_cancellation_10_rounds() {
        let _serial = h2_serial().await;
        let pass_md5 = md5_hex(b"password123");
        for round in 0..10 {
            let t0 = std::time::Instant::now();
            let env = setup_env(&format!("stress_{round}")).await;
            let (ct, body, raw_lzma) = build_submission(&env.md5, "PlayH2", &pass_md5);
            // Alternate H2-03 (pre-commit cleanup) and H2-05 (post-commit preserve + recover)
            if round % 2 == 0 {
                let (arrived, _rel) = test_hooks::arm_after_stage_before_db();
                let h = spawn_submit(env.state.clone(), ct, body).await;
                tokio::time::timeout(Duration::from_secs(5), arrived)
                    .await
                    .unwrap()
                    .unwrap();
                h.abort();
                assert!(h.await.unwrap_err().is_cancelled());
                assert_eq!(db_counts(&env).await.0, 0);
                assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 0);
            } else {
                let (arrived, _rel) = test_hooks::arm_after_db_commit_before_publish();
                let h = spawn_submit(env.state.clone(), ct, body).await;
                tokio::time::timeout(Duration::from_secs(5), arrived)
                    .await
                    .unwrap()
                    .unwrap();
                h.abort();
                assert!(h.await.unwrap_err().is_cancelled());
                assert_eq!(db_counts(&env).await.0, 1);
                let rep =
                    crate::replay_availability::recover_pending_replays(&env.state.config, &env.db)
                        .await;
                assert_eq!(rep.recovered, 1);
                assert_eq!(
                    std::fs::read(env.data.join("replays/1.osr")).unwrap(),
                    raw_lzma
                );
            }
            println!(
                "H2_17_STRESS round={round} elapsed_ms={} status=PASS",
                t0.elapsed().as_millis()
            );
        }
    }

    #[tokio::test]
    async fn h2_18_http_client_disconnect_real_tcp() {
        let _serial = h2_serial().await;
        use tokio::io::AsyncWriteExt;
        let env = setup_env("tcp_disc").await;
        let app = crate::build_router(env.state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        // Open real TCP socket, send partial multipart POST, then abruptly drop socket
        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        sock.write_all(
            b"POST /web/osu-submit-modular-selector.php HTTP/1.1\r\n\
              Host: 127.0.0.1\r\n\
              Content-Type: multipart/form-data; boundary=----b\r\n\
              Content-Length: 4096\r\n\r\n------b\r\n",
        )
        .await
        .unwrap();
        drop(sock);
        let notify = Arc::new(Notify::new());
        let n2 = notify.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            n2.notify_one();
        });
        notify.notified().await;

        let ok = reqwest::get(format!("http://{addr}/api/health"))
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        assert_eq!(db_counts(&env).await.0, 0);
        srv.abort();
    }

    // ===== Round A.1.2 (F2): Memory Leak from std::mem::forget(cancel_flag) =====

    fn assert_no_leaked_stage_arcs(label: &str) {
        let recorded = test_hooks::recorded_stage_arc_count();
        let live = test_hooks::live_stage_arc_count();
        let live_commit = test_hooks::live_commit_arc_count();
        let live_guards = test_hooks::live_owned_guards();
        assert_eq!(
            live, 0,
            "{label}: leaked {live}/{recorded} OwnedStagedFile probe Arc(s)!"
        );
        assert_eq!(
            live_commit, 0,
            "{label}: leaked {live_commit} commit_attempted Arc(s)!"
        );
        assert_eq!(
            live_guards, 0,
            "{label}: {live_guards} live OwnedStagedFile guard(s) still alive!"
        );
    }

    #[tokio::test]
    async fn f2_01_02_successful_submit_releases_all_stage_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_01").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (st, b) = spawn_submit(env.state.clone(), ct, body)
            .await
            .await
            .unwrap();
        assert_eq!(st, 200);
        assert!(b.contains("onlineScoreId:1"));
        assert_no_leaked_stage_arcs("F2-01/02");
    }

    #[tokio::test]
    async fn f2_03_duplicate_submit_releases_all_stage_arcs() {
        let _serial = h2_serial().await;
        let env = setup_env("f2_03").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (st1, _) = spawn_submit(env.state.clone(), ct.clone(), body.clone())
            .await
            .await
            .unwrap();
        assert_eq!(st1, 200);
        test_hooks::clear();
        let (st2, b2) = spawn_submit(env.state.clone(), ct, body)
            .await
            .await
            .unwrap();
        assert_eq!(st2, 200);
        assert!(b2.contains("error: no"));
        assert_no_leaked_stage_arcs("F2-03");
    }

    #[tokio::test]
    async fn f2_04_stage_write_failure_releases_all_stage_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_04").await;
        let staging = env.data.join("replays/.staging");
        std::fs::remove_dir_all(&staging).unwrap();
        std::fs::write(&staging, b"not-a-dir").unwrap();
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (st, _) = spawn_submit(env.state.clone(), ct, body)
            .await
            .await
            .unwrap();
        assert_eq!(st, 500);
        assert_no_leaked_stage_arcs("F2-04");
    }

    #[tokio::test]
    async fn f2_05_db_tx_failure_releases_all_stage_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_05").await;
        // Inject trigger to fail score insert cleanly after staging succeeds
        let mut conn: sqlx::SqliteConnection =
            sqlx::Connection::connect(&format!("sqlite://{}", env.data.join("test.db").display()))
                .await
                .unwrap();
        sqlx::query(
            "CREATE TRIGGER fail_f2_05 BEFORE INSERT ON scores BEGIN SELECT RAISE(ABORT, 'f2_05_fail'); END",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        drop(conn);
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (st, _) = spawn_submit(env.state.clone(), ct, body)
            .await
            .await
            .unwrap();
        assert_eq!(st, 500);
        assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 0);
        assert_no_leaked_stage_arcs("F2-05");
    }

    #[tokio::test]
    async fn f2_06_cancel_before_stage_releases_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_06").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (arrived, _rel) = test_hooks::arm_before_stage();
        let h = spawn_submit(env.state.clone(), ct, body).await;
        tokio::time::timeout(Duration::from_secs(5), arrived)
            .await
            .unwrap()
            .unwrap();
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
        assert_eq!(test_hooks::live_stage_arc_count(), 0);
        assert_eq!(test_hooks::live_commit_arc_count(), 0);
    }

    #[tokio::test]
    async fn f2_07_cancel_during_stage_write_releases_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_07").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (atx, arx) = tokio::sync::oneshot::channel();
        let (dtx, drx) = tokio::sync::oneshot::channel();
        let pair = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let pair_c = pair.clone();
        let atx_m = std::sync::Mutex::new(Some(atx));
        let dtx_m = std::sync::Mutex::new(Some(dtx));
        crate::replay_availability::test_hooks::set_during_stage_tmp_write(move || {
            if let Some(tx) = atx_m.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let (lk, cv) = &*pair_c;
            let mut r = lk.lock().unwrap();
            while !*r {
                r = cv.wait(r).unwrap();
            }
            if let Some(tx) = dtx_m.lock().unwrap().take() {
                let _ = tx.send(());
            }
        });
        let h = spawn_submit(env.state.clone(), ct, body).await;
        tokio::time::timeout(Duration::from_secs(5), arx)
            .await
            .unwrap()
            .unwrap();
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
        {
            let (lk, cv) = &*pair;
            *lk.lock().unwrap() = true;
            cv.notify_all();
        }
        // Wait for blocking worker to actually exit via channel (no sleep guessing)
        tokio::time::timeout(Duration::from_secs(5), drx)
            .await
            .unwrap()
            .unwrap();
        tokio::task::yield_now().await;
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while (test_hooks::dropped_cleaned() == 0
            || test_hooks::live_stage_arc_count() > 0
            || test_hooks::live_owned_guards() > 0
            || count_ext(&env.data.join("replays/.staging"), "staged") > 0)
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        crate::replay_availability::test_hooks::clear();
        assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 0);
        assert_no_leaked_stage_arcs("F2-07");
    }

    #[tokio::test]
    async fn f2_08_cancel_after_stage_before_db_releases_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_08").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (arrived, _rel) = test_hooks::arm_after_stage_before_db();
        let h = spawn_submit(env.state.clone(), ct, body).await;
        tokio::time::timeout(Duration::from_secs(5), arrived)
            .await
            .unwrap()
            .unwrap();
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
        assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 0);
        assert_no_leaked_stage_arcs("F2-08");
    }

    #[tokio::test]
    async fn f2_09_cancel_between_worker_return_and_handler_poll_releases_arcs_and_file() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_09").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (arrived, _rel) = test_hooks::arm_before_stage_join_poll(true);
        let h = spawn_submit(env.state.clone(), ct, body).await;
        tokio::time::timeout(Duration::from_secs(5), arrived)
            .await
            .unwrap()
            .unwrap();
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
        assert_eq!(
            count_ext(&env.data.join("replays/.staging"), "staged"),
            0,
            "F2-09/F3-02: staged file leaked when JoinHandle dropped after worker finished!"
        );
        assert_no_leaked_stage_arcs("F2-09");
    }

    #[tokio::test]
    async fn f2_10_cancel_after_db_commit_preserves_file_and_releases_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_10").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (arrived, _rel) = test_hooks::arm_after_db_commit_before_publish();
        let h = spawn_submit(env.state.clone(), ct, body).await;
        tokio::time::timeout(Duration::from_secs(5), arrived)
            .await
            .unwrap()
            .unwrap();
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
        assert_eq!(db_counts(&env).await.0, 1);
        assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 1);
        assert_no_leaked_stage_arcs("F2-10");
    }

    #[tokio::test]
    async fn f2_11_stage_worker_panic_cleans_file_and_releases_arcs() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        crate::replay_availability::test_hooks::clear();
        let env = setup_env("f2_11").await;
        crate::replay_availability::test_hooks::arm_panic_in_stage_worker();
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (st, _) = spawn_submit(env.state.clone(), ct, body)
            .await
            .await
            .unwrap();
        crate::replay_availability::test_hooks::clear();
        assert_eq!(st, 500);
        assert_eq!(count_ext(&env.data.join("replays/.staging"), "tmp"), 0);
        assert_eq!(
            count_ext(&env.data.join("replays/.staging"), "staged"),
            0,
            "F2-11: worker panic leaked .staged file!"
        );
        assert_no_leaked_stage_arcs("F2-11");
    }

    #[tokio::test]
    async fn f2_12_repeated_1000_staging_iterations_zero_arc_leak() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let dir = std::env::temp_dir().join(format!(
            "osu_f2_12_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let replays_dir = dir.join("replays");
        std::fs::create_dir_all(replays_dir.join(".staging")).unwrap();
        let payload = b"F2-12-LIGHTWEIGHT-PAYLOAD".to_vec();
        let hash = osu_aio_core::auth::sha256_hex(&payload);
        for i in 0..1000usize {
            let ca = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let owned = stage_replay_for_request(
                replays_dir.clone(),
                Some(hash.clone()),
                payload.clone(),
                ca,
            )
            .await
            .unwrap_or_else(|e| panic!("F2-12 iter {i} stage failed: {e}"));
            drop(owned);
        }
        let recorded = test_hooks::recorded_stage_arc_count();
        let live = test_hooks::live_stage_arc_count();
        let live_commit = test_hooks::live_commit_arc_count();
        let left = count_ext(&replays_dir.join(".staging"), "staged");
        let _ = std::fs::remove_dir_all(&dir);
        println!(
            "F2_12_1000_ITERS recorded={recorded} live_arcs={live} live_commit={live_commit} staged_left={left}"
        );
        assert_eq!(recorded, 1000);
        assert_eq!(left, 0);
        assert_eq!(live, 0, "F2-12: leaked {live}/1000 stage Arcs!");
        assert_eq!(live_commit, 0);
    }

    #[tokio::test]
    async fn f2_13_mixed_100_lifecycle_iterations_zero_arc_leak() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let dir = std::env::temp_dir().join(format!(
            "osu_f2_13_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let replays_dir = dir.join("replays");
        let bad_dir = dir.join("bad_replays");
        std::fs::create_dir_all(replays_dir.join(".staging")).unwrap();
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(bad_dir.join(".staging"), b"not-a-dir").unwrap();
        let payload = b"F2-13-MIXED-PAYLOAD".to_vec();
        let hash = osu_aio_core::auth::sha256_hex(&payload);
        for i in 0..100usize {
            match i % 4 {
                0 => {
                    let ca = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let owned = stage_replay_for_request(
                        replays_dir.clone(),
                        Some(hash.clone()),
                        payload.clone(),
                        ca,
                    )
                    .await
                    .unwrap();
                    drop(owned);
                }
                1 => {
                    let ca = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let res = stage_replay_for_request(
                        bad_dir.clone(),
                        Some(hash.clone()),
                        payload.clone(),
                        ca,
                    )
                    .await;
                    assert!(res.is_err());
                }
                2 => {
                    let ca = Arc::new(std::sync::atomic::AtomicBool::new(true));
                    let mut owned = stage_replay_for_request(
                        replays_dir.clone(),
                        Some(hash.clone()),
                        payload.clone(),
                        ca,
                    )
                    .await
                    .unwrap();
                    // Simulate post-commit preserve then remove explicitly for clean dir
                    owned.preserve();
                    let p = owned.path().map(|x| x.to_path_buf());
                    drop(owned);
                    if let Some(p) = p {
                        let _ = std::fs::remove_file(p);
                    }
                }
                _ => {
                    let (arrived, _rel) = test_hooks::arm_before_stage_join_poll(true);
                    let rd = replays_dir.clone();
                    let hc = hash.clone();
                    let pc = payload.clone();
                    let h = tokio::spawn(async move {
                        let ca = Arc::new(std::sync::atomic::AtomicBool::new(false));
                        let _ = stage_replay_for_request(rd, Some(hc), pc, ca).await;
                    });
                    tokio::time::timeout(Duration::from_secs(5), arrived)
                        .await
                        .unwrap()
                        .unwrap();
                    h.abort();
                    assert!(h.await.unwrap_err().is_cancelled());
                }
            }
        }
        let recorded = test_hooks::recorded_stage_arc_count();
        let live = test_hooks::live_stage_arc_count();
        let live_commit = test_hooks::live_commit_arc_count();
        let left = count_ext(&replays_dir.join(".staging"), "staged");
        let _ = std::fs::remove_dir_all(&dir);
        println!(
            "F2_13_MIXED_100 recorded={recorded} live_arcs={live} live_commit={live_commit} live_guards={} staged_left={left}",
            test_hooks::live_owned_guards()
        );
        assert_eq!(recorded, 75);
        assert_eq!(left, 0, "F2-13: leaked {left} staged file(s)!");
        assert_eq!(live, 0, "F2-13: leaked {live}/{recorded} Arcs!");
        assert_eq!(live_commit, 0);
        assert_eq!(test_hooks::live_owned_guards(), 0);
    }

    #[tokio::test]
    async fn f2_14_concurrent_8_staging_workers_zero_arc_leak() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f2_14").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let mut handles = Vec::new();
        for _ in 0..8 {
            handles.push(spawn_submit(env.state.clone(), ct.clone(), body.clone()).await);
        }
        for h in handles {
            let (st, _) = h.await.unwrap();
            assert_eq!(st, 200);
        }
        let live = test_hooks::live_stage_arc_count();
        println!(
            "F2_14_CONC_8 recorded={} live_arcs={live}",
            test_hooks::recorded_stage_arc_count()
        );
        assert_eq!(
            live, 0,
            "F2-14: leaked {live} Arcs after 8 concurrent workers!"
        );
        assert_eq!(test_hooks::live_commit_arc_count(), 0);
    }

    #[test]
    fn f2_15_source_has_no_mem_forget_or_leak_in_staging_paths() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for rel in ["src/web_osu/scores.rs", "src/replay_availability.rs"] {
            let src = std::fs::read_to_string(manifest_dir.join(rel)).unwrap();
            for pat in ["mem::forget", "Box::leak", "ManuallyDrop"] {
                assert!(
                    !src.contains(pat),
                    "F2-15: forbidden resource-leak pattern `{pat}` found in {rel}"
                );
            }
        }
    }

    // ===== Round A.1.2 (F3): Blocking Worker Ownership Transfer Race =====

    #[tokio::test]
    async fn f3_01_03_cancel_after_abandoned_check_before_worker_return() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        crate::replay_availability::test_hooks::clear();
        let env = setup_env("f3_01").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (atx, arx) = tokio::sync::oneshot::channel();
        let (dtx, drx) = tokio::sync::oneshot::channel();
        let pair = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let pair_c = pair.clone();
        let atx_m = std::sync::Mutex::new(Some(atx));
        let dtx_m = std::sync::Mutex::new(Some(dtx));
        crate::replay_availability::test_hooks::set_after_abandoned_check_before_worker_return(
            move || {
                if let Some(tx) = atx_m.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let (lk, cv) = &*pair_c;
                let mut r = lk.lock().unwrap();
                while !*r {
                    r = cv.wait(r).unwrap();
                }
                if let Some(tx) = dtx_m.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            },
        );
        let h = spawn_submit(env.state.clone(), ct, body).await;
        tokio::time::timeout(Duration::from_secs(5), arx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(count_ext(&env.data.join("replays/.staging"), "staged"), 1);
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
        {
            let (lk, cv) = &*pair;
            *lk.lock().unwrap() = true;
            cv.notify_all();
        }
        tokio::time::timeout(Duration::from_secs(5), drx)
            .await
            .unwrap()
            .unwrap();
        // Wait for Tokio to drop the finished blocking task result on the worker thread
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while count_ext(&env.data.join("replays/.staging"), "staged") > 0
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        crate::replay_availability::test_hooks::clear();
        assert_eq!(
            count_ext(&env.data.join("replays/.staging"), "staged"),
            0,
            "F3-01/F3-03: orphan .staged leaked after cancel past final abandoned check!"
        );
        assert_eq!(db_counts(&env).await.0, 0);
    }

    #[tokio::test]
    async fn f3_02_drop_finished_unpolled_join_handle_cleans_staged() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let env = setup_env("f3_02").await;
        let pass_md5 = md5_hex(b"password123");
        let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
        let (arrived, _rel) = test_hooks::arm_before_stage_join_poll(true);
        let h = spawn_submit(env.state.clone(), ct, body).await;
        tokio::time::timeout(Duration::from_secs(5), arrived)
            .await
            .unwrap()
            .unwrap();
        h.abort();
        assert!(h.await.unwrap_err().is_cancelled());
        assert_eq!(
            count_ext(&env.data.join("replays/.staging"), "staged"),
            0,
            "F3-02: finished unpolled JoinHandle dropped without cleaning .staged!"
        );
        assert_eq!(db_counts(&env).await.0, 0);
    }

    #[tokio::test]
    async fn f3_17_ownership_transfer_cancel_stress_10_rounds() {
        let _serial = h2_serial().await;
        let pass_md5 = md5_hex(b"password123");
        for round in 0..10 {
            test_hooks::clear();
            let env = setup_env(&format!("f3_17_{round}")).await;
            let (ct, body, _) = build_submission(&env.md5, "PlayH2", &pass_md5);
            let (arrived, _rel) = test_hooks::arm_before_stage_join_poll(true);
            let h = spawn_submit(env.state.clone(), ct, body).await;
            tokio::time::timeout(Duration::from_secs(5), arrived)
                .await
                .unwrap()
                .unwrap();
            h.abort();
            assert!(h.await.unwrap_err().is_cancelled());
            let left = count_ext(&env.data.join("replays/.staging"), "staged");
            println!("F3_17_STRESS round={round} staged_left={left}");
            assert_eq!(
                left, 0,
                "F3-17 round {round}: leaked {left} staged file(s) during ownership transfer cancel!"
            );
        }
    }

    #[tokio::test]
    async fn f3_04_08_15_18_ownership_lifecycle_and_commit_attempt_preserve() {
        let _serial = h2_serial().await;
        test_hooks::clear();
        let dir = std::env::temp_dir().join(format!(
            "osu_f3_04_08_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let replays_dir = dir.join("replays");
        let staging = replays_dir.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let payload = b"F3-04-08-15-18-PAYLOAD".to_vec();
        let hash = osu_aio_core::auth::sha256_hex(&payload);

        // F3-04 & F3-15: worker returned OwnedStagedFile, dropped before DB -> file deleted & guards==0
        {
            let ca = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let owned = stage_replay_for_request(
                replays_dir.clone(),
                Some(hash.clone()),
                payload.clone(),
                ca,
            )
            .await
            .unwrap();
            assert_eq!(count_ext(&staging, "staged"), 1);
            assert_eq!(test_hooks::live_owned_guards(), 1);
            drop(owned);
            assert_eq!(count_ext(&staging, "staged"), 0);
            assert_no_leaked_stage_arcs("F3-04/15/18");
        }

        // F3-08: commit_attempted=true when guard drops -> staged MUST be preserved for recovery
        {
            test_hooks::clear();
            let ca = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let owned = stage_replay_for_request(
                replays_dir.clone(),
                Some(hash.clone()),
                payload.clone(),
                ca.clone(),
            )
            .await
            .unwrap();
            let staged_path = owned.path().unwrap().to_path_buf();
            ca.store(true, std::sync::atomic::Ordering::Release);
            drop(owned);
            assert!(
                staged_path.is_file(),
                "F3-08: ambiguous commit_attempted=true MUST preserve staged file!"
            );
            assert!(test_hooks::dropped_preserved() >= 1);
            drop(ca);
            assert_no_leaked_stage_arcs("F3-08/18");
            let _ = std::fs::remove_file(&staged_path);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn f3_13_concurrent_8_repairs_cancel_during_ownership_transfer() {
        let _serial = h2_serial().await;
        let pass_md5 = md5_hex(b"password123");
        for round in 0..10 {
            let env = setup_env(&format!("f3_13_{round}")).await;
            let (ct, body, raw_lzma) = build_submission(&env.md5, "PlayH2", &pass_md5);
            let h1 = spawn_submit(env.state.clone(), ct.clone(), body.clone()).await;
            assert_eq!(h1.await.unwrap().0, 200);
            let dest = env.data.join("replays/1.osr");
            let staging = env.data.join("replays/.staging");
            std::fs::remove_file(&dest).unwrap();

            test_hooks::clear();
            let held = env.state.acquire_replay_score_lock(1).lock_owned().await;
            let mut tasks = Vec::new();
            for _ in 0..8 {
                env.state.score_rate_limits.clear();
                tasks.push(spawn_submit(env.state.clone(), ct.clone(), body.clone()).await);
            }
            // Wait for all 8 submissions to reach the per-score lock before aborting
            // so none are still inside detached `spawn_blocking` staging threads holding
            // `commit_attempted` / `OwnedStagedFile` when `assert_no_leaked_stage_arcs` runs.
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while test_hooks::LOCK_WAITERS.load(std::sync::atomic::Ordering::SeqCst) < 8 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "F3-13 round {round}: timed out waiting for 8 lock waiters"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            for h in tasks.iter().take(4) {
                h.abort();
            }
            for h in tasks.iter_mut().take(4) {
                let _ = h.await;
            }
            drop(held);
            for h in tasks.into_iter().skip(4) {
                let (st, _) = h.await.unwrap();
                assert_eq!(st, 200);
            }
            let _done = tokio::time::timeout(
                Duration::from_secs(5),
                env.state.acquire_replay_score_lock(1).lock_owned(),
            )
            .await
            .expect("F3-13 finalize lock stuck");
            assert_eq!(std::fs::read(&dest).unwrap(), raw_lzma);
            assert_eq!(count_ext(&staging, "staged"), 0);
            assert_no_leaked_stage_arcs(&format!("F3-13 round {round}"));
            println!("F3_13_STRESS round={round} dest=OK staged=0 live_guards=0");
        }
    }
}
