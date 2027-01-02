#!/usr/bin/env python3
"""Exercise the generated plan on private copies of pinned Linux binaries."""
import argparse
from contextlib import closing
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
auth = SimpleNamespace(**runpy.run_path(str(HERE / "test-round-b1-auth.py")))
stop = runpy.run_path(str(HERE / "test-deploy-recovery.py"))["stop_sandbox"]
require = auth.require
CANDIDATE = "667bf76fb17c9dfcc74ca87c63c7e7c4d301804ad636b74b1e5681687460c537"
MODERN = "018f52447d8550373a43440f91d12d5796337feb13c6bb8f669e095037d74047"
BASE = "7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a"
OLD = "fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2"
COMMIT = "41c61c3ba9c012376bf3896e23e1cbc2cee2d5b1"


RELEASE_SHA = "2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9"
RELEASE_COMMIT = "7587336ae91587564c4ccf6a2a307afbd25daa4d"
FALLBACK_SHA = "be6e780f98b68c1ad84dfa3756e69449604bc8b505f3c73a2398fbcbb61aa2bb"

RELEASE_0417_SHA = "d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9"
RELEASE_0417_COMMIT = "3377cf9c571cf00bb66179d60d7b0390e77c7d42"
FALLBACK_0416_SHA = RELEASE_SHA

RELEASE_0418_SHA = "74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1"
RELEASE_0418_COMMIT = "01e85a1b863873c30935ce7277ffd6ee89816312"
FALLBACK_0417_SHA = RELEASE_0417_SHA

RELEASE_0419_SHA = "74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c"
RELEASE_0419_COMMIT = "34ae3704d1d094c9df7f25bd4e6e83dfdc879c52"
FALLBACK_0418_SHA = RELEASE_0418_SHA

RELEASE_0420_SHA = "a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009"
RELEASE_0420_COMMIT = "c951c472774633873d95a4acb2f0a14de6522510"
FALLBACK_0419_SHA = RELEASE_0419_SHA


def fixture(path, dest, pin):
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(path, dest)
    require(auth.sha256_file(dest) == pin, f"wrong fixture {dest.name}")
    dest.chmod(0o700)


def exercise(tmp, args):
    root = tmp / "app"
    if args.stable_420 is not None:
        release = "v0.4.21"
        policy = runpy.run_path(str(HERE / "prepare-recovery.py"))
        try:
            rel_sha, rel_commit = policy["reviewed_421"]()
        except policy["PrepareError"] as error:
            raise SystemExit(f"Blocked: {error}") from None
        fb_sha, fb_name, fb_src = RELEASE_0420_SHA, "stable-c951c47", args.stable_420
    elif args.stable_419 is not None:
        release = "v0.4.20"
        rel_sha, rel_commit, fb_sha, fb_name, fb_src = (
            RELEASE_0420_SHA, RELEASE_0420_COMMIT, FALLBACK_0419_SHA, "stable-34ae370", args.stable_419
        )
    elif args.stable_418 is not None:
        release = "v0.4.19"
        rel_sha, rel_commit, fb_sha, fb_name, fb_src = (
            RELEASE_0419_SHA, RELEASE_0419_COMMIT, FALLBACK_0418_SHA, "stable-01e85a1", args.stable_418
        )
    elif args.stable_417 is not None:
        release = "v0.4.18"
        rel_sha, rel_commit, fb_sha, fb_name, fb_src = (
            RELEASE_0418_SHA, RELEASE_0418_COMMIT, FALLBACK_0417_SHA, "stable-3377cf9", args.stable_417
        )
    elif args.stable_416 is not None:
        release = "v0.4.17"
        rel_sha, rel_commit, fb_sha, fb_name, fb_src = (
            RELEASE_0417_SHA, RELEASE_0417_COMMIT, FALLBACK_0416_SHA, "stable-7587336", args.stable_416
        )
    elif args.stable_415 is not None:
        release = "v0.4.16"
        rel_sha, rel_commit, fb_sha, fb_name, fb_src = (
            RELEASE_SHA, RELEASE_COMMIT, FALLBACK_SHA, "stable-3a51868", args.stable_415
        )
    else:
        release = None
        rel_sha, rel_commit, fb_sha, fb_name, fb_src = (None, None, None, None, None)
    options = ["--release", release] if release else []
    subprocess.run([sys.executable, "-B", HERE / "prepare-recovery.py", args.site, root, *options], check=True)
    subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=root, check=True)
    shutil.copyfile(HERE / "recovery_schema.py", root / "scripts/recovery_schema.py")
    shutil.copytree(HERE.parent / "crates/core/migrations", root / "crates/core/migrations")
    live = root / "target/release/osu-aio-server"
    candidate = root / "candidate"
    modern = root / "rollback/modern-compat-b1"
    fixture(args.current, live, BASE)
    if not release:
        fixture(args.current, root / "rollback/stable-999bb42", BASE)
        fixture(args.previous, root / "rollback/stable-8b5b5b4", OLD)
        fixture(args.modern, modern, MODERN)
    fixture(args.candidate, candidate, rel_sha if release else CANDIDATE)
    for name in ("systemctl", "sudo", "journalctl"):
        shim = root / name
        shim.write_text("#!/bin/sh\ntouch forbidden\nexit 1\n")
        shim.chmod(0o700)
    curl = root / "curl"
    curl.write_text("""#!/bin/sh
if [ -f fail-health ]; then
    rm fail-health
    echo '{}'
    exit 0
fi
exec /usr/bin/curl "$@"
""")
    curl.chmod(0o700)
    if args.fault:
        if release:
            candidate.replace(live)
            fixture(fb_src, root / "rollback" / fb_name, fb_sha)
        fault_drill(root, live, curl, args.fault, release, rel_sha, rel_commit, fb_sha)
        return
    fx = auth.setup_environment(root, candidate)

    def staff(value):
        with closing(auth.open_db(root)) as db, db:
            db.execute("UPDATE users SET restricted=? WHERE id IN (?,?)",
                       (value, fx["target_admin"][0], fx["sec_owner"][0]))

    staff(0)
    srv = auth.Server(live, root, "switch")
    env = dict(HOME=str(root), TMPDIR=str(tmp), APP_DIR=str(root), PROD_APP_DIR=str(tmp / "unused"),
               SYSTEMD_UNIT="sandbox.service", PORT=str(srv.port), PATH=f"{root}:/usr/bin:/bin",
               NEW_BIN=str(candidate), EXPECTED_NEW_SHA=CANDIDATE, EXPECTED_NEW_COMMIT=COMMIT)

    def run(action, digest, ok=True, reason="", **settings):
        proc = subprocess.run(["bash", "deploy-plan.sh", action], env={**env, **settings},
                              cwd=root, capture_output=True, text=True, timeout=90)
        log = proc.stdout + proc.stderr
        print(action, proc.returncode, digest[:8], reason, flush=True)
        require((proc.returncode == 0) == ok and reason in log, log)
        require(auth.sha256_file(live) == digest, "unexpected installed bytes")
        require(auth.http_req(srv.port, "GET", "/api/health")[0] == 200, "server unavailable")
        if not ok and reason != "restored health":
            require("Signaling TERM" not in log, "stopped before rejection")

    def verify():
        for key in ("target_admin", "sec_owner"):
            token = fx[key][2]
            status, _, body = auth.http_req(srv.port, "GET", "/api/auth/me", token=token)
            require(status == 200 and json.loads(body)["user"]["restricted"], "session lost")
            for path, expected in (("/api/admin/users", 403), ("/api/replays/1", 404)):
                require(auth.http_req(srv.port, "GET", path, token=token)[0] == expected, path)
        with closing(auth.open_db(root)) as db:
            require(db.execute("PRAGMA integrity_check").fetchall()[0][0] == "ok", "integrity")
            require(not db.execute("PRAGMA foreign_key_check").fetchall(), "FK")
            require(db.execute("SELECT count(*) FROM scores").fetchone()[0] == 6, "scores")
        print("restricted staff, persisted sessions, privacy and DB OK", flush=True)

    srv.__enter__()
    try:
        if release:
            env.update(EXPECTED_NEW_SHA=rel_sha, EXPECTED_NEW_COMMIT=rel_commit)
            stable = root / "rollback" / fb_name
            run("deploy", BASE, False, fb_name)
            fixture(args.current, stable, BASE)
            run("deploy", BASE, False, fb_name)
            fixture(fb_src, stable, fb_sha)
            run("rollback", BASE, False, f"rollback requires {release}")
            run("check-modern", BASE, False, "MODERN_SHA")
            run("deploy", BASE, False, "candidate commit", EXPECTED_NEW_COMMIT=COMMIT)
            run("deploy", BASE, False, "CANDIDATE_SHA", EXPECTED_NEW_SHA=BASE)
            staff(1)
            run("deploy", BASE, False, "restricted staff")
            staff(0)
            run("check", BASE)
            (root / "fail-health").touch()
            run("deploy", BASE, False, "restored health")
            require(srv.proc.wait(timeout=10) == 0, "non-graceful shutdown")
            run("deploy", rel_sha)
            staff(1)
            verify()
            run("check-current", rel_sha)
            (root / "fail-health").touch()
            run("rollback", rel_sha, False, "restored health")
            verify()
            run("rollback", fb_sha)
            verify()
            run("rollback", fb_sha, False, "already installed")
            (root / "fail-health").touch()
            run("deploy", fb_sha, False, "restored health")
            verify()
            run("deploy", rel_sha)
            verify()
            run("deploy", rel_sha, False, "already installed")
            require(not (root / "forbidden").exists(), "unexpected system tool")
            print("RELEASE SWITCH PASS")
            return
        run("check", BASE, False, "CANDIDATE_SHA")
        run("check-modern", BASE, False, "MODERN_SHA")
        # Only the disposable copy gets test pins. There is no CLI approval path.
        plan = root / "deploy-plan.sh"
        plan.write_text(plan.read_text().replace('CANDIDATE_SHA=""', f'CANDIDATE_SHA="{CANDIDATE}"')
                        .replace('MODERN_SHA=""', f'MODERN_SHA="{MODERN}"'))
        policy = root / "scripts/rollback-preflight.py"
        entries = ''.join(f'    "{pin}": Target("test", True, True, True, True),\n'
                          for pin in (CANDIDATE, MODERN))
        policy.write_text(policy.read_text().replace("TARGETS = {\n", "TARGETS = {\n" + entries))
        run("deploy", BASE, False, "CANDIDATE_SHA", EXPECTED_NEW_SHA=OLD)
        run("check", BASE)
        run("deploy", CANDIDATE)
        require(srv.proc.wait(timeout=10) == 0, "non-graceful shutdown")
        staff(1)
        verify()
        run("rollback", CANDIDATE, False, "restricted staff")
        run("check-modern", CANDIDATE)
        (root / "fail-health").touch()
        run("rollback-modern", CANDIDATE, False, "restored health")
        verify()
        run("rollback-modern", MODERN)
        verify()
        run("deploy", CANDIDATE)
        verify()
        staff(0)
        run("rollback", BASE)
        run("rollback", OLD)
        (root / "fail-health").touch()
        run("deploy", OLD, False, "restored health")
        run("deploy", CANDIDATE)
        run("deploy", CANDIDATE, False)
        require(not (root / "forbidden").exists(), "unexpected system tool")
        print("SWITCH PASS")
    finally:
        if srv.proc.poll() is None:
            srv.__exit__(None, None, None)
        stop(live)


def fault_drill(root, live, curl, fault, release, rel_sha=None, rel_commit=None, fb_sha=None):
    original = rel_sha if release else BASE
    commit = rel_commit if release else "999bb4273670e97168f9fd924d65a6edd97f05b6"
    target = fb_sha if release else OLD
    # The only copy of the baseline inside the app must be the running binary.
    if not release:
        (root / "rollback/stable-999bb42").unlink()
    curl.write_text("""#!/bin/bash
if mkdir once 2>/dev/null; then
    if [[ "$FAULT" == corrupt ]]; then
        printf damaged > target/release/.stage.*/fallback
    fi
    echo '{}'
elif [[ "$FAULT" == second-health ]]; then
    echo '{}'
else
    exec /usr/bin/curl "$@"
fi
""")
    shim = root / "python3"
    shim.write_text("""#!/bin/bash
if [[ "$FAULT" == denied && -d once && "$1" == -EBs ]]; then
    echo 'simulated policy refusal'
    exit 2
fi
exec /usr/bin/python3 "$@"
""")
    shim.chmod(0o700)
    srv = auth.Server(live, root, "fault")
    env = dict(HOME=str(root), TMPDIR=str(root.parent), APP_DIR=str(root), FAULT=fault,
               PROD_APP_DIR=str(root.parent / "unused"), SYSTEMD_UNIT="sandbox.service",
               PORT=str(srv.port), PATH=f"{root}:/usr/bin:/bin")
    srv.__enter__()
    try:
        proc = subprocess.run(["bash", "deploy-plan.sh", "rollback"], cwd=root, env=env,
                              capture_output=True, text=True, timeout=90)
        log = proc.stdout + proc.stderr
        require(proc.returncode != 0 and "Restoring previous binary" in log, log)
        require(srv.proc.wait(timeout=10) == 0, "initial shutdown failed")
        require(not (root / "forbidden").exists(), "system tool called")
        paths = list(live.parent.glob(".stage.*/emergency"))
        require(len(paths) == 1 and str(paths[0]) in log, "emergency missing: " + log)
        backup = paths[0]
        require(auth.sha256_file(backup / "original") == original, "wrong recovery copy")
        require((backup / "commit").read_text().strip() == commit,
                "wrong recovery commit")
        subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=backup, check=True)
        require(auth.sha256_file(live) == (original if fault == "second-health" else target), log)
        if fault == "denied":
            require("simulated policy refusal" in log, log)
        if fault == "corrupt":
            require((backup.parent / "fallback").read_bytes() == b"damaged", log)
        print(f"PASS {fault} emergency sha256={original}")
    finally:
        if srv.proc.poll() is None:
            srv.__exit__(None, None, None)
        stop(live)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("site", "current", "candidate"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--modern", type=Path)
    parser.add_argument("--stable-415", type=Path, help="test the v0.4.16 release plan with official v0.4.15")
    parser.add_argument("--stable-416", type=Path, help="test the v0.4.17 release plan with official v0.4.16")
    parser.add_argument("--stable-417", type=Path, help="test the v0.4.18 release plan with official v0.4.17")
    parser.add_argument("--stable-418", type=Path, help="test the v0.4.19 release plan with official v0.4.18")
    parser.add_argument("--stable-419", type=Path, help="test the v0.4.20 release plan with official v0.4.19")
    parser.add_argument("--stable-420", type=Path, help="test the v0.4.21 release plan with official v0.4.20")
    parser.add_argument("--fault", choices=("denied", "corrupt", "second-health"))
    options = parser.parse_args()
    selected = sum(x is not None for x in (options.stable_415, options.stable_416, options.stable_417, options.stable_418, options.stable_419, options.stable_420))
    if selected > 1:
        parser.error("--stable-415, --stable-416, --stable-417, --stable-418, --stable-419, and --stable-420 are mutually exclusive")
    if selected == 0 and not (options.previous and options.modern):
        parser.error("archived rehearsal requires --previous and --modern")
    if selected and (options.previous or options.modern):
        parser.error("release rehearsal does not accept archived fallbacks")
    with tempfile.TemporaryDirectory() as sandbox:
        exercise(Path(sandbox).resolve(), options)
