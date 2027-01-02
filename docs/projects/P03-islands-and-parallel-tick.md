# P3 — Islands and parallel tick, one shard (sw-islands, sw-shard)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 4 (threads, ownership
> rules), 6, 7, 14 (metrics), 15, 20 (P3).
> Depends on: **P0, P1-T1..T3, P2** (all of sw-rules). Run as ONE agent, tickets in order.

## What this project is for

One shard ticks its world in parallel with **no locks**: each tick it finds the chunks that
must run (active set), groups them with union-find into *islands* that cannot affect each
other, physically moves each island's chunks out of the shard's map into the island,
ticks all islands in parallel on a rayon pool (each worker gets `&mut Island`, so the
compiler proves nobody else touches it), then moves the chunks back. A *reference mode* runs
the exact same islands sequentially on one thread; both must produce the identical world hash.
In this project the whole world is one shard (`--mode=single`): no halo, no ghosts, no
network. P5 adds neighbors; the code written here must already have the slots for them.

## Owned files
```
crates/sw-islands/**
crates/sw-shard/**                 (tick pipeline core; P5+ extend it)
crates/sw-sim/src/frames.rs        (P3-T5 islands frames) + `pub mod frames;` in sw-sim lib.rs
crates/sw-core/src/config.rs       (P3 only: add ValidatedConfig::single_shard())
config/default.toml                (append [metrics] section)
```
Workspace deps to add: `rayon = "1"`, `image = { version = "0.25", default-features = false, features = ["png"] }`,
`criterion = "0.5"` (dev, benches).

## Module layout
```
sw-islands/src/lib.rs
sw-islands/src/active.rs       active set                        (P3-T1)
sw-islands/src/union_find.rs   UnionFind                         (P3-T2)
sw-islands/src/builder.rs      build_islands → IslandPlan        (P3-T2)
sw-islands/src/island.rs       Island + IslandView impl          (P3-T3)
sw-islands/src/halo.rs         Halo (read-only chunk copies; empty until P5)
sw-islands/src/ghosts.rs       GhostStore (read-only; empty until P5)
sw-islands/benches/build.rs    criterion benchmark               (P3-T2)
sw-shard/src/lib.rs
sw-shard/src/world.rs          ShardWorld: state + tick pipeline (P3-T3/T4)
sw-shard/src/pool.rs           WorkerPool (rayon or sequential)  (P3-T4)
sw-shard/src/metrics.rs        TickMetrics                       (P3-T5)
sw-shard/src/pacing.rs         Pacer                             (P3-T5)
sw-shard/src/scripted.rs       ScriptedPlayers (test/sim input source)
```

---

## P3-T1 Active set (sw-islands `active.rs`)

```rust
pub struct ActiveInput<'a> {
    pub tick: Tick,
    pub chunks: &'a BTreeMap<ChunkPos, Chunk>,  // the shard's owned, loaded chunks
    pub owned: ChunkRect,
    pub player_positions: &'a [DVec3],          // owned players AND ghost players (P5 passes ghosts)
    pub sim_distance: i32,                      // world.simulation_distance_chunks
    pub fluid_lookahead: u64,                   // = limits.water_step_ticks
}
pub struct ActiveStats { pub total: usize, pub by_player: usize, pub by_updates: usize, pub by_entities: usize }
pub fn compute_active(input: &ActiveInput, out: &mut Vec<ChunkPos>) -> ActiveStats;
```
A chunk is active if **any** of (section 6):
1. **Player range:** within Chebyshev `sim_distance` of the chunk of any position in
   `player_positions`. Only chunks inside `owned` **and** present in `chunks` qualify
   (ghost players near the seam activate this side's chunks, section 6).
2. **Scheduled updates:** the chunk has a scheduled update with `due <= tick + water_step_ticks`
   (due this tick or within the next fluid step). Use `chunk.scheduled.first()` (sorted by due).
3. **Awake entity:** it stores an entity that is still moving: kinds Arrow, Pearl, PrimedTnt,
   FallingBlock always; Item or Minecart if `!on_ground || |vel| > 1e-4`.

Output: sorted ascending, deduplicated. Implementation: for (1) iterate each player, loop the
(2d+1)² square, clip, check `chunks.contains_key`, push; for (2)/(3) iterate `chunks` in order;
then `sort_unstable` + `dedup`. Reuse `out`.

Metrics in `ActiveStats`: total, and counts per reason (a chunk counted once per reason);
`active_per_player = by_player / players` computed by the shard.

Tests (P3-T1):
- `player_range_activates_square` (17×17 chunks for d=8, clipped at owned rect edge).
- `scheduled_update_activates` (due now and due in 5 activate; due in 6 does not).
- `awake_entities_activate` (arrow yes; item resting on ground no; item falling yes).
- `ghost_player_activates_owned_side` (position outside the rect still activates owned chunks within range).
- `frozen_entities_do_not_move` (P3-T3/T4 level test; write it now against ShardWorld once it
  exists): a zombie in a far inactive chunk with velocity keeps its exact position for 100 ticks.

**Acceptance P3-T1:** unit tests for each activation reason; frozen entities outside the set do not move.

---

## P3-T2 Union-find island builder (sw-islands `union_find.rs`, `builder.rs`)

```rust
pub struct UnionFind { parent: Vec<u32>, size: Vec<u32> }
impl UnionFind {
    pub fn reset(&mut self, n: usize);            // parent[i]=i, size[i]=1 (reuse capacity)
    pub fn find(&mut self, i: u32) -> u32;        // path halving: parent[i] = parent[parent[i]]
    pub fn union(&mut self, a: u32, b: u32);      // attach smaller size under larger; tie → larger index under smaller index
}

pub struct IslandSpec {
    pub number: u32,                 // 0.. in order of first (smallest) active chunk
    pub active: Vec<ChunkPos>,       // sorted
    pub footprint: Vec<ChunkPos>,    // sorted: active expanded by B, clipped to owned ∩ loaded
    pub weight: u64,
}
pub struct IslandPlan { pub islands: Vec<IslandSpec>, pub schedule: Vec<u32> /* island numbers, heaviest first */ }

pub struct BuilderScratch { uf: UnionFind, pos_to_idx: LookupMap<ChunkPos, u32>, root_to_island: Vec<u32>, ... }

pub fn build_islands(
    active: &[ChunkPos],                          // sorted ascending (from compute_active)
    b: i32,                                       // derived.island_buffer_chunks
    owned: ChunkRect,
    loaded: &dyn Fn(ChunkPos) -> bool,            // chunk present in the shard map
    weight_of: &dyn Fn(ChunkPos) -> u64,          // per active chunk (see below)
    scratch: &mut BuilderScratch,
    out: &mut IslandPlan,
);
```
Algorithm (section 6, exactly):
1. Node id = index in the sorted `active` slice.
2. `pos_to_idx` (LookupMap, lookup only) maps position → index.
3. `uf.reset(n)`.
4. Half-window offsets: all (dx, dz) with |dx| ≤ 2B, |dz| ≤ 2B and (dx, dz) lexicographically
   greater than (0, 0) — i.e. `dx > 0 || (dx == 0 && dz > 0)`. For B=1 that is 12 offsets.
   Precompute once. For each node i and each offset: if `pos_to_idx` has `active[i] + offset`
   → `union(i, j)`.
5. Numbering: walk nodes 0..n; `r = find(i)`; if `root_to_island[r]` unset, assign the next
   island number. Push `active[i]` into that island's `active` (already sorted).
6. Footprint per island: for each active chunk, all chunks within Chebyshev B, keep those with
   `owned.contains(c) && loaded(c)`; sort + dedup. (Chunks in the footprint that are not
   active are moved into the island and writable, but not ticked.)
7. Weight = Σ over active chunks `weight_of(c)` where the shard computes
   `entities × weight_per_entity + scheduled × weight_per_scheduled_update + players × weight_per_player`.
8. `schedule` = island numbers sorted by (weight desc, number asc).
Numbering depends only on world state — never on input order or thread count.

Invariant (why footprints never overlap): two footprints overlapping means two active chunks
within 2B ⇒ they were unioned. Keep a `debug_assert!` that checks disjointness in debug builds.

Benchmark (`benches/build.rs`, criterion): random active sets of 1k, 10k, 50k chunks in a
96×96 … 288×288 area with clustered distributions; report `island_build_us`. Record results
in DECISIONS.md. Target: 10k active < 1 ms in release.

Tests (proptest, random active sets up to 2,000 chunks in a 200×200 area, B in 1..=2):
- `no_chunk_in_two_islands` (active and footprint).
- `close_active_chunks_share_island`: any two active chunks with Chebyshev ≤ 2B share an island.
- `footprints_disjoint`.
- `numbering_independent_of_input_order`: shuffle the input (then sort again as the API
  requires) and also build from the same set produced by a different insertion order ⇒ identical plan.
- `example_from_design`: active (89,18),(90,18),(93,18) ⇒ I0={(89,18),(90,18)}, I1={(93,18)}.
- `footprint_clipped_at_owned_rect`.

**Acceptance P3-T2:** no chunk in two islands; any two active chunks within 2B share an island;
different islands' footprints are disjoint; numbering identical regardless of input order.

---

## P3-T3 Ownership move and IslandView implementation

### Read-only shard context shared by all islands during phase 5
```rust
pub struct Halo { pub chunks: BTreeMap<ChunkPos, Chunk> }          // P5 fills; empty now
pub struct GhostStore { by_id: BTreeMap<EntityId, Ghost>, by_chunk: BTreeMap<ChunkPos, Vec<EntityId>> }
//   insert/update/remove keep by_chunk in sync (chunk of ghost position); query(area, out) → ascending id
pub struct IslandCtx<'a> {
    pub tick: Tick, pub seed: u64, pub shard: ShardId, pub owned_rect: ChunkRect,
    pub rules: &'a RulesCtx, pub halo: &'a Halo, pub ghosts: &'a GhostStore,
    pub entity_index: &'a LookupMap<EntityId, ChunkPos>,   // storage chunk of every owned entity
    pub actions: &'a BTreeMap<EntityId, Vec<PlayerAction>>, // this tick's player actions (sw_rules::PlayerAction)
}
```

### Island (sw-islands `island.rs`)
```rust
pub struct Island {
    pub number: u32,
    pub active: Vec<ChunkPos>,
    pub chunks: Vec<Chunk>,              // sorted by pos (footprint order); owner_tag = number
    pub weight: u64,
    pub outbox: Vec<OutboxEntry>,        // island outbox (section 8)
    pub pending_spawns: Vec<Entity>,     // ids assigned by the shard after the barrier
    pub crossings: Vec<(EntityId, ChunkPos /*from*/, ChunkPos /*to*/)>,
    pub removed: Vec<EntityId>,          // for the shard's entity_index
    pub counters: RuleCounters,
    pub scratch: Scratch,                // borrowed from the shard's pool, returned after
    taken: Option<(EntityId, ChunkPos)>,
}
pub struct IslandTickView<'i, 'a> { island: &'i mut Island, ctx: &'i IslandCtx<'a> }
impl IslandView for IslandTickView<'_, '_> { ... }
```
IslandView semantics over an island:
- **Chunk lookup** = binary search in `island.chunks` by pos. In debug builds every access
  asserts `chunk.owner_tag == island.number` (runtime ownership check, section 15).
- `is_owned(c)` = chunk in island. `is_readable(c)` = owned ∪ `halo.chunks` ∪ (nothing else —
  other islands' chunks and the rest of the shard are **not** readable).
- `block(p)`: owned chunk → get; halo chunk → get; else `None`.
- `entity(id)`: `entity_index.get(id)` → storage chunk; if owned by the island → `chunk.entities.get(id)`.
  (The index is read-only during phase 5; storage chunks don't change mid-tick because
  crossings are queued.)
- `take_entity` removes from its storage chunk (and grid), remembers (id, chunk).
  `put_entity(e)`: compute `new_storage = clamp_into(ChunkPos::containing(e.pos), owned_rect)`
  (the shard stores entities over the seam in the nearest owned chunk); insert back into the
  **old** storage chunk; if `new_storage != old` push to `crossings`.
- `remove_entity` removes from the chunk and pushes to `removed`; `counters.removed += 1`.
- `query_entities(area)`: for owned chunks whose rect overlaps the area (xz), use each chunk's
  grid query + exact AABB filter; plus `ghosts.query(area)`; merge, sort by id, dedup.
- `spawn(e)` → `pending_spawns.push(e)`; `counters.spawned += 1`.
- `push_outbox` → `outbox.push`.
- `tickable_entities` = entities stored in **active** chunks (not footprint-only chunks), ascending id.
- `player_actions(id)` = `ctx.actions.get(id)` or empty; `weather()` = `&sw_rules::NoWeather` until P11-T2 adds `IslandCtx.weather`.

`island.finish_tick()` (end of phase 5, still inside the worker): apply `crossings` in queue
order when the target chunk is in the island (remove from old, insert in new chunk); a target
outside the island stays queued for the shard and counts `island_outbox_entries` (alarm).

### Moving chunks (sw-shard `world.rs`)
Phase 4: for each island in **number** order, for each footprint pos: `chunks.remove(&pos)`
from the shard's `BTreeMap<ChunkPos, Chunk>`, set `owner_tag = number`, push into
`island.chunks`. Phase 7: move every chunk back (`insert`), `owner_tag = u32::MAX`.
Block storage is heap-allocated, so a move copies a few pointers. No `unsafe`, no locks, no
atomics on world data.

**Acceptance P3-T3:** a run with ownership assertions on (debug build) completes 10,000 ticks
with zero violations and zero island outbox entries. Test `ownership_10k_ticks`: 8 scripted
players in 2 groups walking around a 32×32-chunk flat world with mobs, items, TNT and water.
Two versions: `ownership_2k_ticks` (runs in CI, debug build, 2,000 ticks) and
`ownership_10k_ticks` (`#[ignore]`, run manually with `cargo test -- --ignored` in a debug
build so the ownership asserts are active). Both assert zero violations and
`island_outbox_entries == 0`.

---

## P3-T4 Parallel tick and reference mode

### ShardWorld (sw-shard `world.rs`)
```rust
pub struct ShardWorld {
    pub id: ShardId,
    pub rect: ChunkRect,                         // owned area (whole world in single mode)
    pub chunks: BTreeMap<ChunkPos, Chunk>,
    pub halo: Halo,
    pub ghosts: GhostStore,
    pub entity_index: LookupMap<EntityId, ChunkPos>,
    pub next_entity_counter: u64,
    pub tick: Tick,                              // last completed tick
    pub ctx: Arc<RulesCtx>,
    pub pool: WorkerPool,
    pub metrics: TickMetrics,
    islands: Vec<Island>, plan: IslandPlan, builder: BuilderScratch, scratch_pool: Vec<Scratch>,
    active: Vec<ChunkPos>,
}
pub struct TickInbox { pub inputs: Vec<PlayerInputMsg> /* P5 adds neighbor messages */ }
pub struct PlayerInputMsg { pub player: EntityId, pub seq: u64, pub input: PlayerInputState,
                           pub actions: Vec<sw_rules::PlayerAction> }
pub struct TickOutput { pub hash: Option<u128>, pub counters: RuleCounters /* P5 adds messages */ }

impl ShardWorld {
    pub fn new(id: ShardId, cfg: &ValidatedConfig, ctx: Arc<RulesCtx>, pool: WorkerPool) -> Self;
    pub fn insert_chunk(&mut self, c: Chunk);
    pub fn add_entity(&mut self, e: Entity) -> EntityId;   // assigns id if e.id is a placeholder
    pub fn tick(&mut self, inbox: TickInbox) -> TickOutput; // runs tick self.tick+1
    pub fn world_hash(&self) -> u128;                      // sw_world::hash::hash_shard over owned chunks
}
```
`tick()` phases for one shard (P5 inserts the neighbor phases at the marked points):
1. `N = self.tick.next()`.
2. **Apply inbox** (phase 2): player inputs in (player id, seq) order: set `entity.input`,
   `last_input_seq`; actions go into the shard's per-tick
   `pending_actions: BTreeMap<EntityId, Vec<PlayerAction>>` (cleared each tick) that islands
   read through `IslandCtx.actions` / `IslandView::player_actions`. Rules apply them (P2-T2).
3. **Build islands** (phase 3): `compute_active` (players = owned players + ghost players),
   `build_islands`.
4. **Move chunks in** (phase 4).
5. **Parallel tick** (phase 5): `pool.run(&mut islands, schedule, |island| { view = IslandTickView{..};
   sw_rules::tick_island(&mut view); island.finish_tick(); })`.
6. **Local barrier** (phase 6) = return of `pool.run` (rayon scope end).
7. **Move back + apply island outboxes** (phase 7): islands in **number** order: move chunks
   back; apply leftover crossings; then assign ids to `pending_spawns`
   (`EntityId::new(self.id, next_entity_counter++)`) and insert them into their storage chunk;
   update `entity_index` (crossings, removals, spawns); then apply `outbox` entries in entry
   order: in single mode every entry targets this shard: count `island_outbox_entries += 1`
   for every entry that is not a cross-shard kind, and apply it locally (BlockIntent with
   expected-state check, Damage to owned entity, Teleport local). In **debug builds**, any
   island outbox entry that is not cross-shard fails the run (`debug_assert!`), per section 15.
8. **Classify** (phase 8): P5. **Send** (phase 9): P5. **Barrier** (phase 10): P6.
9. `self.tick = N`; hash every `hash_interval_ticks` (see [metrics]) into `TickOutput.hash`.

### WorkerPool (sw-shard `pool.rs`)
```rust
pub enum WorkerPool { Parallel(rayon::ThreadPool), Reference }
impl WorkerPool {
    pub fn new(workers: usize, reference: bool) -> Self;   // reference ⇒ Reference variant
    pub fn run(&self, islands: &mut [Island], schedule: &[u32], f: impl Fn(&mut Island) + Sync + Send);
}
```
- Parallel: build `Vec<&mut Island>` ordered by `schedule` (heaviest first) and
  `pool.install(|| v.into_par_iter().for_each(|i| f(i)))`.
- Reference: `for island in islands (number order) { f(island) }` on the calling thread.
- Outboxes are applied in island-number order in both modes, so results are identical.
`pool = shared | per_shard` (config) matters only when several shards live in one process
(P5/P10): `shared` = one `Arc<ThreadPool>` for all, `per_shard` = one each.

### Single mode
Add to sw-core: `impl ValidatedConfig { pub fn single_shard(&self) -> ValidatedConfig }`
returning a revalidated copy with `grid_w = grid_h = 1`, `size_chunks = world_size_chunks`
(288 is a multiple of 32, so it validates). `--mode=single` and all P3 tests use it.

### ScriptedPlayers (sw-shard `scripted.rs`)
Deterministic input generator for tests and the sim until bots exist (P7):
`ScriptedPlayers::new(seed, players: Vec<(EntityId, Script)>)`, `inputs_for(tick) -> Vec<PlayerInputMsg>`.
`Script::WalkTo(Vec<DVec3>)` (walk waypoint to waypoint, sprint when > 20 blocks away),
`Script::Wander{home, radius}` (seeded), `Script::Idle`, `Script::Custom(Vec<(u64 tick, PlayerAction)>)`.

### Tests P3-T4
- `parallel_equals_reference_2000_ticks`: same world (32×32 chunks, 16 scripted players in 4
  groups that approach each other, mobs spawning, TNT, water) run in Parallel(4) and Reference:
  world hashes equal every 20 ticks for 2,000 ticks.
- `identical_across_worker_counts`: workers 1, 2, 8, 32 ⇒ identical hash sequence (500 ticks in
  CI; 2,000 `#[ignore]`).
- `outbox_applied_in_island_order`.

**Acceptance P3-T4:** parallel and reference hashes equal every 20 ticks for 2,000 ticks with
scripted players; identical across worker counts.

---

## P3-T5 Tick pacing and phase metrics

### Config (append)
```toml
[metrics]
hash_interval_ticks = 20          # tests; benchmarks override to 1200
frame_interval_ticks = 200
frames = true
```

### Pacer (sw-shard `pacing.rs`) — wall clock allowed here only
```rust
pub struct Pacer { budget: Duration, next_deadline: Instant }
impl Pacer {
    pub fn new(budget_us: u64) -> Self;
    /// Call after each tick. Sleeps until the next 50 ms boundary if early; if the tick overran,
    /// returns immediately and re-bases (next = now + budget): never runs catch-up ticks.
    pub fn wait(&mut self) -> PaceResult { slept_us, overrun_us };
}
```
### TickMetrics (sw-shard `metrics.rs`)
Per tick: `tick, apply_us, build_us, move_in_us, tick_us (max island), island_sum_us,
merge_us, send_us, barrier_wait_us, total_us, island_count, active_chunks, active_per_player,
island_size_p50, island_size_p99 (by active chunks), max_island_share (max island time ÷
sum of island times; 0 if none), pool_utilization (sum island times ÷ (workers × phase-5
wall time)), velocity_clamped, island_outbox_entries`. Phase timers use `Instant` in sw-shard.
Per-island time is measured inside the `pool.run` closure (in sw-shard) and stored in a
`Vec<u64>` indexed by island number. `TickMetrics::csv_header()` / `to_csv_row()` for P12.

### Frames (sw-sim `frames.rs`)
```rust
pub struct FrameInput<'a> { pub world_chunks: i32, pub shard_rects: &'a [ChunkRect],
    pub loaded: &'a [ChunkPos], pub islands: &'a [(u32 /*global island key*/, &'a [ChunkPos] /*footprint*/, &'a [ChunkPos] /*active*/)] }
pub fn write_islands_frame(path: &Path, f: &FrameInput) -> io::Result<()>;
```
PNG, 2 px per chunk (576×576 default world). Colors: not loaded black; loaded inactive
`#303030`; island footprint = hue from `(key × 0.618034) mod 1` at 50% value; active chunks
of that island at 100% value; seams (shard rect borders) white 1-px lines. Written to
`runs/<run-id>/islands_frames/tick_{:06}.png` every `frame_interval_ticks` when
`frames = true`. `ShardWorld::frame_data()` returns the data for its shard.

### Tests P3-T5
- `pacer_no_catch_up`: simulate overruns with a fake clock trait (make Pacer generic over a
  `Clock` trait so tests don't sleep) ⇒ after an overrun the next deadline is now+budget.
- `islands_merge_as_players_approach`: two scripted groups start 20 chunks apart and walk
  toward each other: island_count at tick 0 == 2, at the end == 1; frames at ticks 200, 400,
  … exist and are valid PNGs (decode them with `image`).

**Acceptance P3-T5:** frames show islands forming and merging as scripted players approach
each other (automated check on island counts + frames written; a human looks at them).

---

## Decisions to record
- [P3-T1] Scheduled-update activation window = due ≤ tick + water_step_ticks.
- [P3-T3] An island can read only its own chunks and the halo — not other islands or inactive shard chunks.
- [P3-T3] Entities are stored in `clamp(chunk of position, owned rect)`; entities over the seam in the hysteresis zone live in the nearest owned chunk.
- [P3-T4] Island outbox entries are applied in island-number order, then entry order, in both modes; debug builds fail on any non-cross-shard entry.
- [P3-T4] `--mode=single` = one shard covering the world via `ValidatedConfig::single_shard()`.
- [P3-T2] Benchmark results for 1k/10k/50k active chunks (fill in numbers).

## Definition of done
All five acceptance checks; parallel = reference hash; clippy clean with the world-crate bans;
no `unsafe`, no `Mutex`/atomics on world data.
