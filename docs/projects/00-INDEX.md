# shardworld — project specs index

These 14 documents split `docs/projects/DESIGN.md` (the source of truth) into implementable projects
P0–P13. Each one says what it builds and why, which files it owns, the exact types and
algorithms, the tests to write first, and the acceptance check that proves it is done.
**Read this index and the project's document fully before writing code.** When a project
document and DESIGN.md disagree, the project document wins only where it explicitly records a
decision (listed under "Decisions to record"); otherwise DESIGN.md wins — report the conflict.

| Doc | Project | Crates / areas |
| --- | --- | --- |
| P00-foundations.md | Workspace, CI, config, core types | all manifests, sw-core, bin/sw |
| P01-world-model-and-dataset.md | Blocks, sections, chunks, entities, groups, hash, generator | sw-world, sw-sim/worldgen |
| P02-rules.md | Gameplay through `IslandView` | sw-rules |
| P03-islands-and-parallel-tick.md | Active set, union-find islands, parallel tick, reference mode | sw-islands, sw-shard |
| P04-messages-and-network.md | Message catalog, emulated/TCP links, launcher | sw-proto, sw-net, sw-sim/launcher |
| P05-multi-shard-seams.md | Halo, ghosts, intents, events, handoffs | sw-shard |
| P06-barriers-and-coordinator.md | Neighbor/tree barriers, coordinator, directory, heartbeats | sw-coord, sw-shard actor |
| P07-gateway-and-bots.md | Gateway, client protocol, packets, bots | sw-gateway, sw-proto/client, sw-sim/bots |
| P08-persistence-and-checkpoints.md | Chunk/player stores, I/O thread, checkpoints, recovery | sw-store, sw-shard io, sw-coord |
| P09-determinism-and-edge-cases.md | `sw verify`, scenario DSL, E01–E35, soak | tests/, sw-sim/scenario |
| P10-hot-spots-and-performance.md | SoA, zero-alloc, two-phase, checkerboard, degradation | sw-islands, sw-rules, sw-shard |
| P11-weather.md | Noise field, lattice, weather effects | sw-weather |
| P12-benchmarks-and-reporting.md | Profiles, S01–S16, matrix, REPORT.md | profiles/, scenarios/, sw-sim |
| P13-multiprocess-hardening.md | Acked handoffs, fault campaign | sw-shard, sw-coord, sw-sim |

**P0 status:** if the repo already has P0 (sw-core config + `scripts/ci.sh` green), verify it
instead of rebuilding. The orchestrator prompt (`ORCHESTRATOR_PROMPT.md`) handles both cases.

---

## Which projects can run at the same time

"Hard block" = a project needs types or behavior another project produces. Projects in the
same stage can run in parallel on separate branches without waiting on each other; merge
them one at a time.

| Stage | Run in parallel | Waits for |
| --- | --- | --- |
| 1 | **P0** | — |
| 2 | **P1-T1→T2→T3** · **P4-T1a→T2→T3** · **P11-T1** | P0 |
| 3 | **P2** · **P4-T1b→T4** · **P8-T1 + P8-T3 → then P1-T4** | P1-T3 (P1-T4 also needs P8-T1 and P11-T1) |
| 4 | **P3** (runs alongside the tails of P4-T4 / P1-T4) | P2 |
| 5 | **P5** — alone | P3 and P4-T1b (message catalog) |
| 6 | **P6** — alone | P5 and P4-T4 (TCP links, launcher) |
| 7 | **P7** · **P8-T2→T4** | P6 |
| 8 | **P9** · **P11-T2** | P9 needs P7 + P8 (+P11-T1); P11-T2 needs P7-T2 |
| 9 | **P10** (A: T1→T2→T3, B: T4) · **P12-T1** · **P13-T2** | P9 |
| 10 | **P12-T2 + T3** | P10, P11 |
| 11 | **P13-T1** | P12, P13-T2 |

Short version:
- **Right after P0:** P1, P4 (first half) and P11-T1 together.
- **After P1's first three tickets:** P2, the rest of P4, and P8's two store tickets together
  (then the P1-T4 world generator).
- **P3 → P5 → P6 must be strictly one after another** (each rewrites the shard tick core).
- **After P6:** P7 and P8 together.
- **After P7/P8:** P9 and P11-T2 together.
- **After P9:** P10, P12-T1 and P13-T2 together; then P12-T2/T3; then P13-T1 last.
- Critical path: P0 → P1 → P2 → P3 → P5 → P6 → P8 → P9 → P10 → P12 → P13.

Soft conflicts (parallel is fine, just merge carefully): root `Cargo.toml`
`[workspace.dependencies]` (additive), `config/default.toml` (each project appends only its own
section — see ownership below), `bin/sw/src/main.rs` (each adds its own subcommands), and
sw-shard between P7 / P8-T2 / P11-T2 / P10-T4 / P13-T2 (each owns different files; the shared
touch points are `shard.rs` phase 8/9 hooks and `actor.rs` loop).

---

## Rules for every agent (also in docs/AGENT_RULES.md)

1. **Branch:** work only in your own git worktree and branch `wt/<first-ticket-id>`. Never
   commit to `main`; the orchestrator merges.
2. **Ownership:** edit only the files your project lists under "Owned files". If you need a
   change elsewhere, stop and report it. Additive exceptions: `[workspace.dependencies]`
   (add crates), `config/default.toml` (append your own section), `DECISIONS.md` (append lines),
   `bin/sw/src/main.rs` (add your subcommands).
3. **Design exactly:** every number is a config value (DESIGN section 3 + the sections each
   project defines), never a literal. No `unsafe` (only `sw-alloc-count` in P10 has a written
   exception). No `HashMap`/`HashSet` in sw-world, sw-rules, sw-islands, sw-shard — use
   `BTreeMap`/`BTreeSet`, sorted `Vec`s, or `sw_core::LookupMap`/`LookupSet` (lookup only,
   cannot be iterated). No wall-clock reads in world logic (only the tick counter). No
   allocation in the island tick hot path after warm-up (reuse `Scratch` buffers). No
   `mul_add`, no parallel float reductions. Randomness only from `sw_core::rng(seed, tick,
   StreamKind, id)`.
4. **Tests first:** write the tests from the acceptance check before the implementation. A
   ticket is done only when its acceptance check passes via `cargo test`, and
   `scripts/ci.sh --quick` prints `==> CI OK` (fmt, clippy `-D warnings`, lint probe, tests).
5. **Ambiguity:** choose the simplest correct option, append one line to `DECISIONS.md`
   (`- [ticket] decision — reason`), continue. Items marked OPEN in DESIGN section 21 are
   implemented behind a config flag with both options — never decided silently.
6. **Report when done:** tickets done, tests added (names), files changed, decisions made,
   anything blocked or needing another crate. Commit with the ticket id in the message.

Env-gated tests (must pass when the environment is available; skipped otherwise):
`SW_PROCESS_TESTS=1` (spawns real processes), `SW_TOXIPROXY=1`, `SW_NETEM=1` (root, Linux),
`SW_POSTGRES_URL=postgres://sw:sw@localhost/shardworld`. `#[ignore]` tests are long runs the
orchestrator executes manually (`cargo test --release -- --ignored`).

---

## Who defines what (use these, never redefine them)

| Crate | Key public items | Defined in |
| --- | --- | --- |
| sw-core | `ChunkPos`, `BlockPos`, `LocalBlockPos`, `ChunkRect`, `RegionPos`, `ShardId`, `EntityId`, `Tick`, `Layout`, `LayoutKind`, `MortonKey`, `rng`, `stream_seed`, `StreamKind`, `LookupMap`, `LookupSet`, `Config`, `ValidatedConfig`, `ConfigSources`, `Derived`, `CHUNK_SIZE` | P0 (`single_shard()` P3, dataset layer P1-T4) |
| sw-world | `DVec3`, `Aabb`, `BlockState` (+ registry), `ItemKind`, `ItemStack`, `Section`, `Chunk`, `ScheduledUpdate`, `UpdateKind`, `Entity` (full state), `EntityKind`, `PlayerAction`, `PlayerInputState`, `EntityKindTable`, `group_root/group_members`, `SpatialGrid`, `hash_*`, `HashDump`, `codec::{encode_chunk, decode_chunk, SectionRecord, sections_of, chunk_from_sections, encode_blocks_only}` | P1 |
| sw-rules | `IslandView`, `NearbyEntity`, `Ghost`, `OutboxEntry`, `IntentCause`, `DamageKind`, `RuleCounters`, `RulesCtx`, `RulesConfig`, `Scratch`, `tick_island`, `compute_explosion`, `combat::apply_damage`, `blocks::set_block_notify`, `WeatherHook`, `WeatherValues`, `testing::SimpleWorld` | P2 (two-phase refactor P10, weather effects P11) |
| sw-islands | `compute_active`, `UnionFind`, `build_islands`, `IslandPlan`, `Island`, `IslandCtx`, `IslandTickView`, `Halo`, `GhostStore` | P3 (SoA/two-phase/checkerboard P10) |
| sw-proto | `ActorId`, frame header/kinds, `Envelope`, `Msg` (12 kinds), `Control`, `HaloChunk`, `GhostState`, `sort_for_apply`, `ApplyKey`, `KindStats`, `client::{ClientPacket, ServerPacket, PlayerPackets}` | P4 (client set filled by P7) |
| sw-net | `Link`, `Endpoint`, `Frame`, `LinkStats`, `Emulator`, `EmulatedLink`, `DirectLink`, `TcpLink`, `Topology`, `Harness`, `Actor`, `PortPlan`, `NetConfig`, `LinkProfile`, metrics/health HTTP | P4 |
| sw-store | `ChunkStore` (versioned), RocksDB/redb/Mem/Slow stores, `PlayerStore`, `PlayerRecord` | P8 |
| sw-shard | `ShardWorld`, `WorkerPool`, `Pacer`, `TickMetrics`, `ScriptedPlayers` (P3); `Shard`, `StepInput/StepOutput`, `LocalCluster`, census (P5); `ShardActor`, barriers, drift (P6); client view (P7); I/O thread, checkpoints (P8); `DecisionLog` (P9); degradation (P10); weather wiring (P11); acked handoffs (P13) | several |
| sw-coord | `BarrierTree`, `Coordinator` (P6); checkpoint coordination (P8); fault handling (P13) | P6+ |
| sw-gateway | `ClientCodec`, `SimCodec`, gateway role, input log, in-process replay stub | P7 |
| sw-weather | `OpenSimplex2`, `fbm2`, `fbm3` (used by the P1-T4 generator), `WeatherModel`, `WeatherLattice` | P11 |
| sw-sim | `worldgen` (P1-T4, `flat` P9), `frames` (P3, P11), `launcher` (P4), `bots` (P7), `scenario` + `verify` (P9), `matrix` + `report` (P12), `faults` (P13) | several |

### Config section ownership (`config/default.toml`)
`[world] [shard] [limits] [seams] [content] [islands] [run]` → P0 ·
`[entity_kinds.*] [worldgen]` → P1 · `[rules]` → P2 · `[metrics]` → P3 · `[net] [launcher]` → P4 ·
`[seams_ext]` → P5 · `[coord] [faults]` → P6 (P5 creates `[coord] directory_lag_ticks`) ·
`[gateway] [bots]` → P7 · `[store]` → P8 · `[hotspots]` → P10 · `[weather]` → P11 ·
`[population]` (profiles) → P12. Separate files: `config/ports*.toml` (P4),
`config/datasets/*.toml` (P1-T4).
Crate-owned sections are parsed with `cfg.ext_section::<T>("name")` into a struct with
`#[serde(deny_unknown_fields)]`.

### Cross-cutting rules decided across documents (so every agent agrees)
- Entities over a neighbor's land (hysteresis zone) are stored in the nearest owned chunk
  (`storage_chunk = clamp(chunk of position, owned rect)`) — P3/P5.
- Spawned entities get ids at the end of the tick, in island-number then queue order — P2/P3.
- Explosion events carry an overlay of pre-explosion block states — P2/P5.
- `TickDone(N)` is the last message inside each tick-N envelope — P4.
- Coordinator envelopes for tick N are applied by shards at `N + directory_lag_ticks` (2) —
  P5/P6.
- Players' ids are `EntityId::new(ShardId(255), account_id)` — P7.
- Chunk store keys are versioned by tick (morton ‖ tick) — P8.
- All timing-driven choices go through the DecisionLog and are replayed — P6/P9.
