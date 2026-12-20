#!/usr/bin/env bash
# Smoke-test a release binary without touching production.
#
# Usage:
#   scripts/smoke-release.sh <binary> <version> <commit-sha>
#
# The script verifies --version, runs --migrate-only in a temporary directory,
# starts the server on an ephemeral loopback port, checks /api/health, checks
# that the embedded SPA assets are served, verifies API/SPA fallbacks, and
# exercises the public community endpoints. Everything runs offline against
# the temporary loopback server; no external network is contacted.
set -euo pipefail

BIN="${1:-}"
VERSION="${2:-}"
COMMIT="${3:-}"
FRONTEND_DIST="${FRONTEND_DIST:-}"

fail() {
  echo "ERROR: $*" >&2
  exit 1
}

[ -n "$BIN" ] && [ -n "$VERSION" ] && [ -n "$COMMIT" ] \
  || fail "usage: $0 <binary> <version> <commit-sha>"
[ -x "$BIN" ] || fail "binary not found or not executable: $BIN"
BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
[[ "$COMMIT" =~ ^[0-9a-f]{40}$ ]] || fail "commit must be a 40-character SHA"

command -v curl >/dev/null 2>&1 || fail "curl is required"
command -v jq >/dev/null 2>&1 || fail "jq is required"
command -v python3 >/dev/null 2>&1 || fail "python3 is required"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/osu-rustmambo-smoke.XXXXXX")"
SERVER_PID=""

cleanup() {
  if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
    kill -TERM "$SERVER_PID" 2>/dev/null || true
    for _ in $(seq 1 50); do
      kill -0 "$SERVER_PID" 2>/dev/null || break
      sleep 0.1
    done
    kill -KILL "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

VERSION_OUTPUT="$("$BIN" --version)"
echo "$VERSION_OUTPUT"
grep -Fq " $VERSION " <<<"$VERSION_OUTPUT" \
  || fail "binary --version does not contain version $VERSION"
grep -Fq "($COMMIT)" <<<"$VERSION_OUTPUT" \
  || fail "binary --version does not contain commit $COMMIT"

PORT="$(python3 - <<'PY'
import socket
sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
sock.bind(("127.0.0.1", 0))
print(sock.getsockname()[1])
sock.close()
PY
)"

mkdir -p "$WORK/data"
cat > "$WORK/config.toml" <<EOF
server_name = "osu!RustMambo smoke"
host = "127.0.0.1"
port = $PORT
domain = "localhost"
database_url = "sqlite://data/smoke.db"
data_dir = "data"
registration_enabled = false
auto_owner_first_user = false
trusted_proxies = ["127.0.0.1", "::1"]
EOF

echo "Running --migrate-only in $WORK"
(cd "$WORK" && "$BIN" --migrate-only)
python3 - "$WORK/data/smoke.db" <<'PY'
import sqlite3
import sys

db = sqlite3.connect(sys.argv[1])
integrity = db.execute("PRAGMA integrity_check").fetchone()[0]
if integrity != "ok":
    raise SystemExit(f"SQLite integrity check failed: {integrity}")
tables = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
required = {"users", "user_stats", "scores", "beatmaps", "user_stats_rx"}
missing = required - tables
if missing:
    raise SystemExit(f"missing tables after migration: {sorted(missing)}")
db.close()
print("Temporary SQLite migration OK")
PY

echo "Starting release smoke server on 127.0.0.1:$PORT"
(cd "$WORK" && exec env RUST_LOG=warn "$BIN") >"$WORK/server.log" 2>&1 &
SERVER_PID=$!

READY=0
for _ in $(seq 1 120); do
  if curl -fsS --max-time 1 "http://127.0.0.1:$PORT/api/health" -o "$WORK/health.json" 2>/dev/null; then
    READY=1
    break
  fi
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "Server exited before becoming healthy:" >&2
    cat "$WORK/server.log" >&2 || true
    exit 1
  fi
  sleep 0.25
done
if [ "$READY" -ne 1 ]; then
  echo "Server did not become healthy within 30 seconds:" >&2
  cat "$WORK/server.log" >&2 || true
  exit 1
fi

jq -e --arg sha "$COMMIT" '.status == "ok" and .commit == $sha' "$WORK/health.json" >/dev/null \
  || fail "health response does not report status=ok and commit=$COMMIT"

curl -fsS "http://127.0.0.1:$PORT/" -o "$WORK/index.html"
grep -Fq '<div id="root"></div>' "$WORK/index.html" \
  || fail "embedded SPA index is missing #root"

for extension in js css; do
  asset="$(grep -oE "/assets/[^\"]+\\.${extension}" "$WORK/index.html" | head -n1 || true)"
  [ -n "$asset" ] || fail "embedded SPA index has no .$extension asset"
  curl -fsS "http://127.0.0.1:$PORT$asset" -o "$WORK/app.$extension"
  [ -s "$WORK/app.$extension" ] || fail "embedded SPA asset is empty: $asset"

  if [ -n "$FRONTEND_DIST" ]; then
    expected="$FRONTEND_DIST/assets/$(basename "$asset")"
    [ -f "$expected" ] || fail "expected frontend asset not found: $expected"
    served_hash="$(sha256sum "$WORK/app.$extension" | awk '{print $1}')"
    expected_hash="$(sha256sum "$expected" | awk '{print $1}')"
    [ "$served_hash" = "$expected_hash" ] \
      || fail "embedded asset $asset does not match $expected"
  fi
done

curl -fsS "http://127.0.0.1:$PORT/api/leaderboard?mode=0&limit=5" -o "$WORK/board.json"
jq -e 'type == "array"' "$WORK/board.json" >/dev/null \
  || fail "vanilla leaderboard did not return a JSON array"
curl -fsS "http://127.0.0.1:$PORT/api/leaderboard?mode=0&limit=5&rx=1" -o "$WORK/rx-board.json"
jq -e 'type == "array"' "$WORK/rx-board.json" >/dev/null \
  || fail "RX leaderboard did not return a JSON array"
curl -fsS "http://127.0.0.1:$PORT/api/scores/recent?limit=5" -o "$WORK/recent.json"
jq -e 'type == "array"' "$WORK/recent.json" >/dev/null \
  || fail "recent scores did not return a JSON array"

# Community endpoints (offline; the temporary database starts empty).
curl -fsS "http://127.0.0.1:$PORT/api/users/search?q=a" -o "$WORK/user-search.json"
jq -e 'type == "array"' "$WORK/user-search.json" >/dev/null \
  || fail "user search did not return a JSON array"

curl -fsS "http://127.0.0.1:$PORT/api/beatmaps/search?q=a" -o "$WORK/beatmap-search.json"
jq -e '(.items | type == "array") and (.total | type == "number")' \
  "$WORK/beatmap-search.json" >/dev/null \
  || fail "beatmap search did not return {items: [...], total: <number>}"

STATUS="$(curl -sS -o "$WORK/beatmap-not-found.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/beatmaps/invalid-md5")"
[ "$STATUS" = "404" ] || fail "unknown beatmap returned HTTP $STATUS instead of 404"
jq -e '.error' "$WORK/beatmap-not-found.json" >/dev/null \
  || fail "unknown beatmap did not return a JSON error body"

STATUS="$(curl -sS -D "$WORK/avatar.headers" -o "$WORK/avatar.bin" -w '%{http_code}' "http://127.0.0.1:$PORT/a/2")"
[ "$STATUS" = "200" ] || fail "default avatar returned HTTP $STATUS instead of 200"
grep -qi '^X-Content-Type-Options: nosniff' "$WORK/avatar.headers" \
  || fail "avatar response is missing X-Content-Type-Options: nosniff"

STATUS="$(curl -sS -X POST -o "$WORK/avatar-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/users/me/avatar")"
[ "$STATUS" = "401" ] || fail "avatar upload without a token returned HTTP $STATUS instead of 401"
jq -e '.error' "$WORK/avatar-unauthorized.json" >/dev/null \
  || fail "unauthorized avatar upload did not return a JSON error body"

curl -fsS "http://127.0.0.1:$PORT/api/leaderboard?country=TH" -o "$WORK/country-board.json"
jq -e 'type == "array"' "$WORK/country-board.json" >/dev/null \
  || fail "country leaderboard did not return a JSON array"

curl -fsS "http://127.0.0.1:$PORT/api/beatmaps/search?has_scores=1" -o "$WORK/has-scores.json"
jq -e '(.items | type == "array") and (.total | type == "number")' \
  "$WORK/has-scores.json" >/dev/null \
  || fail "has_scores beatmap search did not return {items: [...], total: <number>}"

STATUS="$(curl -sS -X POST -o "$WORK/banner-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/users/me/banner")"
[ "$STATUS" = "401" ] || fail "banner upload without a token returned HTTP $STATUS instead of 401"
jq -e '.error' "$WORK/banner-unauthorized.json" >/dev/null \
  || fail "unauthorized banner upload did not return a JSON error body"

STATUS="$(curl -sS -o "$WORK/banner-not-found.bin" -w '%{http_code}' "http://127.0.0.1:$PORT/b/2")"
[ "$STATUS" = "404" ] || fail "missing banner returned HTTP $STATUS instead of 404"

STATUS="$(curl -sS -o "$WORK/score-not-found.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/scores/999999")"
[ "$STATUS" = "404" ] || fail "missing score detail returned HTTP $STATUS instead of 404"
jq -e '.error' "$WORK/score-not-found.json" >/dev/null \
  || fail "missing score detail did not return a JSON error body"

STATUS="$(curl -sS -o "$WORK/multiplayer.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/multiplayer")"
[ "$STATUS" = "200" ] || fail "multiplayer room list returned HTTP $STATUS instead of 200"
jq -e 'type == "array"' "$WORK/multiplayer.json" >/dev/null \
  || fail "multiplayer room list did not return a JSON array"

STATUS="$(curl -sS -o "$WORK/matches.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/matches")"
[ "$STATUS" = "200" ] || fail "match history list returned HTTP $STATUS instead of 200"
jq -e 'type == "array"' "$WORK/matches.json" >/dev/null \
  || fail "match history list did not return a JSON array"

STATUS="$(curl -sS -o "$WORK/match-not-found.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/matches/999999")"
[ "$STATUS" = "404" ] || fail "missing match returned HTTP $STATUS instead of 404"
jq -e '.error' "$WORK/match-not-found.json" >/dev/null \
  || fail "missing match did not return a JSON error body"

STATUS="$(curl -sS -o "$WORK/audit-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/admin/audit")"
[ "$STATUS" = "401" ] || fail "audit log without a token returned HTTP $STATUS instead of 401"
for ep in rank-requests flags; do
  STATUS="$(curl -sS -o "$WORK/$ep-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/admin/$ep")"
  [ "$STATUS" = "401" ] || fail "$ep without a token returned HTTP $STATUS instead of 401"
done
jq -e '.error' "$WORK/audit-unauthorized.json" >/dev/null \
  || fail "unauthorized audit log did not return a JSON error body"

STATUS="$(curl -sS -X PATCH -H 'Content-Type: application/json' -d '{"restricted":true}' -o "$WORK/restrict-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/admin/users/2/restrict")"
[ "$STATUS" = "401" ] || fail "restrict without a token returned HTTP $STATUS instead of 401"
jq -e '.error' "$WORK/restrict-unauthorized.json" >/dev/null \
  || fail "unauthorized restrict did not return a JSON error body"

STATUS="$(curl -sS -o "$WORK/clans.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/clans")"
[ "$STATUS" = "200" ] || fail "clan list returned HTTP $STATUS instead of 200"
jq -e 'type == "array"' "$WORK/clans.json" >/dev/null \
  || fail "clan list did not return a JSON array"

STATUS="$(curl -sS -X POST -H 'Content-Type: application/json' -d '{"name":"Smoke","tag":"SMK"}' -o "$WORK/clan-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/clans")"
[ "$STATUS" = "401" ] || fail "clan creation without a token returned HTTP $STATUS instead of 401"
jq -e '.error' "$WORK/clan-unauthorized.json" >/dev/null \
  || fail "unauthorized clan creation did not return a JSON error body"

STATUS="$(curl -sS -o "$WORK/clan-not-found.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/clans/999999")"
[ "$STATUS" = "404" ] || fail "missing clan returned HTTP $STATUS instead of 404"
jq -e '.error' "$WORK/clan-not-found.json" >/dev/null \
  || fail "missing clan did not return a JSON error body"

STATUS="$(curl -sS -o "$WORK/friends-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/users/me/friends")"
[ "$STATUS" = "401" ] || fail "friends list without a token returned HTTP $STATUS instead of 401"
jq -e '.error' "$WORK/friends-unauthorized.json" >/dev/null \
  || fail "unauthorized friends list did not return a JSON error body"

STATUS="$(curl -sS -X PATCH -H 'Content-Type: application/json' -d '{"bio":"smoke"}' -o "$WORK/profile-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/users/me/profile")"
[ "$STATUS" = "401" ] || fail "profile update without a token returned HTTP $STATUS instead of 401"
jq -e '.error' "$WORK/profile-unauthorized.json" >/dev/null \
  || fail "unauthorized profile update did not return a JSON error body"

STATUS="$(curl -sS -X POST -H 'Content-Type: application/json' -d '{"current_password":"x","new_password":"y123456"}' -o "$WORK/password-unauthorized.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/users/me/password")"
[ "$STATUS" = "401" ] || fail "password change without a token returned HTTP $STATUS instead of 401"
jq -e '.error' "$WORK/password-unauthorized.json" >/dev/null \
  || fail "unauthorized password change did not return a JSON error body"

STATUS="$(curl -sS -o "$WORK/not-found.json" -w '%{http_code}' "http://127.0.0.1:$PORT/api/not-a-real-route")"
[ "$STATUS" = "404" ] || fail "unknown API route returned HTTP $STATUS instead of 404"
jq -e '.error' "$WORK/not-found.json" >/dev/null \
  || fail "unknown API route did not return a JSON error body"

curl -fsS "http://127.0.0.1:$PORT/players/1" -o "$WORK/spa.html"
grep -Fq '<div id="root"></div>' "$WORK/spa.html" \
  || fail "SPA fallback did not return the embedded index"

echo "Release smoke test OK: version=$VERSION commit=$COMMIT"
