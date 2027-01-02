"""Round E. Synthetic scores and disposable local backups only."""
from contextlib import closing, redirect_stdout
from datetime import datetime, timedelta, timezone
import hashlib
import io
import json
from pathlib import Path
import runpy
import sqlite3
import subprocess
import sys
import tempfile
import unittest

import offsite
import snapshot

HERE = Path(__file__).resolve().parent
FIXTURE = runpy.run_path(str(HERE / "test-offsite.py"))


class Reports(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        FIXTURE["make_snapshot"](self.root)
        self.daily = self.root / "daily-backups"
        self.now = datetime.now(timezone.utc)
        self.snap = self.daily / self.now.strftime(offsite.DATE_FORMAT)
        for folder in (self.daily, self.daily / "extras"):
            (folder / FIXTURE["STAMP"]).rename(folder / self.snap.name)
        self.db = self.snap / snapshot.DB

    def report(self, *args, ok=True):
        result = subprocess.run([sys.executable, "-B", HERE / "recovery-report.py", *args],
                                cwd=self.root, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0 if ok else 1, result.stderr + result.stdout)
        self.assertNotIn(str(self.root), result.stdout + result.stderr)
        self.assertNotIn("test-config-not-for-logs", result.stdout + result.stderr)
        row = json.loads(result.stdout)
        self.assertEqual(row["ok"], ok)
        return row

    def seed(self):
        with closing(sqlite3.connect(self.db)) as db:
            for user in (2, 3):
                db.execute("INSERT INTO users(id,username,safe_name,email,password_hash) "
                           "VALUES(?,?,?,?, 'unused')", (user, str(user), str(user), str(user)))
            # Original, copy, repeat across RX, other map, blank hash, reviewed,
            # private repeat without an intervening copy, unrelated hash.
            for i, (uid, md5, digest) in enumerate([
                (2,"m","a"), (3,"m","a"), (2,"m","a"), (2,"x","a"),
                (2,"m"," "), (2,"m","a"), (2,"m","b"), (2,"m","b"), (2,"m","c"),
            ], 1):
                db.execute("""INSERT INTO scores
                    (id,user_id,beatmap_md5,replay_hash,mode,score,max_combo,count_300,
                     count_100,count_50,count_miss,grade,accuracy,mods)
                    VALUES(?,?,?,?,0,100,1,1,0,0,0,'X',100,?)""",
                           (i, uid, md5, digest * 64, 128 if i == 3 else 0))
                db.execute("""INSERT INTO score_flags
                    (score_id,user_id,flag_type,status,details)
                    VALUES(?,?,'replay_stealing',?,'private evidence')""",
                           (i, uid, "dismissed" if i == 6 else "pending"))
            db.commit()

    def test_aba_only_pending_cross_owner_and_read_only(self):
        self.seed()
        before = snapshot.checksums(self.snap)
        result = self.report("replay-flags", self.db)
        self.assertEqual(result["candidates"], [
            {"flag_id": 3, "score_id": 3, "first_score_id": 1, "copy_score_id": 2}])
        self.assertNotIn("private evidence", str(result))
        self.assertNotIn("a"*64, str(result))
        self.assertEqual(before, snapshot.checksums(self.snap))

    def test_no_reopening_or_unrelated_flags(self):
        self.seed()
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("UPDATE score_flags SET flag_type='cursor_teleport' WHERE score_id=3")
            db.commit()
        self.assertEqual(self.report("replay-flags", self.db)["candidates"], [])

    def test_reject_incomplete_sqlite_copy(self):
        for suffix in ("-wal", "-shm", "-journal"):
            sidecar = Path(str(self.db) + suffix)
            sidecar.touch()
            self.report("replay-flags", self.db, ok=False)
            sidecar.unlink()
        self.db.unlink()
        self.report("replay-flags", self.db, ok=False)
        self.assertFalse(self.db.exists())

    def test_healthy_local_and_restore_undo(self):
        (self.daily / ".pending-test").mkdir()
        result = self.report("backup", self.daily)
        self.assertEqual(result["stamp"], self.snap.name)
        self.assertEqual(result["offsite"], "not_checked")
        restore = self.root / "restore"
        (restore / "data/replays").mkdir(parents=True)
        old = restore / "data/replays/old.osr"
        old.write_bytes(b"prior")
        with redirect_stdout(io.StringIO()):
            snapshot.restore(self.snap, restore)
            self.assertEqual((old.parent / "1.osr").read_bytes(), b"synthetic replay")
            self.assertFalse(old.exists())
            snapshot.undo(next((restore / "rollback").glob("restore-*")))
        self.assertEqual(old.read_bytes(), b"prior")
        self.assertFalse((old.parent / "1.osr").exists())

    def test_stale_future_and_missing(self):
        for hours in (-27, 1):
            path = self.daily / (self.now + timedelta(hours=hours)).strftime(offsite.DATE_FORMAT)
            self.snap.rename(path)
            report = self.report("backup", self.daily, ok=False)
            self.assertEqual(report["stage"], "freshness")
            self.assertEqual(report["reason"], "future" if hours > 0 else "stale")
            path.rename(self.snap)
        self.snap.rename(self.daily / ".pending-x")
        self.report("backup", self.daily, ok=False)
        self.report("backup", self.root / "missing", ok=False)

    def test_no_silent_fallback_from_invalid_latest(self):
        latest = self.daily / "99999999-999999"
        latest.mkdir()
        self.report("backup", self.daily, ok=False)
        latest.rmdir()
        latest.symlink_to(self.snap)
        self.report("backup", self.daily, ok=False)

    def test_corrupt_manifest(self):
        (self.snap / "avatars.tar.gz").write_bytes(b"damaged")
        self.assertEqual(self.report("backup", self.daily, ok=False)["stage"], "manifest")

    def test_bad_migration_with_recomputed_manifest(self):
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("UPDATE _sqlx_migrations SET success=0 WHERE version=10")
            db.commit()
        (self.snap / snapshot.MANIFEST).write_text(snapshot.checksums(self.snap))
        self.assertEqual(self.report("backup", self.daily, ok=False)["stage"], "database")

    def test_missing_replay_even_with_valid_checksums(self):
        self.seed()
        (self.snap / snapshot.MANIFEST).write_text(snapshot.checksums(self.snap))
        self.assertEqual(self.report("backup", self.daily, ok=False)["stage"], "replays")

    def test_encrypted_copy_and_receipt(self):
        fixture = FIXTURE["Offsite"]()
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()
        for folder in (fixture.snap.parent, fixture.snap.parent / "extras"):
            (folder / FIXTURE["STAMP"]).rename(folder / self.snap.name)
        self.assertIn("SUCCESS", fixture.cli())
        folder = fixture.remote / self.snap.name
        receipt = next(fixture.state.glob("*.json"))
        recipient = Path(fixture.env["RECIPIENT_FILE"])
        args = ("backup", fixture.snap.parent, "--offsite", folder,
                "--receipt", receipt, "--recipient", recipient)
        self.assertEqual(self.report(*args)["offsite"], "receipt_verified")
        self.report(*args[:-2], ok=False)
        self.report(*args[:-1], fixture.identity, ok=False)
        original = receipt.read_bytes()
        receipt.write_text("[]")
        self.report(*args, ok=False)
        receipt.write_bytes(original)
        archive = folder / offsite.filename(self.snap.name)
        archive.write_bytes(archive.read_bytes() + b"corrupt")
        self.report(*args, ok=False)
        # A matching sidecar alone cannot establish provenance.
        (folder / (archive.name + ".sha256")).write_text(
            f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n")
        self.report(*args, ok=False)


if __name__ == "__main__":
    unittest.main(verbosity=2)
