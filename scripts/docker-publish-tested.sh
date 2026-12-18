#!/usr/bin/env bash
# Tag and push the exact image id that passed scripts/docker-runtime-gate.sh.
# Never builds, never logs in (the workflow logs in with docker/login-action
# only after the gate passed). Fails closed on any mismatch.
#
# Required env: IMAGE_TAG EXPECTED_IMAGE_ID OWNER TAG PRERELEASE (true|false)
set -euo pipefail

fail() {
  echo "PUBLISH FAIL: $*" >&2
  exit 1
}

: "${IMAGE_TAG:?IMAGE_TAG is required}"
: "${EXPECTED_IMAGE_ID:=}"
: "${OWNER:=}"
: "${TAG:=}"
: "${PRERELEASE:=}"

[[ "$EXPECTED_IMAGE_ID" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "EXPECTED_IMAGE_ID must be a sha256:<64 hex> image id"
[[ "$OWNER" =~ ^[A-Za-z0-9][A-Za-z0-9-]*$ ]] || fail "OWNER is missing or invalid"
[[ "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$ ]] || fail "TAG is not a release tag: $TAG"
[[ "$PRERELEASE" == "true" || "$PRERELEASE" == "false" ]] || fail "PRERELEASE must be exactly true or false"

actual_id="$(docker image inspect --format '{{.Id}}' "$IMAGE_TAG")" ||
  fail "tested image $IMAGE_TAG is missing"
[[ "$actual_id" == "$EXPECTED_IMAGE_ID" ]] ||
  fail "image id mismatch: tested $EXPECTED_IMAGE_ID but $IMAGE_TAG is now $actual_id"

OWNER_LC="$(printf '%s' "$OWNER" | tr '[:upper:]' '[:lower:]')"
REPO="ghcr.io/${OWNER_LC}/osu-rustmambo"

refs=("$REPO:$TAG")
if [[ "$PRERELEASE" == "false" ]]; then
  refs+=("$REPO:latest")
fi

for ref in "${refs[@]}"; do
  docker tag "$EXPECTED_IMAGE_ID" "$ref"
  tagged_id="$(docker image inspect --format '{{.Id}}' "$ref")" || fail "cannot inspect $ref"
  [[ "$tagged_id" == "$EXPECTED_IMAGE_ID" ]] || fail "image id mismatch after tagging $ref"
done
for ref in "${refs[@]}"; do
  docker push "$ref"
done
echo "Published ${refs[*]} from $EXPECTED_IMAGE_ID"
