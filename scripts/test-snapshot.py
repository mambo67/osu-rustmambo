"""All input, output and retention tests run in disposable trees."""
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tarfile
import tempfile
import time
import unittest
from unittest.mock import patch

import snapshot


def database(path, value):
    db = sqlite3.connect(path)
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("PRAGMA wal_autocheckpoint=0")
    for table in ("users", "beatmaps", "scores"):
        db.execute(f"CREATE TABLE {table} (id INTEGER)")
        db.execute(f"INSERT INTO {table} VALUES (?)", (value,))
    db.commit()
    return db


def contents(root):
    return {str(p.relative_to(root)): p.read_bytes() for p in root.rglob("*") if p.is_file()}


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        scripts = self.root / "scripts"
        scripts.mkdir()
        for name in ("snapshot.py", "backup.sh", "restore.sh"):
            shutil.copy(Path(__file__).parent / name, scripts)
        self.backups = self.root / "backups"
        self.target = self.root / "out"
        for folder, value in ((self.root, 1), (self.target, 2)):
            data = folder / "data"
            data.mkdir(parents=True)
            database(data / snapshot.DB, value).close()
            for name in snapshot.MEDIA:
                (data / name).mkdir()
                (data / name / str(value)).write_bytes(b"media")
            (folder / snapshot.CONFIG).write_text(f"port = {value}")
        self.db = self.root / "data" / snapshot.DB

    def command(self, script, *args, fail=False):
        result = subprocess.run(
            ["bash", self.root / "scripts" / script, *args], cwd=self.root,
            env={**os.environ, "BACKUP_DIR": str(self.backups)}, capture_output=True, text=True,
        )
        self.assertEqual(result.returncode != 0, fail, result.stderr)

    def backup(self):
        self.command("backup.sh")
        return next(self.backups.glob("20*"))

    def assert_rejected(self, source):
        before = contents(self.target)
        self.command("restore.sh", source, self.target, fail=True)
        self.assertEqual(contents(self.target), before)

    def test_live_wal_roundtrip_and_manual_rollback(self):
        self.db.unlink()
        db = database(self.db, 42)
        self.addCleanup(db.close)
        self.assertGreater(Path(str(self.db) + "-wal").stat().st_size, 0)
        (self.root / "data/avatars/2.upload.tmp").write_bytes(b"incomplete")
        source = self.backup()
        self.assertEqual(source.stat().st_mode & 0o777, 0o700)
        for item in source.iterdir():
            self.assertEqual(item.stat().st_mode & 0o777, 0o600)
        subprocess.run(["sha256sum", "-c", "SHA256SUMS"], cwd=source, check=True,
                       stdout=subprocess.DEVNULL)
        data = self.target / "data"
        for name in snapshot.SIDECARS:
            (data / name).write_bytes(b"stale")
        (data / "cache").write_bytes(b"keep")
        before = contents(self.target)
        self.command("restore.sh", source, self.target)
        for name in snapshot.SIDECARS:
            self.assertFalse((data / name).exists())
        for name in snapshot.MEDIA:
            self.assertEqual(contents(data / name), {"1": b"media"})
        self.assertEqual((self.target / snapshot.CONFIG).read_text(), "port = 1")
        self.assertEqual((data / "cache").read_bytes(), b"keep")
        restored = sqlite3.connect(data / snapshot.DB)
        self.assertEqual(restored.execute("SELECT id FROM scores").fetchone(), (42,))
        self.assertEqual(restored.execute("PRAGMA integrity_check").fetchone(), ("ok",))
        restored.close()
        saved = next((self.target / "rollback").iterdir())
        self.command("restore.sh", "--rollback", saved)
        actual = contents(self.target)
        self.assertEqual({k: v for k, v in actual.items() if not k.startswith("rollback/")}, before)

    def test_bad_db_never_published_and_no_retention_on_failure(self):
        self.db.unlink()
        for raw in (None, b"", b"broken"):
            if raw is not None:
                self.db.write_bytes(raw)
            self.command("backup.sh", fail=True)
            self.assertEqual(list(self.backups.iterdir()), [])
        self.db.unlink()
        db = sqlite3.connect(self.db)
        db.execute("CREATE TABLE other (id INTEGER)")
        db.close()
        self.command("backup.sh", fail=True)
        self.assertEqual(list(self.backups.iterdir()), [])

    def test_retention_only_owns_old_managed_snapshots(self):
        old = self.backup().rename(self.backups / "20200101-123456")
        foreign = self.backups / "unrelated"
        unmarked = self.backups / "20200102-123456"
        unmarked.mkdir()
        shutil.copytree(old, foreign)
        extra = self.backups / "20200103-123456"
        shutil.copytree(old, extra)
        (extra / "keep").touch()
        for folder in (old, foreign, unmarked, extra):
            timestamp = time.time() - 16 * 86400
            os.utime(folder, (timestamp, timestamp))
        self.db.rename(self.root / "saved")
        self.command("backup.sh", fail=True)
        self.assertTrue(old.exists())
        (self.root / "saved").rename(self.db)
        self.command("backup.sh")
        self.assertFalse(old.exists())
        self.assertTrue(foreign.exists())
        self.assertTrue(unmarked.exists())
        self.assertTrue((extra / "keep").exists())

    def test_scripts_refuse_concurrent_changes(self):
        source = self.backup()
        with snapshot.exclusive(self.root):
            self.command("backup.sh", fail=True)
        with snapshot.exclusive(self.target):
            self.assert_rejected(source)

    def test_failed_manual_rollback_preserves_checkpoint_and_current_data(self):
        source = self.backup()
        self.command("restore.sh", source, self.target)
        saved = next((self.target / "rollback").iterdir())
        before = contents(self.target)
        real_rename = Path.rename

        def rename(path, dest):
            if path == saved / "avatars":
                raise OSError("simulated checkpoint failure")
            return real_rename(path, dest)

        with patch.object(Path, "rename", rename), self.assertRaisesRegex(OSError, "simulated"):
            snapshot.undo(saved)
        self.assertEqual(contents(self.target), before)
        self.command("restore.sh", "--rollback", saved)
        self.assertEqual(contents(self.target / "data/avatars"), {"2": b"media"})

    def test_checksums_and_missing_files(self):
        source = self.backup()
        for item in source.iterdir():
            original = item.read_bytes()
            item.write_bytes(original + b"x")
            self.assert_rejected(source)
            item.unlink()
            self.assert_rejected(source)
            item.write_bytes(original)

    def test_bad_archives_even_with_matching_checksums(self):
        source = self.backup()
        for name in snapshot.MEDIA:
            path = source / (name + ".tar.gz")
            raw = path.read_bytes()
            for invalid in (b"bad", raw[:-5]):
                path.write_bytes(invalid)
                (source / snapshot.MANIFEST).write_text(snapshot.checksums(source))
                self.assert_rejected(source)
            with tarfile.open(path, "w:gz") as tar:
                tar.add(source / snapshot.CONFIG, arcname="unexpected/file")
            (source / snapshot.MANIFEST).write_text(snapshot.checksums(source))
            self.assert_rejected(source)
            path.write_bytes(raw)

    def test_legacy_backup_without_avatars_preserves_current_avatars(self):
        source = self.backup()
        for name in ("FORMAT", snapshot.MANIFEST, "avatars.tar.gz"):
            (source / name).unlink()
        self.command("restore.sh", source, self.target)
        self.assertEqual(contents(self.target / "data/avatars"), {"2": b"media"})
        self.assertEqual(contents(self.target / "data/replays"), {"1": b"media"})
        (source / snapshot.DB).write_bytes(b"invalid")
        self.assert_rejected(source)

    def strip_banners(self, source):
        # Simulate a snapshot-v1 backup from before profile banners:
        # no banners.tar.gz, and a manifest that never listed it.
        (source / "banners.tar.gz").unlink()
        (source / snapshot.MANIFEST).write_text(snapshot.checksums(source))

    def test_old_v1_snapshot_without_banners_restores_and_preserves_banners(self):
        source = self.backup()
        self.assertTrue((source / "banners.tar.gz").exists())
        self.strip_banners(source)
        self.command("restore.sh", source, self.target)
        # Current banners survive; everything else comes from the snapshot.
        self.assertEqual(contents(self.target / "data/banners"), {"2": b"media"})
        self.assertEqual(contents(self.target / "data/replays"), {"1": b"media"})
        self.assertEqual(contents(self.target / "data/avatars"), {"1": b"media"})
        saved = next((self.target / "rollback").iterdir())
        self.command("restore.sh", "--rollback", saved)
        self.assertEqual(contents(self.target / "data/banners"), {"2": b"media"})
        self.assertEqual(contents(self.target / "data/replays"), {"2": b"media"})

    def test_prune_old_v1_snapshot_without_banners(self):
        old = self.backup().rename(self.backups / "20200101-123456")
        self.strip_banners(old)
        timestamp = time.time() - 16 * 86400
        os.utime(old, (timestamp, timestamp))
        self.command("backup.sh")  # a fresh backup triggers retention prune
        self.assertFalse(old.exists())

    def test_empty_media_and_fresh_target(self):
        for name in snapshot.MEDIA:
            shutil.rmtree(self.root / "data" / name)
        source = self.backup()
        for dest in (self.target, self.root / "new"):
            self.command("restore.sh", source, dest)
            for name in snapshot.MEDIA:
                self.assertEqual(list((dest / "data" / name).iterdir()), [])

    def test_failure_during_install_rolls_back_every_move(self):
        source = self.backup()
        for name in snapshot.SIDECARS:
            (self.target / "data" / name).write_bytes(b"previous")
        before = contents(self.target)
        real_rename = Path.rename
        for fail_on in (snapshot.DB, "replays", "avatars", snapshot.CONFIG):
            def rename(path, dest):
                if path.parent.name.startswith(".staging-") and path.name == fail_on:
                    raise OSError("simulated rename failure")
                return real_rename(path, dest)

            with patch.object(Path, "rename", rename), self.assertRaisesRegex(OSError, "simulated"):
                snapshot.restore(source, self.target)
            self.assertEqual(contents(self.target), before)
            self.assertEqual(list((self.target / "rollback").iterdir()), [])

    def test_pack_retries_on_vanishing_file(self):
        src = self.root / "data" / "replays"
        archive = self.root / "replays.tar.gz"
        real_pack_once = snapshot._pack_once
        calls = 0

        def flaky(s, d):
            nonlocal calls
            calls += 1
            if calls == 1:
                raise FileNotFoundError("staged file finalized mid-pack")
            return real_pack_once(s, d)

        with patch.object(snapshot, "_pack_once", flaky):
            snapshot.pack(src, archive)
        self.assertEqual(calls, 2)
        self.assertTrue(archive.is_file())

        with patch.object(snapshot, "_pack_once", side_effect=FileNotFoundError("gone")):
            with self.assertRaisesRegex(RuntimeError, "media changed during snapshot"):
                snapshot.pack(src, archive)


if __name__ == "__main__":
    unittest.main(verbosity=2)
