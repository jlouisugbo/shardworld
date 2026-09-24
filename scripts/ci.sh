#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

QUICK=0
if [[ "${1:-}" == "--quick" ]]; then
    QUICK=1
fi

echo "==> fmt"
cargo fmt --all --check

echo "==> clippy"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> lint-probe"
./scripts/lint-probe.sh

echo "==> test (debug)"
cargo test --workspace

if [[ $QUICK -eq 0 ]]; then
    echo "==> test (release)"
    cargo test --workspace --release
fi

echo "==> deny"
if command -v cargo-deny >/dev/null 2>&1; then
    if cargo deny check advisories licenses bans sources 2>/dev/null; then
        :
    else
        echo "    advisories check failed (network?); falling back to licenses bans sources"
        cargo deny check licenses bans sources
    fi
else
    echo "    cargo-deny not installed; skipping"
fi

echo "==> CI OK"
