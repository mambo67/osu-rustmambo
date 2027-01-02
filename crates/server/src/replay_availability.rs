//! Replay availability checks, safe atomic staging/publication, journal management,
//! and startup crash recovery.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use osu_aio_core::{Database, ServerConfig};
use tokio::sync::Semaphore;
use tracing::{info, warn};

pub(crate) const MAX_REPLAY_BYTES: u64 = 10 * 1024 * 1024;
const MAX_JOURNAL_BYTES: u64 = 1024;
const STALE_TMP_MAX_AGE: Duration = Duration::from_secs(5 * 60);
const ORPHAN_STAGED_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
static READERS: Semaphore = Semaphore::const_new(2);

pub enum ReplayPublishOutcome {
    Created,
    AlreadyMatching,
    Conflict,
    IoError(std::io::Error),
}

pub enum PendingJournalOutcome {
    Written,
    ExistingValidPreserved,
    UnsafeTarget,
    IoError(std::io::Error),
}

pub enum JournalCleanupOutcome {
    Removed,
    NotPresent,
    SkippedUnsafeOrUnverified,
    IoError(std::io::Error),
}

pub struct ReplayFinalizeResult {
    pub publish: ReplayPublishOutcome,
    pub journal_write: Option<PendingJournalOutcome>,
    pub journal_cleanup: Option<JournalCleanupOutcome>,
    pub staged_cleanup_error: Option<std::io::Error>,
    pub kept_owned_staged: bool,
}

#[derive(Debug, Default)]
pub struct ReplayRecoveryReport {
    pub recovered: usize,
    pub already_finalized: usize,
    pub deferred: usize,
    pub conflicts: usize,
    pub failed: usize,
    pub cleanup_failed: usize,
    pub unsafe_skipped: usize,
    pub scan_failed: usize,
    pub scan_incomplete: bool,
    pub pending_remaining: Option<usize>,
}

/// Distinguishes missing files from unsafe targets, oversized files, and real I/O errors
/// (e.g. `PermissionDenied`) so recovery never confuses unreadable evidence with NotFound.
pub enum RegularFileError {
    NotFound,
    UnsafeTarget,
    TooLarge,
    Io(std::io::Error),
}

/// Errors produced when safely opening, bounding, and verifying a replay payload for serving.
#[derive(Debug)]
pub enum ReplayReadError {
    NotFound,
    UnsafeTarget,
    TooLarge,
    HashMismatch,
    Io(std::io::Error),
}

fn open_regular_file_raw(path: &Path) -> Result<File, RegularFileError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86")))]
        const FLAGS: i32 = 0o400000 | 0o4000; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        const FLAGS: i32 = 0o100000 | 0o4000; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(target_os = "macos")]
        const FLAGS: i32 = 0x0100 | 0x0004; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(not(any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64")
            ),
            target_os = "macos"
        )))]
        const FLAGS: i32 = 0;
        if FLAGS != 0 {
            opts.custom_flags(FLAGS);
        }
    }
    opts.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            RegularFileError::NotFound
        } else if cfg!(target_os = "linux") && e.raw_os_error() == Some(40)
            || cfg!(target_os = "macos") && e.raw_os_error() == Some(62)
        {
            // ELOOP: refused to follow symlink with O_NOFOLLOW
            RegularFileError::UnsafeTarget
        } else {
            RegularFileError::Io(e)
        }
    })
}

fn file_dev_ino(meta: &std::fs::Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        (0, 0)
    }
}

/// Validates that a journal entry names a plain relative `.staged` filename
/// inside `.staging` (no slashes, backslashes, NUL bytes, or `..`).
pub fn is_safe_staged_filename(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains("..")
        || !name.ends_with(".staged")
    {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

/// Returns `true` only when `path` exists as a real (non-symlink) directory.
pub fn is_real_dir(path: &Path) -> bool {
    path.symlink_metadata()
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false)
}

/// Ensures `path` is a real (non-symlink) directory, creating it only if missing.
pub fn ensure_safe_dir(path: &Path) -> std::io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "unsafe replay directory target",
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            match std::fs::create_dir(path) {
                Ok(()) => Ok(()),
                Err(ce) if ce.kind() == std::io::ErrorKind::AlreadyExists => {
                    let meta = path.symlink_metadata()?;
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "unsafe replay directory target",
                        ))
                    } else {
                        Ok(())
                    }
                }
                Err(ce) => Err(ce),
            }
        }
        Err(e) => Err(e),
    }
}

/// Best-effort durability sync of a directory so link/rename/unlink operations
/// survive a crash. Failures are logged but never fatal (some platforms/filesystems
/// do not support directory fsync).
#[cfg(unix)]
fn sync_dir_best_effort(dir: &Path) {
    if let Err(err) = File::open(dir).and_then(|d| d.sync_all()) {
        warn!(dir = ?dir, error = %err, "replay directory fsync failed (best-effort)");
    }
}

/// Opens a regular (non-symlink) file within `max_bytes`, returning `(file, (dev, ino))`
/// while preserving `NotFound` vs `UnsafeTarget` vs `TooLarge` vs `Io` errors.
pub fn open_regular_file_checked(
    path: &Path,
    max_bytes: u64,
) -> Result<(File, (u64, u64)), RegularFileError> {
    let lmeta = path.symlink_metadata().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            RegularFileError::NotFound
        } else {
            RegularFileError::Io(e)
        }
    })?;
    if lmeta.file_type().is_symlink() || !lmeta.is_file() {
        return Err(RegularFileError::UnsafeTarget);
    }
    if lmeta.len() > max_bytes {
        return Err(RegularFileError::TooLarge);
    }
    let file = open_regular_file_raw(path)?;
    let fmeta = file.metadata().map_err(RegularFileError::Io)?;
    if !fmeta.is_file() {
        return Err(RegularFileError::UnsafeTarget);
    }
    if fmeta.len() > max_bytes {
        return Err(RegularFileError::TooLarge);
    }
    let lid = file_dev_ino(&lmeta);
    let fid = file_dev_ino(&fmeta);
    if lid != fid {
        return Err(RegularFileError::UnsafeTarget);
    }
    Ok((file, fid))
}

/// Opens a regular (non-symlink) file within `max_bytes`, verifying `lstat` matches
/// `fstat` `(dev, ino)` on Unix so a swapped symlink cannot be followed between check and open.
pub fn open_regular_file_no_symlink(path: &Path, max_bytes: u64) -> Option<File> {
    open_regular_file_checked(path, max_bytes)
        .ok()
        .map(|(f, _)| f)
}

type BoundedRead = (String, (u64, u64), Vec<u8>);

fn read_regular_file_bounded_checked(
    path: &Path,
    max_bytes: u64,
) -> Result<BoundedRead, RegularFileError> {
    let (file, fid) = open_regular_file_checked(path, max_bytes)?;
    let mut buf = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(RegularFileError::Io)?;
    if buf.len() as u64 > max_bytes {
        return Err(RegularFileError::TooLarge);
    }
    let text = String::from_utf8(buf.clone()).map_err(|_| RegularFileError::UnsafeTarget)?;
    Ok((text, fid, buf))
}

/// Computes SHA-256 and `(dev, ino)` of a regular (non-symlink) file within `MAX_REPLAY_BYTES`.
pub fn sha256_regular_file_checked(path: &Path) -> Result<(String, (u64, u64)), RegularFileError> {
    let (file, fid) = open_regular_file_checked(path, MAX_REPLAY_BYTES)?;
    let digest = osu_aio_core::auth::sha256_reader(file.take(MAX_REPLAY_BYTES + 1))
        .map_err(RegularFileError::Io)?;
    Ok((digest, fid))
}

/// Computes SHA-256 of a regular (non-symlink) file within `MAX_REPLAY_BYTES`.
pub fn sha256_regular_file(path: &Path) -> Option<String> {
    sha256_regular_file_checked(path).ok().map(|(h, _)| h)
}

/// RAII owner of this request's unique `.staged` replay payload.
/// Constructed **inside** the blocking staging worker immediately upon `hard_link` so
/// there is zero unowned `PathBuf` window even if the caller drops or aborts the
/// `JoinHandle` before polling it. Cleans up ONLY when dropped before commit was
/// attempted (or before finalization handles the file). Once DB commit is attempted
/// or confirmed, `Drop` preserves the staged file for startup recovery.
#[derive(Debug)]
pub struct OwnedStagedFile {
    path: Option<PathBuf>,
    preserve_on_drop: bool,
    commit_attempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    _probe: Option<std::sync::Arc<()>>,
}

impl OwnedStagedFile {
    pub fn new(
        path: PathBuf,
        commit_attempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self::new_internal(path, commit_attempted, true)
    }

    fn new_internal(
        path: PathBuf,
        commit_attempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
        track_probe: bool,
    ) -> Self {
        #[cfg(test)]
        let _probe = if track_probe {
            let p = std::sync::Arc::new(());
            test_hooks::on_owned_guard_created(std::sync::Arc::downgrade(&p));
            Some(p)
        } else {
            None
        };
        let _ = track_probe;
        Self {
            path: Some(path),
            preserve_on_drop: false,
            commit_attempted,
            #[cfg(test)]
            _probe,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn preserve(&mut self) {
        self.preserve_on_drop = true;
    }

    /// Marks the staged file as already handled (published or preserved by journal)
    /// so `Drop` releases memory ownership without unlinking anything.
    pub fn disarm_handled(&mut self) {
        self.path = None;
    }
}

impl Drop for OwnedStagedFile {
    fn drop(&mut self) {
        #[cfg(test)]
        let tracked = self._probe.is_some();
        #[cfg(test)]
        if tracked {
            test_hooks::on_owned_guard_dropped();
        }
        if let Some(path) = self.path.take() {
            if self.preserve_on_drop
                || self
                    .commit_attempted
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                #[cfg(test)]
                if tracked {
                    test_hooks::DROPPED_PRESERVED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            } else {
                let _ = std::fs::remove_file(path);
                #[cfg(test)]
                if tracked {
                    test_hooks::DROPPED_CLEANED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
        }
    }
}

/// RAII guard for a request-owned `.tmp` file created with `create_new(true)`.
struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Stages replay bytes atomically inside `replays_dir/.staging` without following
/// symlinks on either directory or temp file creation (`create_new`).
pub fn stage_replay_payload(
    replays_dir: &Path,
    replay_hash: Option<&str>,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    let dummy_commit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let name = match replay_hash {
        Some(h) => format!("{h}.{}.staged", uuid::Uuid::new_v4()),
        None => format!("{}.staged", uuid::Uuid::new_v4()),
    };
    let tmp_name = format!("{name}.{}.tmp", uuid::Uuid::new_v4());
    let mut owned =
        stage_replay_payload_owned_at(replays_dir, &name, &tmp_name, bytes, dummy_commit, false)?;
    let p = owned
        .path()
        .expect("owned staged path present")
        .to_path_buf();
    owned.disarm_handled();
    Ok(p)
}

/// Stages replay bytes and immediately binds ownership into [`OwnedStagedFile`] inside
/// the blocking worker so dropping/aborting the `JoinHandle` at ANY point (mid-write,
/// post-link, pre-return, post-return pre-poll, or panic) cleanly deletes `.staged`
/// unless `commit_attempted` is already set.
pub fn stage_replay_payload_owned(
    replays_dir: &Path,
    replay_hash: Option<&str>,
    bytes: &[u8],
    commit_attempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::io::Result<OwnedStagedFile> {
    let name = match replay_hash {
        Some(h) => format!("{h}.{}.staged", uuid::Uuid::new_v4()),
        None => format!("{}.staged", uuid::Uuid::new_v4()),
    };
    let tmp_name = format!("{name}.{}.tmp", uuid::Uuid::new_v4());
    stage_replay_payload_owned_at(replays_dir, &name, &tmp_name, bytes, commit_attempted, true)
}

fn stage_replay_payload_owned_at(
    replays_dir: &Path,
    staged_name: &str,
    tmp_name: &str,
    bytes: &[u8],
    commit_attempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    track_probe: bool,
) -> std::io::Result<OwnedStagedFile> {
    ensure_safe_dir(replays_dir)?;
    let staging_dir = replays_dir.join(".staging");
    ensure_safe_dir(&staging_dir)?;

    let staged = staging_dir.join(staged_name);
    let tmp = staging_dir.join(tmp_name);

    let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let mut tmp_guard = TempFileGuard::new(tmp.clone());
    #[cfg(osu_test_failpoints)]
    {
        if osu_aio_core::failpoints::is_armed("during_stage_tmp_write") && !bytes.is_empty() {
            let mid = (bytes.len() / 2).max(1);
            f.write_all(&bytes[..mid])?;
            f.flush()?;
            osu_aio_core::failpoints::hit("during_stage_tmp_write");
            f.write_all(&bytes[mid..])?;
        } else {
            f.write_all(bytes)?;
        }
    }
    #[cfg(not(osu_test_failpoints))]
    {
        f.write_all(bytes)?;
    }
    f.flush()?;
    f.sync_all()?;
    #[cfg(test)]
    test_hooks::hit_during_stage_tmp_write();
    drop(f);
    std::fs::hard_link(&tmp, &staged)?;
    #[cfg(unix)]
    sync_dir_best_effort(&staging_dir);
    // Bind RAII ownership IMMEDIATELY upon hard_link so even a panic, abort,
    // or dropped JoinHandle before return removes `.staged` cleanly.
    let owned = OwnedStagedFile::new_internal(staged, commit_attempted, track_probe);
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    sync_dir_best_effort(&staging_dir);
    tmp_guard.disarm();
    #[cfg(test)]
    test_hooks::hit_after_abandoned_check_before_worker_return();
    #[cfg(test)]
    test_hooks::maybe_panic_in_stage_worker();
    #[cfg(osu_test_failpoints)]
    osu_aio_core::failpoints::hit("after_staged_created_before_worker_return");
    Ok(owned)
}

/// Atomic no-replace publication via `hard_link`. Never follows symlinks and
/// never overwrites an existing destination with conflicting contents.
pub fn publish_replay_no_overwrite(
    replays_dir: &Path,
    score_id: i64,
    staged: &Path,
    expected_hash: &str,
) -> ReplayPublishOutcome {
    if score_id <= 0 {
        return ReplayPublishOutcome::Conflict;
    }
    if let Err(err) = ensure_safe_dir(replays_dir) {
        if err.kind() == std::io::ErrorKind::InvalidInput {
            return ReplayPublishOutcome::Conflict;
        }
        return ReplayPublishOutcome::IoError(err);
    }
    #[cfg(test)]
    test_hooks::hit_before_staged_hash();
    let (staged_hash, staged_id) = match sha256_regular_file_checked(staged) {
        Ok(v) => v,
        Err(RegularFileError::Io(e)) => return ReplayPublishOutcome::IoError(e),
        Err(
            RegularFileError::NotFound
            | RegularFileError::UnsafeTarget
            | RegularFileError::TooLarge,
        ) => {
            return ReplayPublishOutcome::Conflict;
        }
    };
    if staged_hash != expected_hash {
        return ReplayPublishOutcome::Conflict;
    }
    #[cfg(test)]
    test_hooks::hit_after_staged_hash_before_publish();
    match staged.symlink_metadata() {
        Ok(m) if !m.file_type().is_symlink() && m.is_file() && file_dev_ino(&m) == staged_id => {}
        Ok(_) => return ReplayPublishOutcome::Conflict,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return ReplayPublishOutcome::Conflict;
        }
        Err(e) => return ReplayPublishOutcome::IoError(e),
    }
    let dest = replays_dir.join(format!("{score_id}.osr"));
    if dest
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink() || !m.is_file())
        .unwrap_or(false)
    {
        return ReplayPublishOutcome::Conflict;
    }
    match std::fs::hard_link(staged, &dest) {
        Ok(()) => {
            #[cfg(unix)]
            sync_dir_best_effort(replays_dir);
            match sha256_regular_file_checked(&dest) {
                Ok((actual, _)) if actual == expected_hash => ReplayPublishOutcome::Created,
                Ok((_, dest_id)) => {
                    // Post-link content mutated (e.g. external in-place overwrite): unlink ONLY
                    // the inode we just linked so no corrupt `{score_id}.osr` remains published.
                    if dest_id == staged_id {
                        let _ = std::fs::remove_file(&dest);
                        #[cfg(unix)]
                        sync_dir_best_effort(replays_dir);
                    }
                    ReplayPublishOutcome::Conflict
                }
                Err(_) => {
                    if dest
                        .symlink_metadata()
                        .map(|m| {
                            !m.file_type().is_symlink()
                                && m.is_file()
                                && file_dev_ino(&m) == staged_id
                        })
                        .unwrap_or(false)
                    {
                        let _ = std::fs::remove_file(&dest);
                        #[cfg(unix)]
                        sync_dir_best_effort(replays_dir);
                    }
                    ReplayPublishOutcome::Conflict
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            match sha256_regular_file_checked(&dest) {
                Ok((actual, _)) if actual == expected_hash => ReplayPublishOutcome::AlreadyMatching,
                Err(RegularFileError::Io(io)) => ReplayPublishOutcome::IoError(io),
                _ => ReplayPublishOutcome::Conflict,
            }
        }
        Err(e) => ReplayPublishOutcome::IoError(e),
    }
}

/// Returns `true` if `{score_id}.pending` is a real (non-symlink) regular file inside
/// a real `.staging` directory referencing an existing regular `.staged` file whose
/// SHA-256 matches `expected_hash`.
pub fn has_valid_pending_evidence(staging_dir: &Path, score_id: i64, expected_hash: &str) -> bool {
    if score_id <= 0 || !is_real_dir(staging_dir) {
        return false;
    }
    let journal = staging_dir.join(format!("{score_id}.pending"));
    let Ok((raw, _, _)) = read_regular_file_bounded_checked(&journal, MAX_JOURNAL_BYTES) else {
        return false;
    };
    let name = raw.trim();
    if !is_safe_staged_filename(name) {
        return false;
    }
    sha256_regular_file(&staging_dir.join(name)).as_deref() == Some(expected_hash)
}

fn write_temp_journal(
    staging_dir: &Path,
    score_id: i64,
    staged_name: &str,
) -> std::io::Result<PathBuf> {
    let tmp = staging_dir.join(format!("{score_id}.pending.{}.tmp", uuid::Uuid::new_v4()));
    write_temp_journal_at(&tmp, staged_name)?;
    Ok(tmp)
}

fn write_temp_journal_at(tmp: &Path, staged_name: &str) -> std::io::Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(tmp)?;
    let raw = staged_name.as_bytes();
    let write_res = (|| -> std::io::Result<()> {
        #[cfg(osu_test_failpoints)]
        {
            if osu_aio_core::failpoints::is_armed("during_journal_tmp_write") && !raw.is_empty() {
                let mid = (raw.len() / 2).max(1);
                f.write_all(&raw[..mid])?;
                f.flush()?;
                osu_aio_core::failpoints::hit("during_journal_tmp_write");
                f.write_all(&raw[mid..])?;
            } else {
                f.write_all(raw)?;
            }
        }
        #[cfg(not(osu_test_failpoints))]
        {
            f.write_all(raw)?;
        }
        f.flush()?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        drop(f);
        let _ = std::fs::remove_file(tmp);
        return Err(err);
    }
    Ok(())
}

/// Atomically records `{score_id}.pending` -> `staged_name` without following symlinks,
/// without overwriting valid existing evidence, and without touching unsafe targets
/// (symlinks, directories, or non-regular files).
/// Note: In-process races are serialized by the per-score lock (`AppState::acquire_replay_score_lock`).
/// For external filesystem mutations, POSIX `rename` lacks atomic compare-and-replace, so we
/// conservatively verify BOTH `(dev, ino)` AND exact raw bytes immediately before replacement and
/// abort without overwriting if anything changed (leaving owned staged evidence intact).
pub fn write_pending_journal_atomic(
    replays_dir: &Path,
    score_id: i64,
    staged_path: &Path,
    expected_hash: &str,
) -> PendingJournalOutcome {
    if score_id <= 0 || !is_real_dir(replays_dir) {
        return PendingJournalOutcome::UnsafeTarget;
    }
    let staging_dir = replays_dir.join(".staging");
    if !is_real_dir(&staging_dir) {
        return PendingJournalOutcome::UnsafeTarget;
    }
    if staged_path.parent() != Some(staging_dir.as_path()) {
        return PendingJournalOutcome::UnsafeTarget;
    }
    let Some(staged_name) = staged_path.file_name().and_then(|n| n.to_str()) else {
        return PendingJournalOutcome::UnsafeTarget;
    };
    if !is_safe_staged_filename(staged_name) {
        return PendingJournalOutcome::UnsafeTarget;
    }
    match sha256_regular_file_checked(staged_path) {
        Ok((h, _)) if h == expected_hash => {}
        Err(RegularFileError::Io(e)) => return PendingJournalOutcome::IoError(e),
        _ => return PendingJournalOutcome::UnsafeTarget,
    }

    let journal = staging_dir.join(format!("{score_id}.pending"));
    match read_regular_file_bounded_checked(&journal, MAX_JOURNAL_BYTES) {
        Ok((raw, old_id, old_bytes)) => {
            let name = raw.trim();
            if is_safe_staged_filename(name) {
                match sha256_regular_file_checked(&staging_dir.join(name)) {
                    Ok((h, _)) if h == expected_hash => {
                        return PendingJournalOutcome::ExistingValidPreserved;
                    }
                    Err(RegularFileError::Io(e)) => return PendingJournalOutcome::IoError(e),
                    _ => {}
                }
            }
            // Invalid/stale regular journal file: prepare temp file, then re-verify BOTH
            // inode identity AND exact bytes before atomic rename.
            let tmp = match write_temp_journal(&staging_dir, score_id, staged_name) {
                Ok(p) => p,
                Err(e) => return PendingJournalOutcome::IoError(e),
            };
            #[cfg(test)]
            test_hooks::hit_before_journal_replace();
            match read_regular_file_bounded_checked(&journal, MAX_JOURNAL_BYTES) {
                Ok((cur_raw, cur_id, cur_bytes)) => {
                    let cur_name = cur_raw.trim();
                    if is_safe_staged_filename(cur_name) {
                        match sha256_regular_file_checked(&staging_dir.join(cur_name)) {
                            Ok((h, _)) if h == expected_hash => {
                                let _ = std::fs::remove_file(&tmp);
                                return PendingJournalOutcome::ExistingValidPreserved;
                            }
                            Err(RegularFileError::Io(e)) => {
                                let _ = std::fs::remove_file(&tmp);
                                return PendingJournalOutcome::IoError(e);
                            }
                            _ => {}
                        }
                    }
                    if cur_id != old_id || cur_bytes != old_bytes {
                        let _ = std::fs::remove_file(&tmp);
                        return PendingJournalOutcome::UnsafeTarget;
                    }
                }
                Err(RegularFileError::Io(e)) => {
                    let _ = std::fs::remove_file(&tmp);
                    return PendingJournalOutcome::IoError(e);
                }
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    return PendingJournalOutcome::UnsafeTarget;
                }
            }
            match std::fs::rename(&tmp, &journal) {
                Ok(()) => {
                    #[cfg(unix)]
                    sync_dir_best_effort(&staging_dir);
                    PendingJournalOutcome::Written
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    PendingJournalOutcome::IoError(e)
                }
            }
        }
        Err(RegularFileError::NotFound) => {
            let tmp = match write_temp_journal(&staging_dir, score_id, staged_name) {
                Ok(p) => p,
                Err(err) => return PendingJournalOutcome::IoError(err),
            };
            match std::fs::hard_link(&tmp, &journal) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&tmp);
                    #[cfg(unix)]
                    sync_dir_best_effort(&staging_dir);
                    PendingJournalOutcome::Written
                }
                Err(le) if le.kind() == std::io::ErrorKind::AlreadyExists => {
                    let _ = std::fs::remove_file(&tmp);
                    match journal.symlink_metadata() {
                        Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
                            PendingJournalOutcome::UnsafeTarget
                        }
                        Ok(_)
                            if has_valid_pending_evidence(
                                &staging_dir,
                                score_id,
                                expected_hash,
                            ) =>
                        {
                            PendingJournalOutcome::ExistingValidPreserved
                        }
                        Ok(_) => PendingJournalOutcome::IoError(le),
                        Err(me) => PendingJournalOutcome::IoError(me),
                    }
                }
                Err(le) => {
                    let _ = std::fs::remove_file(&tmp);
                    PendingJournalOutcome::IoError(le)
                }
            }
        }
        Err(RegularFileError::UnsafeTarget | RegularFileError::TooLarge) => {
            PendingJournalOutcome::UnsafeTarget
        }
        Err(RegularFileError::Io(e)) => PendingJournalOutcome::IoError(e),
    }
}

/// Unified journal validation outcome used by both runtime cleanup and startup recovery.
enum JournalCleanupValidation {
    Ready {
        journal: PathBuf,
        old_id: (u64, u64),
        old_bytes: Vec<u8>,
        staged_path: PathBuf,
    },
    NotPresent,
    DestNotVerified,
    UnsafeTarget {
        staged_path: Option<PathBuf>,
    },
    ReferencedStagedMismatch {
        staged_path: PathBuf,
    },
    IoError {
        err: std::io::Error,
        staged_path: Option<PathBuf>,
    },
}

fn validate_finalized_journal_for_cleanup(
    replays_dir: &Path,
    score_id: i64,
    expected_hash: &str,
) -> JournalCleanupValidation {
    if score_id <= 0 || !is_real_dir(replays_dir) {
        return JournalCleanupValidation::UnsafeTarget { staged_path: None };
    }
    let dest = replays_dir.join(format!("{score_id}.osr"));
    match sha256_regular_file_checked(&dest) {
        Ok((h, _)) if h == expected_hash => {}
        Err(RegularFileError::Io(err)) => {
            return JournalCleanupValidation::IoError {
                err,
                staged_path: None,
            };
        }
        _ => return JournalCleanupValidation::DestNotVerified,
    }
    let staging_dir = replays_dir.join(".staging");
    if !is_real_dir(&staging_dir) {
        return JournalCleanupValidation::UnsafeTarget { staged_path: None };
    }
    let journal = staging_dir.join(format!("{score_id}.pending"));
    let (raw, old_id, old_bytes) =
        match read_regular_file_bounded_checked(&journal, MAX_JOURNAL_BYTES) {
            Ok(v) => v,
            Err(RegularFileError::NotFound) => return JournalCleanupValidation::NotPresent,
            Err(RegularFileError::UnsafeTarget | RegularFileError::TooLarge) => {
                return JournalCleanupValidation::UnsafeTarget { staged_path: None };
            }
            Err(RegularFileError::Io(err)) => {
                return JournalCleanupValidation::IoError {
                    err,
                    staged_path: None,
                };
            }
        };
    let name = raw.trim();
    if !is_safe_staged_filename(name) {
        return JournalCleanupValidation::UnsafeTarget { staged_path: None };
    }
    let staged_path = staging_dir.join(name);
    match sha256_regular_file_checked(&staged_path) {
        Ok((h, _)) if h == expected_hash => JournalCleanupValidation::Ready {
            journal,
            old_id,
            old_bytes,
            staged_path,
        },
        Err(RegularFileError::NotFound) => JournalCleanupValidation::Ready {
            journal,
            old_id,
            old_bytes,
            staged_path,
        },
        Ok(_) => JournalCleanupValidation::ReferencedStagedMismatch { staged_path },
        Err(RegularFileError::UnsafeTarget | RegularFileError::TooLarge) => {
            JournalCleanupValidation::UnsafeTarget {
                staged_path: Some(staged_path),
            }
        }
        Err(RegularFileError::Io(err)) => JournalCleanupValidation::IoError {
            err,
            staged_path: Some(staged_path),
        },
    }
}

fn cleanup_validated_journal(
    replays_dir: &Path,
    score_id: i64,
    expected_hash: &str,
    is_startup: bool,
) -> JournalCleanupOutcome {
    let (journal, old_id, old_bytes, staged_path) =
        match validate_finalized_journal_for_cleanup(replays_dir, score_id, expected_hash) {
            JournalCleanupValidation::Ready {
                journal,
                old_id,
                old_bytes,
                staged_path,
            } => (journal, old_id, old_bytes, staged_path),
            JournalCleanupValidation::NotPresent => return JournalCleanupOutcome::NotPresent,
            JournalCleanupValidation::DestNotVerified
            | JournalCleanupValidation::UnsafeTarget { .. }
            | JournalCleanupValidation::ReferencedStagedMismatch { .. } => {
                return JournalCleanupOutcome::SkippedUnsafeOrUnverified;
            }
            JournalCleanupValidation::IoError { err, .. } => {
                return JournalCleanupOutcome::IoError(err);
            }
        };
    #[cfg(test)]
    test_hooks::hit_before_journal_cleanup();
    #[cfg(osu_test_failpoints)]
    {
        if is_startup {
            osu_aio_core::failpoints::hit("during_startup_recovery_before_journal_cleanup");
        } else {
            osu_aio_core::failpoints::hit("after_replay_verify_before_journal_cleanup");
        }
    }
    let _ = is_startup;
    // Re-verify ALL THREE invariants immediately before unlink:
    // 1) journal inode + exact bytes unchanged,
    // 2) referenced .staged file (if still present) still matches expected_hash,
    // 3) destination replay still matches expected_hash.
    match read_regular_file_bounded_checked(&journal, MAX_JOURNAL_BYTES) {
        Ok((_, cur_id, cur_bytes)) if cur_id == old_id && cur_bytes == old_bytes => {}
        Err(RegularFileError::NotFound) => return JournalCleanupOutcome::NotPresent,
        Err(RegularFileError::Io(e)) => return JournalCleanupOutcome::IoError(e),
        _ => return JournalCleanupOutcome::SkippedUnsafeOrUnverified,
    }
    match sha256_regular_file_checked(&staged_path) {
        Ok((h, _)) if h == expected_hash => {}
        Err(RegularFileError::NotFound) => {}
        Err(RegularFileError::Io(e)) => return JournalCleanupOutcome::IoError(e),
        _ => return JournalCleanupOutcome::SkippedUnsafeOrUnverified,
    }
    let dest = replays_dir.join(format!("{score_id}.osr"));
    match sha256_regular_file_checked(&dest) {
        Ok((h, _)) if h == expected_hash => {}
        Err(RegularFileError::Io(e)) => return JournalCleanupOutcome::IoError(e),
        _ => return JournalCleanupOutcome::SkippedUnsafeOrUnverified,
    }
    match std::fs::remove_file(&journal) {
        Ok(()) => {
            #[cfg(unix)]
            if let Some(staging_dir) = journal.parent() {
                sync_dir_best_effort(staging_dir);
            }
            JournalCleanupOutcome::Removed
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => JournalCleanupOutcome::NotPresent,
        Err(e) => JournalCleanupOutcome::IoError(e),
    }
}

/// Removes `{score_id}.pending` ONLY when `{score_id}.osr` is verified against `expected_hash`,
/// the journal is a real (non-symlink) regular file whose referenced `.staged` file (if still
/// present) matches `expected_hash`, and neither `(dev, ino)`, journal bytes, referenced staged
/// hash, nor destination hash changed before unlink. Never removes the referenced `.staged` file itself.
pub fn cleanup_pending_journal_if_finalized(
    replays_dir: &Path,
    score_id: i64,
    expected_hash: &str,
) -> JournalCleanupOutcome {
    cleanup_validated_journal(replays_dir, score_id, expected_hash, false)
}

/// Unified per-score publish + journal + owned-staged cleanup. Call while holding the
/// per-score lock (`AppState::acquire_replay_score_lock`).
pub fn finalize_replay_for_score_locked(
    replays_dir: &Path,
    score_id: i64,
    owned_staged: &Path,
    expected_hash: &str,
) -> ReplayFinalizeResult {
    let publish = publish_replay_no_overwrite(replays_dir, score_id, owned_staged, expected_hash);
    match &publish {
        ReplayPublishOutcome::Created | ReplayPublishOutcome::AlreadyMatching => {
            #[cfg(osu_test_failpoints)]
            osu_aio_core::failpoints::hit("after_publish_before_staged_cleanup");
            let staged_cleanup_error = std::fs::remove_file(owned_staged).err();
            let journal_cleanup = Some(cleanup_pending_journal_if_finalized(
                replays_dir,
                score_id,
                expected_hash,
            ));
            ReplayFinalizeResult {
                publish,
                journal_write: None,
                journal_cleanup,
                staged_cleanup_error,
                kept_owned_staged: false,
            }
        }
        ReplayPublishOutcome::Conflict | ReplayPublishOutcome::IoError(_) => {
            let jw =
                write_pending_journal_atomic(replays_dir, score_id, owned_staged, expected_hash);
            #[cfg(osu_test_failpoints)]
            {
                osu_aio_core::failpoints::hit("after_journal_publish_before_cleanup");
                if matches!(&publish, ReplayPublishOutcome::Conflict) {
                    osu_aio_core::failpoints::hit("during_conflict_after_journal_write");
                }
            }
            let (kept_owned_staged, staged_cleanup_error) = match &jw {
                PendingJournalOutcome::ExistingValidPreserved => {
                    (false, std::fs::remove_file(owned_staged).err())
                }
                PendingJournalOutcome::Written
                | PendingJournalOutcome::UnsafeTarget
                | PendingJournalOutcome::IoError(_) => (true, None),
            };
            ReplayFinalizeResult {
                publish,
                journal_write: Some(jw),
                journal_cleanup: None,
                staged_cleanup_error,
                kept_owned_staged,
            }
        }
    }
}

fn scan_staging_entries<I: Iterator<Item = std::io::Result<PathBuf>>>(
    entries: I,
    report: &mut ReplayRecoveryReport,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in entries {
        match entry {
            Ok(path) => paths.push(path),
            Err(err) => {
                warn!(error = %err, "replay recovery failed reading .staging directory entry");
                report.scan_failed += 1;
                report.scan_incomplete = true;
            }
        }
    }
    paths
}

fn count_pending_entries<I: Iterator<Item = std::io::Result<PathBuf>>>(
    entries: I,
) -> (Option<usize>, usize) {
    let mut count = 0usize;
    let mut errors = 0usize;
    for entry in entries {
        match entry {
            Ok(path) => {
                if path.extension().is_some_and(|ext| ext == "pending") {
                    count += 1;
                }
            }
            Err(err) => {
                warn!(error = %err, "replay recovery pending count scan entry error");
                errors += 1;
            }
        }
    }
    if errors > 0 {
        (None, errors)
    } else {
        (Some(count), 0)
    }
}

fn log_recovery_summary(report: &ReplayRecoveryReport) {
    let has_issues = report.scan_failed
        + report.failed
        + report.conflicts
        + report.cleanup_failed
        + report.unsafe_skipped
        > 0
        || report.scan_incomplete;
    if has_issues {
        warn!(
            recovered = report.recovered,
            already_finalized = report.already_finalized,
            deferred = report.deferred,
            conflicts = report.conflicts,
            failed = report.failed,
            cleanup_failed = report.cleanup_failed,
            unsafe_skipped = report.unsafe_skipped,
            scan_failed = report.scan_failed,
            scan_incomplete = report.scan_incomplete,
            pending_remaining = ?report.pending_remaining,
            "replay recovery completed with warnings or errors"
        );
    } else if report.recovered + report.already_finalized + report.deferred > 0 {
        info!(
            recovered = report.recovered,
            already_finalized = report.already_finalized,
            deferred = report.deferred,
            pending_remaining = ?report.pending_remaining,
            "replay recovery summary"
        );
    }
}

fn is_owned_staging_tmp_filename(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let mut comps = Path::new(name).components();
    let single_normal =
        matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none();
    single_normal
        && name.ends_with(".tmp")
        && (name.contains(".staged.") || name.contains(".pending."))
}

fn is_mtime_older_than(meta: &std::fs::Metadata, max_age: Duration) -> bool {
    meta.modified()
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age >= max_age)
}

fn cleanup_stale_tmp_entries_in(
    paths: &[PathBuf],
    max_age: Duration,
    report: &mut ReplayRecoveryReport,
) -> usize {
    let mut removed = 0usize;
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_owned_staging_tmp_filename(name) {
            continue;
        }
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                warn!(entry = %name, error = %err, "replay recovery stale tmp metadata failed");
                report.cleanup_failed += 1;
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        if !is_mtime_older_than(&meta, max_age) {
            continue;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {
                info!(entry = %name, "replay recovery removed stale tmp file");
                removed += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                warn!(entry = %name, error = %err, "replay recovery stale tmp cleanup failed");
                report.cleanup_failed += 1;
            }
        }
    }
    removed
}

fn cleanup_orphan_staged_files(
    candidates: &[PathBuf],
    preserved: &BTreeSet<PathBuf>,
    max_age: Duration,
    report: &mut ReplayRecoveryReport,
) -> usize {
    let mut removed = 0usize;
    for f in candidates {
        if preserved.contains(f) {
            continue;
        }
        let meta = match f.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                warn!(entry = ?f.file_name(), error = %err, "replay recovery orphan staged metadata failed");
                report.cleanup_failed += 1;
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        if !is_mtime_older_than(&meta, max_age) {
            continue;
        }
        match std::fs::remove_file(f) {
            Ok(()) => {
                info!(entry = ?f.file_name(), "replay recovery removed orphan staged file");
                removed += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                warn!(entry = ?f.file_name(), error = %err, "replay recovery orphan staged cleanup failed");
                report.cleanup_failed += 1;
            }
        }
    }
    removed
}

/// Safe startup replay recovery (two-phase, order-independent, symlink-safe):
/// discovers regular journal/staged files inside a verified non-symlink `.staging`
/// directory, publishes only to eligible passed (`status > 0`) DB scores via atomic
/// `hard_link`, verifies SHA-256, removes only proven-complete regular files, and
/// explicitly distinguishes `NotFound` from `PermissionDenied`/I/O scan errors.
pub async fn recover_pending_replays(config: &ServerConfig, db: &Database) -> ReplayRecoveryReport {
    let mut report = ReplayRecoveryReport {
        pending_remaining: Some(0),
        ..Default::default()
    };
    let replays = PathBuf::from(&config.data_dir).join("replays");
    match replays.symlink_metadata() {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                warn!("replay recovery skipped: replays directory is unsafe or not a regular directory");
                report.unsafe_skipped += 1;
                report.scan_incomplete = true;
                report.pending_remaining = None;
                log_recovery_summary(&report);
                return report;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return report,
        Err(err) => {
            warn!(error = %err, "replay recovery failed inspecting replays directory");
            report.scan_failed += 1;
            report.scan_incomplete = true;
            report.pending_remaining = None;
            log_recovery_summary(&report);
            return report;
        }
    }
    let staging = replays.join(".staging");
    match staging.symlink_metadata() {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                warn!("replay recovery skipped: .staging directory is unsafe or not a regular directory");
                report.unsafe_skipped += 1;
                report.scan_incomplete = true;
                report.pending_remaining = None;
                log_recovery_summary(&report);
                return report;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return report,
        Err(err) => {
            warn!(error = %err, "replay recovery failed inspecting .staging directory");
            report.scan_failed += 1;
            report.scan_incomplete = true;
            report.pending_remaining = None;
            log_recovery_summary(&report);
            return report;
        }
    }
    let raw_entries = match std::fs::read_dir(&staging) {
        Ok(rd) => rd,
        Err(err) => {
            warn!(error = %err, "replay recovery failed opening .staging directory");
            report.scan_failed += 1;
            report.scan_incomplete = true;
            report.pending_remaining = None;
            log_recovery_summary(&report);
            return report;
        }
    };
    let paths = scan_staging_entries(raw_entries.map(|res| res.map(|e| e.path())), &mut report);

    let mut journals: Vec<(i64, PathBuf, String)> = Vec::new();
    let mut staged_files: Vec<PathBuf> = Vec::new();
    let mut tmp_files: Vec<PathBuf> = Vec::new();
    for path in paths {
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                warn!(entry = ?path.file_name(), error = %err, "replay recovery failed inspecting .staging entry");
                report.scan_failed += 1;
                report.scan_incomplete = true;
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("pending") | Some("staged")
            ) {
                warn!(
                    entry = ?path.file_name(),
                    "replay recovery skipped unsafe non-regular entry in .staging"
                );
                report.unsafe_skipped += 1;
            }
            continue;
        }
        match path.extension().and_then(|e| e.to_str()) {
            Some("pending") => {
                let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.parse::<i64>().ok())
                    .filter(|&id| id > 0)
                else {
                    report.unsafe_skipped += 1;
                    continue;
                };
                let (content, _, _) = match read_regular_file_bounded_checked(
                    &path,
                    MAX_JOURNAL_BYTES,
                ) {
                    Ok(v) => v,
                    Err(RegularFileError::NotFound) => continue,
                    Err(RegularFileError::Io(err)) => {
                        warn!(score_id = id, error = %err, "replay recovery failed reading pending journal");
                        report.failed += 1;
                        continue;
                    }
                    Err(RegularFileError::UnsafeTarget | RegularFileError::TooLarge) => {
                        warn!(
                            score_id = id,
                            "replay recovery skipped unsafe or oversized pending journal"
                        );
                        report.unsafe_skipped += 1;
                        continue;
                    }
                };
                let name = content.trim().to_string();
                if !is_safe_staged_filename(&name) {
                    warn!(
                        score_id = id,
                        "replay recovery ignored invalid journal target"
                    );
                    report.unsafe_skipped += 1;
                    continue;
                }
                journals.push((id, path, name));
            }
            Some("staged") => staged_files.push(path),
            Some("tmp") => tmp_files.push(path),
            _ => {}
        }
    }

    // Group payloads by verified content hash.
    let mut payloads: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for path in &staged_files {
        let hash = match sha256_regular_file_checked(path) {
            Ok((h, _)) => h,
            Err(RegularFileError::NotFound) => continue,
            Err(RegularFileError::Io(err)) => {
                warn!(entry = ?path.file_name(), error = %err, "replay recovery failed reading staged payload");
                report.failed += 1;
                continue;
            }
            Err(RegularFileError::UnsafeTarget | RegularFileError::TooLarge) => {
                warn!(entry = ?path.file_name(), "replay recovery skipped unsafe or oversized staged payload");
                report.unsafe_skipped += 1;
                continue;
            }
        };
        payloads.entry(hash).or_default().push(path.clone());
    }

    let mut done_hashes: BTreeSet<String> = BTreeSet::new();
    let mut journal_done: Vec<(i64, String, PathBuf)> = Vec::new();
    let mut preserved_staged_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut orphan_staged_candidates: Vec<PathBuf> = Vec::new();

    // Phase 1+2: for each payload, resolve ALL eligible passed scores (status > 0), then link.
    for (hash, files) in &payloads {
        let ids = match db.score_ids_by_replay_hash(hash).await {
            Ok(ids) => ids,
            Err(err) => {
                warn!(error = %err, "replay recovery DB error");
                report.failed += 1;
                continue;
            }
        };
        if ids.is_empty() {
            report.deferred += 1;
            orphan_staged_candidates.extend(files.iter().cloned());
            continue;
        }
        let mut complete = true;
        #[cfg(osu_test_failpoints)]
        let mut first_shared_done = false;
        for id in &ids {
            let mut last_io_error = None;
            let mut resolved = false;
            for file in files {
                match publish_replay_no_overwrite(&replays, *id, file, hash) {
                    ReplayPublishOutcome::Created => {
                        report.recovered += 1;
                        #[cfg(osu_test_failpoints)]
                        if ids.len() >= 2 && !first_shared_done {
                            first_shared_done = true;
                            osu_aio_core::failpoints::hit(
                                "during_shared_recovery_after_first_publish",
                            );
                        }
                        resolved = true;
                        break;
                    }
                    ReplayPublishOutcome::AlreadyMatching => {
                        report.already_finalized += 1;
                        #[cfg(osu_test_failpoints)]
                        if ids.len() >= 2 && !first_shared_done {
                            first_shared_done = true;
                            osu_aio_core::failpoints::hit(
                                "during_shared_recovery_after_first_publish",
                            );
                        }
                        resolved = true;
                        break;
                    }
                    ReplayPublishOutcome::Conflict => {
                        report.conflicts += 1;
                        complete = false;
                        resolved = true;
                        break;
                    }
                    ReplayPublishOutcome::IoError(err) => {
                        last_io_error = Some(err);
                    }
                }
            }
            if !resolved {
                if let Some(err) = last_io_error {
                    warn!(score_id = *id, error = %err, "replay recovery publish io error");
                }
                report.failed += 1;
                complete = false;
            }
        }
        if complete {
            done_hashes.insert(hash.clone());
        }
    }

    // Journals: validate with the exact same policy as runtime cleanup BEFORE deleting ANY
    // `.staged` file so mismatched/unsafe/unreadable/deferred journal evidence is preserved.
    for (id, _jpath, name) in &journals {
        let dest = replays.join(format!("{id}.osr"));
        let ref_staged = staging.join(name);
        let db_row = match db.score_status_and_replay_hash(*id).await {
            Ok(v) => v,
            Err(err) => {
                warn!(score_id = *id, error = %err, "replay recovery journal DB lookup failed");
                report.failed += 1;
                preserved_staged_paths.insert(ref_staged);
                continue;
            }
        };
        let Some((status, Some(expected))) = db_row else {
            report.deferred += 1;
            preserved_staged_paths.insert(ref_staged);
            continue;
        };
        if status <= 0 {
            warn!(
                score_id = *id,
                status, "replay recovery deferred journal for non-passed score"
            );
            report.deferred += 1;
            preserved_staged_paths.insert(ref_staged);
            continue;
        }
        match sha256_regular_file_checked(&dest) {
            Ok((actual, _)) if actual == expected => {
                match validate_finalized_journal_for_cleanup(&replays, *id, &expected) {
                    JournalCleanupValidation::Ready { staged_path, .. } => {
                        journal_done.push((*id, expected, staged_path));
                    }
                    JournalCleanupValidation::NotPresent => {}
                    JournalCleanupValidation::DestNotVerified => {
                        report.conflicts += 1;
                        preserved_staged_paths.insert(ref_staged);
                    }
                    JournalCleanupValidation::ReferencedStagedMismatch { staged_path } => {
                        warn!(
                            score_id = *id,
                            staged = ?staged_path.file_name(),
                            "replay recovery preserved journal with mismatched staged payload hash"
                        );
                        report.conflicts += 1;
                        preserved_staged_paths.insert(staged_path);
                    }
                    JournalCleanupValidation::UnsafeTarget { staged_path } => {
                        warn!(
                            score_id = *id,
                            "replay recovery preserved journal with unsafe target or staged reference"
                        );
                        report.unsafe_skipped += 1;
                        if let Some(p) = staged_path {
                            preserved_staged_paths.insert(p);
                        }
                    }
                    JournalCleanupValidation::IoError { err, staged_path } => {
                        warn!(
                            score_id = *id,
                            error = %err,
                            "replay recovery failed validating journal staged reference"
                        );
                        report.failed += 1;
                        if let Some(p) = staged_path {
                            preserved_staged_paths.insert(p);
                        }
                    }
                }
            }
            Ok(_) | Err(RegularFileError::UnsafeTarget | RegularFileError::TooLarge) => {
                report.conflicts += 1;
                preserved_staged_paths.insert(ref_staged);
            }
            Err(RegularFileError::Io(err)) => {
                warn!(score_id = *id, error = %err, "replay recovery failed reading destination replay");
                report.failed += 1;
                preserved_staged_paths.insert(ref_staged);
            }
            Err(RegularFileError::NotFound) => {
                preserved_staged_paths.insert(ref_staged.clone());
                match ref_staged.symlink_metadata() {
                    Ok(_) => report.deferred += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => report.deferred += 1,
                    Err(err) => {
                        warn!(score_id = *id, error = %err, "replay recovery failed inspecting referenced staged file");
                        report.failed += 1;
                    }
                }
            }
        }
    }

    // Phase 3: clean validated journals FIRST (unified policy), then clean `.staged` files
    // that are NOT preserved by any journal.
    for (id, expected, staged_path) in &journal_done {
        match cleanup_validated_journal(&replays, *id, expected, true) {
            JournalCleanupOutcome::Removed | JournalCleanupOutcome::NotPresent => {}
            JournalCleanupOutcome::SkippedUnsafeOrUnverified => {
                warn!(
                    score_id = *id,
                    "replay recovery journal cleanup skipped because target changed or became unsafe"
                );
                report.unsafe_skipped += 1;
                preserved_staged_paths.insert(staged_path.clone());
            }
            JournalCleanupOutcome::IoError(err) => {
                warn!(score_id = *id, error = %err, "replay recovery journal cleanup failed");
                report.cleanup_failed += 1;
                preserved_staged_paths.insert(staged_path.clone());
            }
        }
    }
    for hash in &done_hashes {
        if let Some(files) = payloads.get(hash) {
            for f in files {
                if preserved_staged_paths.contains(f) {
                    continue;
                }
                let is_reg = match f.symlink_metadata() {
                    Ok(m) => !m.file_type().is_symlink() && m.is_file(),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => {
                        warn!(error = %err, "replay recovery staged cleanup metadata failed");
                        report.cleanup_failed += 1;
                        continue;
                    }
                };
                if !is_reg {
                    report.unsafe_skipped += 1;
                    continue;
                }
                if let Err(err) = std::fs::remove_file(f) {
                    warn!(error = %err, "replay recovery staged cleanup failed");
                    report.cleanup_failed += 1;
                }
            }
        }
    }

    cleanup_orphan_staged_files(
        &orphan_staged_candidates,
        &preserved_staged_paths,
        ORPHAN_STAGED_MAX_AGE,
        &mut report,
    );
    cleanup_stale_tmp_entries_in(&tmp_files, STALE_TMP_MAX_AGE, &mut report);

    match std::fs::read_dir(&staging) {
        Ok(rd) => {
            let (cnt, errs) = count_pending_entries(rd.map(|res| res.map(|e| e.path())));
            if errs > 0 {
                report.scan_failed += errs;
                report.scan_incomplete = true;
                report.pending_remaining = None;
            } else if report.scan_incomplete {
                report.pending_remaining = None;
            } else {
                report.pending_remaining = cnt;
            }
        }
        Err(err) => {
            warn!(error = %err, "replay recovery failed counting remaining pending journals");
            report.scan_failed += 1;
            report.scan_incomplete = true;
            report.pending_remaining = None;
        }
    }

    log_recovery_summary(&report);
    report
}

/// Safely opens, bounds, verifies `(dev, ino)` + post-read size/identity, and checks
/// optional SHA-256 of a replay file for HTTP download / viewer / osu!stable endpoints.
pub fn read_verified_replay_bytes_sync(
    data_dir: &str,
    score_id: i64,
    expected_hash: Option<&str>,
) -> Result<Vec<u8>, ReplayReadError> {
    if score_id <= 0 {
        return Err(ReplayReadError::NotFound);
    }
    let replays_dir = PathBuf::from(data_dir).join("replays");
    match replays_dir.symlink_metadata() {
        Ok(m) if !m.file_type().is_symlink() && m.is_dir() => {}
        Ok(_) => return Err(ReplayReadError::UnsafeTarget),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ReplayReadError::NotFound);
        }
        Err(e) => return Err(ReplayReadError::Io(e)),
    }
    let path = replays_dir.join(format!("{score_id}.osr"));
    let lmeta = path.symlink_metadata().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ReplayReadError::NotFound
        } else {
            ReplayReadError::Io(e)
        }
    })?;
    if lmeta.file_type().is_symlink() || !lmeta.is_file() {
        return Err(ReplayReadError::UnsafeTarget);
    }
    if lmeta.len() > MAX_REPLAY_BYTES {
        return Err(ReplayReadError::TooLarge);
    }
    #[cfg(test)]
    test_hooks::hit_after_replay_read_lstat();

    let file = open_regular_file_raw(&path).map_err(|e| match e {
        RegularFileError::NotFound => ReplayReadError::NotFound,
        RegularFileError::UnsafeTarget => ReplayReadError::UnsafeTarget,
        RegularFileError::TooLarge => ReplayReadError::TooLarge,
        RegularFileError::Io(io) => ReplayReadError::Io(io),
    })?;
    let fmeta = file.metadata().map_err(ReplayReadError::Io)?;
    if !fmeta.is_file() {
        return Err(ReplayReadError::UnsafeTarget);
    }
    let fid = file_dev_ino(&fmeta);
    if fid != file_dev_ino(&lmeta) {
        return Err(ReplayReadError::UnsafeTarget);
    }
    let expected_len = fmeta.len();
    if expected_len > MAX_REPLAY_BYTES {
        return Err(ReplayReadError::TooLarge);
    }
    #[cfg(test)]
    test_hooks::hit_after_replay_read_open();

    let mut bytes = Vec::with_capacity(expected_len.min(MAX_REPLAY_BYTES) as usize);
    let mut handle = file.take(MAX_REPLAY_BYTES + 1);
    handle
        .read_to_end(&mut bytes)
        .map_err(ReplayReadError::Io)?;
    if bytes.len() as u64 > MAX_REPLAY_BYTES {
        return Err(ReplayReadError::TooLarge);
    }
    let file = handle.into_inner();
    let post_fmeta = file.metadata().map_err(ReplayReadError::Io)?;
    if post_fmeta.len() > MAX_REPLAY_BYTES {
        return Err(ReplayReadError::TooLarge);
    }
    if !post_fmeta.is_file()
        || file_dev_ino(&post_fmeta) != fid
        || post_fmeta.len() != expected_len
        || bytes.len() as u64 != expected_len
    {
        return Err(ReplayReadError::UnsafeTarget);
    }
    let post_lmeta = path.symlink_metadata().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ReplayReadError::UnsafeTarget
        } else {
            ReplayReadError::Io(e)
        }
    })?;
    if post_lmeta.file_type().is_symlink()
        || !post_lmeta.is_file()
        || file_dev_ino(&post_lmeta) != fid
    {
        return Err(ReplayReadError::UnsafeTarget);
    }
    if let Some(expected) = expected_hash {
        if osu_aio_core::auth::sha256_hex(&bytes) != expected {
            return Err(ReplayReadError::HashMismatch);
        }
    }
    Ok(bytes)
}

/// Async blocking wrapper around [`read_verified_replay_bytes_sync`].
pub(crate) async fn read_verified_replay(
    data_dir: String,
    score_id: i64,
    expected_hash: Option<String>,
) -> Result<Vec<u8>, ReplayReadError> {
    tokio::task::spawn_blocking(move || {
        read_verified_replay_bytes_sync(&data_dir, score_id, expected_hash.as_deref())
    })
    .await
    .unwrap_or_else(|e| Err(ReplayReadError::Io(std::io::Error::other(e.to_string()))))
}

fn matches(path: &Path, expected: Option<&str>) -> bool {
    struct CountingReader<R> {
        inner: R,
        bytes: u64,
    }
    impl<R: Read> Read for CountingReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.bytes += n as u64;
            Ok(n)
        }
    }

    let (file, fid) = match open_regular_file_checked(path, MAX_REPLAY_BYTES) {
        Ok(v) => v,
        Err(RegularFileError::NotFound) => return false,
        Err(RegularFileError::Io(err)) => {
            warn!(path = ?path, error = %err, "replay availability check I/O error");
            return false;
        }
        Err(RegularFileError::UnsafeTarget) => {
            warn!(path = ?path, "replay availability check rejected unsafe target");
            return false;
        }
        Err(RegularFileError::TooLarge) => {
            warn!(path = ?path, "replay availability check rejected oversized replay");
            return false;
        }
    };
    let fmeta = match file.metadata() {
        Ok(m) => m,
        Err(err) => {
            warn!(path = ?path, error = %err, "replay availability check metadata failed");
            return false;
        }
    };
    let expected_len = fmeta.len();
    if expected_len > MAX_REPLAY_BYTES {
        warn!(path = ?path, len = expected_len, "replay availability check rejected oversized replay");
        return false;
    }
    let mut reader = CountingReader {
        inner: file.take(MAX_REPLAY_BYTES + 1),
        bytes: 0,
    };
    let hash_ok = if let Some(exp) = expected {
        match osu_aio_core::auth::sha256_reader(&mut reader) {
            Ok(actual) => actual == exp,
            Err(err) => {
                warn!(path = ?path, error = %err, "replay availability check hash read failed");
                false
            }
        }
    } else {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break true,
                Ok(_) if reader.bytes <= MAX_REPLAY_BYTES => continue,
                Err(err) => {
                    warn!(path = ?path, error = %err, "replay availability check read failed");
                    break false;
                }
                _ => break false,
            }
        }
    };
    let bytes_read = reader.bytes;
    let post_fmeta = match reader.inner.into_inner().metadata() {
        Ok(m) => m,
        Err(err) => {
            warn!(path = ?path, error = %err, "replay availability check post-read metadata failed");
            return false;
        }
    };
    if !hash_ok
        || bytes_read > MAX_REPLAY_BYTES
        || bytes_read != expected_len
        || !post_fmeta.is_file()
        || file_dev_ino(&post_fmeta) != fid
        || post_fmeta.len() != expected_len
    {
        warn!(
            path = ?path,
            hash_ok,
            bytes_read,
            expected_len,
            "replay availability check post-read integrity mismatch"
        );
        return false;
    }
    match path.symlink_metadata() {
        Ok(m) if !m.file_type().is_symlink() && m.is_file() && file_dev_ino(&m) == fid => true,
        Ok(_) => {
            warn!(path = ?path, "replay availability check final path identity mismatch");
            false
        }
        Err(err) => {
            warn!(path = ?path, error = %err, "replay availability check final stat failed");
            false
        }
    }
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
        if !is_real_dir(&root) {
            return HashSet::new();
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn temp_replays(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "osu_ra_unit_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join(".staging")).unwrap();
        dir
    }

    #[test]
    fn journal_validation_rejects_traversal_and_absolute_paths() {
        assert!(is_safe_staged_filename("abc.staged"));
        assert!(!is_safe_staged_filename(""));
        assert!(!is_safe_staged_filename("../abc.staged"));
        assert!(!is_safe_staged_filename("/tmp/abc.staged"));
        assert!(!is_safe_staged_filename("sub/abc.staged"));
        assert!(!is_safe_staged_filename("sub\\abc.staged"));
        assert!(!is_safe_staged_filename("abc.tmp"));
        assert!(!is_safe_staged_filename("a\0b.staged"));
    }

    #[cfg(unix)]
    #[test]
    fn journal_write_and_cleanup_handle_symlink_dir_and_permission_denied() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_replays("perm");
        let replays = root.clone();
        let staging = replays.join(".staging");
        let payload = b"synthetic-unit-replay";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = stage_replay_payload(&replays, Some(&hash), payload).unwrap();

        // Write valid journal atomically
        assert!(matches!(
            write_pending_journal_atomic(&replays, 1, &staged, &hash),
            PendingJournalOutcome::Written
        ));
        let staged2 = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        // Existing valid journal must be preserved
        assert!(matches!(
            write_pending_journal_atomic(&replays, 1, &staged2, &hash),
            PendingJournalOutcome::ExistingValidPreserved
        ));
        std::fs::remove_file(&staged2).unwrap();

        // Symlink .pending must return UnsafeTarget without touching sentinel
        let sentinel = root.join("sentinel.txt");
        std::fs::write(&sentinel, b"KEEP").unwrap();
        let j2 = staging.join("2.pending");
        std::os::unix::fs::symlink(&sentinel, &j2).unwrap();
        assert!(matches!(
            write_pending_journal_atomic(&replays, 2, &staged, &hash),
            PendingJournalOutcome::UnsafeTarget
        ));
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"KEEP");
        assert!(j2.symlink_metadata().unwrap().file_type().is_symlink());
        std::fs::remove_file(&j2).unwrap();

        // Cleanup skips when destination is missing/unverified
        assert!(matches!(
            cleanup_pending_journal_if_finalized(&replays, 1, &hash),
            JournalCleanupOutcome::SkippedUnsafeOrUnverified
        ));
        assert!(staging.join("1.pending").is_file());

        // Publish matching destination, make .staging read-only (0o500) -> cleanup returns IoError (A3-22)
        assert!(matches!(
            publish_replay_no_overwrite(&replays, 1, &staged, &hash),
            ReplayPublishOutcome::Created
        ));
        struct RestorePerm(PathBuf);
        impl Drop for RestorePerm {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
            }
        }
        let guard = RestorePerm(staging.clone());
        std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o500)).unwrap();
        // A3-21 / A3-23: journal write failure on read-only .staging returns IoError and keeps staged file.
        let write_ro = write_pending_journal_atomic(&replays, 3, &staged, &hash);
        assert!(
            matches!(write_ro, PendingJournalOutcome::IoError(_)),
            "expected IoError writing journal in read-only .staging dir"
        );
        assert!(
            staged.is_file(),
            "staged payload must be preserved when journal write fails"
        );
        let cleanup_res = cleanup_pending_journal_if_finalized(&replays, 1, &hash);
        // Only root can unlink inside 0o500 dir; as non-root we must get IoError (never silent Ok).
        assert!(
            matches!(cleanup_res, JournalCleanupOutcome::IoError(_)),
            "expected IoError on read-only .staging dir"
        );
        assert!(staging.join("1.pending").is_file());
        drop(guard);

        // Once writable, cleanup removes journal cleanly
        assert!(matches!(
            cleanup_pending_journal_if_finalized(&replays, 1, &hash),
            JournalCleanupOutcome::Removed
        ));
        assert!(!staging.join("1.pending").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn phase1_stale_tmp_cleanup_removes_only_aged_owned_tmp_files() {
        let root = temp_replays("stale_tmp");
        let staging = root.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();

        let owned_staged_tmp = staging.join("abc.staged.1234.tmp");
        let owned_pending_tmp = staging.join("1.pending.5678.tmp");
        let foreign_tmp = staging.join("other.tmp");
        std::fs::write(&owned_staged_tmp, b"partial-staged").unwrap();
        std::fs::write(&owned_pending_tmp, b"partial-pending").unwrap();
        std::fs::write(&foreign_tmp, b"foreign").unwrap();

        let mut paths = vec![
            owned_staged_tmp.clone(),
            owned_pending_tmp.clone(),
            foreign_tmp.clone(),
        ];
        #[cfg(unix)]
        let symlink_tmp = {
            let link = staging.join("sym.staged.9999.tmp");
            std::os::unix::fs::symlink(&foreign_tmp, &link).unwrap();
            paths.push(link.clone());
            link
        };

        let mut report = ReplayRecoveryReport::default();
        // With a 1-hour max_age, fresh owned .tmp files must remain intact.
        let removed_fresh =
            cleanup_stale_tmp_entries_in(&paths, Duration::from_secs(3600), &mut report);
        assert_eq!(removed_fresh, 0);
        assert!(owned_staged_tmp.is_file());
        assert!(owned_pending_tmp.is_file());
        assert!(foreign_tmp.is_file());

        // With Duration::ZERO, only owned regular .tmp files are removed.
        let removed = cleanup_stale_tmp_entries_in(&paths, Duration::ZERO, &mut report);
        assert_eq!(removed, 2);
        assert!(!owned_staged_tmp.exists());
        assert!(!owned_pending_tmp.exists());
        assert!(foreign_tmp.is_file());
        assert_eq!(report.cleanup_failed, 0);
        #[cfg(unix)]
        assert!(symlink_tmp
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn phase1_orphan_staged_cleanup_respects_preserved_set_and_age() {
        let root = temp_replays("orphan_staged");
        let staging = root.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();

        let preserved_file = staging.join("keep.staged");
        let orphan_file = staging.join("orphan.staged");
        std::fs::write(&preserved_file, b"keep").unwrap();
        std::fs::write(&orphan_file, b"orphan").unwrap();

        let mut preserved = BTreeSet::new();
        preserved.insert(preserved_file.clone());
        let candidates = vec![preserved_file.clone(), orphan_file.clone()];

        let mut report = ReplayRecoveryReport::default();
        let removed_fresh = cleanup_orphan_staged_files(
            &candidates,
            &preserved,
            Duration::from_secs(3600),
            &mut report,
        );
        assert_eq!(removed_fresh, 0);
        assert!(preserved_file.is_file());
        assert!(orphan_file.is_file());

        let removed =
            cleanup_orphan_staged_files(&candidates, &preserved, Duration::ZERO, &mut report);
        assert_eq!(removed, 1);
        assert!(preserved_file.is_file());
        assert!(!orphan_file.exists());
        assert_eq!(report.cleanup_failed, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn phase1_unreadable_dest_and_staged_return_io_error() {
        use std::os::unix::fs::PermissionsExt;

        struct RestorePerm(PathBuf, u32);
        impl Drop for RestorePerm {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(self.1));
            }
        }

        let root = temp_replays("m1_io_error");
        let staging = root.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let payload = b"synthetic-m1-replay";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = stage_replay_payload(&root, Some(&hash), payload).unwrap();
        let dest = root.join("1.osr");

        // Unreadable staged file -> write_pending_journal_atomic must return IoError (not UnsafeTarget)
        {
            let _guard = RestorePerm(staged.clone(), 0o600);
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o000)).unwrap();
            assert!(matches!(
                write_pending_journal_atomic(&root, 1, &staged, &hash),
                PendingJournalOutcome::IoError(_)
            ));
        }

        // Write valid journal and destination, then chmod 000 dest -> cleanup must return IoError
        assert!(matches!(
            write_pending_journal_atomic(&root, 1, &staged, &hash),
            PendingJournalOutcome::Written
        ));
        std::fs::write(&dest, payload).unwrap();
        {
            let _guard = RestorePerm(dest.clone(), 0o600);
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o000)).unwrap();
            assert!(matches!(
                cleanup_pending_journal_if_finalized(&root, 1, &hash),
                JournalCleanupOutcome::IoError(_)
            ));
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod h1_tests {
    use super::*;

    #[cfg(unix)]
    struct RestorePerm(PathBuf, u32);
    #[cfg(unix)]
    impl Drop for RestorePerm {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(self.1));
        }
    }

    async fn setup_env(label: &str) -> (PathBuf, ServerConfig, Database) {
        let root = std::env::temp_dir().join(format!(
            "osu_h1_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let cfg = ServerConfig {
            data_dir: data.to_string_lossy().to_string(),
            database_url: format!("sqlite://{}", data.join("test.db").display()),
            ..Default::default()
        };
        let db = Database::connect(&cfg.database_url).await.unwrap();
        let _ = db
            .create_user("H1User", "h1@example.com", "password123", "TH", false)
            .await
            .unwrap();
        (root, cfg, db)
    }

    #[cfg(unix)]
    async fn seed_score(db: &Database, md5: &str, hash: &str) -> i64 {
        db.save_score_and_update_stats(&osu_aio_core::NewScoreInput {
            user_id: 2,
            beatmap_md5: md5.to_string(),
            mode: 0,
            score: 1000,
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
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some(hash.to_string()),
        })
        .await
        .unwrap()
        .score_id
    }

    #[tokio::test]
    async fn h1_01_02_03_fresh_install_and_empty_staging() {
        let (root, cfg, db) = setup_env("fresh").await;
        // H1-01: no replays dir
        let r1 = recover_pending_replays(&cfg, &db).await;
        assert_eq!(r1.failed, 0);
        assert_eq!(r1.conflicts, 0);
        assert_eq!(r1.unsafe_skipped, 0);
        assert_eq!(r1.cleanup_failed, 0);
        assert_eq!(r1.scan_failed, 0);
        assert!(!r1.scan_incomplete);
        assert_eq!(r1.pending_remaining, Some(0));

        // H1-02: replays exists, no .staging
        let replays = PathBuf::from(&cfg.data_dir).join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let r2 = recover_pending_replays(&cfg, &db).await;
        assert_eq!(r2.failed, 0);
        assert_eq!(r2.unsafe_skipped, 0);
        assert_eq!(r2.scan_failed, 0);
        assert!(!r2.scan_incomplete);
        assert_eq!(r2.pending_remaining, Some(0));

        // H1-03: empty .staging
        std::fs::create_dir_all(replays.join(".staging")).unwrap();
        let r3 = recover_pending_replays(&cfg, &db).await;
        assert_eq!(r3.failed, 0);
        assert_eq!(r3.unsafe_skipped, 0);
        assert_eq!(r3.scan_failed, 0);
        assert!(!r3.scan_incomplete);
        assert_eq!(r3.pending_remaining, Some(0));

        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn h1_08_and_12_dir_entry_error_and_pending_count_unknown() {
        let mut rep = ReplayRecoveryReport::default();
        let injected = vec![
            Ok(PathBuf::from("/tmp/1.pending")),
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected entry error",
            )),
        ];
        let paths = scan_staging_entries(injected.into_iter(), &mut rep);
        assert_eq!(paths.len(), 1);
        assert_eq!(rep.scan_failed, 1);
        assert!(rep.scan_incomplete);

        let count_injected = vec![
            Ok(PathBuf::from("/tmp/1.pending")),
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected count error",
            )),
        ];
        let (pending, errs) = count_pending_entries(count_injected.into_iter());
        assert_eq!(pending, None);
        assert_eq!(errs, 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn h1_04_05_06_07_permission_denied_and_scan_failures() {
        use std::os::unix::fs::PermissionsExt;
        let (root, cfg, db) = setup_env("perm_scan").await;
        let replays = PathBuf::from(&cfg.data_dir).join("replays");
        let staging = replays.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let payload = b"H1-PERM-PAYLOAD";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = seed_score(&db, &"a".repeat(32), &hash).await;
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, format!("{hash}.staged")).unwrap();

        // H1-04 / H1-07: .staging chmod 000 -> must NOT return empty clean report!
        {
            let _guard = RestorePerm(staging.clone(), 0o700);
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o000)).unwrap();
            let r = recover_pending_replays(&cfg, &db).await;
            assert!(
                r.scan_failed > 0 && r.scan_incomplete && r.pending_remaining.is_none(),
                "H1-04/07: .staging chmod 000 must report scan_failed + scan_incomplete + pending_remaining=None: {r:?}"
            );
        }
        assert!(journal.is_file() && staged.is_file());

        // H1-05 / H1-06: replays chmod 000 -> symlink_metadata(.staging) fails with EACCES, NOT NotFound!
        {
            let _guard = RestorePerm(replays.clone(), 0o700);
            std::fs::set_permissions(&replays, std::fs::Permissions::from_mode(0o000)).unwrap();
            let r = recover_pending_replays(&cfg, &db).await;
            assert!(
                r.scan_failed > 0 && r.scan_incomplete && r.pending_remaining.is_none(),
                "H1-05/06: replays chmod 000 must report scan_failed + scan_incomplete + pending_remaining=None: {r:?}"
            );
        }
        assert!(journal.is_file() && staged.is_file());

        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn h1_09_10_11_unreadable_journal_staged_and_dest() {
        use std::os::unix::fs::PermissionsExt;
        let (root, cfg, db) = setup_env("unreadable").await;
        let replays = PathBuf::from(&cfg.data_dir).join("replays");
        let staging = replays.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let payload = b"H1-UNREADABLE-PAYLOAD";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = seed_score(&db, &"b".repeat(32), &hash).await;
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join(format!("{sid}.pending"));
        let dest = replays.join(format!("{sid}.osr"));
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, format!("{hash}.staged")).unwrap();

        // H1-09: unreadable journal (chmod 000) -> failed > 0 and preserved
        {
            let _guard = RestorePerm(journal.clone(), 0o600);
            std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o000)).unwrap();
            let r = recover_pending_replays(&cfg, &db).await;
            assert!(
                r.failed > 0,
                "H1-09: unreadable journal must increment failed (not silent/unsafe_skipped): {r:?}"
            );
        }
        assert!(journal.is_file());

        // H1-10: unreadable staged payload (chmod 000) -> failed > 0 and journal preserved
        let _ = std::fs::remove_file(&dest);
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, format!("{hash}.staged")).unwrap();
        {
            let _guard = RestorePerm(staged.clone(), 0o600);
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o000)).unwrap();
            let r = recover_pending_replays(&cfg, &db).await;
            assert!(
                r.failed > 0,
                "H1-10: unreadable staged payload must increment failed: {r:?}"
            );
        }
        assert!(journal.is_file());
        assert!(!dest.exists());

        // H1-11: unreadable destination replay (chmod 000) -> failed > 0, NOT treated as verified or conflict
        std::fs::write(&dest, payload).unwrap();
        {
            let _guard = RestorePerm(dest.clone(), 0o600);
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o000)).unwrap();
            let r = recover_pending_replays(&cfg, &db).await;
            assert!(
                r.failed > 0,
                "H1-11: unreadable destination must increment failed (not conflict/verified): {r:?}"
            );
        }
        assert!(
            journal.is_file(),
            "H1-11: journal must be preserved when dest unreadable"
        );

        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn h1_13_cleanup_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let (root, cfg, db) = setup_env("cleanup_perm").await;
        let replays = PathBuf::from(&cfg.data_dir).join("replays");
        let staging = replays.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let payload = b"H1-CLEANUP-PAYLOAD";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = seed_score(&db, &"c".repeat(32), &hash).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&journal, format!("{hash}.staged")).unwrap();
        {
            let _guard = RestorePerm(staging.clone(), 0o700);
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o500)).unwrap();
            let r = recover_pending_replays(&cfg, &db).await;
            assert!(
                r.cleanup_failed > 0,
                "H1-13: expected cleanup_failed > 0 on 0o500 .staging: {r:?}"
            );
        }
        assert!(journal.is_file());
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn h1_14_db_lookup_error_preserves_evidence() {
        let (root, cfg, db) = setup_env("dberr").await;
        let replays = PathBuf::from(&cfg.data_dir).join("replays");
        let staging = replays.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let payload = b"H1-DBERR-PAYLOAD";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join("1.pending");
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, format!("{hash}.staged")).unwrap();

        // Corrupt query target on synthetic DB only by dropping scores table
        let mut conn: sqlx::SqliteConnection =
            sqlx::Connection::connect(&cfg.database_url).await.unwrap();
        sqlx::query("DROP TABLE scores")
            .execute(&mut conn)
            .await
            .unwrap();
        drop(conn);

        let r = recover_pending_replays(&cfg, &db).await;
        assert!(
            r.failed >= 2,
            "H1-14: expected failed >= 2 (staged + journal DB errors): {r:?}"
        );
        assert!(staged.is_file() && journal.is_file());
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn h1_15_16_17_partial_recovery_restore_and_3x_idempotent() {
        use std::os::unix::fs::PermissionsExt;
        let (root, cfg, db) = setup_env("partial").await;
        let replays = PathBuf::from(&cfg.data_dir).join("replays");
        let staging = replays.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let p1 = b"H1-PARTIAL-OK";
        let h1 = osu_aio_core::auth::sha256_hex(p1);
        let s1 = seed_score(&db, &"1".repeat(32), &h1).await;
        let p2 = b"H1-PARTIAL-DENIED";
        let h2 = osu_aio_core::auth::sha256_hex(p2);
        let s2 = seed_score(&db, &"2".repeat(32), &h2).await;
        let st1 = staging.join(format!("{h1}.staged"));
        let st2 = staging.join(format!("{h2}.staged"));
        let j1 = staging.join(format!("{s1}.pending"));
        let j2 = staging.join(format!("{s2}.pending"));
        std::fs::write(&st1, p1).unwrap();
        std::fs::write(&st2, p2).unwrap();
        std::fs::write(&j1, format!("{h1}.staged")).unwrap();
        std::fs::write(&j2, format!("{h2}.staged")).unwrap();

        {
            let _guard = RestorePerm(st2.clone(), 0o600);
            std::fs::set_permissions(&st2, std::fs::Permissions::from_mode(0o000)).unwrap();
            let r = recover_pending_replays(&cfg, &db).await;
            assert_eq!(
                r.recovered, 1,
                "H1-15: safe entry must still recover: {r:?}"
            );
            assert!(
                r.failed >= 1,
                "H1-15: unreadable entry must increment failed: {r:?}"
            );
            assert_eq!(
                std::fs::read(replays.join(format!("{s1}.osr"))).unwrap(),
                p1
            );
            assert!(!replays.join(format!("{s2}.osr")).exists());
            assert!(j2.is_file());
        }
        // H1-16: restore perm -> second score recovers
        let r2 = recover_pending_replays(&cfg, &db).await;
        assert_eq!(r2.recovered, 1, "{r2:?}");
        assert_eq!(r2.failed, 0, "{r2:?}");
        assert_eq!(
            std::fs::read(replays.join(format!("{s2}.osr"))).unwrap(),
            p2
        );
        assert!(!j1.exists() && !j2.exists() && !st1.exists() && !st2.exists());

        // H1-17: 3x idempotent restarts
        for _ in 0..3 {
            let rx = recover_pending_replays(&cfg, &db).await;
            assert_eq!(rx.recovered, 0);
            assert_eq!(rx.failed, 0);
            assert_eq!(rx.scan_failed, 0);
            assert!(!rx.scan_incomplete);
            assert_eq!(rx.pending_remaining, Some(0));
            assert_eq!(
                std::fs::read(replays.join(format!("{s1}.osr"))).unwrap(),
                p1
            );
            assert_eq!(
                std::fs::read(replays.join(format!("{s2}.osr"))).unwrap(),
                p2
            );
        }
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod h3_tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Barrier;

    #[cfg(unix)]
    struct RestorePerm(PathBuf, u32);
    #[cfg(unix)]
    impl Drop for RestorePerm {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(self.1));
        }
    }

    fn h3_serial() -> std::sync::MutexGuard<'static, ()> {
        static L: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        L.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn temp_replays(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "osu_h3_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(dir.join(".staging")).unwrap();
        dir
    }

    #[test]
    fn h3_01_02_existing_valid_and_invalid_journal() {
        let replays = temp_replays("01_02");
        let staging = replays.join(".staging");
        let payload = b"H3-PAYLOAD-01";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let s1 = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let s2 = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        assert!(matches!(
            write_pending_journal_atomic(&replays, 1, &s1, &hash),
            PendingJournalOutcome::Written
        ));
        let orig = std::fs::read_to_string(staging.join("1.pending")).unwrap();
        assert!(matches!(
            write_pending_journal_atomic(&replays, 1, &s2, &hash),
            PendingJournalOutcome::ExistingValidPreserved
        ));
        assert_eq!(
            std::fs::read_to_string(staging.join("1.pending")).unwrap(),
            orig
        );

        // H3-02: invalid journal not trusted
        std::fs::write(staging.join("2.pending"), "../escape.staged").unwrap();
        assert!(!has_valid_pending_evidence(&staging, 2, &hash));
        let _ = std::fs::remove_dir_all(&replays);
    }

    #[test]
    fn h3_03_journal_changed_between_validation_and_replace() {
        let _serial = h3_serial();
        let replays = temp_replays("03");
        let staging = replays.join(".staging");
        let payload = b"H3-PAYLOAD-03";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let new_staged = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let fresh_valid = staging.join("fresh-valid.staged");
        std::fs::write(&fresh_valid, payload).unwrap();
        let journal = staging.join("1.pending");

        // Subcase A: in-place content mutation (same inode!) turns invalid journal into valid evidence
        std::fs::write(&journal, "stale-missing.staged").unwrap();
        let j_clone = journal.clone();
        test_hooks::set_before_journal_replace(move || {
            std::fs::write(&j_clone, "fresh-valid.staged").unwrap();
        });
        let outcome = write_pending_journal_atomic(&replays, 1, &new_staged, &hash);
        test_hooks::clear();
        assert!(
            !matches!(outcome, PendingJournalOutcome::Written),
            "H3-03A: in-place modified valid journal must NOT be overwritten!"
        );
        assert_eq!(
            std::fs::read_to_string(&journal).unwrap(),
            "fresh-valid.staged",
            "H3-03A: fresh valid journal content was clobbered!"
        );

        // Subcase B: replaced with new inode pointing to fresh-valid.staged
        std::fs::write(&journal, "stale-missing.staged").unwrap();
        let j_clone = journal.clone();
        let stg_clone = staging.clone();
        test_hooks::set_before_journal_replace(move || {
            let tmp_swap = stg_clone.join("swap.pending");
            std::fs::write(&tmp_swap, "fresh-valid.staged").unwrap();
            std::fs::rename(&tmp_swap, &j_clone).unwrap();
        });
        let outcome2 = write_pending_journal_atomic(&replays, 1, &new_staged, &hash);
        test_hooks::clear();
        assert!(matches!(
            outcome2,
            PendingJournalOutcome::UnsafeTarget | PendingJournalOutcome::ExistingValidPreserved
        ));
        assert_eq!(
            std::fs::read_to_string(&journal).unwrap(),
            "fresh-valid.staged"
        );

        let _ = std::fs::remove_dir_all(&replays);
    }

    #[test]
    fn h3_04_journal_changed_before_cleanup() {
        let _serial = h3_serial();
        let replays = temp_replays("04");
        let staging = replays.join(".staging");
        let payload = b"H3-PAYLOAD-04";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        assert!(matches!(
            publish_replay_no_overwrite(&replays, 1, &staged, &hash),
            ReplayPublishOutcome::Created
        ));
        let journal = staging.join("1.pending");
        let orig_name = staged.file_name().unwrap().to_string_lossy().to_string();
        std::fs::write(&journal, &orig_name).unwrap();
        let foreign = staging.join("foreign.staged");
        std::fs::write(&foreign, b"FOREIGN-DIFFERENT-BYTES").unwrap();

        let j_clone = journal.clone();
        test_hooks::set_before_journal_cleanup(move || {
            std::fs::write(&j_clone, "foreign.staged").unwrap();
        });
        let res = cleanup_pending_journal_if_finalized(&replays, 1, &hash);
        test_hooks::clear();
        assert!(
            matches!(res, JournalCleanupOutcome::SkippedUnsafeOrUnverified),
            "H3-04: modified journal pointing to foreign evidence must NOT be deleted!"
        );
        assert_eq!(std::fs::read_to_string(&journal).unwrap(), "foreign.staged");
        assert!(foreign.is_file());
        let _ = std::fs::remove_dir_all(&replays);
    }

    #[test]
    fn h3_05_dest_verified_journal_refs_other_staged() {
        let replays = temp_replays("05");
        let staging = replays.join(".staging");
        let payload = b"H3-PAYLOAD-05";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        assert!(matches!(
            publish_replay_no_overwrite(&replays, 1, &staged, &hash),
            ReplayPublishOutcome::Created
        ));

        // Subcase A: other.staged has matching hash -> remove journal, keep other.staged!
        let other_ok = staging.join("other-ok.staged");
        std::fs::write(&other_ok, payload).unwrap();
        let journal = staging.join("1.pending");
        std::fs::write(&journal, "other-ok.staged").unwrap();
        assert!(matches!(
            cleanup_pending_journal_if_finalized(&replays, 1, &hash),
            JournalCleanupOutcome::Removed
        ));
        assert!(!journal.exists());
        assert!(
            other_ok.is_file(),
            "H3-05A: cleanup must NOT delete referenced staged file"
        );

        // Subcase B: other.staged has DIFFERENT hash -> keep BOTH journal and other.staged!
        let other_bad = staging.join("other-bad.staged");
        std::fs::write(&other_bad, b"DIFFERENT-PAYLOAD").unwrap();
        std::fs::write(&journal, "other-bad.staged").unwrap();
        let res_b = cleanup_pending_journal_if_finalized(&replays, 1, &hash);
        assert!(
            matches!(res_b, JournalCleanupOutcome::SkippedUnsafeOrUnverified),
            "H3-05B: journal referencing mismatched staged payload must NOT be deleted!"
        );
        assert!(
            journal.is_file(),
            "H3-05B: journal was deleted despite mismatched staged ref"
        );
        assert!(other_bad.is_file());
        let _ = std::fs::remove_dir_all(&replays);
    }

    #[test]
    fn h3_06_07_staged_mutated_before_and_after_hash() {
        let _serial = h3_serial();
        let replays = temp_replays("06_07");
        let payload = b"H3-PAYLOAD-06-07";
        let hash = osu_aio_core::auth::sha256_hex(payload);

        // H3-06: mutated before hash check
        let s1 = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let s1_c = s1.clone();
        test_hooks::set_before_staged_hash(move || {
            std::fs::write(&s1_c, b"CORRUPTED-BEFORE-HASH").unwrap();
        });
        let r1 = publish_replay_no_overwrite(&replays, 1, &s1, &hash);
        test_hooks::clear();
        assert!(matches!(r1, ReplayPublishOutcome::Conflict));
        assert!(!replays.join("1.osr").exists());

        // H3-07: mutated AFTER hash check, right BEFORE hard_link
        let s2 = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let s2_c = s2.clone();
        test_hooks::set_after_staged_hash_before_publish(move || {
            std::fs::write(&s2_c, b"CORRUPTED-AFTER-HASH").unwrap();
        });
        let r2 = publish_replay_no_overwrite(&replays, 2, &s2, &hash);
        test_hooks::clear();
        assert!(matches!(r2, ReplayPublishOutcome::Conflict));
        assert!(
            !replays.join("2.osr").exists(),
            "H3-07: corrupt replay was left published at 2.osr after post-hash mutation!"
        );

        let _ = std::fs::remove_dir_all(&replays);
    }

    #[cfg(unix)]
    #[test]
    fn h3_08_09_journal_becomes_symlink_or_dir_during_race() {
        let _serial = h3_serial();
        let replays = temp_replays("08_09");
        let staging = replays.join(".staging");
        let sentinel = replays.join("sentinel.txt");
        std::fs::write(&sentinel, b"KEEP-SENTINEL").unwrap();
        let payload = b"H3-PAYLOAD-08-09";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let journal = staging.join("1.pending");

        // H3-08: replace with symlink before journal replace
        std::fs::write(&journal, "stale.staged").unwrap();
        let j_c = journal.clone();
        let sent_c = sentinel.clone();
        test_hooks::set_before_journal_replace(move || {
            std::fs::remove_file(&j_c).unwrap();
            std::os::unix::fs::symlink(&sent_c, &j_c).unwrap();
        });
        let r_rep = write_pending_journal_atomic(&replays, 1, &staged, &hash);
        test_hooks::clear();
        assert!(matches!(r_rep, PendingJournalOutcome::UnsafeTarget));
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"KEEP-SENTINEL");
        assert!(journal.symlink_metadata().unwrap().file_type().is_symlink());
        std::fs::remove_file(&journal).unwrap();

        // H3-09: replace with directory before journal cleanup
        assert!(matches!(
            publish_replay_no_overwrite(&replays, 1, &staged, &hash),
            ReplayPublishOutcome::Created
        ));
        std::fs::write(
            &journal,
            staged.file_name().unwrap().to_string_lossy().as_bytes(),
        )
        .unwrap();
        let j_c = journal.clone();
        test_hooks::set_before_journal_cleanup(move || {
            std::fs::remove_file(&j_c).unwrap();
            std::fs::create_dir(&j_c).unwrap();
        });
        let r_cln = cleanup_pending_journal_if_finalized(&replays, 1, &hash);
        test_hooks::clear();
        assert!(matches!(
            r_cln,
            JournalCleanupOutcome::SkippedUnsafeOrUnverified
        ));
        assert!(journal.is_dir());

        let _ = std::fs::remove_dir_all(&replays);
    }

    #[tokio::test]
    async fn h3_10_11_12_concurrent_writers_publish_conflict_and_rx() {
        let replays = temp_replays("10_12");
        let staging = replays.join(".staging");
        let payload = b"H3-SHARED-10-12";
        let hash = osu_aio_core::auth::sha256_hex(payload);

        // H3-10: 8 concurrent journal writers
        let bar = Arc::new(Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let r = replays.clone();
            let h = hash.clone();
            let b = bar.clone();
            tasks.push(tokio::spawn(async move {
                let st = stage_replay_payload(&r, Some(&h), payload).unwrap();
                b.wait().await;
                write_pending_journal_atomic(&r, 1, &st, &h)
            }));
        }
        let mut written = 0;
        let mut preserved = 0;
        for t in tasks {
            match t.await.unwrap() {
                PendingJournalOutcome::Written => written += 1,
                PendingJournalOutcome::ExistingValidPreserved => preserved += 1,
                PendingJournalOutcome::IoError(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                PendingJournalOutcome::UnsafeTarget | PendingJournalOutcome::IoError(_) => {}
            }
        }
        assert!(written >= 1 && written + preserved >= 1);
        assert!(has_valid_pending_evidence(&staging, 1, &hash));

        // H3-11 & H3-12: Vanilla (score 1) and RX (score 2) sharing identical payload, score 1 conflicted
        std::fs::write(replays.join("1.osr"), b"CONFLICT-BYTES").unwrap();
        let st_v = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let st_rx = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let r_v = finalize_replay_for_score_locked(&replays, 1, &st_v, &hash);
        let r_rx = finalize_replay_for_score_locked(&replays, 2, &st_rx, &hash);
        assert!(matches!(r_v.publish, ReplayPublishOutcome::Conflict));
        assert!(matches!(r_rx.publish, ReplayPublishOutcome::Created));
        assert_eq!(
            std::fs::read(replays.join("1.osr")).unwrap(),
            b"CONFLICT-BYTES"
        );
        assert_eq!(std::fs::read(replays.join("2.osr")).unwrap(), payload);
        assert!(has_valid_pending_evidence(&staging, 1, &hash));

        let _ = std::fs::remove_dir_all(&replays);
    }

    #[test]
    fn h3_13_temp_file_collision_does_not_delete_foreign_file() {
        let replays = temp_replays("13_collision");
        let staging = replays.join(".staging");

        // Pre-existing foreign .tmp file colliding with stage_replay_payload_at
        let foreign_tmp = staging.join("foreign.staged.coll.tmp");
        std::fs::write(&foreign_tmp, b"FOREIGN-TMP-KEEP").unwrap();
        let err_tmp = stage_replay_payload_owned_at(
            &replays,
            "new.staged",
            "foreign.staged.coll.tmp",
            b"NEW",
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            false,
        )
        .unwrap_err();
        assert_eq!(err_tmp.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read(&foreign_tmp).unwrap(),
            b"FOREIGN-TMP-KEEP",
            "H3-13: collision deleted or modified foreign .tmp file!"
        );
        assert!(!staging.join("new.staged").exists());

        // Pre-existing foreign .staged file colliding with stage_replay_payload_at
        let foreign_staged = staging.join("existing.staged");
        std::fs::write(&foreign_staged, b"FOREIGN-STAGED-KEEP").unwrap();
        let err_stg = stage_replay_payload_owned_at(
            &replays,
            "existing.staged",
            "fresh.tmp",
            b"NEW",
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            false,
        )
        .unwrap_err();
        assert_eq!(err_stg.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read(&foreign_staged).unwrap(),
            b"FOREIGN-STAGED-KEEP",
            "H3-13: collision deleted or modified foreign .staged file!"
        );
        assert!(!staging.join("fresh.tmp").exists());

        // Pre-existing foreign journal .tmp file colliding with write_temp_journal_at
        let foreign_jtmp = staging.join("1.pending.coll.tmp");
        std::fs::write(&foreign_jtmp, b"FOREIGN-JOURNAL-TMP-KEEP").unwrap();
        let err_j = write_temp_journal_at(&foreign_jtmp, "other.staged").unwrap_err();
        assert_eq!(err_j.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read(&foreign_jtmp).unwrap(),
            b"FOREIGN-JOURNAL-TMP-KEEP",
            "H3-13: journal temp collision deleted or modified foreign file!"
        );

        let _ = std::fs::remove_dir_all(&replays);
    }

    #[cfg(unix)]
    #[test]
    fn h3_14_15_journal_write_failure_and_cleanup_error() {
        use std::os::unix::fs::PermissionsExt;
        let replays = temp_replays("14_15");
        let staging = replays.join(".staging");
        let payload = b"H3-14-15";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        assert!(matches!(
            publish_replay_no_overwrite(&replays, 1, &staged, &hash),
            ReplayPublishOutcome::Created
        ));
        let journal = staging.join("1.pending");
        std::fs::write(
            &journal,
            staged.file_name().unwrap().to_string_lossy().as_bytes(),
        )
        .unwrap();
        {
            let _guard = RestorePerm(staging.clone(), 0o700);
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o500)).unwrap();
            assert!(matches!(
                write_pending_journal_atomic(&replays, 2, &staged, &hash),
                PendingJournalOutcome::IoError(_)
            ));
            assert!(staged.is_file());
            assert!(matches!(
                cleanup_pending_journal_if_finalized(&replays, 1, &hash),
                JournalCleanupOutcome::IoError(_)
            ));
            assert_eq!(std::fs::read(replays.join("1.osr")).unwrap(), payload);
        }
        let _ = std::fs::remove_dir_all(&replays);
    }

    #[tokio::test]
    async fn h3_16_17_shared_partial_conflict_and_incomplete_journal() {
        let root = std::env::temp_dir().join(format!(
            "osu_h3_16_17_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let data = root.join("data");
        let replays = data.join("replays");
        let staging = replays.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let cfg = ServerConfig {
            data_dir: data.to_string_lossy().to_string(),
            database_url: format!("sqlite://{}", data.join("test.db").display()),
            ..Default::default()
        };
        let db = Database::connect(&cfg.database_url).await.unwrap();
        let _ = db
            .create_user("H3User", "h3@example.com", "password123", "TH", false)
            .await
            .unwrap();
        let payload = b"H3-SHARED-16";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let s1 = db
            .save_score_and_update_stats(&osu_aio_core::NewScoreInput {
                user_id: 2,
                beatmap_md5: "1".repeat(32),
                mode: 0,
                score: 1000,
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
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(hash.clone()),
            })
            .await
            .unwrap()
            .score_id;
        let s2 = db
            .save_score_and_update_stats(&osu_aio_core::NewScoreInput {
                user_id: 2,
                beatmap_md5: "1".repeat(32),
                mode: 0,
                score: 1000,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 128,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "cursor_simulated".to_string(),
                replay_hash: Some(hash.clone()),
            })
            .await
            .unwrap()
            .score_id;

        // s2 conflicted, s1 missing; add incomplete .tmp journal too (H3-17)
        let staged = staging.join(format!("{hash}.staged"));
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(replays.join(format!("{s2}.osr")), b"CONFLICT").unwrap();
        std::fs::write(
            staging.join(format!("{s1}.pending")),
            format!("{hash}.staged"),
        )
        .unwrap();
        std::fs::write(
            staging.join(format!("{s2}.pending")),
            format!("{hash}.staged"),
        )
        .unwrap();
        std::fs::write(staging.join(format!("{s2}.pending.partial.tmp")), b"half").unwrap();

        let report = recover_pending_replays(&cfg, &db).await;
        assert_eq!(report.recovered, 1);
        assert!(report.conflicts >= 1);
        assert_eq!(
            std::fs::read(replays.join(format!("{s1}.osr"))).unwrap(),
            payload
        );
        assert_eq!(
            std::fs::read(replays.join(format!("{s2}.osr"))).unwrap(),
            b"CONFLICT"
        );
        assert!(
            staged.is_file(),
            "H3-16: shared .staged must remain while s2 is conflicted"
        );
        assert!(staging.join(format!("{s2}.pending")).is_file());
        assert!(!staging.join(format!("{s1}.pending")).exists());

        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_18_stress_10_rounds_replacement_and_cleanup() {
        let _serial = h3_serial();
        for round in 0..10 {
            let t0 = std::time::Instant::now();
            let replays = temp_replays(&format!("stress_{round}"));
            let staging = replays.join(".staging");
            let payload = format!("H3-STRESS-PAYLOAD-{round}").into_bytes();
            let hash = osu_aio_core::auth::sha256_hex(&payload);
            let staged = stage_replay_payload(&replays, Some(&hash), &payload).unwrap();
            let journal = staging.join("1.pending");
            let fresh = staging.join(format!("fresh-{round}.staged"));
            std::fs::write(&fresh, &payload).unwrap();
            std::fs::write(&journal, "stale.staged").unwrap();

            let j_c = journal.clone();
            let f_name = fresh.file_name().unwrap().to_string_lossy().to_string();
            let f_name2 = f_name.clone();
            test_hooks::set_before_journal_replace(move || {
                std::fs::write(&j_c, &f_name2).unwrap();
            });
            let wres = write_pending_journal_atomic(&replays, 1, &staged, &hash);
            test_hooks::clear();
            assert!(!matches!(wres, PendingJournalOutcome::Written));
            assert_eq!(std::fs::read_to_string(&journal).unwrap(), f_name);

            // Publish then race cleanup with foreign ref
            assert!(matches!(
                publish_replay_no_overwrite(&replays, 1, &staged, &hash),
                ReplayPublishOutcome::Created
            ));
            let j_c2 = journal.clone();
            let foreign = staging.join("foreign.staged");
            std::fs::write(&foreign, b"FOREIGN").unwrap();
            test_hooks::set_before_journal_cleanup(move || {
                std::fs::write(&j_c2, "foreign.staged").unwrap();
            });
            let cres = cleanup_pending_journal_if_finalized(&replays, 1, &hash);
            test_hooks::clear();
            assert!(matches!(
                cres,
                JournalCleanupOutcome::SkippedUnsafeOrUnverified
            ));
            assert!(foreign.is_file());
            assert_eq!(std::fs::read(replays.join("1.osr")).unwrap(), payload);
            println!(
                "H3_18_STRESS round={round} elapsed_ms={} status=PASS",
                t0.elapsed().as_millis()
            );
            let _ = std::fs::remove_dir_all(&replays);
        }
    }

    // ===== Round A.1.2 (F1): Startup Recovery Journal Hash Mismatch =====

    async fn setup_recovery_db(label: &str) -> (PathBuf, PathBuf, PathBuf, ServerConfig, Database) {
        let root = std::env::temp_dir().join(format!(
            "osu_f1_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let data = root.join("data");
        let replays = data.join("replays");
        let staging = replays.join(".staging");
        std::fs::create_dir_all(&staging).unwrap();
        let cfg = ServerConfig {
            domain: "localhost".to_string(),
            data_dir: data.to_string_lossy().to_string(),
            database_url: format!("sqlite://{}", data.join("test.db").display()),
            ..Default::default()
        };
        let db = Database::connect(&cfg.database_url).await.unwrap();
        let _ = db
            .create_user("F1User", "f1@example.com", "password123", "TH", false)
            .await
            .unwrap();
        (root, replays, staging, cfg, db)
    }

    async fn insert_test_score(
        db: &Database,
        mods: i64,
        score_val: i64,
        passed: bool,
        replay_hash: Option<&str>,
    ) -> i64 {
        let out = db
            .save_score_and_update_stats(&osu_aio_core::models::NewScoreInput {
                user_id: 2,
                beatmap_md5: "f".repeat(32),
                mode: 0,
                score: score_val,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed,
                beatmap_ranked: true,
                verification_status: if (mods & 128) != 0 {
                    "cursor_simulated".to_string()
                } else {
                    "simulated_verified".to_string()
                },
                replay_hash: replay_hash.map(str::to_owned),
            })
            .await
            .unwrap();
        out.score_id
    }

    #[tokio::test]
    async fn f1_02_startup_recovery_preserves_mismatched_journal() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("02").await;
        let payload = b"F1-02-VALID-REPLAY";
        let bad = b"F1-02-OTHER-BAD-STAGED";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let bad_staged = staging.join("other-bad.staged");
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&bad_staged, bad).unwrap();
        std::fs::write(&journal, "other-bad.staged").unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert_eq!(
            std::fs::read(replays.join(format!("{sid}.osr"))).unwrap(),
            payload
        );
        assert!(journal.is_file(), "F1-02: mismatched journal was deleted!");
        assert!(
            bad_staged.is_file(),
            "F1-02: mismatched staged file was deleted!"
        );
        assert!(
            rep.conflicts >= 1,
            "F1-02: expected conflicts>=1, got {rep:?}"
        );
        assert_eq!(
            rep.pending_remaining,
            Some(1),
            "F1-02: pending_remaining mismatch: {rep:?}"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_03_runtime_and_startup_cleanup_policy_parity() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("03").await;
        let payload = b"F1-03-VALID-REPLAY";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let bad_staged = staging.join("mismatch.staged");
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&bad_staged, b"F1-03-WRONG-BYTES").unwrap();
        std::fs::write(&journal, "mismatch.staged").unwrap();

        let rt_res = cleanup_pending_journal_if_finalized(&replays, sid, &hash);
        assert!(matches!(
            rt_res,
            JournalCleanupOutcome::SkippedUnsafeOrUnverified
        ));
        assert!(journal.is_file());
        assert!(bad_staged.is_file());

        let rep = recover_pending_replays(&cfg, &db).await;
        assert!(
            journal.is_file(),
            "F1-03: startup recovery disagreed with runtime cleanup!"
        );
        assert!(bad_staged.is_file());
        assert!(rep.conflicts >= 1);
        assert_eq!(rep.pending_remaining, Some(1));
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_04_matching_dest_and_staged_cleans_up() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("04").await;
        let payload = b"F1-04-MATCHING";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, staged.file_name().unwrap().to_str().unwrap()).unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert_eq!(rep.already_finalized, 1);
        assert!(!journal.exists());
        assert!(!staged.exists());
        assert_eq!(rep.pending_remaining, Some(0));
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_05_matching_dest_and_missing_staged_cleans_journal() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("05").await;
        let payload = b"F1-05-COMPLETED-RECOVERY";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&journal, "already-removed.staged").unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert!(
            !journal.exists(),
            "F1-05: completed-recovery journal must be cleaned"
        );
        assert_eq!(rep.pending_remaining, Some(0));
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn f1_06_matching_dest_unreadable_referenced_staged_preserves_journal() {
        use std::os::unix::fs::PermissionsExt;
        let (root, replays, staging, cfg, db) = setup_recovery_db("06").await;
        let payload = b"F1-06-VALID-DEST";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let unreadable = staging.join("unreadable.staged");
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&unreadable, b"F1-06-UNREADABLE").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&unreadable).is_ok() {
            let _ = std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o600));
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        std::fs::write(&journal, "unreadable.staged").unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        let _ = std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o600));
        assert!(
            journal.is_file(),
            "F1-06: journal deleted despite unreadable staged file!"
        );
        assert!(
            unreadable.is_file(),
            "F1-06: unreadable staged file deleted!"
        );
        assert!(rep.failed >= 1, "F1-06: expected failed>=1, got {rep:?}");
        assert_eq!(rep.pending_remaining, Some(1));
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn f1_07_matching_dest_symlink_staged_preserves_journal_and_sentinel() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("07").await;
        let sentinel = root.join("sentinel.txt");
        std::fs::write(&sentinel, b"DO-NOT-TOUCH").unwrap();
        let payload = b"F1-07-VALID-DEST";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let link = staging.join("sym.staged");
        let journal = staging.join(format!("{sid}.pending"));
        std::os::unix::fs::symlink(&sentinel, &link).unwrap();
        std::fs::write(&journal, "sym.staged").unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert!(
            journal.is_file(),
            "F1-07: journal deleted despite symlink staged target!"
        );
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"DO-NOT-TOUCH");
        assert!(
            rep.unsafe_skipped >= 1,
            "F1-07: expected unsafe_skipped>=1, got {rep:?}"
        );
        assert_eq!(rep.pending_remaining, Some(1));
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_08_wrong_dest_right_staged_preserves_both() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("08").await;
        let payload = b"F1-08-RIGHT";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), b"F1-08-WRONG-DEST").unwrap();
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, staged.file_name().unwrap().to_str().unwrap()).unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert_eq!(
            std::fs::read(replays.join(format!("{sid}.osr"))).unwrap(),
            b"F1-08-WRONG-DEST"
        );
        assert!(journal.is_file());
        assert!(staged.is_file());
        assert!(rep.conflicts >= 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_09_missing_dest_right_staged_recovers() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("09").await;
        let payload = b"F1-09-RECOVER";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, staged.file_name().unwrap().to_str().unwrap()).unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert_eq!(rep.recovered, 1);
        assert_eq!(
            std::fs::read(replays.join(format!("{sid}.osr"))).unwrap(),
            payload
        );
        assert!(!journal.exists());
        assert!(!staged.exists());
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_10_missing_or_failed_score_defers() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("10").await;
        let payload = b"F1-10-FAILED";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let fail_sid = insert_test_score(&db, 0, 1000, false, Some(&hash)).await;
        let staged = staging.join(format!("{hash}.staged"));
        let j_fail = staging.join(format!("{fail_sid}.pending"));
        let j_ghost = staging.join("99999.pending");
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&j_fail, staged.file_name().unwrap().to_str().unwrap()).unwrap();
        std::fs::write(&j_ghost, staged.file_name().unwrap().to_str().unwrap()).unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert!(!replays.join(format!("{fail_sid}.osr")).exists());
        assert!(!replays.join("99999.osr").exists());
        assert!(j_fail.is_file());
        assert!(j_ghost.is_file());
        assert!(staged.is_file());
        assert!(rep.deferred >= 2);
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_11_legacy_null_replay_hash_not_matched() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("11").await;
        let sid = insert_test_score(&db, 0, 1000, true, None).await;
        let payload = b"F1-11-ORPHAN";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, staged.file_name().unwrap().to_str().unwrap()).unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert!(!replays.join(format!("{sid}.osr")).exists());
        assert!(journal.is_file());
        assert!(staged.is_file());
        assert!(rep.deferred >= 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_12_shared_payload_mismatch_does_not_break_other_score() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("12").await;
        let p_shared = b"F1-12-SHARED-VALID";
        let h_shared = osu_aio_core::auth::sha256_hex(p_shared);
        let p_other = b"F1-12-OTHER-PAYLOAD";
        let h_other = osu_aio_core::auth::sha256_hex(p_other);
        let s_van = insert_test_score(&db, 0, 1000, true, Some(&h_shared)).await;
        let s_rx = insert_test_score(&db, 128, 1000, true, Some(&h_shared)).await;
        // s_van already has matching dest, but its journal falsely points to p_other's staged file!
        std::fs::write(replays.join(format!("{s_van}.osr")), p_shared).unwrap();
        let other_staged = staging.join(format!("{h_other}.staged"));
        std::fs::write(&other_staged, p_other).unwrap();
        let shared_staged = staging.join(format!("{h_shared}.staged"));
        std::fs::write(&shared_staged, p_shared).unwrap();
        let j_van = staging.join(format!("{s_van}.pending"));
        let j_rx = staging.join(format!("{s_rx}.pending"));
        std::fs::write(&j_van, other_staged.file_name().unwrap().to_str().unwrap()).unwrap();
        std::fs::write(&j_rx, shared_staged.file_name().unwrap().to_str().unwrap()).unwrap();

        let s_other = insert_test_score(&db, 0, 2000, true, Some(&h_other)).await;
        let rep = recover_pending_replays(&cfg, &db).await;

        assert_eq!(
            std::fs::read(replays.join(format!("{s_rx}.osr"))).unwrap(),
            p_shared
        );
        assert_eq!(
            std::fs::read(replays.join(format!("{s_other}.osr"))).unwrap(),
            p_other
        );
        assert!(!j_rx.exists());
        assert!(!shared_staged.exists());
        assert!(
            j_van.is_file(),
            "F1-12: mismatched journal j_van was deleted!"
        );
        assert!(
            other_staged.is_file(),
            "F1-12: staged file still referenced by mismatched j_van was deleted!"
        );
        assert!(
            rep.conflicts >= 1,
            "F1-12: expected conflict for j_van, got {rep:?}"
        );
        assert_eq!(rep.pending_remaining, Some(1));
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_13_restart_3_rounds_preserves_mismatched_journal() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("13").await;
        let payload = b"F1-13-VALID";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let bad = staging.join("bad-13.staged");
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&bad, b"F1-13-MISMATCH").unwrap();
        std::fs::write(&journal, "bad-13.staged").unwrap();

        for round in 0..3 {
            let rep = recover_pending_replays(&cfg, &db).await;
            assert!(journal.is_file(), "F1-13 round {round}: journal missing");
            assert!(bad.is_file(), "F1-13 round {round}: bad staged missing");
            assert!(rep.conflicts >= 1, "F1-13 round {round}: {rep:?}");
            assert_eq!(
                rep.pending_remaining,
                Some(1),
                "F1-13 round {round}: {rep:?}"
            );
        }
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_14_resolve_conflict_then_restart_cleans_up() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("14").await;
        let payload = b"F1-14-VALID";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&hash)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), payload).unwrap();
        let bad = staging.join("bad-14.staged");
        let journal = staging.join(format!("{sid}.pending"));
        std::fs::write(&bad, b"F1-14-BAD").unwrap();
        std::fs::write(&journal, "bad-14.staged").unwrap();

        let rep1 = recover_pending_replays(&cfg, &db).await;
        assert!(journal.is_file());
        assert!(rep1.conflicts >= 1);

        // Legitimate resolution: remove mismatched journal & staged (or fix contents to match DB)
        std::fs::write(&bad, payload).unwrap();
        let rep2 = recover_pending_replays(&cfg, &db).await;
        assert!(!journal.exists());
        assert!(!bad.exists());
        assert_eq!(rep2.pending_remaining, Some(0));
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_15_recovery_summary_counts_match_disk() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("15").await;
        let p = b"F1-15-OK";
        let h = osu_aio_core::auth::sha256_hex(p);
        let sid = insert_test_score(&db, 0, 1000, true, Some(&h)).await;
        std::fs::write(replays.join(format!("{sid}.osr")), p).unwrap();
        std::fs::write(staging.join("bad-15.staged"), b"WRONG").unwrap();
        std::fs::write(staging.join(format!("{sid}.pending")), "bad-15.staged").unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        let on_disk = std::fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "pending"))
            .count();
        assert_eq!(
            rep.pending_remaining,
            Some(on_disk),
            "F1-15: {rep:?} on_disk={on_disk}"
        );
        assert_eq!(
            on_disk, 1,
            "F1-15: mismatched pending should remain on disk"
        );
        assert!(
            rep.conflicts >= 1,
            "F1-15: expected conflict>=1, got {rep:?}"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn f1_17_mixed_journals_and_staged_files() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("17").await;
        let p1 = b"F1-17-MATCH";
        let h1 = osu_aio_core::auth::sha256_hex(p1);
        let p2 = b"F1-17-MISSING-STAGED";
        let h2 = osu_aio_core::auth::sha256_hex(p2);
        let p3 = b"F1-17-MISMATCH";
        let h3 = osu_aio_core::auth::sha256_hex(p3);
        let s1 = insert_test_score(&db, 0, 1001, true, Some(&h1)).await;
        let s2 = insert_test_score(&db, 0, 1002, true, Some(&h2)).await;
        let s3 = insert_test_score(&db, 0, 1003, true, Some(&h3)).await;

        std::fs::write(replays.join(format!("{s1}.osr")), p1).unwrap();
        std::fs::write(staging.join("s1.staged"), p1).unwrap();
        std::fs::write(staging.join(format!("{s1}.pending")), "s1.staged").unwrap();

        std::fs::write(replays.join(format!("{s2}.osr")), p2).unwrap();
        std::fs::write(staging.join(format!("{s2}.pending")), "gone.staged").unwrap();

        std::fs::write(replays.join(format!("{s3}.osr")), p3).unwrap();
        std::fs::write(staging.join("s3-bad.staged"), b"WRONG-HASH").unwrap();
        std::fs::write(staging.join(format!("{s3}.pending")), "s3-bad.staged").unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert!(!staging.join(format!("{s1}.pending")).exists());
        assert!(!staging.join(format!("{s2}.pending")).exists());
        assert!(
            staging.join(format!("{s3}.pending")).is_file(),
            "F1-17: s3 mismatched journal removed!"
        );
        assert!(
            staging.join("s3-bad.staged").is_file(),
            "F1-17: s3 bad staged removed!"
        );
        assert_eq!(rep.pending_remaining, Some(1));
        assert!(rep.conflicts >= 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ===== Round A.1.2 (F4): Journal Replacement & Cleanup Consistency =====

    #[test]
    fn f4_06_referenced_staged_mutates_after_validation_before_cleanup() {
        let _serial = h3_serial();
        let replays = temp_replays("f4_06");
        let staging = replays.join(".staging");
        let payload = b"F4-06-ORIGINAL";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join("1.pending");
        std::fs::write(replays.join("1.osr"), payload).unwrap();
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, staged.file_name().unwrap().to_str().unwrap()).unwrap();

        let staged_c = staged.clone();
        test_hooks::set_before_journal_cleanup(move || {
            std::fs::write(&staged_c, b"F4-06-MUTATED-AFTER-CHECK").unwrap();
        });
        let res = cleanup_pending_journal_if_finalized(&replays, 1, &hash);
        test_hooks::clear();
        assert!(
            matches!(res, JournalCleanupOutcome::SkippedUnsafeOrUnverified),
            "F4-06: expected SkippedUnsafeOrUnverified when referenced staged mutated before unlink"
        );
        assert!(
            journal.is_file(),
            "F4-06: journal removed despite staged hash mutation!"
        );
        assert!(staged.is_file());
        let _ = std::fs::remove_dir_all(&replays);
    }

    #[test]
    fn f4_12_temp_journal_filename_collision_preserves_existing_file() {
        let replays = temp_replays("f4_12");
        let staging = replays.join(".staging");
        let sentinel = staging.join("collision.tmp");
        std::fs::write(&sentinel, b"DO-NOT-DELETE-ME").unwrap();
        let err = write_temp_journal_at(&sentinel, "foo.staged").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"DO-NOT-DELETE-ME");
        let _ = std::fs::remove_dir_all(&replays);
    }

    #[tokio::test]
    async fn f4_13_startup_and_runtime_cleanup_parity_matrix() {
        let (root, replays, staging, cfg, db) = setup_recovery_db("f4_13").await;
        let payload = b"F4-13-VALID";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let sid_mis = insert_test_score(&db, 0, 1001, true, Some(&hash)).await;
        let sid_ok = insert_test_score(&db, 128, 1002, true, Some(&hash)).await;
        assert_ne!(sid_mis, sid_ok, "F4-13: expected two distinct scores");
        std::fs::write(replays.join(format!("{sid_mis}.osr")), payload).unwrap();
        std::fs::write(replays.join(format!("{sid_ok}.osr")), payload).unwrap();
        std::fs::write(staging.join("bad-f4.staged"), b"BAD").unwrap();
        std::fs::write(staging.join(format!("{sid_mis}.pending")), "bad-f4.staged").unwrap();
        std::fs::write(staging.join("ok-f4.staged"), payload).unwrap();
        std::fs::write(staging.join(format!("{sid_ok}.pending")), "ok-f4.staged").unwrap();

        let rep = recover_pending_replays(&cfg, &db).await;
        assert!(
            staging.join(format!("{sid_mis}.pending")).is_file(),
            "F4-13: mismatch journal removed"
        );
        assert!(
            !staging.join(format!("{sid_ok}.pending")).exists(),
            "F4-13: valid journal kept"
        );
        assert!(rep.conflicts >= 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn f4_07_dest_mutates_after_hash_check_before_cleanup() {
        let _serial = h3_serial();
        let replays = temp_replays("f4_07");
        let staging = replays.join(".staging");
        let payload = b"F4-07-VALID";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let dest = replays.join("1.osr");
        let staged = staging.join(format!("{hash}.staged"));
        let journal = staging.join("1.pending");
        std::fs::write(&dest, payload).unwrap();
        std::fs::write(&staged, payload).unwrap();
        std::fs::write(&journal, staged.file_name().unwrap().to_str().unwrap()).unwrap();
        let dest_c = dest.clone();
        test_hooks::set_before_journal_cleanup(move || {
            std::fs::write(&dest_c, b"F4-07-CORRUPT-DEST").unwrap();
        });
        let res = cleanup_pending_journal_if_finalized(&replays, 1, &hash);
        test_hooks::clear();
        assert!(matches!(
            res,
            JournalCleanupOutcome::SkippedUnsafeOrUnverified
        ));
        assert!(journal.is_file());
        let _ = std::fs::remove_dir_all(&replays);
    }

    #[test]
    fn f4_16_external_in_place_journal_mutation_conservative_policy() {
        let _serial = h3_serial();
        let replays = temp_replays("f4_16");
        let staging = replays.join(".staging");
        let payload = b"F4-16-VALID";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        let staged = stage_replay_payload(&replays, Some(&hash), payload).unwrap();
        let journal = staging.join("1.pending");
        let ext = staging.join("external-evidence.staged");
        std::fs::write(&ext, b"EXTERNAL-EVIDENCE").unwrap();
        std::fs::write(&journal, "stale.staged").unwrap();
        let j_c = journal.clone();
        test_hooks::set_before_journal_replace(move || {
            std::fs::write(&j_c, "external-evidence.staged").unwrap();
        });
        let wres = write_pending_journal_atomic(&replays, 1, &staged, &hash);
        test_hooks::clear();
        assert!(matches!(wres, PendingJournalOutcome::UnsafeTarget));
        assert_eq!(
            std::fs::read_to_string(&journal).unwrap(),
            "external-evidence.staged"
        );
        assert!(ext.is_file());
        assert!(staged.is_file());
        let _ = std::fs::remove_dir_all(&replays);
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock, Weak};

    type SyncHook = Box<dyn FnOnce() + Send>;

    pub(crate) static LIVE_OWNED_STAGED_GUARDS: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static DROPPED_CLEANED: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static DROPPED_PRESERVED: AtomicUsize = AtomicUsize::new(0);

    fn guard_probes() -> &'static Mutex<Vec<Weak<()>>> {
        static P: OnceLock<Mutex<Vec<Weak<()>>>> = OnceLock::new();
        P.get_or_init(|| Mutex::new(Vec::new()))
    }

    pub(crate) fn on_owned_guard_created(w: Weak<()>) {
        LIVE_OWNED_STAGED_GUARDS.fetch_add(1, Ordering::SeqCst);
        guard_probes()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(w);
    }

    pub(crate) fn on_owned_guard_dropped() {
        LIVE_OWNED_STAGED_GUARDS.fetch_sub(1, Ordering::SeqCst);
    }

    pub(crate) fn reset_owned_guard_tracking() {
        guard_probes()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        DROPPED_CLEANED.store(0, Ordering::SeqCst);
        DROPPED_PRESERVED.store(0, Ordering::SeqCst);
    }

    pub(crate) fn live_guard_probes() -> usize {
        guard_probes()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|w| w.upgrade().is_some())
            .count()
    }

    pub(crate) fn recorded_guard_probes() -> usize {
        guard_probes()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    #[derive(Default)]
    struct State {
        during_stage_tmp_write: Option<SyncHook>,
        after_abandoned_check_before_worker_return: Option<SyncHook>,
        panic_in_stage_worker: bool,
        before_staged_hash: Option<SyncHook>,
        after_staged_hash_before_publish: Option<SyncHook>,
        before_journal_replace: Option<SyncHook>,
        before_journal_cleanup: Option<SyncHook>,
        after_replay_read_lstat: Option<SyncHook>,
        after_replay_read_open: Option<SyncHook>,
    }

    fn state() -> &'static Mutex<State> {
        static S: OnceLock<Mutex<State>> = OnceLock::new();
        S.get_or_init(|| Mutex::new(State::default()))
    }

    pub(crate) fn clear() {
        *state().lock().unwrap_or_else(|e| e.into_inner()) = State::default();
    }

    pub(crate) fn set_after_abandoned_check_before_worker_return(
        f: impl FnOnce() + Send + 'static,
    ) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_abandoned_check_before_worker_return = Some(Box::new(f));
    }

    pub(crate) fn hit_after_abandoned_check_before_worker_return() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_abandoned_check_before_worker_return
            .take();
        if let Some(f) = f {
            f();
        }
    }

    pub(crate) fn arm_panic_in_stage_worker() {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .panic_in_stage_worker = true;
    }

    pub(crate) fn maybe_panic_in_stage_worker() {
        let should_panic = {
            let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut s.panic_in_stage_worker, false)
        };
        if should_panic {
            panic!("test-only injected stage worker panic");
        }
    }

    pub(crate) fn set_during_stage_tmp_write(f: impl FnOnce() + Send + 'static) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .during_stage_tmp_write = Some(Box::new(f));
    }

    pub(crate) fn hit_during_stage_tmp_write() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .during_stage_tmp_write
            .take();
        if let Some(f) = f {
            f();
        }
    }

    pub(crate) fn set_before_staged_hash(f: impl FnOnce() + Send + 'static) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_staged_hash = Some(Box::new(f));
    }

    pub(crate) fn hit_before_staged_hash() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_staged_hash
            .take();
        if let Some(f) = f {
            f();
        }
    }

    pub(crate) fn set_after_staged_hash_before_publish(f: impl FnOnce() + Send + 'static) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_staged_hash_before_publish = Some(Box::new(f));
    }

    pub(crate) fn hit_after_staged_hash_before_publish() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_staged_hash_before_publish
            .take();
        if let Some(f) = f {
            f();
        }
    }

    pub(crate) fn set_before_journal_replace(f: impl FnOnce() + Send + 'static) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_journal_replace = Some(Box::new(f));
    }

    pub(crate) fn hit_before_journal_replace() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_journal_replace
            .take();
        if let Some(f) = f {
            f();
        }
    }

    pub(crate) fn set_before_journal_cleanup(f: impl FnOnce() + Send + 'static) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_journal_cleanup = Some(Box::new(f));
    }

    pub(crate) fn hit_before_journal_cleanup() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .before_journal_cleanup
            .take();
        if let Some(f) = f {
            f();
        }
    }

    #[cfg(unix)]
    pub(crate) fn set_after_replay_read_lstat(f: impl FnOnce() + Send + 'static) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_replay_read_lstat = Some(Box::new(f));
    }

    pub(crate) fn hit_after_replay_read_lstat() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_replay_read_lstat
            .take();
        if let Some(f) = f {
            f();
        }
    }

    #[cfg(unix)]
    pub(crate) fn set_after_replay_read_open(f: impl FnOnce() + Send + 'static) {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_replay_read_open = Some(Box::new(f));
    }

    pub(crate) fn hit_after_replay_read_open() {
        let f = state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .after_replay_read_open
            .take();
        if let Some(f) = f {
            f();
        }
    }
}

#[cfg(all(test, unix))]
mod b2_race_tests {
    use super::*;
    use std::sync::{Arc, Barrier, Mutex};

    static HOOK_LOCK: Mutex<()> = Mutex::new(());

    fn temp_data(label: &str) -> (PathBuf, PathBuf) {
        let data = std::env::temp_dir().join(format!(
            "osu_b2_race_{label}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let replays = data.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        (data, replays)
    }

    #[test]
    fn b2_23_replace_and_symlink_swap_detected_deterministically() {
        let _guard = HOOK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        test_hooks::clear();

        // Replace regular file between lstat and open
        let (data, replays) = temp_data("swap_before_open");
        let path = replays.join("1.osr");
        let payload = b"original-replay-bytes";
        let hash = osu_aio_core::auth::sha256_hex(payload);
        std::fs::write(&path, payload).unwrap();

        let b1 = Arc::new(Barrier::new(2));
        let b2 = Arc::new(Barrier::new(2));
        let (b1c, b2c) = (b1.clone(), b2.clone());
        test_hooks::set_after_replay_read_lstat(move || {
            b1c.wait();
            b2c.wait();
        });
        let p_swap = path.clone();
        let tmp = replays.join("1.osr.new");
        let mutator = std::thread::spawn(move || {
            b1.wait();
            std::fs::write(&tmp, b"replaced-bytes").unwrap();
            std::fs::rename(&tmp, &p_swap).unwrap();
            b2.wait();
        });
        let res = read_verified_replay_bytes_sync(data.to_str().unwrap(), 1, Some(&hash));
        mutator.join().unwrap();
        assert!(
            matches!(res, Err(ReplayReadError::UnsafeTarget)),
            "got {res:?}"
        );
        let _ = std::fs::remove_dir_all(&data);

        // Swap to symlink between lstat and open (caught by O_NOFOLLOW / ELOOP)
        let (data, replays) = temp_data("symlink_before_open");
        let path = replays.join("2.osr");
        let sentinel = data.join("sentinel.bin");
        std::fs::write(&sentinel, b"SECRET").unwrap();
        std::fs::write(&path, payload).unwrap();

        let b1 = Arc::new(Barrier::new(2));
        let b2 = Arc::new(Barrier::new(2));
        let (b1c, b2c) = (b1.clone(), b2.clone());
        test_hooks::set_after_replay_read_lstat(move || {
            b1c.wait();
            b2c.wait();
        });
        let p_swap = path.clone();
        let s_clone = sentinel.clone();
        let mutator = std::thread::spawn(move || {
            b1.wait();
            std::fs::remove_file(&p_swap).unwrap();
            std::os::unix::fs::symlink(&s_clone, &p_swap).unwrap();
            b2.wait();
        });
        let res = read_verified_replay_bytes_sync(data.to_str().unwrap(), 2, None);
        mutator.join().unwrap();
        assert!(
            matches!(res, Err(ReplayReadError::UnsafeTarget)),
            "got {res:?}"
        );
        let _ = std::fs::remove_dir_all(&data);

        // Replace file after open before post-read check
        let (data, replays) = temp_data("swap_after_open");
        let path = replays.join("3.osr");
        std::fs::write(&path, payload).unwrap();

        let b1 = Arc::new(Barrier::new(2));
        let b2 = Arc::new(Barrier::new(2));
        let (b1c, b2c) = (b1.clone(), b2.clone());
        test_hooks::set_after_replay_read_open(move || {
            b1c.wait();
            b2c.wait();
        });
        let p_swap = path.clone();
        let tmp = replays.join("3.osr.new");
        let mutator = std::thread::spawn(move || {
            b1.wait();
            std::fs::write(&tmp, payload).unwrap();
            std::fs::rename(&tmp, &p_swap).unwrap();
            b2.wait();
        });
        let res = read_verified_replay_bytes_sync(data.to_str().unwrap(), 3, Some(&hash));
        mutator.join().unwrap();
        assert!(
            matches!(res, Err(ReplayReadError::UnsafeTarget)),
            "got {res:?}"
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn b2_24_25_truncation_and_growth_detected_deterministically() {
        let _guard = HOOK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        test_hooks::clear();

        // B2-24: truncation after open (both legacy NULL and hashed)
        for hashed in [false, true] {
            let (data, replays) = temp_data("truncate");
            let path = replays.join("10.osr");
            let payload = b"0123456789abcdef0123456789abcdef";
            let hash = osu_aio_core::auth::sha256_hex(payload);
            std::fs::write(&path, payload).unwrap();

            let b1 = Arc::new(Barrier::new(2));
            let b2 = Arc::new(Barrier::new(2));
            let (b1c, b2c) = (b1.clone(), b2.clone());
            test_hooks::set_after_replay_read_open(move || {
                b1c.wait();
                b2c.wait();
            });
            let p_mut = path.clone();
            let mutator = std::thread::spawn(move || {
                b1.wait();
                let f = OpenOptions::new().write(true).open(&p_mut).unwrap();
                f.set_len(8).unwrap();
                b2.wait();
            });
            let res = read_verified_replay_bytes_sync(
                data.to_str().unwrap(),
                10,
                hashed.then_some(hash.as_str()),
            );
            mutator.join().unwrap();
            assert!(
                matches!(res, Err(ReplayReadError::UnsafeTarget)),
                "hashed={hashed} got {res:?}"
            );
            let _ = std::fs::remove_dir_all(&data);
        }

        // B2-25a: growth within limit after open -> UnsafeTarget
        let (data, replays) = temp_data("grow_small");
        let path = replays.join("11.osr");
        std::fs::write(&path, b"short").unwrap();
        let b1 = Arc::new(Barrier::new(2));
        let b2 = Arc::new(Barrier::new(2));
        let (b1c, b2c) = (b1.clone(), b2.clone());
        test_hooks::set_after_replay_read_open(move || {
            b1c.wait();
            b2c.wait();
        });
        let p_mut = path.clone();
        let mutator = std::thread::spawn(move || {
            b1.wait();
            let mut f = OpenOptions::new().append(true).open(&p_mut).unwrap();
            f.write_all(b"-grown-payload").unwrap();
            b2.wait();
        });
        let res = read_verified_replay_bytes_sync(data.to_str().unwrap(), 11, None);
        mutator.join().unwrap();
        assert!(
            matches!(res, Err(ReplayReadError::UnsafeTarget)),
            "got {res:?}"
        );
        let _ = std::fs::remove_dir_all(&data);

        // B2-25b: growth beyond MAX_REPLAY_BYTES after open -> TooLarge
        let (data, replays) = temp_data("grow_over");
        let path = replays.join("12.osr");
        std::fs::write(&path, b"small").unwrap();
        let b1 = Arc::new(Barrier::new(2));
        let b2 = Arc::new(Barrier::new(2));
        let (b1c, b2c) = (b1.clone(), b2.clone());
        test_hooks::set_after_replay_read_open(move || {
            b1c.wait();
            b2c.wait();
        });
        let p_mut = path.clone();
        let mutator = std::thread::spawn(move || {
            b1.wait();
            let f = OpenOptions::new().write(true).open(&p_mut).unwrap();
            f.set_len(MAX_REPLAY_BYTES + 1).unwrap();
            b2.wait();
        });
        let res = read_verified_replay_bytes_sync(data.to_str().unwrap(), 12, None);
        mutator.join().unwrap();
        assert!(matches!(res, Err(ReplayReadError::TooLarge)), "got {res:?}");
        let _ = std::fs::remove_dir_all(&data);
    }
}
