#!/usr/bin/env python3
"""Round-6 regression checks: harness identity, preflight, docker gate."""
import re
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
failures = []


def check(name, condition):
    print(("PASS " if condition else "FAIL ") + name)
    if not condition:
        failures.append(name)


harness = (REPO / "scripts/test-rx-rollback.py").read_text()
check("historical candidate version pinned to release",
      'EXPECTED_VERSION = "0.4.6"' in harness and "9.9.9" not in harness)
check("zero commit rejected", "0\" * 40" in harness or "'0' * 40" in harness
      or '"0" * 40' in harness)
check("candidate exit -15 rejected",
      "LEGACY_SIGNAL_TERMINATION" in harness)
check("env allowlist for subprocess",
      "clean_env" in harness)

release = (REPO / ".github/workflows/release.yml").read_text()
check("docker no rebuild after gate", "build-push-action" not in release)
check("docker push same image", "docker push" in release)
check("docker login after gate",
      release.index("runtime test") < release.index("Log in to GHCR")
      if "Log in to GHCR" in release else False)

with tempfile.TemporaryDirectory() as tmp:
    tmp = Path(tmp)
    # Ledger claims 0007 but no restricted column -> must fail.
    db = sqlite3.connect(tmp / "bad.db")
    db.execute("CREATE TABLE users (id INTEGER PRIMARY KEY)")
    db.execute("CREATE TABLE _sqlx_migrations (version INTEGER, checksum BLOB, success INTEGER)")
    db.execute("INSERT INTO _sqlx_migrations VALUES (7, X'00', 1)")
    db.commit(); db.close()
    r = subprocess.run([sys.executable, str(REPO / "scripts/rollback-preflight.py"),
                        str(tmp / "bad.db"), "no"], capture_output=True, text=True)
    check("preflight rejects 0007 without restricted", r.returncode != 0)
    # Unknown target, zero restricted -> must block.
    db = sqlite3.connect(tmp / "ok.db")
    db.execute("CREATE TABLE users (id INTEGER PRIMARY KEY, restricted INTEGER NOT NULL DEFAULT 0)")
    db.commit(); db.close()
    r = subprocess.run([sys.executable, str(REPO / "scripts/rollback-preflight.py"),
                        str(tmp / "ok.db"), "unknown"], capture_output=True, text=True)
    check("preflight blocks unknown target", r.returncode == 2)
    # Caller-supplied yes must not bypass.
    r = subprocess.run([sys.executable, str(REPO / "scripts/rollback-preflight.py"),
                        str(tmp / "ok.db"), "yes"], capture_output=True, text=True)
    check("preflight rejects caller yes", r.returncode != 0)

print(f"{'FAIL' if failures else 'PASS'}: {len(failures)} failures")
raise SystemExit(1 if failures else 0)
