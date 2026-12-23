//! Check each distinct score at most once per response, without caching stale flags.
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use tokio::sync::Semaphore;

pub(crate) const MAX_REPLAY_BYTES: u64 = 10 * 1024 * 1024;
static READERS: Semaphore = Semaphore::const_new(2);

fn matches(path: &Path, expected: Option<&str>) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    if !meta.is_file() || meta.len() > MAX_REPLAY_BYTES {
        return false;
    }
    let Some(expected) = expected else {
        return true; // Legacy rows have no digest.
    };
    File::open(path)
        .and_then(|file| osu_aio_core::auth::sha256_reader(file.take(MAX_REPLAY_BYTES + 1)))
        .is_ok_and(|actual| actual == expected)
}

pub(crate) async fn check<'a>(
    data_dir: &str,
    scores: impl IntoIterator<Item = (i64, Option<&'a str>)>,
) -> HashSet<i64> {
    let hashes: HashMap<_, _> = scores
        .into_iter()
        .map(|(id, hash)| (id, hash.map(str::to_owned)))
        .collect();
    if hashes.is_empty() {
        return HashSet::new();
    }
    let root = PathBuf::from(data_dir).join("replays");
    let permit = READERS
        .acquire()
        .await
        .expect("static semaphore never closed");
    tokio::task::spawn_blocking(move || {
        // Keep the permit until disk work finishes even if the caller disconnects.
        let _permit = permit;
        hashes
            .into_iter()
            .filter_map(|(id, hash)| {
                matches(&root.join(format!("{id}.osr")), hash.as_deref()).then_some(id)
            })
            .collect()
    })
    .await
    .unwrap_or_else(|err| {
        tracing::warn!(%err, "replay availability worker failed");
        HashSet::new()
    })
}
