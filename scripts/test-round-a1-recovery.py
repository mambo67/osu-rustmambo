#!/usr/bin/env python3
"""Permanent Round A.1 (A3) replay journal & crash-recovery tests against a release binary.

Usage:
  python3 -B scripts/test-round-a1-recovery.py <binary> [--stress N]
"""
import contextlib
import hashlib
import io
import os
from pathlib import Path
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
if not __debug__:
    sys.exit(
        "Refusing optimized Python: this test harness relies on assertions "
        "(run without -O/-OO/PYTHONOPTIMIZE)"
    )
import tempfile
import time
import urllib.request

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import snapshot  # noqa: E402


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def boot(binary: Path, root: Path, data: Path):
    port = free_port()
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(root),
        "TMPDIR": str(root),
        "OSU_HOST": "127.0.0.1",
        "OSU_PORT": str(port),
        "OSU_DATA_DIR": str(data),
        "OSU_DOMAIN": "localhost",
    }
    proc = subprocess.Popen(
        [str(binary.resolve())],
        cwd=root,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    deadline = time.time() + 30
    while time.time() < deadline:
        if proc.poll() is not None:
            out = proc.stdout.read().decode(errors="replace") if proc.stdout else ""
            raise RuntimeError(f"server exited early rc={proc.returncode}: {out[-2000:]}")
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health", timeout=2) as r:
                if r.status == 200:
                    return proc, port
        except Exception:
            time.sleep(0.15)
    proc.kill()
    raise RuntimeError("server health timed out")


def stop(proc):
    assert proc.poll() is None, "process died before shutdown"
    proc.send_signal(signal.SIGTERM)
    out, _ = proc.communicate(timeout=20)
    assert proc.returncode == 0, out.decode(errors="replace")[-2000:]
    return out.decode(errors="replace")


def init_db(binary: Path, root: Path, data: Path):
    data.mkdir(parents=True, exist_ok=True)
    proc, _ = boot(binary, root, data)
    stop(proc)
    db_path = data / "osu_aio.db"
    db = sqlite3.connect(db_path)
    db.execute(
        "INSERT INTO users(id,username,safe_name,password_hash,email) VALUES(2,'p2','p2','x','p2@example.invalid')"
    )
    db.commit()
    return db


def insert_score(db, md5: str, mods: int, status: int, rhash: str | None) -> int:
    cur = db.execute(
        "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,"
        "count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status,replay_hash) "
        "VALUES(2,?,0,1000,10,10,0,0,0,0,0,1,?,'X',100.0,10.0,?,'simulated_verified',?)",
        (md5, mods, status, rhash),
    )
    db.commit()
    return cur.lastrowid


def run_case(name, fn):
    try:
        fn()
        print(f"{name}: PASS", flush=True)
        return None
    except Exception as exc:
        print(f"{name}: FAIL | {exc}", flush=True)
        return f"{name}: {exc}"


def case_a3_07_pending_symlink(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-07-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        payload = b"SYNTH-A3-07"
        h = sha256(payload)
        sid = insert_score(db, "a" * 32, 0, 2, h)
        db.close()
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        (rep / f"{sid}.osr").write_bytes(payload)
        sentinel = root / "sentinel-pending.txt"
        sentinel.write_text("DO-NOT-DELETE")
        journal = staging / f"{sid}.pending"
        journal.symlink_to(sentinel)
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert journal.is_symlink(), "A3-07: .pending symlink was deleted/replaced"
        assert sentinel.exists() and sentinel.read_text() == "DO-NOT-DELETE"


def case_a3_08_staged_symlink(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-08-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        payload = b"SYNTH-A3-08"
        h = sha256(payload)
        sid = insert_score(db, "b" * 32, 0, 2, h)
        db.close()
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        sentinel = root / "sentinel-staged.osr"
        sentinel.write_bytes(payload)
        (staging / f"{h}.staged").symlink_to(sentinel)
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert not (rep / f"{sid}.osr").exists(), "A3-08: .staged symlink must not be published"
        assert sentinel.read_bytes() == payload


def case_a3_09_staging_dir_symlink(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-09-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        payload = b"SYNTH-A3-09"
        h = sha256(payload)
        sid = insert_score(db, "c" * 32, 0, 2, h)
        db.close()
        rep = data / "replays"
        rep.mkdir(parents=True, exist_ok=True)
        outside = root / "outside-staging"
        outside.mkdir()
        (outside / f"{h}.staged").write_bytes(payload)
        (rep / ".staging").symlink_to(outside)
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert not (rep / f"{sid}.osr").exists(), "A3-09: startup recovery followed .staging symlink"
        assert (outside / f"{h}.staged").read_bytes() == payload, "A3-09: outside staged file was modified/deleted"


def case_a3_10_dest_symlink(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-10-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        payload = b"SYNTH-A3-10"
        h = sha256(payload)
        sid = insert_score(db, "d" * 32, 0, 2, h)
        db.close()
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        sentinel = root / "dest-sentinel.txt"
        sentinel.write_bytes(b"KEEP")
        (rep / f"{sid}.osr").symlink_to(sentinel)
        (staging / f"{h}.staged").write_bytes(payload)
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert (rep / f"{sid}.osr").is_symlink()
        assert sentinel.read_bytes() == b"KEEP"


def case_a3_11_pending_directory(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-11-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        db.close()
        jdir = data / "replays" / ".staging" / "1.pending"
        jdir.mkdir(parents=True)
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert jdir.is_dir(), "A3-11: .pending dir must remain intact"


def case_a3_12_pending_traversal(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-12-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        payload = b"SYNTH-A3-12"
        h = sha256(payload)
        sid = insert_score(db, "e" * 32, 0, 2, h)
        db.close()
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        outside = root / "escape.staged"
        outside.write_bytes(payload)
        (staging / f"{sid}.pending").write_text(str(outside))
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert not (rep / f"{sid}.osr").exists()
        assert outside.read_bytes() == payload


def case_a3_17_to_20_crash_lifecycle(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-17-20-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)

        # A3-17: staged before DB commit (0 matching scores) -> must NOT publish
        p17 = b"A3-17-UNCOMMITTED"
        h17 = sha256(p17)
        (staging / f"{h17}.staged").write_bytes(p17)

        # A3-18: committed score + staged, no .osr -> recover
        p18 = b"A3-18-COMMITTED"
        h18 = sha256(p18)
        s18 = insert_score(db, "1" * 32, 0, 2, h18)
        (staging / f"{h18}.staged").write_bytes(p18)

        # A3-19: journal + staged, no .osr -> recover & clean journal
        p19 = b"A3-19-JOURNAL"
        h19 = sha256(p19)
        s19 = insert_score(db, "2" * 32, 0, 2, h19)
        (staging / f"{h19}.staged").write_bytes(p19)
        (staging / f"{s19}.pending").write_text(f"{h19}.staged")

        # A3-20: .osr already published + leftover valid journal -> idempotent cleanup
        p20 = b"A3-20-PUBLISHED"
        h20 = sha256(p20)
        s20 = insert_score(db, "3" * 32, 0, 2, h20)
        (rep / f"{s20}.osr").write_bytes(p20)
        (staging / f"{s20}.pending").write_text(f"{h20}.staged")
        db.close()

        # A3-25: 3 consecutive restarts remain idempotent
        for _ in range(3):
            proc, _ = boot(binary, root, data)
            stop(proc)
            assert not list(rep.glob("*.osr")) or (rep / f"{s18}.osr").read_bytes() == p18
            assert (rep / f"{s19}.osr").read_bytes() == p19
            assert (rep / f"{s20}.osr").read_bytes() == p20
            assert not (staging / f"{s19}.pending").exists()
            assert not (staging / f"{s20}.pending").exists()
            assert not (staging / f"{h18}.staged").exists()
            assert not (staging / f"{h19}.staged").exists()
            # A3-17 uncommitted staged stays un-published (no bogus .osr created)
            assert len(list(rep.glob("*.osr"))) == 3


def case_a3_failed_status_must_not_publish(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-failst-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        payload = b"A3-FAILED-SCORE"
        h = sha256(payload)
        sid = insert_score(db, "4" * 32, 0, 0, h)  # status=0 (FAILED)
        db.close()
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        (staging / f"{h}.staged").write_bytes(payload)
        (staging / f"{sid}.pending").write_text(f"{h}.staged")
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert not (rep / f"{sid}.osr").exists(), "failed score must never receive published replay"
        # Even if destination exists with matching hash, a status=0 score MUST NOT clear the journal as verified!
        (rep / f"{sid}.osr").write_bytes(payload)
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert (staging / f"{sid}.pending").exists(), (
            "A3-failed-status: failed score journal was falsely marked verified and deleted"
        )


def case_a3_26_shared_40_80_and_a3_28_snapshot(binary: Path):
    with tempfile.TemporaryDirectory(prefix="a3-26-28-") as td:
        root = Path(td)
        data = root / "data"
        db = init_db(binary, root, data)
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        expected = {}
        for i in range(40):
            payload = f"A3-SHARED-PAYLOAD-{i}".encode()
            h = sha256(payload)
            for mods in (0, 128):
                sid = insert_score(db, f"{i:032x}", mods, 2, h)
                expected[sid] = h
                (staging / f"{sid}.pending").write_text(f"{h}.staged")
            (staging / f"{h}.staged").write_bytes(payload)
        db.close()
        for _ in range(3):
            proc, _ = boot(binary, root, data)
            stop(proc)
        ok = sum(
            1
            for sid, h in expected.items()
            if (rep / f"{sid}.osr").is_file() and sha256((rep / f"{sid}.osr").read_bytes()) == h
        )
        assert ok == 80, f"A3-26 expected 80/80, got {ok}"
        assert not list(staging.glob("*.pending"))
        assert not list(staging.glob("*.staged"))

        # A3-28: snapshot -> restore -> boot -> verify HTTP download
        (root / "config.toml").write_text('host="127.0.0.1"\n')
        (data / "avatars").mkdir(exist_ok=True)
        bak = root / "bak"
        with contextlib.redirect_stdout(io.StringIO()):
            snapshot.backup(root, bak)
        snap = next(p for p in bak.iterdir() if p.is_dir())
        rest = root / "restored"
        with contextlib.redirect_stdout(io.StringIO()):
            snapshot.restore(snap, rest)
        proc, port = boot(binary, rest, rest / "data")
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/replays/1", timeout=5) as r:
                assert r.status == 200
                body = r.read()
                assert body, "empty .osr download"
        finally:
            stop(proc)


def main():
    binary = Path(sys.argv[1]).resolve()
    stress_n = 0
    if "--stress" in sys.argv:
        stress_n = int(sys.argv[sys.argv.index("--stress") + 1])

    failures = []
    if stress_n > 0:
        for i in range(stress_n):
            err = run_case(f"A3_30_RECOVERY_STRESS_{i}", lambda: case_a3_17_to_20_crash_lifecycle(binary))
            if err:
                failures.append(err)
        sys.exit(1 if failures else 0)

    for name, fn in [
        ("A3_07_PENDING_SYMLINK", case_a3_07_pending_symlink),
        ("A3_08_STAGED_SYMLINK", case_a3_08_staged_symlink),
        ("A3_09_STAGING_DIR_SYMLINK", case_a3_09_staging_dir_symlink),
        ("A3_10_DEST_SYMLINK", case_a3_10_dest_symlink),
        ("A3_11_PENDING_DIRECTORY", case_a3_11_pending_directory),
        ("A3_12_PENDING_TRAVERSAL", case_a3_12_pending_traversal),
        ("A3_17_TO_20_AND_25_CRASH_LIFECYCLE", case_a3_17_to_20_crash_lifecycle),
        ("A3_FAILED_STATUS_GUARD", case_a3_failed_status_must_not_publish),
        ("A3_26_AND_28_SHARED_80_SNAPSHOT", case_a3_26_shared_40_80_and_a3_28_snapshot),
    ]:
        err = run_case(name, lambda f=fn: f(binary))
        if err:
            failures.append(err)

    print(f"SUMMARY: {len(failures)} failed", flush=True)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
