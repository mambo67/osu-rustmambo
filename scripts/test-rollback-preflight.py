#!/usr/bin/env python3
"""Offline behavioral checks. Pass both reviewed builds for the release matrix."""
import argparse
import contextlib
import hashlib
import io
import json
import runpy
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
CHECK = HERE / "rollback-preflight.py"
SQL = sorted((HERE.parent / "crates/core/migrations").glob("*.sql"))
GATE = runpy.run_path(str(CHECK))
BUILDS = None
PIN = "7cfffb65796f616287cb91b2c93e633e6a16eb4e"


class Preflight(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.path = self.root / "QA ?# data.db"
        self.manifest = self.root / "caller.json"
        self.manifest.write_text(json.dumps({"commit": PIN, "moderation_enforced": True}))
        self.create(7)

    def create(self, version):
        self.path.unlink(missing_ok=True)
        db = sqlite3.connect(self.path, isolation_level=None)
        self.addCleanup(db.close)
        db.execute("""CREATE TABLE _sqlx_migrations (
            version BIGINT PRIMARY KEY, description TEXT NOT NULL,
            installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)""")
        for i, file in enumerate(SQL[:version], 1):
            db.executescript(file.read_text())
            db.execute("""INSERT INTO _sqlx_migrations
                (version,description,success,checksum,execution_time) VALUES (?, ?, 1, ?, 0)""",
                       (i, file.stem, hashlib.sha384(file.read_bytes()).digest()))
        db.execute("""INSERT INTO users(id, username, safe_name, email, password_hash)
                      VALUES(2,'PrivateQA','privateqa','private@example.org','privateHash')""")
        self.db = db

    def check(self, target, code, *options, path=None):
        result = subprocess.run([sys.executable, "-B", CHECK, path or self.path, target, *options],
                                cwd=self.root, capture_output=True, text=True, timeout=20,
                                env={"HOME": str(self.root), "TMPDIR": str(self.root),
                                     "OSU_DATA_DIR": str(self.root / "sentinel")})
        self.assertEqual(result.returncode, code, result.stdout + result.stderr)
        self.assertEqual(result.stderr, "")
        self.assertFalse((self.root / "sentinel").exists())
        for secret in ("PrivateQA", "private@example.org", "privateHash", "QA ?#"):
            self.assertNotIn(secret, result.stdout)
        return result.stdout

    def test_caller_cannot_choose_policy(self):
        # Also use a plain filename so URI escaping cannot mask the original bypass.
        path = self.root / "plain.db"
        shutil.copyfile(self.path, path)
        for arg in ("yes", "no", "unknown", self.manifest):
            with self.subTest(target=arg):
                self.check(arg, 2, path=path)
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        shutil.copyfile(self.path, path)
        self.check(self.manifest, 2, path=path)

    def test_unknown_executable_never_runs(self):
        fake = self.root / "fake"
        marker = self.root / "started"
        fake.write_text(f"#!/bin/sh\ntouch '{marker}'\necho 'osu!RustMambo 0.3.1 ({PIN})'\n")
        fake.chmod(0o700)
        self.check(fake, 2)
        self.check(fake, 2, "--rehearse")
        self.assertFalse(marker.exists())

    def real_builds(self):
        if not BUILDS:
            self.skipTest("supply --candidate and --fallback for the real binary checks")
        return BUILDS

    def test_restriction_policy_wal_and_privacy(self):
        candidate, fallback = self.real_builds()
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute("PRAGMA wal_autocheckpoint=0")
        self.check(fallback, 0)
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        self.db.execute("""INSERT INTO admin_audit_logs(actor_id, action, target_type, target_id)
                           VALUES(1, 'restrict_user', 'user', '2')""")
        self.assertTrue(Path(str(self.path) + "-wal").stat().st_size)
        before = list(self.db.iterdump())
        self.assertIn("restricted_users=1", self.check(fallback, 2, "--rehearse"))
        self.assertIn("restricted_users=1", self.check(candidate, 0, "--rehearse"))
        self.assertEqual(before, list(self.db.iterdump()))
        self.db.execute("UPDATE users SET restricted=1 WHERE id=1")
        self.assertIn("restricted_users=2", self.check(fallback, 2))
        self.check(candidate, 0)

    def test_exact_artifact_identity(self):
        candidate, fallback = self.real_builds()
        copy = self.root / "renamed"
        shutil.copyfile(candidate, copy)
        copy.chmod(0o700)
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        self.check(copy, 0)
        with copy.open("ab") as file:
            file.write(b"changed")
        self.check(copy, 2, "--rehearse")
        shutil.copyfile(fallback, copy)
        self.check(copy, 2)
        copy.chmod(0o600)
        self.check(copy, 2)
        copy.unlink()
        copy.symlink_to(candidate)
        self.check(copy, 2)

    def test_supported_schema_and_rehearsal(self):
        _, fallback = self.real_builds()
        for version in (2, 6, 7):
            with self.subTest(version=version):
                self.db.close()
                self.create(version)
                original = self.path.read_bytes()
                self.assertIn("REHEARSED", self.check(fallback, 0, "--rehearse"))
                self.assertEqual(self.path.read_bytes(), original)

    def test_block_never_launches_a_child(self):
        _, fallback = self.real_builds()
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        with tempfile.TemporaryDirectory(dir=self.root) as tmp, \
                mock.patch.object(subprocess, "run") as launch, \
                contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaises(GATE["Blocked"]):
                GATE["check"](self.path, fallback, Path(tmp))
            launch.assert_not_called()

    def test_rehearsal_uses_only_checked_copies(self):
        candidate, fallback = self.real_builds()
        binary = self.root / "target"
        shutil.copy(candidate, binary)
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        real_run = subprocess.run

        def swap_sources(command, **kwargs):
            shutil.copyfile(fallback, binary)
            self.db.execute("DELETE FROM users WHERE id=2")
            self.assertNotEqual(command[0], binary)
            self.assertEqual(command[0].read_bytes(), candidate.read_bytes())
            self.assertNotEqual(kwargs["cwd"], self.root)
            return real_run(command, **kwargs)

        with tempfile.TemporaryDirectory(dir=self.root) as tmp, \
                mock.patch.object(subprocess, "run", side_effect=swap_sources) as launch, \
                contextlib.redirect_stdout(io.StringIO()):
            GATE["check"](self.path, binary, Path(tmp))
            launch.assert_called_once()
            with contextlib.closing(sqlite3.connect(Path(tmp) / "data/osu_aio.db")) as copy:
                self.assertEqual(copy.execute("SELECT restricted FROM users WHERE id=2").fetchone(), (1,))

    def test_rehearsal_detects_audit_loss_or_changed_account(self):
        candidate, _ = self.real_builds()
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        self.db.execute("""INSERT INTO admin_audit_logs(actor_id, action, target_type, target_id)
                           VALUES(1, 'restrict_user', 'user', '2')""")
        real_run = subprocess.run
        for change in ("DELETE FROM admin_audit_logs", "UPDATE users SET restricted=1-restricted"):
            def simulate_loss(command, **kwargs):
                result = real_run(command, **kwargs)
                with contextlib.closing(sqlite3.connect(Path(kwargs["cwd"]) / "data/osu_aio.db")) as db:
                    db.execute(change)
                    db.commit()
                return result

            with self.subTest(change=change), tempfile.TemporaryDirectory(dir=self.root) as tmp, \
                    mock.patch.object(subprocess, "run", side_effect=simulate_loss), \
                    contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(GATE["InvalidDatabase"]):
                    GATE["check"](self.path, candidate, Path(tmp))

    def test_local_migration_files_must_match_embedded_set(self):
        folder = self.root / "migrations"
        shutil.copytree(SQL[0].parent, folder)
        with (folder / SQL[-1].name).open("ab") as changed:
            changed.write(b"-- changed")
        with mock.patch.dict(GATE["migrations"].__globals__, MIGRATIONS=folder), \
                self.assertRaises(GATE["InvalidDatabase"]):
            GATE["migrations"]()

    def test_ledger_columns_and_schema_must_match(self):
        self.db.execute("ALTER TABLE _sqlx_migrations DROP COLUMN execution_time")
        with contextlib.closing(GATE["open_db"](self.path)) as db:
            with self.assertRaises(GATE["InvalidDatabase"]):
                GATE["inspect_db"](db)

    def test_database_errors(self):
        candidate, _ = self.real_builds()
        self.db.close()
        self.path.unlink()
        self.check(candidate, 1)
        self.assertFalse(self.path.exists())
        self.path.write_bytes(b"not SQLite")
        self.check(candidate, 1)

    def test_invalid_ledger_schema_and_restrictions(self):
        for change in (
            "DROP TABLE users",
            "DROP TABLE _sqlx_migrations",
            "DELETE FROM _sqlx_migrations WHERE version=3",
            "DELETE FROM _sqlx_migrations WHERE version=7",
            "UPDATE _sqlx_migrations SET version=8 WHERE version=7",
            "UPDATE _sqlx_migrations SET success=0 WHERE version=2",
            "UPDATE _sqlx_migrations SET checksum=X'00' WHERE version=7",
            "ALTER TABLE users DROP COLUMN restricted",
            "DROP TABLE admin_audit_logs",
            "DROP TABLE multiplayer_match_scores",
            "UPDATE users SET restricted=2 WHERE id=2",
            "INSERT INTO user_friends VALUES (22,33,0)",
            "ALTER TABLE _sqlx_migrations RENAME TO ledger; "
            "CREATE TABLE _sqlx_migrations AS SELECT * FROM ledger UNION ALL SELECT * FROM ledger",
        ):
            with self.subTest(change=change):
                self.db.close()
                self.create(7)
                self.db.executescript(change)
                with contextlib.closing(GATE["open_db"](self.path)) as db:
                    with self.assertRaises((GATE["InvalidDatabase"], sqlite3.DatabaseError)):
                        GATE["inspect_db"](db)
                if BUILDS:
                    self.check(BUILDS[0], 1, "--rehearse")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--fallback", type=Path)
    args = parser.parse_args()
    if bool(args.candidate) != bool(args.fallback):
        parser.error("supply both binary paths")
    BUILDS = (args.candidate.absolute(), args.fallback.absolute()) if args.candidate else None
    unittest.main(argv=[sys.argv[0]], verbosity=2)
