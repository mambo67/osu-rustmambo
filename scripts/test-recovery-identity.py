"""Full-history CI checks for source tags and pre-rewrite recovery binaries."""
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from recovery_identity import PINS, require_pair

HERE = Path(__file__).resolve().parent
policy = runpy.run_path(str(HERE / "prepare-recovery.py"))
rx = runpy.run_path(str(HERE / "test-rx-rollback.py"))


class RecoveryIdentityTests(unittest.TestCase):
    def test_git_sources_and_original_binaries(self):
        embedded = {"vanilla": rx["VANILLA"], "v0.3.1": rx["STABLE"], "v0.4.5": rx["MODERN"]}
        for minor in range(16, 22):
            release = f"v0.4.{minor}"
            routes = policy["release_routes"](release)
            policy["verify_route_identities"](routes, release)
            fields = dict(line.split("=", 1) for line in routes.splitlines() if "_COMMIT=" in line)
            for role, version in (("PREVIOUS", 13), ("BASE", 14), ("STABLE", minor - 1),
                                  ("CANDIDATE", minor)):
                embedded[f"v0.4.{version}"] = fields[role + "_COMMIT"]
        self.assertEqual(set(embedded), set(PINS))
        for tag, original in embedded.items():
            with self.subTest(tag=tag):
                ref = PINS[tag].source if tag == "vanilla" else "refs/tags/" + tag
                source = subprocess.check_output(
                    ["git", "rev-parse", "--verify", ref + "^{commit}"],
                    cwd=HERE.parent, text=True).strip()
                require_pair(tag, source, original)

    def test_reject_unlisted_swapped_and_cross_release_commits(self):
        tag = "v0.4.21"
        source, embedded = PINS[tag]
        other = PINS["v0.4.20"]
        for pair in (("1" * 40, embedded), (source, "1" * 40), (embedded, source),
                     (source, source), (other.source, embedded), (source, other.embedded),
                     other, (source[:7], embedded), (source, embedded + "-compat")):
            with self.subTest(pair=pair), self.assertRaises(ValueError):
                require_pair(tag, *pair)
        with self.assertRaises(ValueError):
            require_pair("unknown", source, embedded)

    def test_original_digest_does_not_authorize_a_different_commit(self):
        reviewed = policy["reviewed_421"]
        for wrong in ("1" * 40, PINS["v0.4.21"].source, PINS["v0.4.20"].embedded):
            with patch.dict(reviewed.__globals__, RELEASE_0421_COMMIT=wrong):
                with self.assertRaises(policy["PrepareError"]):
                    reviewed()
        routes = policy["release_routes"]("v0.4.21")
        stable = PINS["v0.4.20"]
        with self.assertRaises(policy["PrepareError"]):
            policy["verify_route_identities"](routes.replace(stable.embedded, stable.source), "v0.4.21")

    def test_source_build_is_not_an_archived_release(self):
        commit = PINS["v0.4.5"].source + "-compat"
        body = dict(status="ok", commit=commit, port=1234, server_name="test", version="0.4.5")
        rx["check_health"](body, commit, 1234, "test")
        with self.assertRaises(SystemExit):
            rx["check_health"](dict(body, version="0.4.6"), commit, 1234, "test")
        with self.assertRaises(SystemExit):
            rx["check_version"](f"osu!RustMambo 0.4.5 ({commit})", commit, "modern-compat")

    def test_builder_rejects_unreviewed_source_before_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            for value in ("1" * 40, "HEAD", PINS["v0.4.5"].embedded, PINS["v0.4.21"].source):
                result = subprocess.run(
                    ["bash", HERE / "build-rx-fallback.sh", Path(tmp) / "out", "--base", value],
                    capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("unreviewed fallback source", result.stderr)


if __name__ == "__main__":
    unittest.main()
