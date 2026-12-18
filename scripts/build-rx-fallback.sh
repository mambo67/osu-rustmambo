#!/usr/bin/env bash
# Build a schema-compatible fallback binary from an older commit.
#
# Usage: build-rx-fallback.sh <unused-absolute-output> [--debug] [--base current|vanilla|<sha>]
#
#   current (default)  Pinned stable release v0.3.1
#                      (7cfffb65796f616287cb91b2c93e633e6a16eb4e) + every
#                      migration in the working tree. Primary rollback path.
#                      Never HEAD: after v0.4.0 ships, HEAD is the candidate.
#   vanilla            Pre-RX base 60c41ff + every migration in the working
#                      tree (0003..0007). Legacy path only.
#
# The fallback embeds the exact migration files from this repository, so
# SQLx checksums match the candidate database. Migrations are never edited,
# _sqlx_migrations is never touched, and ignore_missing is never used.
#
# LIMITATION: fallback code predates Admin Restrict enforcement, so a
# restricted account regains public chat / multiplayer / leaderboard
# visibility while the fallback runs (the restricted flag and all
# community/moderation data are preserved and enforcement returns on
# re-upgrade). Do not treat either fallback as moderation-safe.
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:?pass an unused absolute output filename}"
[[ "$out" == /* && ! -e "$out" ]] || exit 2
shift
profile=release
base=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --debug) profile=dev ;;
    --base) shift; base="${1:?--base needs current|vanilla|<sha>}" ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
case "${base:-current}" in
  current) base="7cfffb65796f616287cb91b2c93e633e6a16eb4e" ;;
  vanilla) base="60c41ff51b9b46b067003f81ae282f5b074ee3b3" ;;
esac
git cat-file -e "$base^{commit}"
# The pinned tag must still point at the pinned commit.
if [[ "$base" == "7cfffb65796f616287cb91b2c93e633e6a16eb4e" ]]; then
  tag_commit="$(git rev-list -n1 v0.3.1 2>/dev/null || true)"
  [[ "$tag_commit" == "$base" ]] || {
    echo "v0.3.1 tag does not point at pinned fallback base" >&2
    exit 1
  }
fi
echo "WARNING: fallback $base predates restrict enforcement; restricted" >&2
echo "accounts regain public features while it runs (data is preserved)." >&2

work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
git archive "$base" | tar -x -C "$work"
# Embed every migration the candidate knows, byte-for-byte.
mkdir -p "$work/crates/core/migrations"
cp crates/core/migrations/*.sql "$work/crates/core/migrations/"
cd "$work"
# sqlx::migrate! embeds SQL at compile time. A shared target may otherwise
# reuse a core build with a different migration set (same package version).
# Fingerprint the whole migration set into a distinct Cargo feature.
fingerprint="$(cat crates/core/migrations/*.sql | sha256sum | cut -c1-16)"
feature="compat-$fingerprint"
printf '\n[features]\n%s = []\n' "$feature" >> crates/core/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
OSU_GIT_COMMIT="$base-compat" cargo build --locked --offline --profile "$profile" \
  -p osu-aio-server --features "osu-aio-core/$feature"
binary="$CARGO_TARGET_DIR/${profile/dev/debug}/osu-aio-server"
# Old binaries may migrate even for --version. Never probe in caller's dir.
mkdir "$work/probe"
version=$(cd "$work/probe" && "$binary" --version)
[[ "$version" == *"($base-compat)"* ]] || exit 1
# Newer binaries do not migrate on --version; older ones may not know
# --migrate-only (they migrate on any boot). Probe in the sandbox only.
if [[ ! -f "$work/probe/data/osu_aio.db" ]]; then
  (cd "$work/probe" && timeout 30 "$binary" --migrate-only >/dev/null 2>&1) || true
fi
[[ -f "$work/probe/data/osu_aio.db" ]] || {
  echo "fallback probe did not create a database" >&2
  exit 1
}
# Verify the full migration ledger: every migration file in this repo must
# be recorded successful with its exact SHA-384 checksum.
python3 - "$work/probe/data/osu_aio.db" "$OLDPWD/crates/core/migrations" <<'CHECK'
import hashlib
from pathlib import Path
import sqlite3
import sys

db = sqlite3.connect(Path(sys.argv[1]).as_uri() + "?mode=ro", uri=True)
ledger = {
    version: checksum
    for version, checksum in db.execute(
        "SELECT version, checksum FROM _sqlx_migrations WHERE success"
    )
}
files = sorted(Path(sys.argv[2]).glob("*.sql"))
if not files:
    raise SystemExit("no migration files found")
for path in files:
    version = int(path.name.split("_", 1)[0])
    expected = hashlib.sha384(path.read_bytes()).digest()
    if ledger.get(version) != expected:
        raise SystemExit(f"fallback migration ledger mismatch for {path.name}")
extra = set(ledger) - {int(p.name.split('_', 1)[0]) for p in files}
if extra:
    raise SystemExit(f"fallback has unexpected migrations: {sorted(extra)}")
print(f"migration ledger OK ({len(files)} migrations)")
CHECK
install -m 755 "$binary" "$out"
sha256sum "$out"
echo "fallback built: $out (base $base)"
