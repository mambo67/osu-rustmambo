#!/usr/bin/env python3
"""Seed beatmap *metadata* from a Bancho mirror into the local SQLite DB.

Only metadata is fetched (never `.osu` files), so the Beatmaps browser and
leaderboards have something to show before players sync maps in game.
Existing rows are never overwritten: inserts use `INSERT OR IGNORE`, which
preserves any status an admin has overridden locally.

Python 3 standard library only. Examples:

    ./scripts/seed-beatmaps.py --dry-run --pages 1
    ./scripts/seed-beatmaps.py --statuses ranked,loved --pages 20
    ./scripts/seed-beatmaps.py --db data/osu_aio.db --mode 0
"""

import argparse
import json
import math
import re
import sqlite3
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

DEFAULT_BASE_URL = "https://catboy.best/api/v2/search"
USER_AGENT = "osu-rustmambo-seeder/0.1"
PAGE_LIMIT = 100
MAX_RETRIES = 3
HTTP_TIMEOUT_SECONDS = 30.0

# CLI status name -> mirror `status` query value (the mirror's `ranked` int).
STATUS_QUERY_VALUES = {
    "ranked": 1,
    "approved": 2,
    "qualified": 3,
    "loved": 4,
}

MD5_RE = re.compile(r"^[0-9a-f]{32}$")

INSERT_SQL = """
INSERT OR IGNORE INTO beatmaps
    (id, set_id, md5, title, artist, version, creator, mode, status, stars, bpm, max_combo)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
"""


def mirror_status_to_osu_stable(ranked, status):
    """Mirror `mirror_status_to_osu_stable` in crates/server/src/beatmap_cache.rs.

    A recognized status string wins; anything else falls through to the
    `ranked` integer. Result: 0=Pending/WIP/Graveyard, 2=Ranked, 3=Approved,
    4=Qualified, 5=Loved.
    """
    if isinstance(status, str):
        mapped = {
            "ranked": 2,
            "approved": 3,
            "qualified": 4,
            "loved": 5,
            "pending": 0,
            "wip": 0,
            "graveyard": 0,
        }.get(status.lower())
        if mapped is not None:
            return mapped
    return {1: 2, 2: 3, 3: 4, 4: 5}.get(ranked, 0)


def as_int(value):
    """Return `value` as an int if it is an integral JSON number, else None."""
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float) and value.is_integer():
        return int(value)
    return None


def as_nonnegative_float(value):
    """Return `value` as a finite float >= 0, else None."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    number = float(value)
    if not math.isfinite(number) or number < 0.0:
        return None
    return number


def pick_text(child_value, parent_value, default):
    for value in (child_value, parent_value):
        if isinstance(value, str) and value.strip():
            return value
    return default


def parse_child(child, parent, mode_filter):
    """Validate one child beatmap; return an INSERT row tuple or None to skip."""
    if not isinstance(child, dict) or not isinstance(parent, dict):
        return None
    if child.get("convert") is True:
        return None

    beatmap_id = as_int(child.get("id"))
    if beatmap_id is None or beatmap_id <= 0:
        return None

    set_id = as_int(child.get("beatmapset_id"))
    if set_id is None:
        set_id = as_int(child.get("set_id"))
    if set_id is None or set_id <= 0:
        set_id = as_int(parent.get("id"))
    if set_id is None or set_id <= 0:
        return None

    checksum = child.get("checksum")
    if not isinstance(checksum, str):
        return None
    md5 = checksum.strip().lower()
    if not MD5_RE.match(md5):
        return None

    mode = as_int(child.get("mode_int", child.get("mode", 0)))
    if mode is None or not 0 <= mode <= 3:
        return None
    if mode_filter is not None and mode != mode_filter:
        return None

    stars = as_nonnegative_float(child.get("difficulty_rating", 0.0))
    if stars is None:
        return None

    bpm = as_nonnegative_float(child.get("bpm"))
    if bpm is None:
        bpm = as_nonnegative_float(parent.get("bpm"))
    if bpm is None:
        # A present-but-invalid bpm on both levels is bad data; a missing
        # bpm everywhere simply means "unknown" and stores 0.0.
        if child.get("bpm") is not None or parent.get("bpm") is not None:
            return None
        bpm = 0.0

    max_combo_raw = child.get("max_combo", 0)
    if max_combo_raw is None:
        max_combo_raw = 0
    max_combo = as_int(max_combo_raw)
    if max_combo is None or max_combo < 0:
        return None

    ranked = as_int(child.get("ranked"))
    if ranked is None:
        ranked = as_int(parent.get("ranked"))
    status_text = child.get("status")
    if not isinstance(status_text, str):
        status_text = parent.get("status")
    status = mirror_status_to_osu_stable(ranked, status_text)

    return (
        beatmap_id,
        set_id,
        md5,
        pick_text(child.get("title"), parent.get("title"), "Unknown Title"),
        pick_text(child.get("artist"), parent.get("artist"), "Unknown Artist"),
        pick_text(child.get("version"), None, "Normal"),
        pick_text(child.get("creator"), parent.get("creator"), ""),
        mode,
        status,
        stars,
        bpm,
        max_combo,
    )


class FetchError(Exception):
    pass


def build_url(base_url, params):
    parts = urllib.parse.urlsplit(base_url)
    query = dict(urllib.parse.parse_qsl(parts.query))
    query.update({key: str(value) for key, value in params.items()})
    return urllib.parse.urlunsplit(
        parts._replace(query=urllib.parse.urlencode(query))
    )


def fetch_page(base_url, params, delay):
    """Fetch one search page (a JSON list of beatmapsets) with bounded retries."""
    url = build_url(base_url, params)
    last_error = None
    for attempt in range(MAX_RETRIES + 1):
        if attempt:
            backoff = min(30.0, max(delay, 0.1) * (2 ** (attempt - 1)))
            print(f"  retry {attempt}/{MAX_RETRIES} after {backoff:.1f}s: {last_error}")
            time.sleep(backoff)
        request = urllib.request.Request(
            url,
            headers={"User-Agent": USER_AGENT, "Accept": "application/json"},
        )
        try:
            with urllib.request.urlopen(request, timeout=HTTP_TIMEOUT_SECONDS) as resp:
                payload = resp.read()
        except urllib.error.HTTPError as exc:
            last_error = f"HTTP {exc.code}"
            if exc.code == 429 or 500 <= exc.code <= 599:
                retry_after = exc.headers.get("Retry-After") if exc.headers else None
                if retry_after and retry_after.isdigit():
                    last_error += f" (Retry-After: {retry_after}s)"
                continue
            raise FetchError(f"GET {url} failed: HTTP {exc.code}") from exc
        except (urllib.error.URLError, TimeoutError, OSError) as exc:
            last_error = f"network error: {exc}"
            continue
        try:
            data = json.loads(payload.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise FetchError(f"GET {url} returned invalid JSON: {exc}") from exc
        if not isinstance(data, list):
            raise FetchError(f"GET {url} did not return a JSON list of beatmapsets")
        return data
    raise FetchError(f"GET {url} failed after {MAX_RETRIES} retries: {last_error}")


def open_database(db_path, dry_run):
    """Open an existing DB without ever creating one; verify the schema."""
    path = Path(db_path)
    if not path.is_file():
        raise SystemExit(
            f"error: database not found: {db_path} "
            "(start the server once to create it, or pass --db)"
        )
    mode = "ro" if dry_run else "rw"
    uri = "file:" + urllib.parse.quote(str(path.resolve())) + f"?mode={mode}"
    conn = sqlite3.connect(uri, uri=True, timeout=15.0)
    conn.execute("PRAGMA busy_timeout = 10000")
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'beatmaps'"
    ).fetchone()
    if row is None:
        conn.close()
        raise SystemExit(f"error: no 'beatmaps' table in {db_path}; refusing to seed")
    return conn


def parse_statuses(raw):
    names = [name.strip().lower() for name in raw.split(",") if name.strip()]
    if not names:
        raise argparse.ArgumentTypeError("--statuses must name at least one status")
    unknown = [name for name in names if name not in STATUS_QUERY_VALUES]
    if unknown:
        raise argparse.ArgumentTypeError(
            f"unknown status(es): {', '.join(unknown)} "
            f"(choose from {', '.join(STATUS_QUERY_VALUES)})"
        )
    # De-duplicate while keeping the requested order.
    return list(dict.fromkeys(names))


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description="Seed beatmap metadata from a Bancho mirror into SQLite "
        "(metadata only, never .osu files; existing rows are preserved)."
    )
    parser.add_argument("--db", default="data/osu_aio.db",
                        help="SQLite database path (default: data/osu_aio.db)")
    parser.add_argument("--statuses", type=parse_statuses, default=["ranked", "loved"],
                        help="comma-separated statuses to fetch "
                        "(ranked, approved, qualified, loved; default: ranked,loved)")
    parser.add_argument("--pages", type=int, default=20,
                        help="pages per status, 100 beatmapsets each (default: 20)")
    parser.add_argument("--delay", type=float, default=1.0,
                        help="seconds between requests (default: 1.0)")
    parser.add_argument("--base-url", default=DEFAULT_BASE_URL,
                        help=f"mirror search endpoint (default: {DEFAULT_BASE_URL})")
    parser.add_argument("--mode", type=int, choices=range(4), default=None,
                        help="only seed this game mode (0=osu!, 1=taiko, 2=catch, 3=mania)")
    parser.add_argument("--dry-run", action="store_true",
                        help="fetch and report what would be added, without writing")
    args = parser.parse_args(argv)
    if args.pages < 1:
        parser.error("--pages must be >= 1")
    if not math.isfinite(args.delay) or args.delay < 0:
        parser.error("--delay must be a finite number >= 0")
    return args


def main(argv=None):
    args = parse_args(argv)
    conn = open_database(args.db, args.dry_run)

    stats = {
        "pages": 0,
        "sets": 0,
        "inserted": 0,
        "existing": 0,
        "skipped": 0,
    }
    # For --dry-run, track what already exists so "would insert" is exact.
    known_ids = set()
    known_md5s = set()
    if args.dry_run:
        for beatmap_id, md5 in conn.execute("SELECT id, md5 FROM beatmaps"):
            known_ids.add(beatmap_id)
            known_md5s.add(md5)

    first_request = True
    try:
        for status_name in args.statuses:
            for page in range(args.pages):
                if not first_request and args.delay > 0:
                    time.sleep(args.delay)
                first_request = False
                params = {
                    "status": STATUS_QUERY_VALUES[status_name],
                    "limit": PAGE_LIMIT,
                    "offset": page * PAGE_LIMIT,
                }
                if args.mode is not None:
                    params["mode"] = args.mode
                sets = fetch_page(args.base_url, params, args.delay)
                stats["pages"] += 1
                stats["sets"] += len(sets)

                rows = []
                for beatmap_set in sets:
                    if not isinstance(beatmap_set, dict):
                        stats["skipped"] += 1
                        continue
                    children = beatmap_set.get("beatmaps")
                    if not isinstance(children, list):
                        continue
                    for child in children:
                        row = parse_child(child, beatmap_set, args.mode)
                        if row is None:
                            stats["skipped"] += 1
                        else:
                            rows.append(row)

                if args.dry_run:
                    for row in rows:
                        if row[0] in known_ids or row[2] in known_md5s:
                            stats["existing"] += 1
                        else:
                            stats["inserted"] += 1
                            known_ids.add(row[0])
                            known_md5s.add(row[2])
                else:
                    before = conn.total_changes
                    conn.executemany(INSERT_SQL, rows)
                    conn.commit()  # one commit per page: never lock SQLite for long
                    inserted = conn.total_changes - before
                    stats["inserted"] += inserted
                    stats["existing"] += len(rows) - inserted

                print(
                    f"{status_name} page {page + 1}: {len(sets)} sets, "
                    f"{len(rows)} valid beatmaps "
                    f"({'would insert' if args.dry_run else 'inserted'} so far: "
                    f"{stats['inserted']})"
                )
                if len(sets) < PAGE_LIMIT:
                    break
    except FetchError as exc:
        print(f"error: {exc}", file=sys.stderr)
        print_summary(stats, conn, args.dry_run)
        conn.close()
        return 1

    print_summary(stats, conn, args.dry_run)
    conn.close()
    return 0


def print_summary(stats, conn, dry_run):
    total = conn.execute("SELECT COUNT(*) FROM beatmaps").fetchone()[0]
    inserted_label = "would_insert" if dry_run else "inserted"
    print(
        "Summary: "
        f"pages={stats['pages']} sets={stats['sets']} "
        f"{inserted_label}={stats['inserted']} existing={stats['existing']} "
        f"skipped={stats['skipped']} total_beatmaps={total}"
        + (" (dry-run, database unchanged)" if dry_run else "")
    )


if __name__ == "__main__":
    sys.exit(main())
