#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

CRATES=(sw-world sw-rules sw-islands sw-shard)

for crate in "${CRATES[@]}"; do
    set +e
    output="$(cargo clippy -p "$crate" --features lint-probe --lib -- -D warnings 2>&1)"
    status=$?
    set -e

    if [[ $status -eq 0 ]]; then
        echo "lint-probe: $crate should fail clippy but passed" >&2
        exit 1
    fi

    if ! grep -q 'disallowed method `std::collections::HashMap::iter`' <<<"$output"; then
        echo "lint-probe: $crate missing HashMap::iter ban" >&2
        echo "$output" >&2
        exit 1
    fi

    if ! grep -q 'disallowed type `std::collections::HashMap`' <<<"$output"; then
        echo "lint-probe: $crate missing HashMap type ban" >&2
        echo "$output" >&2
        exit 1
    fi

    echo "ok: $crate rejects HashMap iteration"
done
