"""Offline Linux diagnostics for a detached SQLite copy or completed snapshots."""
import argparse
from contextlib import closing
from datetime import datetime, timezone
import json
from pathlib import Path
import re
import sqlite3
import sys

import offsite
import snapshot


# The original owner is determined before comparing users, across modes and RX.
# Old versions could mistake a later copy by B for ownership on A's repeat.
CANDIDATES = """
WITH pending AS (
    SELECT f.id AS flag_id, s.id AS score_id, s.user_id, s.beatmap_md5, s.replay_hash,
           (SELECT MIN(p.id) FROM scores p
             WHERE p.beatmap_md5=s.beatmap_md5 AND p.replay_hash=s.replay_hash
               AND p.id<s.id) AS first_score_id,
           (SELECT MIN(b.id) FROM scores b
             WHERE b.beatmap_md5=s.beatmap_md5 AND b.replay_hash=s.replay_hash
               AND b.user_id<>s.user_id AND b.id<s.id) AS copy_score_id
      FROM score_flags f JOIN scores s ON s.id=f.score_id AND s.user_id=f.user_id
     WHERE f.flag_type='replay_stealing' AND f.status='pending'
       AND s.replay_hash IS NOT NULL AND trim(s.replay_hash)<>''
)
SELECT p.flag_id, p.score_id, p.first_score_id, p.copy_score_id
  FROM pending p JOIN scores original ON original.id=p.first_score_id
 WHERE p.user_id=original.user_id AND p.first_score_id<p.copy_score_id
 ORDER BY p.flag_id
"""


def regular(path):
    offsite.require(not path.is_symlink() and path.is_file())


def candidates(path):
    regular(path)
    for suffix in ("-wal", "-shm", "-journal"):
        sidecar = path.with_name(path.name + suffix)
        offsite.require(not sidecar.exists() and not sidecar.is_symlink())
    uri = path.resolve().as_uri() + "?mode=ro&immutable=1"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA query_only=ON")
        db.row_factory = sqlite3.Row
        return [dict(row) for row in db.execute(CANDIDATES)]


def verify_copy(args, stamp, manifests):
    regular(args.receipt)
    regular(args.recipient)
    offsite.require(args.receipt.stat().st_size <= 1024)
    key = offsite.read_recipient(args.recipient)
    name = offsite.filename(stamp)
    offsite.require(offsite.entries(args.offsite) == {name, name + ".sha256"})
    checksum = offsite.verify_pair(args.offsite, name)
    expected = [offsite.source_fingerprint(key, manifests), checksum]
    offsite.require(json.loads(args.receipt.read_text()) == expected)


def inspect_backup(args, result):
    result["stage"] = "discovery"
    root = args.daily
    offsite.require(root.is_dir() and not root.is_symlink())
    stamp = max(p.name for p in root.iterdir() if re.fullmatch(r"[0-9]{8}-[0-9]{6}", p.name))
    result.update(stage="freshness", stamp=stamp)
    age = (datetime.now(timezone.utc) - offsite.timestamp(stamp)).total_seconds()
    if age < 0 or age > args.max_age_hours * 3600:
        result["reason"] = "future" if age < 0 else "stale"
        raise ValueError("invalid snapshot time")
    result.update(stage="manifest", age_seconds=int(age))
    folder = root / stamp
    manifests = [offsite.validate(folder)]
    extras = root / "extras" / stamp
    offsite.require(not extras.parent.is_symlink())
    if extras.exists() or extras.is_symlink():
        manifests.append(offsite.validate(extras, extras=True))
    result["stage"] = "database"
    result["migrations"] = offsite.verify_database(folder / snapshot.DB)
    result["stage"] = "replays"
    snapshot.verify_replay_coverage(folder / snapshot.DB, folder / "replays.tar.gz")
    result["offsite"] = "not_checked"
    if any((args.offsite, args.receipt, args.recipient)):
        result.update(stage="offsite", offsite="unverified")
        offsite.require(all((args.offsite, args.receipt, args.recipient)))
        verify_copy(args, stamp, manifests)
        result["offsite"] = "receipt_verified"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    flags = commands.add_parser("replay-flags", help="pending A-B-A cases for manual review")
    flags.add_argument("database", type=Path, help="standalone offline database copy")
    backup = commands.add_parser("backup", help="inspect the newest UTC snapshot locally")
    backup.add_argument("daily", type=Path)
    backup.add_argument("--max-age-hours", type=int, default=26)
    backup.add_argument("--offsite", type=Path, help="directory with downloaded encrypted pair")
    backup.add_argument("--receipt", type=Path, help="separately retained local receipt")
    backup.add_argument("--recipient", type=Path, help="public age recipient file")
    args = parser.parse_args()
    result = {"ok": False, "stage": args.command}
    try:
        if args.command == "replay-flags":
            result["candidates"] = candidates(args.database)
        else:
            inspect_backup(args, result)
    except Exception:
        # Paths, exception text and replay or backup contents must stay out of monitoring logs.
        print(json.dumps(result))
        return 1
    result.update(ok=True, stage="complete")
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
