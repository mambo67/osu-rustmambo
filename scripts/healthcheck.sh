#!/usr/bin/env bash
set -euo pipefail

HEALTH_URL="${1:-http://127.0.0.1:8080/api/health}"

if curl -fsS --max-time 5 "$HEALTH_URL" | grep -q '"status":"ok"'; then
  echo "OK: $HEALTH_URL"
else
  echo "FAIL: $HEALTH_URL unreachable or unhealthy" >&2
  exit 1
fi
