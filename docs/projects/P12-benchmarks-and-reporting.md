# P12 — Benchmarks and reporting (profiles, scenarios, matrix, report)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` section 17 (profiles, reference
> hardware, bot models, world content, scenarios S01–S16, modes, metrics, success criteria),
> 14 (hot-spot metrics), 20 (P12).
> Depends on: **P9, P10, P11** merged (P12-T1 profile/scenario files can start after P7+P9).
> Can split: **agent A = P12-T1** (files + spawner tuning), then **agent B = P12-T2 + P12-T3**.

## What this project is for

Turn the system into measurements: three scale profiles, sixteen scenarios, a resumable
matrix runner that executes every combination and the `single` baseline, and a generated
`REPORT.md` that marks every success criterion pass / fail / documented, with charts, frame
strips, the P10 comparison table, and — for the push profile — the first bottleneck with evidence.

## Owned files
```
profiles/{small,busy,push,production}.toml
scenarios/S01_spread.toml … S16_packet_loss.toml
crates/sw-sim/src/{matrix.rs, report/**, metrics_io.rs}
crates/sw-sim/src/scenario/population.rs   (extends P9's DSL with population sections)
crates/sw-rules/src/spawn.rs                (P12-T1 spawner tuning only — knobs, not logic)
bin/sw/src/main.rs                          (`sw matrix`, `sw report`)
REPORT.md                                   (generated, committed from a real run)
```
Workspace deps: `plotters = { version = "0.3", default-features = false, features = ["bitmap_backend", "line_series", "histogram"] }`,
`hdrhistogram = "7"`, `csv = "1"`, `sysinfo = "0.31"` (machine description, RSS).

---

## P12-T1 Profiles and scenario files

### Profiles (`profiles/*.toml`) — layer between default.toml and the scenario
Each profile sets `[population]` targets (new ext section owned by sw-sim) plus config knobs:
```toml
# profiles/small.toml
[population]
players = 50
hostile_mobs = 3500
passive_mobs = 500
items = 5000
projectiles_peak = 200
vehicles = 50
tnt_per_min = 5.0
block_edits_per_sec = 100.0
warmup_ticks = 1200
measure_ticks = 6000
[bots]
tnt_per_min = 5.0
[metrics]
hash_interval_ticks = 1200
```
busy: 500 / 35,000 / 5,000 / 55,000 / 2,000 / 500 / 50 / 1,000, measure 6,000.
push: 2,000 / 150,000 / 25,000 / 300,000 / 10,000 / 2,000 / 200 / 5,000, measure 2,000.
production: `seams.checkpoint_interval_ticks = 6000` (the design's production value).
Builders' edit rate per bot is derived so `builders × rate ≈ block_edits_per_sec` (set
`bots.builder_edits_per_sec` accordingly in each profile).

### Scenario files (`scenarios/S*.toml`) — P9 DSL + population sections
New sections (parsed in `population.rs`):
```toml
[players]
distribution = "uniform"        # uniform | towns | line | point | walk_to_center
towns = [[768, 768, 96], ...]   # x, z, radius (blocks) for "towns"
line = { from = [100, 2300], to = [1500, 2300] }   # for "line"
point = [2304, 64, 2304]        # for "point" (crowd)
[world_content]                 # passed to the generator as WorldgenExtras (P1-T4)
towns = [...]; rails = [[x0,z0,x1,z1], ...]; pvp_zones = [[x0,z0,x1,z1], ...]
[network]
client_mix = [["bad_home", 1.0]]    # S12
shard_link = "shard_cross_region"   # S12
impair = "netem"                     # S16
[faults]
crash_every_ticks = 12000            # S13: kill a random shard
gateway_kill_at = 3000               # S15
connection_reset_every_ticks = 6000  # S16
[run_opts]
gateways = 4                         # S15
dataset = "stress"                   # S14
disk_latency_ms = 5.0                # S14
churn_per_min = 0.2                  # S11
```
Contents per section 17:
| File | Setup |
| --- | --- |
| S01_spread | uniform players |
| S02_towns | 3 towns, each inside a shard interior (e.g. centers of S0, S4, S8) |
| S03_town_on_seam | one town straddling x = 1536 at z = 768 |
| S04_corner_town | one town centered on (1536, 1536) |
| S05_crowd | all players at one point (E23) — 300 players at busy scale; `point` distribution |
| S06_chain | players in a line across a shard (E22) |
| S07_migration | uniform start, `walk_to_center` over 10 min (12,000 ticks) |
| S08_rail_network | rail loop crossing 4 seams, 50 carts with riders |
| S09_war | two armies facing across a seam, fighters 60%, heavy TNT (×4), arrows, pearls |
| S10_waterworks | builders flood a valley across a seam (water chance 0.3) |
| S11_churn | churn 20%/min |
| S12_bad_network | clients 100% bad_home, shard links 15 ms |
| S13_crash_restore | kill a random shard every 10 min |
| S14_cold_start | stress dataset, empty caches, disk latency 5 ms |
| S15_multi_gateway | 4 gateways, kill one mid-run |
| S16_packet_loss | `--impair=netem`, 1% loss + reordering on every link, connection resets every 5 min |

### Spawner tuning
Entity targets are reached through config knobs only (no new mechanics): per profile set
`content.hostile_mob_cap`, `content.passive_mob_cap`, `rules.spawn_attempts_per_player`,
`rules.spawn_area_radius_chunks`, `content.item_lifetime_ticks` and miners' drop rates so
that, in S01, counts after warm-up are near targets. Write `scripts/tune-spawner.sh` that
runs S01 per profile for warm-up + 1,200 ticks and prints counts vs targets; iterate by hand
(or a simple bisection on the cap values) and commit the values into the profile files.

**Acceptance P12-T1:** each profile reaches within 15% of its entity targets in S01 after warm-up
(test `profiles_reach_targets` — small in CI with in-process actors; busy/push `#[ignore]`).

---

## P12-T2 Matrix runner (`sw matrix`)

```
sw matrix [--profiles small,busy,push] [--scenarios S01,...|all] [--modes sharded,single]
          [--out runs/matrix-<id>] [--resume] [--jobs 1]
```
- Cells = scenarios × profiles × modes (48 × modes). Each cell runs `sw up --profile P
  --scenario S --mode M --ticks (warmup+measure) --run-dir <out>/<S>-<P>-<M>` (multi-process;
  `single` = one shard process covering the world) and then `sw down`.
- Resumable: a cell with `summary.json` present is skipped; a failed cell writes
  `error.txt` and the matrix continues.
- Machine description written once: `<out>/machine.json` (cores, RAM, disk, OS, CPU model — `sysinfo`).
- Per cell outputs (produced by the processes, P3-T5/P6/P7 metrics): `metrics.csv` (one row
  per shard per tick; columns from `TickMetrics` + seam counters + link bytes by kind),
  `summary.json`, `islands_frames/`, `weather_frames/`, logs.
- `summary.json` (computed by `metrics_io.rs` after the run from metrics.csv, measure window
  only): tick_ms p50/p95/p99/max per shard and world (world = max over shards per tick);
  per-phase means; barrier_wait_us p50/p95 per shard; island_count p50; island_size p50/p99;
  max_island_share p50/p95; pool_utilization; transfers, forced, intent_conflicts,
  forward_dropped, ghosts mean; link bytes per tick by kind; hash mismatches; census
  mismatches; island outbox entries; seq gaps; input_late rate; chunk bytes; per-bot latency;
  loads/saves per s; chunk_not_ready; checkpoint duration; store size; RSS per shard;
  allocations per tick (if counted); degradation_level max; entity counts vs targets.
- `<out>/matrix.csv` and `<out>/matrix.md`: one row per cell with the key numbers and the
  speedup vs `single` (for sharded rows with a single sibling).
- Hash verification during matrix runs: sharded runs record inputs; after each cell,
  `sw verify --run-dir` against reference (small profile cells) — results in the summary.

**Acceptance P12-T2:** full matrix completes unattended; summary table generated.

---

## P12-T3 Report (`sw report`)

`sw report <matrix-dir> [--out REPORT.md]` builds:
1. **Header:** date, git commit, machine.json.
2. **Success criteria table** (section 17), each row `PASS` / `FAIL` / `DOCUMENTED` with the
   evidence numbers:
   | Criterion | Rule |
   | --- | --- |
   | Determinism | every small-profile cell `sw verify` equal for 2,000 ticks |
   | Conservation | census mismatches == 0 in every cell |
   | Seam correctness | P9 scenario suite: all E01–E35 pass (read `runs/.../scenario-*.json` or rerun) |
   | Small profile | p99 tick < 50 ms in every scenario |
   | Busy profile | p95 < 50 ms in S01–S04, S07–S11; S05, S06, S12–S14 marked DOCUMENTED with numbers |
   | Speedup | S01 busy: single tick_ms p50 ÷ sharded tick_ms p50 ≥ 4 (on 16 cores; state core count) |
   | Recovery | S13: every restore verified, census exact |
   | Push profile | DOCUMENTED: first bottleneck with evidence |
3. **Per-scenario charts** (PNG via plotters, saved in `<matrix-dir>/charts/`, linked from the
   report): tick p50/p95/p99 by profile and mode; barrier wait per shard; max island share
   distribution; link bytes per tick by message kind.
4. **Frame strips:** for each scenario at busy profile, a horizontal montage of 6 islands
   frames and 6 weather frames (evenly spaced ticks).
5. **P10 comparison table** (grid vs brick × shared vs per-shard for S04/S07) and the OPEN
   items' measured results: two-phase threshold 0 vs 256 (S05), neighbor vs global barrier
   (S07, S12), RocksDB vs redb (P8-T1 numbers), ghost update frequency 1 vs 4 (link bytes).
6. **Push bottleneck analysis** — first bottleneck = the first rule that fires, evidence
   printed:
   - CPU: `pool_utilization > 0.9` and phase-5 time > 70% of the tick;
   - barrier: `barrier_wait_us` > 30% of the tick on most shards while one shard has ~0 wait (name it);
   - memory: RSS growth > 80% of machine RAM or swapping;
   - links: `send_us` or link bytes/tick near the profile bandwidth, or input_late rate > 5%;
   - disk: `chunk_not_ready` > 0 steadily or I/O queue growing.
Commit the generated `REPORT.md` from a real matrix run.

**Acceptance P12-T3:** report generated from a matrix run with every success criterion marked
pass, fail or documented.

---

## Decisions to record
- [P12-T1] Profile numbers after tuning (caps, attempts) and the achieved counts.
- [P12-T2] Matrix cells run multi-process via `sw up`; `single` = one shard process.
- [P12-T3] Bottleneck rules and thresholds as listed.

## Definition of done
Three acceptance checks; REPORT.md committed.
