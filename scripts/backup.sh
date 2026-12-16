#!/usr/bin/env bash
set -euo pipefail
umask 077

cd "$(dirname "$0")/.."

BACKUP_ROOT="${BACKUP_DIR:-backups}"
STAMP="$(date -u +%Y%m%d-%H%M%S)"
DEST="$BACKUP_ROOT/$STAMP"
mkdir -p "$BACKUP_ROOT" "$DEST"
chmod 700 "$BACKUP_ROOT" "$DEST"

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
  chmod 600 "$DEST/osu_aio.db"
fi

if [ -d "data/replays" ]; then
  tar -czf "$DEST/replays.tar.gz" -C data replays
  chmod 600 "$DEST/replays.tar.gz"
fi

if [ -d "data/avatars" ]; then
  tar -czf "$DEST/avatars.tar.gz" -C data avatars
  chmod 600 "$DEST/avatars.tar.gz"
fi

if [ -f "config.toml" ]; then
  cp config.toml "$DEST/config.toml"
  chmod 600 "$DEST/config.toml"
fi

# Retain backups for 14 days
find "$BACKUP_ROOT" -mindepth 1 -maxdepth 1 -type d -mtime +14 -exec rm -rf {} +

echo "Backup completed (mode 700/600): $DEST"
