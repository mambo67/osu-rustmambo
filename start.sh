#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")"

TOKEN_FILE="${CLOUDFLARED_TOKEN_FILE:-$HOME/.config/cloudflared/tunnel.token}"

if [ -n "${CLOUDFLARED_TOKEN:-}" ]; then
  TOKEN="$CLOUDFLARED_TOKEN"
elif [ -f "$TOKEN_FILE" ]; then
  TOKEN="$(tr -d '\r\n' < "$TOKEN_FILE")"
else
  echo "Missing Cloudflare Tunnel token (set CLOUDFLARED_TOKEN or create $TOKEN_FILE)" >&2
  exit 1
fi

./target/release/osu-aio-server &
SERVER_PID=$!

"${CLOUDFLARED_BIN:-cloudflared}" tunnel --no-autoupdate run --token "$TOKEN" &
TUNNEL_PID=$!

trap 'kill "$SERVER_PID" "$TUNNEL_PID" 2>/dev/null || true' EXIT INT TERM
wait -n "$SERVER_PID" "$TUNNEL_PID"
