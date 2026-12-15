use std::io::BufReader;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use osu_aio_core::{rijndael256, BeatmapRecord, Database, ServerConfig, PRIV_FULL_OWNER};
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

    // 10. Verify Relax score did NOT inflate ranked_score, PP, or top_scores (while total_score/playcount kept history)
    assert_eq!(after_rx["top_scores"].as_array().unwrap().len(), 1);
    assert_eq!(after_rx["stats"]["ranked_score"], 12_000);
    assert_eq!(after_rx["stats"]["total_score"], 15_000);
    assert_eq!(after_rx["stats"]["playcount"], 2);
    assert!(
        after_rx["user"].get("email").is_none(),
        "public user profile must not leak email"
    );
    assert_eq!(after_rx["top_scores"][0]["has_replay"], true);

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
            let res = c
                .post(url)
                .header("content-type", ct)
                .body(body)
                .send()
                .await
                .unwrap();
            (res.status(), res.text().await.unwrap())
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
