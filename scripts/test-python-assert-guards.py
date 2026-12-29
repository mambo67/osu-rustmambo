#!/usr/bin/env python3
"""Permanent regression tests verifying Python test harnesses refuse optimized execution.

Under `python3 -O`, `python3 -OO`, or `PYTHONOPTIMIZE=1|2`, CPython strips `assert`
statements from bytecode. Any test script that contains bare `assert` statements must
refuse optimized execution BEFORE importing side-effectful helpers, spawning servers,
or touching any database/filesystem state.

Usage: python3 -B scripts/test-python-assert-guards.py
"""
import ast
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

if not __debug__:
    sys.exit(
        "Refusing optimized Python: test-python-assert-guards requires assertions "
        "(run without -O/-OO/PYTHONOPTIMIZE)"
    )

HERE = Path(__file__).resolve().parent
SCRIPTS_WITH_ASSERTS = (
    "test-round-a11-crash.py",
    "test-round-a1-recovery.py",
    "test-round-a11-recovery.py",
    "test-round-a-http.py",
    "test-replay-recovery.py",
    "test-docker-workflow.py",
)
ALWAYS_GUARDED = SCRIPTS_WITH_ASSERTS + (
    "test-round-a2.py",
    "test-round-b1-auth.py",
    "test-python-assert-guards.py",
)
OPT_MODES = (
    ("flag_-O", ["-O"], {}),
    ("flag_-OO", ["-OO"], {}),
    ("env_PYTHONOPTIMIZE=1", [], {"PYTHONOPTIMIZE": "1"}),
    ("env_PYTHONOPTIMIZE=2", [], {"PYTHONOPTIMIZE": "2"}),
)
FALSE_GREEN_MARKERS = ("SUMMARY: 0 failed", "OK replay recovery", "Controls only.")


class PythonAssertGuardTests(unittest.TestCase):
    def _clean_env(self, extra):
        env = {k: v for k, v in os.environ.items() if k != "PYTHONOPTIMIZE" and not k.startswith("OSU_")}
        env.update(extra)
        return env

    def _make_sentinel_binary(self, directory: Path):
        marker = directory / "sentinel_was_executed"
        script = directory / "fake_server.sh"
        script.write_text(f"#!/usr/bin/env bash\ntouch '{marker}'\nexit 99\n", encoding="utf-8")
        script.chmod(0o700)
        return script, marker

    def test_b1_01_ast_inventory_all_bare_assert_scripts_are_listed(self):
        found_asserts = {}
        for path in sorted(HERE.glob("*.py")):
            tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
            lines = [node.lineno for node in ast.walk(tree) if isinstance(node, ast.Assert)]
            if lines:
                found_asserts[path.name] = len(lines)
        # Every script in scripts/*.py containing ast.Assert must be covered by ALWAYS_GUARDED.
        unexpected = sorted(set(found_asserts) - set(ALWAYS_GUARDED))
        self.assertEqual(
            unexpected,
            [],
            f"scripts contain bare assert statements without being in guard suite: {unexpected} ({found_asserts})",
        )

    def test_b1_03_to_09_scripts_refuse_optimized_python_without_side_effects(self):
        failures = []
        for name in ALWAYS_GUARDED:
            script = HERE / name
            self.assertTrue(script.is_file(), f"missing script: {script}")
            for mode_label, flags, extra_env in OPT_MODES:
                with tempfile.TemporaryDirectory(prefix="b1-guard-") as td:
                    work = Path(td)
                    sentinel_dir = work.parent / (work.name + "-sentinel")
                    sentinel_dir.mkdir()
                    try:
                        fake_bin, marker = self._make_sentinel_binary(sentinel_dir)
                        cmd = [sys.executable, "-B", *flags, str(script)]
                        if name == "test-round-a11-crash.py":
                            cmd += ["--instrumented", str(fake_bin), "--normal", str(fake_bin)]
                        elif name == "test-round-a2.py":
                            cmd += ["--controls-only"]
                        elif name == "test-round-b1-auth.py":
                            cmd += ["--identity-tests"]
                        elif name in (
                            "test-round-a1-recovery.py",
                            "test-round-a11-recovery.py",
                            "test-round-a-http.py",
                            "test-replay-recovery.py",
                        ):
                            cmd += [str(fake_bin)]
                        proc = subprocess.run(
                            cmd,
                            cwd=work,
                            env=self._clean_env(extra_env),
                            capture_output=True,
                            text=True,
                            timeout=15,
                        )
                        combined = proc.stdout + proc.stderr
                        if proc.returncode == 0:
                            failures.append(f"{name} [{mode_label}]: exited 0 under optimized Python")
                        elif "optimized" not in combined.lower():
                            failures.append(
                                f"{name} [{mode_label}]: exited {proc.returncode} without refusal message: {combined.strip()[:160]!r}"
                            )
                        for bad in FALSE_GREEN_MARKERS:
                            if bad in combined:
                                failures.append(f"{name} [{mode_label}]: printed false-green marker {bad!r}")
                        if marker.exists():
                            failures.append(f"{name} [{mode_label}]: spawned child sentinel before refusing")
                        if list(work.iterdir()):
                            failures.append(f"{name} [{mode_label}]: created files in cwd: {list(work.iterdir())}")
                    finally:
                        shutil.rmtree(sentinel_dir, ignore_errors=True)
        self.assertEqual(failures, [], "\n".join(failures))

    def test_b1_10_runpy_behavior_normal_and_optimized(self):
        failures = []
        for name in SCRIPTS_WITH_ASSERTS:
            script = HERE / name
            with tempfile.TemporaryDirectory(prefix="b1-runpy-") as td:
                work = Path(td)
                # Normal mode: runpy.run_path must import cleanly without side effects.
                normal = subprocess.run(
                    [sys.executable, "-B", "-c", "import runpy, sys; runpy.run_path(sys.argv[1])", str(script)],
                    cwd=work,
                    env=self._clean_env({}),
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
                if normal.returncode != 0:
                    failures.append(
                        f"{name} [runpy normal]: failed rc={normal.returncode}: {(normal.stdout + normal.stderr).strip()[:160]}"
                    )
                if list(work.iterdir()):
                    failures.append(f"{name} [runpy normal]: unexpected side effect files: {list(work.iterdir())}")
                # Optimized mode: runpy.run_path must also refuse immediately.
                opt = subprocess.run(
                    [sys.executable, "-B", "-O", "-c", "import runpy, sys; runpy.run_path(sys.argv[1])", str(script)],
                    cwd=work,
                    env=self._clean_env({}),
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
                combined = opt.stdout + opt.stderr
                if opt.returncode == 0 or "optimized" not in combined.lower():
                    failures.append(
                        f"{name} [runpy -O]: did not refuse optimized runpy rc={opt.returncode}: {combined.strip()[:160]!r}"
                    )
        self.assertEqual(failures, [], "\n".join(failures))


if __name__ == "__main__":
    unittest.main(verbosity=2)
