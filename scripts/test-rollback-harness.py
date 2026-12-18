#!/usr/bin/env python3
"""Offline negative controls for the technical rollback matrix."""
import contextlib
import hashlib
import io
import os
from pathlib import Path
import runpy
import sqlite3
import subprocess
import tempfile
import unittest
from unittest import mock

H = runpy.run_path(str(Path(__file__).with_name("test-rx-rollback.py")))
STABLE = "7cfffb65796f616287cb91b2c93e633e6a16eb4e"
VANILLA = "60c41ff51b9b46b067003f81ae282f5b074ee3b3"


class Harness(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def test_untrusted_probe_never_executes(self):
        marker = self.root / "ran"
        stub = self.root / "fake"
        for role, version, commit in [
            ("old", "0.3.1", "a" * 40),
            ("fallback", "0.1.0", STABLE + "-compat"),
            ("fallback", "0.3.1", VANILLA + "-compat"),
            ("candidate", "0.3.1", STABLE),
        ]:
            with self.subTest(role=role, commit=commit):
                stub.write_text(f"#!/bin/sh\ntouch '{marker}'\necho 'osu!RustMambo {version} ({commit})'\n"
                                + "#" * 1_000_000)
                stub.chmod(0o700)
                with self.assertRaises(SystemExit):
                    H["validate_binary"](stub, role=role)
                self.assertFalse(marker.exists())

    def test_non_server_inputs(self):
        empty = self.root / "empty"
        empty.touch(mode=0o700)
        text = self.root / "text"
        text.write_bytes(b"x" * 1_000_000)
        for path in ("/usr/bin/true", "/usr/bin/false", empty, text):
            with self.subTest(path=path), self.assertRaises(SystemExit):
                H["validate_binary"](path, role="fallback")

    def test_environment_is_allowlisted(self):
        with mock.patch.dict(os.environ, {"OSU_DATA_DIR": "bad", "DATABASE_URL": "bad",
                                         "HTTPS_PROXY": "bad", "UNRELATED_SECRET": "bad"}):
            env = H["clean_env"]()
            for key in ("OSU_DATA_DIR", "DATABASE_URL", "HTTPS_PROXY", "UNRELATED_SECRET"):
                self.assertNotIn(key, env, key)

    def runtime(self, code, role="candidate", commit=STABLE):
        runtime = H["Runtime"].__new__(H["Runtime"])
        runtime.role = role
        runtime.expected_commit = commit
        runtime.proc = mock.Mock()
        runtime.proc.poll.return_value = None
        runtime.proc.wait.return_value = code
        return runtime

    def test_current_fallback_must_exit_cleanly(self):
        with self.assertRaises(SystemExit):
            self.runtime(-15, "fallback", STABLE + "-compat").stop()

    def test_only_vanilla_signal_is_classified_as_legacy(self):
        with contextlib.redirect_stdout(io.StringIO()) as output:
            self.runtime(-15, "fallback", VANILLA + "-compat").stop()
        self.assertIn("LEGACY_SIGNAL_TERMINATION", output.getvalue())

    def test_candidate_exit_policy(self):
        self.runtime(0).stop()
        for code in (-15, -9, 1, 101):
            with self.subTest(code=code), self.assertRaises(SystemExit):
                self.runtime(code).stop()

    def test_profile_readback_rejects_mismatched_identity(self):
        runtime = self.runtime(0)
        runtime.port = 1234
        for user in ({"id": 8, "username": "Other"}, {"id": 9, "username": "FbQA"}):
            with self.subTest(user=user), mock.patch.dict(H["Runtime"].read.__globals__,
                    http_json=mock.Mock(side_effect=[(200, []), (200, {"user": user})])):
                with self.assertRaises(SystemExit):
                    runtime.read((8, "FbQA"))

    def test_block_requires_an_actual_policy_decision(self):
        build = H["Build"]("stable-compat", self.root / "missing", STABLE + "-compat")
        with mock.patch.object(subprocess, "run", return_value=subprocess.CompletedProcess(
                [], 2, stdout="", stderr="usage error")), self.assertRaises(SystemExit):
            H["policy_check"](self.root, build, 2)

    def test_real_sigterm_is_rejected_for_candidate(self):
        runtime = self.runtime(0)
        runtime.proc = subprocess.Popen(["/bin/sleep", "60"], cwd=self.root, env={})
        try:
            with self.assertRaises(SystemExit):
                runtime.stop()
            self.assertEqual(runtime.proc.returncode, -15)
        finally:
            if runtime.proc.poll() is None:
                runtime.proc.kill()
            runtime.proc.wait()

    def test_early_exit(self):
        runtime = self.runtime(0)
        runtime.proc.poll.return_value = 0
        with self.assertRaises(SystemExit):
            runtime.stop()
        runtime.proc.terminate.assert_not_called()

    def test_timeout_covers_server_drain_and_reaps_child(self):
        runtime = self.runtime(0)
        runtime.proc.wait.side_effect = [subprocess.TimeoutExpired("sandbox", 40), -9]
        with self.assertRaises(SystemExit):
            runtime.stop()
        runtime.proc.kill.assert_called_once()
        self.assertEqual(runtime.proc.wait.call_count, 2)
        self.assertGreater(runtime.proc.wait.call_args_list[0].kwargs["timeout"], 30)

    def test_version_is_bound_to_exact_base(self):
        for role, expected in (("old", VANILLA), ("fallback", STABLE + "-compat"),
                               ("candidate", STABLE)):
            for version, commit in (("9.9.9", expected), ("0.3.1", "0" * 40),
                                    ("0.3.1", "a" * 40), ("0.3.1", VANILLA + "-compat"),
                                    ("0.1.0", STABLE + "-compat")):
                with self.subTest(role=role, version=version, commit=commit):
                    with self.assertRaises(SystemExit):
                        H["check_version"](f"osu!RustMambo {version} ({commit})", expected)
        for commit in (STABLE, VANILLA, STABLE + "-compat", VANILLA + "-compat"):
            version = "0.1.0" if commit.startswith(VANILLA) else "0.3.1"
            H["check_version"](f"osu!RustMambo {version} ({commit})", commit)
        for invalid in ("malformed", f"osu!RustMambo 0.3.1 ({STABLE})"):
            with self.assertRaises(SystemExit):
                H["check_version"](invalid, STABLE + "-compat")

    def test_matrix_routes_and_distinct_artifacts(self):
        for roles in (("vanilla", "candidate", "candidate"),
                      ("stable", "candidate", "vanilla-compat"),
                      ("candidate", "candidate", "stable-compat")):
            with self.subTest(roles=roles), self.assertRaises(SystemExit):
                H["check_route"](roles)

    def test_health_must_identify_this_child(self):
        good = dict(status="ok", commit=STABLE, port=3123, server_name="unique")
        H["check_health"](good, STABLE, 3123, "unique")
        for bad in (dict(status="bad"), dict(commit=VANILLA), dict(port=1),
                    dict(server_name="other"), dict(version="9.9.9")):
            with self.subTest(bad=bad), self.assertRaises(SystemExit):
                H["check_health"]({**good, **bad}, STABLE, 3123, "unique")

    def test_register_requires_real_identity_and_success(self):
        good = {"user": {"id": 8, "username": "FbQA"}, "token": "qa"}
        for status in (200, 201):
            self.assertEqual(H["registration_id"](status, good, "FbQA"), 8)
        for status in (204, 302, 400, 404, 409, 500):
            with self.subTest(status=status), self.assertRaises(SystemExit):
                H["registration_id"](status, good, "FbQA")
        for body in (None, [], {}, {"token": "qa"}, {"id": 8}, {"user": {}},
                     {"user": {"id": True, "username": "FbQA"}},
                     {"user": {"id": 8, "username": "other"}}):
            with self.subTest(body=body), self.assertRaises(SystemExit):
                H["registration_id"](201, body, "FbQA")

    def test_written_user_cannot_disappear_change_or_duplicate(self):
        with contextlib.closing(sqlite3.connect(":memory:")) as db:
            db.execute("CREATE TABLE users (id INTEGER, username TEXT)")
            for rows in ([], [(4, "FbQA")], [(8, "other")], [(8, "FbQA"), (9, "FbQA")]):
                db.execute("DELETE FROM users")
                db.executemany("INSERT INTO users VALUES (?, ?)", rows)
                with self.subTest(rows=rows), self.assertRaises(SystemExit):
                    H["check_user"](db, 8, "FbQA")
            db.execute("DELETE FROM users WHERE id=9")
            H["check_user"](db, 8, "FbQA")

    def test_ledger_negative_controls(self):
        rows = [(int(f.name.split("_")[0]), hashlib.sha384(f.read_bytes()).digest(), 1)
                for f in sorted((H["REPO"] / "crates/core/migrations").glob("*.sql"))]
        with contextlib.closing(sqlite3.connect(":memory:")) as db:
            db.execute("CREATE TABLE _sqlx_migrations(version INTEGER,checksum BLOB,success INTEGER)")
            db.executemany("INSERT INTO _sqlx_migrations VALUES(?,?,?)", rows)
            H["ledger_check"](db)
            for reason, bad in [
                ("empty", []), ("missing", rows[:-1]), ("extra", rows + [(8, b"x", 1)]),
                ("duplicate", rows + [rows[0]]), ("checksum", rows[:-1] + [(7, b"x", 1)]),
                ("failed", rows[:-1] + [(7, rows[-1][1], 0)]),
                ("invalid status", rows[:-1] + [(7, rows[-1][1], 2)]),
            ]:
                with self.subTest(reason=reason), self.assertRaises(SystemExit):
                    db.execute("DELETE FROM _sqlx_migrations")
                    db.executemany("INSERT INTO _sqlx_migrations VALUES(?,?,?)", bad)
                    H["ledger_check"](db)


if __name__ == "__main__":
    unittest.main(verbosity=2)
