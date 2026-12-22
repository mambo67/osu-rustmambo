#!/usr/bin/env bash
set -euo pipefail
umask 077
exec python3 -EBs "$(dirname "$0")/offsite.py" verify "$@"
