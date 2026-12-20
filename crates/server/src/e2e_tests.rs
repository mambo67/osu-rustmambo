use std::io::BufReader;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use osu_aio_core::{
    rijndael256, BeatmapRecord, Database, NewScoreInput, ServerConfig, PRIV_FULL_OWNER,
};
use serde_json::Value;

use crate::build_router;
use crate::state::AppState;

struct TempTestEnv {
    base_dir: PathBuf,
    db: Database,
    base_url: String,
    server_handle: tokio::task::JoinHandle<()>,
}

impl Drop for TempTestEnv {
    fn drop(&mut self) {
        self.server_handle.abort();
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}

async fn spawn_test_server(label: &str) -> TempTestEnv {
    let unique = format!(
        "osu_rustmambo_{}_{}_{}",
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
    let config = ServerConfig {
        server_name: "osu!RustMambo-QA".to_string(),
        host: "127.0.0.1".to_string(),
        port: 0,
        domain: "localhost".to_string(),
        database_url: format!("sqlite://{}", db_path.display()),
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
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    TempTestEnv {
        base_dir,
        db,
        base_url: format!("http://{addr}"),
        server_handle,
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

#[allow(clippy::too_many_arguments)]
fn build_full_osr_payload(
    beatmap_md5: &str,
    username: &str,
    c300: u16,
    c100: u16,
    c50: u16,
    cgeki: u16,
    ckatu: u16,
    cmiss: u16,
    score: i32,
    max_combo: u16,
    mods: u32,
    lzma_frames: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0); // mode 0 (osu!standard)
    out.extend_from_slice(&20250101_i32.to_le_bytes());
    write_osu_string(&mut out, beatmap_md5);
    write_osu_string(&mut out, username);
    write_osu_string(&mut out, "0123456789abcdef0123456789abcdef");
    out.extend_from_slice(&c300.to_le_bytes());
    out.extend_from_slice(&c100.to_le_bytes());
    out.extend_from_slice(&c50.to_le_bytes());
    out.extend_from_slice(&cgeki.to_le_bytes());
    out.extend_from_slice(&ckatu.to_le_bytes());
    out.extend_from_slice(&cmiss.to_le_bytes());
    out.extend_from_slice(&score.to_le_bytes());
    out.extend_from_slice(&max_combo.to_le_bytes());
    out.push(if cmiss == 0 { 1 } else { 0 });
    out.extend_from_slice(&mods.to_le_bytes());
    write_osu_string(&mut out, "");
    out.extend_from_slice(&0_i64.to_le_bytes());
    out.extend_from_slice(&(lzma_frames.len() as i32).to_le_bytes());
    out.extend_from_slice(lzma_frames);
    out.extend_from_slice(&1_i64.to_le_bytes());
    out
}

#[allow(clippy::too_many_arguments)]
fn build_score_multipart(
    beatmap_md5: &str,
    username: &str,
    pass_md5: &str,
    osuver: &str,
    c300: i64,
    c100: i64,
    c50: i64,
    cgeki: i64,
    ckatu: i64,
    cmiss: i64,
    score: i64,
    max_combo: i64,
    grade: &str,
    mods: u32,
    replay_bytes: Option<&[u8]>,
) -> (String, Vec<u8>) {
    let raw_score = format!(
        "{beatmap_md5}:{username}:chk:{c300}:{c100}:{c50}:{cgeki}:{ckatu}:{cmiss}:{score}:{max_combo}:True:{grade}:{mods}:True:0:{osuver}"
    );
    let key_raw = format!("osu!-scoreburgr---------{osuver}");
    let mut key = [0u8; 32];
    let kb = key_raw.as_bytes();
    key[..kb.len().min(32)].copy_from_slice(&kb[..kb.len().min(32)]);
    let iv = [0x5au8; 32];
    let cipher = rijndael256::encrypt_cbc_pkcs7(raw_score.as_bytes(), &key, &iv);
    let score_b64 = BASE64.encode(&cipher);
    let iv_b64 = BASE64.encode(iv);

    let boundary = "----osuRustMamboTestBoundary98765";
    let mut body = Vec::new();
    for (k, v) in [
        ("score", score_b64.as_str()),
        ("iv", iv_b64.as_str()),
        ("osuver", osuver),
        ("pass", pass_md5),
        ("bmk", beatmap_md5),
        ("x", "0"),
    ] {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(v.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    if let Some(replay) = replay_bytes {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"score\"; filename=\"replay.osr\"\r\n\
              Content-Type: application/octet-stream\r\n\r\n",
        );
        body.extend_from_slice(replay);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn fixture_osu_10_circles() -> &'static str {
    "osu file format v14\n\n\
[General]\nMode: 0\n\n\
[Metadata]\nTitle:QA Simulation Map\nArtist:RustMambo\nCreator:Tester\nVersion:Insane\n\n\
[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
[TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
[HitObjects]\n\
100,100,1000,1,0,0:0:0:0:\n\
200,100,1500,1,0,0:0:0:0:\n\
300,100,2000,1,0,0:0:0:0:\n\
400,100,2500,1,0,0:0:0:0:\n\
100,200,3000,1,0,0:0:0:0:\n\
200,200,3500,1,0,0:0:0:0:\n\
300,200,4000,1,0,0:0:0:0:\n\
400,200,4500,1,0,0:0:0:0:\n\
100,300,5000,1,0,0:0:0:0:\n\
200,300,5500,1,0,0:0:0:0:\n"
}

fn fixture_valid_frames() -> &'static str {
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

async fn seed_fixture_beatmap(env: &TempTestEnv, id: i64, set_id: i64) -> String {
    let osu_text = format!(
        "{}\n",
        fixture_osu_10_circles().replace("QA Simulation Map", &format!("QA Map {id}"))
    );
    let md5 = md5_hex(osu_text.as_bytes());
    let path = env.base_dir.join("data/beatmaps").join(format!("{id}.osu"));
    std::fs::write(&path, osu_text).unwrap();

    env.db
        .upsert_beatmap(&BeatmapRecord {
            id,
            set_id,
            md5: md5.clone(),
            title: format!("QA Map {id}"),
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
    md5
}

#[tokio::test]
async fn e2e_osu_stable_gameplay_and_replay_verification_flow() {
    let env = spawn_test_server("e2e").await;
    let client = reqwest::Client::new();
    let beatmap_md5 = seed_fixture_beatmap(&env, 990001, 880001).await;

    // 1. Register first user (Owner) and second user (TestGamer player)
    let reg_owner = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "OwnerQa",
            "email": "ownerqa@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_owner.status(), reqwest::StatusCode::CREATED);

    let reg_player = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "TestGamer",
            "email": "gamer@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_player.status(), reqwest::StatusCode::CREATED);
    let player_json: Value = reg_player.json().await.unwrap();
    let player_id = player_json["user"]["id"].as_i64().unwrap();
    let pass_md5 = md5_hex(b"password123");

    // 2. osu!stable Bancho Login (`POST /` with `User-Agent: osu!`)
    let bancho_res = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "TestGamer\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bancho_res.status(), reqwest::StatusCode::OK);
    let cho_token = bancho_res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(!cho_token.is_empty(), "Bancho login must issue cho-token");

    // 3. Pre-play Beatmap Leaderboard lookup
    let pre_lb = client
        .get(format!(
            "{}/web/osu-osz2-getscores.php?c={}&m=0&u=TestGamer&h={}",
            env.base_url, beatmap_md5, pass_md5
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(pre_lb.status(), reqwest::StatusCode::OK);
    let pre_lb_body = pre_lb.text().await.unwrap();
    assert!(pre_lb_body.starts_with("2|false|990001|880001|0|"));

    // 4. Genuine osu!stable Score + Full `.osr` Replay Submission
    let raw_lzma = compress_lzma(fixture_valid_frames());
    let osr_bytes = build_full_osr_payload(
        &beatmap_md5,
        "TestGamer",
        10,
        0,
        0,
        2,
        0,
        0,
        12_000,
        10,
        0,
        &raw_lzma,
    );
    let (ct, mp_body) = build_score_multipart(
        &beatmap_md5,
        "TestGamer",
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
        Some(&osr_bytes),
    );
    let submit_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct)
        .body(mp_body)
        .send()
        .await
        .unwrap();
    assert_eq!(submit_res.status(), reqwest::StatusCode::OK);
    let submit_body = submit_res.text().await.unwrap();
    assert!(submit_body.contains("onlineScoreId:"));
    let score_id: i64 = submit_body
        .split("onlineScoreId:")
        .nth(1)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(score_id > 0);
    let pp_after: f64 = submit_body
        .split("ppAfter:")
        .nth(1)
        .unwrap()
        .split('|')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(pp_after > 0.0, "ranked FC should award > 0 PP");

    // 5. Verify profile API exposes simulated_verified tier + computed PP
    let profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, player_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        profile["top_scores"][0]["verification_status"],
        "simulated_verified"
    );
    assert!(profile["stats"]["pp"].as_f64().unwrap() > 0.0);

    // 6. Verify Global Web Leaderboard & osu!stable Beatmap Leaderboard
    let web_lb: Value = client
        .get(format!("{}/api/leaderboard?mode=0", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(web_lb[0]["username"], "TestGamer");
    assert_eq!(web_lb[0]["rank"], 1);

    let post_lb = client
        .get(format!(
            "{}/web/osu-osz2-getscores.php?c={}&m=0&u=TestGamer&h={}",
            env.base_url, beatmap_md5, pass_md5
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        post_lb.contains(&format!("{score_id}|TestGamer|12000|10|")),
        "unexpected post_lb for score_id={score_id}:\n{post_lb}"
    );
    assert!(
        post_lb.trim_end().ends_with("|1"),
        "has_replay must be 1, got:\n{post_lb}"
    );

    // 7. Replay Download (`/web/osu-getreplay.php`) returns exact raw LZMA bytes
    let dl_res = client
        .get(format!(
            "{}/web/osu-getreplay.php?u=TestGamer&h={}&c={}",
            env.base_url, pass_md5, score_id
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(dl_res.status(), reqwest::StatusCode::OK);
    let dl_bytes = dl_res.bytes().await.unwrap();
    assert_eq!(dl_bytes.as_ref(), raw_lzma.as_slice());

    // 8. Negative E2E: spoofed replay cursor far from hit objects must be rejected
    let bad_lzma =
        compress_lzma("1000|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,450|10|10|1,-12345|0|0|1");
    let (bad_ct, bad_body) = build_score_multipart(
        &beatmap_md5,
        "TestGamer",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        12_500,
        10,
        "X",
        0,
        Some(&bad_lzma),
    );
    let spoof_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", bad_ct)
        .body(bad_body)
        .send()
        .await
        .unwrap();
    assert_eq!(spoof_res.status(), reqwest::StatusCode::BAD_REQUEST);

    // 9. Relax submission classifies as `cursor_simulated`, NOT `simulated_verified`
    let rx_lzma = compress_lzma(
        &fixture_valid_frames()
            .replace("|1,", "|0,")
            .replace("|2,", "|0,"),
    );
    let (rx_ct, rx_body) = build_score_multipart(
        &beatmap_md5,
        "TestGamer",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        3_000,
        10,
        "X",
        128, // MOD_RELAX
        Some(&rx_lzma),
    );
    let rx_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", rx_ct)
        .body(rx_body)
        .send()
        .await
        .unwrap();
    assert_eq!(rx_res.status(), reqwest::StatusCode::OK);
    let after_rx: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, player_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        after_rx["recent_scores"][0]["verification_status"],
        "cursor_simulated"
    );
    assert_eq!(after_rx["recent_scores"][0]["ranking_eligible"], false);
    assert_eq!(
        after_rx["recent_scores"][1]["verification_status"],
        "simulated_verified"
    );
    assert_eq!(after_rx["recent_scores"][1]["ranking_eligible"], true);

    // 10. Verify Relax score did NOT inflate Vanilla stats, total_score, playcount, or top_scores,
    //     while isolated Relax stats (`?rx=1`) record the RX score independently.
    assert_eq!(after_rx["top_scores"].as_array().unwrap().len(), 1);
    assert_eq!(after_rx["stats"]["ranked_score"], 12_000);
    assert_eq!(after_rx["stats"]["total_score"], 12_000);
    assert_eq!(after_rx["stats"]["playcount"], 1);
    assert!(
        after_rx["user"].get("email").is_none(),
        "public user profile must not leak email"
    );
    assert_eq!(after_rx["top_scores"][0]["has_replay"], true);

    let rx_profile: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, player_id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rx_profile["rx"], true);
    assert_eq!(rx_profile["global_rank"], 1);
    assert_eq!(rx_profile["ranking_eligible"], true);
    assert_eq!(rx_profile["stats"]["ranked_score"], 3_000);
    assert_eq!(rx_profile["stats"]["total_score"], 3_000);
    assert_eq!(rx_profile["stats"]["playcount"], 1);
    assert!(rx_profile["stats"]["pp"].as_f64().unwrap() > 0.0);
    assert_eq!(rx_profile["top_scores"].as_array().unwrap().len(), 1);
    assert_eq!(rx_profile["top_scores"][0]["ranking_eligible"], true);
    assert_eq!(rx_profile["recent_scores"].as_array().unwrap().len(), 1);
    assert_eq!(
        rx_profile["recent_scores"][0]["verification_status"],
        "cursor_simulated"
    );
    assert_eq!(rx_profile["recent_scores"][0]["ranking_eligible"], true);

    // 11. Public `/api/scores/recent` returns only ranking-eligible plays and no private data
    let recent_public: Value = client
        .get(format!("{}/api/scores/recent?limit=5", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let recent_arr = recent_public.as_array().unwrap();
    assert_eq!(recent_arr.len(), 1);
    assert_eq!(recent_arr[0]["id"], score_id);
    assert_eq!(recent_arr[0]["has_replay"], true);
    assert!(recent_arr[0].get("email").is_none());

    // 12. Public Web `.osr` download packages a valid `.osr` header matching the stored score
    let web_osr = client
        .get(format!("{}/api/replays/{}", env.base_url, score_id))
        .send()
        .await
        .unwrap();
    assert_eq!(web_osr.status(), reqwest::StatusCode::OK);
    let osr_dl_bytes = web_osr.bytes().await.unwrap();
    let verified_dl = osu_aio_core::verify_replay_payload(
        &osr_dl_bytes,
        &osu_aio_core::ExpectedReplayMeta {
            beatmap_md5: &beatmap_md5,
            username: "TestGamer",
            mode: 0,
            score: 12_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_geki: 2,
            count_katu: 0,
            count_miss: 0,
            mods: 0,
            passed: true,
        },
    )
    .unwrap();
    assert!(verified_dl.had_osr_header);
}

#[tokio::test]
async fn e2e_profile_history_keeps_legacy_and_relax_plays_out_of_rankings() {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::str::FromStr;

    let env = spawn_test_server("history").await;
    let client = reqwest::Client::new();
    let user = env
        .db
        .create_user(
            "HistoryQa",
            "history@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    let rival = env
        .db
        .create_user(
            "LegacyRival",
            "rival@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();

    let fixtures = [
        (
            "11111111111111111111111111111111",
            500_000_i64,
            500.0_f64,
            0_i64,
            "unverified",
        ),
        (
            "22222222222222222222222222222222",
            200_000,
            250.0,
            128,
            "cursor_simulated",
        ),
        (
            "33333333333333333333333333333333",
            150_000,
            120.0,
            0,
            "structural_only",
        ),
        (
            "44444444444444444444444444444444",
            80_000,
            42.5,
            0,
            "simulated_verified",
        ),
    ];

    let mut score_ids = Vec::new();
    for (md5, score, pp, mods, verification_status) in fixtures {
        let outcome = env
            .db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.to_string(),
                mode: 0,
                score,
                max_combo: 100,
                count_300: 95,
                count_100: 5,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 10,
                perfect: true,
                mods,
                grade: "S".to_string(),
                accuracy: if verification_status == "simulated_verified" {
                    98.5
                } else {
                    100.0
                },
                pp,
                passed: true,
                beatmap_ranked: true,
                verification_status: verification_status.to_string(),
                replay_hash: None,
            })
            .await
            .unwrap();
        score_ids.push(outcome.score_id);
    }

    // Insert pre-hardening legacy rows (`status = 2`, `pp > 0`, `verification_status = 'unverified'`)
    // directly into SQLite and inflate `user_stats` to verify `recalculate_all_ranking_stats`
    // excludes them without deleting or reclassifying historical records.
    let db_url = format!("sqlite://{}", env.base_dir.join("data/test.db").display());
    let connect_opts = SqliteConnectOptions::from_str(&db_url)
        .unwrap()
        .busy_timeout(std::time::Duration::from_secs(5));
    let raw_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(connect_opts)
        .await
        .unwrap();

    let legacy_insert = sqlx::query(
        "INSERT INTO scores (
            user_id, beatmap_md5, mode, score, max_combo,
            count_300, count_100, count_50, count_miss, count_katu, count_geki,
            perfect, mods, grade, accuracy, pp, status, verification_status
         ) VALUES (?1, '55555555555555555555555555555555', 0, 600000, 320, 250, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 750.0, 2, 'unverified')",
    )
    .bind(user.id)
    .execute(&raw_pool)
    .await
    .unwrap();
    let direct_legacy_id = legacy_insert.last_insert_rowid();

    sqlx::query(
        "UPDATE user_stats SET ranked_score = 680000, pp = 750.0, accuracy = 100.0 WHERE user_id = ?1 AND mode = 0",
    )
    .bind(user.id)
    .execute(&raw_pool)
    .await
    .unwrap();

    let rival_insert = sqlx::query(
        "INSERT INTO scores (
            user_id, beatmap_md5, mode, score, max_combo,
            count_300, count_100, count_50, count_miss, count_katu, count_geki,
            perfect, mods, grade, accuracy, pp, status, verification_status
         ) VALUES (?1, '66666666666666666666666666666666', 0, 999999, 500, 400, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 999.0, 2, 'unverified')",
    )
    .bind(rival.id)
    .execute(&raw_pool)
    .await
    .unwrap();
    let rival_legacy_id = rival_insert.last_insert_rowid();

    sqlx::query(
        "UPDATE user_stats SET ranked_score = 999999, pp = 999.0, accuracy = 100.0, playcount = 1, total_score = 999999 WHERE user_id = ?1 AND mode = 0",
    )
    .bind(rival.id)
    .execute(&raw_pool)
    .await
    .unwrap();

    env.db.recalculate_all_ranking_stats().await.unwrap();

    let profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, user.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let recent = profile["recent_scores"].as_array().unwrap();
    assert_eq!(
        recent.len(),
        5,
        "profile history must retain every submitted and legacy score"
    );
    for (status, eligible) in [
        ("unverified", false),
        ("cursor_simulated", false),
        ("structural_only", false),
        ("simulated_verified", true),
    ] {
        let row = recent
            .iter()
            .find(|row| row["verification_status"] == status)
            .unwrap_or_else(|| panic!("missing {status} in profile history"));
        assert_eq!(
            row["ranking_eligible"], eligible,
            "wrong eligibility for {status}"
        );
        assert!(
            row["verification_status"].is_string(),
            "every historical row must label its verification status"
        );
    }
    let direct_legacy_row = recent
        .iter()
        .find(|row| row["id"] == direct_legacy_id)
        .expect("direct legacy status=2 score must stay visible in recent_scores");
    assert_eq!(direct_legacy_row["verification_status"], "unverified");
    assert_eq!(direct_legacy_row["ranking_eligible"], false);
    assert_eq!(direct_legacy_row["score"], 600_000);
    assert!((direct_legacy_row["pp"].as_f64().unwrap() - 750.0).abs() < 1e-6);

    let top = profile["top_scores"].as_array().unwrap();
    assert_eq!(top.len(), 1, "top scores must contain only eligible plays");
    assert_eq!(top[0]["id"], score_ids[3]);
    assert_eq!(top[0]["verification_status"], "simulated_verified");
    assert_eq!(top[0]["ranking_eligible"], true);
    assert_eq!(profile["stats"]["ranked_score"], 80_000);
    assert!((profile["stats"]["pp"].as_f64().unwrap() - 42.5).abs() < 1e-6);
    assert!(
        (profile["stats"]["accuracy"].as_f64().unwrap() - 98.5).abs() < 1e-6,
        "accuracy must be computed strictly from eligible scores"
    );
    assert_eq!(profile["stats"]["total_score"], 730_000);
    assert_eq!(profile["stats"]["playcount"], 3);
    assert_eq!(
        profile["global_rank"], 1,
        "eligible 42.5pp player must rank #1 ahead of legacy unverified-only accounts"
    );
    assert_eq!(profile["ranking_eligible"], true);
    assert!(profile["user"].get("email").is_none());

    let user_rx_profile: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, user.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(user_rx_profile["rx"], true);
    assert_eq!(user_rx_profile["global_rank"], 1);
    assert_eq!(user_rx_profile["ranking_eligible"], true);
    assert_eq!(user_rx_profile["stats"]["total_score"], 200_000);
    assert_eq!(user_rx_profile["stats"]["playcount"], 1);
    assert_eq!(user_rx_profile["stats"]["ranked_score"], 200_000);
    assert!((user_rx_profile["stats"]["pp"].as_f64().unwrap() - 250.0).abs() < 1e-6);

    let rival_profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, rival.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rival_profile["recent_scores"].as_array().unwrap().len(), 1);
    assert_eq!(
        rival_profile["recent_scores"][0]["verification_status"],
        "unverified"
    );
    assert_eq!(rival_profile["recent_scores"][0]["ranking_eligible"], false);
    assert!(
        (rival_profile["recent_scores"][0]["pp"].as_f64().unwrap() - 999.0).abs() < 1e-6,
        "historical 999pp unverified score must remain visible in recent_scores"
    );
    assert!(rival_profile["top_scores"].as_array().unwrap().is_empty());
    assert!((rival_profile["stats"]["pp"].as_f64().unwrap() - 0.0).abs() < 1e-6);
    assert_eq!(rival_profile["stats"]["ranked_score"], 0);
    assert!(
        rival_profile["global_rank"].is_null(),
        "user with no ranking-eligible scores must have null global_rank (got {})",
        rival_profile["global_rank"]
    );
    assert_eq!(rival_profile["ranking_eligible"], false);

    let public_recent: Value = client
        .get(format!("{}/api/scores/recent?limit=20", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let public_recent = public_recent.as_array().unwrap();
    assert_eq!(public_recent.len(), 1, "homepage recent must stay filtered");
    assert_eq!(public_recent[0]["id"], score_ids[3]);
    assert_eq!(public_recent[0]["ranking_eligible"], true);
    assert!(public_recent[0].get("email").is_none());

    let leaderboard: Value = client
        .get(format!("{}/api/leaderboard?mode=0&limit=10", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let lb_rows = leaderboard.as_array().unwrap();
    let row = lb_rows
        .iter()
        .find(|row| row["user_id"] == user.id)
        .expect("player must appear on the leaderboard");
    assert_eq!(row["rank"], 1);
    assert_eq!(row["ranking_eligible"], true);
    assert_eq!(row["ranked_score"], 80_000);
    assert!((row["pp"].as_f64().unwrap() - 42.5).abs() < 1e-6);
    assert!((row["accuracy"].as_f64().unwrap() - 98.5).abs() < 1e-6);
    assert!(
        !lb_rows.iter().any(|row| row["user_id"] == rival.id),
        "unranked legacy-only player must not appear on competitive leaderboard"
    );

    // Confirm raw SQLite score history was neither deleted nor reclassified.
    let (raw_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM scores WHERE user_id = ?1")
        .bind(user.id)
        .fetch_one(&raw_pool)
        .await
        .unwrap();
    assert_eq!(raw_count, 5);

    for (legacy_id, expected_pp) in [(direct_legacy_id, 750.0), (rival_legacy_id, 999.0)] {
        let (status, ver_status, pp): (i64, String, f64) =
            sqlx::query_as("SELECT status, verification_status, pp FROM scores WHERE id = ?1")
                .bind(legacy_id)
                .fetch_one(&raw_pool)
                .await
                .unwrap();
        assert_eq!(status, 2);
        assert_eq!(ver_status, "unverified");
        assert!((pp - expected_pp).abs() < 1e-6);
    }

    raw_pool.close().await;
}

#[tokio::test]
async fn stress_concurrent_login_score_submit_and_owner_role_updates() {
    let env = Arc::new(spawn_test_server("stress").await);
    let client = reqwest::Client::new();

    // Seed 24 users (Owner1, Owner2, plus 22 gamers) and 20 beatmaps.
    let owner1 = env
        .db
        .create_user("StressOwnerA", "oa@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let owner2 = env
        .db
        .create_user("StressOwnerB", "ob@example.com", "password123", "TH", false)
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner1.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner2.id, PRIV_FULL_OWNER)
        .await
        .unwrap();

    let mut gamer_creds = Vec::new();
    for i in 0..24 {
        let uname = format!("StressUser{i:02}");
        if i >= 2 {
            env.db
                .create_user(
                    &uname,
                    &format!("u{i}@example.com"),
                    "password123",
                    "TH",
                    false,
                )
                .await
                .unwrap();
            gamer_creds.push(uname);
        } else {
            gamer_creds.push(if i == 0 {
                "StressOwnerA".to_string()
            } else {
                "StressOwnerB".to_string()
            });
        }
    }

    let mut map_md5s = Vec::new();
    for i in 0..20 {
        map_md5s.push(seed_fixture_beatmap(&env, 991000 + i, 891000 + i).await);
    }

    // A. 24 concurrent logins across distinct CF-Connecting-IP headers (all must return 200 OK).
    let mut login_tasks = Vec::new();
    for (idx, uname) in gamer_creds.iter().cloned().enumerate() {
        let c = client.clone();
        let url = format!("{}/api/auth/login", env.base_url);
        login_tasks.push(tokio::spawn(async move {
            let res = c
                .post(url)
                .header("cf-connecting-ip", format!("198.51.100.{}", idx + 10))
                .json(&serde_json::json!({
                    "username": uname,
                    "password": "password123"
                }))
                .send()
                .await
                .unwrap();
            let status = res.status();
            let body: Value = res.json().await.unwrap();
            (
                uname,
                status,
                body["token"].as_str().unwrap_or("").to_string(),
            )
        }));
    }

    let mut tokens = std::collections::HashMap::new();
    for t in login_tasks {
        let (uname, status, tok) = t.await.unwrap();
        assert_eq!(status, reqwest::StatusCode::OK, "login failed for {uname}");
        assert!(!tok.is_empty());
        tokens.insert(uname, tok);
    }

    // B. Trusted-proxy rate limit isolation: hammer IP 203.0.113.55 while 203.0.113.56 stays unaffected.
    let mut saw_429 = false;
    for _ in 0..25 {
        let res = client
            .post(format!("{}/api/auth/login", env.base_url))
            .header("cf-connecting-ip", "203.0.113.55")
            .json(&serde_json::json!({
                "username": "StressUser02",
                "password": "wrongpassword"
            }))
            .send()
            .await
            .unwrap();
        if res.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            saw_429 = true;
            break;
        }
    }
    assert!(
        saw_429,
        "repeated failed logins from single CF IP must hit 429"
    );

    let clean_ip_res = client
        .post(format!("{}/api/auth/login", env.base_url))
        .header("cf-connecting-ip", "203.0.113.56")
        .json(&serde_json::json!({
            "username": "StressUser02",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clean_ip_res.status(), reqwest::StatusCode::OK);

    // C. 20 concurrent osu!stable score submissions with replay simulation.
    let pass_md5 = Arc::new(md5_hex(b"password123"));
    let shared_lzma = Arc::new(compress_lzma(fixture_valid_frames()));
    let mut submit_tasks = Vec::new();
    for (idx, md5) in map_md5s.into_iter().enumerate() {
        let c = client.clone();
        let url = format!("{}/web/osu-submit-modular-selector.php", env.base_url);
        let uname = gamer_creds[idx + 2].clone();
        let pmd5 = pass_md5.clone();
        let lzma = shared_lzma.clone();
        submit_tasks.push(tokio::spawn(async move {
            let (ct, body) = build_score_multipart(
                &md5,
                &uname,
                &pmd5,
                "20250101",
                10,
                0,
                0,
                2,
                0,
                0,
                12_000 + idx as i64,
                10,
                "X",
                0,
                Some(&lzma),
            );
            // Busy (503) is retryable, as a real client would.
            let mut attempt = 0;
            loop {
                let res = c
                    .post(&url)
                    .header("content-type", &ct)
                    .body(body.clone())
                    .send()
                    .await
                    .unwrap();
                let status = res.status();
                let text = res.text().await.unwrap();
                if status != reqwest::StatusCode::SERVICE_UNAVAILABLE || attempt >= 20 {
                    break (status, text);
                }
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        }));
    }
    for t in submit_tasks {
        let (status, body) = t.await.unwrap();
        assert_eq!(
            status,
            reqwest::StatusCode::OK,
            "concurrent score submit failed: {body}"
        );
        assert!(body.contains("onlineScoreId:"));
    }

    // D. 12 concurrent Owner demotion HTTP calls against each other -> Last Owner must remain!
    let tok_a = tokens.get("StressOwnerA").unwrap().clone();
    let tok_b = tokens.get("StressOwnerB").unwrap().clone();
    let mut role_tasks = Vec::new();
    for round in 0..6 {
        let c1 = client.clone();
        let u1 = format!("{}/api/admin/users/{}/role", env.base_url, owner2.id);
        let t1 = tok_a.clone();
        role_tasks.push(tokio::spawn(async move {
            let r = c1
                .patch(u1)
                .bearer_auth(t1)
                .json(&serde_json::json!({ "role": "player" }))
                .send()
                .await
                .unwrap();
            (round * 2, r.status())
        }));

        let c2 = client.clone();
        let u2 = format!("{}/api/admin/users/{}/role", env.base_url, owner1.id);
        let t2 = tok_b.clone();
        role_tasks.push(tokio::spawn(async move {
            let r = c2
                .patch(u2)
                .bearer_auth(t2)
                .json(&serde_json::json!({ "role": "player" }))
                .send()
                .await
                .unwrap();
            (round * 2 + 1, r.status())
        }));
    }

    let mut ok_calls = 0usize;
    let mut denied_or_blocked = 0usize;
    for t in role_tasks {
        let (_, status) = t.await.unwrap();
        assert!(
            !status.is_server_error(),
            "role update must never 500 under contention (got {status})"
        );
        if status == reqwest::StatusCode::OK {
            ok_calls += 1;
        } else if status == reqwest::StatusCode::FORBIDDEN
            || status == reqwest::StatusCode::BAD_REQUEST
        {
            denied_or_blocked += 1;
        }
    }
    assert!(ok_calls >= 1, "one owner demotion should succeed");
    assert!(
        denied_or_blocked >= 6,
        "demoted/last owner requests must be blocked, got denied_or_blocked={denied_or_blocked}"
    );
    assert_eq!(
        env.db.count_owners().await.unwrap(),
        1,
        "at least 1 Owner must survive concurrent demotions"
    );
}

#[tokio::test]
async fn api_unknown_routes_return_json_404_without_breaking_spa_fallback() {
    let env = spawn_test_server("api_fallback").await;
    let client = reqwest::Client::new();

    // Unknown API routes must be structured JSON 404s, never the SPA HTML fallback.
    for path in ["/api/does-not-exist", "/api"] {
        let res = client
            .get(format!("{}{}", env.base_url, path))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), reqwest::StatusCode::NOT_FOUND, "{path}");
        let content_type = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            content_type.starts_with("application/json"),
            "expected JSON 404 for {path}, got {content_type}"
        );
        let body: Value = res.json().await.unwrap();
        assert!(body.get("error").and_then(Value::as_str).is_some());
    }

    // Registered API routes remain JSON and keep their existing shape.
    let res = client
        .get(format!("{}/api/scores/recent?limit=1", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    assert!(res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .starts_with("application/json"));
    let body: Value = res.json().await.unwrap();
    assert!(body.is_array());

    // Normal client-side routes still receive the embedded SPA document.
    let res = client
        .get(format!("{}/leaderboard/client-route", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    let content_type = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        content_type.starts_with("text/html"),
        "expected SPA HTML fallback, got {content_type}"
    );
    let body = res.text().await.unwrap();
    assert!(body.contains("/assets/"));
}

#[tokio::test]
async fn e2e_rx_high_score_submit_and_isolated_leaderboard() {
    check_rx_map(2).await;
}

#[tokio::test]
async fn qualified_and_loved_do_not_award_rx_rank() {
    for status in [4, 5] {
        check_rx_map(status).await;
    }
}

async fn check_rx_map(status: i64) {
    use std::fmt::Write as _;

    let env = spawn_test_server("rx_leaderboard").await;
    let client = reqwest::Client::new();

    // Seed user and compute legacy MD5 password matching osu!stable submission format.
    let player = env
        .db
        .create_user("RelaxAce", "rxace@example.com", "pw123456", "TH", false)
        .await
        .unwrap();
    let pass_md5 = md5_hex(b"pw123456");

    // Seed a 70-circle beatmap so ScoreV1 combo scaling cleanly exceeds 100,000 score.
    let mut osu_text = String::from(
        "osu file format v14\n\n\
         [General]\nMode: 0\n\n\
         [Metadata]\nTitle:RX Marathon\nArtist:RustMambo\nCreator:Tester\nVersion:Insane\n\n\
         [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
         [TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
         [HitObjects]\n",
    );
    let mut frames = String::from("0|256|192|0,-100|256|192|0,");
    let mut prev_t = -100i64;
    for i in 0..70i64 {
        let x = 100 + (i % 5) * 75;
        let y = 100 + ((i / 5) % 4) * 65;
        let t = 1000 + i * 250;
        let _ = writeln!(osu_text, "{x},{y},{t},1,0,0:0:0:0:");
        let dt = t - prev_t;
        let _ = write!(frames, "{dt}|{x}|{y}|0,");
        prev_t = t;
    }
    frames.push_str("-12345|0|0|9999");

    let beatmap_md5 = md5_hex(osu_text.as_bytes());
    let path = env.base_dir.join("data/beatmaps").join("900128.osu");
    std::fs::write(&path, &osu_text).unwrap();

    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 900_128,
            set_id: 900_100,
            md5: beatmap_md5.clone(),
            title: "RX Marathon".to_string(),
            artist: "RustMambo".to_string(),
            version: "Insane".to_string(),
            creator: "Tester".to_string(),
            mode: 0,
            status,
            stars: 3.4,
            bpm: 120.0,
            max_combo: 70,
        })
        .await
        .unwrap();

    // 1. Realistic osu!standard (RX) submission (70 * 300 = 21_000, no combo multiplier) must succeed and award Relax PP.
    let rx_lzma = compress_lzma(&frames);
    let (rx_ct, rx_body) = build_score_multipart(
        &beatmap_md5,
        "RelaxAce",
        &pass_md5,
        "20250101",
        70,
        0,
        0,
        14,
        0,
        0,
        21_000,
        70,
        "X",
        128,
        Some(&rx_lzma),
    );
    let rx_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", rx_ct)
        .body(rx_body)
        .send()
        .await
        .unwrap();
    assert_eq!(rx_res.status(), reqwest::StatusCode::OK);
    let submit_text = rx_res.text().await.unwrap();

    // Actual stable query names: h is a package checksum, ha is the player hash.
    let stable_url = format!(
        "{}/web/osu-osz2-getscores.php?c={beatmap_md5}&m=0&us=RelaxAce&ha={pass_md5}&h=package&v=1",
        env.base_url
    );
    let board = client
        .get(format!("{stable_url}&mods=128"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let lines: Vec<_> = board.lines().collect();
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[0], format!("{status}|false|900128|900100|1|0|"));
    assert_eq!(lines[4], lines[5]);
    let fields: Vec<_> = lines[4].split('|').collect();
    assert_eq!(fields.len(), 16);
    assert_eq!(
        (fields[1], fields[2], fields[11], fields[13], fields[15]),
        ("RelaxAce", "21000", "128", "1", "1")
    );

    // 2. RX profile & RX leaderboard show RelaxAce #1 with real PP; Vanilla stays empty/unranked.
    let rx_profile: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, player.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rx_profile["rx"], true);
    if matches!(status, 4 | 5) {
        assert!(submit_text.contains("rankAfter:0"), "{submit_text}");
        assert!(rx_profile["global_rank"].is_null());
        assert_eq!(rx_profile["stats"]["ranked_score"], 0);
        assert_eq!(rx_profile["stats"]["total_score"], 21_000);
        assert_eq!(rx_profile["recent_scores"][0]["ranking_eligible"], false);
        assert!(env
            .db
            .get_leaderboard_rx(10, None)
            .await
            .unwrap()
            .is_empty());
        return;
    }
    assert!(submit_text.contains("rankAfter:1"), "{submit_text}");
    assert_eq!(rx_profile["global_rank"], 1);
    assert_eq!(rx_profile["ranking_eligible"], true);
    assert_eq!(rx_profile["stats"]["ranked_score"], 21_000);
    assert_eq!(rx_profile["stats"]["total_score"], 21_000);
    assert_eq!(rx_profile["stats"]["playcount"], 1);
    assert!(rx_profile["stats"]["pp"].as_f64().unwrap() > 1.0);
    assert_eq!(rx_profile["top_scores"].as_array().unwrap().len(), 1);
    assert_eq!(
        rx_profile["top_scores"][0]["verification_status"],
        "cursor_simulated"
    );

    let vanilla_profile: Value = client
        .get(format!("{}/api/users/{}?mode=0", env.base_url, player.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vanilla_profile["rx"], false);
    assert!(vanilla_profile["global_rank"].is_null());
    assert_eq!(vanilla_profile["ranking_eligible"], false);
    assert_eq!(vanilla_profile["stats"]["ranked_score"], 0);
    assert_eq!(vanilla_profile["stats"]["total_score"], 0);
    assert_eq!(vanilla_profile["stats"]["playcount"], 0);
    assert!((vanilla_profile["stats"]["pp"].as_f64().unwrap() - 0.0).abs() < 1e-6);
    assert!(vanilla_profile["top_scores"].as_array().unwrap().is_empty());

    let rx_lb: Value = client
        .get(format!(
            "{}/api/leaderboard?mode=0&rx=1&limit=10",
            env.base_url
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rx_lb_rows = rx_lb.as_array().unwrap();
    assert_eq!(rx_lb_rows.len(), 1);
    assert_eq!(rx_lb_rows[0]["user_id"], player.id);
    assert_eq!(rx_lb_rows[0]["rank"], 1);
    assert_eq!(rx_lb_rows[0]["ranking_eligible"], true);

    let vanilla_lb: Value = client
        .get(format!("{}/api/leaderboard?mode=0&limit=10", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(vanilla_lb.as_array().unwrap().is_empty());

    let rx_recent: Value = client
        .get(format!("{}/api/scores/recent?limit=5&rx=1", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rx_recent.as_array().unwrap().len(), 1);
    assert_eq!(rx_recent[0]["score"], 21_000);

    let vanilla_recent: Value = client
        .get(format!("{}/api/scores/recent?limit=5", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(vanilla_recent.as_array().unwrap().is_empty());

    // 3. Combo-inflated RX score above the real ScoreV1 Relax bound must be rejected 400.
    let (spoof_ct, spoof_body) = build_score_multipart(
        &beatmap_md5,
        "RelaxAce",
        &pass_md5,
        "20250101",
        70,
        0,
        0,
        14,
        0,
        0,
        120_000,
        70,
        "X",
        128,
        Some(&rx_lzma),
    );
    let spoof_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", spoof_ct)
        .body(spoof_body)
        .send()
        .await
        .unwrap();
    assert_eq!(spoof_res.status(), reqwest::StatusCode::BAD_REQUEST);

    // 4. RX submission without replay bytes records unverified history without inflating RX PP/ranked_score.
    let (noreplay_ct, noreplay_body) = build_score_multipart(
        &beatmap_md5,
        "RelaxAce",
        &pass_md5,
        "20250101",
        70,
        0,
        0,
        14,
        0,
        0,
        20_000,
        70,
        "X",
        128,
        None,
    );
    let noreplay_res = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", noreplay_ct)
        .body(noreplay_body)
        .send()
        .await
        .unwrap();
    assert_eq!(noreplay_res.status(), reqwest::StatusCode::OK);

    let after_noreplay: Value = client
        .get(format!(
            "{}/api/users/{}?mode=0&rx=1",
            env.base_url, player.id
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_noreplay["stats"]["ranked_score"], 21_000);
    assert_eq!(after_noreplay["stats"]["total_score"], 41_000);
    assert_eq!(after_noreplay["stats"]["playcount"], 2);
    assert_eq!(
        after_noreplay["recent_scores"][0]["verification_status"],
        "unverified"
    );
    assert_eq!(
        after_noreplay["recent_scores"][0]["ranking_eligible"],
        false
    );

    let after = client
        .get(format!("{stable_url}&mods=128"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(after, board, "unverified history must not displace the PB");
}

#[tokio::test]
async fn stable_rx_switching_filters_and_off_page_personal_best() {
    let env = spawn_test_server("stable_rx").await;
    let md5 = seed_fixture_beatmap(&env, 910000, 910001).await;
    let player = env
        .db
        .create_user("Switcher", "switch@example.org", "testpass123", "TH", false)
        .await
        .unwrap();
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50)
        INSERT INTO users(username,safe_name,email,password_hash)
        SELECT 'Rival'||i,'rival'||i,i||'@example.org','!' FROM n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,status,verification_status)
        SELECT id,?,0,500,1,1,0,0,0,128,'X',100,2,'cursor_simulated' FROM users WHERE username LIKE 'Rival%' ORDER BY id")
        .bind(&md5).execute(&pool).await.unwrap();
    for (score, mods, tier) in [
        (400, 136, "cursor_simulated"),
        (100, 0, "simulated_verified"),
        (900, 128, "unverified"),
        (1000, 128 + 8192, "cursor_simulated"),
    ] {
        sqlx::query("INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,status,verification_status)
           VALUES(?,?,0,?,1,1,0,0,0,?,'X',100,2,?)")
        .bind(player.id).bind(&md5).bind(score).bind(mods).bind(tier).execute(&pool).await.unwrap();
    }
    pool.close().await;
    let hash = md5_hex(b"testpass123");
    let base = format!("{}/web/osu-osz2-getscores.php?c={md5}", env.base_url);
    let auth = format!("us=Switcher&ha={hash}&h=package");
    let client = reqwest::Client::new();
    let fetch = |params: &str| client.get(format!("{base}&{params}")).send();
    for (params, expected, count, rank) in [
        ("m=0&v=1&mods=0", 100, 1, 1),
        ("m=0&v=1&mods=136", 400, 50, 51),
        ("m=0&v=2&mods=136", 400, 1, 1),
        ("m=0", 100, 1, 1),
    ] {
        let response = fetch(&format!("{params}&{auth}"))
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        let lines: Vec<_> = response.lines().collect();
        assert_eq!(lines.len(), 5 + count);
        assert_eq!(lines[0].split('|').nth(4).unwrap(), count.to_string());
        let pb: Vec<_> = lines[4].split('|').collect();
        assert_eq!(pb[1], "Switcher");
        assert_eq!(pb[2], expected.to_string());
        assert_eq!(pb[13], rank.to_string());
        if count == 50 {
            for (i, line) in lines[5..].iter().enumerate() {
                let fields: Vec<_> = line.split('|').collect();
                assert_eq!(fields[1], format!("Rival{}", i + 1));
                assert_eq!(fields[11], "128");
                assert_eq!(fields[13], (i + 1).to_string());
            }
        } else {
            assert_eq!(lines[4], lines[5]);
        }
    }
    for (params, count) in [("m=1&mods=128", 0), ("m=0&mods=128&v=2", 50)] {
        let response = fetch(&format!("{params}&{auth}"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let lines: Vec<_> = response.lines().collect();
        assert_eq!(lines.len(), 5 + count);
        assert!(lines[4].is_empty());
    }
    assert_eq!(
        fetch("m=0&us=Switcher&ha=bad&mods=128")
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
}

fn assert_public(data: &Value) {
    match data {
        Value::Object(fields) => {
            for (k, v) in fields {
                assert!(![
                    "email",
                    "password",
                    "password_hash",
                    "secret",
                    "token",
                    "privileges",
                    "safe_name",
                    "session",
                    "database_url"
                ]
                .contains(&k.as_str()));
                assert_public(v);
            }
        }
        Value::Array(rows) => rows.iter().for_each(assert_public),
        _ => (),
    }
}

#[tokio::test]
async fn community_search_and_map_boards() {
    let env = spawn_test_server("community").await;
    let md5 = seed_fixture_beatmap(&env, 910020, 910021).await;
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::raw_sql(r"INSERT INTO users(id,username,safe_name,email,password_hash) VALUES
        (2,'Blue Moon','blue_moon','a@example.org','!'),
        (3,'BlueSky','bluesky','b@example.org','!'),
        (4,'Test%\','test%\','c@example.org','!');
        INSERT INTO user_stats(user_id,mode,pp,ranked_score) VALUES (2,0,10,200),(3,0,50,100),(4,0,0,0);").execute(&pool).await.unwrap();
    for (uid, mods, score, pp, tier) in [
        (2, 0, 200, 10, "simulated_verified"),
        (3, 0, 100, 50, "simulated_verified"),
        (2, 128, 80, 40, "cursor_simulated"),
        (3, 128, 50, 60, "cursor_simulated"),
        (4, 128, 999, 999, "unverified"),
    ] {
        sqlx::query("INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
        VALUES(?,?,0,?,1,1,0,0,0,?,'X',100,?,2,?)").bind(uid).bind(&md5).bind(score).bind(mods).bind(pp).bind(tier).execute(&pool).await.unwrap();
    }
    pool.close().await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    for (query, n) in [
        ("bLuE", 2),
        ("moon", 1),
        ("blue&limit=1", 1),
        ("BanchoBot", 0),
        ("nobody", 0),
        ("%20", 0),
        ("", 0),
        ("%25", 1),
        ("_", 1),
        ("%5C", 1),
    ] {
        let rows: Value = client
            .get(format!("{base}/users/search?q={query}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_public(&rows);
        assert_eq!(rows.as_array().unwrap().len(), n, "{query}");
        if n > 0 {
            assert_eq!(rows[0].as_object().unwrap().len(), 7);
        }
        if query == "_" {
            assert_eq!(rows[0]["id"], 2);
            assert_eq!(rows[0]["global_rank"], 2);
            assert_eq!(rows[0]["ranking_eligible"], true);
        }
        if query == "%25" {
            assert!(rows[0]["global_rank"].is_null());
            assert_eq!(rows[0]["ranking_eligible"], false);
        }
    }
    assert!(client
        .get(format!("{base}/users/2"))
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    for (rx, uid) in [(0, 2), (1, 3)] {
        let data: Value = client
            .get(format!("{base}/beatmaps/{md5}?rx={rx}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_public(&data);
        assert_eq!(data["beatmap"]["md5"], md5);
        assert_eq!(data["scores"].as_array().unwrap().len(), 2);
        let row = &data["scores"][0];
        assert_eq!(row["user_id"], uid);
        assert_eq!(row["rank"], 1);
        assert_eq!(row["ranking_eligible"], true);
        assert_eq!(row["has_replay"], false);
    }
    env.db.update_beatmap_status(&md5, 5).await.unwrap();
    let local: Value = client
        .get(format!("{base}/beatmaps/{md5}?rx=1&limit=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(local["scores"].as_array().unwrap().len(), 1);
    assert_eq!(local["scores"][0]["ranking_eligible"], false);
    for missing in ["bad", "00000000000000000000000000000000"] {
        let r = client
            .get(format!("{base}/beatmaps/{missing}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404);
        assert_eq!(
            r.json::<Value>().await.unwrap()["error"],
            "Beatmap not found"
        );
    }
    assert_eq!(
        client
            .get(format!("{base}/beatmaps/{md5}?rx=1&mode=1"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
}

#[tokio::test]
async fn beatmap_search_filters_pagination_and_privacy() {
    let env = spawn_test_server("beatmap-search").await;
    let maps = [
        (
            920001,
            "a",
            "Blue Sky",
            "Aurora",
            "Insane",
            "MapperOne",
            0,
            2,
            5.5,
        ),
        (
            920002,
            "b",
            "blue moon",
            "Luna",
            "Hard",
            "Someone",
            0,
            5,
            3.0,
        ),
        (
            920003,
            "c",
            "100%_Fun\\Day",
            "Party",
            "Extra",
            "MapperOne",
            1,
            2,
            7.25,
        ),
        (
            920004,
            "d",
            "Quiet Rain",
            "Aurora",
            "Easy",
            "Calm",
            3,
            0,
            1.2,
        ),
    ];
    for (id, ch, title, artist, version, creator, mode, status, stars) in maps {
        env.db
            .upsert_beatmap(&BeatmapRecord {
                id,
                set_id: id + 1,
                md5: ch.repeat(32),
                title: title.to_string(),
                artist: artist.to_string(),
                version: version.to_string(),
                creator: creator.to_string(),
                mode,
                status,
                stars,
                bpm: 180.0,
                max_combo: 1000,
            })
            .await
            .unwrap();
    }
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::raw_sql(
        "INSERT INTO users(id,username,safe_name,email,password_hash) VALUES
            (2,'Searcher','searcher','s@example.org','!'),
            (3,'Other','other','o@example.org','!')",
    )
    .execute(&pool)
    .await
    .unwrap();
    // Map a: two real scores plus a BanchoBot score that must not be counted.
    for (uid, ch) in [(2, "a"), (3, "a"), (1, "a"), (2, "b"), (2, "c")] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,1000,10,10,0,0,0,0,'X',100,10,2,'simulated_verified')",
        )
        .bind(uid)
        .bind(ch.repeat(32))
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let client = reqwest::Client::new();
    let base = format!("{}/api/beatmaps/search", env.base_url);
    let get = |qs: &str| {
        let client = client.clone();
        let url = format!("{base}?{qs}");
        async move {
            client
                .get(url)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };

    // Case-insensitive substring over title/artist/version/creator.
    for (qs, total) in [
        ("q=BLUE", 2),
        ("q=aurora", 2),
        ("q=insane", 1),
        ("q=mapperone", 2),
        ("q=nothing-matches-this", 0),
    ] {
        let data = get(qs).await;
        assert_public(&data);
        assert_eq!(data["total"], total, "{qs}");
        assert_eq!(
            data["items"].as_array().unwrap().len(),
            total as usize,
            "{qs}"
        );
    }
    let blue = get("q=BLUE").await;
    assert_eq!(blue["items"][0]["title"], "Blue Sky");
    assert_eq!(
        blue["items"][0]["score_count"], 2,
        "BanchoBot must be excluded"
    );
    assert_eq!(blue["items"][1]["score_count"], 1);
    assert_eq!(blue["items"][0].as_object().unwrap().len(), 13);

    // LIKE wildcards in the query match literally.
    for qs in ["q=%25", "q=_", "q=%5C"] {
        let data = get(qs).await;
        assert_eq!(data["total"], 1, "{qs}");
        assert_eq!(data["items"][0]["id"], 920003, "{qs}");
    }

    // Mode/status/star filters.
    for (qs, total) in [
        ("mode=1", 1),
        ("mode=0", 2),
        ("status=5", 1),
        ("status=0", 1),
        ("status=2", 2),
        ("min_stars=5", 2),
        ("max_stars=3", 2),
        ("min_stars=3&max_stars=6", 2),
        ("q=aurora&max_stars=2", 1),
    ] {
        let data = get(qs).await;
        assert_public(&data);
        assert_eq!(data["total"], total, "{qs}");
    }

    // Pagination, clamping and ordering (score_count desc first).
    let page1 = get("limit=2&offset=0").await;
    assert_eq!(page1["total"], 4);
    assert_eq!(page1["limit"], 2);
    assert_eq!(page1["offset"], 0);
    assert_eq!(page1["items"][0]["id"], 920001);
    assert_eq!(page1["items"].as_array().unwrap().len(), 2);
    let page2 = get("limit=2&offset=2").await;
    assert_eq!(page2["items"].as_array().unwrap().len(), 2);
    assert_eq!(page2["items"][1]["id"], 920004);
    assert_eq!(page2["items"][1]["score_count"], 0);
    let clamped = get("limit=100&offset=-5").await;
    assert_eq!(clamped["limit"], 50);
    assert_eq!(clamped["offset"], 0);
    assert_eq!(clamped["items"].as_array().unwrap().len(), 4);
    let beyond = get("offset=99").await;
    assert_eq!(beyond["total"], 4);
    assert!(beyond["items"].as_array().unwrap().is_empty());

    // Invalid filters are rejected, not silently ignored.
    for qs in [
        "mode=4",
        "mode=-1",
        "status=1",
        "min_stars=6&max_stars=5",
        "min_stars=NaN",
        "sort=invalid",
    ] {
        let res = client.get(format!("{base}?{qs}")).send().await.unwrap();
        assert_eq!(res.status(), 400, "{qs}");
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }

    // Default sort prioritizes Ranked (status=2) over higher-star Loved/Pending
    // when score_count ties at 0, while maps with scores still come first.
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 920005,
            set_id: 920006,
            md5: "e".repeat(32),
            title: "Mega Loved".to_string(),
            artist: "Chaos".to_string(),
            version: "Impossible".to_string(),
            creator: "MapperTwo".to_string(),
            mode: 0,
            status: 5,
            stars: 99.0,
            bpm: 300.0,
            max_combo: 2000,
        })
        .await
        .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 920006,
            set_id: 920007,
            md5: "f".repeat(32),
            title: "Alpha Ranked".to_string(),
            artist: "Order".to_string(),
            version: "Normal".to_string(),
            creator: "MapperThree".to_string(),
            mode: 0,
            status: 2,
            stars: 2.0,
            bpm: 120.0,
            max_combo: 200,
        })
        .await
        .unwrap();

    let default_all = get("limit=10").await;
    let default_ids: Vec<i64> = default_all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        default_ids,
        vec![920001, 920003, 920002, 920006, 920005, 920004],
        "scored maps first (2,1,1), then Ranked (920006) ahead of 99* Loved (920005) and Pending (920004)"
    );

    let by_stars_desc = get("sort=stars_desc&limit=10").await;
    assert_eq!(by_stars_desc["items"][0]["id"], 920005);

    let by_stars_asc = get("sort=stars_asc&limit=10").await;
    assert_eq!(by_stars_asc["items"][0]["id"], 920004);

    let by_bpm_desc = get("sort=bpm_desc&limit=10").await;
    assert_eq!(by_bpm_desc["items"][0]["id"], 920005);

    let by_title_asc = get("sort=title_asc&limit=10").await;
    assert_eq!(by_title_asc["items"][0]["id"], 920003); // "100%_Fun\\Day"

    // The legacy staff list endpoint keeps its original shape.
    let legacy: Value = client
        .get(format!("{}/api/beatmaps", env.base_url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(legacy.as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn community_avatar_lifecycle() {
    use image::ImageFormat::{Jpeg, Png, WebP};
    let env = spawn_test_server("avatars").await;
    let client = reqwest::Client::new();
    let base = &env.base_url;
    let auth: Value = client
        .post(format!("{base}/api/auth/register"))
        .json(&serde_json::json!({
            "username":"AvatarQA","password":"ExampleTest123","email":"avatar@example.org"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bearer = auth["token"].as_str().unwrap();
    let id = auth["user"]["id"].as_i64().unwrap();
    let url = format!("{base}/api/users/me/avatar");
    let view = format!("{base}/a/{id}");
    assert_eq!(client.post(&url).send().await.unwrap().status(), 401);
    assert_eq!(client.delete(&url).send().await.unwrap().status(), 401);
    for fmt in [Png, Jpeg, WebP] {
        // Non-square input must be center-cropped and resized to 256x256 PNG,
        // whatever supported format was uploaded.
        let source =
            image::DynamicImage::ImageRgba8(image::ImageBuffer::from_fn(400, 200, |x, y| {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
            }));
        let mut buf = std::io::Cursor::new(Vec::new());
        source.write_to(&mut buf, fmt).unwrap();
        let bytes = buf.into_inner();
        let post = client.post(&url).bearer_auth(bearer);
        let post = if fmt == Jpeg {
            let mut body=b"--qa\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
            body.extend(&bytes);
            body.extend(b"\r\n--qa--\r\n");
            post.header("content-type", "multipart/form-data; boundary=qa")
                .body(body)
        } else {
            post.body(bytes.clone())
        };
        let response = post.send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.json::<Value>().await.unwrap()["avatar_url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/a/{id}?v=")));
        for req in [
            client.get(&view),
            client
                .get(format!("{base}/{id}"))
                .header("host", "a.example.org"),
        ] {
            let res = req.send().await.unwrap();
            assert_eq!(res.status(), 200);
            assert_eq!(res.headers()["content-type"], "image/png");
            assert_eq!(res.headers()["x-content-type-options"], "nosniff");
            assert_eq!(
                res.headers()["cache-control"],
                "public, max-age=60, must-revalidate"
            );
            let served = res.bytes().await.unwrap();
            assert_ne!(served, bytes);
            assert_eq!(image::guess_format(&served).unwrap(), Png);
            let decoded = image::load_from_memory(&served).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (256, 256));
        }
    }
    for (body, code) in [
        (b"<svg/>".to_vec(), 400),
        (b"\x89PNG\r\n\x1a\njunk".to_vec(), 400),
        (vec![0u8; 2 * 1024 * 1024 + 1], 413),
    ] {
        let res = client
            .post(&url)
            .bearer_auth(bearer)
            .header("content-type", "image/png")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), code);
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    for bad in ["0", "-1", "%2E%2E%2Ftest.db", "abc"] {
        assert_eq!(
            client
                .get(format!("{base}/a/{bad}"))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }
    assert_eq!(
        client.get(&view).send().await.unwrap().headers()["content-type"],
        "image/png"
    );
    assert_eq!(
        client
            .delete(&url)
            .bearer_auth(bearer)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client.get(&view).send().await.unwrap().headers()["content-type"],
        "image/svg+xml"
    );
}

#[tokio::test]
async fn beatmap_difficulties_has_scores_country_and_profile_upgrades() {
    let env = spawn_test_server("upgrades").await;
    // One set with three difficulties (two modes), one Loved map with a
    // score, and one map with set_id 0.
    for (id, set_id, ch, version, mode, status, stars) in [
        (701, 700, "a", "Easy", 0, 2, 1.5),
        (702, 700, "b", "Insane", 0, 2, 5.5),
        (703, 700, "c", "Oni", 1, 2, 4.0),
        (801, 800, "d", "Loved Diff", 0, 5, 6.0),
        (802, 0, "e", "Orphan", 0, 2, 2.0),
    ] {
        env.db
            .upsert_beatmap(&BeatmapRecord {
                id,
                set_id,
                md5: ch.repeat(32),
                title: "Upgrade Song".to_string(),
                artist: "Artist".to_string(),
                version: version.to_string(),
                creator: "Mapper".to_string(),
                mode,
                status,
                stars,
                bpm: 180.0,
                max_combo: 1000,
            })
            .await
            .unwrap();
    }
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::raw_sql(
        "INSERT INTO users(id,username,safe_name,email,password_hash,country) VALUES
            (2,'ThaiOne','thaione','t1@example.org','!','TH'),
            (3,'ThaiTwo','thaitwo','t2@example.org','!','th'),
            (4,'JapanOne','japanone','j1@example.org','!','JP'),
            (5,'Unranked','unranked','u@example.org','!','TH');
         INSERT INTO user_stats(user_id,mode,pp,ranked_score) VALUES
            (2,0,100,1000),(3,0,50,500),(4,0,200,2000),(5,0,0,0);",
    )
    .execute(&pool)
    .await
    .unwrap();
    // (user, map, grade, pp, verification)
    for (uid, ch, grade, pp, tier) in [
        (2, "a", "XH", 60, "simulated_verified"),
        (2, "b", "S", 40, "simulated_verified"),
        // Loved-map PB: map-local only, must not count toward grade counts.
        (2, "d", "X", 999, "simulated_verified"),
        (3, "a", "A", 50, "simulated_verified"),
        (4, "a", "X", 200, "simulated_verified"),
        (5, "a", "X", 10, "unverified"),
    ] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,1000,10,10,0,0,0,0,?,100,?,2,?)",
        )
        .bind(uid)
        .bind(ch.repeat(32))
        .bind(grade)
        .bind(pp)
        .bind(tier)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let get = |url: String| {
        let client = client.clone();
        async move {
            client
                .get(url)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };

    // Difficulty switcher: same set, ordered mode ASC, stars ASC.
    let board = get(format!("{base}/beatmaps/{}", "b".repeat(32))).await;
    assert_public(&board);
    let diffs = board["difficulties"].as_array().unwrap();
    assert_eq!(
        diffs
            .iter()
            .map(|d| d["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![701, 702, 703]
    );
    assert_eq!(diffs[0]["version"], "Easy");
    assert_eq!(diffs[2]["mode"], 1);
    assert_eq!(diffs[0].as_object().unwrap().len(), 9);
    // set_id <= 0 returns an empty difficulties list.
    let orphan = get(format!("{base}/beatmaps/{}", "e".repeat(32))).await;
    assert_eq!(orphan["difficulties"].as_array().unwrap().len(), 0);

    // has_scores filters to maps with real player scores.
    for qs in ["has_scores=1", "has_scores=true"] {
        let data = get(format!("{base}/beatmaps/search?{qs}")).await;
        assert_public(&data);
        assert_eq!(data["total"], 3, "{qs}");
    }
    let all = get(format!("{base}/beatmaps/search")).await;
    assert_eq!(all["total"], 5);

    // Country leaderboard: ranks restart at 1 inside the country.
    let th = get(format!("{base}/leaderboard?country=TH")).await;
    assert!(!th.to_string().contains("example.org"));
    let th_rows = th.as_array().unwrap();
    assert_eq!(th_rows.len(), 2);
    assert_eq!(th_rows[0]["user_id"], 2);
    assert_eq!(th_rows[0]["rank"], 1);
    assert_eq!(th_rows[1]["user_id"], 3);
    assert_eq!(th_rows[1]["rank"], 2);
    assert!(th_rows.iter().all(|r| r["ranking_eligible"] == true));
    let jp = get(format!("{base}/leaderboard?country=jp")).await;
    assert_eq!(jp.as_array().unwrap().len(), 1);
    assert_eq!(jp[0]["user_id"], 4);
    assert_eq!(jp[0]["rank"], 1);
    for bad in ["THA", "T1", "12", "T"] {
        let res = client
            .get(format!("{base}/leaderboard?country={bad}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400, "{bad}");
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }

    // Profile: country rank, grade counts, banner flag, score set ids.
    let profile = get(format!("{base}/users/2")).await;
    // Privacy: the public profile never exposes the account email.
    assert!(profile["user"].get("email").is_none());
    assert!(!profile.to_string().contains("example.org"));
    assert_eq!(profile["global_rank"], 2);
    assert_eq!(profile["country_rank"], 1);
    assert_eq!(
        profile["grade_counts"],
        serde_json::json!({"ssh": 1, "ss": 0, "sh": 0, "s": 1, "a": 0})
    );
    assert_eq!(profile["has_banner"], false);
    assert_eq!(profile["top_scores"][0]["beatmap_set_id"], 700);
    assert!(profile["recent_scores"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s.get("beatmap_set_id").is_some()));

    let thai_two = get(format!("{base}/users/3")).await;
    assert_eq!(thai_two["global_rank"], 3);
    assert_eq!(thai_two["country_rank"], 2);
    assert_eq!(thai_two["grade_counts"]["a"], 1);

    // Unranked invariant: global_rank null => country_rank null, no grades.
    let unranked = get(format!("{base}/users/5")).await;
    assert!(unranked["user"].get("email").is_none());
    assert!(unranked["global_rank"].is_null());
    assert!(unranked["country_rank"].is_null());
    assert_eq!(
        unranked["grade_counts"],
        serde_json::json!({"ssh": 0, "ss": 0, "sh": 0, "s": 0, "a": 0})
    );

    // Recent activity carries the beatmap set id for cover art.
    let recent = get(format!("{base}/scores/recent?limit=5")).await;
    assert_public(&recent);
    assert!(recent
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["beatmap_set_id"].as_i64().is_some()));
}

#[tokio::test]
async fn community_banner_lifecycle() {
    use image::ImageFormat::{Jpeg, Png, WebP};
    let env = spawn_test_server("banners").await;
    let client = reqwest::Client::new();
    let base = &env.base_url;
    let auth: Value = client
        .post(format!("{base}/api/auth/register"))
        .json(&serde_json::json!({
            "username":"BannerQA","password":"ExampleTest123","email":"banner@example.org"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bearer = auth["token"].as_str().unwrap();
    let id = auth["user"]["id"].as_i64().unwrap();
    let url = format!("{base}/api/users/me/banner");
    let view = format!("{base}/b/{id}");

    // No banner yet: plain 404, and has_banner is false.
    assert_eq!(client.get(&view).send().await.unwrap().status(), 404);
    let profile: Value = client
        .get(format!("{base}/api/users/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["has_banner"], false);
    assert_eq!(client.post(&url).send().await.unwrap().status(), 401);
    assert_eq!(client.delete(&url).send().await.unwrap().status(), 401);

    for fmt in [Png, Jpeg, WebP] {
        // Non-banner-shaped input is center-cropped to 1200x320 PNG.
        let source =
            image::DynamicImage::ImageRgba8(image::ImageBuffer::from_fn(800, 800, |x, y| {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
            }));
        let mut buf = std::io::Cursor::new(Vec::new());
        source.write_to(&mut buf, fmt).unwrap();
        let bytes = buf.into_inner();
        let post = client.post(&url).bearer_auth(bearer);
        let post = if fmt == Jpeg {
            let mut body = b"--qa\r\nContent-Disposition: form-data; name=\"banner\"; filename=\"b.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
            body.extend(&bytes);
            body.extend(b"\r\n--qa--\r\n");
            post.header("content-type", "multipart/form-data; boundary=qa")
                .body(body)
        } else {
            post.body(bytes.clone())
        };
        let response = post.send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.json::<Value>().await.unwrap()["banner_url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/b/{id}?v=")));

        let res = client.get(&view).send().await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["content-type"], "image/png");
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        assert_eq!(
            res.headers()["cache-control"],
            "public, max-age=60, must-revalidate"
        );
        let served = res.bytes().await.unwrap();
        assert_eq!(image::guess_format(&served).unwrap(), Png);
        let decoded = image::load_from_memory(&served).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1200, 320));
    }

    let profile: Value = client
        .get(format!("{base}/api/users/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["has_banner"], true);

    for (body, code) in [
        (b"<svg/>".to_vec(), 400),
        (b"\x89PNG\r\n\x1a\njunk".to_vec(), 400),
        (vec![0u8; 4 * 1024 * 1024 + 1], 413),
    ] {
        let res = client
            .post(&url)
            .bearer_auth(bearer)
            .header("content-type", "image/png")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), code);
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    for bad in ["0", "-1", "abc"] {
        assert_eq!(
            client
                .get(format!("{base}/b/{bad}"))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }

    // Reset removes the banner: 404 again and has_banner flips back.
    assert_eq!(
        client
            .delete(&url)
            .bearer_auth(bearer)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(client.get(&view).send().await.unwrap().status(), 404);
    let profile: Value = client
        .get(format!("{base}/api/users/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["has_banner"], false);
}

#[tokio::test]
async fn community_social_features() {
    let env = spawn_test_server("social").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let beatmap_md5 = seed_fixture_beatmap(&env, 990002, 880002).await;

    let register = |name: &'static str, email: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let auth: Value = client
                .post(format!("{base}/auth/register"))
                .json(&serde_json::json!({
                    "username": name, "password": "password123",
                    "email": email, "country": "TH"
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            (
                auth["user"]["id"].as_i64().unwrap(),
                auth["token"].as_str().unwrap().to_string(),
            )
        }
    };
    let (alice_id, alice_token) = register("AliceQA", "alice@example.org").await;
    let (bob_id, bob_token) = register("BobQA", "bob@example.org").await;

    // Seed eligible Vanilla + RX scores, then recompute (snapshots history).
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    for (uid, mods, grade, pp, tier) in [
        (alice_id, 8, "XH", 100.0, "simulated_verified"),
        (bob_id, 0, "S", 50.0, "simulated_verified"),
        (alice_id, 128 | 8, "X", 80.0, "cursor_simulated"),
    ] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,1000000,1000,900,50,10,5,?,?,99.0,?,2,?)",
        )
        .bind(uid)
        .bind(&beatmap_md5)
        .bind(mods)
        .bind(grade)
        .bind(pp)
        .bind(tier)
        .execute(&pool)
        .await
        .unwrap();
    }
    let bot_score_id: i64 = sqlx::query_scalar(
        "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
         VALUES(1,?,0,1,1,1,0,0,0,0,'X',100,1,2,'simulated_verified') RETURNING id",
    )
    .bind(&beatmap_md5)
    .fetch_one(&pool)
    .await
    .unwrap();
    pool.close().await;
    env.db.recalculate_all_ranking_stats().await.unwrap();

    // --- Profile bio/country ---
    let no_token = client
        .patch(format!("{base}/users/me/profile"))
        .json(&serde_json::json!({"bio": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);
    assert!(no_token.json::<Value>().await.unwrap()["error"].is_string());

    let patched: Value = client
        .patch(format!("{base}/users/me/profile"))
        .bearer_auth(&alice_token)
        .json(&serde_json::json!({"bio": "  Hello\nworld  ", "country": "jp"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["ok"], true);
    assert_eq!(patched["user"]["bio"], "Hello\nworld");
    assert_eq!(patched["user"]["country"], "JP");

    for bad in [
        serde_json::json!({"bio": "x".repeat(501)}),
        serde_json::json!({"bio": "bad\u{0007}bell"}),
        serde_json::json!({"country": "XX"}),
        serde_json::json!({"country": "T1"}),
    ] {
        let res = client
            .patch(format!("{base}/users/me/profile"))
            .bearer_auth(&alice_token)
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400, "{bad}");
    }

    let profile: Value = client
        .get(format!("{base}/users/{alice_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["user"]["bio"], "Hello\nworld");
    assert!(profile["user"].get("email").is_none());
    assert!(!profile.to_string().contains("example.org"));
    assert!(!profile.to_string().contains("password_hash"));
    // Rank history snapshot recorded by the recompute.
    let history = profile["rank_history"].as_array().unwrap();
    assert!(!history.is_empty());
    assert_eq!(history[0]["global_rank"], 1);
    assert!(history[0]["pp"].as_f64().unwrap() > 0.0);
    let rx_profile: Value = client
        .get(format!("{base}/users/{alice_id}?mode=0&rx=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!rx_profile["rank_history"].as_array().unwrap().is_empty());

    // --- Score detail ---
    let score_id = profile["top_scores"][0]["id"].as_i64().unwrap();
    let detail: Value = client
        .get(format!("{base}/scores/{score_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["count_300"], 900);
    assert_eq!(detail["count_100"], 50);
    assert_eq!(detail["count_50"], 10);
    assert_eq!(detail["count_miss"], 5);
    assert_eq!(detail["rx"], false);
    assert_eq!(detail["ranking_eligible"], true);
    assert_eq!(detail["beatmap_set_id"], 880002);
    assert!(detail.get("email").is_none());
    assert!(!detail.to_string().contains("password_hash"));
    for (id, status) in [(999999, 404), (0, 400), (bot_score_id, 404)] {
        let res = client
            .get(format!("{base}/scores/{id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status, "score {id}");
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    // /scores/recent still wins over /scores/{id}.
    let recent = client
        .get(format!("{base}/scores/recent"))
        .send()
        .await
        .unwrap();
    assert_eq!(recent.status(), 200);

    // --- Friends web API ---
    let no_token = client
        .get(format!("{base}/users/me/friends"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);

    let added: Value = client
        .post(format!("{base}/users/{bob_id}/friend"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        added,
        serde_json::json!({"ok": true, "friend": true, "mutual": false})
    );
    let added_back: Value = client
        .post(format!("{base}/users/{alice_id}/friend"))
        .bearer_auth(&bob_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(added_back["mutual"], true);
    let friends: Value = client
        .get(format!("{base}/users/me/friends"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(friends.as_array().unwrap().len(), 1);
    assert_eq!(friends[0]["id"], bob_id);
    assert_eq!(friends[0]["mutual"], true);
    assert_eq!(friends[0]["online"], false);
    assert!(!friends.to_string().contains("example.org"));
    for (id, status) in [(alice_id, 400), (1, 400), (999999, 404)] {
        let res = client
            .post(format!("{base}/users/{id}/friend"))
            .bearer_auth(&alice_token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status, "friend {id}");
    }

    // --- Password change + session revocation ---
    let second_login: Value = client
        .post(format!("{base}/auth/login"))
        .json(&serde_json::json!({"username": "AliceQA", "password": "password123"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_token = second_login["token"].as_str().unwrap().to_string();

    let old_cho_res = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "AliceQA\n{}\nb20250101|420|0|deadbeef|\n",
            md5_hex(b"password123")
        ))
        .send()
        .await
        .unwrap();
    let old_cho_token = old_cho_res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(!old_cho_token.is_empty() && old_cho_token != "no");

    let wrong = client
        .post(format!("{base}/users/me/password"))
        .bearer_auth(&alice_token)
        .json(
            &serde_json::json!({"current_password": "nope-nope", "new_password": "newpassword456"}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    let still_alive_cho = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .header("osu-token", &old_cho_token)
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(
        still_alive_cho
            .headers()
            .get("cho-token")
            .and_then(|v| v.to_str().ok()),
        Some(old_cho_token.as_str())
    );
    let short = client
        .post(format!("{base}/users/me/password"))
        .bearer_auth(&alice_token)
        .json(&serde_json::json!({"current_password": "password123", "new_password": "short"}))
        .send()
        .await
        .unwrap();
    assert_eq!(short.status(), 400);
    let changed: Value = client
        .post(format!("{base}/users/me/password"))
        .bearer_auth(&alice_token)
        .json(&serde_json::json!({"current_password": "password123", "new_password": "newpassword456"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(changed["ok"], true);
    let kicked_cho = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .header("osu-token", &old_cho_token)
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(
        kicked_cho
            .headers()
            .get("cho-token")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );
    // Other session revoked, current session still works.
    let revoked = client
        .get(format!("{base}/auth/me"))
        .bearer_auth(&second_token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), 401);
    let still_ok = client
        .get(format!("{base}/auth/me"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap();
    assert_eq!(still_ok.status(), 200);
    // Web login with the new password; old password rejected.
    let relogin = client
        .post(format!("{base}/auth/login"))
        .json(&serde_json::json!({"username": "AliceQA", "password": "newpassword456"}))
        .send()
        .await
        .unwrap();
    assert_eq!(relogin.status(), 200);
    let old_login = client
        .post(format!("{base}/auth/login"))
        .json(&serde_json::json!({"username": "AliceQA", "password": "password123"}))
        .send()
        .await
        .unwrap();
    assert_eq!(old_login.status(), 401);

    // --- osu-getfriends.php ---
    let new_md5 = md5_hex(b"newpassword456");
    let friends_body = client
        .get(format!(
            "{}/web/osu-getfriends.php?u=AliceQA&h={new_md5}",
            env.base_url
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(friends_body, bob_id.to_string());
    let bad_friends = client
        .get(format!(
            "{}/web/osu-getfriends.php?u=AliceQA&h=deadbeef",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_friends.status(), 401);

    // --- Bancho: login friends list, commands, friend packets ---
    fn frame(id: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }
    fn pm_packet(content: &str) -> Vec<u8> {
        let mut payload = Vec::new();
        write_osu_string(&mut payload, "AliceQA");
        write_osu_string(&mut payload, content);
        write_osu_string(&mut payload, "BanchoBot");
        payload.extend_from_slice(&0_i32.to_le_bytes());
        frame(25, &payload)
    }
    fn friends_list_ids(bytes: &[u8]) -> Option<Vec<i32>> {
        let mut offset = 0;
        let mut found = None;
        while offset + 7 <= bytes.len() {
            let id = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let len = u32::from_le_bytes([
                bytes[offset + 3],
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
            ]) as usize;
            let payload = &bytes[offset + 7..offset + 7 + len];
            if id == 72 && payload.len() >= 2 {
                let count = u16::from_le_bytes([payload[0], payload[1]]) as usize;
                found = Some(
                    (0..count)
                        .map(|i| {
                            i32::from_le_bytes([
                                payload[2 + i * 4],
                                payload[3 + i * 4],
                                payload[4 + i * 4],
                                payload[5 + i * 4],
                            ])
                        })
                        .collect(),
                );
            }
            offset += 7 + len;
        }
        found
    }

    let bancho_login = |username: &'static str, pass_md5: String| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        async move {
            let res = client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .body(format!(
                    "{username}\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            let token = res
                .headers()
                .get("cho-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            assert!(!token.is_empty() && token != "no", "Bancho login failed");
            let bytes = res.bytes().await.unwrap().to_vec();
            (token, bytes)
        }
    };
    // Bancho login works with the new password and carries the friends list.
    let (alice_cho, login_bytes) = bancho_login("AliceQA", new_md5.clone()).await;
    assert_eq!(friends_list_ids(&login_bytes), Some(vec![bob_id as i32]));

    let bancho_send = |token: String, body: Vec<u8>| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        async move {
            client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .header("osu-token", token)
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec()
        }
    };
    let pm = |content: &'static str| {
        let send = bancho_send(alice_cho.clone(), pm_packet(content));
        async move { String::from_utf8_lossy(&send.await).to_string() }
    };

    let help = pm("!help").await;
    assert!(help.contains("!rs") && help.contains("!with"), "{help}");
    let rs = pm("!rs").await;
    assert!(rs.contains("AliceQA recent:") && rs.contains("XH"), "{rs}");
    assert!(!rs.contains("example.org"));
    let rs_rx = pm("!rs rx").await;
    assert!(
        rs_rx.contains("recent (RX)") && rs_rx.contains("+HDRX"),
        "{rs_rx}"
    );
    let top = pm("!top").await;
    assert!(top.contains("AliceQA top plays: #1"), "{top}");
    let stats = pm("!stats").await;
    assert!(
        stats.contains("Global Rank #1") && stats.contains("Country Rank #1 JP"),
        "{stats}"
    );
    assert!(!stats.contains("example.org"));
    let bob_stats = pm("!stats BobQA").await;
    assert!(bob_stats.contains("BobQA stats"), "{bob_stats}");

    // /np records the map; !with recomputes PP for other mods.
    let np = pm("is listening to [https://osu.ppy.sh/b/990002 RustMambo - QA Map 990002 [Insane]]")
        .await;
    assert!(np.contains("QA Map 990002") && np.contains("pp"), "{np}");
    let with = pm("!with HDDT").await;
    assert!(with.contains("+HDDT") && with.contains("100%:"), "{with}");
    let with_nm = pm("!with NM").await;
    assert!(with_nm.contains("NM"), "{with_nm}");

    // Public channel command reaches other players.
    let (bob_cho, _) = bancho_login("BobQA", md5_hex(b"password123")).await;
    let mut public_payload = Vec::new();
    write_osu_string(&mut public_payload, "AliceQA");
    write_osu_string(&mut public_payload, "!top BobQA");
    write_osu_string(&mut public_payload, "#osu");
    public_payload.extend_from_slice(&0_i32.to_le_bytes());
    bancho_send(alice_cho.clone(), frame(1, &public_payload)).await;
    let bob_inbox = bancho_send(bob_cho, Vec::new()).await;
    let bob_text = String::from_utf8_lossy(&bob_inbox);
    assert!(bob_text.contains("BobQA top plays"), "{bob_text}");

    // FriendRemove packet persists and echoes an empty friends list.
    let remove = bancho_send(alice_cho.clone(), frame(74, &(bob_id as i32).to_le_bytes())).await;
    assert_eq!(friends_list_ids(&remove), Some(vec![]));
    let friends_after: Value = client
        .get(format!("{base}/users/me/friends"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(friends_after.as_array().unwrap().len(), 0);
    // FriendAdd packet restores it (Bancho -> web sync).
    let add = bancho_send(alice_cho, frame(73, &(bob_id as i32).to_le_bytes())).await;
    assert_eq!(friends_list_ids(&add), Some(vec![bob_id as i32]));
    // Web DELETE removes and returns the documented shape.
    let removed: Value = client
        .delete(format!("{base}/users/{bob_id}/friend"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        removed,
        serde_json::json!({"ok": true, "friend": false, "mutual": false})
    );
}

#[tokio::test]
async fn spectator_clans_medals_and_standings_scopes() {
    let env = spawn_test_server("clans").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let beatmap_md5 = seed_fixture_beatmap(&env, 990003, 880003).await;

    let register = |name: &'static str, country: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let auth: Value = client
                .post(format!("{base}/auth/register"))
                .json(&serde_json::json!({
                    "username": name, "password": "password123",
                    "email": format!("{name}@example.org"), "country": country
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            (
                auth["user"]["id"].as_i64().unwrap(),
                auth["token"].as_str().unwrap().to_string(),
            )
        }
    };
    let (host_id, host_token) = register("HostQA", "TH").await;
    let (spec_id, spec_token) = register("SpecQA", "TH").await;
    let (other_id, other_token) = register("OtherQA", "JP").await;
    let (friend_id, friend_token) = register("FriendQA", "TH").await;

    // Eligible scores for Host/Spec/Other on the fixture map.
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    for (uid, score, pp) in [
        (host_id, 1_000_000_i64, 120.0_f64),
        (spec_id, 900_000, 100.0),
        (other_id, 1_100_000, 150.0),
    ] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,?,1000,900,50,10,0,0,'S',99.0,?,2,'simulated_verified')",
        )
        .bind(uid)
        .bind(&beatmap_md5)
        .bind(score)
        .bind(pp)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;
    env.db.recalculate_all_ranking_stats().await.unwrap();

    // --- Friends (v=3) & Country (v=4) standings ---
    // Host adds Spec as friend (one-way is enough for the friends tab).
    let added = client
        .post(format!("{base}/users/{spec_id}/friend"))
        .bearer_auth(&host_token)
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), 200);
    let pass_md5 = md5_hex(b"password123");
    let get_scores = |v: u8, user: Option<&'static str>| {
        let client = client.clone();
        let url = format!(
            "{}/web/osu-osz2-getscores.php?c={}&m=0&v={}{}",
            env.base_url,
            beatmap_md5,
            v,
            user.map(|u| format!("&us={u}&ha={pass_md5}"))
                .unwrap_or_default()
        );
        async move { client.get(url).send().await.unwrap().text().await.unwrap() }
    };
    let friends_board = get_scores(3, Some("HostQA")).await;
    assert!(friends_board.contains("HostQA"), "{friends_board}");
    assert!(friends_board.contains("SpecQA"), "{friends_board}");
    assert!(!friends_board.contains("OtherQA"), "{friends_board}");
    let country_board = get_scores(4, Some("HostQA")).await;
    assert!(country_board.contains("HostQA") && country_board.contains("SpecQA"));
    assert!(!country_board.contains("OtherQA"), "{country_board}");
    let jp_board = get_scores(4, Some("OtherQA")).await;
    assert!(jp_board.contains("OtherQA"), "{jp_board}");
    assert!(!jp_board.contains("HostQA"), "{jp_board}");
    let anon_friends = get_scores(3, None).await;
    assert!(!anon_friends.contains("HostQA"), "{anon_friends}");
    let anon_country = get_scores(4, None).await;
    assert!(!anon_country.contains("HostQA"), "{anon_country}");

    // --- Clans ---
    let no_token = client
        .post(format!("{base}/clans"))
        .json(&serde_json::json!({"name": "Alpha", "tag": "ALP"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);
    assert!(no_token.json::<Value>().await.unwrap()["error"].is_string());
    for bad in [
        serde_json::json!({"name": "Al", "tag": "ALP"}),
        serde_json::json!({"name": "Alpha", "tag": "A!"}),
        serde_json::json!({"name": "Alpha", "tag": "TOOLONG7"}),
        serde_json::json!({"name": "Alpha", "tag": "ALP", "description": "x".repeat(201)}),
    ] {
        let res = client
            .post(format!("{base}/clans"))
            .bearer_auth(&friend_token)
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400, "{bad}");
    }
    let alpha: Value = client
        .post(format!("{base}/clans"))
        .bearer_auth(&host_token)
        .json(&serde_json::json!({"name": "Alpha", "tag": "ALP", "description": "first clan"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let alpha_id = alpha["id"].as_i64().unwrap();
    assert_eq!(alpha["owner_id"], host_id);
    assert_eq!(alpha["member_count"], 1);

    // Duplicate name (case-insensitive) conflicts.
    let dup = client
        .post(format!("{base}/clans"))
        .bearer_auth(&friend_token)
        .json(&serde_json::json!({"name": "alpha", "tag": "ZZZ"}))
        .send()
        .await
        .unwrap();
    assert_eq!(dup.status(), 409);

    let beta: Value = client
        .post(format!("{base}/clans"))
        .bearer_auth(&other_token)
        .json(&serde_json::json!({"name": "Beta", "tag": "BET"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let beta_id = beta["id"].as_i64().unwrap();

    for token in [&spec_token, &friend_token] {
        let res = client
            .post(format!("{base}/clans/{alpha_id}/join"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }
    // Already in a clan: join and create both conflict.
    let join_again = client
        .post(format!("{base}/clans/{beta_id}/join"))
        .bearer_auth(&spec_token)
        .send()
        .await
        .unwrap();
    assert_eq!(join_again.status(), 409);
    let create_again = client
        .post(format!("{base}/clans"))
        .bearer_auth(&spec_token)
        .json(&serde_json::json!({"name": "Gamma", "tag": "GAM"}))
        .send()
        .await
        .unwrap();
    assert_eq!(create_again.status(), 409);
    let join_missing = client
        .post(format!("{base}/clans/999999/join"))
        .bearer_auth(&friend_token)
        .send()
        .await
        .unwrap();
    assert_eq!(join_missing.status(), 404);

    let clans: Value = client
        .get(format!("{base}/clans"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let clan_rows = clans.as_array().unwrap();
    assert_eq!(clan_rows.len(), 2);
    // Alpha (Host+Spec PP) outranks Beta (Other PP).
    assert_eq!(clan_rows[0]["id"], alpha_id);
    assert_eq!(clan_rows[0]["member_count"], 3);
    assert!(clan_rows[0]["total_pp"].as_f64().unwrap() > 0.0);
    assert!(!clans.to_string().contains("example.org"));

    let detail: Value = client
        .get(format!("{base}/clans/{alpha_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["members"].as_array().unwrap().len(), 3);
    assert_eq!(detail["members"][0]["clan_role"], "owner");
    assert!(!detail.to_string().contains("example.org"));
    assert!(!detail.to_string().contains("password_hash"));
    let missing = client
        .get(format!("{base}/clans/999999"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    assert!(missing.json::<Value>().await.unwrap()["error"].is_string());

    // [TAG] on leaderboard, recent scores and profile.
    let leaderboard: Value = client
        .get(format!("{base}/leaderboard?mode=0"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let host_row = leaderboard
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["user_id"] == host_id)
        .unwrap();
    assert_eq!(host_row["clan_tag"], "ALP");
    let recent: Value = client
        .get(format!("{base}/scores/recent"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(recent
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["user_id"] == host_id && r["clan_tag"] == "ALP"));

    // --- Medals ---
    let earned = env
        .db
        .award_medals_for_score(
            host_id,
            &osu_aio_core::MedalScoreInput {
                passed: true,
                count_miss: 0,
                grade: "XH".to_string(),
                pp: 250.0,
                stars: Some(5.5),
                mods: 8 | 64,
                ranking_eligible: true,
                verification_status: "simulated_verified".to_string(),
            },
        )
        .await
        .unwrap();
    assert!(earned.contains(&"pp_200") && earned.contains(&"ss_rank"));
    let profile: Value = client
        .get(format!("{base}/users/{host_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["clan"]["tag"], "ALP");
    assert_eq!(profile["clan"]["name"], "Alpha");
    let medal_ids: Vec<&str> = profile["medals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    for id in [
        "first_pass",
        "full_combo",
        "ss_rank",
        "pp_100",
        "pp_200",
        "star_5",
        "mod_master",
    ] {
        assert!(medal_ids.contains(&id), "{id} in {medal_ids:?}");
    }
    assert!(!profile.to_string().contains("example.org"));

    // Disband is owner-only.
    let forbidden = client
        .delete(format!("{base}/clans/{alpha_id}"))
        .bearer_auth(&spec_token)
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), 403);

    // Owner leaves -> earliest member (Spec) becomes owner.
    let left = client
        .post(format!("{base}/clans/leave"))
        .bearer_auth(&host_token)
        .send()
        .await
        .unwrap();
    assert_eq!(left.status(), 200);
    let detail: Value = client
        .get(format!("{base}/clans/{alpha_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["owner_id"], spec_id);
    assert_eq!(detail["member_count"], 2);
    // Remaining members leave; last one deletes the clan.
    for token in [&spec_token, &friend_token] {
        let res = client
            .post(format!("{base}/clans/leave"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }
    let gone = client
        .get(format!("{base}/clans/{alpha_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), 404);
    // Owner disbands Beta.
    let disbanded = client
        .delete(format!("{base}/clans/{beta_id}"))
        .bearer_auth(&other_token)
        .send()
        .await
        .unwrap();
    assert_eq!(disbanded.status(), 200);
    let clans: Value = client
        .get(format!("{base}/clans"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clans.as_array().unwrap().len(), 0);
    let _ = friend_id;

    // --- Spectator mode over Bancho ---
    fn frame(id: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }
    fn packets(bytes: &[u8]) -> Vec<(u16, Vec<u8>)> {
        let mut out = Vec::new();
        let mut offset = 0;
        while offset + 7 <= bytes.len() {
            let id = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let len = u32::from_le_bytes([
                bytes[offset + 3],
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
            ]) as usize;
            out.push((id, bytes[offset + 7..offset + 7 + len].to_vec()));
            offset += 7 + len;
        }
        out
    }
    fn has_i32_packet(bytes: &[u8], id: u16, value: i32) -> bool {
        packets(bytes)
            .iter()
            .any(|(pid, payload)| *pid == id && payload == &value.to_le_bytes())
    }
    fn has_channel_packet(bytes: &[u8], id: u16, channel: &str) -> bool {
        packets(bytes)
            .iter()
            .any(|(pid, payload)| *pid == id && String::from_utf8_lossy(payload).contains(channel))
    }
    let bancho_login = |username: &'static str| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        let pass_md5 = pass_md5.clone();
        async move {
            let res = client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .body(format!(
                    "{username}\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            res.headers()
                .get("cho-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        }
    };
    let send = |token: String, body: Vec<u8>| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        async move {
            client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .header("osu-token", token)
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec()
        }
    };
    let host_cho = bancho_login("HostQA").await;
    let spec_cho = bancho_login("SpecQA").await;
    let other_cho = bancho_login("OtherQA").await;
    let friend_cho = bancho_login("FriendQA").await;
    // Drain login queues.
    for token in [&host_cho, &spec_cho, &other_cho, &friend_cho] {
        send(token.clone(), Vec::new()).await;
    }

    // Spec starts spectating Host.
    let spec_join = send(spec_cho.clone(), frame(16, &(host_id as i32).to_le_bytes())).await;
    assert!(has_channel_packet(&spec_join, 64, "#spectator"));
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(
        has_i32_packet(&host_inbox, 13, spec_id as i32),
        "{host_inbox:?}"
    );
    assert!(has_channel_packet(&host_inbox, 64, "#spectator"));

    // Other joins as fellow spectator.
    let other_join = send(
        other_cho.clone(),
        frame(16, &(host_id as i32).to_le_bytes()),
    )
    .await;
    assert!(has_i32_packet(&other_join, 42, spec_id as i32));
    let spec_inbox = send(spec_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&spec_inbox, 42, other_id as i32));
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&host_inbox, 13, other_id as i32));

    // Frames from host reach both spectators verbatim.
    send(host_cho.clone(), frame(18, &[1, 2, 3, 4])).await;
    for token in [&spec_cho, &other_cho] {
        let inbox = send(token.clone(), Vec::new()).await;
        assert!(
            packets(&inbox)
                .iter()
                .any(|(id, payload)| *id == 15 && payload == &[1, 2, 3, 4]),
            "{inbox:?}"
        );
    }
    // CantSpectate reaches the host.
    send(spec_cho.clone(), frame(21, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&host_inbox, 22, spec_id as i32));

    // Friend spectates Other, forming a separate #spectator group.
    send(
        friend_cho.clone(),
        frame(16, &(other_id as i32).to_le_bytes()),
    )
    .await;
    send(other_cho.clone(), Vec::new()).await;
    let public = |sender: &str, content: &str| {
        let mut payload = Vec::new();
        write_osu_string(&mut payload, sender);
        write_osu_string(&mut payload, content);
        write_osu_string(&mut payload, "#spectator");
        payload.extend_from_slice(&0_i32.to_le_bytes());
        frame(1, &payload)
    };
    send(spec_cho.clone(), public("SpecQA", "hello-host-group")).await;
    let host_text = String::from_utf8_lossy(&send(host_cho.clone(), Vec::new()).await).to_string();
    let other_text =
        String::from_utf8_lossy(&send(other_cho.clone(), Vec::new()).await).to_string();
    let friend_text =
        String::from_utf8_lossy(&send(friend_cho.clone(), Vec::new()).await).to_string();
    assert!(host_text.contains("hello-host-group"), "{host_text}");
    assert!(other_text.contains("hello-host-group"), "{other_text}");
    assert!(!friend_text.contains("hello-host-group"), "{friend_text}");

    send(friend_cho.clone(), public("FriendQA", "hello-other-group")).await;
    let other_text =
        String::from_utf8_lossy(&send(other_cho.clone(), Vec::new()).await).to_string();
    let host_text = String::from_utf8_lossy(&send(host_cho.clone(), Vec::new()).await).to_string();
    assert!(other_text.contains("hello-other-group"), "{other_text}");
    assert!(!host_text.contains("hello-other-group"), "{host_text}");

    // Spec stops: host + fellow notified, spec kicked from channel.
    let spec_leave = send(spec_cho.clone(), frame(17, &[])).await;
    assert!(has_channel_packet(&spec_leave, 66, "#spectator"));
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&host_inbox, 14, spec_id as i32));
    let other_inbox = send(other_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&other_inbox, 43, spec_id as i32));

    // Host disconnects: remaining spectator (Other) is kicked cleanly.
    send(host_cho.clone(), frame(2, &[])).await;
    let other_inbox = send(other_cho.clone(), Vec::new()).await;
    assert!(
        has_channel_packet(&other_inbox, 66, "#spectator"),
        "{other_inbox:?}"
    );
}

#[tokio::test]
async fn multiplayer_lobby_lifecycle() {
    use bancho_protocol::{MatchData, PacketReader};

    let env = spawn_test_server("multiplayer").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let beatmap_md5 = seed_fixture_beatmap(&env, 990004, 880004).await;

    let register = |name: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let auth: Value = client
                .post(format!("{base}/auth/register"))
                .json(&serde_json::json!({
                    "username": name, "password": "password123",
                    "email": format!("{name}@example.org"), "country": "TH"
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            auth["user"]["id"].as_i64().unwrap()
        }
    };
    let host_id = register("MpHostQA").await;
    let guest_id = register("MpGuestQA").await;
    let lobby_id = register("MpLobbyQA").await;
    let other_id = register("MpOtherQA").await;

    fn frame(id: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }
    fn packets(bytes: &[u8]) -> Vec<(u16, Vec<u8>)> {
        let mut out = Vec::new();
        let mut offset = 0;
        while offset + 7 <= bytes.len() {
            let id = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let len = u32::from_le_bytes([
                bytes[offset + 3],
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
            ]) as usize;
            out.push((id, bytes[offset + 7..offset + 7 + len].to_vec()));
            offset += 7 + len;
        }
        out
    }
    fn has_packet(bytes: &[u8], id: u16) -> bool {
        packets(bytes).iter().any(|(pid, _)| *pid == id)
    }
    fn match_packet(bytes: &[u8], id: u16) -> Option<MatchData> {
        packets(bytes)
            .into_iter()
            .rev()
            .find(|(pid, _)| *pid == id)
            .map(|(_, payload)| {
                let mut reader = PacketReader::new(&payload);
                MatchData::decode(&mut reader).unwrap()
            })
    }
    let pass_md5 = md5_hex(b"password123");
    let bancho_login = |username: &'static str| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        let pass_md5 = pass_md5.clone();
        async move {
            let res = client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .body(format!(
                    "{username}\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            res.headers()
                .get("cho-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        }
    };
    let send = |token: String, body: Vec<u8>| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        async move {
            client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .header("osu-token", token)
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec()
        }
    };
    let host_cho = bancho_login("MpHostQA").await;
    let guest_cho = bancho_login("MpGuestQA").await;
    let lobby_cho = bancho_login("MpLobbyQA").await;
    let other_cho = bancho_login("MpOtherQA").await;
    for token in [&host_cho, &guest_cho, &lobby_cho, &other_cho] {
        send(token.clone(), Vec::new()).await;
    }

    // Lobby observer joins first (no rooms yet).
    let lobby_join = send(lobby_cho.clone(), frame(30, &[])).await;
    assert!(!has_packet(&lobby_join, 27));

    // Host creates a password room.
    let mut create = MatchData {
        name: "QA Room".to_string(),
        password: "secretpw".to_string(),
        beatmap_name: "RustMambo - QA Map 990004 [Insane]".to_string(),
        beatmap_id: 990004,
        beatmap_md5: beatmap_md5.clone(),
        team_type: 2,
        ..Default::default()
    };
    let created = send(host_cho.clone(), frame(31, &create.encode_for_member())).await;
    let room = match_packet(&created, 36).expect("MatchJoinSuccess");
    assert_eq!(room.match_id, 1);
    assert_eq!(room.host_id, host_id as i32);
    assert_eq!(room.slots_user_id[0], host_id as i32);
    assert!(String::from_utf8_lossy(&created).contains("#multiplayer"));

    // Lobby list is masked: no real password anywhere.
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    assert!(!String::from_utf8_lossy(&lobby_inbox).contains("secretpw"));
    let listed = match_packet(&lobby_inbox, 27).expect("MatchNew in lobby");
    assert_eq!(listed.password, " ");
    assert_eq!(listed.name, "QA Room");

    // Wrong password fails, correct password joins.
    let join_packet = |match_id: i32, password: &str| {
        let mut payload = match_id.to_le_bytes().to_vec();
        write_osu_string(&mut payload, password);
        frame(32, &payload)
    };
    let wrong = send(guest_cho.clone(), join_packet(1, "wrongpw")).await;
    assert!(has_packet(&wrong, 37), "MatchJoinFail expected");
    let joined = send(guest_cho.clone(), join_packet(1, "secretpw")).await;
    let room = match_packet(&joined, 36).expect("guest MatchJoinSuccess");
    let guest_slot = room
        .slots_user_id
        .iter()
        .position(|&id| id == guest_id as i32)
        .unwrap();
    assert_eq!(guest_slot, 1);
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 26));
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    assert!(!String::from_utf8_lossy(&lobby_inbox).contains("secretpw"));

    // Slot move + lock (locked slot rejects moves; locking occupied kicks).
    send(guest_cho.clone(), frame(38, &5_i32.to_le_bytes())).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let room = match_packet(&host_inbox, 26).unwrap();
    assert_eq!(room.slots_user_id[5], guest_id as i32);
    let locked = send(host_cho.clone(), frame(40, &1_i32.to_le_bytes())).await; // lock slot 1
    send(guest_cho.clone(), frame(38, &1_i32.to_le_bytes())).await; // rejected, no update
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(
        !has_packet(&host_inbox, 26),
        "rejected move must not broadcast"
    );
    let room = match_packet(&locked, 26).unwrap();
    assert_eq!(room.slots_user_id[5], guest_id as i32);
    assert_eq!(room.slots_status[1], 2);
    send(host_cho.clone(), frame(40, &1_i32.to_le_bytes())).await; // unlock slot 1
    send(host_cho.clone(), frame(40, &5_i32.to_le_bytes())).await; // kick guest + lock 5
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(String::from_utf8_lossy(&guest_inbox).contains("#multiplayer"));
    assert!(has_packet(&guest_inbox, 66), "guest kicked from channel");
    send(host_cho.clone(), frame(40, &5_i32.to_le_bytes())).await; // unlock 5
    let rejoined = send(guest_cho.clone(), join_packet(1, "secretpw")).await;
    let room = match_packet(&rejoined, 36).unwrap();
    assert_eq!(room.slots_user_id[1], guest_id as i32);
    send(host_cho.clone(), Vec::new()).await;
    send(lobby_cho.clone(), Vec::new()).await;

    // Ready / not-ready / team change.
    send(guest_cho.clone(), frame(39, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let room = match_packet(&host_inbox, 26).unwrap();
    assert_eq!(room.slots_status[1], 8);
    let team_before = room.slots_team[1];
    send(guest_cho.clone(), frame(55, &[])).await;
    send(guest_cho.clone(), frame(77, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let room = match_packet(&host_inbox, 26).unwrap();
    assert_eq!(room.slots_status[1], 4);
    assert_ne!(room.slots_team[1], team_before);
    send(guest_cho.clone(), frame(39, &[])).await;
    send(host_cho.clone(), Vec::new()).await;

    // Host settings: freemods on + rename; guest Ready resets.
    create.name = "QA Room Renamed".to_string();
    create.freemods = true;
    create.win_condition = 3;
    send(host_cho.clone(), frame(41, &create.encode_for_member())).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    let room = match_packet(&guest_inbox, 26).unwrap();
    assert_eq!(room.name, "QA Room Renamed");
    assert!(room.freemods);
    assert_eq!(room.slots_status[1], 4, "ready reset on settings change");

    // Freemods: guest picks HD, host picks DT (speed stays on match).
    send(guest_cho.clone(), frame(51, &8_u32.to_le_bytes())).await;
    send(host_cho.clone(), frame(51, &64_u32.to_le_bytes())).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    let room = match_packet(&guest_inbox, 26).unwrap();
    assert_eq!(room.slot_mods[1], 8);
    assert_eq!(room.mods & 64, 64);
    send(host_cho.clone(), Vec::new()).await;
    send(lobby_cho.clone(), Vec::new()).await;

    // Invite the lobby observer (PM contains osump link with password).
    send(
        host_cho.clone(),
        frame(87, &(lobby_id as i32).to_le_bytes()),
    )
    .await;
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    let invite_text = String::from_utf8_lossy(&lobby_inbox).to_string();
    assert!(invite_text.contains("osump://1/secretpw"), "{invite_text}");

    // Start -> load -> all loaded -> skip -> score -> failed -> complete.
    send(guest_cho.clone(), frame(39, &[])).await;
    send(host_cho.clone(), Vec::new()).await;
    let started = send(host_cho.clone(), frame(44, &[])).await;
    let room = match_packet(&started, 46).expect("MatchStart");
    assert!(room.in_progress);
    assert_eq!(room.slots_status[0], 32);
    assert_eq!(room.slots_status[1], 32);
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(has_packet(&guest_inbox, 46));
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    assert!(!String::from_utf8_lossy(&lobby_inbox).contains("secretpw"));

    send(host_cho.clone(), frame(52, &[])).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(!has_packet(&guest_inbox, 53), "not all loaded yet");
    send(guest_cho.clone(), frame(52, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 53), "MatchAllPlayersLoaded");
    send(guest_cho.clone(), Vec::new()).await;

    send(host_cho.clone(), frame(60, &[])).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(has_packet(&guest_inbox, 81), "MatchPlayerSkipped");
    assert!(!has_packet(&guest_inbox, 61));
    send(guest_cho.clone(), frame(60, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 81) && has_packet(&host_inbox, 61));

    // Score frame slot byte is overwritten with the sender's real slot.
    let mut score_frame = vec![0_u8; 29];
    score_frame[4] = 99;
    send(guest_cho.clone(), frame(47, &score_frame)).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let forwarded = packets(&host_inbox)
        .into_iter()
        .find(|(id, _)| *id == 48)
        .expect("MatchScoreUpdate forwarded");
    assert_eq!(forwarded.1[4], 1, "slot byte overwritten");
    // Garbage short frames are dropped.
    send(guest_cho.clone(), frame(47, &[1, 2, 3])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(!has_packet(&host_inbox, 48));

    send(guest_cho.clone(), frame(56, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 57), "MatchPlayerFailed");

    send(host_cho.clone(), frame(49, &[])).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(!has_packet(&guest_inbox, 58), "guest still playing");
    send(guest_cho.clone(), frame(49, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 58), "MatchComplete");
    let room = match_packet(&host_inbox, 26).unwrap();
    assert!(!room.in_progress);
    assert_eq!(room.slots_status[0], 4);
    assert_eq!(room.slots_status[1], 4);
    send(guest_cho.clone(), Vec::new()).await;
    send(lobby_cho.clone(), Vec::new()).await;

    // Second room for chat isolation; lobby observer joins it.
    let create2 = MatchData {
        name: "Second Room".to_string(),
        ..Default::default()
    };
    let created2 = send(other_cho.clone(), frame(31, &create2.encode_for_member())).await;
    let room2 = match_packet(&created2, 36).unwrap();
    assert_eq!(room2.match_id, 2);
    send(lobby_cho.clone(), join_packet(2, "")).await;
    send(other_cho.clone(), Vec::new()).await;

    let public = |sender: &str, content: &str| {
        let mut payload = Vec::new();
        write_osu_string(&mut payload, sender);
        write_osu_string(&mut payload, content);
        write_osu_string(&mut payload, "#multiplayer");
        payload.extend_from_slice(&0_i32.to_le_bytes());
        frame(1, &payload)
    };
    send(host_cho.clone(), public("MpHostQA", "hello-room1")).await;
    let guest_text =
        String::from_utf8_lossy(&send(guest_cho.clone(), Vec::new()).await).to_string();
    let lobby_text =
        String::from_utf8_lossy(&send(lobby_cho.clone(), Vec::new()).await).to_string();
    let other_text =
        String::from_utf8_lossy(&send(other_cho.clone(), Vec::new()).await).to_string();
    assert!(guest_text.contains("hello-room1"), "{guest_text}");
    assert!(!lobby_text.contains("hello-room1"), "{lobby_text}");
    assert!(!other_text.contains("hello-room1"), "{other_text}");

    send(other_cho.clone(), public("MpOtherQA", "hello-room2")).await;
    let lobby_text =
        String::from_utf8_lossy(&send(lobby_cho.clone(), Vec::new()).await).to_string();
    let host_text = String::from_utf8_lossy(&send(host_cho.clone(), Vec::new()).await).to_string();
    assert!(lobby_text.contains("hello-room2"), "{lobby_text}");
    assert!(!host_text.contains("hello-room2"), "{host_text}");

    // !mp settings replies inside the room only.
    let settings_reply = send(host_cho.clone(), public("MpHostQA", "!mp settings")).await;
    let host_text = String::from_utf8_lossy(&settings_reply).to_string();
    assert!(host_text.contains("Room #1"), "{host_text}");
    send(guest_cho.clone(), Vec::new()).await;

    // Web API lists both rooms without password/email.
    let rooms: Value = client
        .get(format!("{base}/multiplayer"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = rooms.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "QA Room Renamed");
    assert_eq!(rows[0]["has_password"], true);
    assert_eq!(rows[0]["player_count"], 2);
    assert_eq!(rows[0]["host_username"], "MpHostQA");
    assert_eq!(rows[1]["has_password"], false);
    let rooms_text = rooms.to_string();
    assert!(!rooms_text.contains("secretpw"), "{rooms_text}");
    assert!(!rooms_text.contains("\"password\""), "{rooms_text}");
    assert!(!rooms_text.contains("example.org"), "{rooms_text}");
    let _ = other_id;

    // Host leaves -> guest becomes host; last player leaves -> disband.
    // Re-join lobby to observe disband (lobby user left lobby list? still in
    // lobby_users from earlier LobbyJoin, so disband reaches them too).
    let host_left = send(host_cho.clone(), frame(33, &[])).await;
    assert!(has_packet(&host_left, 66));
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(has_packet(&guest_inbox, 50), "MatchTransferHost to guest");
    let room = match_packet(&guest_inbox, 26).unwrap();
    assert_eq!(room.host_id, guest_id as i32);

    send(guest_cho.clone(), frame(33, &[])).await;
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    let disband = packets(&lobby_inbox)
        .into_iter()
        .find(|(id, _)| *id == 28)
        .expect("MatchDisband for room 1");
    assert_eq!(disband.1, 1_i32.to_le_bytes());

    // Clean up room 2: everyone leaves, room disappears from the API.
    send(other_cho.clone(), frame(33, &[])).await;
    send(lobby_cho.clone(), frame(33, &[])).await;
    let rooms: Value = client
        .get(format!("{base}/multiplayer"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rooms.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn failed_auth_rate_limit_bancho_and_replay() {
    let env = spawn_test_server("faillimit").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    for name in ["FailLimitQA", "ReplayLimitQA"] {
        let res = client
            .post(format!("{base}/auth/register"))
            .json(&serde_json::json!({
                "username": name,
                "email": format!("{name}@example.org"),
                "password": "password123",
                "country": "TH"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201, "register {name}");
    }

    async fn bancho_login(
        client: &reqwest::Client,
        url: &str,
        username: &str,
        password: &str,
    ) -> String {
        let body = format!(
            "{username}\n{}\nb20250101|7|0|deadbeef|\n",
            md5_hex(password.as_bytes())
        );
        let bytes = client
            .post(url)
            .header("user-agent", "osu!")
            .body(body)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).to_string()
    }

    // 10 failed Bancho logins for the username trip the limit; even the
    // correct password is then refused without Argon2.
    for _ in 0..10 {
        let text = bancho_login(&client, &env.base_url, "FailLimitQA", "wrongpass1").await;
        assert!(text.contains("Invalid username or password"), "{text}");
    }
    let text = bancho_login(&client, &env.base_url, "FailLimitQA", "password123").await;
    assert!(
        text.contains("Too many failed login attempts"),
        "limited login: {text}"
    );

    // getreplay: the shared per-IP budget (15/min, 10 already spent on
    // Bancho failures) allows 5 more failures, then 429.
    let wrong = md5_hex(b"wrongpass1");
    for _ in 0..5 {
        let res = client
            .get(format!(
                "{}/web/osu-getreplay.php?c=1&u=ReplayLimitQA&h={wrong}",
                env.base_url
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401);
    }
    let res = client
        .get(format!(
            "{}/web/osu-getreplay.php?c=1&u=ReplayLimitQA&h={}",
            env.base_url,
            md5_hex(b"password123")
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 429, "replay auth limited");
}

#[tokio::test]
async fn admin_restrict_audit_match_history_and_pp_recalc() {
    let env = spawn_test_server("moderation").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 990777, 880777).await;

    let owner = env
        .db
        .create_user(
            "ModOwnerQA",
            "modowner@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let target = env
        .db
        .create_user(
            "RestrictMeQA",
            "restrictme@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();

    let login = |username: &'static str| {
        let client = client.clone();
        let base = env.base_url.clone();
        async move {
            let body: Value = client
                .post(format!("{base}/api/auth/login"))
                .json(&serde_json::json!({"username": username, "password": "password123"}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            body["token"].as_str().unwrap().to_string()
        }
    };
    let owner_token = login("ModOwnerQA").await;
    let target_token = login("RestrictMeQA").await;

    // Eligible score so target appears on the leaderboard.
    env.db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: target.id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 900_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 0.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();

    let lb: Value = client
        .get(format!("{}/api/leaderboard", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        lb.to_string().contains("RestrictMeQA"),
        "leaderboard before restrict: {lb}"
    );

    // Guards: no token 401, self 400, bot 400, owner target 403.
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, target.id
        ))
        .json(&serde_json::json!({"restricted": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 401);
    for (id, expected) in [(owner.id, 400), (1, 400)] {
        let res = client
            .patch(format!("{}/api/admin/users/{id}/restrict", env.base_url))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({"restricted": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), expected, "restrict guard {id}");
    }
    // Owner cannot be restricted by an admin either: make target admin, try
    // restricting owner with target token.
    env.db
        .update_user_privileges(target.id, osu_aio_core::PRIV_ADMIN)
        .await
        .unwrap();
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, owner.id
        ))
        .bearer_auth(&target_token)
        .json(&serde_json::json!({"restricted": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403, "cannot restrict owner");
    env.db
        .update_user_privileges(target.id, osu_aio_core::PRIV_PLAYER)
        .await
        .unwrap();

    // Restrict target.
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, target.id
        ))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({"restricted": true, "reason": "qa"}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["user"]["restricted"], true);

    // Hidden from leaderboard + search + public profile; owner/self can view.
    let lb: Value = client
        .get(format!("{}/api/leaderboard", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !lb.to_string().contains("RestrictMeQA"),
        "leaderboard after: {lb}"
    );
    let search: Value = client
        .get(format!("{}/api/users/search?q=RestrictMe", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        !search.to_string().contains("RestrictMeQA"),
        "search after: {search}"
    );
    let res = client
        .get(format!("{}/api/users/{}", env.base_url, target.id))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404, "public profile hidden");
    for token in [&owner_token, &target_token] {
        let res = client
            .get(format!("{}/api/users/{}", env.base_url, target.id))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let body: Value = res.json().await.unwrap();
        assert_eq!(body["user"]["restricted"], true);
        assert!(body["global_rank"].is_null(), "rank hidden: {body}");
    }
    // Admin list carries restricted flag.
    let users: Value = client
        .get(format!("{}/api/admin/users", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        users.to_string().contains("\"restricted\":true"),
        "admin users: {users}"
    );

    // Audit: admin can read, anonymous 401, player 403.
    let res = client
        .get(format!("{}/api/admin/audit", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 401);
    let res = client
        .get(format!("{}/api/admin/audit", env.base_url))
        .bearer_auth(&target_token)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 403);
    let audit: Value = client
        .get(format!("{}/api/admin/audit?limit=10", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        audit.to_string().contains("restrict_user") && audit.to_string().contains("ModOwnerQA"),
        "audit: {audit}"
    );

    // Match history persistence + public API privacy.
    let match_id = env
        .db
        .record_match_game(
            None,
            7,
            "QA History Room",
            0,
            0,
            0,
            990777,
            &md5,
            "RustMambo - QA Map 990777 [Insane]",
            0,
            false,
            &[osu_aio_core::NewMatchScore {
                user_id: target.id,
                slot: 0,
                team: 0,
                mods: 0,
                score: 900_000,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                passed: true,
            }],
        )
        .await
        .unwrap();
    let list: Value = client
        .get(format!("{}/api/matches", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        list.to_string().contains("QA History Room"),
        "matches: {list}"
    );
    let detail: Value = client
        .get(format!("{}/api/matches/{match_id}", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["games"][0]["scores"][0]["username"], "RestrictMeQA");
    assert!(
        !detail.to_string().contains("example.com"),
        "no email: {detail}"
    );
    let res = client
        .get(format!("{}/api/matches/999999", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);

    // Background PP recalc: unrank then re-rank, PP should be filled in.
    env.db.update_beatmap_status(&md5, 0).await.unwrap();
    let res = client
        .patch(format!("{}/api/admin/beatmaps/{md5}/status", env.base_url))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({"status": 2}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let mut pp = 0.0_f64;
    for _ in 0..40 {
        if pp > 0.0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let scores = env.db.scores_for_pp_recalc(&md5).await.unwrap();
        assert_eq!(scores.len(), 1);
        let stats = env.db.get_user_stats(target.id, 0).await.unwrap().unwrap();
        pp = stats.pp;
    }
    assert!(pp > 0.0, "pp recalc filled stats pp");

    // Unrestrict restores visibility + audit entry.
    let res = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, target.id
        ))
        .bearer_auth(&owner_token)
        .json(&serde_json::json!({"restricted": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let res = client
        .get(format!("{}/api/users/{}", env.base_url, target.id))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let audit: Value = client
        .get(format!("{}/api/admin/audit?limit=10", env.base_url))
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        audit.to_string().contains("unrestrict_user"),
        "audit: {audit}"
    );
    assert!(
        audit.to_string().contains("update_beatmap_status"),
        "audit: {audit}"
    );
}

#[tokio::test]
async fn security_headers_present_on_web_and_api() {
    let env = spawn_test_server("sec_headers").await;
    let client = reqwest::Client::new();
    for path in ["/", "/api/health"] {
        let res = client
            .get(format!("{}{}", env.base_url, path))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200, "{path}");
        let h = res.headers();
        assert_eq!(
            h.get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            h.get("x-frame-options").and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            h.get("referrer-policy").and_then(|v| v.to_str().ok()),
            Some("strict-origin-when-cross-origin")
        );
        assert!(h.get("permissions-policy").is_some());
        let csp = h
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        for needed in [
            "fonts.googleapis.com",
            "fonts.gstatic.com",
            "assets.ppy.sh",
            "b.ppy.sh",
            "style-src-elem",
            "style-src-attr 'unsafe-inline'",
        ] {
            assert!(csp.contains(needed), "CSP missing {needed}: {csp}");
        }
        assert!(!csp.contains("style-src 'self' 'unsafe-inline'"));
    }
    let res = client
        .request(
            reqwest::Method::OPTIONS,
            format!("{}/api/health", env.base_url),
        )
        .header("Origin", "https://example.com")
        .header("Access-Control-Request-Method", "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(
        res.headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert!(res.headers().get("content-security-policy").is_some());
}

#[tokio::test]
async fn web_endpoints_rate_limit_failed_auth_per_ip() {
    let env = spawn_test_server("webauthlimit").await;
    let client = reqwest::Client::new();
    let mut last = 0;
    for _ in 0..11 {
        let res = client
            .get(format!(
                "{}/web/osu-getfriends.php?u=NoSuchUser&h=deadbeef",
                env.base_url
            ))
            .header("cf-connecting-ip", "198.51.100.77")
            .send()
            .await
            .unwrap();
        last = res.status().as_u16();
    }
    assert_eq!(last, 429);
    let res = client
        .get(format!(
            "{}/web/osu-osz2-getscores.php?c=abc&us=NoSuchUser&ha=deadbeef",
            env.base_url
        ))
        .header("cf-connecting-ip", "198.51.100.78")
        .send()
        .await
        .unwrap();
    assert_ne!(res.status().as_u16(), 429);
}

#[tokio::test]
async fn invites_and_password_reset_lifecycle() {
    let env = spawn_test_server("invites_reset").await;
    let client = reqwest::Client::new();

    let stats: Value = client
        .get(format!("{}/api/stats", env.base_url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(stats["require_invite"], false);

    let owner = env
        .db
        .create_user(
            "InvOwner",
            "invowner@example.org",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let target = env
        .db
        .create_user(
            "ResetTarget",
            "reset@example.org",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();

    let owner_tok = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "InvOwner", "password": "password123"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let target_tok = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "ResetTarget", "password": "password123"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Non-staff player cannot create invites or issue reset tokens.
    let forbid_inv = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&target_tok)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(forbid_inv.status(), 403);
    let forbid_rst = client
        .post(format!(
            "{}/api/admin/users/{}/reset-token",
            env.base_url, owner.id
        ))
        .bearer_auth(&target_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(forbid_rst.status(), 403);

    // Create, list, revoke invite; test atomic invite consumption.
    let inv: Value = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"max_uses": 1, "expires_in_hours": 24}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code1 = inv["code"].as_str().unwrap().to_string();
    assert!(inv["expires_at"].as_str().is_some());

    let listed: Value = client
        .get(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed["invites"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["code"] == code1));

    let rev = client
        .delete(format!("{}/api/admin/invites/{}", env.base_url, code1))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), 200);

    let hash = osu_aio_core::auth::hash_plaintext_password("password123").unwrap();
    assert!(env
        .db
        .create_user_with_hash_and_invite(
            "RevokedUser",
            "revoked@example.org",
            &hash,
            11,
            "TH",
            false,
            Some(&code1),
        )
        .await
        .is_err());

    let code2 = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"max_uses": 1}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();

    // Duplicate user failure must NOT consume the 1-use invite.
    assert!(env
        .db
        .create_user_with_hash_and_invite(
            "ResetTarget",
            "dup@example.org",
            &hash,
            11,
            "TH",
            false,
            Some(&code2),
        )
        .await
        .is_err());
    assert!(env.db.has_valid_invite(&code2).await.unwrap());
    assert!(env
        .db
        .create_user_with_hash_and_invite(
            "InvitedFriend",
            "friend@example.org",
            &hash,
            11,
            "TH",
            false,
            Some(&code2),
        )
        .await
        .is_ok());
    assert!(!env.db.has_valid_invite(&code2).await.unwrap());

    // Cannot reset BanchoBot (id=1).
    let bot_rst = client
        .post(format!("{}/api/admin/users/1/reset-token", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(bot_rst.status(), 400);

    // Log ResetTarget into Bancho before resetting password.
    let cho_login = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "ResetTarget\n{}\nb20250101|420|0|deadbeef|\n",
            md5_hex(b"password123")
        ))
        .send()
        .await
        .unwrap();
    let old_cho = cho_login
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert!(!old_cho.is_empty() && old_cho != "no");

    let rst: Value = client
        .post(format!(
            "{}/api/admin/users/{}/reset-token",
            env.base_url, target.id
        ))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reset_token = rst["token"].as_str().unwrap().to_string();

    // Wrong secret rejected without burning token.
    let bad_secret = format!(
        "{}.00000000-0000-0000-0000-000000000000",
        reset_token.split('.').next().unwrap()
    );
    let wrong_res = client
        .post(format!("{}/api/auth/reset-password", env.base_url))
        .json(&serde_json::json!({"token": bad_secret, "new_password": "newpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_res.status(), 400);

    // Valid token resets password, revokes web + Bancho sessions, and is single-use.
    let ok_res = client
        .post(format!("{}/api/auth/reset-password", env.base_url))
        .json(&serde_json::json!({"token": reset_token, "new_password": "newpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_res.status(), 200);

    let reuse_res = client
        .post(format!("{}/api/auth/reset-password", env.base_url))
        .json(&serde_json::json!({"token": reset_token, "new_password": "otherpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(reuse_res.status(), 400);

    let old_web = client
        .get(format!("{}/api/auth/me", env.base_url))
        .bearer_auth(&target_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(old_web.status(), 401);

    let kicked_cho = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .header("osu-token", &old_cho)
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(
        kicked_cho
            .headers()
            .get("cho-token")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );

    let new_login = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "ResetTarget", "password": "newpassword789"}))
        .send()
        .await
        .unwrap();
    assert_eq!(new_login.status(), 200);
}

#[tokio::test]
async fn bancho_stats_switch_between_vanilla_and_rx() {
    let env = spawn_test_server("bancho_rx_switch").await;
    let client = reqwest::Client::new();

    let reg = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "RxSwitchQA",
            "email": "rxswitch@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), 201);
    let user_id = reg.json::<serde_json::Value>().await.unwrap()["user"]["id"]
        .as_i64()
        .unwrap() as i32;

    let map_md5 = seed_fixture_beatmap(&env, 910_001, 910_000).await;
    let map_md5_2 = seed_fixture_beatmap(&env, 910_002, 910_000).await;
    let pass_md5 = md5_hex(b"password123");

    let bancho_login_res = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "RxSwitchQA\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bancho_login_res.status(), 200);
    let cho_token = bancho_login_res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();

    let change_action_packet = |mods: u32, mode: u8| {
        let mut p = Vec::new();
        p.push(0u8); // idle
        p.push(0u8); // empty info_text
        p.push(0u8); // empty beatmap_md5
        p.extend_from_slice(&mods.to_le_bytes());
        p.push(mode);
        p.extend_from_slice(&0i32.to_le_bytes());
        let mut frame = Vec::new();
        frame.extend_from_slice(&0u16.to_le_bytes()); // ClientPacketId::ChangeAction = 0
        frame.push(0);
        frame.extend_from_slice(&(p.len() as u32).to_le_bytes());
        frame.extend_from_slice(&p);
        frame
    };

    let parse_my_user_stats = |bytes: &[u8]| -> Option<(i32, i32, u16)> {
        let mut offset = 0usize;
        let mut found = None;
        while offset + 7 <= bytes.len() {
            let pid = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let len = u32::from_le_bytes([
                bytes[offset + 3],
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
            ]) as usize;
            let payload = &bytes[offset + 7..offset + 7 + len];
            if pid == 11 && payload.len() >= 22 {
                let uid = i32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                if uid == user_id {
                    let playcount = i32::from_le_bytes([
                        payload[payload.len() - 18],
                        payload[payload.len() - 17],
                        payload[payload.len() - 16],
                        payload[payload.len() - 15],
                    ]);
                    let rank = i32::from_le_bytes([
                        payload[payload.len() - 6],
                        payload[payload.len() - 5],
                        payload[payload.len() - 4],
                        payload[payload.len() - 3],
                    ]);
                    let pp = u16::from_le_bytes([
                        payload[payload.len() - 2],
                        payload[payload.len() - 1],
                    ]);
                    found = Some((playcount, rank, pp));
                }
            }
            offset += 7 + len;
        }
        found
    };

    let send_cho = |body: Vec<u8>| {
        let client = client.clone();
        let url = format!("{}/", env.base_url);
        let tok = cho_token.clone();
        async move {
            client
                .post(url)
                .header("user-agent", "osu!")
                .header("osu-token", tok)
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec()
        }
    };

    // 1. Submit a Vanilla play so Vanilla PP > 0 while RX has no plays yet.
    let vanilla_lzma = compress_lzma(fixture_valid_frames());
    let (ct, body) = build_score_multipart(
        &map_md5,
        "RxSwitchQA",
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
        Some(&vanilla_lzma),
    );
    let sub_v = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct)
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(sub_v.status(), 200);
    let poll_v = send_cho(vec![]).await;
    let (pc_v, rank_v, pp_v) = parse_my_user_stats(&poll_v).expect("vanilla stats push");
    assert_eq!(pc_v, 1);
    assert_eq!(rank_v, 1);
    assert!(pp_v > 0);

    // 2. Toggle Relax ON with 0 RX plays: must zero out stale Vanilla stats.
    let switch_rx_empty = send_cho(change_action_packet(128, 0)).await;
    let (pc_rx0, rank_rx0, pp_rx0) =
        parse_my_user_stats(&switch_rx_empty).expect("rx empty stats on toggle");
    assert_eq!((pc_rx0, rank_rx0, pp_rx0), (0, 0, 0));

    // 3. Submit an RX score while session has Relax ON: live session receives RX stats push.
    let rx_lzma = compress_lzma(fixture_valid_frames());
    let (ct_rx, body_rx) = build_score_multipart(
        &map_md5,
        "RxSwitchQA",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        14_000,
        10,
        "X",
        128,
        Some(&rx_lzma),
    );
    let sub_rx = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct_rx)
        .body(body_rx)
        .send()
        .await
        .unwrap();
    assert_eq!(sub_rx.status(), 200);
    let poll_rx = send_cho(vec![]).await;
    let (pc_rx1, rank_rx1, pp_rx1) = parse_my_user_stats(&poll_rx).expect("rx stats push");
    assert_eq!(pc_rx1, 1);
    assert_eq!(rank_rx1, 1);
    assert!(pp_rx1 > 0);

    // 4. Toggle Relax OFF: restores Vanilla stats; submitting another RX score while Vanilla is active
    // must NOT overwrite the Vanilla session.
    let back_to_v = send_cho(change_action_packet(0, 0)).await;
    assert_eq!(parse_my_user_stats(&back_to_v), Some((pc_v, rank_v, pp_v)));
    let (ct_rx2, body_rx2) = build_score_multipart(
        &map_md5_2,
        "RxSwitchQA",
        &pass_md5,
        "20250101",
        10,
        0,
        0,
        2,
        0,
        0,
        14_500,
        10,
        "X",
        128,
        Some(&rx_lzma),
    );
    let sub_rx2 = client
        .post(format!(
            "{}/web/osu-submit-modular-selector.php",
            env.base_url
        ))
        .header("content-type", ct_rx2)
        .body(body_rx2)
        .send()
        .await
        .unwrap();
    assert_eq!(sub_rx2.status(), 200);
    let poll_after_mismatch = send_cho(vec![]).await;
    assert_eq!(parse_my_user_stats(&poll_after_mismatch), None);

    // Toggling Relax back ON shows playcount=2 for RX.
    let rx_again = send_cho(change_action_packet(128, 0)).await;
    let (pc_rx2, rank_rx2, pp_rx2) = parse_my_user_stats(&rx_again).expect("rx stats restored");
    assert_eq!((pc_rx2, rank_rx2), (2, 1));
    assert!(pp_rx2 > 0);
}

#[tokio::test]
async fn web_sessions_persist_and_announcements_work() {
    let env = spawn_test_server("sess_announce").await;
    let client = reqwest::Client::new();

    // Register first user (becomes owner because auto_owner_first_user = true in test env)
    // and second user (normal player).
    let reg1 = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "AnnounceOwner",
            "email": "ao@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg1.status(), 201);
    let owner_tok = reg1.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let reg2 = client
        .post(format!("{}/api/auth/register", env.base_url))
        .json(&serde_json::json!({
            "username": "AnnounceUser",
            "email": "au@example.com",
            "password": "password123",
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg2.status(), 201);
    let user_tok1 = reg2.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Login a second session for AnnounceUser so we can verify password change keeps current token
    // and revokes other persisted tokens.
    let login2 = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({
            "username": "AnnounceUser",
            "password": "password123"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(login2.status(), 200);
    let user_tok2 = login2.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Both tokens exist hashed in SQLite (`web_sessions`).
    let tok1_hash = osu_aio_core::auth::sha256_hex(user_tok1.as_bytes());
    let tok2_hash = osu_aio_core::auth::sha256_hex(user_tok2.as_bytes());
    assert!(env.db.get_web_session(&tok1_hash).await.unwrap().is_some());
    assert!(env.db.get_web_session(&tok2_hash).await.unwrap().is_some());

    // Changing password with tok1 keeps tok1 in SQLite and revokes tok2.
    let pw_res = client
        .post(format!("{}/api/users/me/password", env.base_url))
        .bearer_auth(&user_tok1)
        .json(&serde_json::json!({
            "current_password": "password123",
            "new_password": "password456"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(pw_res.status(), 200);
    assert!(env.db.get_web_session(&tok1_hash).await.unwrap().is_some());
    assert!(env.db.get_web_session(&tok2_hash).await.unwrap().is_none());
    let me2 = client
        .get(format!("{}/api/auth/me", env.base_url))
        .bearer_auth(&user_tok2)
        .send()
        .await
        .unwrap();
    assert_eq!(me2.status(), 401);

    // Logout removes tok1 from SQLite and returns 401.
    let logout_res = client
        .post(format!("{}/api/auth/logout", env.base_url))
        .bearer_auth(&user_tok1)
        .send()
        .await
        .unwrap();
    assert_eq!(logout_res.status(), 200);
    assert!(env.db.get_web_session(&tok1_hash).await.unwrap().is_none());
    let me1 = client
        .get(format!("{}/api/auth/me", env.base_url))
        .bearer_auth(&user_tok1)
        .send()
        .await
        .unwrap();
    assert_eq!(me1.status(), 401);

    // Announcements: 401 unauthenticated, 403 non-staff, 200 owner set & clear.
    let unauth = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .json(&serde_json::json!({"message": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let login_user = client
        .post(format!("{}/api/auth/login", env.base_url))
        .json(&serde_json::json!({"username": "AnnounceUser", "password": "password456"}))
        .send()
        .await
        .unwrap();
    let user_tok3 = login_user.json::<serde_json::Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let non_staff = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&user_tok3)
        .json(&serde_json::json!({"message": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(non_staff.status(), 403);

    let set_res = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"message": "Maintenance at 12:00 UTC"}))
        .send()
        .await
        .unwrap();
    assert_eq!(set_res.status(), 200);
    let stats_set = client
        .get(format!("{}/api/stats", env.base_url))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert_eq!(
        stats_set["live_announcement"].as_str(),
        Some("Maintenance at 12:00 UTC")
    );

    let clear_res = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({"message": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_res.status(), 200);
    let stats_cleared = client
        .get(format!("{}/api/stats", env.base_url))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    assert!(stats_cleared["live_announcement"].is_null());
}

#[tokio::test]
async fn e2e_community_pack_and_anticheat_queue() {
    let env = spawn_test_server("community").await;
    let client = reqwest::Client::new();
    let mut tokens = std::collections::HashMap::new();
    let mut ids = std::collections::HashMap::new();
    for name in ["OwnerCp", "PlayerA", "PlayerB"] {
        let r = client.post(format!("{}/api/auth/register", env.base_url))
            .json(&serde_json::json!({"username":name,"email":format!("{name}@example.com"),"password":"password123","country":"TH"}))
            .send().await.unwrap();
        assert_eq!(r.status(), 201, "{name}");
        let j: Value = r.json().await.unwrap();
        tokens.insert(name, j["token"].as_str().unwrap_or_default().to_string());
        ids.insert(name, j["user"]["id"].as_i64().unwrap());
    }
    // login to get tokens if register didn't return one
    for name in ["OwnerCp", "PlayerA", "PlayerB"] {
        if tokens[name].is_empty() {
            let r = client
                .post(format!("{}/api/auth/login", env.base_url))
                .json(&serde_json::json!({"username":name,"password":"password123"}))
                .send()
                .await
                .unwrap();
            let j: Value = r.json().await.unwrap();
            tokens.insert(name, j["token"].as_str().unwrap_or_default().to_string());
        }
    }
    let ranked = seed_fixture_beatmap(&env, 990101, 880101).await;
    let loved = seed_fixture_beatmap(&env, 990102, 880102).await;
    let pending = seed_fixture_beatmap(&env, 990103, 880103).await;
    for (md5, st) in [(&loved, 5), (&pending, 0)] {
        let mut bm = env.db.get_beatmap_by_md5(md5).await.unwrap().unwrap();
        bm.status = st;
        env.db.upsert_beatmap(&bm).await.unwrap();
    }
    let mk = |uid: i64, md5: &str, score: i64, mods: i64, ver: &str| NewScoreInput {
        user_id: uid,
        beatmap_md5: md5.to_string(),
        mode: 0,
        score,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 2,
        perfect: true,
        mods,
        grade: "X".into(),
        accuracy: 100.0,
        pp: score as f64 / 100.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: ver.to_string(),
        replay_hash: None,
    };
    env.db
        .save_score_and_update_stats(&mk(ids["PlayerA"], &ranked, 13000, 0, "simulated_verified"))
        .await
        .unwrap();
    env.db
        .save_score_and_update_stats(&mk(ids["PlayerB"], &ranked, 12500, 0, "simulated_verified"))
        .await
        .unwrap();
    env.db
        .save_score_and_update_stats(&mk(ids["PlayerA"], &loved, 12000, 0, "simulated_verified"))
        .await
        .unwrap();
    let prof: Value = client
        .get(format!("{}/api/users/{}", env.base_url, ids["PlayerA"]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prof["first_place_count"], 1, "{prof}");
    assert!(!prof.to_string().contains("@example.com"));
    // restrict A -> #1 shifts to B
    env.db
        .set_user_restricted_atomic(ids["OwnerCp"], ids["PlayerA"], true, "test")
        .await
        .unwrap();
    let prof_b: Value = client
        .get(format!("{}/api/users/{}", env.base_url, ids["PlayerB"]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prof_b["first_place_count"], 1, "{prof_b}");
    env.db
        .set_user_restricted_atomic(ids["OwnerCp"], ids["PlayerA"], false, "")
        .await
        .unwrap();
    // rank request
    let r = client
        .post(format!(
            "{}/api/beatmaps/{pending}/rank-request",
            env.base_url
        ))
        .bearer_auth(&tokens["PlayerB"])
        .json(&serde_json::json!({"target_status":2,"note":"please"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let r = client
        .post(format!(
            "{}/api/beatmaps/{pending}/rank-request",
            env.base_url
        ))
        .bearer_auth(&tokens["PlayerB"])
        .json(&serde_json::json!({"target_status":2}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let r = client
        .get(format!("{}/api/admin/rank-requests", env.base_url))
        .bearer_auth(&tokens["PlayerB"])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let j: Value = client
        .get(format!("{}/api/admin/rank-requests", env.base_url))
        .bearer_auth(&tokens["OwnerCp"])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let req_id = j["requests"][0]["id"].as_i64().unwrap();
    let r = client
        .post(format!(
            "{}/api/admin/rank-requests/{req_id}/resolve",
            env.base_url
        ))
        .bearer_auth(&tokens["OwnerCp"])
        .json(&serde_json::json!({"action":"approve"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        env.db
            .get_beatmap_by_md5(&pending)
            .await
            .unwrap()
            .unwrap()
            .status,
        2
    );
    // replay stealing: same replay submitted by A then B on ranked map
    let pass_md5 = md5_hex(b"password123");
    let raw = compress_lzma(fixture_valid_frames());
    for name in ["PlayerA", "PlayerB"] {
        let osr = build_full_osr_payload(&ranked, name, 10, 0, 0, 2, 0, 0, 12000, 10, 0, &raw);
        let (ct, body) = build_score_multipart(
            &ranked,
            name,
            &pass_md5,
            "20250101",
            10,
            0,
            0,
            2,
            0,
            0,
            12000,
            10,
            "X",
            0,
            Some(&osr),
        );
        let r = client
            .post(format!(
                "{}/web/osu-submit-modular-selector.php",
                env.base_url
            ))
            .header("content-type", ct)
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "{name} submit must not be auto-rejected");
        let body = r.text().await.unwrap();
        assert!(
            body.contains("onlineScoreId:"),
            "{name} submit body: {body}"
        );
    }
    let j: Value = client
        .get(format!("{}/api/admin/flags", env.base_url))
        .bearer_auth(&tokens["OwnerCp"])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let flag = j["flags"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["flag_type"] == "replay_stealing")
        .unwrap_or_else(|| panic!("replay_stealing flag missing: {j}"));
    let flag_id = flag["id"].as_i64().unwrap();
    assert!(!j.to_string().contains("@example.com"));
    let r = client
        .post(format!(
            "{}/api/admin/flags/{flag_id}/resolve",
            env.base_url
        ))
        .bearer_auth(&tokens["OwnerCp"])
        .json(&serde_json::json!({"action":"dismiss"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
}
