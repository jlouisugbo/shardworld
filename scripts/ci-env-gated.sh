#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [[ "${SW_TOXIPROXY:-}" == "1" ]]; then
    ./scripts/verify-toxiproxy.sh
else
    echo "==> SW_TOXIPROXY not set; skipping toxiproxy checks"
fi

if [[ -n "${SW_POSTGRES_URL:-}" ]]; then
    ./scripts/verify-postgres.sh
else
    echo "==> SW_POSTGRES_URL not set; skipping postgres checks"
fi

if [[ "${SW_NETEM:-}" == "1" ]]; then
    if [[ "$(uname -s)" != "Linux" ]]; then
        echo "SW_NETEM=1 requires Linux (tc/ip netns); skipping netem on $(uname -s)" >&2
        exit 1
    fi
    if [[ "$(id -u)" -ne 0 ]]; then
        echo "SW_NETEM=1 requires root for tc/ip netem" >&2
        exit 1
    fi
    for cmd in ip tc; do
        if ! command -v "$cmd" >/dev/null 2>&1; then
            echo "SW_NETEM=1 requires ${cmd} on PATH (iproute2)" >&2
            exit 1
        fi
    done
    echo "==> SW_NETEM=1: ip/tc present (netem scripts run under P4)"
fi

if [[ "${SW_PROCESS_TESTS:-}" == "1" ]]; then
    echo "==> SW_PROCESS_TESTS=1: multi-process tests enabled"
fi

if [[ "${SW_TOXIPROXY:-}" != "1" && -z "${SW_POSTGRES_URL:-}" && "${SW_PROCESS_TESTS:-}" != "1" && "${SW_NETEM:-}" != "1" ]]; then
    echo "No env-gated flags set (SW_TOXIPROXY, SW_POSTGRES_URL, SW_PROCESS_TESTS, SW_NETEM)" >&2
    exit 1
fi

echo "==> env-gated cargo test"
cargo test --workspace "$@"

echo "==> env-gated CI OK"
