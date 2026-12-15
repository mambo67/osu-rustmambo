use std::path::PathBuf;

use osu_aio_core::BeatmapRecord;
use serde::Deserialize;
use tracing::{debug, info, warn};

use crate::state::AppState;

#[derive(Debug, Deserialize)]
struct MirrorBeatmapSet {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    ranked: Option<i64>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MirrorBeatmapResponse {
    id: i64,
    #[serde(alias = "set_id", default)]
    beatmapset_id: i64,
    #[serde(default)]
    checksum: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    mode_int: i64,
    #[serde(default)]
    ranked: Option<i64>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    difficulty_rating: f64,
    #[serde(default)]
    bpm: f64,
    #[serde(default)]
    max_combo: i64,
    #[serde(alias = "beatmapset", default)]
    set: Option<MirrorBeatmapSet>,
}

const MAX_MIRROR_JSON_BYTES: usize = 2 * 1024 * 1024; // 2 MiB
const MAX_OSU_FILE_BYTES: usize = 5 * 1024 * 1024; // 5 MiB

async fn read_bounded_bytes(mut resp: reqwest::Response, max_bytes: usize) -> Option<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            warn!(len, max_bytes, "mirror response exceeded max byte limit");
            return None;
        }
    }

    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        if buf.len() + chunk.len() > max_bytes {
            warn!(max_bytes, "mirror stream exceeded max byte limit");
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    Some(buf)
}

async fn fetch_json_bounded<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
    url: &str,
) -> Option<T> {
    let bytes = read_bounded_bytes(resp, MAX_MIRROR_JSON_BYTES).await?;
    match serde_json::from_slice::<T>(&bytes) {
        Ok(val) => Some(val),
        Err(e) => {
            warn!(%url, "failed to parse mirror json: {e}");
            None
        }
    }
}

/// Child difficulty returned inside a `catboy.best` beatmapset object.
#[derive(Debug, Clone, Deserialize)]
pub struct DirectChildBeatmap {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub mode_int: i64,
    #[serde(default)]
    pub difficulty_rating: f64,
    #[serde(default)]
    pub cs: f64,
    #[serde(default)]
    pub accuracy: f64,
    #[serde(default)]
    pub ar: f64,
    #[serde(default)]
    pub drain: f64,
}

/// Beatmapset summary returned by `catboy.best` search/set endpoints for osu!direct.
#[derive(Debug, Clone, Deserialize)]
pub struct DirectBeatmapSet {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub creator: String,
    #[serde(default)]
    pub ranked: Option<i64>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub last_updated: String,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub beatmaps: Vec<DirectChildBeatmap>,
}

/// Converts osu! API v2 / Bancho mirror status (`ranked` int or `status` string)
/// into osu!stable client status integer (`0`=Pending/WIP/Graveyard, `2`=Ranked,
/// `3`=Approved, `4`=Qualified, `5`=Loved).
pub fn mirror_status_to_osu_stable(ranked: Option<i64>, status: Option<&str>) -> i64 {
    if let Some(s) = status {
        match s.to_ascii_lowercase().as_str() {
            "ranked" => return 2,
            "approved" => return 3,
            "qualified" => return 4,
            "loved" => return 5,
            "pending" | "wip" | "graveyard" => return 0,
            _ => {}
        }
    }

    match ranked.unwrap_or(0) {
        1 => 2,
        2 => 3,
        3 => 4,
        4 => 5,
        _ => 0,
    }
}

/// Returns the local filesystem path where a beatmap `.osu` file is cached.
pub fn cached_osu_path(data_dir: &str, beatmap_id: i64) -> PathBuf {
    PathBuf::from(data_dir)
        .join("beatmaps")
        .join(format!("{beatmap_id}.osu"))
}

/// Ensures beatmap metadata (in SQLite) and `.osu` file (on disk) are cached locally by MD5.
pub async fn ensure_beatmap(
    state: &AppState,
    md5: &str,
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    if md5.is_empty() {
        return None;
    }

    let existing = state.db.get_beatmap_by_md5(md5).await.ok().flatten();
    if let Some(bm) = existing {
        if bm.id > 0 && bm.title != "Unknown Title" {
            let path = cached_osu_path(&state.config.data_dir, bm.id);
            if path.exists() {
                return Some((bm, Some(path)));
            }
            let downloaded = fetch_and_cache_osu_file(state, bm.id).await;
            return Some((bm, downloaded));
        }
    }

    fetch_and_store_beatmap_by_md5(state, md5).await
}

/// Ensures beatmap metadata and `.osu` file are cached locally by numeric beatmap ID.
pub async fn ensure_beatmap_by_id(
    state: &AppState,
    beatmap_id: i64,
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    if beatmap_id <= 0 {
        return None;
    }

    if let Some(bm) = state.db.get_beatmap_by_id(beatmap_id).await.ok().flatten() {
        if bm.title != "Unknown Title" {
            let path = cached_osu_path(&state.config.data_dir, bm.id);
            if path.exists() {
                return Some((bm, Some(path)));
            }
            let downloaded = fetch_and_cache_osu_file(state, bm.id).await;
            return Some((bm, downloaded));
        }
    }

    let urls = [
        format!("https://catboy.best/api/v2/b/{beatmap_id}"),
        format!("https://osu.direct/api/v2/b/{beatmap_id}"),
    ];
    let meta = fetch_mirror_metadata_from_urls(state, &urls).await?;
    let md5 = if meta.checksum.is_empty() {
        format!("id:{beatmap_id}")
    } else {
        meta.checksum.clone()
    };
    let record = build_beatmap_record(&md5, meta);
    if let Err(e) = state.db.upsert_beatmap(&record).await {
        warn!(beatmap_id, "failed to store beatmap metadata: {e}");
    }
    let osu_path = fetch_and_cache_osu_file(state, record.id).await;
    Some((record, osu_path))
}

/// Fetches fresh beatmap metadata by MD5 from Bancho mirrors and updates SQLite.
pub async fn fetch_and_store_beatmap_by_md5(
    state: &AppState,
    md5: &str,
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    let urls = [
        format!("https://catboy.best/api/v2/md5/{md5}"),
        format!("https://osu.direct/api/v2/md5/{md5}"),
    ];
    let meta = fetch_mirror_metadata_from_urls(state, &urls).await?;
    let record = build_beatmap_record(md5, meta);

    if let Err(e) = state.db.upsert_beatmap(&record).await {
        warn!(md5, "failed to store beatmap metadata: {e}");
    } else {
        info!(
            beatmap_id = record.id,
            status = record.status,
            title = %format!("{} - {} [{}]", record.artist, record.title, record.version),
            "Synced beatmap from Bancho mirror"
        );
    }

    let osu_path = fetch_and_cache_osu_file(state, record.id).await;
    Some((record, osu_path))
}

/// Searches beatmapsets from Bancho mirrors for osu!direct (`/web/osu-search.php`).
pub async fn search_beatmapsets(
    state: &AppState,
    query: &str,
    ranked_status: i64,
    mode: i64,
    page: i64,
) -> Result<Vec<DirectBeatmapSet>, String> {
    let mut params: Vec<(&str, String)> = vec![
        ("limit", "100".to_string()),
        ("offset", (page.max(0) * 100).to_string()),
    ];

    let trimmed = query.trim();
    if !trimmed.is_empty()
        && !matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "newest" | "top rated" | "most played"
        )
    {
        params.push(("query", trimmed.to_string()));
    }

    // osu!direct ranked filter: 0/7=Ranked, 2=Pending, 3=Qualified, 4=All, 5=Pending, 6=Graveyard, 8=Loved
    match ranked_status {
        0 | 7 => params.push(("status", "1".to_string())),
        2 | 5 => params.push(("status", "0".to_string())),
        3 => params.push(("status", "3".to_string())),
        6 => params.push(("status", "-2".to_string())),
        8 => params.push(("status", "4".to_string())),
        _ => {}
    }

    if (0..=3).contains(&mode) {
        params.push(("mode", mode.to_string()));
    }

    for base in [
        "https://catboy.best/api/v2/search",
        "https://osu.direct/api/v2/search",
    ] {
        let Ok(resp) = state.http.get(base).query(&params).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        if let Some(sets) = fetch_json_bounded::<Vec<DirectBeatmapSet>>(resp, base).await {
            return Ok(sets);
        }
    }

    Err("mirror search unavailable".to_string())
}

/// Fetches a single beatmapset by `set_id`, `beatmap_id`, or `md5` for `/web/osu-search-set.php`.
pub async fn fetch_beatmapset_for_direct(
    state: &AppState,
    set_id: Option<i64>,
    beatmap_id: Option<i64>,
    md5: Option<&str>,
) -> Option<DirectBeatmapSet> {
    if let Some(sid) = set_id.filter(|&id| id > 0) {
        for base in [
            "https://catboy.best/api/v2/s",
            "https://osu.direct/api/v2/s",
        ] {
            let url = format!("{base}/{sid}");
            if let Ok(resp) = state.http.get(&url).send().await {
                if resp.status().is_success() {
                    if let Some(set) = fetch_json_bounded::<DirectBeatmapSet>(resp, &url).await {
                        return Some(set);
                    }
                }
            }
        }
    }

    let resolved_set_id = if let Some(bid) = beatmap_id.filter(|&id| id > 0) {
        ensure_beatmap_by_id(state, bid)
            .await
            .map(|(b, _)| b.set_id)
    } else if let Some(hash) = md5.map(str::trim).filter(|s| !s.is_empty()) {
        ensure_beatmap(state, hash).await.map(|(b, _)| b.set_id)
    } else {
        None
    };

    if let Some(sid) = resolved_set_id.filter(|&id| id > 0) {
        for base in [
            "https://catboy.best/api/v2/s",
            "https://osu.direct/api/v2/s",
        ] {
            let url = format!("{base}/{sid}");
            if let Ok(resp) = state.http.get(&url).send().await {
                if resp.status().is_success() {
                    if let Some(set) = fetch_json_bounded::<DirectBeatmapSet>(resp, &url).await {
                        return Some(set);
                    }
                }
            }
        }
    }

    None
}

async fn fetch_mirror_metadata_from_urls(
    state: &AppState,
    urls: &[String],
) -> Option<MirrorBeatmapResponse> {
    for url in urls {
        let resp = match state.http.get(url).send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                debug!(%url, status = %r.status(), "beatmap not found on mirror");
                continue;
            }
            Err(e) => {
                warn!(%url, "mirror lookup failed: {e}");
                continue;
            }
        };

        if let Some(meta) = fetch_json_bounded::<MirrorBeatmapResponse>(resp, url).await {
            return Some(meta);
        }
    }

    None
}

fn build_beatmap_record(md5: &str, meta: MirrorBeatmapResponse) -> BeatmapRecord {
    let set_ref = meta.set.as_ref();
    let set_id = if meta.beatmapset_id > 0 {
        meta.beatmapset_id
    } else {
        set_ref.map(|s| s.id).unwrap_or(0)
    };

    let title = pick_non_empty(
        &meta.title,
        set_ref.map(|s| s.title.as_str()),
        "Unknown Title",
    );
    let artist = pick_non_empty(
        &meta.artist,
        set_ref.map(|s| s.artist.as_str()),
        "Unknown Artist",
    );
    let creator = pick_non_empty(&meta.creator, set_ref.map(|s| s.creator.as_str()), "");
    let version = if meta.version.is_empty() {
        "Normal".to_string()
    } else {
        meta.version
    };

    let ranked = meta.ranked.or_else(|| set_ref.and_then(|s| s.ranked));
    let status_str = meta
        .status
        .as_deref()
        .or_else(|| set_ref.and_then(|s| s.status.as_deref()));
    let osu_status = mirror_status_to_osu_stable(ranked, status_str);

    BeatmapRecord {
        id: meta.id,
        set_id,
        md5: md5.to_string(),
        title,
        artist,
        version,
        creator,
        mode: meta.mode_int,
        status: osu_status,
        stars: meta.difficulty_rating,
        bpm: meta.bpm,
        max_combo: meta.max_combo,
    }
}

fn pick_non_empty(primary: &str, secondary: Option<&str>, fallback: &str) -> String {
    if !primary.trim().is_empty() {
        return primary.to_string();
    }
    if let Some(sec) = secondary {
        if !sec.trim().is_empty() {
            return sec.to_string();
        }
    }
    fallback.to_string()
}

async fn fetch_and_cache_osu_file(state: &AppState, beatmap_id: i64) -> Option<PathBuf> {
    if beatmap_id <= 0 {
        return None;
    }

    let path = cached_osu_path(&state.config.data_dir, beatmap_id);
    if path.exists() {
        return Some(path);
    }

    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }

    let urls = [
        format!("https://catboy.best/osu/{beatmap_id}"),
        format!("https://osu.ppy.sh/osu/{beatmap_id}"),
    ];

    for url in urls {
        let Ok(resp) = state.http.get(&url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Some(bytes) = read_bounded_bytes(resp, MAX_OSU_FILE_BYTES).await else {
            continue;
        };
        if tokio::fs::write(&path, &bytes).await.is_ok() {
            return Some(path);
        }
    }

    None
}

#[cfg(test)]
mod tests {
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
}
