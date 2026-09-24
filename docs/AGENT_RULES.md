# Agent rules (shardworld)

See `docs/projects/00-INDEX.md` for the full rules. Summary:

1. Work only in your worktree branch `wt/<ticket-id>`.
2. Edit only files listed under "Owned files" in your project spec (plus additive exceptions in the index).
3. Every number is a config value; no `unsafe`; no `HashMap`/`HashSet` iteration in world crates; no wall-clock in world logic; RNG only from `sw_core::rng`.
4. Write acceptance tests first; ticket done when `cargo test` and `scripts/ci.sh --quick` print `==> CI OK`.
5. On ambiguity: simplest correct option, one line in `DECISIONS.md`, continue.
6. Commit with ticket id in the message; do not merge to `main`.
