"""Online SQLite snapshots and offline, reversible restores for the default layout."""
import argparse
import contextlib
import fcntl
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import sys
import tarfile
import tempfile
import time

DB = "osu_aio.db"
CONFIG = "config.toml"
MEDIA = ("replays", "avatars", "banners")
# Archives every snapshot must contain. `banners.tar.gz` is deliberately
# optional so snapshot-v1 backups taken before profile banners existed
# (replays + avatars only) still restore and prune exactly as before;
# restoring one preserves the current banners directory.
REQUIRED_MEDIA = ("replays", "avatars")
OPTIONAL_ARCHIVES = {"banners.tar.gz"}
SIDECARS = tuple(DB + suffix for suffix in ("-wal", "-shm", "-journal"))
TARGETS = (DB, *SIDECARS, *MEDIA, CONFIG)
FORMAT = "osu-rustmambo-snapshot-v1\n"
MANIFEST = "SHA256SUMS"
REQUIRED = {DB, "FORMAT", MANIFEST, *(name + ".tar.gz" for name in REQUIRED_MEDIA)}
ALLOWED = REQUIRED | {CONFIG} | OPTIONAL_ARCHIVES


@contextlib.contextmanager
def exclusive(root):
    """Serialize the scripts without writing lock files into application data."""
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


def check_db(path):
    # Check a standalone snapshot, never a live database or its WAL.
    uri = path.resolve().as_uri() + "?mode=ro&immutable=1"
    with contextlib.closing(sqlite3.connect(uri, uri=True)) as db:
        if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
            raise ValueError("SQLite integrity check failed")
        for table in ("users", "beatmaps", "scores"):
            db.execute(f"SELECT 1 FROM {table} LIMIT 1")


def copy_db(source, dest):
    if not source.is_file() or source.stat().st_size == 0:
        raise ValueError("Missing or empty database")
    uri = source.resolve().as_uri() + "?mode=ro"
    with contextlib.closing(sqlite3.connect(uri, uri=True)) as src, \
            contextlib.closing(sqlite3.connect(dest)) as dst:
        src.backup(dst)
    check_db(dest)


def checksums(folder):
    lines = []
    for path in sorted(folder.iterdir()):
        if path.name == MANIFEST:
            continue
        if path.is_symlink() or not path.is_file():
            raise ValueError("Unexpected snapshot entry")
        digest = hashlib.sha256()
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(block)
        lines.append(f"{digest.hexdigest()}  {path.name}\n")
    return "".join(lines)


def _media_files(source):
    if not source.exists():
        return set()
    return {str(p.relative_to(source)) for p in source.rglob("*")
            if p.is_file() and not p.name.endswith(".tmp")}


def pack(source, dest):
    # Consistency: if files appear/move during packing (replay finalization
    # .staging -> replays/), repack bounded times; never report success
    # with a set that changed underneath us.
    for _attempt in range(4):
        before = _media_files(source)
        try:
            _pack_once(source, dest)
        except FileNotFoundError:
            continue
        if _media_files(source) == before:
            return
    raise RuntimeError("media changed during snapshot; retry backup")


def _pack_once(source, dest):
    # Always write every media archive. An empty directory is meaningful on restore.
    with tarfile.open(dest, "w:gz", dereference=True) as tar:
        if not source.exists():
            return
        if source.is_symlink() or not source.is_dir():
            raise ValueError("Expected media directory")
        tar.add(source, arcname=source.name, recursive=False)
        for path in source.rglob("*"):
            if path.name.endswith(".tmp"):
                continue
            if path.is_symlink():
                raise ValueError("Unexpected link in media")
            if path.is_file():
                tar.add(path, arcname=str(path.relative_to(source.parent)), recursive=False)


def unpack(archive, dest):
    dest.mkdir()
    # Only materialize regular files inside the intended media tree.
    with gzip.open(archive, "rb") as stream:
        with tarfile.open(fileobj=stream, mode="r|") as tar:
            for member in tar:
                path = Path(member.name)
                if not path.parts or path.parts[0] != dest.name or ".." in path.parts:
                    raise ValueError("Unexpected archive path")
                if member.isdir():
                    continue
                if not member.isfile() or len(path.parts) < 2:
                    raise ValueError("Unexpected archive member")
                if path.name.endswith(".tmp"):
                    continue
                target = dest.parent / path
                target.parent.mkdir(parents=True, exist_ok=True)
                with tar.extractfile(member) as src, target.open("xb") as out:
                    shutil.copyfileobj(src, out)
        # tar can stop at its end marker before gzip has verified the trailer.
        while stream.read(1024 * 1024):
            pass


def prune(root):
    cutoff = time.time() - 14 * 86400
    for path in root.iterdir():
        if not re.fullmatch(r"[0-9]{8}-[0-9]{6}", path.name):
            continue
        if path.is_symlink() or not path.is_dir() or path.stat().st_mtime >= cutoff:
            continue
        # Leave legacy snapshots, links and directories with unrelated contents alone.
        entries = list(path.iterdir())
        names = {p.name for p in entries}
        if not REQUIRED <= names <= ALLOWED:
            continue
        if any(p.is_symlink() or not p.is_file() for p in entries):
            continue
        if (path / "FORMAT").read_bytes() == FORMAT.encode():
            shutil.rmtree(path)


def _required_replays(db_path):
    # Keep SQLite sidecars out of the snapshot, even on copy/open failures.
    with tempfile.TemporaryDirectory(prefix="coverage-") as folder:
        copied = Path(folder) / "snapshot.db"
        shutil.copyfile(db_path, copied)
        with contextlib.closing(sqlite3.connect(copied)) as db:
            cols = {r[1] for r in db.execute("PRAGMA table_info(scores)")}
            if "replay_hash" not in cols:
                return {}
            return {f"{score_id}.osr": expected for score_id, expected in db.execute(
                "SELECT id, replay_hash FROM scores WHERE status>0 AND replay_hash IS NOT NULL"
            )}


def _replay_digest(src):
    digest = hashlib.sha256()
    for block in iter(lambda: src.read(1024 * 1024), b""):
        digest.update(block)
    return digest.hexdigest()


def _archive_replays(archive, required):
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar:
            path = Path(member.name)
            # Startup recovery uses read_dir, not a recursive search.
            final = path.parent == Path("replays") and path.name in required
            staged = path.parent == Path("replays/.staging") and path.suffix == ".staged"
            if not (final or staged):
                continue
            if not member.isfile():
                raise RuntimeError("invalid replay archive entry")
            with tar.extractfile(member) as src:
                yield path.name, _replay_digest(src)


def _preserved_replays(root, required):
    # Legacy snapshots without a replay archive keep the target media in place.
    if root is None:
        return
    staging = root / ".staging"
    for folder in (root.parent, root, staging):
        if folder.is_symlink() or (folder.exists() and not folder.is_dir()):
            raise RuntimeError("invalid preserved replay directory")
    for name in required:
        path = root / name
        if path.is_symlink() or (path.exists() and not path.is_file()):
            raise RuntimeError("invalid preserved replay destination")
        if path.is_file():
            with path.open("rb") as src:
                yield name, _replay_digest(src)
    if staging.is_dir():
        for path in staging.iterdir():
            if path.suffix == ".staged" and not path.is_symlink() and path.is_file():
                with path.open("rb") as src:
                    yield path.name, _replay_digest(src)


def verify_replay_coverage(db_path, archive, *, preserved=None):
    """Verify the media that will actually exist after restore, before publishing or swapping."""
    required = _required_replays(db_path)
    if not required:
        return
    files = (_archive_replays(archive, required) if archive is not None
             else _preserved_replays(preserved, required))
    finalized = {}
    staged = set()
    for name, digest in files:
        if name in required:
            if name in finalized:
                raise RuntimeError("duplicate replay destination")
            finalized[name] = digest
        else:
            staged.add(digest)
    # A conflicting final file cannot be replaced by startup recovery.
    missing = [name for name, expected in required.items()
               if (finalized[name] != expected if name in finalized else expected not in staged)]
    if missing:
        raise RuntimeError(f"snapshot incomplete: missing/corrupt required replay for scores {missing[:10]}")


def backup(root, backups):
    if (root / "data").resolve() in (backups.resolve(), *backups.resolve().parents):
        raise ValueError("Backup destination must be outside the data directory")
    backups.mkdir(parents=True, exist_ok=True)
    with exclusive(root), exclusive(backups):
        stamp = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
        dest = backups / stamp
        if dest.exists() or dest.is_symlink():
            raise FileExistsError("Snapshot already exists for this second")
        with tempfile.TemporaryDirectory(dir=backups, prefix=".pending-") as tmp:
            stage = Path(tmp)
            copy_db(root / "data" / DB, stage / DB)
            for name in MEDIA:
                pack(root / "data" / name, stage / (name + ".tar.gz"))
            if (root / CONFIG).is_file():
                shutil.copyfile(root / CONFIG, stage / CONFIG)
            verify_replay_coverage(stage / DB, stage / "replays.tar.gz")
            (stage / "FORMAT").write_text(FORMAT)
            (stage / MANIFEST).write_text(checksums(stage))
            stage.rename(dest)
        prune(backups)
    print(f"Backup completed (mode 700/600): {dest}")


def prepare(source, stage, *, preserved_replays=None):
    if not source.is_dir() or not (source / DB).is_file():
        raise ValueError("Snapshot database required")
    if any(p.is_symlink() for p in source.iterdir()):
        raise ValueError("Unexpected link in snapshot")
    if (source / "FORMAT").exists() or (source / MANIFEST).exists():
        if (source / "FORMAT").read_text() != FORMAT:
            raise ValueError("Unknown snapshot format")
        if (source / MANIFEST).read_text() != checksums(source):
            raise ValueError("Snapshot checksum mismatch")
        if not REQUIRED <= {p.name for p in source.iterdir()} <= ALLOWED:
            raise ValueError("Unexpected snapshot contents")
    else:
        print("Legacy backup without checksums. Missing media will be preserved.", file=sys.stderr)
    shutil.copyfile(source / DB, stage / DB)
    check_db(stage / DB)
    replays = source / "replays.tar.gz"
    if replays.exists():
        verify_replay_coverage(stage / DB, replays)
    else:
        verify_replay_coverage(stage / DB, None, preserved=preserved_replays)
    # Missing sidecars in the staged tree mean stale sidecars must be moved away.
    names = [DB, *SIDECARS]
    for name in MEDIA:
        archive = source / (name + ".tar.gz")
        if archive.exists():
            unpack(archive, stage / name)
            names.append(name)
    if (source / CONFIG).exists():
        shutil.copyfile(source / CONFIG, stage / CONFIG)
        names.append(CONFIG)
    return names


def swap(root, stage, names):
    """Keep originals on the same filesystem. Undo completed renames in reverse order."""
    data = root / "data"
    rollback = root / "rollback"
    if data.is_symlink() or rollback.is_symlink():
        raise ValueError("Expected local data and rollback directories")
    data.mkdir(exist_ok=True)
    rollback.mkdir(exist_ok=True)
    targets = {key: (root if key == CONFIG else data) / key for key in names}
    if any(p.is_symlink() for p in targets.values()):
        raise ValueError("Unexpected link in restore target")
    saved = Path(tempfile.mkdtemp(dir=rollback, prefix="restore-"))
    moves = []

    def move(src, dst):
        src.rename(dst)
        moves.append((src, dst))

    try:
        present = [key for key, path in targets.items() if path.exists()]
        for key, path in targets.items():
            if key in present:
                move(path, saved / key)
            if (stage / key).exists():
                move(stage / key, path)
        (saved / "state.json").write_text(json.dumps({"names": names, "present": present}))
    except BaseException:
        try:
            for src, dst in reversed(moves):
                dst.rename(src)
        except OSError:
            print(f"Automatic rollback incomplete. Preserve {saved} for recovery.", file=sys.stderr)
            raise
        shutil.rmtree(saved)
        raise
    return saved


def restore(source, root):
    root.mkdir(parents=True, exist_ok=True)
    with exclusive(root), tempfile.TemporaryDirectory(dir=root, prefix=".staging-") as tmp:
        stage = Path(tmp)
        names = prepare(source, stage, preserved_replays=root / "data" / "replays")
        saved = swap(root, stage, names)
    print(f"Restore complete (SQLite integrity=ok). Rollback checkpoint: {saved}")


def undo(saved):
    saved = saved.resolve(strict=True)
    if saved.parent.name != "rollback" or not saved.name.startswith("restore-"):
        raise ValueError("Expected a restore checkpoint")
    root = saved.parent.parent
    with exclusive(root):
        state = json.loads((saved / "state.json").read_text())
        names = state["names"]
        if not set(names) <= set(TARGETS) or not {DB, *SIDECARS} <= set(names):
            raise ValueError("Invalid checkpoint")
        if any(p.is_symlink() for p in saved.iterdir()) or (
            {p.name for p in saved.iterdir()} != {"state.json", *state["present"]}
        ):
            raise ValueError("Incomplete checkpoint")
        previous = swap(root, saved, names)
        (saved / "state.json").unlink()
        saved.rmdir()
    print(f"Rollback complete. Displaced files saved in: {previous}")


def main():
    os.umask(0o077)
    root = Path(__file__).resolve().parent.parent
    if sys.argv[1:] == ["backup"]:
        backup(root, Path(os.environ.get("BACKUP_DIR") or "backups"))
        return
    parser = argparse.ArgumentParser(prog="restore.sh", description="Offline restore only")
    parser.add_argument("--rollback", action="store_true")
    parser.add_argument("source", type=Path)
    parser.add_argument("target", type=Path, nargs="?")
    args = parser.parse_args(sys.argv[2:])
    if args.rollback:
        if args.target:
            parser.error("Rollback uses the checkpoint's original target")
        undo(args.source)
    else:
        restore(args.source.resolve(), (args.target or root).resolve())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, sqlite3.Error, tarfile.TarError, EOFError) as error:
        sys.exit(f"Snapshot operation failed: {error}")
