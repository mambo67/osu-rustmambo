use super::direct::fetch_beatmapset_for_direct_from_bases;
use super::*;

#[test]
fn parse_catboy_nested_beatmap_json() {
    let sample = r#"{
            "id": 75,
            "beatmapset_id": 1,
            "ranked": 1,
            "status": "ranked",
            "version": "Normal",
            "mode_int": 0,
            "difficulty_rating": 2.62,
            "bpm": 120.0,
            "max_combo": 314,
            "set": {
                "id": 1,
                "title": "DISCO PRINCE",
                "artist": "Kenji Ninuma",
                "creator": "peppy",
                "ranked": 1,
                "status": "ranked"
            }
        }"#;

    let parsed: MirrorBeatmapResponse = serde_json::from_str(sample).unwrap();
    let rec = build_beatmap_record("233f55099932d0696a3ef192041bc30d", parsed);
    assert_eq!(rec.id, 75);
    assert_eq!(rec.set_id, 1);
    assert_eq!(rec.title, "DISCO PRINCE");
    assert_eq!(rec.artist, "Kenji Ninuma");
    assert_eq!(rec.creator, "peppy");
    assert_eq!(rec.status, 2);
}

#[test]
fn map_all_bancho_statuses() {
    assert_eq!(mirror_status_to_osu_stable(Some(1), Some("ranked")), 2);
    assert_eq!(mirror_status_to_osu_stable(Some(2), Some("approved")), 3);
    assert_eq!(mirror_status_to_osu_stable(Some(3), Some("qualified")), 4);
    assert_eq!(mirror_status_to_osu_stable(Some(4), Some("loved")), 5);
    assert_eq!(mirror_status_to_osu_stable(Some(0), Some("pending")), 0);
    assert_eq!(mirror_status_to_osu_stable(Some(-1), Some("wip")), 0);
    assert_eq!(mirror_status_to_osu_stable(Some(-2), Some("graveyard")), 0);
}

// ---- Negative-cache tests against a local mock mirror (no real network) ----

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use osu_aio_core::{Database, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::state::{NegativeCacheEntry, NEGATIVE_CACHE_CAPACITY};

struct MockMirror {
    base_url: String,
    responses: Arc<Mutex<HashMap<String, (u16, String)>>>,
    counts: Arc<Mutex<HashMap<String, usize>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockMirror {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_mock_mirror() -> MockMirror {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let responses: Arc<Mutex<HashMap<String, (u16, String)>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let handle = tokio::spawn({
        let responses = Arc::clone(&responses);
        let counts = Arc::clone(&counts);
        async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let responses = Arc::clone(&responses);
                let counts = Arc::clone(&counts);
                tokio::spawn(async move {
                    let mut buf: Vec<u8> = Vec::new();
                    let mut chunk = [0u8; 2048];
                    loop {
                        match tokio::time::timeout(Duration::from_secs(2), sock.read(&mut chunk))
                            .await
                        {
                            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                            Ok(Ok(n)) => {
                                buf.extend_from_slice(&chunk[..n]);
                                if String::from_utf8_lossy(&buf).contains("\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let request = String::from_utf8_lossy(&buf).into_owned();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    *counts.lock().unwrap().entry(path.clone()).or_default() += 1;
                    let (status, body) = responses
                        .lock()
                        .unwrap()
                        .get(&path)
                        .cloned()
                        .unwrap_or((404, String::new()));
                    let reason = match status {
                        200 => "OK",
                        404 => "Not Found",
                        410 => "Gone",
                        429 => "Too Many Requests",
                        500 => "Internal Server Error",
                        _ => "Status",
                    };
                    let response = format!(
                            "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    let _ = sock.write_all(response.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        }
    });
    MockMirror {
        base_url: format!("http://{addr}"),
        responses,
        counts,
        handle,
    }
}

impl MockMirror {
    fn set(&self, path: &str, status: u16, body: &str) {
        self.responses
            .lock()
            .unwrap()
            .insert(path.to_string(), (status, body.to_string()));
    }

    fn count(&self, path: &str) -> usize {
        self.counts.lock().unwrap().get(path).copied().unwrap_or(0)
    }
}

async fn negative_cache_test_state(label: &str) -> (AppState, std::path::PathBuf) {
    let unique = format!(
        "osu_negcache_{}_{}_{}",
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
    let config = ServerConfig {
        data_dir: data_dir.to_string_lossy().to_string(),
        database_url: format!("sqlite://{}", data_dir.join("test.db").display()),
        ..Default::default()
    };
    let db = Database::connect(&config.database_url).await.unwrap();
    let mut state = AppState::new(config, db);
    state.http = reqwest::Client::builder().no_proxy().build().unwrap();
    (state, base_dir)
}

fn sample_mirror_body(md5: &str) -> String {
    format!(
        r#"{{"id":75,"beatmapset_id":1,"checksum":"{md5}","title":"DISCO PRINCE","artist":"Kenji Ninuma","version":"Normal","creator":"peppy","mode_int":0,"ranked":1,"status":"ranked","difficulty_rating":2.62,"bpm":120.0,"max_combo":314}}"#
    )
}

fn precreate_osu_file(state: &AppState, beatmap_id: i64) {
    let path = cached_osu_path(&state.config.data_dir, beatmap_id);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"osu file format v14\n").unwrap();
}

#[tokio::test]
async fn negative_cache_all_mirrors_404_second_call_skips_http() {
    let mock = spawn_mock_mirror().await;
    let (state, base_dir) = negative_cache_test_state("all404").await;
    let md5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let path1 = format!("/m1/md5/{md5}");
    let path2 = format!("/m2/md5/{md5}");
    mock.set(&path1, 404, "");
    mock.set(&path2, 404, "");
    let urls = vec![
        format!("{}{}", mock.base_url, path1),
        format!("{}{}", mock.base_url, path2),
    ];

    assert!(
        fetch_and_store_beatmap_by_md5_inner(&state, &md5.to_ascii_uppercase(), &urls, false)
            .await
            .is_none()
    );
    assert_eq!(mock.count(&path1), 1);
    assert_eq!(mock.count(&path2), 1);
    assert_eq!(
        state.negative_cache_get(&md5_negative_key(md5)),
        Some(NegativeCacheKind::NotFound)
    );

    // Second lookup is served from the negative cache (uppercase queries
    // normalize to the same key): no further HTTP requests are made.
    assert!(
        fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
            .await
            .is_none()
    );
    assert_eq!(mock.count(&path1), 1);
    assert_eq!(mock.count(&path2), 1);
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn negative_cache_transient_errors_use_short_ttl() {
    let mock = spawn_mock_mirror().await;
    let (state, base_dir) = negative_cache_test_state("transient").await;

    for (status, label) in [(500u16, "five-hundred"), (429u16, "four-two-nine")] {
        let md5 = format!("{:032x}", 1000 + u32::from(status));
        let path1 = format!("/m1/md5/{md5}");
        let path2 = format!("/m2/md5/{md5}");
        mock.set(&path1, status, "oops");
        mock.set(&path2, status, "oops");
        let urls = vec![
            format!("{}{}", mock.base_url, path1),
            format!("{}{}", mock.base_url, path2),
        ];

        assert!(
            matches!(
                fetch_mirror_metadata_from_urls(&state, &urls).await,
                MirrorOutcome::TransientError
            ),
            "{status} must classify as TransientError"
        );
        assert!(
            fetch_and_store_beatmap_by_md5_inner(&state, &md5, &urls, false)
                .await
                .is_none()
        );
        let key = md5_negative_key(&md5);
        assert_eq!(
            state.negative_cache_get(&key),
            Some(NegativeCacheKind::TransientError),
            "status {status} ({label}) must cache as transient"
        );
        let entry = state.beatmap_negative_cache.get(&key).unwrap();
        let remaining = entry.expires_at.duration_since(Instant::now());
        assert!(
            remaining <= Duration::from_secs(31),
            "transient TTL must be ~30s, got {remaining:?} for status {status}"
        );
    }

    // Contrast: a definitive all-404 result gets the medium (15m) TTL.
    let md5 = "cccccccccccccccccccccccccccccccc";
    let path1 = format!("/m1/md5/{md5}");
    let path2 = format!("/m2/md5/{md5}");
    mock.set(&path1, 410, "");
    mock.set(&path2, 404, "");
    let urls = vec![
        format!("{}{}", mock.base_url, path1),
        format!("{}{}", mock.base_url, path2),
    ];
    assert!(
        fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
            .await
            .is_none()
    );
    let key = md5_negative_key(md5);
    let entry = state.beatmap_negative_cache.get(&key).unwrap();
    let remaining = entry.expires_at.duration_since(Instant::now());
    assert!(
        remaining > Duration::from_secs(600),
        "NotFound TTL must be ~900s, got {remaining:?}"
    );
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn negative_cache_expiry_then_200_evicts_entries() {
    let mock = spawn_mock_mirror().await;
    let (state, base_dir) = negative_cache_test_state("expiry200").await;
    let md5 = "36f70c48e16e2b13c3c93609eafdaff9";
    let path1 = format!("/m1/md5/{md5}");
    let path2 = format!("/m2/md5/{md5}");
    mock.set(&path1, 404, "");
    mock.set(&path2, 410, "");
    let urls = vec![
        format!("{}{}", mock.base_url, path1),
        format!("{}{}", mock.base_url, path2),
    ];

    assert!(
        fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
            .await
            .is_none()
    );
    assert_eq!(
        state.negative_cache_get(&md5_negative_key(md5)),
        Some(NegativeCacheKind::NotFound)
    );
    // Also seed an id: entry so the success path must evict both keys.
    state.negative_cache_put(id_negative_key(75), NegativeCacheKind::NotFound);

    // Force TTL expiry, then have the first mirror recover with a 200.
    {
        let mut entry = state
            .beatmap_negative_cache
            .get_mut(&md5_negative_key(md5))
            .unwrap();
        entry.expires_at = Instant::now() - Duration::from_secs(1);
    }
    precreate_osu_file(&state, 75);
    mock.set(&path1, 200, &sample_mirror_body(md5));

    let got = fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
        .await
        .expect("expired negative entry must allow a fresh fetch");
    assert_eq!(got.0.id, 75);
    assert!(got.1.is_some(), "precreated .osu file must be reused");
    assert_eq!(mock.count(&path1), 2);
    assert_eq!(mock.count(&path2), 1);
    assert_eq!(state.negative_cache_get(&md5_negative_key(md5)), None);
    assert_eq!(state.negative_cache_get(&id_negative_key(75)), None);
    assert!(state.db.get_beatmap_by_md5(md5).await.unwrap().is_some());
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn negative_cache_bypass_forces_refetch_and_evicts() {
    let mock = spawn_mock_mirror().await;
    let (state, base_dir) = negative_cache_test_state("bypass").await;
    let md5 = "dddddddddddddddddddddddddddddddd";
    let path1 = format!("/m1/md5/{md5}");
    let path2 = format!("/m2/md5/{md5}");
    mock.set(&path1, 404, "");
    mock.set(&path2, 404, "");
    let urls = vec![
        format!("{}{}", mock.base_url, path1),
        format!("{}{}", mock.base_url, path2),
    ];

    assert!(
        fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
            .await
            .is_none()
    );
    precreate_osu_file(&state, 75);
    mock.set(&path1, 200, &sample_mirror_body(md5));

    // Without bypass the cached NotFound still applies.
    assert!(
        fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
            .await
            .is_none()
    );
    assert_eq!(mock.count(&path1), 1);
    assert_eq!(mock.count(&path2), 1);

    // Manual refresh (bypass) re-queries, succeeds, and evicts.
    let got = fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, true)
        .await
        .expect("bypass must force a fresh mirror fetch");
    assert_eq!(got.0.id, 75);
    assert_eq!(mock.count(&path1), 2);
    assert_eq!(mock.count(&path2), 1);
    assert_eq!(state.negative_cache_get(&md5_negative_key(md5)), None);
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn negative_cache_capacity_bound_and_expiry_prune() {
    let (state, base_dir) = negative_cache_test_state("capacity").await;
    let expired_at = Instant::now() - Duration::from_secs(1);
    for i in 0..10 {
        state.beatmap_negative_cache.insert(
            format!("md5:expired-{i}"),
            NegativeCacheEntry {
                kind: NegativeCacheKind::NotFound,
                expires_at: expired_at,
            },
        );
    }
    state.negative_cache_put("md5:fresh".to_string(), NegativeCacheKind::NotFound);
    assert_eq!(
        state.beatmap_negative_cache.len(),
        1,
        "inserting must prune expired entries"
    );

    for i in 0..(NEGATIVE_CACHE_CAPACITY + 32) {
        state.negative_cache_put(format!("md5:key-{i}"), NegativeCacheKind::NotFound);
    }
    assert!(
        state.beatmap_negative_cache.len() <= NEGATIVE_CACHE_CAPACITY,
        "cache must never exceed capacity, len={}",
        state.beatmap_negative_cache.len()
    );
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn osu_file_negative_cache_blocks_repeat_and_bypass_evicts() {
    let mock = spawn_mock_mirror().await;
    let (state, base_dir) = negative_cache_test_state("osufile").await;
    let path1 = "/m1/osu/999";
    let path2 = "/m2/osu/999";
    mock.set(path1, 404, "");
    mock.set(path2, 410, "");
    let urls = vec![
        format!("{}{}", mock.base_url, path1),
        format!("{}{}", mock.base_url, path2),
    ];

    assert!(
        fetch_and_cache_osu_file_from_urls(&state, 999, &urls, false, None)
            .await
            .is_none()
    );
    assert_eq!(mock.count(path1), 1);
    assert_eq!(
        state.negative_cache_get(&osu_negative_key(999)),
        Some(NegativeCacheKind::NotFound)
    );
    assert!(
        fetch_and_cache_osu_file_from_urls(&state, 999, &urls, false, None)
            .await
            .is_none()
    );
    assert_eq!(mock.count(path1), 1);
    assert_eq!(mock.count(path2), 1);

    mock.set(path1, 200, "osu file format v14\n");
    let got = fetch_and_cache_osu_file_from_urls(&state, 999, &urls, true, None)
        .await
        .expect("bypass must retry the .osu download");
    assert!(got.exists());
    assert_eq!(
        std::fs::read_to_string(&got).unwrap(),
        "osu file format v14\n"
    );
    assert_eq!(state.negative_cache_get(&osu_negative_key(999)), None);
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn beatmapset_negative_cache_blocks_repeat_and_evicts_on_200() {
    let mock = spawn_mock_mirror().await;
    let (state, base_dir) = negative_cache_test_state("beatmapset").await;
    let path1 = "/m1/s/555";
    let path2 = "/m2/s/555";
    mock.set(path1, 404, "");
    mock.set(path2, 404, "");
    let bases = [
        format!("{}/m1/s", mock.base_url),
        format!("{}/m2/s", mock.base_url),
    ];
    let base_refs = bases.clone();

    assert!(
        fetch_beatmapset_for_direct_from_bases(&state, Some(555), None, None, &base_refs)
            .await
            .is_none()
    );
    assert_eq!(mock.count(path1), 1);
    assert_eq!(
        state.negative_cache_get(&set_negative_key(555)),
        Some(NegativeCacheKind::NotFound)
    );
    assert!(
        fetch_beatmapset_for_direct_from_bases(&state, Some(555), None, None, &base_refs)
            .await
            .is_none()
    );
    assert_eq!(mock.count(path1), 1);
    assert_eq!(mock.count(path2), 1);

    {
        let mut entry = state
            .beatmap_negative_cache
            .get_mut(&set_negative_key(555))
            .unwrap();
        entry.expires_at = Instant::now() - Duration::from_secs(1);
    }
    mock.set(
            path1,
            200,
            r#"{"id":555,"title":"Some Set","artist":"Some Artist","creator":"Mapper","ranked":1,"status":"ranked","beatmaps":[]}"#,
        );
    let set = fetch_beatmapset_for_direct_from_bases(&state, Some(555), None, None, &base_refs)
        .await
        .expect("expired set entry must allow a fresh fetch");
    assert_eq!(set.id, 555);
    assert_eq!(state.negative_cache_get(&set_negative_key(555)), None);
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn osu_md5_fallback_and_stale_cache_refetch() {
    let mock = spawn_mock_mirror().await;
    let (state, base_dir) = negative_cache_test_state("md5cache").await;
    mock.set("/m1/osu/999", 200, "wrong content");
    mock.set("/m2/osu/999", 200, "osu file format v14\n");
    let urls = vec![
        format!("{}/m1/osu/999", mock.base_url),
        format!("{}/m2/osu/999", mock.base_url),
    ];
    let got = fetch_and_cache_osu_file_from_urls(
        &state,
        999,
        &urls,
        false,
        Some("36f70c48e16e2b13c3c93609eafdaff9"),
    )
    .await
    .expect("fallback");
    assert_eq!(
        std::fs::read_to_string(&got).unwrap(),
        "osu file format v14\n"
    );
    assert!(!std::fs::read_dir(got.parent().unwrap()).unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains(".tmp.")));
    std::fs::write(&got, b"stale").unwrap();
    let got2 = fetch_and_cache_osu_file_from_urls(
        &state,
        999,
        &urls,
        false,
        Some("36f70c48e16e2b13c3c93609eafdaff9"),
    )
    .await
    .expect("refetch stale");
    assert_eq!(
        std::fs::read_to_string(&got2).unwrap(),
        "osu file format v14\n"
    );
    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn bulk_sync_rejects_intervening_status_change_before_publishing_files() {
    let (state, dir) = negative_cache_test_state("sync_conflict").await;
    let md5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let body = sample_mirror_body(md5);
    let record = build_beatmap_record(md5, serde_json::from_str(&body).unwrap());
    state.db.upsert_beatmap(&record).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mirrors = [format!("http://{}", listener.local_addr().unwrap())];
    let mirror = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 1024];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        // This write must finish while the mirror response is still outstanding.
        state.db.update_beatmap_status(md5, 5).await.unwrap();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(reply.as_bytes()).await.unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(sync_from_mirrors(&state, 1, None, &mirrors), mirror)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(osu_aio_core::CoreError::Validation(msg)) if msg == "conflict"));
    assert_eq!(
        state
            .db
            .get_beatmap_by_md5(md5)
            .await
            .unwrap()
            .unwrap()
            .status,
        5
    );
    assert!(state.db.list_audit_logs(10).await.unwrap().is_empty());
    assert!(!cached_osu_path(&state.config.data_dir, record.id).exists());
    let _ = std::fs::remove_dir_all(dir);
}
