#!/usr/bin/env bash
# Runs the checks of .github/workflows/ci.yml. --quick skips the release tests.
set -euo pipefail

cd "$(dirname "$0")/.."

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

echo "==> verify"
if [[ -n "${VERUS:-}" ]] || command -v verus >/dev/null 2>&1; then
    ./scripts/verify.sh
else
    echo "    verus not found; skipping proofs (see docs/DEVELOPMENT.md)"
fi

echo "==> test (debug)"
cargo test --workspace

if [[ $QUICK -eq 0 ]]; then
    echo "==> test (release)"
    cargo test --workspace --release
fi

echo "==> deny"
if command -v cargo-deny >/dev/null 2>&1; then
    cargo deny check
else
    echo "    cargo-deny not installed; skipping"
fi

# rustup reads the toolchain from the directory it is started in.
echo "==> minecraft"
(
    cd minecraft
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test
)

echo "==> CI OK"
