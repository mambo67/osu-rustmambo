#!/usr/bin/env python3
"""No network, live config or real keys. Uses age and a local rclone alias."""
import contextlib
import fcntl
import io
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import offsite
import recovery_schema
import snapshot

STAMP = "20260101-020000"
HERE = Path(__file__).resolve().parent
NAME = offsite.filename(STAMP)


def make_snapshot(root):
    data = root / "data"
    data.mkdir()
    (root / "config.toml").write_text("test-config-not-for-logs")
    (data / "replays").mkdir()
    (data / "replays/1.osr").write_bytes(b"synthetic replay")
    with contextlib.closing(sqlite3.connect(data / snapshot.DB)) as db:
        db.execute("CREATE TABLE _sqlx_migrations(version INTEGER, success INTEGER, checksum BLOB)")
        scripts, checksums = recovery_schema.migrations()
        for i, sql in enumerate(scripts, 1):
            db.executescript(sql.decode())
            db.execute("INSERT INTO _sqlx_migrations VALUES (?,1,?)", (i, checksums[i - 1]))
        db.commit()
    daily = root / "daily-backups"
    with contextlib.redirect_stdout(io.StringIO()):
        snapshot.backup(root, daily)
    next(daily.iterdir()).rename(daily / STAMP)
    extra = daily / "extras" / STAMP
    extra.mkdir(parents=True)
    for file in ("start.sh", "deploy-plan.sh"):
        (extra / file).write_text("# synthetic")
    snapshot.pack(data / "beatmaps", extra / "beatmaps.tar.gz")
    (extra / snapshot.MANIFEST).write_text(snapshot.checksums(extra))


class Offsite(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.state = self.root / "ops/offsite"
        self.remote = self.root / "fake drive" / "vault"
        self.archive = self.remote / STAMP / NAME
        self.sidecar = self.archive.with_name(NAME + ".sha256")
        self.snap = self.root / "daily-backups" / STAMP
        self.identity = self.root / "key"
        self.temp = self.root / "tmp"
        self.temp.mkdir()
        self.webhook = self.root / "private-url"
        self.webhook.write_text("https://discord.com/api/webhooks/123/SENSITIVE_MOCK_TOKEN")
        self.webhook.chmod(0o600)
        self.env = dict(HOME=str(self.root), PATH=os.environ["PATH"], TMPDIR=str(self.temp),
                        RCLONE_CONFIG=str(self.root / "rclone.conf"),
                        RECIPIENT_FILE=str(self.root / "recipient"),
                        REMOTE_NAME="fixture", REMOTE_PATH="vault")
        Path(self.env["RCLONE_CONFIG"]).write_text(
            f"[fixture]\ntype = alias\nremote = {self.remote.parent}\n")
        self.remote.parent.mkdir()
        for script in ("offsite-backup.sh", "verify-offsite-restore.sh", "snapshot.py",
                       "offsite.py", "recovery_schema.py"):
            (self.root / "scripts").mkdir(exist_ok=True)
            shutil.copy(HERE / script, self.root / "scripts" / script)
        shutil.copytree(recovery_schema.MIGRATIONS, self.root / "crates/core/migrations")
        make_snapshot(self.root)
        subprocess.run(["age-keygen", "-o", self.identity], env=self.env, capture_output=True, check=True)
        key = subprocess.check_output(["age-keygen", "-y", self.identity], env=self.env)
        Path(self.env["RECIPIENT_FILE"]).write_bytes(key)

    def cli(self, *args, verify=False, ok=True, **env):
        cmd = (["verify-offsite-restore.sh", "--identity", self.identity] if verify
               else ["offsite-backup.sh"])
        cmd[0] = self.root / "scripts" / cmd[0]
        result = subprocess.run(cmd + list(args), cwd=self.root, env={**self.env, **env},
                                capture_output=True, text=True, timeout=60)
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode == 0, ok, output)
        self.assertEqual(list(self.temp.iterdir()), [])
        self.assertNotIn("AGE-SECRET-KEY-", output)
        self.assertNotIn("test-config-not-for-logs", output)
        return output

    def test_roundtrip_and_verified_skip(self):
        before = snapshot.checksums(self.snap)
        self.assertIn("SUCCESS", self.cli())
        raw = self.archive.read_bytes()
        self.assertTrue(raw.startswith(b"age-encryption.org/v1"))
        self.assertIn("SKIP verified", self.cli())
        self.assertEqual(self.archive.read_bytes(), raw)
        self.assertIn("migrations=10 archives=OK extras=1", self.cli(verify=True))
        self.assertEqual(snapshot.checksums(self.snap), before)
        self.assertEqual(self.state.stat().st_mode & 0o777, 0o700)

    def test_legacy_pair_and_same_size_corruption(self):
        self.cli()
        next(self.state.glob("*.json")).unlink()
        self.assertIn("receipt=0", self.cli())
        raw = self.archive.read_bytes()
        self.archive.write_bytes(raw[:-1] + bytes([raw[-1] ^ 1]))
        self.assertIn("verify-existing", self.cli(ok=False))
        self.cli(verify=True, ok=False)
        self.assertIn("SUCCESS", self.cli("--force"))
        self.cli(verify=True)

    def test_both_objects_changed(self):
        self.cli()
        self.archive.write_bytes(self.archive.read_bytes() + b"changed")
        self.sidecar.write_text(f"{offsite.digest(self.archive)}  {NAME}\n")
        self.assertIn("verify-existing", self.cli(ok=False))

    def test_incomplete_wrong_name_and_malformed(self):
        self.cli()
        for payload in ("", "invalid", f"{offsite.digest(self.archive)}  ../wrong\n"):
            self.sidecar.write_text(payload)
            self.assertIn("verify-existing", self.cli(ok=False))
        self.sidecar.unlink()
        self.assertIn("verify-existing", self.cli(ok=False))
        self.assertFalse(self.sidecar.exists())

    def test_pack_only_no_remote_no_extras_wrong_key(self):
        shutil.rmtree(self.root / "daily-backups/extras")
        out = self.root / "out"
        out.mkdir()
        self.assertIn("PACK_ONLY_OK", self.cli("--pack-only", out, REMOTE_NAME=""))
        self.assertFalse(self.remote.exists())
        self.assertIn("extras=0", self.cli("--local-dir", out, verify=True))
        self.identity.unlink()
        subprocess.run(["age-keygen", "-o", self.identity], env=self.env, capture_output=True, check=True)
        self.cli("--local-dir", out, verify=True, ok=False)

    def test_modified_source_and_invalid_manifest(self):
        self.cli()
        (self.snap / "config.toml").write_text("changed")
        self.assertIn("phase=snapshot", self.cli(ok=False))
        (self.snap / snapshot.MANIFEST).write_text(snapshot.checksums(self.snap))
        self.assertIn("verify-existing", self.cli(ok=False))
        (self.snap / snapshot.MANIFEST).write_text("")
        self.cli(ok=False)

    def pack_legacy(self, out):
        bundle = self.root / "legacy.tar.gz"
        with tarfile.open(bundle, "w:gz", format=tarfile.GNU_FORMAT) as tar:
            tar.add(self.snap, arcname="./snapshot")
            tar.add(self.root / "daily-backups/extras" / STAMP, arcname="./extras")
        subprocess.run(["age", "-R", self.env["RECIPIENT_FILE"], "-o", out / NAME, bundle],
                       env=self.env, capture_output=True, check=True)
        (out / (NAME + ".sha256")).write_text(f"{offsite.digest(out / NAME)}  {NAME}\n")

    def test_existing_legacy_bundle(self):
        out = self.root / "legacy"
        out.mkdir()
        self.pack_legacy(out)
        self.assertIn("RESTORE_DRILL_OK", self.cli("--local-dir", out, verify=True))

    def test_bad_ledger_restore_fails(self):
        with contextlib.closing(sqlite3.connect(self.snap / snapshot.DB)) as db:
            db.execute("UPDATE _sqlx_migrations SET success=0")
            db.commit()
        (self.snap / snapshot.MANIFEST).write_text(snapshot.checksums(self.snap))
        out = self.root / "out"
        out.mkdir()
        self.assertIn("phase=snapshot", self.cli(ok=False))
        self.pack_legacy(out)
        self.cli("--local-dir", out, verify=True, ok=False)

    def test_reject_links_and_traversal(self):
        (self.snap / "link").symlink_to(self.identity)
        self.cli(ok=False)
        for name in ("../outside", "/absolute", "snapshot/../config.toml", "snapshot/config.toml"):
            path = self.root / "bad.tgz"
            with tarfile.open(path, "w:gz") as tar:
                entry = tarfile.TarInfo(name)
                if name == "snapshot/config.toml":
                    entry.type = tarfile.SYMTYPE
                    entry.linkname = "../outside"
                tar.addfile(entry)
            with self.assertRaises(ValueError):
                offsite.extract(path, self.temp)

    def test_retention(self):
        for i in (1, 2, 3):
            stamp = f"2020010{i}-010000"
            folder = self.remote / stamp
            folder.mkdir(parents=True)
            for suffix in ("", ".sha256"):
                (folder / (offsite.filename(stamp) + suffix)).write_bytes(b"x")
        (self.remote / "unrelated").mkdir()
        self.assertIn("pruned=2", self.cli(MIN_KEEP="2"))
        self.assertEqual({d.name for d in self.remote.iterdir()}, {"unrelated", "20200103-010000", STAMP})

    def test_incomplete_recent_directory_cannot_displace_a_backup(self):
        old = "20200101-010000"
        folder = self.remote / old
        folder.mkdir(parents=True)
        for suffix in ("", ".sha256"):
            (folder / (offsite.filename(old) + suffix)).write_bytes(b"stored")
        (self.remote / "20200102-010000").mkdir()
        self.assertIn("phase=retention", self.cli(ok=False, MIN_KEEP="2"))
        self.assertEqual(len(list(folder.iterdir())), 2)

    def test_skip_and_failure_never_prune(self):
        self.cli()
        old = self.remote / "20190101-010000"
        old.mkdir()
        marker = old / "unrelated"
        marker.write_text("keep")
        self.assertIn("SKIP verified", self.cli(MIN_KEEP="1"))
        self.archive.unlink()
        self.assertIn("verify-existing", self.cli(ok=False, MIN_KEEP="1"))
        self.assertEqual(marker.read_text(), "keep")

    def test_recipient_change_and_disabled_notifications(self):
        self.cli()
        other = self.root / "new-key"
        subprocess.run(["age-keygen", "-o", other], env=self.env, capture_output=True, check=True)
        Path(self.env["RECIPIENT_FILE"]).write_bytes(
            subprocess.check_output(["age-keygen", "-y", other], env=self.env))
        result = self.cli(ok=False)
        self.assertIn("phase=verify-existing", result)
        self.assertIn("discord=disabled", result)

    def test_remote_readback_detects_changed_data(self):
        self.cli()
        self.archive.write_bytes(b"age-encryption.org/v1\nwrong")
        self.sidecar.write_text(f"{offsite.digest(self.archive)}  {NAME}\n")
        with patch.dict(os.environ, self.env, clear=True), self.assertRaises(ValueError):
            offsite.download(f"fixture:vault/{STAMP}", self.temp, NAME, "0" * 64)

    def test_lock_and_invalid_settings(self):
        self.state.mkdir(parents=True)
        with (self.state / ".offsite.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.assertIn("phase=lock", self.cli(ok=False))
        for env in (dict(MIN_KEEP="0"), dict(RETENTION_DAYS="-1"), dict(REMOTE_PATH="../oops"),
                    dict(REMOTE_NAME=""), dict(RECIPIENT_FILE=str(self.identity))):
            self.cli(ok=False, **env)
        self.assertFalse(self.remote.exists())

    def test_alerts_and_no_pruning_on_failure(self):
        args = type("Args", (), dict(stamp=STAMP, remote="fixture", remote_path="vault",
                                    force=False, pack_only=None))
        env = dict(self.env, OFFSITE_DISCORD_WEBHOOK_FILE=str(self.webhook))
        for phase in ("upload", "verify-upload", "verify-existing", "remote-list", "retention"):
            def fake(*cmd, **kw):
                if cmd[0] == "age" and "-o" in cmd:
                    Path(cmd[4]).write_bytes(b"age-encryption.org/v1\nfixture")
                if cmd[1] == "copy" and phase == "upload":
                    raise subprocess.CalledProcessError(17, cmd, stderr=b"SENSITIVE_ERROR")
                return b"[]"

            output = io.StringIO()
            with patch.dict(os.environ, env, clear=True), patch.object(offsite, "ROOT", self.root), \
                    patch.object(offsite, "STATE", self.state), patch.object(offsite, "run", fake), \
                    patch.object(offsite, "stamps", return_value=[STAMP] if phase == "verify-existing" else []) as stamps, \
                    patch.object(offsite, "download", side_effect=None if phase == "retention" else ValueError), \
                    patch.object(offsite, "prune", side_effect=OSError) as prune, \
                    patch.object(offsite.http.client, "HTTPSConnection") as http, \
                    contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                if phase == "remote-list":
                    stamps.side_effect = subprocess.CalledProcessError(17, ["rclone"])
                conn = http.return_value
                conn.getresponse.return_value.status = 204
                self.assertNotEqual(offsite.backup(args), 0)
                self.assertEqual(prune.call_count, int(phase == "retention"))
                conn.request.assert_called_once()
                payload = json.loads(conn.request.call_args.args[2])
                self.assertIn("phase=" + phase, payload["content"])
                self.assertEqual(payload["allowed_mentions"]["parse"], [])
                self.assertIn("discord=sent", output.getvalue())
                self.assertNotIn("SENSITIVE", output.getvalue() + str(payload)
                                 + (self.state / "offsite-backup.log").read_text())

    def test_webhook_failure_preserves_exit(self):
        args = type("Args", (), dict(stamp=STAMP, remote="fixture", remote_path="vault",
                                    force=False, pack_only=None))
        with patch.dict(os.environ, dict(self.env, OFFSITE_DISCORD_WEBHOOK_FILE=str(self.webhook)), clear=True), \
                patch.object(offsite, "ROOT", self.root), patch.object(offsite, "STATE", self.state), \
                patch.object(offsite, "stamps", side_effect=subprocess.CalledProcessError(17, [])), \
                patch.object(offsite.http.client, "HTTPSConnection") as http, \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            http.return_value.getresponse.return_value.status = 429
            self.assertEqual(offsite.backup(args), 17)
            http.side_effect = TimeoutError
            self.assertEqual(offsite.backup(args), 17)
            self.assertIn("discord=failed", (self.state / "offsite-backup.log").read_text())
            http.reset_mock()
            self.webhook.chmod(0o644)
            self.assertEqual(offsite.backup(args), 17)
            http.assert_not_called()


if __name__ == "__main__":
    unittest.main(verbosity=2)
