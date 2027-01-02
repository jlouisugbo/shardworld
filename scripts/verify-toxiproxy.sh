#!/usr/bin/env bash
set -euo pipefail

HOST="${TOXIPROXY_HOST:-localhost}"
PORT="${TOXIPROXY_PORT:-8474}"
URL="http://${HOST}:${PORT}/proxies"

if ! command -v curl >/dev/null 2>&1; then
    echo "curl is required to verify toxiproxy (${URL})" >&2
    exit 1
fi

echo "==> toxiproxy: GET ${URL}"
curl -sf "$URL" >/dev/null
echo "    toxiproxy API OK"
