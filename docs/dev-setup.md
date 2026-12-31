# shardworld — developer setup

Standard CI matches `.github/workflows/ci.yml` and `./scripts/ci.sh`: fmt, clippy, lint probe,
debug tests, release tests, and cargo-deny. None of that requires Docker or external services.

Several acceptance checks (P4, P6, P7, P8, P13) are **env-gated**: they run only when the
corresponding environment variable is set and the backing tool is available. Until those
projects land, `./scripts/ci-env-gated.sh` mainly verifies service connectivity and runs
`cargo test` with the flags set so future tests are picked up automatically.

## Required toolchain

| Tool | Version | Notes |
| --- | --- | --- |
| Rust | 1.95.0 (see `RUST_TOOLCHAIN` in CI) | `rustup toolchain install 1.95.0` |
| cargo-deny | any recent | optional locally; CI runs it in the `deny` job |

Quick check:

```bash
./scripts/ci.sh --quick   # fmt, clippy, lint probe, debug tests
./scripts/ci.sh           # adds release tests and cargo-deny
```

## Env-gated acceptance tests

Set one or more flags before `./scripts/ci-env-gated.sh` (or export them in your shell).
Tests use `#[ignore]` or internal guards and are skipped when the flag is unset.

| Variable | Value | Requires | Projects / examples |
| --- | --- | --- | --- |
| `SW_PROCESS_TESTS` | `1` | `sw` binary, free local ports | P4 `launcher_up_down`; P6 `kill_shard_pauses_world`; P7 S15/S16; P8 S14/S13 |
| `SW_TOXIPROXY` | `1` | Toxiproxy API on `8474` (see below) | P4 `toxiproxy_profiles`, `drop_and_restore_connection_mid_run`; P13 fault campaign |
| `SW_NETEM` | `1` | **Linux**, root, `ip` + `tc` | P4 `--impair=netem`; S16 packet loss (not available on macOS) |
| `SW_POSTGRES_URL` | `postgres://sw:sw@localhost:5432/shardworld` | Postgres 16 (see below) | P8 player store (Mem vs Pg parity) |

Reference: `docs/projects/00-INDEX.md` (env-gated tests section).

## Toxiproxy (SW_TOXIPROXY)

Design default: API on port **8474**, proxy listeners **8000–8999**
(`ghcr.io/shopify/toxiproxy:2.9.0` in compose).

### Docker (recommended — matches CI)

```bash
docker run -d --name sw-toxiproxy --rm \
  -p 8474:8474 -p 8000-8099:8000-8099 \
  ghcr.io/shopify/toxiproxy:2.9.0
```

Stop: `docker stop sw-toxiproxy`.

### Native install

**macOS (Homebrew):**

```bash
brew install toxiproxy
toxiproxy-server &
```

**Linux:** download `toxiproxy-server` from
[Shopify/toxiproxy releases](https://github.com/Shopify/toxiproxy/releases) and put it on
`PATH` (launcher config key `[launcher] toxiproxy_bin`, default `toxiproxy-server`).

Verify:

```bash
export SW_TOXIPROXY=1
./scripts/verify-toxiproxy.sh
```

Optional overrides: `TOXIPROXY_HOST` (default `localhost`), `TOXIPROXY_PORT` (default `8474`).

## Postgres (SW_POSTGRES_URL)

Design default: user `sw`, password `sw`, database `shardworld`, port **5432**.

### Docker (recommended — matches CI)

```bash
docker run -d --name sw-postgres --rm \
  -e POSTGRES_USER=sw \
  -e POSTGRES_PASSWORD=sw \
  -e POSTGRES_DB=shardworld \
  -p 5432:5432 \
  postgres:16
```

Stop: `docker stop sw-postgres`.

### Native install

**macOS (Homebrew):**

```bash
brew install postgresql@16
brew services start postgresql@16
createuser -s sw 2>/dev/null || true
psql postgres -c "ALTER USER sw WITH PASSWORD 'sw';"
createdb -O sw shardworld 2>/dev/null || true
```

**Linux:** use your distro’s `postgresql-16` package and create the same user/db.

Verify:

```bash
export SW_POSTGRES_URL=postgres://sw:sw@localhost:5432/shardworld
./scripts/verify-postgres.sh
```

Parse overrides via standard libpq vars if needed: `PGHOST`, `PGPORT`, `PGUSER`.

## Linux netem (SW_NETEM) — gated

Packet-level impairment (`--impair=netem`) needs **Linux**, **root**, and the `ip` and `tc`
utilities (iproute2). It is intentionally **not** part of required CI or macOS dev setup.

When P4 lands, setup/teardown live under `scripts/netem/` (see `docs/projects/P04-messages-and-network.md`).

Typical host packages:

```bash
# Debian/Ubuntu
sudo apt-get install -y iproute2

# Fedora
sudo dnf install -y iproute
```

Run only on a dedicated test machine or VM:

```bash
sudo ./scripts/netem/setup.sh …   # added by P4
export SW_NETEM=1
./scripts/ci-env-gated.sh
sudo ./scripts/netem/teardown.sh
```

## Running env-gated tests locally

```bash
# Toxiproxy only
export SW_TOXIPROXY=1
./scripts/ci-env-gated.sh

# Postgres only
export SW_POSTGRES_URL=postgres://sw:sw@localhost:5432/shardworld
./scripts/ci-env-gated.sh

# Both (common before P8/P13 merges)
export SW_TOXIPROXY=1 SW_POSTGRES_URL=postgres://sw:sw@localhost:5432/shardworld
./scripts/ci-env-gated.sh

# Multi-process + toxiproxy (after launcher exists)
export SW_PROCESS_TESTS=1 SW_TOXIPROXY=1
./scripts/ci-env-gated.sh --release
```

Pass extra args through to `cargo test` (e.g. `--release`, `-- --ignored`).

## GitHub Actions optional jobs

Required jobs (`fmt`, `clippy`, `test`, `deny`) never use service containers.

Optional jobs **`env-gated-toxiproxy`** and **`env-gated-postgres`**:

- Trigger on **`workflow_dispatch`** (both default on) or **push** to `wt/**` branches.
- Skipped on pull requests and fork pushes (no failure when Docker/services are unavailable).
- Not required checks; a skip does not fail the workflow.

Manual run: Actions → CI → Run workflow → enable the optional jobs.

## Verus (proofs in `sw-verified`)

Normal builds and tests don't need Verus. To check the proofs, install release `0.2026.12.27.fb52791`
from <https://github.com/verus-lang/verus/releases> and the toolchain it uses:

```sh
rustup toolchain install 1.100.1 --profile minimal
VERUS=/path/to/verus ./scripts/verify.sh
```

`scripts/ci.sh` also checks the proofs when `VERUS` is set or `verus` is on `PATH`.
