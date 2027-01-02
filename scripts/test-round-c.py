#!/usr/bin/env python3
"""Offline policy regressions. Optional --site uses only an archived policy directory."""
import argparse
import hashlib
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
HELPERS = runpy.run_path(str(HERE / "test-rollback-preflight.py"))
GATE = HELPERS["GATE"]
SITE = None
STABLE = {
    "7d920f637ef04730e9c33ed31ef71290837a5df36c22394b53644af38207760a": "v0.4.14",
    "fc991a1ed8e56f4e73ee92a4fcbe47c19012ba6314373a08423054c9e89e9fc2": "v0.4.13",
    "b9bd27320891f4406d91fcb88df224a53c91c83ab16237361f668d5616b4ceb0": "v0.4.12",
    "a029f089028973a0b97c6b87057a5f0b409a93da4dd2e88f6b1a1bdcd5c35125": "v0.4.11",
}
HISTORICAL = (
    "eac7199e8ace6ba8dfd66d9e97e29a2c9e2659b72f09915af8b5253b3102747e",
    "e84a2283f589af4d7c0c4044df0c4da1dc7c3e4cc4dc49c5bed84fb652071c62",
    "2bfbe7e41d01edcbc63682c8bf4984a5b938b1a7e10c9bdfd666e92d85551e49",
    "0ced8c640f701e7212ab173bce5bbf5124f071f1ae8f258323a054cc697772c1",
)
RETIRED = (
    "7393d5f7e759f3b4248fde2da37014611a3072b0a1fac7857d52686e49ca3d6e",
    "346655fb3bfcc59cf96bfe5cf82d920bcfdee6d827c5a081a4ba2e75df886be5",
    "552f78f355c01dd67cc705d016833babf8e64c6bed0aa1da416b62266756ca40",
)


class Policy(unittest.TestCase):
    def setUp(self):
        self.fx = HELPERS["Preflight"]()
        self.addCleanup(self.fx.doCleanups)
        self.fx.setUp()
        self.exe = self.fx.root / "fake"
        self.exe.write_bytes(b"never execute")
        self.exe.chmod(0o700)

    def test_reviewed_release_pair(self):
        for digest, version in (
            ("be6e780f98b68c1ad84dfa3756e69449604bc8b505f3c73a2398fbcbb61aa2bb", "v0.4.15"),
            ("2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9", "v0.4.16"),
            ("d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9", "v0.4.17"),
            ("74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1", "v0.4.18"),
            ("74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c", "v0.4.19"),
            ("a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009", "v0.4.20"),
        ):
            with self.subTest(version=version):
                self.assertEqual(GATE["TARGETS"].get(digest), GATE["Target"](version, True, True, True, True))
                self.assertNotIn(digest[:-1] + "0", GATE["TARGETS"])

    def test_reviewed_baselines(self):
        for digest, version in STABLE.items():
            with self.subTest(version=version):
                self.assertIn(digest, GATE["TARGETS"])
                target = GATE["TARGETS"][digest]
                self.assertEqual(target.name, version)
                self.assertTrue(target.restrict and target.sessions)
                self.assertFalse(target.restricted_staff)

    def test_historical_never_operational(self):
        for digest in HISTORICAL:
            with self.subTest(digest=digest), patch("hashlib.file_digest") as file_digest:
                self.assertNotIn(digest, GATE["TARGETS"])
                file_digest.return_value.hexdigest.return_value = digest
                with patch.dict(GATE["TARGETS"], {digest: next(iter(GATE["TARGETS"].values()))}):
                    with self.assertRaises(GATE["Blocked"]):
                        GATE["identify"](self.exe, None)

    def test_unverified_replay_capability(self):
        self.role(1, 0)
        with self.assertRaises(GATE["Blocked"]):
            self.review()
        self.role(1)
        with self.assertRaises(GATE["Blocked"]):
            self.review()

    def test_revocation_survives_stale_merge(self):
        for digest in RETIRED:
            with self.subTest(digest=digest), patch("hashlib.file_digest") as file_digest:
                self.assertNotIn(digest, GATE["TARGETS"])
                file_digest.return_value.hexdigest.return_value = digest
                with patch.dict(GATE["TARGETS"], {digest: GATE["Target"]("stale", True, True)}):
                    with self.assertRaises(GATE["Blocked"]):
                        GATE["identify"](self.exe, None)

    def role(self, privileges, restricted=1):
        self.fx.db.execute("UPDATE users SET privileges=?,restricted=? WHERE id=2",
                           (privileges, restricted))
        self.fx.db.commit()

    def review(self, *capabilities):
        target = GATE["Target"]("synthetic", True, True, *capabilities)
        with patch.dict(GATE["TARGETS"], {hashlib.sha256(self.exe.read_bytes()).hexdigest(): target}):
            GATE["check"](self.fx.path, self.exe)

    def test_old_target_rejects_restricted_staff(self):
        for flags in (32, 63, 64, 127):
            with self.subTest(flags=flags), self.assertRaises(GATE["Blocked"]):
                self.role(flags)
                self.review(False, True)

    def test_valid_roles(self):
        self.role(1)
        self.review(False, True)
        self.role(63, 0)
        self.review(False, True)

    def test_reviewed_staff_build(self):
        self.role(127)
        self.review(True, True)

    def test_corrupt_privileges(self):
        self.role("broken")
        with self.assertRaises(GATE["InvalidDatabase"]):
            self.review()

    def test_rehearsal_detects_staff_drift(self):
        self.role(63)
        before = GATE["moderation_digest"](self.fx.db, 10)
        self.role(1)
        self.assertNotEqual(before, GATE["moderation_digest"](self.fx.db, 10))


class Preparation(unittest.TestCase):
    def setUp(self):
        import tempfile
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.source = self.root / "archive"
        self.source.mkdir()
        self.script = HERE / "prepare-recovery.py"
        if SITE is None:
            helpers = runpy.run_path(str(HERE / "test-round-c-faults.py"))
            pins = helpers["synthetic_source"](self.source)
            # Test the CLI on a private copy with fixed synthetic source hashes.
            original = runpy.run_path(str(self.script))["EXPECTED_SOURCE"]
            text = self.script.read_text()
            for name, expected in original.items():
                text = text.replace(expected, pins[name])
            self.script = self.root / self.script.name
            self.script.write_text(text)
            for name in ("rollback-preflight.py", "recovery_schema.py", "recovery_identity.py"):
                shutil.copyfile(HERE / name, self.root / name)
        else:
            for name in ("deploy-plan.sh", "rollback-preflight.py", "recovery_schema.py"):
                shutil.copyfile(SITE / name, self.source / name)
        for name in ("start.sh", "offsite-backup.sh", "verify-offsite-restore.sh"):
            (self.source / name).write_text("local override")
        self.out = self.root / "bundle"

    def prepare(self, ok):
        script = self.script
        self.assertTrue(script.is_file(), "missing offline preparation tool")
        before = {p: p.read_bytes() for p in self.source.iterdir()}
        result = subprocess.run([sys.executable, "-B", script, self.source, self.out],
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        self.assertEqual(before, {p: p.read_bytes() for p in self.source.iterdir()})

    def test_bundle(self):
        self.prepare(True)
        self.assertEqual({str(p.relative_to(self.out)) for p in self.out.rglob("*") if p.is_file()},
                         {"deploy-plan.sh", "scripts/rollback-preflight.py", "SHA256SUMS"})
        subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=self.out, check=True)
        plan = self.out / "deploy-plan.sh"
        subprocess.run(["bash", "-n", plan], check=True)
        self.assertEqual((self.out / "scripts/rollback-preflight.py").read_bytes(),
                         (HERE / "rollback-preflight.py").read_bytes())
        for digest in RETIRED:
            self.assertNotIn(digest, plan.read_text())
        self.assertIn('CANDIDATE_SHA=""', plan.read_text())
        self.assertIn('MODERN_SHA=""', plan.read_text())

    def test_unexpected_override(self):
        for name in ("deploy-plan.sh", "rollback-preflight.py", "recovery_schema.py"):
            with self.subTest(name=name):
                file = self.source / name
                data = file.read_bytes()
                file.write_bytes(data + b"# drift")
                self.prepare(False)
                self.assertFalse(self.out.exists())
                file.write_bytes(data)

    def test_no_overwrite(self):
        self.out.mkdir()
        self.prepare(False)
        self.assertEqual(list(self.out.iterdir()), [])


    def test_output_inside_source_rejected(self):
        self.out = self.source / "bundle"
        self.prepare(False)
        self.assertFalse(self.out.exists())


class Routes(unittest.TestCase):
    """Run selection alone in CI, without the private archive or executable fixtures."""
    def setUp(self):
        import tempfile
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.live = self.root / "live"
        self.live.write_bytes(b"base")
        self.routes = runpy.run_path(str(HERE / "prepare-recovery.py"))["ROUTES"]
        self.routes = self.routes.replace(next(iter(STABLE)), hashlib.sha256(b"base").hexdigest())
        (self.root / "rollback").mkdir()
        for name in ("stable-8b5b5b4", "stable-999bb42", "modern-compat-b1"):
            (self.root / "rollback" / name).touch()

    def select(self, action, rc, **settings):
        proc = subprocess.run(
            ["bash", "-eu", "-c", self.routes + '\nselect_route "$1"\necho "$NEW_BIN"', "test", action],
            cwd=self.root, timeout=5, text=True, capture_output=True,
            env=dict(PATH="/usr/bin:/bin", LIVE_BIN=str(self.live), APP_DIR=str(self.root), **settings))
        self.assertEqual(proc.returncode, rc, proc.stderr)
        return proc.stdout.strip()

    def test_environment_cannot_grant_approval(self):
        for action in ("deploy", "check", "rollback-modern", "check-modern"):
            with self.subTest(action=action):
                self.select(action, 2, MODERN_SHA="f"*64, CANDIDATE_SHA="a"*64, EXPECTED_NEW_SHA="a"*64)

    def test_baseline_route_and_invalid_inputs(self):
        self.assertEqual(self.select("rollback", 0), str(self.root / "rollback/stable-8b5b5b4"))
        self.select("rollback", 2, ALLOW_FORWARD_MIGRATION="1")
        self.live.write_bytes(b"unknown")
        self.select("check-current", 2)

    def test_release_rollback_uses_415(self):
        # Exercise just the shell selector with synthetic bytes and no process.
        self.routes = runpy.run_path(str(HERE / "prepare-recovery.py"))["release_routes"]()
        for data, pin in (
            (b"base", next(iter(STABLE))),
            (b"candidate", "2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9"),
            (b"stable", "be6e780f98b68c1ad84dfa3756e69449604bc8b505f3c73a2398fbcbb61aa2bb"),
        ):
            self.routes = self.routes.replace(pin, hashlib.sha256(data).hexdigest())
        fallback = self.root / "rollback/stable-3a51868"
        candidate = self.root / "candidate"
        candidate.write_bytes(b"candidate")
        args = dict(NEW_BIN=str(candidate), EXPECTED_NEW_SHA=hashlib.sha256(b"candidate").hexdigest(),
                    EXPECTED_NEW_COMMIT="7587336ae91587564c4ccf6a2a307afbd25daa4d")
        self.select("check", 2, **args)
        fallback.write_bytes(b"stable")
        fallback.chmod(0o700)
        self.assertEqual(self.select("check", 0, **args), str(candidate))
        # A rollback must never silently upgrade an older installation.
        self.select("rollback", 2)
        self.select("check-current", 2)
        self.live.write_bytes(b"candidate")
        self.assertEqual(self.select("rollback", 0), str(fallback))
        self.select("check-modern", 2)
        self.live.write_bytes(b"stable")
        self.assertEqual(self.select("deploy", 0, **args), str(candidate))
        self.select("rollback", 2)
        fallback.unlink()
        fallback.symlink_to(candidate)
        self.select("deploy", 2, **args)

    def test_release_421_requires_review_and_stable_420(self):
        policy = runpy.run_path(str(HERE / "prepare-recovery.py"))
        routes = policy["release_routes"]
        reviewed = routes("v0.4.21").splitlines()
        for pin in (
            "CANDIDATE_SHA=b945facda6289c231003f593f69153bd550830c353e5e80026a95b6975502130",
            "CANDIDATE_COMMIT=14b3472a4490ddab129e87f65423619cadef8cb7",
            "STABLE_SHA=a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009",
            "STABLE_COMMIT=c951c472774633873d95a4acb2f0a14de6522510",
            'STABLE_REL="rollback/stable-c951c47"',
        ):
            self.assertIn(pin, reviewed)
        digest = hashlib.sha256(b"candidate").hexdigest()
        with patch.dict(routes.__globals__, RELEASE_0421_SHA="", RELEASE_0421_COMMIT=""):
            with self.assertRaises(policy["PrepareError"]):
                routes("v0.4.21")
        with patch.dict(routes.__globals__, RELEASE_0421_SHA=digest, RELEASE_0421_COMMIT="1"*40):
            with self.assertRaises(policy["PrepareError"]):
                routes("v0.4.21")
        with patch.dict(routes.__globals__, reviewed_421=lambda: (digest, "1"*40)):
            self.routes = routes("v0.4.21")
        self.routes = self.routes.replace("a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009",
                                          hashlib.sha256(b"stable").hexdigest())
        fallback = self.root / "rollback/stable-c951c47"
        self.live.write_bytes(b"candidate")
        self.select("rollback", 2)
        fallback.write_bytes(b"stable")
        fallback.chmod(0o700)
        self.assertEqual(self.select("rollback", 0), str(fallback))
        self.live.write_bytes(b"stable")
        candidate = self.root / "candidate"
        candidate.write_bytes(b"candidate")
        args = dict(NEW_BIN=str(candidate), EXPECTED_NEW_SHA=digest)
        self.select("check", 2, **args, EXPECTED_NEW_COMMIT="2"*40)
        self.assertEqual(self.select("check", 0, **args, EXPECTED_NEW_COMMIT="1"*40), str(candidate))
        fallback.write_bytes(b"tampered")
        self.select("check", 2, **args, EXPECTED_NEW_COMMIT="1"*40)

    def test_release_rollback_uses_419(self):
        self.routes = runpy.run_path(str(HERE / "prepare-recovery.py"))["release_routes"]("v0.4.20")
        for data, pin in (
            (b"base", next(iter(STABLE))),
            (b"candidate", "a4f33ccdc61e53cc8c35c28fa4a3554f8b9290b86ac223579e2eeb48f16da009"),
            (b"stable", "74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c"),
        ):
            self.routes = self.routes.replace(pin, hashlib.sha256(data).hexdigest())
        fallback = self.root / "rollback/stable-34ae370"
        candidate = self.root / "candidate"
        candidate.write_bytes(b"candidate")
        args = dict(NEW_BIN=str(candidate), EXPECTED_NEW_SHA=hashlib.sha256(b"candidate").hexdigest(),
                    EXPECTED_NEW_COMMIT="c951c472774633873d95a4acb2f0a14de6522510")
        self.select("check", 2, **args)
        fallback.write_bytes(b"stable")
        fallback.chmod(0o700)
        self.assertEqual(self.select("check", 0, **args), str(candidate))
        self.select("rollback", 2)
        self.select("check-current", 2)
        self.live.write_bytes(b"candidate")
        self.assertEqual(self.select("rollback", 0), str(fallback))
        self.select("check-modern", 2)
        self.live.write_bytes(b"stable")
        self.assertEqual(self.select("deploy", 0, **args), str(candidate))
        self.select("rollback", 2)
        fallback.unlink()
        fallback.symlink_to(candidate)
        self.select("deploy", 2, **args)

    def test_release_rollback_uses_418(self):
        self.routes = runpy.run_path(str(HERE / "prepare-recovery.py"))["release_routes"]("v0.4.19")
        for data, pin in (
            (b"base", next(iter(STABLE))),
            (b"candidate", "74cc4cf14867b675ff805d16470becbeda969ba4c997bd2b0b0e8cd64b51f86c"),
            (b"stable", "74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1"),
        ):
            self.routes = self.routes.replace(pin, hashlib.sha256(data).hexdigest())
        fallback = self.root / "rollback/stable-01e85a1"
        candidate = self.root / "candidate"
        candidate.write_bytes(b"candidate")
        args = dict(NEW_BIN=str(candidate), EXPECTED_NEW_SHA=hashlib.sha256(b"candidate").hexdigest(),
                    EXPECTED_NEW_COMMIT="34ae3704d1d094c9df7f25bd4e6e83dfdc879c52")
        self.select("check", 2, **args)
        fallback.write_bytes(b"stable")
        fallback.chmod(0o700)
        self.assertEqual(self.select("check", 0, **args), str(candidate))
        self.select("rollback", 2)
        self.select("check-current", 2)
        self.live.write_bytes(b"candidate")
        self.assertEqual(self.select("rollback", 0), str(fallback))
        self.select("check-modern", 2)
        self.live.write_bytes(b"stable")
        self.assertEqual(self.select("deploy", 0, **args), str(candidate))
        self.select("rollback", 2)
        fallback.unlink()
        fallback.symlink_to(candidate)
        self.select("deploy", 2, **args)

    def test_release_rollback_uses_417(self):
        self.routes = runpy.run_path(str(HERE / "prepare-recovery.py"))["release_routes"]("v0.4.18")
        for data, pin in (
            (b"base", next(iter(STABLE))),
            (b"candidate", "74e7108d41e87d358f9dd5cb94d14e0a9bedfd354272f35b8b87f39c9a610fe1"),
            (b"stable", "d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9"),
        ):
            self.routes = self.routes.replace(pin, hashlib.sha256(data).hexdigest())
        fallback = self.root / "rollback/stable-3377cf9"
        candidate = self.root / "candidate"
        candidate.write_bytes(b"candidate")
        args = dict(NEW_BIN=str(candidate), EXPECTED_NEW_SHA=hashlib.sha256(b"candidate").hexdigest(),
                    EXPECTED_NEW_COMMIT="01e85a1b863873c30935ce7277ffd6ee89816312")
        self.select("check", 2, **args)
        fallback.write_bytes(b"stable")
        fallback.chmod(0o700)
        self.assertEqual(self.select("check", 0, **args), str(candidate))
        self.select("rollback", 2)
        self.select("check-current", 2)
        self.live.write_bytes(b"candidate")
        self.assertEqual(self.select("rollback", 0), str(fallback))
        self.select("check-modern", 2)
        self.live.write_bytes(b"stable")
        self.assertEqual(self.select("deploy", 0, **args), str(candidate))
        self.select("rollback", 2)
        fallback.unlink()
        fallback.symlink_to(candidate)
        self.select("deploy", 2, **args)

    def test_release_rollback_uses_416(self):
        self.routes = runpy.run_path(str(HERE / "prepare-recovery.py"))["release_routes"]("v0.4.17")
        for data, pin in (
            (b"base", next(iter(STABLE))),
            (b"candidate", "d127d1cdf9b13e40b5c90f18ec0d8a78f96f761fd7021b8c08928030eca026e9"),
            (b"stable", "2e70086fa7b2d5068b8981105e281bf661751f0bf4a96628686c0f20999ccae9"),
        ):
            self.routes = self.routes.replace(pin, hashlib.sha256(data).hexdigest())
        fallback = self.root / "rollback/stable-7587336"
        candidate = self.root / "candidate"
        candidate.write_bytes(b"candidate")
        args = dict(NEW_BIN=str(candidate), EXPECTED_NEW_SHA=hashlib.sha256(b"candidate").hexdigest(),
                    EXPECTED_NEW_COMMIT="3377cf9c571cf00bb66179d60d7b0390e77c7d42")
        self.select("check", 2, **args)
        fallback.write_bytes(b"stable")
        fallback.chmod(0o700)
        self.assertEqual(self.select("check", 0, **args), str(candidate))
        self.select("rollback", 2)
        self.select("check-current", 2)
        self.live.write_bytes(b"candidate")
        self.assertEqual(self.select("rollback", 0), str(fallback))
        self.select("check-modern", 2)
        self.live.write_bytes(b"stable")
        self.assertEqual(self.select("deploy", 0, **args), str(candidate))
        self.select("rollback", 2)
        fallback.unlink()
        fallback.symlink_to(candidate)
        self.select("deploy", 2, **args)

    def test_role_checks(self):
        digest = hashlib.sha256(b"candidate").hexdigest()
        self.routes = self.routes.replace('CANDIDATE_SHA=""', f'CANDIDATE_SHA="{digest}"')
        self.select("deploy", 2, EXPECTED_NEW_SHA=digest, EXPECTED_NEW_COMMIT="0"*40,
                    NEW_BIN=str(self.live))
        self.live.write_bytes(b"candidate")
        self.assertEqual(self.select("rollback", 0), str(self.root / "rollback/stable-999bb42"))
        self.select("rollback-modern", 2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--site", type=Path)
    SITE = parser.parse_args().site
    unittest.main(argv=[sys.argv[0]], verbosity=2)
