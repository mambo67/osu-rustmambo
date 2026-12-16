#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

# Prefer a token file so the secret never appears in process arguments.
# TUNNEL_TOKEN is cloudflared's native environment fallback and is only used
# when no token file exists.
TOKEN_FILE="${CLOUDFLARED_TOKEN_FILE:-${TUNNEL_TOKEN_FILE:-$HOME/.config/cloudflared/tunnel.token}}"
CLOUDFLARED_BIN="${CLOUDFLARED_BIN:-cloudflared}"
CLOUDFLARED_ARGS=(tunnel --no-autoupdate run)
TOKEN_FROM_ENV=0
TOKEN=""

if [ -f "$TOKEN_FILE" ]; then
  if [ ! -r "$TOKEN_FILE" ]; then
    echo "Cloudflare Tunnel token file is not readable: $TOKEN_FILE" >&2
    exit 1
  fi
  CLOUDFLARED_ARGS+=(--token-file "$TOKEN_FILE")
elif [ -n "${TUNNEL_TOKEN:-${CLOUDFLARED_TOKEN:-}}" ]; then
  TOKEN="${TUNNEL_TOKEN:-$CLOUDFLARED_TOKEN}"
  TOKEN_FROM_ENV=1
else
  echo "Missing Cloudflare Tunnel token (set TUNNEL_TOKEN or create $TOKEN_FILE)" >&2
  exit 1
fi

./target/release/osu-aio-server &
SERVER_PID=$!

if [ "$TOKEN_FROM_ENV" -eq 1 ]; then
  # Export only inside this subshell so the server process never inherits the
  # token. exec keeps TUNNEL_PID pointing at cloudflared itself.
  (
    export TUNNEL_TOKEN="$TOKEN"
    exec "$CLOUDFLARED_BIN" "${CLOUDFLARED_ARGS[@]}"
  ) &
else
  "$CLOUDFLARED_BIN" "${CLOUDFLARED_ARGS[@]}" &
fi
TUNNEL_PID=$!

trap 'kill "$SERVER_PID" "$TUNNEL_PID" 2>/dev/null || true' EXIT INT TERM
wait -n "$SERVER_PID" "$TUNNEL_PID"
