use std::net::SocketAddr;
use std::time::Instant;

use osu_aio_core::auth::sha256_hex;
use osu_aio_core::pp::CheckedBeatmap;
use osu_aio_core::replay::{evaluate_replay_heuristics, ReplayFrame, VerifiedReplay};
use osu_aio_core::{BeatmapRecord, Database, NewScoreInput, PpHitResults, ServerConfig, MOD_RELAX};
use osu_aio_server::build_router;
use osu_aio_server::state::AppState;
use serde_json::Value;
use sqlx::SqlitePool;

struct LocalEnv {
    base_dir: std::path::PathBuf,
    db_url: String,
    db: Database,
    base_url: String,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for LocalEnv {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}

async fn spawn_local(label: &str) -> LocalEnv {
    let unique = format!(
        "osu_round_d_{}_{}_{}",
        label,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let base_dir = std::env::temp_dir().join(unique);
    let data_dir = base_dir.join("data");
    std::fs::create_dir_all(data_dir.join("beatmaps")).unwrap();
    std::fs::create_dir_all(data_dir.join("replays")).unwrap();

    let db_path = data_dir.join("test.db");
    let db_url = format!("sqlite://{}", db_path.display());
    let config = ServerConfig {
        server_name: "RustMambo-RoundD".to_string(),
        host: "127.0.0.1".to_string(),
        port: 0,
        domain: "localhost".to_string(),
        database_url: db_url.clone(),
        data_dir: data_dir.to_string_lossy().to_string(),
        registration_enabled: true,
        auto_owner_first_user: true,
        ..Default::default()
    };

    let db = Database::connect(&config.database_url).await.unwrap();
    let state = AppState::new(config, db.clone());
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    LocalEnv {
        base_dir,
        db_url,
        db,
        base_url: format!("http://{addr}"),
        handle,
    }
}

fn synthetic_osu_bytes(bid: i64, objects: usize) -> Vec<u8> {
    let mut s = format!(
        "osu file format v14\n\
         [General]\nAudioFilename: audio.mp3\nMode: 0\n\
         [Metadata]\nTitle: BenchMap\nArtist: RoundD\nCreator: QA\nVersion: Insane\nBeatmapID: {bid}\n\
         [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\nSliderMultiplier: 1.4\nSliderTickRate: 1\n\
         [TimingPoints]\n0,350,4,2,0,100,1,0\n\
         [HitObjects]\n"
    );
    for i in 0..objects {
        let x = 64 + ((i * 73) % 384);
        let y = 64 + ((i * 53) % 256);
        let t = 500 + (i as i64) * 175;
        s.push_str(&format!("{x},{y},{t},1,0,0:0:0:0:\n"));
    }
    s.into_bytes()
}

async fn seed_players(pool: &SqlitePool, count: usize, md5: &str) -> Vec<i64> {
    let countries = ["TH", "JP", "US", "DE"];
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let mut ids = Vec::with_capacity(count);
    for i in 0..count {
        let username = format!("BenchP{i:03}");
        let safe = username.to_ascii_lowercase();
        let country = countries[i % countries.len()];
        let pp = 500.0 - (i as f64) * 1.5;
        let ranked_score = 10_000_000_i64 - (i as i64) * 10_000;
        let uid = sqlx::query(
            "INSERT INTO users (username, safe_name, email, password_hash, country, privileges, restricted)
             VALUES (?1, ?2, ?3, 'x', ?4, 1, 0)",
        )
        .bind(&username)
        .bind(&safe)
        .bind(format!("{safe}@bench.local"))
        .bind(country)
        .execute(&mut *tx)
        .await
        .unwrap()
        .last_insert_rowid();

        sqlx::query(
            "INSERT INTO user_stats (user_id, mode, total_score, ranked_score, playcount, accuracy, pp)
             VALUES (?1, 0, ?2, ?2, 10, 98.5, ?3)",
        )
        .bind(uid)
        .bind(ranked_score)
        .bind(pp)
        .execute(&mut *tx)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO scores
             (user_id, beatmap_md5, mode, score, max_combo, count_300, count_100, count_50, count_miss,
              count_katu, count_geki, perfect, mods, grade, accuracy, pp, status, verification_status)
             VALUES (?1, ?2, 0, ?3, 120, 120, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, ?4, 2, 'simulated_verified')",
        )
        .bind(uid)
        .bind(md5)
        .bind(ranked_score)
        .bind(pp)
        .execute(&mut *tx)
        .await
        .unwrap();

        ids.push(uid);
    }
    tx.commit().await.unwrap();
    ids
}

async fn seed_large_match(pool: &SqlitePool, user_ids: &[i64], games: usize, md5: &str) -> i64 {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let match_id = sqlx::query(
        "INSERT INTO multiplayer_matches (room_id, name, mode, team_type, win_condition)
         VALUES (77, 'Round D 1000-Game Match', 0, 0, 0)",
    )
    .execute(&mut *tx)
    .await
    .unwrap()
    .last_insert_rowid();

    for g in 0..games {
        let game_id = sqlx::query(
            "INSERT INTO multiplayer_match_games
             (match_id, beatmap_id, beatmap_md5, beatmap_name, mode, mods, freemods)
             VALUES (?1, 990001, ?2, ?3, 0, 0, 0)",
        )
        .bind(match_id)
        .bind(md5)
        .bind(format!("RoundD - Bench Track #{g:04} [Insane]"))
        .execute(&mut *tx)
        .await
        .unwrap()
        .last_insert_rowid();

        for (slot, &uid) in user_ids.iter().take(4).enumerate() {
            sqlx::query(
                "INSERT INTO multiplayer_match_scores
                 (game_id, user_id, slot, team, mods, score, max_combo, count_300, count_100, count_50, count_miss, passed)
                 VALUES (?1, ?2, ?3, 0, 0, ?4, 120, 118, 2, 0, 0, 1)",
            )
            .bind(game_id)
            .bind(uid)
            .bind(slot as i64)
            .bind(900_000 - (slot as i64) * 25_000 + (g as i64))
            .execute(&mut *tx)
            .await
            .unwrap();
        }
    }
    tx.commit().await.unwrap();
    match_id
}

#[tokio::test]
async fn round_d_baseline_and_perf_benchmark() {
    let env = spawn_local("bench").await;
    let client = reqwest::Client::new();

    let osu_bytes = synthetic_osu_bytes(990_001, 120);
    let md5 = osu_aio_core::auth::md5_hex(&osu_bytes);
    let md5_pb = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    for (id, map_md5) in [(990_001_i64, md5.as_str()), (990_002_i64, md5_pb)] {
        env.db
            .upsert_beatmap(&BeatmapRecord {
                id,
                set_id: 990_000,
                md5: map_md5.to_string(),
                title: "BenchMap".to_string(),
                artist: "RoundD".to_string(),
                version: "Insane".to_string(),
                creator: "QA".to_string(),
                mode: 0,
                status: 2,
                stars: 4.5,
                bpm: 171.0,
                max_combo: 120,
            })
            .await
            .unwrap();
    }

    let pool = SqlitePool::connect(&env.db_url).await.unwrap();
    let user_ids = seed_players(&pool, 200, &md5).await;

    // 1. Rank calculation (200 players × global + country) + combined single-pass + 40 score submissions
    let t_rank = Instant::now();
    for &uid in &user_ids {
        let gr = env.db.get_global_rank(uid, 0).await.unwrap();
        let cr = env.db.get_country_rank(uid, 0, false).await.unwrap();
        assert!(gr.is_some() && cr.is_some());
    }
    let rank_ms = t_rank.elapsed().as_secs_f64() * 1000.0;

    let t_rank_combined = Instant::now();
    for &uid in &user_ids {
        let (gr, cr) = env
            .db
            .get_global_and_country_ranks(uid, 0, false)
            .await
            .unwrap();
        assert!(gr.is_some() && cr.is_some());
    }
    let rank_combined_ms = t_rank_combined.elapsed().as_secs_f64() * 1000.0;

    let t_submit = Instant::now();
    for (i, &uid) in user_ids.iter().take(40).enumerate() {
        let score_input = NewScoreInput {
            user_id: uid,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 12_000_000 + (i as i64) * 1000,
            max_combo: 120,
            count_300: 118,
            count_100: 2,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: false,
            mods: 0,
            grade: "S".to_string(),
            accuracy: 98.89,
            pp: 520.0 + (i as f64) * 0.5,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        };
        let out = env
            .db
            .save_score_and_update_stats(&score_input)
            .await
            .unwrap();
        assert!(out.new_rank > 0);
    }
    let submit_ms = t_submit.elapsed().as_secs_f64() * 1000.0;

    // 2. CheckedBeatmap PP calculation: 200 scores (100 Vanilla + 100 StandardRelax) across 4 mod sets
    let checked = CheckedBeatmap::from_bytes_verified(osu_bytes, &md5).unwrap();
    let mod_sets = [0u32, 8, 16, 64];
    let mut pp_digest_bytes = Vec::with_capacity(200 * 8);
    let t_pp = Instant::now();
    for i in 0..200usize {
        let base_mod = mod_sets[i % mod_sets.len()];
        let mods = if i >= 100 {
            base_mod | (MOD_RELAX as u32)
        } else {
            base_mod
        };
        let n100 = (i % 6) as u32;
        let n50 = (i % 3) as u32;
        let misses = (i % 2) as u32;
        let n300 = 120 - n100 - n50 - misses;
        let summary = checked
            .calculate_for_mode_with_hits(
                0,
                mods,
                120 - misses,
                PpHitResults {
                    n300,
                    n100,
                    n50,
                    misses,
                    ..Default::default()
                },
            )
            .unwrap();
        pp_digest_bytes.extend_from_slice(&summary.pp.to_bits().to_le_bytes());
    }
    let pp_ms = t_pp.elapsed().as_secs_f64() * 1000.0;
    let pp_sha256 = sha256_hex(&pp_digest_bytes);

    // 3. apply_pp_recalc / PB reselection on 100 players × 3 scores = 300 scores
    let mut updates = Vec::with_capacity(300);
    {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        for (i, &uid) in user_ids.iter().take(100).enumerate() {
            for j in 0..3i64 {
                let sid = sqlx::query(
                    "INSERT INTO scores
                     (user_id, beatmap_md5, mode, score, max_combo, count_300, count_100, count_50, count_miss,
                      count_katu, count_geki, perfect, mods, grade, accuracy, pp, status, verification_status)
                     VALUES (?1, ?2, 0, ?3, 120, 118, 2, 0, 0, 0, 0, 0, 0, 'S', 98.89, ?4, ?5, 'simulated_verified')",
                )
                .bind(uid)
                .bind(md5_pb)
                .bind(500_000 + j * 100_000 + (i as i64))
                .bind(100.0 + (j as f64) * 10.0)
                .bind(if j == 2 { 2 } else { 1 })
                .execute(&mut *tx)
                .await
                .unwrap()
                .last_insert_rowid();
                updates.push((sid, 120.0 + (j as f64) * 15.0));
            }
        }
        tx.commit().await.unwrap();
    }
    let t_recalc = Instant::now();
    let applied = env.db.apply_pp_recalc(md5_pb, &updates).await.unwrap();
    assert!(applied);
    let recalc_ms = t_recalc.elapsed().as_secs_f64() * 1000.0;
    let (pb_count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM scores WHERE beatmap_md5 = ?1 AND status = 2")
            .bind(md5_pb)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pb_count, 100);

    // 4. Match history with 1,000 games × 4 scores = 4,000 scores
    let match_id = seed_large_match(&pool, &user_ids, 1000, &md5).await;
    let t_match = Instant::now();
    let res = client
        .get(format!("{}/api/matches/{match_id}", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let match_bytes = res.bytes().await.unwrap();
    let match_ms = t_match.elapsed().as_secs_f64() * 1000.0;

    // 5. Replay heuristics on 60,000-frame synthetic replay
    let mut frames = Vec::with_capacity(60_000);
    let mut t = 0i64;
    for i in 0..60_000usize {
        t += if i % 5 == 0 { 1 } else { 10 };
        frames.push(ReplayFrame {
            time_ms: t,
            x: ((i * 7) % 512) as f32,
            y: ((i * 3) % 384) as f32,
            keys: 0,
        });
    }
    let verified = VerifiedReplay {
        raw_lzma_bytes: Vec::new(),
        frame_count: frames.len(),
        duration_ms: t,
        had_osr_header: true,
        frames,
    };
    let t_heur = Instant::now();
    let flags = evaluate_replay_heuristics(&verified, 0, 0, true, Some((0, t)));
    let heur_ms = t_heur.elapsed().as_secs_f64() * 1000.0;
    let flag_names: Vec<&str> = flags.iter().map(|f| f.flag_type).collect();

    println!("=== ROUND D BENCHMARK ===");
    println!("rank_200_global_and_country_ms={rank_ms:.2}");
    println!("rank_200_combined_ms={rank_combined_ms:.2}");
    println!("submit_40_scores_ms={submit_ms:.2}");
    println!("pp_200_scores_ms={pp_ms:.2}");
    println!("pp_200_scores_sha256={pp_sha256}");
    println!("pb_recalc_300_scores_ms={recalc_ms:.2}");
    println!("match_1000_games_http_ms={match_ms:.2}");
    println!("match_1000_games_bytes={}", match_bytes.len());
    println!("heuristics_60k_frames_ms={heur_ms:.2}");
    println!("heuristics_flags={flag_names:?}");
}

#[tokio::test]
async fn round_d_match_history_1000_games_pagination_and_snapshot() {
    let env = spawn_local("match_page").await;
    let client = reqwest::Client::new();
    let md5 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 990_003,
            set_id: 990_003,
            md5: md5.to_string(),
            title: "PageMap".to_string(),
            artist: "RoundD".to_string(),
            version: "Hard".to_string(),
            creator: "QA".to_string(),
            mode: 0,
            status: 2,
            stars: 3.5,
            bpm: 150.0,
            max_combo: 100,
        })
        .await
        .unwrap();

    let pool = SqlitePool::connect(&env.db_url).await.unwrap();
    let user_ids = seed_players(&pool, 4, md5).await;
    let match_id = seed_large_match(&pool, &user_ids, 1000, md5).await;

    // Unknown match returns 404
    let missing = client
        .get(format!("{}/api/matches/999999", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);

    // Default page: limit=50, game_count=1000, has_more=true, next_after_game_id=last game id
    let res = client
        .get(format!("{}/api/matches/{match_id}", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let first: Value = res.json().await.unwrap();
    assert_eq!(
        first["game_count"], 1000,
        "game_count must reflect total games"
    );
    assert_eq!(first["limit"], 50, "default limit must be 50");
    assert_eq!(
        first["has_more"], true,
        "1000-game match must set has_more=true"
    );
    let first_games = first["games"].as_array().unwrap();
    assert_eq!(first_games.len(), 50, "default page must contain 50 games");
    let first_last_id = first_games.last().unwrap()["id"].as_i64().unwrap();
    assert_eq!(first["next_after_game_id"], first_last_id);

    // Cursor traversal with limit=100 -> 10 pages, no duplicates, no gaps
    let mut seen_ids = Vec::with_capacity(1000);
    let mut cursor: Option<i64> = None;
    let mut pages = 0usize;
    loop {
        let url = match cursor {
            None => format!("{}/api/matches/{match_id}?limit=100", env.base_url),
            Some(after) => format!(
                "{}/api/matches/{match_id}?limit=100&after_game_id={after}",
                env.base_url
            ),
        };
        let page: Value = client.get(url).send().await.unwrap().json().await.unwrap();
        let games = page["games"].as_array().unwrap();
        pages += 1;
        for g in games {
            assert_eq!(g["scores"].as_array().unwrap().len(), 4);
            seen_ids.push(g["id"].as_i64().unwrap());
        }
        if page["has_more"] == false {
            assert!(page["next_after_game_id"].is_null());
            break;
        }
        cursor = Some(page["next_after_game_id"].as_i64().unwrap());
        assert!(pages < 20, "cursor pagination did not terminate");
    }
    assert_eq!(pages, 10);
    assert_eq!(seen_ids.len(), 1000);
    for w in seen_ids.windows(2) {
        assert!(
            w[0] < w[1],
            "game IDs must be strictly ascending without duplicates"
        );
    }

    // Offset fallback: offset=950&limit=100 -> 50 remaining games, has_more=false
    let tail: Value = client
        .get(format!(
            "{}/api/matches/{match_id}?limit=100&offset=950",
            env.base_url
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tail["games"].as_array().unwrap().len(), 50);
    assert_eq!(tail["has_more"], false);
    assert!(tail["next_after_game_id"].is_null());

    // Snapshot consistency via get_match_history (unbounded internal method)
    let (entry, games, scores) = env.db.get_match_history(match_id).await.unwrap().unwrap();
    assert_eq!(entry.game_count as usize, games.len());
    assert_eq!(scores.len(), 4000);
}
