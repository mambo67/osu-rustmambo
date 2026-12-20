#![allow(dead_code)]

use std::io::BufReader;
use std::net::SocketAddr;
use std::path::PathBuf;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use osu_aio_core::{rijndael256, BeatmapRecord, Database, ServerConfig};
use osu_aio_server::build_router;
use osu_aio_server::state::AppState;
use serde_json::Value;

pub struct TempTestEnv {
    pub base_dir: PathBuf,
    pub db: Database,
    pub base_url: String,
    pub server_handle: tokio::task::JoinHandle<()>,
}

impl Drop for TempTestEnv {
    fn drop(&mut self) {
        self.server_handle.abort();
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}

pub async fn spawn_test_server(label: &str) -> TempTestEnv {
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

pub fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", md5::compute(data))
}

pub fn compress_lzma(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    lzma_rs::lzma_compress(&mut BufReader::new(text.as_bytes()), &mut out).unwrap();
    out
}

pub fn write_osu_string(buf: &mut Vec<u8>, s: &str) {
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
pub fn build_full_osr_payload(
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
pub fn build_score_multipart(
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

pub fn fixture_osu_10_circles() -> &'static str {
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

pub fn fixture_valid_frames() -> &'static str {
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

pub async fn seed_fixture_beatmap(env: &TempTestEnv, id: i64, set_id: i64) -> String {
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

pub fn assert_public(data: &Value) {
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
