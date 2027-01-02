# P9 — Determinism and edge-case suite (tests/, sw-sim scenarios, `sw verify`)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 15, 16 (all of E01–E35),
> 17 (modes/flags), 20 (P9).
> Depends on: **P5, P6, P7, P8** merged (and **P11-T1** for E31). Run as ONE agent.

## What this project is for

This project turns every correctness claim of the design into an automated, repeatable
check: a `sw verify` harness that runs the sharded world and the single-threaded reference
from the same seed and input log and compares world hashes every 20 ticks (printing the
first divergent chunk and entity), a TOML scenario DSL with one scenario per edge case
E01–E35, an entity census after every tick of every scenario, runtime invariant checks, and
a nightly soak.

Many edge cases already have Rust tests from P5–P8. Here they become **data-driven scenario
files** run by one runner, so P12 can run them at every profile and in every mode.

## Owned files
```
crates/sw-sim/src/scenario/**      DSL, runner, assertions
crates/sw-sim/src/verify.rs        sw verify
crates/sw-sim/src/worldgen/flat.rs `flat(cfg) -> impl ChunkSource` for scenario worlds (new file)
crates/sw-shard/src/decisions.rs   DecisionLog (late inputs, degradation) — generalizes P6's late log
tests/**                           sw-tests crate: scenario suite, determinism matrix, soak driver
scenarios/E01_*.toml … E35_*.toml
.github/workflows/nightly.yml, scripts/soak.sh
bin/sw/src/main.rs                 (`sw verify`, `sw scenario run`, `sw replay`)
```

---

## P9-T1 Determinism harness

### DecisionLog (sw-shard `decisions.rs`)
Everything timing-driven that affects the world is decided by the shard coordinator thread,
written to a log with its tick, and **replayed** instead of measured in reference/replay runs
(section 15):
```rust
pub enum Decision {
    InputApplied { player: EntityId, seq: u64, tag: Tick, applied: Tick },   // every input, incl. late ones
    Degradation { level: u8 },                                               // P10-T4 fills; test hook now
    ChunkNotReady { pos: ChunkPos },                                         // P8-T2 freeze decisions
}
pub struct DecisionLog { pub shard: ShardId, pub entries: Vec<(Tick, Decision)> }
```
- Record mode: the shard appends decisions; written to `runs/<id>/decisions-shard<id>.bin`
  (length-prefixed bincode).
- Replay mode (`--replay-inputs <run-dir>`): the shard ignores wall-clock-driven choices and
  applies exactly the logged decisions at their ticks: inputs from the log (via the
  in-process gateway stub, P7), degradation levels from the log, chunk-not-ready freezes from
  the log (loads are forced synchronous in replay).
- Test hook: `Shard::inject_decision(tick, Decision)` so E32 can force degradation before P10.

### `sw verify`
```
sw verify [--scenario X | --run-dir runs/<id>] [--profile small] [--ticks 2000]
          [--workers 1,2,8,32] [--barrier global,neighbor] [--every 20]
```
1. **Record** (if no run dir given): run the scenario once in the configured mode (in-process
   actors over emulated links by default; `--run=multiprocess` for `sw up` runs) with
   `--record-inputs`, producing input + decision logs and `hashes.csv`.
2. **Replay reference:** `LocalCluster::Sequential` (same shards, same seams, same messages,
   zero-latency direct links, one thread) replaying the logs.
3. **Replay matrix:** for each worker count × barrier mode: in-process actors replaying the logs.
4. Compare hash sequences every `--every` ticks. On the first mismatch, dump
   `HashDump`s of both runs at that tick (per-chunk and per-entity hashes, P1-T3) and print
   `sw inspect diff` output: `first divergence at tick T: shard S chunk (x,z) entity E…`.
   Exit 1.
5. Output: `runs/<id>/verify.json` with every compared tick and the matrix cell results.

### Tests P9-T1 (`tests/determinism.rs`)
- `every_scenario_small_matrix`: for every scenario file present in `scenarios/` that has
  `compare = "reference"` (the E-scenarios now; the S01–S16 files from P12 automatically once
  merged), at small profile, 2,000 ticks (or the scenario's `ticks` if shorter): hash-equal
  across workers {1, 2, 8, 32} × barriers {global, neighbor}. CI runs workers {1, 4} ×
  {neighbor} and the full matrix is `#[ignore]` (nightly).
- **E32** `degradation_decisions_replayed`: inject `Degradation{level: 1}` at tick 100 into one
  shard (hook) ⇒ parallel and reference hashes equal.
- **E24 replay**: a run with late inputs replays hash-equal.

**Acceptance P9-T1:** every scenario at small profile is hash-equal for 2,000 ticks across the full matrix.

---

## P9-T2 Scripted scenario framework and E01–E35

### Scenario DSL (TOML)
```toml
[scenario]
id = "E04"
name = "tnt_near_seam"
world = "flat"            # flat | tiny   (flat = generated flat world: bedrock, stone to y=59, dirt 60–62, grass 63)
ticks = 200
seed = 1
run = "cluster"           # cluster (LocalCluster, fast) | actors (in-process actors + emulated links + gateway core)
compare = "single"        # reference | single | none   — what the final state is compared against
requires = []             # e.g. ["P10"] ⇒ reported as PENDING (not failed) until that project's feature flag exists

[config]                  # any config overrides, same keys as --set
"seams.checkpoint_interval_ticks" = 1000

[[fill]]                  # inclusive boxes
from = [500, 64, 100]
to = [520, 64, 100]
state = "stone"

[[block]]
pos = [509, 64, 100]
state = "tnt"

[[entity]]
alias = "p1"
kind = "player"
pos = [505.5, 64.0, 100.5]
# optional: vel, health, vehicle = "cart1", leash_holder = "p1", owner = "p1", fuse, item = "beef:3"

[[script]]
tick = 10
actor = "p1"
do = "ignite"             # walk_to | input | attack | shoot | throw_pearl | place | break | ignite |
pos = [509, 64, 100]      # mount | dismount | leash | kill | disconnect | teleport_cmd | stall_shard | kill_shard

[[assert]]
tick = 20                 # or "end" or "every"
check = "counter"         # see table below
name = "explosion_events_sent"
op = "=="
value = 1
```
Aliases resolve to entity ids assigned at setup (players use account ids).

Assertion `check` kinds (implement each in `scenario/assert.rs`):
| check | fields | meaning |
| --- | --- | --- |
| `owner` | entity, shard | entity owned by exactly that shard |
| `single_owner` | entity | owned by exactly one shard (every tick if tick = "every") |
| `counter` | name, op, value[, shard] | seam/rule counter summed over shards (or one shard) |
| `transfers` | entity, op, value | number of handoffs of that entity |
| `position` | entity, pos, tol | |
| `health` | entity, value, tol | |
| `block` | pos, state | |
| `census` | — | census holds (always checked every tick anyway) |
| `hash_equals_compare` | — | world hash equals the compare run at the same tick |
| `blocks_equal_compare` | area, tick_offset | block states in area equal the compare run at tick − offset |
| `arrival_offset` | pos, state, offset | first tick `pos` has `state` minus first tick in compare run == offset |
| `messages` | kind, op, value | count of messages of that kind sent (sum over links) |
| `entity_count` | kind, area, op, value | |
| `item_total` | item, value | total count of an item kind across item entities and inventories |
| `spawn_within_cap` | area, cap | hostile count in area ≤ cap every tick |
| `in_bounds` | entity | position within [0, world) |
| `ids_unique` | — | no EntityId owned by two shards |
| `inputs_exact` | player | applied input seqs == sent seqs (no loss, no duplicate) |
| `seq_gaps` | op, value | application-level seq gaps |
| `tick_time` | percentile, op, ms | p95/p99 of tick time |
| `rain_continuity` | x, z_from, z_to, max_delta | weather Δ across a seam |

Runner (`sw_sim::scenario::run(path, opts) -> ScenarioReport`) builds the world (flat or tiny),
applies config overrides, places blocks/entities, runs with the chosen driver, executes
scripts at their ticks, runs the compare run when needed (single = `--mode=single`,
reference = LocalCluster Sequential), evaluates assertions, **checks the entity census and
`ids_unique` after every tick**, and writes `runs/<id>/scenario-<ID>.json`.
`sw scenario run scenarios/E04_tnt_near_seam.toml [--profile P] [--mode M]`.

### The 35 scenario files (seams in the tiny/flat world: x = 512, z = 512; corner at (512, 512))
| ID | File | Setup | Assertions |
| --- | --- | --- | --- |
| E01 | E01_seam_pacing | player paces x∈[505,519] for 2,000 ticks | transfers p1 == 0; census |
| E02 | E02_on_seam | entity at x = 512.0 exactly, stationary and then nudged ±0.01 | single_owner every; census |
| E03 | E03_corner_diagonal | player walks from (505,·,505) to (520,·,520) | transfers == 1; owner = diagonal shard; census |
| E04 | E04_tnt_near_seam | TNT 3 blocks west of x=512 in stone | blocks_equal_compare (single, offset 0 for final crater); messages ExplosionEvent == 1 |
| E05 | E05_tnt_launch | trace 1 of §18 shifted to x=512 | position/health at landing equal single; transfer tick = first tick x ≥ 520 |
| E06 | E06_overspeed | entity vel (10,0,0) toward the seam | counter velocity_clamped > 0; island_outbox_entries == 0 |
| E07 | E07_pearl_seam | trace 2 pearl part | position p1 == landing at land tick + 2; health −5 |
| E08 | E08_thrower_moves | thrower crosses into another neighbor while pearl flies | teleport applied once (counter forwarded == 1) |
| E09 | E09_thrower_dead | thrower killed before landing | counter intent_dropped == 1; no teleport |
| E10 | E10_minecart_rider | cart + rider on rail across seam | same-tick owner change for both; step ≤ V_max |
| E11 | E11_leash | player leads leashed cow across; variant with 40-member group | leash intact / counter group_split ≥ 1 |
| E12 | E12_water_seam | source 2 blocks from seam | blocks_equal_compare (single) within offset ≤ 1 |
| E13 | E13_signal_seam | source + wire line across seam | arrival_offset (vs single) == 1 |
| E14 | E14_double_break | players on both sides break the same block | block air; item_total == 1; intent_conflicts == 1 |
| E15 | E15_attack_ghost | player hits a ghost zombie | health drop once, 1 tick after attack |
| E16 | E16_path_beyond_halo | zombie target 60 blocks across the seam | zombie transfers; reaches target within 600 ticks |
| E17 | E17_spawn_seam | two players on either side of the seam, spawning on | spawn_within_cap every tick |
| E18 | E18_item_seam_pickup | item dropped on seam, player on the other side | item_total conserved every tick; ends in inventory |
| E19 | E19_checkpoint_handoff | forced transfer at checkpoint tick, then restore | census after restore == before |
| E20 | E20_crash_mid_tick | kill_shard mid-tick, restore | hash after restore == checkpoint hash |
| E21 | E21_chunk_not_loaded | slow store, teleport into unloaded area | counter chunk_not_ready > 0; no panic |
| E22 | E22_chain | players in a line across a shard (busy numbers scaled for CI) | tick_time p95 < 50 (requires P10 at busy) |
| E23 | E23_crowd | 300 players in one chunk | tick_time p95 < 50 or counter degradation_level > 0 (requires P10) |
| E24 | E24_late_input | run = actors; delay one bot's link | counter input_late > 0; inputs_exact |
| E25 | E25_input_during_handoff | run = actors; player crossing seam sends input every tick | inputs_exact |
| E26 | E26_slow_links | run = actors; shard links 15 ms | hash_equals_compare (reference); tick_time p50 ≥ 15 |
| E27 | E27_loss_reorder | run = actors; emulated 1% loss + reorder on every link | seq_gaps == 0; hash_equals_compare |
| E28 | E28_teleport_far | teleport_cmd S0 → S8 area | owner p1 == S8; census |
| E29 | E29_world_border | entity pushed toward x = 0 and x = world | in_bounds every |
| E30 | E30_corner_explosion | TNT at (512, ·, 512) | messages ExplosionEvent == 3; blocks_equal_compare single |
| E31 | E31_weather_seam | sample rain on both sides of x=512 over 2,000 ticks | rain_continuity max_delta < 0.01 |
| E32 | E32_degradation_replay | inject degradation decision | hash_equals_compare (reference) |
| E33 | E33_id_uniqueness | spawn-heavy run 5,000 ticks | ids_unique every |
| E34 | E34_fast_forward | start at tick 2^32 − 10, run 20 ticks | no panic; census |
| E35 | E35_vehicle_two_riders | cart with a player and a second player passenger crossing | both routing changes effective same tick; inputs_exact for both |

E34 needs `Shard::fast_forward(tick)` (sets the tick counter before start; test-only API).
E22/E23 are written now with `requires = ["P10"]`; the runner reports them PENDING until
P10's features exist (P10 acceptance turns them green).

**Acceptance P9-T2:** all 35 edge-case scenarios pass in CI on the tiny dataset (E22/E23 once
P10 lands; until then PENDING is allowed and listed in PROGRESS).

---

## P9-T3 Invariant checks and soak

### Debug invariants (one `InvariantConfig` switch set, all on in scenario and verify runs)
- ownership tag check on every chunk access (P3);
- island outbox empty (P3; alarm entries fail);
- seq gaps at the application layer (P4 Endpoint);
- halo equality (P5-T2 comparison);
- ghost equality (P5-T3 comparison);
- census every tick; ids unique every tick.
Each failure panics with the tick, shard and a one-line description.

### Nightly soak
`scripts/soak.sh`: builds release, runs `sw up --profile busy --scenario S07 --ticks 72000
--supervise` (1 simulated hour) with `S13`-style crashes (kill a random shard at ticks
24,000 and 48,000), `[metrics] hash_interval_ticks = 1200`, then `sw verify --run-dir` on the
recorded run (reference replay) and checks: all hashes equal, census exact, both restores
verified. `.github/workflows/nightly.yml`: cron `0 7 * * *`, runs soak.sh on the largest
available runner, uploads `runs/` as an artifact, fails on any check. (If the busy profile is
too slow for CI hardware, the workflow uses `profiles/busy.toml` with `--set` overrides that
keep the ratio of entities/players but scale counts to fit — record the scale in DECISIONS.)

### Fast-forward overflow (E34)
Covered by the E34 scenario plus a unit test in sw-shard: tick counter at `u64::MAX − 5`
advancing does not panic until the documented overflow at u64::MAX (never reached).

**Acceptance P9-T3:** nightly soak green for 7 consecutive nights (process requirement: the
workflow exists and passes; the orchestrator tracks the streak in PROGRESS.md).

---

## Decisions to record
- [P9-T1] All timing-driven choices (input application tick, degradation level, chunk-not-ready freezes) go through DecisionLog and are replayed.
- [P9-T2] Scenario seams use the tiny/flat world (32-chunk shards, seams at 512 and 1024).
- [P9-T2] E22/E23 are PENDING until P10.
- [P9-T3] Soak scale for CI hardware (fill in).

## Definition of done
`sw verify` works on any recorded run; all scenario files exist and pass (except PENDING
E22/E23); the determinism matrix passes; nightly workflow committed.
