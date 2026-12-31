#!/usr/bin/env bash
# Checks the proofs in sw-verified. Set VERUS if `verus` is not on PATH.
set -euo pipefail

cd "$(dirname "$0")/.."
"${VERUS:-verus}" --crate-type=lib crates/sw-verified/src/lib.rs
