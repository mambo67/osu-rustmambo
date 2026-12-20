#!/usr/bin/env bash
# Shared Docker runtime gate used by both CI and the release workflow.
#
# Builds the image exactly once, then proves that the *same image id* runs as
# a non-root user, serves /api/health for the expected commit, registers a
# real user, stores avatar/banner/replay data in a named volume, survives an
# in-place restart and a remove/recreate on the same volume (byte-for-byte),
# stops gracefully with exit code 0 (the server drains multiplayer history for
# up to 30s, so the stop timeout must be >= 40s) and leaves a healthy SQLite
# database with the full migration ledger.
#
# On success it prints/exports the verified image id (IMAGE_ID_OUT and
# GITHUB_OUTPUT `image_id`) so the publish step can push that exact image
# without rebuilding. On any failure nothing is emitted and every resource
# created here is removed.
#
# Required env: IMAGE_TAG VOLUME_NAME HOST_PORT EXPECTED_COMMIT EXPECTED_VERSION
# Optional env: CONTAINER_PREFIX STOP_TIMEOUT HEALTH_RETRIES HEALTH_INTERVAL
#               MIGRATIONS_DIR IMAGE_ID_OUT REMOVE_IMAGE_ON_CLEANUP
set -euo pipefail
umask 077

: "${IMAGE_TAG:?IMAGE_TAG is required}"
: "${VOLUME_NAME:?VOLUME_NAME is required}"
: "${HOST_PORT:?HOST_PORT is required}"
: "${EXPECTED_COMMIT:?EXPECTED_COMMIT is required}"
: "${EXPECTED_VERSION:?EXPECTED_VERSION is required}"

CONTAINER_PREFIX="${CONTAINER_PREFIX:-osu-docker-gate}"
STOP_TIMEOUT="${STOP_TIMEOUT:-45}"
HEALTH_RETRIES="${HEALTH_RETRIES:-30}"
HEALTH_INTERVAL="${HEALTH_INTERVAL:-2}"
MIGRATIONS_DIR="${MIGRATIONS_DIR:-crates/core/migrations}"
IMAGE_ID_OUT="${IMAGE_ID_OUT:-}"
REMOVE_IMAGE_ON_CLEANUP="${REMOVE_IMAGE_ON_CLEANUP:-0}"

CONTAINER_A="${CONTAINER_PREFIX}-a"
CONTAINER_B="${CONTAINER_PREFIX}-b"
BASE_URL="http://127.0.0.1:${HOST_PORT}"
WORK_DIR=""
IMAGE_ID=""
a_created=0
b_created=0
volume_created=0
image_built=0

fail() {
  echo "GATE FAIL: $*" >&2
  exit 1
}

[[ "$HOST_PORT" =~ ^[0-9]+$ ]] || fail "HOST_PORT must be an integer"
[[ "$EXPECTED_COMMIT" =~ ^[0-9a-f]{40}$ ]] || fail "EXPECTED_COMMIT must be a 40-character lowercase SHA"
[[ "$STOP_TIMEOUT" =~ ^[0-9]+$ ]] && (( STOP_TIMEOUT >= 40 )) ||
  fail "STOP_TIMEOUT must be an integer >= 40 (30s multiplayer persistence drain + margin)"
[[ "$HEALTH_RETRIES" =~ ^[0-9]+$ ]] && (( HEALTH_RETRIES >= 1 )) || fail "HEALTH_RETRIES must be a positive integer"
[[ "$HEALTH_INTERVAL" =~ ^[0-9]+(\.[0-9]+)?$ ]] || fail "HEALTH_INTERVAL must be a number"
[[ -d "$MIGRATIONS_DIR" ]] || fail "MIGRATIONS_DIR does not exist: $MIGRATIONS_DIR"
MIGRATIONS_ABS="$(cd "$MIGRATIONS_DIR" && pwd -P)"
SCRIPTS_ABS="$(cd "$(dirname "$0")" && pwd -P)"
[[ -f "$SCRIPTS_ABS/recovery_schema.py" ]] || fail "missing recovery_schema.py"

# Removes everything this script created. Never aborts early: every step is
# attempted and failures are reported through the return status.
cleanup_resources() {
  local rc="${1:-0}" failed=0
  if (( a_created )); then
    if docker rm -f "$CONTAINER_A" >/dev/null 2>&1; then a_created=0; else
      echo "cleanup: failed to remove container $CONTAINER_A" >&2; failed=1
    fi
  fi
  if (( b_created )); then
    if docker rm -f "$CONTAINER_B" >/dev/null 2>&1; then b_created=0; else
      echo "cleanup: failed to remove container $CONTAINER_B" >&2; failed=1
    fi
  fi
  if (( volume_created )); then
    if docker volume rm "$VOLUME_NAME" >/dev/null 2>&1; then volume_created=0; else
      echo "cleanup: failed to remove volume $VOLUME_NAME" >&2; failed=1
    fi
  fi
  if (( image_built )) && { [[ "$REMOVE_IMAGE_ON_CLEANUP" == "1" ]] || (( rc != 0 )); }; then
    if docker rmi "$IMAGE_TAG" >/dev/null 2>&1; then image_built=0; else
      echo "cleanup: failed to remove image $IMAGE_TAG" >&2; failed=1
    fi
  fi
  if [[ -n "$WORK_DIR" && -d "$WORK_DIR" ]]; then
    if rm -rf -- "$WORK_DIR"; then WORK_DIR=""; else
      echo "cleanup: failed to remove work dir" >&2; failed=1
    fi
  fi
  return "$failed"
}

on_exit() {
  local rc=$?
  trap - EXIT
  cleanup_resources "$rc" || { (( rc == 0 )) && rc=1; }
  exit "$rc"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

WORK_DIR="$(mktemp -d)"
chmod 700 "$WORK_DIR"

wait_health() {
  local label="$1" i body
  for (( i = 1; i <= HEALTH_RETRIES; i++ )); do
    if body="$(curl -fsS --connect-timeout 3 --max-time 5 "$BASE_URL/api/health" 2>/dev/null)"; then
      printf '%s' "$body" | EXPECTED_COMMIT="$EXPECTED_COMMIT" python3 -c '
import json, os, sys
d = json.load(sys.stdin)
sys.exit(0 if d.get("status") == "ok" and d.get("commit") == os.environ["EXPECTED_COMMIT"] else 3)
' || fail "health check for $label returned the wrong status or commit"
      return 0
    fi
    sleep "$HEALTH_INTERVAL"
  done
  fail "health check for $label never became ready on $BASE_URL"
}

check_user() {
  local label="$1" expect_banner="$2" body
  body="$(curl -fsS --connect-timeout 3 --max-time 10 "$BASE_URL/api/users/$UID_VAL")" ||
    fail "$label: cannot read the registered user profile"
  printf '%s' "$body" | EXPECTED_UID="$UID_VAL" EXPECT_BANNER="$expect_banner" python3 -c '
import json, os, sys
d = json.load(sys.stdin)
u = d.get("user") or {}
ok = u.get("id") == int(os.environ["EXPECTED_UID"]) and u.get("username") == "DockerQA"
if os.environ["EXPECT_BANNER"] == "1":
    ok = ok and d.get("has_banner") is True
sys.exit(0 if ok else 3)
' || fail "$label: user id/username/banner flag did not persist"
}

check_search() {
  curl -fsS --connect-timeout 3 --max-time 10 "$BASE_URL/api/users/search?q=DockerQA" |
    EXPECTED_UID="$UID_VAL" python3 -c '
import json, os, sys
rows = json.load(sys.stdin)
sys.exit(0 if any(r.get("id") == int(os.environ["EXPECTED_UID"]) and r.get("username") == "DockerQA" for r in rows) else 3)
' || fail "$1: player search lost the registered user"
}

upload() {
  local path="$1" file="$2" code
  code="$(curl -sS --connect-timeout 3 --max-time 20 -o /dev/null -w '%{http_code}' -X POST \
    -H "@$WORK_DIR/auth.hdr" -H 'Content-Type: image/png' \
    --data-binary "@$file" "$BASE_URL$path")" || fail "upload to $path failed to connect"
  [[ "$code" == "200" || "$code" == "201" ]] || fail "upload to $path returned HTTP $code"
}

download() {
  curl -fsS --connect-timeout 3 --max-time 15 -o "$2" "$BASE_URL$1" || fail "download of $1 failed"
}

file_sha() {
  sha256sum "$1" | awk '{print $1}'
}

stop_and_remove() {
  local name="$1" which="$2" state
  docker stop -t "$STOP_TIMEOUT" "$name" >/dev/null || fail "docker stop failed for $name"
  state="$(docker inspect --format '{{.State.ExitCode}} {{.State.OOMKilled}}' "$name")" ||
    fail "cannot inspect $name after stop"
  [[ "$state" == "0 false" ]] || fail "$name exited with '$state' after docker stop (expected '0 false')"
  docker rm "$name" >/dev/null || fail "docker rm failed for $name"
  if [[ "$which" == "a" ]]; then a_created=0; else b_created=0; fi
}

echo "==> Building $IMAGE_TAG (commit $EXPECTED_COMMIT)"
docker build --build-arg "OSU_GIT_COMMIT=$EXPECTED_COMMIT" -t "$IMAGE_TAG" . || fail "docker build failed"
image_built=1
IMAGE_ID="$(docker image inspect --format '{{.Id}}' "$IMAGE_TAG")" || fail "cannot read the image id"
[[ "$IMAGE_ID" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "unexpected image id format: $IMAGE_ID"
echo "==> Testing image id $IMAGE_ID"

docker volume create "$VOLUME_NAME" >/dev/null || fail "cannot create volume $VOLUME_NAME"
volume_created=1

echo "==> Container A: first boot"
docker run -d --name "$CONTAINER_A" -p "127.0.0.1:${HOST_PORT}:8080" \
  -v "${VOLUME_NAME}:/app/data" "$IMAGE_ID" >/dev/null || fail "docker run failed for $CONTAINER_A"
a_created=1
wait_health "$CONTAINER_A"

uid_out="$(docker exec "$CONTAINER_A" id -u)" || fail "cannot read the container user id"
[[ "$uid_out" =~ ^[0-9]+$ && "$uid_out" != "0" ]] || fail "container runs as root (uid $uid_out)"
version_out="$(docker exec "$CONTAINER_A" /usr/local/bin/osu-aio-server --version)" ||
  fail "cannot read the server version"
[[ "$version_out" == *"$EXPECTED_VERSION"* && "$version_out" == *"($EXPECTED_COMMIT)"* ]] ||
  fail "unexpected version output '$version_out' (want $EXPECTED_VERSION / $EXPECTED_COMMIT)"

reg_status="$(curl -sS --connect-timeout 3 --max-time 20 -o "$WORK_DIR/register.json" -w '%{http_code}' \
  -X POST "$BASE_URL/api/auth/register" -H 'Content-Type: application/json' \
  --data-binary '{"username":"DockerQA","email":"docker@example.org","password":"password123","country":"TH"}')" ||
  fail "register request failed to connect"
if [[ "$reg_status" != "200" && "$reg_status" != "201" ]]; then
  rm -f "$WORK_DIR/register.json"
  fail "register returned HTTP $reg_status"
fi
python3 - "$WORK_DIR/register.json" "$WORK_DIR/auth.hdr" "$WORK_DIR/uid" <<'PY' || {
import json, os, sys
d = json.load(open(sys.argv[1]))
token = d.get("token") or d.get("session_token")
user = d.get("user") or {}
uid = user.get("id")
if not token or not isinstance(uid, int) or user.get("username") != "DockerQA":
    sys.exit(3)
fd = os.open(sys.argv[2], os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
with os.fdopen(fd, "w") as fh:
    fh.write("Authorization: Bearer " + token + "\n")
with open(sys.argv[3], "w") as fh:
    fh.write(str(uid))
PY
  rm -f "$WORK_DIR/register.json"
  fail "register response was missing a token, user id or username"
}
rm -f "$WORK_DIR/register.json"
UID_VAL="$(cat "$WORK_DIR/uid")"

python3 - "$WORK_DIR" <<'PY' || fail "cannot create PNG fixtures"
import struct, sys, zlib
from pathlib import Path


def png(w, h, rgb):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)
    raw = b"".join(b"\x00" + bytes(rgb) * w for _ in range(h))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


root = Path(sys.argv[1])
(root / "avatar-src.png").write_bytes(png(64, 64, (200, 30, 90)))
(root / "banner-src.png").write_bytes(png(240, 64, (30, 90, 200)))
PY
upload /api/users/me/avatar "$WORK_DIR/avatar-src.png"
upload /api/users/me/banner "$WORK_DIR/banner-src.png"
download "/a/$UID_VAL" "$WORK_DIR/avatar-a.png"
download "/b/$UID_VAL" "$WORK_DIR/banner-a.png"
avatar_sha="$(file_sha "$WORK_DIR/avatar-a.png")"
banner_sha="$(file_sha "$WORK_DIR/banner-a.png")"

docker exec "$CONTAINER_A" sh -c 'mkdir -p /app/data/replays && printf "%s" "replay-fixture-v1" > /app/data/replays/1.osr' ||
  fail "cannot write the replay fixture"
expected_replay_sha="$(printf '%s' 'replay-fixture-v1' | sha256sum | awk '{print $1}')"
replay_sha="$(docker exec "$CONTAINER_A" sha256sum /app/data/replays/1.osr | awk '{print $1}')" ||
  fail "cannot hash the replay fixture"
[[ "$replay_sha" == "$expected_replay_sha" ]] || fail "replay fixture hash mismatch right after writing"
check_user "$CONTAINER_A" 1

echo "==> Container A: in-place restart"
docker restart -t "$STOP_TIMEOUT" "$CONTAINER_A" >/dev/null || fail "docker restart failed"
wait_health "$CONTAINER_A (after restart)"
check_user "$CONTAINER_A after restart" 1
stop_and_remove "$CONTAINER_A" a

echo "==> Container B: recreated on the same volume"
docker run -d --name "$CONTAINER_B" -p "127.0.0.1:${HOST_PORT}:8080" \
  -v "${VOLUME_NAME}:/app/data" "$IMAGE_ID" >/dev/null || fail "docker run failed for $CONTAINER_B"
b_created=1
wait_health "$CONTAINER_B"
check_user "$CONTAINER_B" 1
check_search "$CONTAINER_B"
download "/a/$UID_VAL" "$WORK_DIR/avatar-b.png"
download "/b/$UID_VAL" "$WORK_DIR/banner-b.png"
cmp -s "$WORK_DIR/avatar-a.png" "$WORK_DIR/avatar-b.png" || fail "avatar bytes changed across container recreation"
cmp -s "$WORK_DIR/banner-a.png" "$WORK_DIR/banner-b.png" || fail "banner bytes changed across container recreation"
[[ "$(file_sha "$WORK_DIR/avatar-b.png")" == "$avatar_sha" ]] || fail "avatar sha256 changed across container recreation"
[[ "$(file_sha "$WORK_DIR/banner-b.png")" == "$banner_sha" ]] || fail "banner sha256 changed across container recreation"
replay_sha_b="$(docker exec "$CONTAINER_B" sha256sum /app/data/replays/1.osr | awk '{print $1}')" ||
  fail "replay file is missing after container recreation"
[[ "$replay_sha_b" == "$replay_sha" ]] || fail "replay sha256 changed across container recreation"
docker exec "$CONTAINER_B" test -f /app/data/osu_aio.db || fail "database file is missing after container recreation"
stop_and_remove "$CONTAINER_B" b

echo "==> Offline SQLite verification"
SQLITE_CHECK="$(cat <<'PY'
import os, sqlite3, sys
from contextlib import closing
from pathlib import Path

sys.path.insert(0, "/verify/scripts")
from recovery_schema import CURRENT, check_ledger

with closing(sqlite3.connect("file:/app/data/osu_aio.db?mode=ro", uri=True)) as db:
    if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
        raise SystemExit("integrity_check failed")
    if db.execute("PRAGMA foreign_key_check").fetchone():
        raise SystemExit("foreign_key_check failed")
    check_ledger(db, directory=Path("/migrations"))
    uid = int(os.environ["EXPECTED_UID"])
    if db.execute("SELECT username FROM users WHERE id = ?", (uid,)).fetchone() != ("DockerQA",):
        raise SystemExit("user missing")
print(f"sqlite checks ok ({CURRENT} migrations)")
PY
)"
docker run --rm -e "EXPECTED_UID=$UID_VAL" -v "${VOLUME_NAME}:/app/data" \
  -v "${SCRIPTS_ABS}:/verify/scripts:ro" \
  -v "${MIGRATIONS_ABS}:/migrations:ro" python:3.12-slim python3 -c "$SQLITE_CHECK" ||
  fail "offline sqlite verification failed"

final_id="$(docker image inspect --format '{{.Id}}' "$IMAGE_TAG")" || fail "cannot re-read the image id"
[[ "$final_id" == "$IMAGE_ID" ]] || fail "image id changed during the gate ($IMAGE_ID -> $final_id)"

# Everything must be gone before the image id is released to the publish step.
cleanup_resources 0 || fail "cleanup failed after a passing gate"

echo "==> Runtime gate passed for $IMAGE_ID"
if [[ -n "$IMAGE_ID_OUT" ]]; then
  printf '%s\n' "$IMAGE_ID" > "$IMAGE_ID_OUT"
fi
if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
  printf 'image_id=%s\n' "$IMAGE_ID" >> "$GITHUB_OUTPUT"
fi
