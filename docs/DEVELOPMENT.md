# Developer setup

| Tool | Version | Needed for |
| --- | --- | --- |
| Rust | 1.95.0 or later, CI uses 1.95.0 | the main workspace |
| Rust nightly | pinned in `minecraft/rust-toolchain.toml` | `minecraft/`; rustup installs it on the first build |
| cargo-deny | any recent | checking dependencies |
| Verus | see below | checking the proofs |

```sh
./scripts/ci.sh --quick   # formatting, lints, proofs, tests of both workspaces, dependencies
./scripts/ci.sh           # also the tests of the main workspace in release mode
```

Without cargo-deny or Verus, the script says so and skips those checks. CI runs them all.

## Verus (proofs in `sw-verified`)

Normal builds and tests don't need Verus. To check the proofs, install release `0.2026.12.27.fb52791`
from <https://github.com/verus-lang/verus/releases> and the toolchain it uses:

```sh
rustup toolchain install 1.100.1 --profile minimal
VERUS=/path/to/verus ./scripts/verify.sh
```

The `vstd` version in `Cargo.toml` belongs to this release, so upgrade both together.
