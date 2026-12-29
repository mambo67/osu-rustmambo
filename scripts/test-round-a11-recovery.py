#!/usr/bin/env python3
"""Permanent Round A.1.1 (H1) startup recovery error handling & permission-denied runtime tests.

Usage:
  python3 -B scripts/test-round-a11-recovery.py <binary>
"""
import hashlib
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
        except OSError:
            time.sleep(0.1)
    proc.kill()
    proc.wait(timeout=10)
    raise RuntimeError("server health timed out")


def stop(proc) -> str:
    assert proc.poll() is None, "process died before graceful shutdown"
    proc.send_signal(signal.SIGTERM)
    out, _ = proc.communicate(timeout=20)
    text = out.decode(errors="replace")
    assert proc.returncode == 0, f"nonzero shutdown rc={proc.returncode}: {text[-2000:]}"
    return text


def init_db_and_score(binary: Path, root: Path, data: Path, payload: bytes, md5: str) -> tuple[int, str]:
    data.mkdir(parents=True, exist_ok=True)
    proc, _ = boot(binary, root, data)
    stop(proc)
    h = sha256(payload)
    db = sqlite3.connect(data / "osu_aio.db")
    try:
        db.execute(
            "INSERT INTO users(id,username,safe_name,password_hash,email) "
            "VALUES(2,'p2','p2','x','p2@example.invalid')"
        )
        cur = db.execute(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,"
            "count_50,count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,"
            "verification_status,replay_hash) "
            "VALUES(2,?,0,1000,10,10,0,0,0,0,0,1,0,'X',100.0,10.0,2,'simulated_verified',?)",
            (md5, h),
        )
        db.commit()
        return cur.lastrowid, h
    finally:
        db.close()


def has_recovery_warning(log: str) -> bool:
    for line in log.splitlines():
        upper = line.upper()
        if ("WARN" in upper or "ERROR" in upper) and (
            "REPLAY RECOVERY" in upper or "STAGING" in upper or "PERMISSION" in upper
        ):
            return True
    return False


def run_case(name: str, fn):
    try:
        fn()
        print(f"{name}: PASS", flush=True)
        return None
    except Exception as exc:
        print(f"{name}: FAIL | {type(exc).__name__}: {exc}", flush=True)
        return f"{name}: {exc}"


def case_h1_18_staging_chmod_000_logs_and_recovers(binary: Path):
    if os.geteuid() == 0:
        raise RuntimeError("cannot verify chmod 000 permission denial as root")
    with tempfile.TemporaryDirectory(prefix="h1-18-stg-") as td:
        root = Path(td)
        data = root / "data"
        payload = b"SYNTH-H1-18-STAGING-PERM"
        sid, h = init_db_and_score(binary, root, data, payload, "a" * 32)
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        staged = staging / f"{h}.staged"
        journal = staging / f"{sid}.pending"
        staged.write_bytes(payload)
        journal.write_text(staged.name)
        try:
            os.chmod(staging, 0o000)
            proc, port = boot(binary, root, data)
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health", timeout=2) as r:
                assert r.status == 200
            log = stop(proc)
        finally:
            os.chmod(staging, 0o700)
        assert journal.is_file(), "H1-18: pending journal disappeared during permission denied"
        assert staged.is_file(), "H1-18: staged payload disappeared during permission denied"
        assert not (rep / f"{sid}.osr").exists(), "H1-18: unexpected .osr published while unreadable"
        assert has_recovery_warning(log), (
            f"H1-18: expected WARN/ERROR recovery log when .staging chmod 000; got:\n{log[-1200:]}"
        )
        # Restore permissions and restart: must recover automatically (H1-16) and stay idempotent x3 (H1-17)
        for i in range(4):
            proc, _ = boot(binary, root, data)
            log2 = stop(proc)
            assert (rep / f"{sid}.osr").read_bytes() == payload, f"H1-16/17 restart {i} missing replay"
            assert not journal.exists(), f"H1-16/17 restart {i} journal still exists"
            assert not staged.exists(), f"H1-16/17 restart {i} staged still exists"
            if i >= 1:
                assert not has_recovery_warning(log2), (
                    f"H1-17 restart {i} emitted unexpected warning:\n{log2[-800:]}"
                )


def case_h1_05_replays_chmod_000_logs_and_recovers(binary: Path):
    if os.geteuid() == 0:
        raise RuntimeError("cannot verify chmod 000 permission denial as root")
    with tempfile.TemporaryDirectory(prefix="h1-05-rep-") as td:
        root = Path(td)
        data = root / "data"
        payload = b"SYNTH-H1-05-REPLAYS-PERM"
        sid, h = init_db_and_score(binary, root, data, payload, "b" * 32)
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        staged = staging / f"{h}.staged"
        journal = staging / f"{sid}.pending"
        staged.write_bytes(payload)
        journal.write_text(staged.name)
        try:
            os.chmod(rep, 0o000)
            proc, _ = boot(binary, root, data)
            log = stop(proc)
        finally:
            os.chmod(rep, 0o700)
        assert journal.is_file() and staged.is_file()
        assert has_recovery_warning(log), (
            f"H1-05: expected WARN/ERROR recovery log when replays chmod 000; got:\n{log[-1200:]}"
        )
        proc, _ = boot(binary, root, data)
        stop(proc)
        assert (rep / f"{sid}.osr").read_bytes() == payload
        assert not journal.exists() and not staged.exists()


def case_h1_01_02_03_fresh_install_no_false_warning(binary: Path):
    with tempfile.TemporaryDirectory(prefix="h1-fresh-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        # H1-01: no replays dir
        proc, _ = boot(binary, root, data)
        log1 = stop(proc)
        assert not has_recovery_warning(log1), f"H1-01 false warning:\n{log1}"
        # H1-02: replays exists, no .staging
        (data / "replays").mkdir(parents=True, exist_ok=True)
        proc, _ = boot(binary, root, data)
        log2 = stop(proc)
        assert not has_recovery_warning(log2), f"H1-02 false warning:\n{log2}"
        # H1-03: empty .staging
        (data / "replays/.staging").mkdir(parents=True, exist_ok=True)
        proc, _ = boot(binary, root, data)
        log3 = stop(proc)
        assert not has_recovery_warning(log3), f"H1-03 false warning:\n{log3}"


def case_h1_13_cleanup_denied_logs_warning(binary: Path):
    if os.geteuid() == 0:
        raise RuntimeError("cannot verify chmod 0500 permission denial as root")
    with tempfile.TemporaryDirectory(prefix="h1-13-cln-") as td:
        root = Path(td)
        data = root / "data"
        payload = b"SYNTH-H1-13-CLEANUP-DENIED"
        sid, h = init_db_and_score(binary, root, data, payload, "c" * 32)
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True)
        (rep / f"{sid}.osr").write_bytes(payload)
        journal = staging / f"{sid}.pending"
        journal.write_text(f"{h}.staged")
        try:
            os.chmod(staging, 0o500)
            proc, _ = boot(binary, root, data)
            log = stop(proc)
        finally:
            os.chmod(staging, 0o700)
        assert journal.is_file(), "H1-13: journal should remain when cleanup denied"
        assert has_recovery_warning(log), f"H1-13: expected WARN/ERROR on cleanup failure:\n{log[-1200:]}"


def case_f1_01_journal_hash_mismatch_preserved(binary: Path):
    with tempfile.TemporaryDirectory(prefix="f1-01-mismatch-") as td:
        root = Path(td)
        data = root / "data"
        payload = b"SYNTH-F1-01-VALID-DEST"
        bad_payload = b"SYNTH-F1-01-OTHER-BAD-STAGED"
        sid, h = init_db_and_score(binary, root, data, payload, "d" * 32)
        rep = data / "replays"
        staging = rep / ".staging"
        staging.mkdir(parents=True, exist_ok=True)
        dest = rep / f"{sid}.osr"
        dest.write_bytes(payload)
        bad_staged = staging / "other-bad.staged"
        bad_staged.write_bytes(bad_payload)
        journal = staging / f"{sid}.pending"
        journal.write_text("other-bad.staged")
        logs = []
        for r in range(3):
            proc, port = boot(binary, root, data)
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health", timeout=2) as resp:
                assert resp.status == 200
            logs.append(stop(proc))
            dest_ok = dest.is_file() and sha256(dest.read_bytes()) == h
            journal_exists = journal.is_file()
            staged_exists = bad_staged.is_file()
            print(
                f"F1_01_RESTART_{r}: dest_ok={dest_ok} journal_exists={journal_exists} "
                f"staged_exists={staged_exists}",
                flush=True,
            )
            assert dest_ok, f"F1-01 restart {r}: destination replay corrupted or missing"
            assert journal_exists, f"F1-01 restart {r}: mismatched pending journal was deleted!"
            assert staged_exists, f"F1-01 restart {r}: referenced mismatched staged file was deleted!"
        assert has_recovery_warning(logs[0]), (
            f"F1-01: expected WARN/ERROR recovery log on journal hash mismatch; got:\n{logs[0][-1200:]}"
        )


def main():
    if len(sys.argv) < 2:
        sys.exit("Usage: test-round-a11-recovery.py <binary> [--case NAME]")
    binary = Path(sys.argv[1]).resolve()
    only_case = ""
    if "--case" in sys.argv:
        idx = sys.argv.index("--case")
        only_case = sys.argv[idx + 1]
    all_cases = [
        ("H1_01_02_03_FRESH_INSTALL", case_h1_01_02_03_fresh_install_no_false_warning),
        ("H1_18_STAGING_CHMOD_000", case_h1_18_staging_chmod_000_logs_and_recovers),
        ("H1_05_REPLAYS_CHMOD_000", case_h1_05_replays_chmod_000_logs_and_recovers),
        ("H1_13_CLEANUP_DENIED", case_h1_13_cleanup_denied_logs_warning),
        ("F1_01_18_JOURNAL_HASH_MISMATCH_RUNTIME", case_f1_01_journal_hash_mismatch_preserved),
    ]
    if only_case:
        all_cases = [(n, fn) for n, fn in all_cases if only_case in n]
        assert all_cases, f"no matching case for {only_case}"
    failures = []
    for name, fn in all_cases:
        err = run_case(name, lambda f=fn: f(binary))
        if err:
            failures.append(err)
    print(f"SUMMARY: {len(failures)} failed", flush=True)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
