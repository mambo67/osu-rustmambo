#!/usr/bin/env bash
# Build the pre-RX server with the same SQLx migration ledger as RX.
set -euo pipefail
cd "$(dirname "$0")/.."
base=60c41ff51b9b46b067003f81ae282f5b074ee3b3
out="${1:?pass an unused absolute output filename}"
[[ "$out" == /* && ! -e "$out" ]] || exit 2
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
git archive "$base" | tar -x -C "$work"
cp crates/core/migrations/0003_relax_stats.sql "$work/crates/core/migrations/"
cd "$work"
# sqlx::migrate! embeds SQL at compile time. A shared target may otherwise
# reuse the original 60c41ff core, which has the same package version but no
# migration 3. Give only this temporary checkout a distinct Cargo feature.
migration=crates/core/migrations/0003_relax_stats.sql
feature="rx-compat-$(sha256sum "$migration" | cut -c1-16)"
printf '\n[features]\n%s = []\n' "$feature" >> crates/core/Cargo.toml
profile=release
if [[ "${2:-}" == --debug ]]; then profile=dev; fi
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
OSU_GIT_COMMIT="$base-rx-compat" cargo build --locked --offline --profile "$profile" \
  -p osu-aio-server --features "osu-aio-core/$feature"
binary="$CARGO_TARGET_DIR/${profile/dev/debug}/osu-aio-server"
# This old binary migrates even for --version. Never probe it in the caller's directory.
mkdir "$work/probe"
version=$(cd "$work/probe" && "$binary" --version)
[[ "$version" == *"($base-rx-compat)"* ]] || exit 1
python3 - "$work/probe/data/osu_aio.db" "$migration" <<'CHECK'
import hashlib
from pathlib import Path
import sqlite3
import sys

expected = hashlib.sha384(Path(sys.argv[2]).read_bytes()).digest()
db = sqlite3.connect(Path(sys.argv[1]).as_uri() + "?mode=ro", uri=True)
row = db.execute("SELECT checksum FROM _sqlx_migrations WHERE version=3 AND success").fetchone()
if row != (expected,):
    raise SystemExit("Fallback is missing the expected RX migration")
CHECK
install -m 755 "$binary" "$out"
