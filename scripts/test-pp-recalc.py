#!/usr/bin/env python3
"""Black-box PP regressions. Run with a compiled server path. Synthetic SQLite only."""
import hashlib
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

BINARY = None


def beatmap(bid, step=500):
    return (
        f"osu file format v14\n[General]\nMode:0\n[Metadata]\nBeatmapID:{bid}\n"
        "[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:7\n"
        "ApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n"
        "[TimingPoints]\n0,500,4,2,0,100,1,0\n[HitObjects]\n"
        + "".join(f"{128+i%2*200},160,{1000+i*step},1,0,0:0:0:0:\n" for i in range(80))
    ).encode()


class Recalc(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.env = dict(HOME=tmp.name, PATH=os.defpath, RUST_LOG="info",
                        TOKIO_WORKER_THREADS="1", OSU_HOST="127.0.0.1")
        self.cli("--migrate-only")
        self.maps = self.root / "data/beatmaps"
        self.maps.mkdir(exist_ok=True)
        self.db = sqlite3.connect(self.root / "data/osu_aio.db", isolation_level=None)
        self.addCleanup(self.db.close)
        self.db.execute("PRAGMA foreign_keys=ON")

    def cli(self, arg="--recalc-all-pp"):
        p = subprocess.run([BINARY, arg], cwd=self.root, env=self.env, timeout=30,
                           text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.assertEqual(p.returncode, 0, p.stdout)
        return p.stdout

    def seed(self, bid=101, users=(101, 102), rx=(False, True), reverse=False):
        content = beatmap(bid)
        md5 = hashlib.md5(content).hexdigest()
        (self.maps / f"{bid}.osu").write_bytes(content)
        self.db.execute("""INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator,status)
            VALUES(?,1,?,'QA','QA','QA','QA',2)""", (bid, md5))
        for uid in users:
            self.db.execute("""INSERT OR IGNORE INTO users(id,username,safe_name,email,password_hash)
                VALUES(?,?,?,?,?)""", (uid, str(uid), str(uid), f"{uid}@example.org", "fixture"))
            self.db.execute("INSERT OR IGNORE INTO user_stats(user_id,mode) VALUES(?,0)", (uid,))
            for relax in rx:
                mods = (128 if relax else 0) | (8 if (uid % 2 == 0) ^ reverse else 0)
                tier = "cursor_simulated" if relax else "simulated_verified"
                self.db.execute("""INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,
                    count_300,count_100,count_50,count_miss,grade,accuracy,pp,verification_status,mods)
                    VALUES(?,?,0,84000,80,80,0,0,0,'X',100,0,?,?)""", (uid, md5, tier, mods))
        return md5

    def snapshot(self):
        return {name: self.db.execute(f"SELECT * FROM {name} ORDER BY rowid").fetchall()
                for name in ("scores", "user_stats", "user_stats_rx", "user_rank_history")}

    def check_ranks(self, rx):
        # Compute eligibility from fixture PBs independently of the server's rank query.
        table = "user_stats_rx" if rx else "user_stats"
        mode = "" if rx else "AND t.mode=0"
        tier = "cursor_simulated" if rx else "simulated_verified"
        expected = self.db.execute(f"""SELECT t.user_id,t.pp,t.accuracy FROM {table} t
            JOIN users u ON u.id=t.user_id WHERE u.restricted=0 AND u.id!=1 {mode}
            AND EXISTS(SELECT 1 FROM scores s JOIN beatmaps b ON b.md5=s.beatmap_md5
              WHERE s.user_id=t.user_id AND s.status=2 AND s.mode=0 AND b.status IN (2,3)
              AND s.verification_status=? AND (s.mods & 128)=?)
            ORDER BY t.pp DESC,t.ranked_score DESC,t.user_id""", (tier, 128 if rx else 0)).fetchall()
        actual = self.db.execute("""SELECT user_id,global_rank,pp,accuracy FROM user_rank_history
            WHERE day=date('now') AND mode=0 AND rx=? ORDER BY global_rank,user_id""", (rx,)).fetchall()
        self.assertTrue(expected)
        self.assertEqual(actual, [(uid, i, pp, acc) for i, (uid, pp, acc) in enumerate(expected, 1)])
        self.assertEqual(self.db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
        self.assertEqual(self.db.execute("PRAGMA foreign_key_check").fetchall(), [])

    def test_wrong_revision_preserves_pb_and_stats(self):
        self.seed()
        self.cli()
        before = self.snapshot()
        (self.maps / "101.osu").write_bytes(beatmap(101, 250))
        result = self.cli()
        self.assertIn("maps_failed: 1", result)
        self.assertIn("scores_updated: 0", result)
        self.assertEqual(before, self.snapshot())

    def test_mixed_batch(self):
        for bid in (101, 102, 103):
            self.seed(bid)
        (self.maps / "102.osu").write_bytes(beatmap(102, 250))
        (self.maps / "103.osu").unlink()
        result = self.cli()
        for item in ("maps_scanned: 3", "maps_updated: 1", "scores_updated: 4",
                     "maps_failed: 1", "maps_skipped_missing_file: 1"):
            self.assertIn(item, result)
        for bid, pp in self.db.execute("SELECT b.id,s.pp FROM scores s JOIN beatmaps b ON b.md5=s.beatmap_md5"):
            self.assertEqual(pp > 0, bid == 101)

    def test_first_pass_and_retry(self):
        self.seed()
        self.cli()
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM scores WHERE pp>0").fetchone(), (4,))
        first = self.snapshot()
        self.cli()
        self.assertEqual(first, self.snapshot())
        for rx in (False, True):
            self.check_ranks(rx)

    def test_rebuild_from_stale_totals(self):
        self.seed()
        self.db.execute("UPDATE scores SET pp=user_id")
        self.db.execute("INSERT INTO user_stats_rx(user_id) SELECT user_id FROM user_stats WHERE user_id>=101")
        self.cli("--rebuild-stats")
        for rx in (False, True):
            self.check_ranks(rx)

    def test_rebuild_nonstandard_and_pruning(self):
        self.seed(rx=(False,))
        self.db.execute("UPDATE user_stats SET mode=1 WHERE user_id>=101")
        self.db.execute("UPDATE scores SET mode=1,pp=user_id")
        self.db.execute("UPDATE beatmaps SET mode=1")
        for days in (-91, -10):
            self.db.execute("""INSERT INTO user_rank_history(user_id,mode,rx,day,global_rank)
                VALUES(101,1,0,date('now',?),9)""", (f"{days} days",))
        self.cli("--rebuild-stats")
        self.assertEqual(self.db.execute("""SELECT user_id,global_rank FROM user_rank_history
            WHERE mode=1 AND rx=0 ORDER BY day,user_id""").fetchall(),
            [(101, 9), (101, 2), (102, 1)])
        self.assertEqual(self.db.execute("SELECT count(*) FROM user_rank_history WHERE rx=1").fetchone(), (0,))

    def test_other_map_displacement_and_retry(self):
        self.seed(users=(101,))
        self.cli()
        self.seed(102, users=(102, 104, 106))
        self.db.execute("UPDATE users SET restricted=1 WHERE id=104")
        self.seed(103, users=(107,))
        self.db.execute("UPDATE beatmaps SET status=5 WHERE id=103")
        self.db.execute("""CREATE TRIGGER stop_batch BEFORE UPDATE OF pp ON scores
            WHEN NEW.user_id=102 BEGIN SELECT RAISE(ABORT,'test interruption'); END""")
        self.assertIn("maps_failed: 1", self.cli())
        self.assertEqual(self.db.execute("SELECT max(pp) FROM scores WHERE user_id=102").fetchone(), (0.0,))
        self.db.execute("DROP TRIGGER stop_batch")
        self.cli()
        for rx in (False, True):
            self.check_ranks(rx)
        first = self.snapshot()
        self.cli()
        self.assertEqual(first, self.snapshot())

    def test_ties_and_reverse_order(self):
        self.seed(users=(106, 104, 103, 101), reverse=True)
        self.db.execute("UPDATE scores SET score=85000 WHERE user_id=103")
        self.cli()
        for rx in (False, True):
            self.check_ranks(rx)


if __name__ == "__main__":
    BINARY = Path(sys.argv.pop(1)).resolve(strict=True)
    unittest.main(verbosity=2)
