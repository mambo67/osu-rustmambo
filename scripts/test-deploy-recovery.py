#!/usr/bin/env python3
"""Rehearse the site patch only in fresh standalone loopback installations."""
import argparse
import hashlib
import os
from pathlib import Path
import runpy
import shutil
import signal
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
PATCH = HERE.parent / "deploy/v0.4.9-recovery.patch"
BASE_SHA = "759c1d04e385b9809bace90368eb89f0511d6e69eec88f1fcb7f2698fa433a89"
H = runpy.run_path(str(HERE / "test-rx-rollback.py"))


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def archived_policy():
    # Read only the pinned pre-Round-C policy from local Git history. This
    # reproduces the historical drill in a disposable tree after today's
    # gate has been tested. Never package this policy in a recovery bundle.
    revision = "41c61c3ba9c012376bf3896e23e1cbc2cee2d5b1"
    raw = subprocess.check_output(
        ["git", "show", f"{revision}:scripts/rollback-preflight.py"], cwd=HERE,
        env={**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": ""}, timeout=10)
    check(hashlib.sha256(raw).hexdigest() ==
          "2a03013d5aaad2cf6a5af78445939671b5dccddce76bd4cf250f4327e59e8d65",
          "historical policy mismatch")
    return raw


def prepare(source, root):
    raw = source.read_bytes()
    check(hashlib.sha256(raw).hexdigest() == BASE_SHA, "unreviewed base plan")
    plan = root / "deploy-plan.sh"
    plan.write_bytes(raw)
    subprocess.run(["patch", "--batch", "--fuzz=0", plan, PATCH], cwd=root, check=True)
    subprocess.run(["bash", "-n", plan], check=True)
    for script in ("rollback-preflight.py", "recovery_schema.py"):
        (root / "scripts").mkdir(exist_ok=True)
        shutil.copyfile(HERE / script, root / "scripts" / script)
    shutil.copytree(HERE.parent / "crates/core/migrations", root / "crates/core/migrations")
    return plan


def stop_sandbox(live):
    # The plan detaches replacements. Signal only an exact sandbox executable.
    for exe in Path("/proc").glob("[0-9]*/exe"):
        try:
            if exe.readlink() != live:
                continue
            fd = os.pidfd_open(int(exe.parent.name))
            try:
                if exe.readlink() == live:
                    signal.pidfd_send_signal(fd, signal.SIGTERM)
            finally:
                os.close(fd)
            deadline = time.monotonic() + 10
            while exe.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            check(not exe.exists(), "sandbox replacement failed to stop")
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue


def exercise(source, root, current, fallback, *, fail_health=False, block_restore=False):
    plan = prepare(source, root)
    live = root / "target/release/osu-aio-server"
    live.parent.mkdir(parents=True)
    shutil.copy(current.path, live)
    modern = fallback.name == "modern-rebuild"
    target = root / "rollback" / ("modern-compat" if modern else "stable-385abe6")
    target.parent.mkdir()
    shutil.copy(fallback.path, target)
    command = "rollback-modern" if modern else "rollback"
    probe = "check-modern" if modern else "check-current"
    env = H["clean_env"](root)
    env.update(APP_DIR=str(root), PROD_APP_DIR=str(root / "unused"))
    server = H["Runtime"](current._replace(path=live), root)
    server.__enter__()
    env["PORT"] = str(server.port)

    def run(action, ok=True, **settings):
        result = subprocess.run(["bash", plan, action], cwd=root, env={**env, **settings},
                                capture_output=True, text=True, timeout=100)
        check((result.returncode == 0) == ok, f"{action} unexpected exit {result.returncode}")
        return result.stdout.strip()

    try:
        check(run("show-mode") == "standalone", "unexpected systemd access")
        check(run("show-pids") == str(server.proc.pid), "unexpected sandbox PID")
        run("rollback-vanilla", False)
        for action in (probe, command):
            output = run(action, False)
            check("BLOCKED: unreviewed target digest" in output, "wrong rejection reason")
            check(server.proc.poll() is None, "rejected rollback stopped server")
            check(live.read_bytes() == current.path.read_bytes(), "rejected rollback changed live")
        print("PASS historical plan blocked by current policy before switch")
        if modern:
            return
        (root / "scripts/rollback-preflight.py").write_bytes(archived_policy())
        run(probe)
        candidate = dict(NEW_BIN=str(fallback.path), EXPECTED_NEW_COMMIT=fallback.commit,
                         EXPECTED_NEW_SHA=H["RELEASES"][fallback.name])
        run("check", **candidate)
        run("deploy", False, **{**candidate, "EXPECTED_NEW_COMMIT": "0" * 40})
        check(server.proc.poll() is None, "wrong commit stopped server")
        if fail_health:
            # Corrupt only the first post-switch health response. The original
            # executable must come back even though the command returns failure.
            shim = root / "curl"
            shim.write_text("""#!/bin/sh
body=$(/usr/bin/curl "$@") || exit 1
if mkdir "$HOME/once" 2>/dev/null; then echo '{}'; else echo "$body"; fi
""")
            shim.chmod(0o700)
            if block_restore:
                # Simulate a policy refusal after the failed switch. Earlier
                # checks still run against the real reviewed binaries.
                wrapper = root / "python3"
                wrapper.write_text("""#!/bin/sh
if [ -d "$HOME/once" ] && [ "$5" = "--rehearse" ]; then
    touch "$HOME/blocked"
    exit 2
fi
exec /usr/bin/python3 "$@"
""")
                wrapper.chmod(0o700)
            run("deploy", False, PATH=str(root) + ":" + env["PATH"],
                ALLOW_FORWARD_MIGRATION="1" if block_restore else "0", **candidate)
            check((root / "once").is_dir(), "failure injection not reached")
            check(server.proc.wait(timeout=5) == 0, "old process failed to drain")
            if block_restore:
                check((root / "blocked").exists(), "policy refusal not exercised")
                check(live.read_bytes() == fallback.path.read_bytes(), "blocked restore swapped files")
                check(not run("show-pids"), "blocked restore restarted the server")
                print("PASS denied restore stops before replacement")
                return
            check(live.read_bytes() == current.path.read_bytes(), "failed deploy lost v0.4.9")
            _, body = H["http_json"](server.port, "/api/health")
            check(body["commit"] == current.commit, "previous live build did not recover")
            print("PASS failed health restores current build")
            return
        target.chmod(0o700)
        with target.open("ab") as out:
            out.write(b"changed")
        run(command, False)
        check(server.proc.poll() is None, "invalid target stopped server")
        shutil.copy(fallback.path, target)
        run(command)
        check(server.proc.wait(timeout=5) == 0, "old process failed to drain")
        check(live.read_bytes() == fallback.path.read_bytes(), "wrong binary installed")
        _, body = H["http_json"](server.port, "/api/health")
        check(body["commit"] == fallback.commit, "wrong replacement health")
        print(f"PASS {probe}, staged checksum rejection and {command}")
    finally:
        if server.proc.poll() is None:
            server.stop()
        stop_sandbox(live)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    for role in H["POST_DEPLOY"]:
        parser.add_argument(role.replace("-", "_"), type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="plan-drill-") as folder:
        root = Path(folder).resolve()
        current, *targets = [H["stage"](getattr(args, role.replace("-", "_")), role, root)
                             for role in H["POST_DEPLOY"]]
        with tempfile.TemporaryDirectory(dir=root) as tmp:
            exercise(args.base, Path(tmp), current, targets[0], fail_health=True)
        with tempfile.TemporaryDirectory(dir=root) as tmp:
            exercise(args.base, Path(tmp), current, targets[0], fail_health=True, block_restore=True)
        for target in targets:
            with tempfile.TemporaryDirectory(dir=root) as tmp:
                exercise(args.base, Path(tmp), current, target)


if __name__ == "__main__":
    main()
