# shardworld decisions

Record one line per ambiguity resolution: `- [ticket-id] decision — reason`.

## Toolchain (setup, 2026-09-24)

| Tool | Status |
| --- | --- |
| cargo | available — 1.98.1 (≥ 1.95 required) |
| rustc | available — 1.98.1 |
| cargo clippy | available — 0.1.98 |
| cargo fmt (rustfmt) | available — 1.9.0-stable |
| cargo-deny | available — 0.20.2 (installed during setup) |
| docker | available — 29.4.0 |
| toxiproxy | gated, not run — not on PATH |
| tc (netem) | gated, not run — not on PATH (macOS; also requires root on Linux) |
| ip (netem) | gated, not run — not on PATH (macOS) |
| cargo +nightly | available — 1.100.0-nightly (cargo-fuzz gate) |

Env-gated test flags (from `docs/projects/00-INDEX.md`): `SW_PROCESS_TESTS=1`, `SW_TOXIPROXY=1`, `SW_NETEM=1` (root, Linux), `SW_POSTGRES_URL=…` — none exercised at setup.
