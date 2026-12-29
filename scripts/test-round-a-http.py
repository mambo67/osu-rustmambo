#!/usr/bin/env python3
"""Permanent HTTP integration tests for Round A (A1-A4) against a release binary."""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import sqlite3
import sys
if not __debug__:
    sys.exit(
        "Refusing optimized Python: this test harness relies on assertions "
        "(run without -O/-OO/PYTHONOPTIMIZE)"
    )

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import replay_test_support as rt  # noqa: E402
import snapshot  # noqa: E402


def load_availability_class():
    import subprocess
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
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
    cls = runpy.run_path(str(HERE / "test-replay-availability.py"))["Availability"]
    cls.fixtures = {
        x["mods"]: x
        for x in (json.loads(l.split("FIXTURE ", 1)[1]) for l in out.splitlines() if "FIXTURE " in l)
    }
    assert set(cls.fixtures) == {0, 128}
    return cls


def test_a1_http(cls, binary: Path):
    failures = []
    for mode in (0, 128):
        for kind in ("ABORT", "ROLLBACK"):
            t = cls()
            t.setUp()
            rt.BINARY = binary
            try:
                with t.server():
                    t.setup_game(mode)
                    with rt.database(t.db) as db:
                        db.execute(
                            f"CREATE TRIGGER qa BEFORE INSERT ON scores BEGIN SELECT RAISE({kind},'forced'); END"
                        )
                    c_fault, _ = t.submit()
                    assert c_fault == 500, f"A1 {mode}/{kind} expected 500 on fault, got {c_fault}"
                    with rt.database(t.db) as db:
                        db.execute("DROP TRIGGER qa")
                    # 10 sequential submits (<12/60s rate limit -> ZERO HTTP 429s!)
                    # First submit must succeed (no stale InvalidSavePointStatement 500).
                    # Subsequent identical submits are HTTP 200 duplicate rejections, NEVER 500/429.
                    codes = []
                    first_body = b""
                    for i in range(10):
                        c, b = t.submit()
                        if i == 0:
                            first_body = b
                        codes.append(c)
                    bad_500 = codes.count(500)
                    bad_429 = codes.count(429)
                    if bad_500 or bad_429 or b"onlineScoreId:" not in first_body:
                        failures.append(f"A1 mode={mode} kind={kind} codes={codes} first_ok={b'onlineScoreId:' in first_body}")
                    with rt.database(t.db) as db:
                        assert db.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
                        assert not db.execute("PRAGMA foreign_key_check").fetchall()
            finally:
                t.doCleanups()
    return failures


def test_a2_http_10_rounds(cls, binary: Path):
    failures = []
    for mode in (0, 128):
        for r in range(5):
            t = cls()
            t.setUp()
            rt.BINARY = binary
            try:
                with t.server():
                    t.setup_game(mode)
                    f = t.fixtures[mode]
                    body = base64.b64decode(f["body"])
                    qb = body.replace(b'name="x"\r\n\r\n0', b'name="x"\r\n\r\n1')
                    c0, _ = t.request("/web/osu-submit-modular-selector.php", qb, {"Content-Type": f["ct"]})
                    c1, b1 = t.request("/web/osu-submit-modular-selector.php", body, {"Content-Type": f["ct"]})
                    with rt.database(t.db) as db:
                        sts = [row[0] for row in db.execute("SELECT status FROM scores ORDER BY id").fetchall()]
                    if not (c0 == 200 and c1 == 200 and b"onlineScoreId:" in b1 and sts == [0, 2] and t.rep.joinpath("2.osr").is_file()):
                        failures.append(f"A2 mode={mode} r={r} c0={c0} c1={c1} sts={sts} ok_body={b'onlineScoreId:' in b1}")
            finally:
                t.doCleanups()
    return failures


def test_a3_http_repair_and_backup(cls, binary: Path):
    failures = []
    for mode in (0, 128):
        t = cls()
        t.setUp()
        rt.BINARY = binary
        try:
            (t.root / "config.toml").write_text('host="127.0.0.1"\n')
            with t.server():
                t.setup_game(mode)
                assert t.submit()[0] == 200 and t.final.read_bytes() == t.raw
                t.final.unlink()
                # Before repair, snapshot MUST reject
                try:
                    snapshot.backup(t.root, t.root / "bak-before")
                    failures.append(f"A3 mode={mode}: backup unexpectedly allowed missing replay")
                except RuntimeError:
                    pass
                # Retry duplicate to repair
                assert t.submit()[0] == 200
                repaired = t.final.is_file() and t.final.read_bytes() == t.raw
                if not repaired:
                    failures.append(f"A3 mode={mode}: replay not repaired on duplicate retry")
            with t.server():
                if not (t.final.is_file() and t.final.read_bytes() == t.raw):
                    failures.append(f"A3 mode={mode}: repaired replay missing after restart")
                else:
                    bak_dir = t.root / "bak-after"
                    snapshot.backup(t.root, bak_dir)
                    snap = next(p for p in bak_dir.iterdir() if p.is_dir())
                    rest = t.root / "restored"
                    snapshot.restore(snap, rest)
                    assert (rest / "data/replays/1.osr").read_bytes() == t.raw
        finally:
            t.doCleanups()
    return failures


def test_a4_http_medals(cls, binary: Path):
    failures = []
    for mode in (0, 128):
        t_ctrl = cls()
        t_ctrl.setUp()
        t_flt = cls()
        t_flt.setUp()
        rt.BINARY = binary
        try:
            with t_ctrl.server():
                t_ctrl.setup_game(mode)
                assert t_ctrl.submit()[0] == 200
                with rt.database(t_ctrl.db) as db:
                    expected = sorted(r[0] for r in db.execute("SELECT medal_id FROM user_medals").fetchall())
            with t_flt.server():
                t_flt.setup_game(mode)
                with rt.database(t_flt.db) as db:
                    db.execute("CREATE TRIGGER qa BEFORE INSERT ON user_medals BEGIN SELECT RAISE(ABORT,'forced'); END")
                t_flt.submit()
                with rt.database(t_flt.db) as db:
                    db.execute("DROP TRIGGER qa")
                t_flt.submit()
            with t_flt.server():
                with rt.database(t_flt.db) as db:
                    got = sorted(r[0] for r in db.execute("SELECT medal_id FROM user_medals").fetchall())
            if got != expected:
                failures.append(f"A4 mode={mode}: expected={expected} got={got}")
        finally:
            t_ctrl.doCleanups()
            t_flt.doCleanups()
    return failures


def main():
    binary = Path(sys.argv[1]).resolve()
    cls = load_availability_class()
    all_fails = {}
    for name, fn in [
        ("A1_HTTP", test_a1_http),
        ("A2_HTTP_10R", test_a2_http_10_rounds),
        ("A3_HTTP_REPAIR", test_a3_http_repair_and_backup),
        ("A4_HTTP_MEDALS", test_a4_http_medals),
    ]:
        f = fn(cls, binary)
        status = "PASS" if not f else "FAIL"
        print(f"{name}: {status}" + ("" if not f else f" | {f}"), flush=True)
        if f:
            all_fails[name] = f
    sys.exit(1 if all_fails else 0)


if __name__ == "__main__":
    main()
