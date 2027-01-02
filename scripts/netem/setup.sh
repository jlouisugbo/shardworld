#!/usr/bin/env bash
set -euo pipefail
# Linux root + tc required. Gated by SW_NETEM=1.
echo "netem setup: $1 shards $2 gateways profile=$3 (stub)"
