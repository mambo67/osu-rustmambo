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
# git archive preserves old timestamps. Always rebuild workspace crates when using a shared cache.
find crates -name "*.rs" -exec touch {} +
profile=release
if [[ "${2:-}" == --debug ]]; then profile=dev; fi
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
OSU_GIT_COMMIT="$base-rx-compat" cargo build --locked --offline --profile "$profile" -p osu-aio-server
install -m 755 "$CARGO_TARGET_DIR/${profile/dev/debug}/osu-aio-server" "$out"
