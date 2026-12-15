#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

BACKUP_ROOT="${BACKUP_DIR:-backups}"
STAMP="$(date -u +%Y%m%d-%H%M%S)"
DEST="$BACKUP_ROOT/$STAMP"
mkdir -p "$DEST"

if [ -f "data/osu_aio.db" ]; then
  python3 - "$DEST/osu_aio.db" <<'PY'
import sqlite3, sys
src = sqlite3.connect("data/osu_aio.db")
dst = sqlite3.connect(sys.argv[1])
with dst:
    src.backup(dst)
dst.close()
src.close()
PY
fi

if [ -d "data/replays" ]; then
  tar -czf "$DEST/replays.tar.gz" -C data replays
fi

if [ -f "config.toml" ]; then
  cp config.toml "$DEST/config.toml"
fi

# Retain backups for 14 days
find "$BACKUP_ROOT" -mindepth 1 -maxdepth 1 -type d -mtime +14 -exec rm -rf {} +

echo "Backup completed: $DEST"
