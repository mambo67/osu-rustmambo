#!/usr/bin/env bash
# Build a schema-compatible fallback binary from an older commit.
#
# Usage: build-rx-fallback.sh <unused-absolute-output> [--debug] [--base modern|current|vanilla|<pinned-source-sha>]
#
#   modern (default)   v0.4.5 with Restrict, persistent web sessions and
#                      migration 0010. Review queues remain offline.
#   current            Pinned stable release v0.3.1
#                      (d1b0f60b5e0c0c0e92daaabef935301cd79ba0b9) + every
#                      migration in the working tree. Technical test path.
#                      Never HEAD: the fallback must keep its original identity.
#   vanilla            Pre-RX base 8e0a410 + every migration in the working
#                      tree (0003..0010). Legacy path only.
#
# The fallback embeds the exact migration files from this repository, so
# SQLx checksums match the candidate database. Migrations are never edited,
# _sqlx_migrations is never touched, and ignore_missing is never used.
#
# LIMITATION: legacy fallback code predates Admin Restrict enforcement, so a
# restricted account regains public chat / multiplayer / leaderboard
# visibility while the fallback runs (the restricted flag and all
# community/moderation data are preserved and enforcement returns on
# re-upgrade). Use modern for account restrictions and sessions.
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
    --base) shift; base="${1:?--base needs modern|current|vanilla|<pinned-source-sha>}" ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
modern=$(python3 -B scripts/recovery_identity.py v0.4.5)
stable=$(python3 -B scripts/recovery_identity.py v0.3.1)
vanilla=$(python3 -B scripts/recovery_identity.py vanilla)
case "${base:-modern}" in
  modern|v0.4.5|"$modern") base="$modern" ;;
  current|v0.3.1|"$stable") base="$stable" ;;
  vanilla|"$vanilla") base="$vanilla" ;;
  *) echo "unreviewed fallback source" >&2; exit 2 ;;
esac
base=$(git rev-parse --verify --end-of-options "$base^{commit}")
# The pinned tag must still point at the pinned commit.
if [[ "$base" == "$modern" ]]; then
  [[ "$(git rev-parse --verify 'refs/tags/v0.4.5^{commit}')" == "$modern" ]] || {
    echo "v0.4.5 tag does not point at pinned modern base" >&2
    exit 1
  }
  echo "Modern v0.4.5 fallback: 0010 review queues are preserved but unavailable." >&2
elif [[ "$base" == "$stable" ]]; then
  tag_commit="$(git rev-parse --verify 'refs/tags/v0.3.1^{commit}')"
  [[ "$tag_commit" == "$base" ]] || {
    echo "v0.3.1 tag does not point at pinned fallback base" >&2
    exit 1
  }
  echo "WARNING: v0.3.1 lacks Restrict and persistent web sessions." >&2
else
  echo "WARNING: no Restrict or session guarantees for this base." >&2
fi

# rust-embed records extraction-time file creation dates by default.
# Pin the embedded timestamps so private build directories do not change identity.
SOURCE_DATE_EPOCH=$(git show -s --format=%ct "$base")
export SOURCE_DATE_EPOCH
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
git archive "$base" | tar -x -C "$work"
# Apply only to the pinned archived tree, including when selected by tag or SHA.
patch_inputs=()
if [[ "$base" == "$modern" ]]; then
  privacy_patch="$PWD/scripts/modern-replay-privacy.patch"
  git -C "$work" apply --whitespace=error "$privacy_patch"
  patch_inputs+=("$privacy_patch")
fi
# Embed every migration the candidate knows, byte-for-byte.
mkdir -p "$work/crates/core/migrations"
cp crates/core/migrations/*.sql "$work/crates/core/migrations/"
cd "$work"
# sqlx::migrate! embeds SQL at compile time. A shared target may otherwise
# reuse a core build with a different migration set (same package version).
# Include the migration set and any backport in the Cargo feature.
fingerprint="$(cat crates/core/migrations/*.sql "${patch_inputs[@]}" | sha256sum | cut -c1-16)"
feature="compat-$fingerprint"
printf '\n[features]\n%s = []\n' "$feature" >> crates/core/Cargo.toml
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
OSU_GIT_COMMIT="$base-compat" cargo build --locked --offline --profile "$profile" \
  -p osu-aio-server --features "osu-aio-core/$feature"
binary="$CARGO_TARGET_DIR/${profile/dev/debug}/osu-aio-server"
# Old binaries may migrate even for --version. Never probe in caller's dir.
mkdir "$work/probe"
probe() (
  cd "$work/probe"
  env -i HOME="$PWD" TMPDIR="$PWD" TOKIO_WORKER_THREADS=1 timeout 30 "$binary" "$@"
)
version=$(probe --version)
[[ "$version" == *"($base-compat)"* ]] || exit 1
if [[ "$base" == "$modern" ]]; then
  [[ "$version" == "osu!RustMambo 0.4.5 ($modern-compat)" && ! -e "$work/probe/data/osu_aio.db" ]]
fi
# Newer binaries do not migrate on --version; older ones may not know
# --migrate-only (they migrate on any boot). Probe in the sandbox only.
if [[ ! -f "$work/probe/data/osu_aio.db" ]]; then
  probe --migrate-only >/dev/null
fi
[[ -f "$work/probe/data/osu_aio.db" ]] || {
  echo "fallback probe did not create a database" >&2
  exit 1
}
# Verify the full migration ledger: every migration file in this repo must
# be recorded successful with its exact SHA-384 checksum.
python3 -B - "$work/probe/data/osu_aio.db" "$OLDPWD/scripts" <<'CHECK'
from contextlib import closing
from pathlib import Path
import sqlite3
import sys

sys.path.insert(0, sys.argv[2])
from recovery_schema import CURRENT, check_ledger

with closing(sqlite3.connect(Path(sys.argv[1]).as_uri() + "?mode=ro", uri=True)) as db:
    check_ledger(db)
print(f"migration ledger OK ({CURRENT} migrations)")
CHECK
install -m 755 "$binary" "$out"
sha256sum "$out"
echo "fallback built: $out (base $base)"
