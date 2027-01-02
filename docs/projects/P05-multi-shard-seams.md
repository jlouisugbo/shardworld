# P5 — Multi-shard seams (sw-shard)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 5 (ownership zones),
> 7, 8, 9, 10, 15, 16 (E01–E06, E10–E15, E30, E35), 18 (traces), 20 (P5).
> Depends on: **P3** (ShardWorld, islands) and **P4-T1..T3** (messages, emulated/direct links).
> Run as ONE agent, tickets in order.

## What this project is for

Nine shards now own a 3×3 grid of the world. A shard may only write its own chunks, so
everything that crosses a seam becomes one of three things: a **halo** copy (read-only terrain
of the neighbor's border band), a **ghost** (read-only replica of a neighbor's entity), or a
message — an **intent** to the owner (block change, damage, teleport), a replayed **event**
(explosion), or a **handoff** (the entity group and its full state move to the new owner).
Every cross-seam effect lands exactly one tick later. Until P6 lands, all shards step through
a simple in-process global step (every shard finishes tick N before any starts N+1).

## Owned files
```
crates/sw-shard/**           (extends P3's ShardWorld; adds Shard, seams, LocalCluster)
config/default.toml          (append [seams_ext] and an initial [coord] section, see below)
```
Must not edit sw-rules/sw-islands/sw-proto; if a change there is needed, stop and report.

## Module layout (new files in sw-shard)
```
src/shard.rs        Shard: ShardWorld + neighbor state; step(inbox) -> StepOutput
src/partition.rs    bands, halo regions, storage-chunk clamp            (P5-T1/T2)
src/halo.rs         HaloDiff build/apply, startup exchange               (P5-T2)
src/ghosts.rs       GhostUpdate build/apply                              (P5-T3)
src/intents.rs      outbox → messages; apply intents & events            (P5-T4)
src/handoff.rs      hysteresis, cooldown, transfer, forwarding pointers  (P5-T5)
src/census.rs       entity census
src/cluster.rs      LocalCluster: in-process driver, global step, reference mode
```

## Config (append)
```toml
[seams_ext]
ghost_distant_interval = 1      # OPEN (section 21): 1 = every tick (default); 4 = distant slow entities every 4 ticks
ghost_distant_blocks = 16.0     # "distant" = farther than this from the seam
ghost_slow_speed = 0.05         # "slow" = |vel| below this
cosmetic_range = 32.0
```
The OPEN ghost-frequency item is implemented behind `ghost_distant_interval` (both options work).

---

## Core structure

```rust
pub struct Shard {
    pub world: ShardWorld,                         // P3 (chunks, halo, ghosts, index, islands, pool)
    pub layout: Layout,
    pub neighbors: Vec<ShardId>,                   // layout.neighbors(id), ascending
    pub band: BTreeMap<ShardId, ChunkRect>,        // see partition
    pub halo_region: BTreeMap<ShardId, ChunkRect>,
    pub ghost_sent: BTreeMap<ShardId, BTreeSet<EntityId>>,
    pub forwarding: BTreeMap<EntityId, (ShardId, Tick /*expires*/)>,
    pub directory: BTreeMap<EntityId, ShardId>,    // local cache (P6 feeds it)
    pub counters: SeamCounters,
    pub gateways: Vec<u8>,
}
#[derive(Default)] pub struct SeamCounters { pub transfers: u64, pub forced_transfers: u64,
    pub intent_conflicts: u64, pub intent_dropped: u64, pub forward_dropped: u64, pub forwarded: u64,
    pub group_split: u64, pub island_outbox_entries: u64, pub ghosts: u64,
    pub halo_chunks_sent: u64, pub explosion_events_sent: u64 }

pub struct StepInput { pub tick: Tick, pub envelopes: Vec<Envelope> }   // all inbound for this tick
pub struct StepOutput {
    pub outgoing: BTreeMap<ActorId, Vec<Msg>>,    // one envelope per peer; TickDone(N) appended last
    pub client: Vec<PlayerPackets>,               // P7
    pub dirty_chunks: Vec<ChunkPos>,              // P8
    pub hash: Option<u128>,
    pub metrics: TickMetrics,
}
impl Shard {
    pub fn new(id: ShardId, cfg: &ValidatedConfig, ctx: Arc<RulesCtx>, pool: WorkerPool) -> Self;
    pub fn initial_messages(&self) -> BTreeMap<ActorId, Vec<Msg>>;   // tick 0: full halo + ghosts
    pub fn step(&mut self, input: StepInput) -> StepOutput;          // runs tick input.tick
}
```
`Shard::step` is a **pure state machine**: no sockets, no threads other than the worker pool.
Drivers (LocalCluster now, TCP actor in P6/P7) move envelopes. This is what makes reference
mode and multi-process mode run the same code.

### `step` phases (section 7) — extends P3's `ShardWorld::tick`
1. Drain inbox = `input.envelopes` (driver guarantees: neighbor/coordinator envelopes tagged
   N−1, gateway inputs tagged N).
2. Apply inbox via `sw_proto::sort_for_apply` in canonical order (details per message below).
3–7. Same as P3 (active set now includes **ghost players**; islands clipped to the shard rect;
   island `ctx.halo` = this shard's halo; `ctx.ghosts` = ghost store).
   Phase 7 converts island outbox entries to messages (P5-T4).
8. Classify: handoffs (P5-T5), ghost updates (P5-T3), halo diffs (P5-T2), client packets (P7),
   dirty chunks (P8).
9. Build `outgoing`: for every neighbor, the coordinator and every gateway, one message list
   (possibly empty) with `Control::TickDone(N)` appended last.
10. Barrier: done by the driver (LocalCluster global step now; P6 neighbor/tree barrier).

---

## P5-T1 Shard actor and world partition

`partition.rs`:
- `storage_chunk(pos: DVec3, rect: ChunkRect) -> ChunkPos`: `ChunkPos::containing(pos)`
  clamped into `rect` per axis (entities in the hysteresis zone over a neighbor's land are
  stored in the nearest owned chunk).
- For each neighbor n: `band[n] = my_rect ∩ n.rect.expand(W)` (my chunks that n mirrors;
  for a diagonal neighbor this is the W×W corner patch), `halo_region[n] = n.rect ∩ my_rect.expand(W)`
  (n's chunks I mirror). `W = derived.halo_width_chunks`.
- `Shard::new` loads its chunks: `load_chunks(&mut self, source: &dyn ChunkSource)` where
  `trait ChunkSource { fn load(&self, pos: ChunkPos) -> Option<Chunk>; }` — implement it for
  a generator closure (tests) and for `sw_store::ChunkStore` (when P8-T1 is merged; add a
  thin adapter behind a cfg if not). Loads every chunk in `my_rect` (P8-T2 later makes this lazy).
- Each shard's `ShardWorld.rect = layout.rect(id)`; islands are clipped at seams by P3's
  builder (owned rect).

### LocalCluster (`cluster.rs`) — in-process driver with a global step
```rust
pub enum ClusterMode { Sequential /* reference: shard-id order, one thread, Reference pools */,
                       Threaded   /* one thread per shard, Parallel pools, still a global step */ }
pub struct LocalCluster { pub shards: Vec<Shard>, mode: ClusterMode, pending: BTreeMap<ActorId, Vec<Envelope>>,
                          tick: Tick, pub census: Census, coordinator: MiniCoordinator, gateway: MiniGateway, seqs: ... }
impl LocalCluster {
    pub fn new(cfg: &ValidatedConfig, mode: ClusterMode, workers: usize, source: &dyn ChunkSource) -> Self;
    pub fn step(&mut self, inputs: Vec<PlayerInputMsg>) -> ClusterTickReport;   // tick N for all shards
    pub fn world_hash(&self) -> u128;        // combine_world over shard hashes (id order)
    pub fn run(&mut self, ticks: u64, inputs: &mut dyn FnMut(Tick) -> Vec<PlayerInputMsg>) -> Vec<(Tick, u128)>;
}
```
- Envelopes are built with seq numbers per directed link and delivered **after all shards
  finished tick N** (global step); they are inputs of tick N+1. (This *is* the "simple
  in-process global step" the design requires before P6.)
- `MiniCoordinator`: implements the **directory lag rule** that P6's real coordinator uses
  (see P06 "Coordinator timing"): after all shards finish tick N, it builds its tick-N
  envelope to every shard containing `DirectoryUpdate{entity, owner, effective: N + L}` for
  every `DirectoryNotify` received at tick N (L = `[coord] directory_lag_ticks`, default 2) and
  every `Control::Relay` payload addressed to that shard, plus `TickDone(N)`. A shard applies
  the coordinator's tick-N envelope at the **start of tick N + L** (DirectoryUpdates take effect
  then; relayed messages are applied then in canonical order). P6 must behave identically.
  (Add `[coord] directory_lag_ticks = 2` to config/default.toml in this project; P6 owns the
  section afterwards.)
- `MiniGateway`: routes each `PlayerInputMsg` to the owning shard using its routing table
  (initialized from player spawn positions, updated by `RoutingChange` at the effective tick);
  inputs for a player whose `RoutingChange` effective tick is in the future are held.
- Reference mode = `Sequential` (same seams, same messages, same delays — section 15).

**Acceptance P5-T1:** with no players near seams, sharded (`Threaded`, 4 workers) and
reference (`Sequential`) hashes match for 2,000 ticks. Test `partition_no_seam_players`:
generated or flat 3×3 world (use the tiny dataset size: 32-chunk shards), 2 scripted players
in the middle of each shard, mobs spawning.

---

## P5-T2 Halo

- **Dirty tracking:** `Chunk.dirty.blocks_this_tick` is set by `Chunk::set` (P1). In phase 8,
  for each neighbor n (ascending), every chunk in `band[n]` with the flag set →
  `HaloChunk{pos, min_y, sections: sw_world::codec::sections_of(chunk)}` into one
  `Msg::HaloDiff` for n (full sections in v1; delta encoding is later). After all neighbors,
  clear `blocks_this_tick` for all chunks (keep `unsaved` for P8).
- **Apply** (phase 2, rank 3): for each HaloChunk, `chunk_from_sections` and replace
  `world.halo.chunks[pos]`. Halo storage is read-only in IslandView (P3 already guarantees).
- **Startup:** `initial_messages()` sends every chunk of every band (tick 0); LocalCluster
  delivers them before tick 1, so tick 1 already has complete halos.
- Debug check (`cfg(debug_assertions)` or `LocalCluster::verify_halos = true`): after each
  cluster step N, for each shard A and neighbor B: for every chunk in `A.halo_region[B]`,
  the block-only hash of A's halo copy equals B's chunk block hash **as of the end of tick
  N−1** (LocalCluster keeps the previous tick's band hashes of each shard).

**Acceptance P5-T2:** after every tick, a shard's halo equals the neighbor's border band as of
the previous tick (debug comparison) — test `halo_matches_neighbor_band`: builders editing
blocks along every seam and at a 4-shard corner for 500 ticks with verification on.

---

## P5-T3 Ghosts

- **Send** (phase 8): for each neighbor n (ascending): set `S_n` = owned entities stored in
  chunks of `band[n]` whose **position chunk** is inside `n.rect.expand(W)` (this includes my
  entities standing over the seam on n's land). For each id in `S_n` ascending: if
  `ghost_distant_interval > 1` and the entity is farther than `ghost_distant_blocks` from n's
  rect and slower than `ghost_slow_speed`, send only when `(N + id.counter()) % interval == 0`;
  else every tick: `GhostUpdate{id, state: Some(GhostState{...})}`. For each id in
  `ghost_sent[n] \ S_n` (left the halo, died, transferred elsewhere): `GhostUpdate{id, None}`
  — except for an entity just transferred **to n** (n now owns it). Update `ghost_sent[n] = S_n`.
- **Apply** (phase 2, rank 4): `Some(state)` → `ghosts.upsert(Ghost{..., tick: N−1, owner: sender})`;
  `None` → remove. Ghosts live in the separate `GhostStore`, never in chunks, are never ticked.
- **Use:** ghosts are returned by `query_entities` (targeting, spawn caps, pickup detection,
  explosion candidates exclude them), and ghost **players** activate chunks (P3-T1 input).
- When an `EntityTransfer` arrives, remove any ghost with the same id first.

**Acceptance P5-T3:** ghost set equals the neighbor's owned entities in that region, one tick
old, in every tick of a seam-walking test — `ghosts_track_seam_walkers`: 6 players walking
back and forth across seams and a corner (outside the hysteresis band so no handoff yet, then
beyond so handoffs happen); after each step compare every shard's ghost map against the
neighbors' owned entities (from the previous tick's snapshot) restricted to the region.

---

## P5-T4 Intents and events

### Island outbox → messages (phase 7, islands in number order, entries in order)
| Island outbox entry | Action |
| --- | --- |
| `BlockIntent{pos,…}` | owner = `layout.shard_of(pos.chunk())`. Owner is me ⇒ alarm (`island_outbox_entries += 1`, apply locally with expected check). Neighbor ⇒ `Msg::BlockIntent` to it. Non-neighbor ⇒ `Control::Relay` via coordinator (P6). Outside world ⇒ drop. |
| `Damage{target,…}` | owner = ghost's `owner` if `ghosts` has it, else `directory` cache, else drop (`intent_dropped`). ⇒ `Msg::DamageIntent{forwarded:false}`. |
| `Teleport{target,…}` | owner = directory cache (players are tracked). Owner is me ⇒ apply now (phase 7, it's a cross-island effect inside the shard — legal, not an alarm). Neighbor ⇒ `TeleportIntent`. Else relay. |
| `Explosion{center, power, seed, source, overlay}` | for each neighbor n whose rect intersects the box `center ± max_explosion_radius` (in chunks) ⇒ one `Msg::ExplosionEvent` to n. At a 4-shard corner that is 3 messages (E30). |
| `ReadableEdge{id}` | if the entity's position is outside my rect ⇒ queue a **forced handoff** (P5-T5); else alarm. |
| `PickupByGhost{item, player}` | item is mine: set the item's position to the ghost player's position, `pickup_delay = 0`, and queue a **forced handoff** of the item to the player's owner; next tick the owner's rules pick it up normally (E18, count conserved). |
| `GiveItem` | unused in v1 (see pickup). |
| `Cosmetic{pos}` | to each neighbor whose rect is within `cosmetic_range` of pos ⇒ `Msg::Cosmetic`. |
| `Alarm` | `island_outbox_entries += 1`; debug builds fail. |

Code conversion between `sw_rules::IntentCause/DamageKind` and the u8 codes in sw-proto is a
pair of `match` functions in `intents.rs` (round-trip unit test).

### Applying (phase 2)
- **ExplosionEvent** (rank 6): `compute_explosion` with `owned = |c| my_rect.contains(c)`,
  `block = |p| overlay.get(p).or_else(|| my block or halo block)` (overlay = a `BTreeMap` built
  from the event), candidates = my owned entities within `center ± 2×power` (chunk grid queries);
  apply exactly like the source side does (P2-T3): destroy, prime TNT, damage + knockback.
  Chain reactions: TNT primed here is owned here and fuses normally.
- **BlockIntent** (rank 7): target chunk mine: `current == expected` ⇒ set via the rules'
  notify helper (`sw_rules::blocks::set_block_notify` needs an IslandView — so implement a
  small `ShardApplyView` (IslandView over the whole shard world, all chunks owned, used only
  in phase 2) and reuse it for explosion replay and damage). Cause Fluid ⇒ schedule `Fluid` at
  the fluid cadence; cause Signal ⇒ schedule `Signal` with **delay 0** (due this tick, E13).
  Mismatch ⇒ `intent_conflicts += 1`, drop (E14). Not my chunk ⇒ drop + `intent_dropped`.
- **DamageIntent** (rank 8): target owned ⇒ `sw_rules::combat::apply_damage`. Not owned:
  if `forwarding` has a live pointer and `!forwarded` ⇒ re-send with `forwarded: true` to the
  pointer's shard (`forwarded += 1`); else `forward_dropped += 1`.
- **TeleportIntent** (rank 9): target owned and alive (not `flags.dead`, still present) ⇒
  apply damage (`DamageKind::Pearl`, ignores hurt cooldown), dismount, then: dest inside my
  rect ⇒ set position (vel 0, fall 0); else **forced handoff** with `pos = dest` to
  `layout.shard_of(dest)` (skips hysteresis and cooldown; non-neighbor ⇒ via relay, P6).
  Target not owned ⇒ forwarding pointer once (as damage) else `intent_dropped += 1` (E09:
  thrower dead/offline ⇒ dropped, counted).
- **Cosmetic** (rank 11): forwarded to my players in range as client packets (P7); count now.

### Tests P5-T4 (in-process LocalCluster; P9 later re-expresses them as TOML scenarios)
All use a flat or tiny generated world with 32-chunk shards; seam at x = 512 (block).
- **E04** `explosion_near_seam_matches_reference`: TNT 3 blocks west of the seam. Sharded run
  vs **shard-less reference** (`--mode=single`, same seed): the final crater (set of air
  blocks) is identical; exactly 1 `ExplosionEvent` sent.
- **E30** `explosion_at_corner_three_events`: TNT at a 4-shard corner ⇒ 3 events, crater equals single.
- **E12** `water_across_seam`: source 2 blocks from the seam: the block states within 16
  blocks match the single-shard run at ticks where water has settled, and at every tick they
  differ by at most one step (compare against single at tick t and t−1).
- **E13** `signal_seam_delay_is_one_tick`: source + wire line crossing the seam: the first wire
  across is powered at tick `reference + 1`, every later wire also `reference + 1`.
- **E14** `double_break_one_drop`: players on both sides break the same block owned by A on
  the same tick ⇒ block air, exactly one item entity, `intent_conflicts == 1`.
- **E15** `damage_ghost_once`: player in B attacks a zombie owned by A (ghost in B) ⇒ zombie
  health drops once, exactly one tick after the attack tick.

**Acceptance P5-T4:** E04, E12, E13, E14, E15, E30 pass.

---

## P5-T5 Handoffs

### Detection (phase 8, after phase 7)
Scan owned entities stored in chunks of any `band[n]` (ascending chunk, then id), plus any
entity queued for a forced handoff. For each entity that is a **group root**
(`sw_world::group::group_root(id) == id`, using a lookup over the shard world):
1. `c = ChunkPos::containing(pos)`. If `my_rect.contains(c)` ⇒ no handoff.
2. `target = layout.shard_of(c)` (owner of the *current position*; E03 diagonal → the diagonal shard).
3. **Per-axis hysteresis** (H = `seams.hysteresis_blocks`): `past_x = pos.x < x0·16 − H ||
   pos.x ≥ x1·16 + H`, same for z (rect in blocks). If neither ⇒ stay (inside the 2H zone).
4. **Cooldown:** if `last_transfer = Some(t)` and `N − t < handoff_cooldown_ticks` ⇒ stay,
   **unless** `c` is outside `my_rect.expand(W)` (beyond the halo edge ⇒ safety beats
   cooldown, force it).
5. Forced handoffs (ReadableEdge overflow, teleports, item pickup) skip 3 and 4; their target
   is the owner of the (possibly new) position.

### Transfer
1. `members = group_members(root)`. If `members.len() > seams.max_group_size` or the members'
   extent is wider than `W × 16` blocks ⇒ snap leashes: for every member with `leash_holder`,
   clear both sides of the link, `group_split += 1`, log `group_split`; recompute members.
2. For each member (ascending): remove from its chunk and `entity_index`; set
   `last_transfer = Some(N)`; collect full `Entity` values (the whole state — P1 guarantees every
   field of section 9 is in `Entity`).
3. `Msg::EntityTransfer{group: members, forced}` to `target` (neighbor) or via relay (non-neighbor, P6).
4. For each member: `forwarding[id] = (target, N + forwarding_ttl_ticks)`; insert a ghost of its
   final state (owner = target) so this side keeps seeing it this tick.
5. For each **player** in the group (E35: every player, not just the root):
   `Msg::RoutingChange{player, new_shard: target, effective: N+1}` to **every** gateway, and
   `Control::DirectoryNotify{entity: player, owner: target, tick: N}` to the coordinator.
   Also DirectoryNotify for tracked non-players (entities that are some pearl's/arrow's
   `owner` — in v1: players only are tracked; record decision).
6. `transfers += 1` (and `forced_transfers += 1` if forced).
Expire forwarding pointers whose tick < N at the start of each step.

### Receiving (phase 2, rank 5)
For each entity in `group` (ascending): remove any ghost with that id; insert into
`storage_chunk(pos, my_rect)`; update `entity_index`. It continues from exactly the
transferred state in phase 5 of this same tick (section 9, step 4). If the storage chunk is
not loaded (only possible after P8-T2 lazy loading) load it synchronously and count
`chunk_not_ready`.

### Census (`census.rs`)
`LocalCluster` after each step: `total_N = Σ owned entities over shards + entities inside
undelivered EntityTransfer messages`; assert `total_N == total_{N−1} + spawned_N − removed_N`
(counters summed over shards). Mismatch ⇒ panic with the tick and per-shard counts. Enabled
in every seam test.

### Tests P5-T5 (edge cases from section 16; each asserts the census every tick)
- **E01** `pacing_on_seam_no_ping_pong`: a player paces x ∈ [seam−7, seam+7] for 2,000 ticks ⇒ 0 transfers.
- **E02** `exactly_on_seam_one_owner`: entity at x = 512.0 exactly: exactly one shard owns it every tick.
- **E03** `diagonal_corner_crossing`: walk diagonally through a 4-shard corner ⇒ exactly one
  transfer, to the diagonal shard, census holds.
- **E05** `tnt_launch_across_seam` (trace 1 of section 18, scaled to the tiny seam): player
  launched by TNT from A lands in B; landing position and fall damage equal the single-shard
  reference; the transfer happens on the first tick with x ≥ seam + 8.
- **E06** `faster_than_vmax`: launch at 10 blocks/tick ⇒ `velocity_clamped > 0`, no island
  outbox entries, and a forced handoff if it reaches the readable edge.
- **E10** `minecart_with_rider_crosses`: cart + rider on a rail across the seam ⇒ both change
  owner on the same tick; positions continuous (no jump > V_max between ticks).
- **E11** `leashed_mob_follows`: player leading a leashed cow across ⇒ same-tick transfer, leash
  intact; with an 40-member group ⇒ `group_split` logged.
- **E35** `vehicle_with_player_passenger`: cart with a player and a zombie passenger; both
  RoutingChanges (players only) emitted with effective N+1; inputs sent to the new shard from N+1.

**Acceptance P5-T5:** E01, E02, E03, E05, E06, E10, E11, E35 pass; entity census exact.

---

## Decisions to record
- [P5-T1] Shard is a pure step function `step(StepInput) -> StepOutput`; drivers own transport and barriers.
- [P5-T1] Until P6, LocalCluster runs a global step and a MiniCoordinator/MiniGateway with the same message semantics P6/P7 must keep.
- [P5-T3] OPEN ghost frequency implemented behind `ghost_distant_interval` (default 1 = every tick).
- [P5-T4] Item pickup across a seam = forced transfer of the item to the player's owner, positioned at the player (no new message kind; count conserved).
- [P5-T4] Explosion replay reads through the event's pre-explosion overlay.
- [P5-T5] Tracked entities in the directory = players only in v1 (pearl/arrow owners are players).
- [P5-T5] RoutingChange is sent to every gateway (gateways ignore players they don't serve).

## Definition of done
All acceptance tests pass with the census check on; sharded (Threaded) == reference
(Sequential) hash for every P5 test world over its full run; clippy clean.
