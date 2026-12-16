#!/usr/bin/env bash
# Verify that the workspace, Cargo.lock, frontend package metadata, and an
# optional Git tag all describe the same version.
#
# Usage:
#   scripts/check-version-consistency.sh [vX.Y.Z]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TAG="${1:-}"

fail() {
  echo "ERROR: $*" >&2
  exit 1
}

command -v jq >/dev/null 2>&1 || fail "jq is required"
command -v cargo >/dev/null 2>&1 || fail "cargo is required"

METADATA="$(cargo metadata \
  --manifest-path "$ROOT/Cargo.toml" \
  --no-deps \
  --format-version 1 \
  --locked)"

VERSION="$(jq -r '.packages[] | select(.name == "osu-aio-server") | .version' <<<"$METADATA")"
[ -n "$VERSION" ] && [ "$VERSION" != "null" ] || fail "cannot read osu-aio-server version"

for package in bancho-protocol osu-aio-core osu-aio-server; do
  package_version="$(jq -r --arg name "$package" \
    '.packages[] | select(.name == $name) | .version' <<<"$METADATA")"
  [ -n "$package_version" ] && [ "$package_version" != "null" ] \
    || fail "cannot read $package version from Cargo metadata"
  [ "$package_version" = "$VERSION" ] \
    || fail "$package version $package_version differs from workspace version $VERSION"
done

CARGO_LOCK_VERSION="$(awk '
  /^\[\[package\]\]$/ { name = ""; next }
  /^name = "/ {
    value = $0
    sub(/^name = "/, "", value)
    sub(/"$/, "", value)
    name = value
    next
  }
  /^version = "/ && name == "osu-aio-server" {
    value = $0
    sub(/^version = "/, "", value)
    sub(/"$/, "", value)
    print value
    exit
  }
' "$ROOT/Cargo.lock")"
[ -n "$CARGO_LOCK_VERSION" ] || fail "cannot read osu-aio-server version from Cargo.lock"
[ "$CARGO_LOCK_VERSION" = "$VERSION" ] \
  || fail "Cargo.lock osu-aio-server version $CARGO_LOCK_VERSION differs from workspace version $VERSION"

FRONTEND_VERSION="$(jq -r '.version // empty' "$ROOT/frontend/package.json")"
[ -n "$FRONTEND_VERSION" ] || fail "cannot read frontend/package.json version"
[ "$FRONTEND_VERSION" = "$VERSION" ] \
  || fail "frontend/package.json version $FRONTEND_VERSION differs from Cargo version $VERSION"

LOCK_VERSION="$(jq -r '.version // empty' "$ROOT/frontend/package-lock.json")"
LOCK_ROOT_VERSION="$(jq -r '.packages[""].version // empty' "$ROOT/frontend/package-lock.json")"
[ "$LOCK_VERSION" = "$VERSION" ] \
  || fail "frontend/package-lock.json version $LOCK_VERSION differs from Cargo version $VERSION"
[ "$LOCK_ROOT_VERSION" = "$VERSION" ] \
  || fail "frontend/package-lock.json packages[\"\"].version $LOCK_ROOT_VERSION differs from Cargo version $VERSION"

if [ -n "$TAG" ]; then
  [ "$TAG" = "v$VERSION" ] \
    || fail "tag $TAG does not match workspace/frontend version v$VERSION"
fi

echo "Version consistency OK: $VERSION${TAG:+ (tag $TAG)}"
