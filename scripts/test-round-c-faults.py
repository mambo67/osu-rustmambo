#!/usr/bin/env python3
"""No network, credentials, real binaries or service manager. Run on Linux CI."""
import hashlib
import os
from pathlib import Path
import pty
import runpy
import shutil
import subprocess
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
BASE = "7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a"
OLD = "fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2"
COMMIT = "999bb4273670e97168f9fd924d65a6edd97f05b6"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def synthetic_source(source):
    shutil.copyfile(HERE / "fixtures/round-c-plan.sh.in", source / "deploy-plan.sh")
    shutil.copyfile(HERE / "recovery_schema.py", source / "recovery_schema.py")
    (source / "rollback-preflight.py").write_text("# previous synthetic policy\n")
    return {p.name: digest(p) for p in source.iterdir()}


class Switch(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        parent = Path(tmp.name).resolve()
        source = parent / "archive"
        source.mkdir()
        self.app = parent / "app"
        # Patch only this in-memory test module. The shipped CLI must refuse the fixture.
        prep = runpy.run_path(str(HERE / "prepare-recovery.py"))
        prep["EXPECTED_SOURCE"].update(synthetic_source(source))
        prep["write_bundle"](source, self.app)
        self.plan = self.app / "deploy-plan.sh"
        self.live = self.app / "live"
        self.live.write_bytes(b"original")
        self.original = digest(self.live)
        target = self.app / "rollback/stable-8b5b5b4"
        target.parent.mkdir()
        target.write_bytes(b"previous")
        self.plan.write_text(self.plan.read_text().replace(BASE, self.original).replace(OLD, digest(target)))

    def switch(self, fault):
        r = subprocess.run(["bash", self.plan, "rollback"], cwd=self.app, timeout=10,
                           capture_output=True, text=True,
                           env=dict(PATH="/usr/bin:/bin", HOME=str(self.app), FAULT=fault))
        self.assertEqual(r.returncode == 0, fault == "clean", r.stderr)
        return r.stdout + r.stderr

    def emergency(self, fault):
        log = self.switch(fault)
        self.assertTrue((self.app / "switched").exists(), log)
        paths = list(self.app.glob(".stage.*/emergency"))
        self.assertEqual(len(paths), 1, log)
        path = paths[0]
        self.assertIn(str(path), log)
        self.assertEqual(path.stat().st_mode & 0o777, 0o700)
        self.assertEqual(digest(path / "original"), self.original)
        self.assertEqual((path / "commit").read_text().strip(), COMMIT)
        self.assertEqual((path / "SHA256SUMS").read_text(), self.original + "  original\n")
        subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=path, check=True)
        return log

    def test_restore_refused(self):
        self.assertIn("simulated policy refusal", self.emergency("denied"))
        self.assertEqual(self.live.read_bytes(), b"previous")

    def test_fallback_corruption(self):
        self.emergency("corrupt")
        self.assertEqual(self.live.read_bytes(), b"previous")

    def test_restore_health_failure(self):
        self.emergency("second-health")
        self.assertEqual(self.live.read_bytes(), b"original")

    def test_preflight_no_stop(self):
        self.switch("reject")
        self.assertFalse((self.app / "events").exists())
        self.assertEqual(digest(self.live), self.original)
        self.assertFalse(list(self.app.glob(".stage.*")))

    def test_verified_restore_cleans_up(self):
        self.switch("first-health")
        self.assertEqual(digest(self.live), self.original)
        self.assertIn("probe restored", (self.app / "events").read_text())
        self.assertFalse(list(self.app.glob(".stage.*")))

    def test_verified_switch_cleans_up(self):
        self.switch("clean")
        self.assertEqual(self.live.read_bytes(), b"previous")
        self.assertFalse(list(self.app.glob(".stage.*")))

    def test_verified_switch_cleans_up_under_pty(self):
        master, slave = pty.openpty()
        try:
            r = subprocess.run(
                ["bash", self.plan, "rollback"],
                cwd=self.app,
                stdin=slave,
                timeout=3,
                capture_output=True,
                text=True,
                env=dict(PATH="/usr/bin:/bin", HOME=str(self.app), FAULT="clean"),
            )
        finally:
            os.close(slave)
            os.close(master)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.live.read_bytes(), b"previous")
        self.assertFalse(list(self.app.glob(".stage.*")))

    def test_ci_includes_faults(self):
        workflow = (HERE.parent / ".github/workflows/ci.yml").read_text()
        self.assertIn("python3 -B scripts/test-round-c-faults.py", workflow.split("  modern-privacy:")[0])


if __name__ == "__main__":
    unittest.main(verbosity=2)
