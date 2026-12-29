#!/usr/bin/env python3
"""Permanent Round A.1.1 (H4) actual child-process crash (SIGKILL) integration tests.

Uses an instrumented build (`RUSTFLAGS="--cfg osu_test_failpoints"`) for deterministic
POSIX FIFO crash-point synchronization, kills ONLY the verified direct child process,
and verifies post-crash recovery using the NORMAL (uninstrumented) release binary.

Usage:
  python3 -B scripts/test-round-a11-crash.py --instrumented <inst_bin> --normal <norm_bin> [--stress N] [--case NAME]
"""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import hashlib
import http.client
import json
import os
from pathlib import Path
import select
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
import threading
import time


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def load_fixtures(fixtures_json: str = "") -> tuple[dict[int, dict], dict[int, dict]]:
    if fixtures_json and Path(fixtures_json).is_file():
        data = json.loads(Path(fixtures_json).read_text())
        distinct = {int(k): v for k, v in data["distinct"].items()}
        shared = {int(k): v for k, v in data["shared"].items()}
        assert set(distinct) == {0, 128} and set(shared) == {0, 128}
        return distinct, shared
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", Path(__file__).resolve().parent.parent / "target"))
    runner = next(
        x
        for x in (target_dir / "debug").rglob("replay_http_fixture-*")
        if x.is_file() and os.access(x, os.X_OK)
    )
    out = subprocess.check_output(
        [str(runner), "--nocapture"],
        env=dict(os.environ, REPLAY_TEST_EXPORT="1"),
        text=True,
    )
    distinct = {}
    shared = {}
    for line in out.splitlines():
        if "FIXTURE " in line and "SHARED_REPLAY_JSON " not in line:
            x = json.loads(line.split("FIXTURE ", 1)[1])
            distinct[x["mods"]] = x
        elif "SHARED_REPLAY_JSON " in line:
            x = json.loads(line.split("SHARED_REPLAY_JSON ", 1)[1])
            shared[x["mods"]] = x
    assert set(distinct) == {0, 128}, f"unexpected distinct fixture mods: {set(distinct)}"
    assert set(shared) == {0, 128}, f"unexpected shared fixture mods: {set(shared)}"
    return distinct, shared


def http_req(port: int, method: str, path: str, body=None, headers=None, timeout=15):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        conn.request(method, path, body, headers or {})
        resp = conn.getresponse()
        return resp.status, resp.read()
    finally:
        conn.close()


def spawn_server(binary: Path, root: Path, data: Path, extra_env: dict | None = None):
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
    if extra_env:
        env.update(extra_env)
    log_path = root / f"server-{time.time_ns()}.log"
    log_file = open(log_path, "wb")
    proc = subprocess.Popen(
        [str(binary.resolve())],
        cwd=root,
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )
    deadline = time.time() + 30
    while time.time() < deadline:
        if proc.poll() is not None:
            log_file.close()
            txt = log_path.read_text(errors="replace")
            raise RuntimeError(f"server exited early rc={proc.returncode}: {txt[-2000:]}")
        try:
            st, _ = http_req(port, "GET", "/api/health", timeout=2)
            if st == 200:
                return proc, port, log_file, log_path
        except OSError:
            time.sleep(0.05)
    safe_terminate(proc, binary, root, force=True)
    log_file.close()
    raise RuntimeError("server health timed out")


def verify_child_ownership(proc: subprocess.Popen, expected_bin: Path, sandbox_root: Path):
    assert proc.poll() is None, f"child already exited rc={proc.returncode}"
    exe = Path(os.readlink(f"/proc/{proc.pid}/exe")).resolve()
    cwd = Path(os.readlink(f"/proc/{proc.pid}/cwd")).resolve()
    assert exe == expected_bin.resolve(), f"exe mismatch: {exe} != {expected_bin.resolve()}"
    assert str(cwd).startswith(str(sandbox_root.resolve())), f"cwd outside sandbox: {cwd} not under {sandbox_root}"


def safe_kill_child(proc: subprocess.Popen, expected_bin: Path, sandbox_root: Path, ack_pid: int) -> int:
    assert ack_pid == proc.pid, f"ack pid {ack_pid} != child pid {proc.pid}"
    verify_child_ownership(proc, expected_bin, sandbox_root)
    proc.send_signal(signal.SIGKILL)
    rc = proc.wait(timeout=10)
    assert rc == -signal.SIGKILL, f"expected SIGKILL (-9), got {rc}"
    return rc


def safe_terminate(proc: subprocess.Popen, expected_bin: Path, sandbox_root: Path, force=False) -> int:
    if proc.poll() is not None:
        return proc.returncode
    verify_child_ownership(proc, expected_bin, sandbox_root)
    proc.send_signal(signal.SIGKILL if force else signal.SIGTERM)
    try:
        rc = proc.wait(timeout=20)
    except subprocess.TimeoutExpired:
        verify_child_ownership(proc, expected_bin, sandbox_root)
        proc.send_signal(signal.SIGKILL)
        rc = proc.wait(timeout=10)
    return rc


def wait_fifo_ack(fifo_path: Path, expected_point: str, timeout: float = 20.0) -> tuple[str, int]:
    fd = os.open(fifo_path, os.O_RDONLY | os.O_NONBLOCK)
    buf = b""
    deadline = time.time() + timeout
    try:
        while time.time() < deadline:
            remaining = max(0.05, deadline - time.time())
            readable, _, _ = select.select([fd], [], [], remaining)
            if readable:
                chunk = os.read(fd, 4096)
                if chunk:
                    buf += chunk
                    if b"\n" in buf:
                        line = buf.decode(errors="replace").splitlines()[0].strip()
                        parts = dict(tok.split("=", 1) for tok in line.split() if "=" in tok)
                        assert parts.get("point") == expected_point, (
                            f"unexpected failpoint ack: {line} (expected {expected_point})"
                        )
                        return line, int(parts["pid"])
                elif buf:
                    break
        raise TimeoutError(f"timed out waiting for failpoint ack {expected_point!r} (buf={buf!r})")
    finally:
        os.close(fd)


def check_db_integrity(db_path: Path):
    conn = sqlite3.connect(db_path)
    try:
        integ = conn.execute("PRAGMA integrity_check").fetchone()[0]
        assert integ == "ok", f"integrity_check={integ}"
        fk = conn.execute("PRAGMA foreign_key_check").fetchall()
        assert not fk, f"foreign_key_check={fk}"
    finally:
        conn.close()


def db_snapshot(db_path: Path) -> dict:
    conn = sqlite3.connect(db_path)
    try:
        scores = conn.execute("SELECT id, user_id, mods, status, replay_hash, pp FROM scores ORDER BY id").fetchall()
        stats_v = conn.execute("SELECT playcount, total_score, ranked_score, pp FROM user_stats WHERE user_id=3 AND mode=0").fetchall()
        stats_rx = conn.execute("SELECT playcount, total_score, ranked_score, pp FROM user_stats_rx WHERE user_id=3").fetchall()
        medals = conn.execute("SELECT medal_id, unlocked_at FROM user_medals WHERE user_id=3 ORDER BY medal_id").fetchall()
        rh = conn.execute("SELECT COUNT(*) FROM user_rank_history WHERE user_id=3").fetchone()[0]
        return {
            "scores": scores,
            "stats_v": stats_v,
            "stats_rx": stats_rx,
            "medals": medals,
            "rank_history_count": rh,
        }
    finally:
        conn.close()


def setup_users_and_map(port: int, db_path: Path, data: Path, fix: dict):
    maps = data / "beatmaps"
    maps.mkdir(parents=True, exist_ok=True)
    (maps / "990001.osu").write_text(fix["map"])
    for user, uid in [("OwnerCr", 2), ("CrashGamer", 3)]:
        payload = json.dumps({
            "username": user,
            "email": f"{user}@example.com",
            "password": "password123",
            "country": "TH",
        }).encode()
        st, raw = http_req(port, "POST", "/api/auth/register", payload, {"Content-Type": "application/json"})
        assert st == 201, (st, raw)
        assert json.loads(raw)["user"]["id"] == uid
    conn = sqlite3.connect(db_path)
    try:
        conn.execute("UPDATE users SET privileges=privileges|32 WHERE id=2")
        conn.execute(
            "INSERT INTO beatmaps VALUES(990001,880001,?,'QA Simulation Map','RustMambo','Insane','Tester',0,2,2.5,120,10)",
            (fix["md5"],),
        )
        conn.commit()
    finally:
        conn.close()


def make_submit_body(fix: dict, username: str = "CrashGamer") -> tuple[str, bytes]:
    # Fixture bodies are built for username "TestGamer"; reuse directly by registering "TestGamer".
    return fix["ct"], base64.b64decode(fix["body"])


def setup_fixture_users_and_map(port: int, db_path: Path, data: Path, fix: dict):
    maps = data / "beatmaps"
    maps.mkdir(parents=True, exist_ok=True)
    (maps / "990001.osu").write_text(fix["map"])
    for user, uid in [("OwnerQa", 2), ("TestGamer", 3)]:
        payload = json.dumps({
            "username": user,
            "email": f"{user}@example.com",
            "password": "password123",
            "country": "TH",
        }).encode()
        st, raw = http_req(port, "POST", "/api/auth/register", payload, {"Content-Type": "application/json"})
        assert st == 201, (st, raw)
        assert json.loads(raw)["user"]["id"] == uid
    conn = sqlite3.connect(db_path)
    try:
        conn.execute("UPDATE users SET privileges=privileges|32 WHERE id=2")
        conn.execute(
            "INSERT INTO beatmaps VALUES(990001,880001,?,'QA Simulation Map','RustMambo','Insane','Tester',0,2,2.5,120,10)",
            (fix["md5"],),
        )
        conn.commit()
    finally:
        conn.close()


def run_crash_and_recover(
    inst_bin: Path,
    normal_bin: Path,
    fix: dict,
    failpoint_spec: str,
    expected_point: str,
    prepare_fn=None,
    post_boot_fn=None,
    trigger_fn=None,
    restarts: int = 3,
    do_dup_retry: bool = False,
):
    with tempfile.TemporaryDirectory(prefix=f"h4-{expected_point[:14]}-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        db_path = data / "osu_aio.db"
        rep = data / "replays"
        staging = rep / ".staging"
        fifo = root / "fp.ack"
        os.mkfifo(fifo, 0o600)

        # Phase 1: seed DB/map/users cleanly using normal binary
        p_init, port_init, lf_init, _ = spawn_server(normal_bin, root, data)
        try:
            setup_fixture_users_and_map(port_init, db_path, data, fix)
            if prepare_fn is not None:
                prepare_fn(port_init, root, data, db_path, fix)
        finally:
            rc_init = safe_terminate(p_init, normal_bin, root)
            lf_init.close()
            assert rc_init == 0

        # Phase 2: launch instrumented binary armed at failpoint_spec
        fp_env = {
            "OSU_TEST_FAILPOINT": failpoint_spec,
            "OSU_TEST_FAILPOINT_ACK_PATH": str(fifo),
            "OSU_TEST_FAILPOINT_RELEASE_PATH": str(root / "fp.release"),
        }
        proc, port, lf, log_path = spawn_server(inst_bin, root, data, fp_env)
        if post_boot_fn is not None:
            post_boot_fn(port, root, data, db_path, fix)
        ack_line = ""
        kill_rc = None
        worker_err = []

        def _fire():
            try:
                if trigger_fn is not None:
                    trigger_fn(port, fix)
                else:
                    ct, body = make_submit_body(fix)
                    http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct}, timeout=15)
            except OSError:
                pass
            except Exception as e:
                worker_err.append(e)

        th = threading.Thread(target=_fire, daemon=True)
        try:
            th.start()
            ack_line, ack_pid = wait_fifo_ack(fifo, expected_point, timeout=20.0)
            kill_rc = safe_kill_child(proc, inst_bin, root, ack_pid)
        finally:
            if proc.poll() is None:
                safe_terminate(proc, inst_bin, root, force=True)
            lf.close()
            th.join(timeout=5)

        assert kill_rc == -signal.SIGKILL
        check_db_integrity(db_path)
        post_crash = db_snapshot(db_path)
        post_crash_files = {
            "osr": sorted(p.name for p in rep.glob("*.osr")) if rep.exists() else [],
            "staged": sorted(p.name for p in staging.glob("*.staged")) if staging.exists() else [],
            "pending": sorted(p.name for p in staging.glob("*.pending")) if staging.exists() else [],
            "tmp": sorted(p.name for p in staging.glob("*.tmp")) if staging.exists() else [],
        }

        # Phase 3: recover with NORMAL uninstrumented binary across `restarts` restarts
        snapshots = []
        last_dl = None
        last_has_replay = None
        dup_retry_ok = None
        for r in range(restarts):
            pn, portn, lfn, _ = spawn_server(normal_bin, root, data)
            try:
                check_db_integrity(db_path)
                snap = db_snapshot(db_path)
                snapshots.append(snap)
                if snap["scores"]:
                    sid = snap["scores"][0][0]
                    st_dl, b_dl = http_req(portn, "GET", f"/api/replays/{sid}")
                    st_prof, b_prof = http_req(portn, "GET", "/api/users/3")
                    assert st_prof == 200
                    prof = json.loads(b_prof)
                    last_dl = (st_dl, sha256(b_dl) if st_dl == 200 else None, b_dl if st_dl == 200 else b"")
                    recent = prof.get("recent_scores", [])
                    last_has_replay = recent[0].get("has_replay") if recent else None
                    # H4-18: duplicate retry after final restart must not duplicate score/stats/medals
                    if do_dup_retry and r == restarts - 1 and trigger_fn is None:
                        ct_d, body_d = make_submit_body(fix)
                        st_d, b_d = http_req(
                            portn, "POST", "/web/osu-submit-modular-selector.php",
                            body_d, {"Content-Type": ct_d}, timeout=15,
                        )
                        snap_after_dup = db_snapshot(db_path)
                        dup_retry_ok = (st_d, b_d, snap_after_dup == snap)
            finally:
                rcn = safe_terminate(pn, normal_bin, root)
                lfn.close()
                assert rcn == 0

        # Assert restart idempotency across all restarts
        for i in range(1, len(snapshots)):
            assert snapshots[i] == snapshots[0], f"restart {i} state drifted: {snapshots[i]} vs {snapshots[0]}"

        post_recover_files = {
            "osr": sorted(p.name for p in rep.glob("*.osr")) if rep.exists() else [],
            "staged": sorted(p.name for p in staging.glob("*.staged")) if staging.exists() else [],
            "pending": sorted(p.name for p in staging.glob("*.pending")) if staging.exists() else [],
            "tmp": sorted(p.name for p in staging.glob("*.tmp")) if staging.exists() else [],
        }
        osr_hashes = {
            p.name: sha256(p.read_bytes()) for p in sorted(rep.glob("*.osr"))
        } if rep.exists() else {}

        return {
            "ack": ack_line,
            "kill_rc": kill_rc,
            "post_crash": post_crash,
            "post_crash_files": post_crash_files,
            "post_recover": snapshots[-1],
            "post_recover_files": post_recover_files,
            "osr_hashes": osr_hashes,
            "last_dl": last_dl,
            "last_has_replay": last_has_replay,
            "dup_retry_ok": dup_retry_ok,
        }


def case_h4_01_before_stage(inst, norm, fix_v, _fix_rx):
    res = run_crash_and_recover(inst, norm, fix_v, "before_stage", "before_stage")
    assert len(res["post_crash"]["scores"]) == 0
    assert len(res["post_recover"]["scores"]) == 0
    assert res["post_recover_files"]["osr"] == []
    return res["ack"]


def case_h4_02_during_stage_tmp_write(inst, norm, fix_v, _fix_rx):
    res = run_crash_and_recover(inst, norm, fix_v, "during_stage_tmp_write", "during_stage_tmp_write")
    assert len(res["post_recover"]["scores"]) == 0
    assert res["post_recover_files"]["osr"] == []
    assert res["post_crash_files"]["staged"] == []
    return res["ack"]


def case_h4_03_after_stage_before_db(inst, norm, fix_v, _fix_rx):
    res = run_crash_and_recover(inst, norm, fix_v, "after_stage_before_db", "after_stage_before_db")
    assert len(res["post_crash"]["scores"]) == 0
    assert len(res["post_crash_files"]["staged"]) >= 1
    assert len(res["post_recover"]["scores"]) == 0
    assert res["post_recover_files"]["osr"] == []
    return res["ack"]


def case_h4_04_during_db_tx_before_commit(inst, norm, fix_v, _fix_rx):
    res = run_crash_and_recover(inst, norm, fix_v, "during_db_tx_before_commit", "during_db_tx_before_commit")
    assert len(res["post_crash"]["scores"]) == 0, res["post_crash"]
    assert res["post_crash"]["stats_v"] in ([], [(0, 0, 0, 0.0)]), res["post_crash"]
    assert res["post_crash"]["medals"] == [], res["post_crash"]
    assert res["post_crash"]["rank_history_count"] == 0, res["post_crash"]
    assert len(res["post_recover"]["scores"]) == 0, res["post_recover"]
    assert res["post_recover_files"]["osr"] == [], res["post_recover_files"]
    return res["ack"]


def case_h4_05_14_15_16_17_18_after_db_commit_before_publish(inst, norm, fix_v, _fix_rx):
    raw_h = sha256(base64.b64decode(fix_v["raw"]))
    res = run_crash_and_recover(
        inst, norm, fix_v,
        "after_db_commit_before_publish", "after_db_commit_before_publish",
        restarts=3, do_dup_retry=True,
    )
    assert len(res["post_crash"]["scores"]) == 1, res["post_crash"]
    assert res["post_crash_files"]["osr"] == [], f"expected .osr unpublished at crash point: {res['post_crash_files']}"
    assert len(res["post_crash_files"]["staged"]) >= 1, res["post_crash_files"]
    assert len(res["post_recover"]["scores"]) == 1, res["post_recover"]
    assert res["post_recover_files"]["osr"] == ["1.osr"], res["post_recover_files"]
    assert res["osr_hashes"]["1.osr"] == raw_h, res["osr_hashes"]
    assert res["post_recover_files"]["staged"] == [], res["post_recover_files"]
    assert res["post_recover_files"]["pending"] == [], res["post_recover_files"]
    raw_bytes = base64.b64decode(fix_v["raw"])
    assert res["last_dl"] is not None and res["last_dl"][0] == 200, f"last_dl={res['last_dl']}"
    assert raw_bytes in res["last_dl"][2], "H4-17: downloaded .osr missing expected raw LZMA payload"
    assert res["last_has_replay"] is True, f"last_has_replay={res['last_has_replay']}"
    assert res["dup_retry_ok"] == (200, b"error: no", True), f"H4-18 dup_retry_ok={res['dup_retry_ok']}"
    return res["ack"]


def case_h4_06_after_publish_before_staged_cleanup(inst, norm, fix_v, _fix_rx):
    raw_h = sha256(base64.b64decode(fix_v["raw"]))
    res = run_crash_and_recover(inst, norm, fix_v, "after_publish_before_staged_cleanup", "after_publish_before_staged_cleanup")
    assert res["post_crash_files"]["osr"] == ["1.osr"]
    assert len(res["post_crash_files"]["staged"]) >= 1
    assert res["osr_hashes"]["1.osr"] == raw_h
    assert res["post_recover_files"]["staged"] == []
    assert len(res["post_recover"]["scores"]) == 1
    return res["ack"]


def case_h4_07_during_journal_tmp_write(inst, norm, fix_v, _fix_rx):
    other_bytes = base64.b64decode(fix_v["other"])

    def prep(port, _root, data, _db, fix):
        ct, body = make_submit_body(fix)
        st, b = http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct})
        assert st == 200 and b"onlineScoreId:1" in b
        (data / "replays/1.osr").write_bytes(other_bytes)

    res = run_crash_and_recover(inst, norm, fix_v, "during_journal_tmp_write", "during_journal_tmp_write", prepare_fn=prep)
    assert res["osr_hashes"]["1.osr"] == sha256(other_bytes)
    assert res["post_recover_files"]["pending"] == []
    assert len(res["post_recover"]["scores"]) == 1
    return res["ack"]


def case_h4_08_and_11_conflict_after_journal_publish(inst, norm, fix_v, _fix_rx):
    other_bytes = base64.b64decode(fix_v["other"])

    def prep(port, _root, data, _db, fix):
        ct, body = make_submit_body(fix)
        st, b = http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct})
        assert st == 200 and b"onlineScoreId:1" in b
        (data / "replays/1.osr").write_bytes(other_bytes)

    res = run_crash_and_recover(inst, norm, fix_v, "during_conflict_after_journal_write", "during_conflict_after_journal_write", prepare_fn=prep)
    assert res["osr_hashes"]["1.osr"] == sha256(other_bytes), "conflict must never overwrite existing replay"
    assert res["post_recover_files"]["pending"] == ["1.pending"]
    assert len(res["post_recover_files"]["staged"]) >= 1
    assert len(res["post_recover"]["scores"]) == 1
    return res["ack"]


def case_h4_09_after_replay_verify_before_journal_cleanup(inst, norm, fix_v, _fix_rx):
    raw_h = sha256(base64.b64decode(fix_v["raw"]))

    def prep(port, _root, data, _db, fix):
        ct, body = make_submit_body(fix)
        st, b = http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct})
        assert st == 200 and b"onlineScoreId:1" in b

    def post_boot(_port, _root, data, _db, _fix):
        staging = data / "replays/.staging"
        staging.mkdir(parents=True, exist_ok=True)
        (staging / "1.pending").write_text("stale.staged")

    res = run_crash_and_recover(
        inst, norm, fix_v,
        "after_replay_verify_before_journal_cleanup",
        "after_replay_verify_before_journal_cleanup",
        prepare_fn=prep,
        post_boot_fn=post_boot,
    )
    assert res["osr_hashes"]["1.osr"] == raw_h
    assert res["post_recover_files"]["pending"] == []
    assert len(res["post_recover"]["scores"]) == 1
    assert res["post_recover"]["stats_v"][0][0] == 1
    return res["ack"]


def case_h4_10_during_duplicate_repair_before_publish(inst, norm, fix_v, _fix_rx):
    raw_h = sha256(base64.b64decode(fix_v["raw"]))

    def prep(port, _root, data, _db, fix):
        ct, body = make_submit_body(fix)
        st, b = http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct})
        assert st == 200 and b"onlineScoreId:1" in b
        (data / "replays/1.osr").unlink()

    res = run_crash_and_recover(
        inst, norm, fix_v,
        "during_duplicate_repair_before_publish",
        "during_duplicate_repair_before_publish",
        prepare_fn=prep,
    )
    assert res["osr_hashes"]["1.osr"] == raw_h
    assert len(res["post_recover"]["scores"]) == 1
    assert res["post_recover"]["stats_v"][0][0] == 1
    assert res["post_recover_files"]["staged"] == []
    return res["ack"]


def assert_shared_payload_hashes_equal(fix_v: dict, fix_rx: dict) -> str:
    hv = sha256(base64.b64decode(fix_v["raw"]))
    hrx = sha256(base64.b64decode(fix_rx["raw"]))
    assert hv == hrx, f"F6-03/F6-11: shared payload raw hashes differ: vanilla={hv} rx={hrx}"
    return hv


def case_h4_12a_concurrent_vanilla_rx_distinct_payloads(inst, norm, fix_v, fix_rx):
    hv = sha256(base64.b64decode(fix_v["raw"]))
    hrx = sha256(base64.b64decode(fix_rx["raw"]))
    assert hv != hrx, "F6-04: distinct fixture unexpectedly has equal hashes"

    def fire(port, _fix):
        with ThreadPoolExecutor(max_workers=2) as ex:
            f1 = ex.submit(
                http_req, port, "POST", "/web/osu-submit-modular-selector.php",
                base64.b64decode(fix_v["body"]), {"Content-Type": fix_v["ct"]}, 15,
            )
            f2 = ex.submit(
                http_req, port, "POST", "/web/osu-submit-modular-selector.php",
                base64.b64decode(fix_rx["body"]), {"Content-Type": fix_rx["ct"]}, 15,
            )
            for f in (f1, f2):
                try:
                    f.result()
                except OSError:
                    pass

    res = run_crash_and_recover(
        inst, norm, fix_v,
        "after_db_commit_before_publish:2",
        "after_db_commit_before_publish",
        trigger_fn=fire,
    )
    assert len(res["post_recover"]["scores"]) == 2, res["post_recover"]
    expected_by_mods = {0: hv, 128: hrx}
    seen_mods = set()
    for sid, _uid, mods, _status, rhash, _pp in res["post_recover"]["scores"]:
        seen_mods.add(mods)
        assert rhash == expected_by_mods[mods], (sid, mods, rhash)
        assert res["osr_hashes"][f"{sid}.osr"] == expected_by_mods[mods], (sid, mods, res["osr_hashes"])
    assert seen_mods == {0, 128}, seen_mods
    assert res["post_recover_files"]["staged"] == []
    return f"vanilla_sha={hv[:12]} rx_sha={hrx[:12]} | {res['ack']}"


def case_h4_12b_concurrent_vanilla_rx_shared_payload(inst, norm, shared_v, shared_rx):
    shared_h = assert_shared_payload_hashes_equal(shared_v, shared_rx)

    def fire(port, _fix):
        with ThreadPoolExecutor(max_workers=2) as ex:
            f1 = ex.submit(
                http_req, port, "POST", "/web/osu-submit-modular-selector.php",
                base64.b64decode(shared_v["body"]), {"Content-Type": shared_v["ct"]}, 15,
            )
            f2 = ex.submit(
                http_req, port, "POST", "/web/osu-submit-modular-selector.php",
                base64.b64decode(shared_rx["body"]), {"Content-Type": shared_rx["ct"]}, 15,
            )
            for f in (f1, f2):
                try:
                    f.result()
                except OSError:
                    pass

    res = run_crash_and_recover(
        inst, norm, shared_v,
        "after_db_commit_before_publish:2",
        "after_db_commit_before_publish",
        trigger_fn=fire,
        restarts=3,
    )
    assert len(res["post_recover"]["scores"]) == 2, res["post_recover"]
    seen_mods = set()
    for sid, _uid, mods, _status, rhash, _pp in res["post_recover"]["scores"]:
        seen_mods.add(mods)
        assert rhash == shared_h, (sid, mods, rhash, shared_h)
        assert res["osr_hashes"][f"{sid}.osr"] == shared_h, (sid, mods, res["osr_hashes"])
    assert seen_mods == {0, 128}, seen_mods
    assert res["post_recover_files"]["staged"] == []
    assert res["post_recover_files"]["pending"] == []
    return f"shared_sha={shared_h} | {res['ack']}"


def case_f6_11_shared_payload_hash_mismatch_rejected(_inst, _norm, fix_v, fix_rx):
    try:
        assert_shared_payload_hashes_equal(fix_v, fix_rx)
    except AssertionError as exc:
        return f"rejected_distinct_payloads=OK ({str(exc)[:80]})"
    raise RuntimeError("F6-11: shared payload validator failed to reject distinct hashes!")


def case_c01_crash_after_staged_created_before_worker_return(inst, norm, fix_v, _fix_rx):
    res = run_crash_and_recover(
        inst, norm, fix_v,
        "after_staged_created_before_worker_return",
        "after_staged_created_before_worker_return",
    )
    assert len(res["post_crash"]["scores"]) == 0
    assert len(res["post_crash_files"]["staged"]) >= 1
    assert len(res["post_recover"]["scores"]) == 0
    assert res["post_recover_files"]["osr"] == []
    return res["ack"]


def case_c02_crash_after_worker_return_before_handler_use(inst, norm, fix_v, _fix_rx):
    res = run_crash_and_recover(
        inst, norm, fix_v,
        "after_worker_return_before_handler_use",
        "after_worker_return_before_handler_use",
    )
    assert len(res["post_crash"]["scores"]) == 0
    assert len(res["post_crash_files"]["staged"]) >= 1
    assert len(res["post_recover"]["scores"]) == 0
    assert res["post_recover_files"]["osr"] == []
    return res["ack"]


def case_c03_crash_after_commit_with_unrelated_mismatched_journal(inst, norm, fix_v, _fix_rx):
    raw_h = sha256(base64.b64decode(fix_v["raw"]))
    unrelated_bytes = b"UNRELATED-VALID-DEST-C03"
    unrelated_h = sha256(unrelated_bytes)

    def prep(_port, _root, data, db_path, fix):
        conn = sqlite3.connect(db_path)
        try:
            conn.execute(
                "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,"
                "count_50,count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,"
                "verification_status,replay_hash) VALUES(99,3,?,0,500,5,5,0,0,0,0,0,1,0,'A',100.0,0.0,2,'simulated_verified',?)",
                (fix["md5"], unrelated_h),
            )
            conn.commit()
        finally:
            conn.close()
        rep = data / "replays"
        stg = rep / ".staging"
        stg.mkdir(parents=True, exist_ok=True)
        (rep / "99.osr").write_bytes(unrelated_bytes)
        (stg / "bad-c03.staged").write_bytes(b"WRONG-HASH-C03")
        (stg / "99.pending").write_text("bad-c03.staged")

    res = run_crash_and_recover(
        inst, norm, fix_v,
        "after_db_commit_before_publish",
        "after_db_commit_before_publish",
        prepare_fn=prep,
    )
    new_sids = [r[0] for r in res["post_recover"]["scores"] if r[0] != 99]
    assert len(new_sids) == 1, f"C03: expected 1 new score besides id=99, got {res['post_recover']['scores']}"
    assert res["osr_hashes"][f"{new_sids[0]}.osr"] == raw_h
    assert res["osr_hashes"]["99.osr"] == unrelated_h
    assert res["post_recover_files"]["pending"] == ["99.pending"]
    assert "bad-c03.staged" in res["post_recover_files"]["staged"]
    return f"new_sid={new_sids[0]} | {res['ack']}"


def case_c04_05_crash_during_startup_recovery_before_journal_cleanup(inst, norm, fix_v, _fix_rx):
    p_valid = b"C04-VALID-REPLAY"
    h_valid = sha256(p_valid)
    p_mis = b"C04-VALID-DEST-MISMATCH-JOURNAL"
    h_mis = sha256(p_mis)
    with tempfile.TemporaryDirectory(prefix="c04-startup-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        db_path = data / "osu_aio.db"
        rep = data / "replays"
        staging = rep / ".staging"
        fifo = root / "fp.ack"
        os.mkfifo(fifo, 0o600)

        p_init, port_init, lf_init, _ = spawn_server(norm, root, data)
        try:
            setup_fixture_users_and_map(port_init, db_path, data, fix_v)
        finally:
            safe_terminate(p_init, norm, root)
            lf_init.close()
        conn = sqlite3.connect(db_path)
        try:
            for sid, rh in ((1, h_valid), (2, h_mis)):
                conn.execute(
                    "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,"
                    "count_50,count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,"
                    "verification_status,replay_hash) VALUES(?,3,?,0,1000,10,10,0,0,0,0,0,1,0,'X',100.0,0.0,2,'simulated_verified',?)",
                    (sid, fix_v["md5"], rh),
                )
            conn.commit()
        finally:
            conn.close()
        staging.mkdir(parents=True, exist_ok=True)
        (rep / "1.osr").write_bytes(p_valid)
        (staging / "ok-c04.staged").write_bytes(p_valid)
        (staging / "1.pending").write_text("ok-c04.staged")
        (rep / "2.osr").write_bytes(p_mis)
        (staging / "bad-c04.staged").write_bytes(b"WRONG-C04")
        (staging / "2.pending").write_text("bad-c04.staged")

        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(root),
            "TMPDIR": str(root),
            "OSU_HOST": "127.0.0.1",
            "OSU_PORT": str(free_port()),
            "OSU_DATA_DIR": str(data),
            "OSU_DOMAIN": "localhost",
            "OSU_TEST_FAILPOINT": "during_startup_recovery_before_journal_cleanup",
            "OSU_TEST_FAILPOINT_ACK_PATH": str(fifo),
            "OSU_TEST_FAILPOINT_RELEASE_PATH": str(root / "fp.release"),
        }
        proc = subprocess.Popen([str(inst.resolve())], cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        try:
            ack_line, ack_pid = wait_fifo_ack(fifo, "during_startup_recovery_before_journal_cleanup", timeout=20.0)
            safe_kill_child(proc, inst, root, ack_pid)
        finally:
            if proc.poll() is None:
                safe_terminate(proc, inst, root, force=True)
            if proc.stdout:
                proc.stdout.close()

        assert (staging / "1.pending").is_file()
        assert (staging / "2.pending").is_file()
        assert (staging / "bad-c04.staged").is_file()

        for _ in range(3):
            pn, _, lfn, _ = spawn_server(norm, root, data)
            try:
                assert (rep / "1.osr").read_bytes() == p_valid
                assert (rep / "2.osr").read_bytes() == p_mis
                assert not (staging / "1.pending").exists()
                assert (staging / "2.pending").is_file()
                assert (staging / "bad-c04.staged").is_file()
            finally:
                rcn = safe_terminate(pn, norm, root)
                lfn.close()
                assert rcn == 0
        check_db_integrity(db_path)
        return ack_line


def case_c06_shared_payload_partial_conflict_midway(inst, norm, fix_v, _fix_rx):
    payload = b"C06-SHARED-PARTIAL-CONFLICT"
    h = sha256(payload)
    with tempfile.TemporaryDirectory(prefix="c06-partial-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        db_path = data / "osu_aio.db"
        rep = data / "replays"
        staging = rep / ".staging"
        fifo = root / "fp.ack"
        os.mkfifo(fifo, 0o600)

        p_init, port_init, lf_init, _ = spawn_server(norm, root, data)
        try:
            setup_fixture_users_and_map(port_init, db_path, data, fix_v)
        finally:
            safe_terminate(p_init, norm, root)
            lf_init.close()
        conn = sqlite3.connect(db_path)
        try:
            for sid, mods in ((1, 0), (2, 128), (3, 0)):
                conn.execute(
                    "INSERT INTO scores(id,user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,"
                    "count_50,count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,"
                    "verification_status,replay_hash) VALUES(?,3,?,0,1000,10,10,0,0,0,0,0,1,?,'X',100.0,0.0,2,'simulated_verified',?)",
                    (sid, fix_v["md5"], mods, h),
                )
            conn.commit()
        finally:
            conn.close()
        staging.mkdir(parents=True, exist_ok=True)
        (rep / "2.osr").write_bytes(b"CONFLICT-SCORE-2")
        (staging / f"{h}.staged").write_bytes(payload)
        for sid in (1, 2, 3):
            (staging / f"{sid}.pending").write_text(f"{h}.staged")

        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(root),
            "TMPDIR": str(root),
            "OSU_HOST": "127.0.0.1",
            "OSU_PORT": str(free_port()),
            "OSU_DATA_DIR": str(data),
            "OSU_DOMAIN": "localhost",
            "OSU_TEST_FAILPOINT": "during_shared_recovery_after_first_publish",
            "OSU_TEST_FAILPOINT_ACK_PATH": str(fifo),
            "OSU_TEST_FAILPOINT_RELEASE_PATH": str(root / "fp.release"),
        }
        proc = subprocess.Popen([str(inst.resolve())], cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        try:
            ack_line, ack_pid = wait_fifo_ack(fifo, "during_shared_recovery_after_first_publish", timeout=20.0)
            safe_kill_child(proc, inst, root, ack_pid)
        finally:
            if proc.poll() is None:
                safe_terminate(proc, inst, root, force=True)
            if proc.stdout:
                proc.stdout.close()

        pn, _, lfn, _ = spawn_server(norm, root, data)
        try:
            assert (rep / "1.osr").read_bytes() == payload
            assert (rep / "2.osr").read_bytes() == b"CONFLICT-SCORE-2"
            assert (rep / "3.osr").read_bytes() == payload
            assert not (staging / "1.pending").exists()
            assert (staging / "2.pending").is_file()
            assert not (staging / "3.pending").exists()
            assert (staging / f"{h}.staged").is_file()
        finally:
            rcn = safe_terminate(pn, norm, root)
            lfn.close()
            assert rcn == 0
        check_db_integrity(db_path)
        return ack_line


def case_c07_crash_then_backup_restore_before_restart(inst, norm, fix_v, _fix_rx):
    import contextlib, io
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import snapshot as snap_mod
    raw_h = sha256(base64.b64decode(fix_v["raw"]))
    with tempfile.TemporaryDirectory(prefix="c07-bak-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        (root / "config.toml").write_text('host="127.0.0.1"\n')
        db_path = data / "osu_aio.db"
        fifo = root / "fp.ack"
        os.mkfifo(fifo, 0o600)

        p_init, port_init, lf_init, _ = spawn_server(norm, root, data)
        try:
            setup_fixture_users_and_map(port_init, db_path, data, fix_v)
        finally:
            safe_terminate(p_init, norm, root)
            lf_init.close()

        fp_env = {
            "OSU_TEST_FAILPOINT": "after_db_commit_before_publish",
            "OSU_TEST_FAILPOINT_ACK_PATH": str(fifo),
            "OSU_TEST_FAILPOINT_RELEASE_PATH": str(root / "fp.release"),
        }
        proc, port, lf, _ = spawn_server(inst, root, data, fp_env)
        th = threading.Thread(
            target=lambda: _safe_submit_ignore_oserror(port, fix_v),
            daemon=True,
        )
        try:
            th.start()
            ack_line, ack_pid = wait_fifo_ack(fifo, "after_db_commit_before_publish", timeout=20.0)
            safe_kill_child(proc, inst, root, ack_pid)
        finally:
            if proc.poll() is None:
                safe_terminate(proc, inst, root, force=True)
            lf.close()
            th.join(timeout=5)

        bak = root / "bak"
        with contextlib.redirect_stdout(io.StringIO()):
            snap_mod.backup(root, bak)
        latest = sorted(p for p in bak.iterdir() if p.is_dir())[-1]
        rest = root / "rest"
        with contextlib.redirect_stdout(io.StringIO()):
            snap_mod.restore(latest, rest)
        pn, _, lfn, _ = spawn_server(norm, rest, rest / "data")
        try:
            assert sha256((rest / "data/replays/1.osr").read_bytes()) == raw_h
            assert not list((rest / "data/replays/.staging").glob("*.staged"))
        finally:
            rcn = safe_terminate(pn, norm, rest)
            lfn.close()
            assert rcn == 0
        check_db_integrity(rest / "data/osu_aio.db")
        return ack_line


def _safe_submit_ignore_oserror(port: int, fix: dict):
    try:
        ct, body = make_submit_body(fix)
        http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct}, timeout=15)
    except OSError:
        pass


def case_h4_13_shared_recovery_crash_midway(inst, norm, fix_v, _fix_rx):
    payload = b"SHARED-CRASH-PAYLOAD-H4-13"
    h = sha256(payload)
    with tempfile.TemporaryDirectory(prefix="h4-13-shared-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        db_path = data / "osu_aio.db"
        rep = data / "replays"
        staging = rep / ".staging"
        fifo = root / "fp.ack"
        os.mkfifo(fifo, 0o600)

        p_init, port_init, lf_init, _ = spawn_server(norm, root, data)
        try:
            setup_fixture_users_and_map(port_init, db_path, data, fix_v)
        finally:
            safe_terminate(p_init, norm, root)
            lf_init.close()
        conn = sqlite3.connect(db_path)
        try:
            for mods in (0, 128):
                conn.execute(
                    "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,"
                    "count_50,count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,"
                    "verification_status,replay_hash) VALUES(3,?,0,1000,10,10,0,0,0,0,0,1,?,'X',100.0,0.0,2,'simulated_verified',?)",
                    (fix_v["md5"], mods, h),
                )
            conn.commit()
        finally:
            conn.close()
        staging.mkdir(parents=True, exist_ok=True)
        (staging / f"{h}.staged").write_bytes(payload)
        (staging / "1.pending").write_text(f"{h}.staged")
        (staging / "2.pending").write_text(f"{h}.staged")

        fp_env = {
            "OSU_TEST_FAILPOINT": "during_shared_recovery_after_first_publish",
            "OSU_TEST_FAILPOINT_ACK_PATH": str(fifo),
            "OSU_TEST_FAILPOINT_RELEASE_PATH": str(root / "fp.release"),
        }
        # Spawn directly because server blocks inside startup recovery before /api/health
        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(root),
            "TMPDIR": str(root),
            "OSU_HOST": "127.0.0.1",
            "OSU_PORT": str(free_port()),
            "OSU_DATA_DIR": str(data),
            "OSU_DOMAIN": "localhost",
            **fp_env,
        }
        proc = subprocess.Popen([str(inst.resolve())], cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        try:
            ack_line, ack_pid = wait_fifo_ack(fifo, "during_shared_recovery_after_first_publish", timeout=20.0)
            safe_kill_child(proc, inst, root, ack_pid)
        finally:
            if proc.poll() is None:
                safe_terminate(proc, inst, root, force=True)
            if proc.stdout:
                proc.stdout.close()

        assert (rep / "1.osr").read_bytes() == payload
        assert not (rep / "2.osr").exists()
        assert (staging / f"{h}.staged").is_file(), "shared payload deleted before score 2 recovered!"

        # Restart with NORMAL binary: score 2 must recover cleanly
        for _ in range(3):
            pn, _, lfn, _ = spawn_server(norm, root, data)
            try:
                assert (rep / "1.osr").read_bytes() == payload
                assert (rep / "2.osr").read_bytes() == payload
                assert not list(staging.glob("*.staged"))
                assert not list(staging.glob("*.pending"))
            finally:
                rcn = safe_terminate(pn, norm, root)
                lfn.close()
                assert rcn == 0
        check_db_integrity(db_path)
        return ack_line


def case_h4_19_normal_binary_ignores_failpoints(_inst, norm, fix_v, _fix_rx):
    with tempfile.TemporaryDirectory(prefix="h4-19-norm-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        db_path = data / "osu_aio.db"
        ack_path = root / "should-never-exist.ack"
        env = {
            "OSU_TEST_FAILPOINT": "after_db_commit_before_publish",
            "OSU_TEST_FAILPOINT_ACK_PATH": str(ack_path),
            "OSU_TEST_FAILPOINT_RELEASE_PATH": str(root / "fp.release"),
        }
        proc, port, lf, _ = spawn_server(norm, root, data, env)
        try:
            setup_fixture_users_and_map(port, db_path, data, fix_v)
            ct, body = make_submit_body(fix_v)
            st, resp = http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct}, timeout=10)
            assert st == 200 and b"onlineScoreId:1" in resp, (st, resp)
            assert not ack_path.exists(), "H4-19: normal release binary emitted failpoint ack!"
            assert (data / "replays/1.osr").read_bytes() == base64.b64decode(fix_v["raw"])
        finally:
            rc = safe_terminate(proc, norm, root)
            lf.close()
            assert rc == 0
        return "normal_binary_ignored_env_failpoint=OK"


def case_graceful_sigterm_control(_inst, norm, fix_v, _fix_rx):
    with tempfile.TemporaryDirectory(prefix="h4-sigterm-") as td:
        root = Path(td)
        data = root / "data"
        data.mkdir()
        db_path = data / "osu_aio.db"
        proc, port, lf, _ = spawn_server(norm, root, data)
        try:
            setup_fixture_users_and_map(port, db_path, data, fix_v)
            ct, body = make_submit_body(fix_v)
            st, resp = http_req(port, "POST", "/web/osu-submit-modular-selector.php", body, {"Content-Type": ct})
            assert st == 200 and b"onlineScoreId:1" in resp
        finally:
            rc = safe_terminate(proc, norm, root, force=False)
            lf.close()
        assert rc == 0, f"expected graceful SIGTERM exit 0, got {rc}"
        check_db_integrity(db_path)
        return "sigterm_rc=0"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--instrumented", required=True)
    ap.add_argument("--normal", required=True)
    ap.add_argument("--stress", type=int, default=0)
    ap.add_argument("--case", default="")
    ap.add_argument("--fixtures-json", default="")
    args = ap.parse_args()
    inst = Path(args.instrumented).resolve()
    norm = Path(args.normal).resolve()
    distinct, shared = load_fixtures(args.fixtures_json)
    fix_v, fix_rx = distinct[0], distinct[128]
    shared_v, shared_rx = shared[0], shared[128]

    if args.stress > 0:
        failures = []
        for i in range(args.stress):
            t0 = time.monotonic()
            try:
                ack = case_h4_05_14_16_17_18_wrap(inst, norm, fix_v, fix_rx)
                dt = int((time.monotonic() - t0) * 1000)
                print(f"H4_20_STRESS round={i} elapsed_ms={dt} status=PASS | {ack}", flush=True)
            except Exception as exc:
                dt = int((time.monotonic() - t0) * 1000)
                print(f"H4_20_STRESS round={i} elapsed_ms={dt} status=FAIL | {type(exc).__name__}: {exc}", flush=True)
                failures.append(f"round {i}: {exc}")
        sys.exit(1 if failures else 0)

    cases = [
        ("H4_01_BEFORE_STAGE", case_h4_01_before_stage),
        ("H4_02_DURING_STAGE_TMP_WRITE", case_h4_02_during_stage_tmp_write),
        ("H4_03_AFTER_STAGE_BEFORE_DB", case_h4_03_after_stage_before_db),
        ("H4_04_DURING_DB_TX_BEFORE_COMMIT", case_h4_04_during_db_tx_before_commit),
        ("H4_05_14_15_16_17_18_AFTER_DB_COMMIT", case_h4_05_14_15_16_17_18_after_db_commit_before_publish),
        ("H4_06_AFTER_PUBLISH_BEFORE_CLEANUP", case_h4_06_after_publish_before_staged_cleanup),
        ("H4_07_DURING_JOURNAL_TMP_WRITE", case_h4_07_during_journal_tmp_write),
        ("H4_08_11_CONFLICT_AFTER_JOURNAL_WRITE", case_h4_08_and_11_conflict_after_journal_publish),
        ("H4_09_AFTER_VERIFY_BEFORE_JOURNAL_CLEANUP", case_h4_09_after_replay_verify_before_journal_cleanup),
        ("H4_10_DURING_DUPLICATE_REPAIR", case_h4_10_during_duplicate_repair_before_publish),
        ("H4_12A_CONCURRENT_VANILLA_RX_DISTINCT_PAYLOADS", case_h4_12a_concurrent_vanilla_rx_distinct_payloads),
        ("H4_12B_CONCURRENT_VANILLA_RX_SHARED_PAYLOAD", lambda i, n, _fv, _fr: case_h4_12b_concurrent_vanilla_rx_shared_payload(i, n, shared_v, shared_rx)),
        ("F6_11_SHARED_PAYLOAD_MISMATCH_REJECTED", case_f6_11_shared_payload_hash_mismatch_rejected),
        ("H4_13_SHARED_RECOVERY_MIDWAY", case_h4_13_shared_recovery_crash_midway),
        ("H4_19_NORMAL_BINARY_NO_FAILPOINTS", case_h4_19_normal_binary_ignores_failpoints),
        ("C01_AFTER_STAGED_BEFORE_WORKER_RETURN", case_c01_crash_after_staged_created_before_worker_return),
        ("C02_AFTER_WORKER_RETURN_BEFORE_HANDLER_USE", case_c02_crash_after_worker_return_before_handler_use),
        ("C03_AFTER_COMMIT_WITH_MISMATCHED_JOURNAL", case_c03_crash_after_commit_with_unrelated_mismatched_journal),
        ("C04_05_STARTUP_RECOVERY_BEFORE_JOURNAL_CLEANUP", case_c04_05_crash_during_startup_recovery_before_journal_cleanup),
        ("C06_SHARED_RECOVERY_PARTIAL_CONFLICT", case_c06_shared_payload_partial_conflict_midway),
        ("C07_CRASH_BACKUP_RESTORE_BEFORE_RESTART", case_c07_crash_then_backup_restore_before_restart),
        ("CONTROL_GRACEFUL_SIGTERM", case_graceful_sigterm_control),
    ]
    if args.case:
        cases = [(n, fn) for n, fn in cases if args.case in n]
        assert cases, f"no matching case for {args.case}"

    failures = []
    for name, fn in cases:
        try:
            detail = fn(inst, norm, fix_v, fix_rx)
            print(f"{name}: PASS | {detail}", flush=True)
        except Exception as exc:
            print(f"{name}: FAIL | {type(exc).__name__}: {exc}", flush=True)
            failures.append(f"{name}: {exc}")
    print(f"SUMMARY: {len(failures)} failed", flush=True)
    sys.exit(1 if failures else 0)


case_h4_05_14_16_17_18_wrap = case_h4_05_14_15_16_17_18_after_db_commit_before_publish


if __name__ == "__main__":
    main()
