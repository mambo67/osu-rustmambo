#!/usr/bin/env bash
# Run the frontend integration suite against an isolated temporary server.
#
# The script never contacts production. It creates a temporary working
# directory, a temporary SQLite database, and a temporary config.toml, then
# starts the supplied server binary on loopback with an ephemeral port.
#
# Usage:
#   SERVER_BIN=target/release/osu-aio-server scripts/ci-integration.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SERVER_BIN="${SERVER_BIN:-$ROOT/target/debug/osu-aio-server}"

fail() {
  echo "ERROR: $*" >&2
  exit 1
}

[ -x "$SERVER_BIN" ] || fail "server binary not found or not executable: $SERVER_BIN"
SERVER_BIN="$(cd "$(dirname "$SERVER_BIN")" && pwd)/$(basename "$SERVER_BIN")"

command -v curl >/dev/null 2>&1 || fail "curl is required"
command -v python3 >/dev/null 2>&1 || fail "python3 is required"
command -v npm >/dev/null 2>&1 || fail "npm is required"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/osu-rustmambo-ci.XXXXXX")"
SERVER_PID=""
SERVER_LOG="$WORK/server.log"
INTEGRATION_LOG="$WORK/integration.log"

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
server_name = "osu!RustMambo CI"
host = "127.0.0.1"
port = $PORT
domain = "localhost"
database_url = "sqlite://data/ci.db"
data_dir = "data"
registration_enabled = true
auto_owner_first_user = true
trusted_proxies = ["127.0.0.1", "::1"]
EOF

echo "Migrating temporary CI database in $WORK"
(cd "$WORK" && RUST_LOG=warn "$SERVER_BIN" --migrate-only)

echo "Starting temporary CI server on 127.0.0.1:$PORT"
(cd "$WORK" && exec env RUST_LOG=warn "$SERVER_BIN") >"$SERVER_LOG" 2>&1 &
SERVER_PID=$!

READY=0
for _ in $(seq 1 120); do
  if curl -fsS --max-time 1 "http://127.0.0.1:$PORT/api/health" -o "$WORK/health.json" 2>/dev/null; then
    READY=1
    break
  fi
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "Server exited before becoming healthy:" >&2
    cat "$SERVER_LOG" >&2 || true
    exit 1
  fi
  sleep 0.25
done
if [ "$READY" -ne 1 ]; then
  echo "Server did not become healthy within 30 seconds:" >&2
  cat "$SERVER_LOG" >&2 || true
  exit 1
fi

echo "Server health: $(cat "$WORK/health.json")"

set +e
REQUIRE_SANDBOX=1 \
SANDBOX_API_BASE="http://127.0.0.1:$PORT" \
NO_COLOR=1 \
npm --prefix "$ROOT/frontend" run test:integration 2>&1 | tee "$INTEGRATION_LOG"
TEST_STATUS=${PIPESTATUS[0]}
set -e

summary() {
  awk -v key="$1" '$1 == "#" && $2 == key { value = $3 } END { print value }' "$INTEGRATION_LOG"
}

TESTS="$(summary tests)"
PASSED="$(summary pass)"
FAILED="$(summary fail)"
SKIPPED="$(summary skipped)"
CANCELLED="$(summary cancelled)"

for value in "$TESTS" "$PASSED" "$FAILED" "$SKIPPED" "$CANCELLED"; do
  [[ "$value" =~ ^[0-9]+$ ]] || {
    echo "Could not parse integration test summary from $INTEGRATION_LOG" >&2
    cat "$INTEGRATION_LOG" >&2 || true
    exit 1
  }
done

if [ "$TEST_STATUS" -ne 0 ] \
  || [ "${FAILED:-1}" -ne 0 ] \
  || [ "${SKIPPED:-1}" -ne 0 ] \
  || [ "${CANCELLED:-1}" -ne 0 ] \
  || [ -z "$TESTS" ] \
  || [ "$TESTS" -eq 0 ] \
  || [ "${PASSED:-0}" -ne "$TESTS" ]; then
  echo "Integration test gate failed (status=$TEST_STATUS tests=${TESTS:-?} passed=${PASSED:-?} failed=${FAILED:-?} skipped=${SKIPPED:-?} cancelled=${CANCELLED:-?})" >&2
  echo "--- server log ---" >&2
  tail -80 "$SERVER_LOG" >&2 || true
  exit 1
fi

echo "Integration tests OK: $PASSED passed, $FAILED failed, $SKIPPED skipped"
