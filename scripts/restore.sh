#!/usr/bin/env bash
set -euo pipefail
umask 077

if [ "$#" -lt 1 ]; then
  echo "Usage: $0 <backup_dir> [target_root]" >&2
  exit 1
fi

BACKUP_SRC="$1"
TARGET_ROOT="${2:-$(cd "$(dirname "$0")/.." && pwd)}"

if [ ! -d "$BACKUP_SRC" ]; then
  echo "Backup directory not found: $BACKUP_SRC" >&2
  exit 1
fi

mkdir -p "$TARGET_ROOT/data"

if [ -f "$BACKUP_SRC/osu_aio.db" ]; then
  # Remove stale WAL/SHM files in target before restoring clean snapshot
  rm -f "$TARGET_ROOT/data/osu_aio.db-wal" "$TARGET_ROOT/data/osu_aio.db-shm"
  python3 - "$BACKUP_SRC/osu_aio.db" "$TARGET_ROOT/data/osu_aio.db" <<'PY'
import sqlite3, sys
src = sqlite3.connect(sys.argv[1])
dst = sqlite3.connect(sys.argv[2])
with dst:
    src.backup(dst)
integrity = dst.execute("PRAGMA integrity_check;").fetchone()[0]
if integrity != "ok":
    raise SystemExit(f"SQLite integrity check failed: {integrity}")
users = dst.execute("SELECT COUNT(*) FROM users").fetchone()[0]
beatmaps = dst.execute("SELECT COUNT(*) FROM beatmaps").fetchone()[0]
scores = dst.execute("SELECT COUNT(*) FROM scores").fetchone()[0]
print(f"SQLite restore OK (integrity={integrity}, users={users}, beatmaps={beatmaps}, scores={scores})")
dst.close()
src.close()
PY
  chmod 600 "$TARGET_ROOT/data/osu_aio.db"
fi

if [ -f "$BACKUP_SRC/replays.tar.gz" ]; then
  tar -xzf "$BACKUP_SRC/replays.tar.gz" -C "$TARGET_ROOT/data"
  echo "Replays restored to $TARGET_ROOT/data/replays"
fi

if [ -f "$BACKUP_SRC/avatars.tar.gz" ]; then
  tar -xzf "$BACKUP_SRC/avatars.tar.gz" -C "$TARGET_ROOT/data"
  echo "Avatars restored to $TARGET_ROOT/data/avatars"
fi

if [ -f "$BACKUP_SRC/config.toml" ]; then
  cp "$BACKUP_SRC/config.toml" "$TARGET_ROOT/config.toml"
  chmod 600 "$TARGET_ROOT/config.toml"
  echo "Config restored to $TARGET_ROOT/config.toml (mode 600)"
fi
