"""Offline tests for seed-beatmaps.py: mock mirror on 127.0.0.1, temp SQLite.

No real network is contacted. The database schema comes from the real
migration file so the seeder is always tested against production shape.
"""
import hashlib
import importlib.util
import json
import sqlite3
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parent.parent
SEED_SCRIPT = ROOT / "scripts" / "seed-beatmaps.py"
MIGRATION = ROOT / "crates" / "core" / "migrations" / "0001_init.sql"

_spec = importlib.util.spec_from_file_location("seed_beatmaps", SEED_SCRIPT)
seed = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(seed)


def md5_of(text):
    return hashlib.md5(text.encode()).hexdigest()


def child(beatmap_id, set_id, **overrides):
    row = {
        "id": beatmap_id,
        "beatmapset_id": set_id,
        "checksum": md5_of(f"beatmap-{beatmap_id}"),
        "version": "Insane",
        "mode_int": 0,
        "difficulty_rating": 5.25,
        "bpm": 180.0,
        "max_combo": 1234,
        "convert": False,
    }
    row.update(overrides)
    return row


def beatmap_set(set_id, children, **overrides):
    row = {
        "id": set_id,
        "title": f"Song {set_id}",
        "artist": "Artist",
        "creator": "Mapper",
        "ranked": 1,
        "status": "ranked",
        "bpm": 180.0,
        "beatmaps": children,
    }
    row.update(overrides)
    return row


class MockMirror:
    """Programmable search endpoint: queues of (status_code, payload) per page."""

    def __init__(self):
        self.queues = {}
        self.requests = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                parts = urlsplit(self.path)
                query = {k: v[0] for k, v in parse_qs(parts.query).items()}
                outer.requests.append(
                    {"path": parts.path, "query": query,
                     "user_agent": self.headers.get("User-Agent")}
                )
                key = (query.get("status"), query.get("offset"))
                queue = outer.queues.get(key) or [(200, [])]
                code, payload = queue.pop(0) if len(queue) > 1 else queue[0]
                body = json.dumps(payload).encode()
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.base_url = f"http://127.0.0.1:{self.server.server_address[1]}/api/v2/search"

    def add_page(self, status, offset, responses):
        """responses: list of (code, payload); consumed in order, last repeats."""
        self.queues[(str(status), str(offset))] = list(responses)

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class SeedBeatmapsTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.db_path = Path(work.name) / "osu_aio.db"
        conn = sqlite3.connect(self.db_path)
        conn.executescript(MIGRATION.read_text())
        conn.commit()
        conn.close()
        self.mirror = MockMirror()
        self.addCleanup(self.mirror.close)

    def run_seed(self, *extra_args, db=None):
        return subprocess.run(
            [sys.executable, "-B", str(SEED_SCRIPT),
             "--db", str(db or self.db_path),
             "--base-url", self.mirror.base_url,
             "--delay", "0", *extra_args],
            capture_output=True, text=True, timeout=60,
        )

    def rows(self):
        conn = sqlite3.connect(self.db_path)
        try:
            return conn.execute(
                "SELECT id, set_id, md5, title, artist, version, creator, "
                "mode, status, stars, bpm, max_combo FROM beatmaps ORDER BY id"
            ).fetchall()
        finally:
            conn.close()

    def test_status_mapping_matches_rust(self):
        cases = [
            ((1, "ranked"), 2), ((2, "approved"), 3), ((3, "qualified"), 4),
            ((4, "loved"), 5), ((0, "pending"), 0), ((-1, "wip"), 0),
            ((-2, "graveyard"), 0),
            ((1, None), 2), ((2, None), 3), ((3, None), 4), ((4, None), 5),
            ((0, None), 0), ((None, None), 0),
            # Unknown status string falls through to the ranked integer.
            ((4, "something-else"), 5),
            # Recognized status string wins over the ranked integer.
            ((1, "loved"), 5),
        ]
        for (ranked, status), expected in cases:
            with self.subTest(ranked=ranked, status=status):
                self.assertEqual(
                    seed.mirror_status_to_osu_stable(ranked, status), expected
                )

    def test_seed_parses_catboy_shape_and_maps_statuses(self):
        sets = [
            beatmap_set(1, [child(11, 1, checksum=md5_of("a").upper())]),
            beatmap_set(2, [child(21, 2)], ranked=2, status="approved"),
            beatmap_set(3, [child(31, 3)], ranked=3, status="qualified"),
            beatmap_set(4, [child(41, 4)], ranked=4, status="loved"),
            beatmap_set(5, [child(51, 5)], ranked=0, status="pending"),
            beatmap_set(6, [child(61, 6)], ranked=-1, status="wip"),
            beatmap_set(7, [child(71, 7)], ranked=-2, status="graveyard"),
            # Child without title/artist/creator/bpm/version falls back to set.
            beatmap_set(8, [child(81, 8, version="", bpm=None)],
                        title="Fallback Title", bpm=140.0),
        ]
        self.mirror.add_page(1, 0, [(200, sets)])
        result = self.run_seed("--statuses", "ranked", "--pages", "5")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("inserted=8", result.stdout)
        self.assertIn("total_beatmaps=8", result.stdout)

        rows = {row[0]: row for row in self.rows()}
        self.assertEqual([rows[i][8] for i in (11, 21, 31, 41, 51, 61, 71)],
                         [2, 3, 4, 5, 0, 0, 0])
        # Checksum normalized to lowercase.
        self.assertEqual(rows[11][2], md5_of("a"))
        # Parent fallbacks and version default.
        self.assertEqual(rows[81][3], "Fallback Title")
        self.assertEqual(rows[81][5], "Normal")
        self.assertEqual(rows[81][10], 140.0)
        # Generic User-Agent, correct search params.
        request = self.mirror.requests[0]
        self.assertEqual(request["user_agent"], "osu-rustmambo-seeder/0.1")
        self.assertEqual(request["query"]["status"], "1")
        self.assertEqual(request["query"]["limit"], "100")
        self.assertEqual(request["query"]["offset"], "0")
        # Short page (< limit) stops pagination.
        self.assertEqual(len(self.mirror.requests), 1)

        conn = sqlite3.connect(self.db_path)
        try:
            self.assertEqual(
                conn.execute("PRAGMA integrity_check").fetchone()[0], "ok"
            )
        finally:
            conn.close()

    def test_invalid_children_are_skipped(self):
        children = [
            child(11, 1),                                   # valid
            child(12, 1, checksum="not-a-md5"),             # bad md5
            child(0, 1),                                    # id <= 0
            child(-3, 1),                                   # id <= 0
            child(13, 1, convert=True),                     # convert
            child(14, 1, mode_int=9),                       # mode out of range
            child(15, 1, difficulty_rating=-1.0),           # negative stars
            child(16, 1, max_combo=-5),                     # negative combo
        ]
        self.mirror.add_page(1, 0, [(200, [beatmap_set(1, children)])])
        result = self.run_seed("--statuses", "ranked", "--pages", "1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("inserted=1", result.stdout)
        self.assertIn("skipped=7", result.stdout)
        self.assertEqual([row[0] for row in self.rows()], [11])

    def test_insert_or_ignore_preserves_existing_row(self):
        conn = sqlite3.connect(self.db_path)
        conn.execute(
            "INSERT INTO beatmaps (id, set_id, md5, title, artist, version, "
            "creator, mode, status, stars, bpm, max_combo) VALUES "
            "(11, 1, ?, 'Admin Title', 'Artist', 'Insane', 'Mapper', 0, 5, 1.0, 100.0, 10)",
            (md5_of("beatmap-11"),),
        )
        conn.commit()
        conn.close()

        self.mirror.add_page(1, 0, [(200, [beatmap_set(1, [child(11, 1), child(12, 1)])])])
        result = self.run_seed("--statuses", "ranked", "--pages", "1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("inserted=1", result.stdout)
        self.assertIn("existing=1", result.stdout)
        rows = {row[0]: row for row in self.rows()}
        self.assertEqual(rows[11][3], "Admin Title")  # not overwritten
        self.assertEqual(rows[11][8], 5)              # admin status preserved

    def test_dry_run_does_not_modify_database(self):
        self.mirror.add_page(1, 0, [(200, [beatmap_set(1, [child(11, 1), child(12, 1)])])])
        result = self.run_seed("--statuses", "ranked", "--pages", "1", "--dry-run")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("would_insert=2", result.stdout)
        self.assertEqual(self.rows(), [])

    def test_pagination_stops_on_short_page(self):
        full_page = [
            beatmap_set(1000 + i, [child(100000 + i, 1000 + i)])
            for i in range(100)
        ]
        short_page = [beatmap_set(2000, [child(200000, 2000)])]
        self.mirror.add_page(1, 0, [(200, full_page)])
        self.mirror.add_page(1, 100, [(200, short_page)])
        result = self.run_seed("--statuses", "ranked", "--pages", "10")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("pages=2", result.stdout)
        self.assertIn("inserted=101", result.stdout)
        offsets = [r["query"]["offset"] for r in self.mirror.requests]
        self.assertEqual(offsets, ["0", "100"])

    def test_retry_backoff_on_429_and_503(self):
        page = [beatmap_set(1, [child(11, 1)])]
        self.mirror.add_page(1, 0, [(429, {}), (503, {}), (200, page)])
        result = self.run_seed("--statuses", "ranked", "--pages", "1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("inserted=1", result.stdout)
        self.assertEqual(len(self.mirror.requests), 3)

    def test_missing_database_errors_without_creating_file(self):
        missing = self.db_path.parent / "missing.db"
        result = self.run_seed("--statuses", "ranked", "--pages", "1", db=missing)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(missing.exists())

    def test_database_without_beatmaps_table_errors(self):
        bare = self.db_path.parent / "bare.db"
        sqlite3.connect(bare).close()
        result = self.run_seed("--statuses", "ranked", "--pages", "1", db=bare)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("beatmaps", result.stderr + result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
