# P10 — Hot spots and performance (sw-islands, sw-rules, sw-shard)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` section 14 (all four techniques,
> balancing, metrics), 15 (determinism of world rules), 16 (E22, E23, E32), 17 (S04, S05, S07,
> S10), 20 (P10), 21 (OPEN: two-phase threshold, brick layout).
> Depends on: **P9** (verify harness, scenarios, DecisionLog). Can split across two agents:
> **agent A = P10-T1 + P10-T2 + P10-T3** (sequential: they all touch the island tick),
> **agent B = P10-T4** (degradation guard + balancing comparisons) — B touches
> sw-shard/sw-rules spawn code only; coordinate the `[hotspots]` config section (B owns it).

## What this project is for

A tick can never be faster than its heaviest island, so a crowd in one place is the
design's main weakness (the `max_island_share` metric bounds the speedup at 1 ÷ share).
Four techniques, in order: (1) make one island fast (SoA hot data, spatial grid everywhere,
zero allocations), (2) **two-phase ticking** inside big islands (parallel read phase →
sorted write phase), (3) **checkerboard sub-ticking** for huge block-update-dominated islands,
(4) **graceful degradation** when a shard stays over budget. (2) and (3) change semantics
slightly, so they are *world rules* used identically by reference mode — hashes must still
match.

## Owned files
```
crates/sw-islands/src/{soa.rs, two_phase.rs, checkerboard.rs} (+ island.rs hooks)
crates/sw-rules/**                 (refactor for two-phase: pure "decide" functions)
crates/sw-shard/src/degrade.rs     (P10-T4) + pool/host changes
crates/sw-alloc-count/**           (new tiny crate, see T1)
docs/profiling.md
config/default.toml                (owns [hotspots])
bin/sw/src/main.rs                 (`sw shard --ids 0,1,2` multi-shard host, T4)
```

## Config
```toml
[hotspots]
entity_cap_per_chunk = 400
cap_merge_radius = 2.0          # item merge radius inside over-cap chunks
guard_p95_ms = 45.0
guard_window_ticks = 100
recover_p95_ms = 35.0
recover_window_ticks = 200
max_degradation = 3
checkerboard_cell_chunks = 2
```
(`islands.two_phase_threshold` and `islands.checkerboard_threshold_chunks` already exist.)

---

## P10-T1 Single-island speed

1. **Baseline first.** Before changing anything, run the S05 crowd scenario at small profile
   (`sw scenario run scenarios/S05_crowd.toml --profile small --ticks 2000`, or the E23 file
   scaled to small if S05 is not yet written by P12) and record p50/p95 tick time and
   `max_island_share` in DECISIONS.md as "P3 baseline".
2. **SoA hot cache (sw-islands `soa.rs`).** At island start build, for all entities stored
   in the island's active chunks in id order: `ids: Vec<EntityId>`, `pos: Vec<DVec3>`,
   `vel: Vec<DVec3>`, `aabb: Vec<Aabb>`, `kind: Vec<EntityKind>`, `chunk_idx: Vec<u32>`,
   plus `index_of(id)` by binary search on `ids`. `query_entities`, projectile sweeps,
   pickup, explosion candidates and spawn counting read these arrays; `put_entity` updates the
   entry. Buffers are kept in the island's `Scratch` and reused across ticks.
3. **Spatial grid everywhere:** audit sw-rules: every "entities near X" must go through
   `query_entities` (grid-backed). No loop over all entities of an island for a neighbor query.
4. **Zero allocation in the hot path.** Scratch buffers everywhere (P2 rule); no `Vec::new()`
   growth after warm-up; no `format!`; `BTreeMap` inserts only when entities spawn/move chunks.
   Enforce with a counting allocator:
   - New crate `crates/sw-alloc-count` (member of the workspace; this crate alone sets
     `[lints.rust] unsafe_code = "deny"` instead of the workspace `forbid`, with the written
     reason "GlobalAlloc requires unsafe impl; test-only allocation counting"). It exposes a
     `CountingAlloc` wrapping `std::alloc::System` with a thread-local counter, and
     `fn allocations_during(f: impl FnOnce()) -> u64`. Record the exception in DECISIONS.
   - Test (sw-islands, `#[global_allocator]` in the test binary only):
     `hot_path_zero_alloc`: a stable island (players walking, mobs pathing, water settled, no
     spawns/deaths/chunk crossings) warmed up 50 ticks; the next 100 `tick_island` calls in
     reference mode allocate 0 times.
5. **Profiling guide `docs/profiling.md`:** how to build with `debug = "line-tables-only"`,
   profile with `perf record -g` / `samply record`, generate flamegraphs (`inferno`), which
   metrics CSV columns to look at, and the S05 recipe.

**Acceptance P10-T1:** S05 crowd at small profile: tick time reduced by at least 30% versus
the P3 baseline, recorded in DECISIONS.md.

---

## P10-T2 Two-phase ticking (sw-islands `two_phase.rs`, sw-rules refactor)

Applies to an island when its entity count > `islands.two_phase_threshold` (0 = always).
This is a **world rule**: reference mode uses exactly the same logic, sequentially.

1. **Refactor sw-rules** so each entity's turn is split into a pure *decide* function and an
   *apply* step:
   `fn decide(e: &Entity, view: &dyn ReadOnlyView, rng) -> EntityIntents` where
   `ReadOnlyView` exposes block reads, `query_entities`, ghosts, config, tick — no mutation.
   `EntityIntents { new_state: Entity /* after AI + physics against frozen blocks */,
   attacks: SmallVec<(EntityId target, f64 dmg, DVec3 kb)>, spawns: SmallVec<Entity>,
   block_edits: SmallVec<(BlockPos, BlockState expected, BlockState new)>, outbox: SmallVec<OutboxEntry> }`
   (use fixed-capacity arrays or scratch-backed vecs to keep zero-alloc). The normal
   (one-phase) path calls `decide` then applies immediately — so both paths share code.
2. **READ phase:** all entities of the island (ascending id) run `decide` against the frozen
   island state (the state at the end of block updates and random ticks), in parallel with
   `rayon` (`par_iter` over the id slice, output into a pre-sized `Vec<EntityIntents>` indexed
   by position) — in reference mode, a sequential loop producing identical output.
3. **WRITE phase** (sequential, EntityId order): apply each `new_state`; then attacks in
   (attacker id) order; block edits: an edit whose `expected` no longer matches (a lower id
   already changed that block) is **rejected** (`two_phase_rejected += 1`) — lowest EntityId
   wins; spawns in order; outbox in order.
4. Semantics change (entities see last-tick state of each other) is accepted; the threshold is
   part of the world rules (section 14). OPEN item: report both `two_phase_threshold = 0`
   and `256` in P12 (run S05 with both).

Tests: `two_phase_hash_equals_reference` (threshold 0 and 256, workers 1/4/8, 1,000 ticks);
`lowest_id_wins_block_conflict`; `one_phase_unchanged` (with threshold ∞ the hash sequence
equals the pre-refactor recording — record a hash sequence before the refactor as a golden).

**Acceptance P10-T2:** hash-equal to reference; S05 busy p95 below the P10-T1 result.

---

## P10-T3 Checkerboard sub-ticking (sw-islands `checkerboard.rs`)

Applies to an island with more than `islands.checkerboard_threshold_chunks` active chunks
(world rule, both modes).
- Cells of `checkerboard_cell_chunks` × `checkerboard_cell_chunks` (2 × 2) chunks, cell
  coords `(cx.div_euclid(2), cz.div_euclid(2))`, color `(cellx mod 2) + 2 × (cellz mod 2)`
  (four colors, `rem_euclid`). Same-color cells are ≥ 2 chunks apart, and B = 1, so their
  reach footprints (cell + 1-chunk ring) never overlap.
- Steps 1 (scheduled block updates) and 2 (random ticks) of the island tick run in **4 passes**,
  colors 0,1,2,3. In pass p, every color-p cell of the island becomes a *sub-island*: move its
  chunks plus its 1-chunk ring (chunks of other colors, idle during this pass) out of the
  island `Vec` into the sub-island (same move mechanism as islands), tick steps 1+2 for the
  cell's own chunks in parallel across cells, move back — the move-back is the mini-barrier.
  Readable area of a sub-island = its chunks + halo (same rule as islands).
- Entities (step 3 onward) then run normally (one-phase or two-phase) over the whole island.
  Entities never cross cells during passes because they don't move in steps 1–2
  (FallingBlock spawns are queued as spawns).
- Reference mode: same passes, cells sequentially in (cell x, cell z) order.

Tests: `checkerboard_hash_equals_reference`; `same_color_footprints_disjoint` (property);
`waterworks_speedup` (S10-like flood over 150 chunks on busy settings: block-update phase time
with checkerboard on vs threshold ∞, 4 workers ⇒ ≥ 1.5× faster; record numbers).

**Acceptance P10-T3:** hash-equal to reference; S10 waterworks busy shows parallel speedup inside the flooded island.

---

## P10-T4 Degradation and shard-level balancing (sw-shard `degrade.rs`, spawn rules)

1. **Activation range** — already in P2 (AI every `ai_inactive_interval` ticks beyond
   `activation_range`); verify and keep.
2. **Per-chunk entity cap** (`entity_cap_per_chunk`, items included): in the cleanup pass, a
   chunk over cap merges items with radius `cap_merge_radius` instead of `item_merge_radius`;
   the spawner skips chunks at or over the cap. (sw-rules change.)
3. **Tick budget guard** (shard coordinator thread, sw-shard): keep a ring buffer of the last
   `guard_window_ticks` tick times. If p95 > `guard_p95_ms` for the whole window ⇒
   `degradation_level += 1` (max `max_degradation`), reset the window; if p95 <
   `recover_p95_ms` for `recover_window_ticks` ⇒ level −1. **Every level change is written to
   the DecisionLog** (`Decision::Degradation{level}`) and in replay mode taken from the log
   (E32). Effects, applied to the **heaviest island** of each tick (highest weight, lowest
   number on ties — a deterministic choice from world state): random ticks per section
   `>> level` (3 → 1 → 0 → 0), AI interval × 2^level. Pass these through `IslandCtx`
   (`degradation: u8` for that island). Metric `degradation_level`.
4. **Shared vs per-shard pool:** add a multi-shard process host: `sw shard --ids 0,1,2`
   runs several shard actors in one process, sharing one rayon pool (`pool = shared`) or one
   pool each (`per_shard`), pool size = `shard.workers` or physical cores ÷ shard processes.
   The launcher option `--shards-per-process K` groups shards.
5. **Brick layout variant:** already supported by `Layout` (10 shards); make sure the
   launcher, topology, tree and scenarios work with it (tests: brick 1,000-tick hash equality).
6. **Comparison table:** `scripts/compare-p10.sh` runs S04 and S07 at busy profile in 4
   variants (grid/brick × shared/per_shard, 3 shards per process) and writes
   `runs/compare-p10/table.md` (tick p50/p95/p99, barrier wait, max island share); P12's
   report includes it. OPEN (brick layout) is decided from this table and recorded.

Tests: **E23** scenario passes (p95 < 50 ms at busy or degradation engaged, replay
hash-equal); `guard_raises_and_recovers` (fake tick-time feed); `cap_merges_items`.

**Acceptance P10-T4:** E23 passes; a comparison table (grid vs brick, shared vs per-shard) for
S04 and S07 at busy profile in the report.

---

## Decisions to record
- [P10-T1] P3 baseline numbers for S05; final numbers.
- [P10-T1] sw-alloc-count is the only crate allowed `unsafe` (deny, not forbid) — GlobalAlloc needs an unsafe impl; test-only.
- [P10-T2] Two-phase: lowest EntityId wins block-edit conflicts; OPEN threshold reported at 0 and 256.
- [P10-T3] Checkerboard applies to block updates and random ticks only; entities run after, whole-island.
- [P10-T4] Degradation targets the heaviest island by weight; levels are logged decisions.
- [P10-T4] Brick layout decision from the comparison table (fill in).

## Definition of done
Four acceptance checks; every determinism test from P9 still green (`sw verify` matrix).
