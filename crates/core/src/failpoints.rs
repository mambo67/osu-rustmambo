//! Compile-time-gated deterministic crash/failpoint hooks for sandbox process-crash tests.
//! This module is ONLY compiled when `RUSTFLAGS="--cfg osu_test_failpoints"` is set and is
//! completely absent from normal release builds.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct FailpointConfig {
    target_point: String,
    target_occurrence: usize,
    ack_path: Option<String>,
    release_path: Option<String>,
}

static CONFIG: OnceLock<Option<FailpointConfig>> = OnceLock::new();
static COUNTERS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();

fn config() -> Option<&'static FailpointConfig> {
    CONFIG
        .get_or_init(|| {
            let raw = std::env::var("OSU_TEST_FAILPOINT").ok()?;
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (target_point, target_occurrence) = match trimmed.split_once(':') {
                Some((name, occ)) => (
                    name.trim().to_string(),
                    occ.trim().parse::<usize>().ok().filter(|&n| n >= 1)?,
                ),
                None => (trimmed.to_string(), 1),
            };
            let ack_path = std::env::var("OSU_TEST_FAILPOINT_ACK_PATH")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let release_path = std::env::var("OSU_TEST_FAILPOINT_RELEASE_PATH")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            Some(FailpointConfig {
                target_point,
                target_occurrence,
                ack_path,
                release_path,
            })
        })
        .as_ref()
}

/// Returns `true` when the named failpoint is configured for this process.
pub fn is_armed(point: &str) -> bool {
    config().is_some_and(|c| c.target_point == point)
}

/// Signals arrival at `point` on the configured occurrence and waits for release or timeout
/// so the owning test harness can verify PID/exe/cwd and deliver `SIGKILL`.
pub fn hit(point: &str) {
    let Some(cfg) = config() else {
        return;
    };
    if cfg.target_point != point {
        return;
    }
    let occ = {
        let mut map = COUNTERS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(point.to_string()).or_insert(0);
        *entry += 1;
        *entry
    };
    if occ != cfg.target_occurrence {
        return;
    }
    if let Some(ack_path) = &cfg.ack_path {
        if let Ok(mut f) = OpenOptions::new().write(true).open(ack_path) {
            let pid = std::process::id();
            let _ = writeln!(f, "HIT point={point} occ={occ} pid={pid}");
            let _ = f.flush();
        }
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(rel) = &cfg.release_path {
            if Path::new(rel).exists() {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
