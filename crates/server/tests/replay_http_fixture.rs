//! Synthetic multipart fixtures for scripts/test-replay-availability.py.
mod common;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use common::*;

#[test]
fn replay_http_fixture() {
    let map = fixture_osu_10_circles();
    let md5 = md5_hex(map.as_bytes());
    for mods in [0, 128] {
        let mut frames = fixture_valid_frames().to_string();
        if mods == 128 {
            frames = frames.replace("|1,", "|0,").replace("|2,", "|0,");
        }
        let score = if mods == 128 { 3000 } else { 12000 };
        let raw = compress_lzma(&frames);
        let other = compress_lzma(&frames.replace("256|192", "255|191"));
        assert_ne!(raw, other);
        let osr =
            build_full_osr_payload(&md5, "TestGamer", 10, 0, 0, 2, 0, 0, score, 10, mods, &raw);
        let (ct, body) = build_score_multipart(
            &md5,
            "TestGamer",
            &md5_hex(b"password123"),
            "20250101",
            10,
            0,
            0,
            2,
            0,
            0,
            score.into(),
            10,
            "X",
            mods,
            Some(&osr),
        );
        assert!(body.windows(osr.len()).any(|part| part == osr));
        if std::env::var_os("REPLAY_TEST_EXPORT").is_some() {
            println!(
                "FIXTURE {}",
                serde_json::json!({
                    "map":map, "md5":md5, "mods":mods, "ct":ct,
                    "body":STANDARD.encode(body), "raw":STANDARD.encode(&raw),
                    "other":STANDARD.encode(&other)
                })
            );
        }
    }
}

#[test]
fn shared_replay_http_fixture() {
    let map = fixture_osu_10_circles();
    let md5 = md5_hex(map.as_bytes());
    let shared_frames = fixture_valid_frames();
    let shared_raw = compress_lzma(shared_frames);
    let distinct_rx_raw = compress_lzma(&shared_frames.replace("|1,", "|0,").replace("|2,", "|0,"));
    assert_ne!(shared_raw, distinct_rx_raw);
    for mods in [0u32, 128u32] {
        let score = if mods == 128 { 3000 } else { 12000 };
        let osr = build_full_osr_payload(
            &md5,
            "TestGamer",
            10,
            0,
            0,
            2,
            0,
            0,
            score,
            10,
            mods,
            &shared_raw,
        );
        let (ct, body) = build_score_multipart(
            &md5,
            "TestGamer",
            &md5_hex(b"password123"),
            "20250101",
            10,
            0,
            0,
            2,
            0,
            0,
            score.into(),
            10,
            "X",
            mods,
            Some(&osr),
        );
        assert!(body.windows(osr.len()).any(|part| part == osr));
        if std::env::var_os("REPLAY_TEST_EXPORT").is_some() {
            println!(
                "SHARED_REPLAY_JSON {}",
                serde_json::json!({
                    "map": map,
                    "md5": md5,
                    "mods": mods,
                    "ct": ct,
                    "body": STANDARD.encode(body),
                    "raw": STANDARD.encode(&shared_raw),
                    "distinct_rx_raw": STANDARD.encode(&distinct_rx_raw)
                })
            );
        }
    }
}
