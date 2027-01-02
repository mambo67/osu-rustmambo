"""Exercise 0.4.19 and 0.4.20 rollback behavior using two binaries and only synthetic data."""
import argparse
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tomllib
import unittest
from unittest.mock import patch

import replay_test_support as support


class Rollback(support.Sandbox):
    def report(self):
        # Take a consistent standalone copy, including any committed WAL changes.
        copy = self.root / "review.db"
        with support.database(self.db) as source, closing(sqlite3.connect(copy)) as dest:
            source.backup(dest)
        before = copy.read_bytes()
        output = subprocess.check_output(
            [sys.executable, "-B", support.HERE / "recovery-report.py", "replay-flags", copy],
            timeout=20)
        self.assertEqual(before, copy.read_bytes())
        return json.loads(output)["candidates"]

    def test_returning_submitter(self):
        manifest = support.HERE.parent / "Cargo.toml"
        version = tomllib.loads(manifest.read_text())["workspace"]["package"]["version"]
        def reported_version(binary):
            output = subprocess.check_output([binary, "--version"], cwd=self.root, timeout=10)
            return output.decode().split()[1]
        previous = reported_version(self.previous)
        self.assertIn(previous, ("0.4.19", "0.4.20"))
        self.assertEqual(reported_version(support.BINARY), version)

        with self.server(), support.database(self.db) as db:
            for user in (2, 3):
                db.execute("INSERT INTO users(id,username,safe_name,email,password_hash) "
                           "VALUES(?,?,?,?, 'unused')", (user, str(user), str(user), str(user)))
            for user, mods in [(2, 0), (3, 0), (2, 128)]:
                db.execute("""INSERT INTO scores
                    (user_id,beatmap_md5,replay_hash,mode,score,max_combo,count_300,
                     count_100,count_50,count_miss,grade,accuracy,mods)
                    VALUES(?,?,?,0,1000,1,1,0,0,0,'X',100,?)""",
                           (user, "a"*32, support.digest(b"shared replay"), mods))

        for step, binary in enumerate((support.BINARY, self.previous, support.BINARY)):
            with patch.object(support, "BINARY", binary), self.server():
                reported = self.report()
                with support.database(self.db) as db:
                    flags = db.execute("SELECT score_id,user_id,status FROM score_flags "
                                       "WHERE flag_type='replay_stealing' ORDER BY score_id").fetchall()
                    self.assertEqual(db.execute("SELECT SUM(restricted) FROM users").fetchone(), (0,))
                    self.assertEqual(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
                    self.assertFalse(db.execute("PRAGMA foreign_key_check").fetchall())
                legacy_flag = step > 0 and previous == "0.4.19"
                self.assertEqual(flags, [(2, 3, "pending")] + ([(3, 2, "pending")] if legacy_flag else []))
                self.assertEqual([(r["first_score_id"], r["copy_score_id"], r["score_id"])
                                  for r in reported], [(1, 2, 3)] if legacy_flag else [])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path, help="trusted sandbox v0.4.19 or v0.4.20 binary")
    Rollback.previous = parser.parse_args().previous.resolve(strict=True)
    unittest.main(argv=[sys.argv[0]], verbosity=2)
