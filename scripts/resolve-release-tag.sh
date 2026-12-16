#!/usr/bin/env bash
# Validate a release tag and resolve the commit it points to.
#
# Usage:
#   scripts/resolve-release-tag.sh <tag>
#
# Output (key=value, suitable for $GITHUB_OUTPUT):
#   tag=v0.1.1
#   version=0.1.1
#   sha=<40-character commit sha>
#   prerelease=false
#   tag_type=annotated|lightweight
set -euo pipefail

TAG="${1:-}"

fail() {
  echo "ERROR: $*" >&2
  exit 1
}

if [ -z "$TAG" ]; then
  fail "release tag is required"
fi

# Keep tag names restricted to the versions this project publishes. This also
# prevents a workflow_dispatch input from being interpreted as a git revision.
if [[ ! "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]]; then
  fail "invalid release tag '$TAG' (expected vX.Y.Z or vX.Y.Z-prerelease)"
fi

if ! git rev-parse --git-dir >/dev/null 2>&1; then
  fail "current directory is not a Git repository"
fi

if ! git rev-parse --verify --quiet "refs/tags/${TAG}^{commit}" >/dev/null; then
  fail "tag '$TAG' does not exist"
fi

SHA="$(git rev-parse "refs/tags/${TAG}^{commit}")"
if [[ ! "$SHA" =~ ^[0-9a-f]{40}$ ]]; then
  fail "resolved commit for '$TAG' is not a full 40-character SHA"
fi

TAG_OBJECT_TYPE="$(git cat-file -t "refs/tags/${TAG}")"
case "$TAG_OBJECT_TYPE" in
  tag)
    TAG_TYPE="annotated"
    ;;
  commit)
    TAG_TYPE="lightweight"
    ;;
  *)
    fail "tag '$TAG' points to unsupported object type '$TAG_OBJECT_TYPE'"
    ;;
esac

VERSION="${TAG#v}"
PRERELEASE="false"
if [[ "$TAG" == *-* ]]; then
  PRERELEASE="true"
fi

OUTPUT="$(printf 'tag=%s\nversion=%s\nsha=%s\nprerelease=%s\ntag_type=%s\n' \
  "$TAG" "$VERSION" "$SHA" "$PRERELEASE" "$TAG_TYPE")"

printf '%s\n' "$OUTPUT"
if [ -n "${GITHUB_OUTPUT:-}" ]; then
  printf '%s\n' "$OUTPUT" >> "$GITHUB_OUTPUT"
fi
