#!/usr/bin/env python3
"""Offline behavioral checks. Pass a reviewed candidate and historical fallback for the release matrix."""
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

import recovery_schema

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
import test_identity as identity
CHECK = HERE / "rollback-preflight.py"
SQL = sorted((HERE.parent / "crates/core/migrations").glob("*.sql"))
GATE = runpy.run_path(str(CHECK))
BUILDS = None
MODERN = RETIRED = SANDBOX_MODERN = None
MODERN_REVISION = "a3"
PIN = "7cfffb65796f616287cb91b2c93e633e6a16eb4e"


class Preflight(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.path = self.root / "QA ?# data.db"
        self.manifest = self.root / "caller.json"
        self.manifest.write_text(json.dumps({"commit": PIN, "moderation_enforced": True}))
        self.create(10)

    def create(self, version):
        self.path.unlink(missing_ok=True)
        db = sqlite3.connect(self.path, isolation_level=None)
        self.addCleanup(db.close)
        db.execute("""CREATE TABLE _sqlx_migrations (
            version BIGINT PRIMARY KEY, description TEXT NOT NULL,
            installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)""")
        # Group fixture DDL and ledger rows in a single transaction.
        db.executescript("BEGIN;\n" + "\n".join(file.read_text() for file in SQL[:version]))
        for i, file in enumerate(SQL[:version], 1):
            db.execute("""INSERT INTO _sqlx_migrations
                (version,description,success,checksum,execution_time) VALUES (?, ?, 1, ?, 0)""",
                       (i, file.stem, hashlib.sha384(file.read_bytes()).digest()))
        db.execute("""INSERT INTO users(id, username, safe_name, email, password_hash)
                      VALUES(2,'PrivateQA','privateqa','private@example.org','privateHash')""")
        db.commit()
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

    def check_retired(self, path, *options):
        self.assertIn(hashlib.sha256(path.read_bytes()).hexdigest(), GATE["HISTORICAL"])
        output = self.check(path, 2, *options)
        self.assertIn("unreviewed target digest", output)
        self.assertNotIn("REHEARSED", output)

    def test_session_and_restriction_capabilities(self):
        # Exercise independent capabilities without trusting any historical file.
        target = GATE["Target"]("fixture", False, False, replay_privacy=True)
        with mock.patch.dict(GATE["check"].__globals__, identify=lambda *_: target), \
                contextlib.redirect_stdout(io.StringIO()):
            GATE["check"](self.path, None)
            self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
            with self.assertRaisesRegex(GATE["Blocked"], "restrictions"):
                GATE["check"](self.path, None)
            self.db.execute("UPDATE users SET restricted=0 WHERE id=2")
            self.db.execute("INSERT INTO web_sessions(token_hash,user_id,expires_at) "
                            "VALUES('test',2,datetime('now','+1 day'))")
            with self.assertRaisesRegex(GATE["Blocked"], "sessions"):
                GATE["check"](self.path, None)
            self.db.execute("UPDATE web_sessions SET expires_at='2000-01-01'")
            GATE["check"](self.path, None)

    def test_restriction_policy_wal_and_privacy(self):
        candidate, fallback = self.real_builds()
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute("PRAGMA wal_autocheckpoint=0")
        self.check_retired(fallback)
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        self.db.execute("""INSERT INTO admin_audit_logs(actor_id, action, target_type, target_id)
                           VALUES(1, 'restrict_user', 'user', '2')""")
        self.assertTrue(Path(str(self.path) + "-wal").stat().st_size)
        before = list(self.db.iterdump())
        self.check_retired(fallback, "--rehearse")
        self.assertIn("restricted_users=1", self.check(candidate, 0, "--rehearse"))
        self.assertEqual(before, list(self.db.iterdump()))
        self.db.execute("UPDATE users SET restricted=1 WHERE id=1")
        self.check_retired(fallback)
        self.assertIn("restricted_users=2", self.check(candidate, 0))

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

    def test_restrictions_across_all_reviewed_schemas(self):
        for version in (2, 6, 7, 8, 9, 10):
            with self.subTest(version=version):
                self.db.close()
                self.create(version)
                if version >= 7:
                    self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
                with contextlib.closing(GATE["open_db"](self.path)) as db:
                    self.assertEqual(GATE["inspect_db"](db), (version, int(version >= 7)))

    def test_rehearsal_covers_recent_records(self):
        self.db.execute("PRAGMA foreign_keys=ON")
        self.db.execute("""INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator)
                           VALUES(1,1,'qa','Song','Artist','Hard','Mapper')""")
        self.db.execute("""INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,
            count_300,count_100,count_50,count_miss,mods,grade,accuracy)
            VALUES(2,'qa',0,100,1,1,0,0,0,0,'X',100)""")
        before = GATE["moderation_digest"](self.db, 10)
        for sql in (
            "INSERT INTO invite_codes(code,created_by) VALUES('qa',2)",
            "INSERT INTO password_reset_tokens(token_id,token_hash,user_id,created_by,expires_at) VALUES('qa','fake',2,2,'2099')",
            "INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES('qa',2,'2099')",
            "UPDATE scores SET replay_hash='qa' WHERE id=1",
            "INSERT INTO beatmap_rank_requests(beatmap_md5,requested_by) VALUES('qa',2)",
            "INSERT INTO score_flags(score_id,user_id,flag_type) VALUES(1,2,'test')",
        ):
            self.db.execute(sql)
            after = GATE["moderation_digest"](self.db, 10)
            self.assertNotEqual(before, after)
            before = after

    def test_supported_schema_and_rehearsal(self):
        candidate, fallback = self.real_builds()
        for version in (2, 6, 7, 8, 9, 10):
            with self.subTest(version=version):
                self.db.close()
                self.create(version)
                if version >= 8:
                    self.db.execute("INSERT INTO invite_codes(code, created_by) VALUES('qa', 2)")
                if version >= 9:
                    self.db.execute("INSERT INTO web_sessions(token_hash,user_id,expires_at) VALUES('qa',2,'2099-01-01')")
                original = self.path.read_bytes()
                self.check_retired(fallback, "--rehearse")
                self.assertEqual(self.path.read_bytes(), original)
                self.assertIn("REHEARSED", self.check(candidate, 0, "--rehearse"))
                self.assertEqual(self.path.read_bytes(), original)
                if version >= 7:
                    self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
                    self.check(fallback, 2, "--rehearse")
                    self.assertIn("restricted_users=1", self.check(candidate, 0, "--rehearse"))

    def test_active_sessions_require_session_support(self):
        candidate, legacy = self.real_builds()
        self.db.execute("PRAGMA journal_mode=WAL")
        self.db.execute("PRAGMA wal_autocheckpoint=0")
        self.db.execute("""INSERT INTO web_sessions(token_hash,user_id,expires_at)
                        VALUES('privateHash',2,datetime('now','+1 day'))""")
        self.check_retired(legacy, "--rehearse")
        self.check(candidate, 0, "--rehearse")
        self.db.execute("UPDATE web_sessions SET expires_at='2000-01-01'")
        self.check_retired(legacy)

    def test_retired_modern_is_blocked(self):
        if not RETIRED:
            self.skipTest("supply --retired-modern for the original v0.4.5-compat")
        roles = runpy.run_path(str(HERE / "test-rx-rollback.py"))["RELEASES"]
        self.assertIn(hashlib.sha256(RETIRED.read_bytes()).hexdigest(),
                      (roles["modern-compat"], roles["modern-rebuild"]))
        self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
        for flags in ((), ("--rehearse",)):
            with self.subTest(flags=flags):
                result = self.check(RETIRED, 2, *flags)
                self.assertIn("unreviewed target digest", result)
                self.assertNotIn("REHEARSED", result)

    def test_modern_fallback_rehearsal(self):
        artifact = SANDBOX_MODERN or MODERN
        if not artifact:
            self.skipTest("supply --sandbox-modern for the test artifact or --modern for an approved build")
        for version in (9, 10):
            with self.subTest(version=version):
                self.db.close()
                self.create(version)
                self.db.execute("PRAGMA journal_mode=WAL")
                self.db.execute("PRAGMA wal_autocheckpoint=0")
                self.db.execute("UPDATE users SET restricted=1 WHERE id=2")
                self.db.execute("""INSERT INTO web_sessions(token_hash,user_id,expires_at)
                                VALUES('privateHash',2,datetime('now','+1 day'))""")
                before = list(self.db.iterdump())
                if SANDBOX_MODERN:
                    # Prove the policy blocks the artifact before running a separate
                    # migration test on an independently pinned, disposable copy.
                    spec = identity.resolve_modern_spec(MODERN_REVISION)
                    cand_sha = hashlib.sha256(BUILDS[0].read_bytes()).hexdigest() if BUILDS else None
                    output = self.check(artifact, 2, "--rehearse")
                    self.assertIn("unreviewed target digest", output)
                    self.assertNotIn("REHEARSED", output)
                    rx = runpy.run_path(str(HERE / "test-rx-rollback.py"))
                    with tempfile.TemporaryDirectory(dir=self.root) as tmp:
                        root = Path(tmp)
                        identity.stage_artifact(
                            artifact,
                            spec,
                            root,
                            lambda cmd, probe_tmp: rx["command"](cmd, probe_tmp),
                            other_sha=cand_sha,
                        )
                        staged = root / spec.role
                        print(
                            f"artifact={spec.role} revision={spec.revision} "
                            f"sha256={spec.sha256} version={spec.version} commit={spec.commit}",
                            flush=True,
                        )
                        (root / "data").mkdir()
                        with contextlib.closing(sqlite3.connect(root / "data/osu_aio.db")) as db:
                            self.db.backup(db)
                        expected = GATE["moderation_digest"](self.db, version)
                        GATE["rehearse"](root, staged, expected)
                else:
                    output = self.check(artifact, 0, "--rehearse")
                    self.assertIn("target=v0.4.5-compat", output)
                    self.assertIn("restricted_users=1", output)
                    self.assertIn("REHEARSED", output)
                self.assertEqual(before, list(self.db.iterdump()))
        changed = self.root / "altered"
        shutil.copyfile(artifact, changed)
        changed.chmod(0o700)
        with changed.open("ab") as file:
            file.write(b"changed")
        self.check(changed, 2, "--rehearse")
        if SANDBOX_MODERN:
            with self.assertRaisesRegex(identity.IdentityError, "IDENTITY FAIL"):
                identity.verify_binary_pre_exec(changed, identity.resolve_modern_spec(MODERN_REVISION))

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
        binary.chmod(0o700)  # The test swaps the source even for read-only input artifacts.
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
        with mock.patch.object(recovery_schema, "MIGRATIONS", folder), \
                self.assertRaises(GATE["InvalidDatabase"]):
            recovery_schema.migrations()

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
            "UPDATE _sqlx_migrations SET version=12 WHERE version=7",
            "UPDATE _sqlx_migrations SET success=0 WHERE version=2",
            "UPDATE _sqlx_migrations SET checksum=X'00' WHERE version=7",
            "ALTER TABLE users DROP COLUMN restricted",
            "DROP TABLE admin_audit_logs",
            "DROP TABLE score_flags",
            "DROP TABLE web_sessions",
            "DROP TABLE invite_codes",
            "UPDATE _sqlx_migrations SET checksum=X'00' WHERE version=10",
            "UPDATE _sqlx_migrations SET version=11 WHERE version=10",
            "DROP TABLE multiplayer_match_scores",
            "UPDATE users SET restricted=2 WHERE id=2",
            "INSERT INTO user_friends VALUES (22,33,0)",
            "ALTER TABLE _sqlx_migrations RENAME TO ledger; "
            "CREATE TABLE _sqlx_migrations AS SELECT * FROM ledger UNION ALL SELECT * FROM ledger",
        ):
            with self.subTest(change=change):
                self.db.close()
                self.create(10)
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
    modern = parser.add_mutually_exclusive_group()
    modern.add_argument("--modern", type=Path)
    modern.add_argument("--sandbox-modern", type=Path)
    parser.add_argument("--modern-revision", default="a3",
                        help="reviewed sandbox modern-compat revision (a3 or b1)")
    parser.add_argument("--retired-modern", type=Path)
    args = parser.parse_args()
    try:
        identity.resolve_modern_spec(args.modern_revision)
    except identity.IdentityError as exc:
        parser.error(str(exc))
    MODERN_REVISION = args.modern_revision
    SANDBOX_MODERN = args.sandbox_modern.absolute() if args.sandbox_modern else None
    RETIRED = args.retired_modern.absolute() if args.retired_modern else None
    MODERN = args.modern.absolute() if args.modern else None
    if bool(args.candidate) != bool(args.fallback):
        parser.error("supply both binary paths")
    BUILDS = (args.candidate.absolute(), args.fallback.absolute()) if args.candidate else None
    unittest.main(argv=[sys.argv[0]], verbosity=2)
