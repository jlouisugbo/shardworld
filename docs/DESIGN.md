# Sharded Region-Threaded World Server — Design & Simulation Plan

Sep 24, 2026 · @Joel

## 1. Overview

We will build a Rust simulation of a sharded, region-threaded, Minecraft-like world server to prove the architecture works before any Minecraft integration. The simulated world is a fixed 3×3 grid of static shards; each shard ticks dynamic islands of chunks in parallel at 20 ticks per second, exchanges border state with its neighbors, and persists to its own store. Workloads, data sizes, network round trips and disk behavior are modeled on Minecraft so the numbers mean something.

### Goals

- Prove lock-free parallel ticking with exact ownership: every chunk has exactly one owner during a tick.
- Prove seamless shard borders: entities, explosions, fluids, projectiles and teleports cross seams with no loss, duplication or visible glitch.
- Prove determinism: a parallel run and a single-threaded reference run with the same seed produce the same world hash.
- Measure where the design wins and loses at three scales (small, busy, push) and under hot spots.
- Produce production-shaped code: after the simulation, the remaining work should be bug fixing, a Minecraft protocol codec in the gateway, and bug fixing on Minecraft.

### Non-goals (for now)

- No Minecraft protocol, client, rendering, or real world generation. A synthetic generator produces Minecraft-shaped data instead.
- No gameplay beyond what exercises the architecture (movement, combat, explosions, fluids, projectiles, vehicles, weather).
- No multi-machine deployment yet. Every actor already runs as its own OS process on its own ports, talking over real TCP with real network impairment (section 12); an in-process mode exists only for determinism testing.

### How the building agent should use this document

1. Read sections 2–16 before writing code. They are the design; section 20 is the work.
2. Build tickets in project order. Each ticket lists its tasks and an acceptance check; a ticket is done only when its acceptance check passes in CI.
3. Every numeric value in section 3 is a config value, never a literal in code.
4. Determinism tests (section 15) are not optional. Any ticket that touches the tick pipeline must keep the parallel and reference hashes equal.
5. When the design is silent or ambiguous, choose the simplest correct option, record it in `DECISIONS.md` with a one-line reason, and continue.
6. Items marked **OPEN** in section 21 must not be decided silently; implement behind a config flag with both options where feasible.

## 2. Glossary

The hierarchy is world → shard → island → chunk → entity; only shards and chunks are stable, islands are rebuilt every tick.

| Term | Meaning |
| --- | --- |
| World | The whole continuous overworld, 4608 × 4608 blocks. One seed, one coordinate space. |
| Shard | A fixed rectangle of the world (1536 × 1536 blocks) owned by one isolated actor with its own threads, store and tick loop. Static for the life of the server. |
| Island | A dynamic group of active chunks inside one shard, plus their buffer, that can be ticked independently. Rebuilt every tick with union-find. Never crosses a shard line. |
| Chunk | A 16 × 16 column of blocks, full world height, made of 24 sections of 16³. Owns its block data and the entities standing in it. |
| Section | A 16 × 16 × 16 cube inside a chunk, stored palette-compressed like Minecraft. |
| Region file | Storage unit of 32 × 32 chunks (512 × 512 blocks), used only for dataset import/export. Never an ownership unit. |
| Entity | Anything that moves or acts: player, mob, item, projectile, vehicle, primed TNT. Lives in exactly one chunk. |
| Entity group | Entities that must move between owners together: a vehicle with its passengers, leashed mobs. |
| Active chunk | A chunk that must be ticked this tick: within simulation distance of a player, or holding scheduled block updates or awake entities. |
| Reach (R) | The farthest anything can affect the world in one tick, in blocks. |
| Island buffer (B) | R rounded up to whole chunks. Two active chunks within 2B (Chebyshev) share an island. |
| Seam | The line between two shards. Invisible to players; purely an ownership boundary. |
| Border band | The strip of a shard's own chunks, halo-width wide, that its neighbors mirror. |
| Halo | A read-only copy of a neighbor's border band, refreshed every tick. |
| Ghost | A read-only replica of a neighbor's entity inside the halo. Updated every tick by its owner. |
| Hysteresis (H) | Distance past a seam an entity must travel before ownership moves, preventing ping-pong. |
| Handoff | Transfer of an entity (group) and its full state from one shard to another. |
| Forced handoff | A handoff that skips hysteresis, used for teleports. |
| Intent | A request to change something another shard owns (block, damage, teleport). Only owners write. |
| Event | A deterministic description of something that happened (explosion) that each affected shard replays on its own data. |
| Island outbox | Writes an island could not apply itself; applied by its shard after the local barrier, same tick. |
| Shard outbox | Messages to neighbors or the coordinator; applied by the receiver at the start of the next tick. |
| Local barrier | Point where a shard waits for all of its islands to finish a tick. |
| Neighbor barrier | Point where a shard waits for TickDone(N) from every neighbor before starting N+1. |
| Tree barrier | Global barrier implemented as a reporting tree; used for checkpoints and global control. |
| Coordinator | Actor holding the entity directory, the barrier tree root, checkpoint control and non-neighbor message relay. |
| Gateway | Actor that owns client connections, decodes input, routes it to owning shards and sends output packets. |
| Directory | Map from player and tracked entity ids to their owning shard. |
| Reference mode | Same pipeline, all islands and shards ticked sequentially on one thread; the determinism oracle. |
| World hash | Deterministic digest of all chunks and entities at a tick; equal hashes mean identical worlds. |

## 3. Constants and Minecraft-like parameters

Every correctness guarantee rests on four enforced limits: max entity speed, interaction radius, explosion radius and per-tick spread. All values below live in `config.toml`; Minecraft reference values are approximate and from memory, to be tuned.

### World and time

| Parameter | Default | Notes |
| --- | --- | --- |
| Tick rate | 20 TPS (50 ms budget) | Same as Minecraft. |
| Chunk footprint | 16 × 16 blocks | Same as Minecraft. |
| World height | 384 blocks (y −64 to 319), 24 sections | Same as modern Minecraft. |
| World size | 4608 × 4608 blocks = 288 × 288 chunks = 82,944 chunks | 9 × 9 region files. |
| Shard grid | 3 × 3 | Configurable `grid_w × grid_h`; each shard must be whole region files wide. |
| Shard size | 1536 × 1536 blocks = 96 × 96 chunks = 9,216 chunks | 3 × 3 region files. |
| Layout | `grid` | Option `brick` offsets odd rows by half a shard (6 neighbors instead of 8). |
| Simulation distance | 8 chunks | Minecraft default is about 10. Chunks within this Chebyshev radius of a player are active. |
| View distance | 10 chunks | Chunks sent to clients; only affects gateway bandwidth. |

### Enforced per-tick limits

| Limit | Default | Minecraft reference (approx.) |
| --- | --- | --- |
| Max entity speed `V_max` | 4.0 blocks/tick | Sprinting ≈ 0.28, minecart ≈ 0.4, arrow ≈ 3. TNT launches are clamped to this. |
| Interaction radius `r` | 6 blocks | Player reach ≈ 4.5–5. |
| Max explosion radius `E` | 8 blocks | TNT power 4. |
| Block update spread | 1 block per update step | Water steps every 5 ticks, lava every 30 ticks. |
| Signal propagation | 15 blocks per tick | Redstone-like signal strength. |

### Derived values

```latex
R = \max(V_{max} + r,\; E,\; 15) = 15 \text{ blocks}
```

```latex
B = \lceil R / 16 \rceil = 1 \text{ chunk} \qquad W_{halo} = \lceil (H + R) / 16 \rceil = \lceil 23 / 16 \rceil = 2 \text{ chunks}
```

| Derived | Value | Meaning |
| --- | --- | --- |
| Reach R | 15 blocks | Farthest any single tick can affect the world. |
| Island buffer B | 1 chunk | Footprint expansion around active chunks. |
| Island merge distance | 2B = 2 chunks (Chebyshev) | Active chunks this close share an island. |
| Hysteresis H | 8 blocks | Handoff happens H blocks past the seam. |
| Halo width W | 2 chunks (32 blocks) | Must satisfy W × 16 ≥ H + R; startup check fails otherwise. |
| Handoff cooldown | 100 ticks | Minimum gap between two transfers of the same entity. |
| Forwarding pointer TTL | 40 ticks | How long an old owner forwards messages after a handoff. |
| Checkpoint interval | 6000 ticks (5 min) | Sim default 400 ticks so tests exercise it. |
| Max neighbor drift | 1 tick per hop | Enforced by the neighbor barrier. |

### Minecraft-like content parameters

| Parameter | Default | Notes |
| --- | --- | --- |
| Hostile mob cap | 70 per player-spawnable area | Approximate Minecraft rule; spawns only in active chunks. |
| Passive mob cap | 10 per player-spawnable area |  |
| Item entity lifetime | 6000 ticks | Items despawn after 5 minutes. |
| Item merge radius | 0.5 blocks | Nearby identical items merge. |
| Random ticks | 3 per section per tick | Crop growth, fire, leaf decay. |
| Player input rate | 20 packets/s | Movement packets, plus actions on demand. |
| Player melee cooldown | 10 ticks | Custom weapons override. |

## 4. System architecture

The system is five kinds of actors that share nothing and talk only through messages: bot clients, one gateway, nine shards, one coordinator, and the stores. Every actor runs as its own OS process with its own ports and talks over real TCP; an in-process mode running the same message code exists only for determinism testing (section 12). Everything we write is Rust: gateway, shards, coordinator and bots.

### Actor map

```
                         ┌───────────────────────┐
  Bot clients  ────────►│        GATEWAY        │  async I/O, decode, routing
  (simulated players)◄──│  routing: player→shard│  input buffers during handoff
                         └──────────┬────────────┘
                                    │ inputs ↓   ↑ packets
                 ┌──────────────────┼───────────────────┐
                 ▼                  ▼                   ▼
          ┌────────────┐     ┌────────────┐      ┌────────────┐
          │ SHARD (0,0)│◄───►│ SHARD (1,0)│◄────►│ SHARD (2,0)│   … 9 shards
          └─────┬──────┘     └─────┬──────┘      └─────┬──────┘
                │   halo, ghosts, intents, handoffs (neighbors only)
                ▼                  ▼                   ▼
          [ chunk KV ]       [ chunk KV ]        [ chunk KV ]    one store per shard

                         ┌───────────────────────┐
                         │      COORDINATOR      │  directory, tree barrier root,
                         │                       │  checkpoints, heartbeats, relay
                         └──────────┬────────────┘
                                    ▼
                              [ Postgres ]   players, inventories, accounts
```

### Threads

| Actor | Threads | Job |
| --- | --- | --- |
| Shard coordinator thread | 1 per shard | Runs the tick loop: apply inbox, build islands, merge outboxes, send, wait at barrier. Joins the worker pool during the parallel phase. |
| Shard worker pool | Shared rayon pool per OS process, default = physical cores ÷ shard processes on the machine, set by the launcher | Ticks islands. Shards in one process share the pool so a hot shard can use idle cores. Config `pool = shared \| per_shard`. |
| Shard I/O thread | 1 per shard | Loads chunks ahead of players, writes dirty chunks, writes checkpoints. Talks to the shard only through channels. |
| Gateway runtime | tokio runtime, 2–4 threads | Thousands of bot connections, decode/encode, compression, routing. Never touches world state. |
| Coordinator | 1 thread | Directory, tree barrier, checkpoint control, heartbeats, non-neighbor relay. |
| Network emulator | 1 thread (timer wheel) | In-process mode only. In multi-process mode, impairment is applied to real sockets by Toxiproxy or Linux netem (section 12). |
| Bot driver | tokio tasks | Drives simulated players with behavior models (section 17). |
| Metrics | 1 thread | Collects per-tick timings and counters; writes CSV/JSON. |

### Ownership rules (never broken)

1. During a tick, every chunk is owned by exactly one island, and every island by exactly one shard.
2. A thread only reads or writes chunks its island owns. Halo and ghosts are read-only.
3. Only the owner writes. Everyone else sends an intent or an event.
4. Every entity lives in exactly one chunk, and every entity group lives in one shard.
5. Nothing crosses an actor boundary except messages tagged with a tick number.

## 5. World layout, shards and ownership zones

Position is the address: shard and chunk are computed from global coordinates, never stored separately. Shard borders always fall on region-file borders so no storage unit ever has two owners.

### Shard grid

```
   0      1536     3072     4608   (block x)
   ┌────────┬────────┬────────┐ 0
   │ S(0,0) │ S(1,0) │ S(2,0) │      each cell = 3×3 region files
   ├────────┼────────┼────────┤ 1536  = 96×96 chunks
   │ S(0,1) │ S(1,1) │ S(2,1) │
   ├────────┼────────┼────────┤ 3072
   │ S(0,2) │ S(1,2) │ S(2,2) │
   └────────┴────────┴────────┘ 4608 (block z)

   Neighbors:  corner = 3   edge = 5   middle = 8
```

The optional brick layout offsets odd rows by half a shard, so every interior shard has 6 neighbors and no point touches four shards:

```
   ┌────────┬────────┬────────┐
   │        │        │        │
   └───┬────┴───┬────┴───┬────┘
       │        │        │        (edges clipped to the world border)
   ┌───┴────┬───┴────┬───┴────┐
   │        │        │        │
   └────────┴────────┴────────┘
```

The brick layout makes shard sizes uneven at the world edge; the grid layout is the default and the brick layout is a benchmark variant.

### Coordinate math

- `chunk = (x.div_euclid(16), z.div_euclid(16))`. Use `div_euclid`, never `/`, so negative coordinates (if the world origin moves) floor correctly.
- `shard = (chunk_x.div_euclid(96), chunk_z.div_euclid(96))` for the grid layout; the brick layout adds a half-shard offset on odd rows before dividing.
- `region_file = (chunk_x.div_euclid(32), chunk_z.div_euclid(32))`.
- Local block inside a chunk: `(x.rem_euclid(16), y, z.rem_euclid(16))`.
- The world border is a hard wall at 0 and 4608 on both axes; entities are clamped and nothing outside is ever loaded.

### Addressing

- Every entity has a globally unique `EntityId(u64)`: the high 8 bits are the shard that created it, the low 56 bits a per-shard counter. Ids never change on handoff.
- Each shard keeps `entity_index: HashMap<EntityId, ChunkPos>` for entities it owns (used for lookups only, never iterated for world logic).
- The coordinator's directory maps player ids and tracked entity ids (anything referenced across shards, such as a pearl's thrower) to owning shard.
- Lookup of "entity 4812" inside its owner: one index lookup, then a direct chunk access.

### Ownership zones at a seam

```
Seam between Shard A and Shard B at x = 1536 (chunk x = 96)

 x: 1504        1520        1536        1552        1568
    │           │           │           │           │
    ├───────────┴───────────┼───────────┴───────────┤
    │ A owns                ║                B owns │
    │ A's border band ───────║─────── B's border band│
    │ (B keeps a halo copy)  ║  (A keeps a halo copy) │
    │◄────── 32 blocks ──────►║◄────── 32 blocks ─────►│
    │                  ◄─ 8 ─║─ 8 ─►                  │
    │                 hysteresis zone                  │

   A's view:  [ owned ……………………… ][ halo: read-only copy of B ]
   B's view:  [ halo: copy of A  ][ owned ……………………………………… ]
```

- Corners: a shard also mirrors the 2 × 2-chunk corner patch of each diagonal neighbor.
- A shard's readable area each tick = owned chunks + halo. Its writable area = owned chunks only.
- Halo chunks are full copies (blocks and heightmap) for the first version; delta encoding is a later optimization.

## 6. Islands: dynamic regions with union-find

Each tick, a shard groups its active chunks into islands so that no two islands can touch the same chunk; islands then tick in parallel with no locks. Version 1 rebuilds islands from scratch every tick; incremental maintenance is a later ticket.

### Which chunks are active

A chunk is active this tick if any of these hold:

- It is within simulation distance (8 chunks, Chebyshev) of a player the shard owns or ghosts.
- It has scheduled block updates due this tick or within the next fluid step.
- It holds an awake entity outside player range that is still moving (projectile, falling block, item in motion, primed TNT).

Entities in inactive chunks are frozen, as in Minecraft. A ghost player near the seam activates the owning side's chunks within its simulation distance too, so terrain around a player standing on a seam is live on both sides.

### Merge rule

Each active chunk can affect chunks up to B away, so its influence footprint is itself plus B in every direction. Two active chunks must share an island when their footprints overlap:

```latex
|x_a - x_b| \le 2B \;\wedge\; |z_a - z_b| \le 2B
```

With B = 1, that is any active chunk within 2 chunks, diagonals included.

### Algorithm (per shard, per tick)

1. Collect active chunk positions and sort them by (x, z). The sorted index 0..n−1 is the node id.
2. Build `pos_to_idx: HashMap<ChunkPos, u32>` for lookup only.
3. Initialise `parent[i] = i`, `size[i] = 1`.
4. For each node, check the (4B+1)² offsets around it, only those that sort after it (half the window, 12 lookups when B = 1). Union with any active chunk found.
5. `find` uses path halving (each visited node points to its grandparent). `union` attaches the smaller tree under the larger.
6. Walk nodes in sorted order; give each new root the next island number. Numbering depends only on world state.
7. Footprint of each island = its active chunks expanded by B, clipped to the shard's owned area. Footprint chunks that are not active are still moved into the island (writable, not ticked on their own).
8. Weight = entities + scheduled updates + 10 × players (tunable). Sort islands by weight descending for scheduling.

Cost is about n × 12 lookups plus near-constant union-find operations, so building islands for 10,000 active chunks should stay well under 1 ms. Measure it (metric `island_build_us`).

### Example

```
Active chunks (sorted): c0=(89,18) c1=(90,18) c2=(93,18)
parent = [0,1,2]
c0–c1 dx=1 ≤ 2 → union → parent = [0,0,2]
c0–c2 dx=4 > 2, c1–c2 dx=3 > 2 → no union
Islands: I0={c0,c1}  I1={c2}
```

### Islands at the shard border

- Islands never include chunks from another shard. The footprint is clipped at the seam.
- An island next to the seam may read halo chunks and ghosts, and never writes them. Writes aimed there go to the shard outbox as intents or events.
- Two islands on opposite sides of a seam can both be active in the same tick. They never conflict because each writes only its own side, and cross-seam effects arrive one tick later.

### Chaining

Island membership is transitive: players A–B–C in a line merge into one island even when A and C are far apart. This is correct but can produce one huge island. The scenario `chain` in section 17 measures it; the hot-spot techniques in section 14 are the mitigation.

### Moving chunks into islands

- Chunks are physically moved (`BTreeMap::remove` then push into the island's `Vec`) and moved back after the local barrier. Block storage is boxed, so a move copies a few pointers.
- Workers receive `&mut Island`; the compiler then guarantees no shared mutable access. No `unsafe`, no locks, no atomics on world data.
- Entity crossings between chunks inside an island are queued during the island tick and applied at its end.

### Later: incremental islands

Keep islands alive across ticks. Merge immediately when footprints come within 2B. Union-find cannot un-union, so check for splits every 20 ticks by re-running union-find on one island's chunks only. Keep island ids stable for metrics by matching old and new islands on largest chunk overlap.

## 7. Tick pipeline and barriers

A shard's tick has ten fixed phases, and a shard may start tick N+1 only after every neighbor has declared tick N done. Messages sent during tick N are applied at the start of N+1, always.

### Phases of tick N (one shard)

| # | Phase | Thread | What happens |
| --- | --- | --- | --- |
| 1 | Drain inbox | shard | Collect all messages tagged N−1 from neighbors, gateway inputs for N, coordinator commands, finished chunk loads. |
| 2 | Apply inbox | shard | Apply in the fixed order of section 8: routing/directory, halo diffs, ghost updates, entity transfers, events, intents, player inputs. |
| 3 | Build islands | shard | Active set, union-find, footprints, weights (section 6). |
| 4 | Move chunks in | shard | Remove footprint chunks from the world map into their islands. |
| 5 | Parallel tick | pool | Each island: scheduled block updates → random ticks → entity AI and movement (clamped, swept) → interactions and combat → queued chunk crossings. Heaviest island first. |
| 6 | Local barrier | shard | Wait for all islands (rayon scope end). |
| 7 | Move chunks back, apply island outboxes | shard | In island-number order, then entry order. |
| 8 | Classify results | shard | Handoffs past H, intents and events for neighbors, halo diffs, ghost updates, client packets, dirty chunks. |
| 9 | Send | shard | Batched per link: one envelope per neighbor per tick, then `TickDone(N)`. Client packets to gateway; dirty chunks to I/O. |
| 10 | Neighbor barrier | shard | Wait for `TickDone(N)` from every neighbor. If N is a checkpoint tick, run the checkpoint protocol (section 13) before continuing. Sleep until the next 50 ms boundary if early. |

### Inside one island (phase 5)

1. Scheduled block updates due at N, in (chunk pos, block pos, sequence) order. Fluids step only on their cadence (water every 5 ticks, lava every 30).
2. Random ticks: 3 random blocks per section, chosen by the island's RNG stream (section 15).
3. Entities in `EntityId` order: AI decision, movement with collision, clamped to V\_max and swept (section 10).
4. Interactions: melee, projectile hits, item pickup, explosions triggered this tick.
5. Writes outside the island footprint go to the island outbox. With a correct B this never happens inside a shard; count it as an alarm (`island_outbox_entries`).

### The local barrier

`rayon::scope` (or `std::thread::scope` if the pool is hand-built) returns only when every island task has finished. That return is the local barrier. No extra primitive is needed.

### The neighbor barrier

- Every message carries its tick number. After sending all tick-N messages on a link, the shard sends `TickDone(N)` on that link.
- A shard may start N+1 only when it holds `TickDone(N)` from every neighbor. Because links are FIFO, holding `TickDone(N)` proves every tick-N message from that neighbor has arrived.
- Drift: neighbors differ by at most 1 tick; any two shards by at most their hop distance (2 in a 3 × 3 grid).
- The world cannot run faster than its slowest shard in steady state. The neighbor barrier only absorbs short spikes.

```
         tick N          barrier        tick N+1
Shard A  ██████████████████ │ waits │  ██████████…
Shard B  ████████████       │ waits │  ██████████…
Shard M  ████████████████████████████│  ██████████…
                                     ▲ A and B released when M's TickDone(N) arrives
```

### The tree barrier (global control)

The coordinator is the root; shards report up a fixed tree (middle shard under the root, edges under the middle, corners under an adjacent edge). Used for: start and stop, checkpoints, pausing for inspection, and a `--barrier=global` mode that replaces the neighbor barrier for the first milestones. Messages per global barrier: 2 × (shards − 1) + 2.

### Timing policy

- Budget 50 ms per tick. If a tick overruns, start the next one immediately; never run catch-up ticks.
- Record per phase: `apply_us`, `build_us`, `tick_us` (max island), `merge_us`, `send_us`, `barrier_wait_us`.
- Heartbeat every 1 s on every link. A neighbor silent for 2 s is declared failed: the coordinator pauses the world via the tree barrier and restores from the last checkpoint (section 13).

### The middle-shard effect

The middle shard of a 3 × 3 grid has 8 neighbors, maintains 8 halos, and every shard is within one hop of it, so any slowdown there reaches everyone within a tick. Mitigations: keep hot spots away from it and from four-shard corners, the brick layout, load-aware shard sizing, and a shared worker pool (section 14).

## 8. Messages, outboxes and ordering

The message set is closed: twelve kinds, all tagged with the tick they were produced in, all applied in one fixed order at the start of the next tick. Anything not on this list does not cross an actor boundary.

### Envelope

```
Envelope { from: ActorId, to: ActorId, tick: u64, seq: u64, msgs: Vec<Msg> }
```

- One envelope per link per tick, then `TickDone(tick)`. `seq` increases by 1 per envelope per link; a gap or repeat is a fatal error in the simulation.
- Serialized with a compact binary format (bincode or rkyv) even in-process, so sizes and costs are real.
- Links are FIFO and reliable at the transport layer; the network emulator may delay and reorder packets underneath but the transport restores order (section 12).

### Catalog

| # | Message | From → to | Applied | Payload | Purpose |
| --- | --- | --- | --- | --- | --- |
| 1 | `DirectoryUpdate` | coordinator → all shards, gateway | start of N+1 | entity id, new owner, effective tick | Where tracked entities live. |
| 2 | `RoutingChange` | shard → gateway | at effective tick | player id, new shard, effective tick | Where a player's input goes. |
| 3 | `HaloDiff` | shard → neighbor | start of N+1 | changed border chunks (full sections in v1) | Keep halos current. |
| 4 | `GhostUpdate` | shard → neighbor | start of N+1 | entity id, kind, pos, vel, pose, health, equipment | Visibility and targeting across seams. Includes removals. |
| 5 | `EntityTransfer` | shard → neighbor | start of N+1 | full entity group state | Ownership moves. |
| 6 | `ExplosionEvent` | shard → neighbor | start of N+1 | pos, power, seed, source id, tick | Replayed deterministically by the receiver. |
| 7 | `BlockIntent` | shard → owner | start of N+1 | block pos, expected old state, new state, cause | Fluids, rails, player edits across seams. |
| 8 | `DamageIntent` | shard → owner | start of N+1 | target id, amount, type, knockback vector, source id | Hits on ghosts. |
| 9 | `TeleportIntent` | shard → owner (via directory) | start of N+1 | target id, destination, damage, cause | Pearls, commands. |
| 10 | `PlayerInput` | gateway → shard | start of the tick it is tagged for | player id, input seq, movement, actions | Client input. |
| 11 | `Cosmetic` | shard → neighbor | start of N+1 | sound or particle at pos | Forwarded to the receiver's players in range. |
| 12 | `Control` | coordinator ↔ shard | as specified | TickDone, Checkpoint(N), CheckpointDone, Heartbeat, Pause, Resume, ChunkFetch (read-only, outside the tick path) | Barriers and lifecycle. |

### Apply order at the start of a tick

Sort all inbound messages by `(kind rank, source actor id, seq, index in envelope)` and apply in that order. Kind rank follows the table: directory and routing first, then state (halo, ghosts, transfers), then events, then intents, then inputs, then cosmetics.

- State before actions means an intent aimed at an entity that just arrived by transfer finds it.
- Source actor id breaks ties, so the result never depends on arrival timing.

### Intent rules

- The owner validates every intent against current state. A `BlockIntent` carries the expected old state; if it no longer matches, the intent is dropped and counted (`intent_conflicts`).
- Two intents on the same block in the same tick: applied in sort order; the second one usually fails its expected-state check. This is the deterministic conflict rule.
- An intent aimed at an entity the receiver no longer owns is forwarded once using the forwarding pointer (section 9), then dropped with a counter if still unresolved.

### Two outboxes

```
Island outbox  ──► shard, after local barrier, same tick      (should stay empty)
Shard outbox   ──► neighbors / coordinator / gateway, next tick
```

- Island outbox entries mean B is too small somewhere. In debug builds, a nonzero count fails the run.
- Shard outbox size per link per tick is a key metric (`link_bytes_per_tick`); halo diffs dominate it.

### Why a one-tick seam delay is acceptable

Every cross-seam effect lands 50 ms late. Within one shard the same effect lands in the same tick. Players cannot perceive 50 ms at walking speed; tick-exact contraptions spanning a seam may behave differently than inside a shard, which is accepted and documented (section 10).

## 9. Ownership transfer: hysteresis, handoffs, ghosts, directory

An entity changes owner only when it is H = 8 blocks past a seam (or teleported), it moves as a whole group with its full state, and at every tick it has exactly one owner. Ghosts are the per-tick replicated cache of neighbor entities; they never need invalidation because owners push them every tick.

### Hysteresis

```
            Shard A              │ seam │             Shard B
   … A owns … ────────►──────┼──────┼──── H ────►┊ handoff to B
   … handoff to A ┊◄──── H ────┼──────┼──────◄──────── B owns …
                  └─────── hysteresis zone (2H = 16 blocks) ───────┘
```

- An owned entity inside the zone but across the seam is simulated by its owner using halo terrain. This is why W × 16 ≥ H + R.
- Cooldown: an entity (group) transferred less than 100 ticks ago does not transfer again unless forced. If it wanders beyond the halo edge during cooldown, force the transfer anyway (safety beats cooldown).
- For diagonal crossings near a corner, the destination is the shard that owns the entity's current position; hysteresis is measured per axis.

### Handoff protocol (lockstep, v1)

1. End of tick N, phase 8: owner A detects the group is past H (or a forced handoff is requested).
2. A serializes the full group state into `EntityTransfer` and removes the group from its world. A keeps a ghost and a forwarding pointer for 40 ticks.
3. If the group contains a player, A sends `RoutingChange{player, B, effective N+1}` to the gateway and notifies the coordinator, which broadcasts `DirectoryUpdate`.
4. Tick N+1, phase 2: B inserts the group into the chunk at its position and continues simulating from exactly the transferred state.
5. Because the neighbor barrier guarantees B applies the transfer before ticking N+1, there is no tick where the entity is owned by nobody or by both.

### Handoff protocol (multi-process, later)

Same steps, plus an acknowledgement: A marks the group `InTransit` and does not tick it; B replies `TransferAck`; A deletes on ack. If no ack arrives within the heartbeat timeout, the coordinator resolves ownership from the last checkpoint. The simulation implements this behind `--handoff=acked` so it can be tested with message loss.

### Full transferred state

Identity (id, kind), position, velocity, rotation, on-ground flag, fall distance, health, absorption, status effects with remaining ticks, AI state (current goal, target id, path remainder), inventory and equipment, cooldowns, passengers and vehicle ids, leash holder id, age (for despawn), RNG stream position, last input sequence number for players.

Missing any field is a bug the determinism test will catch: the reference run never transfers anything.

### Entity groups

- Root = the bottom vehicle. Members = passengers recursively, leashed entities, and a fishing hook's owner link is by id only (not a member).
- The group transfers when the root crosses H. Members standing on the other side are simply carried along.
- A group larger than 32 entities or wider than the halo is split at leashes (leash snaps), logged as `group_split`.

### Ghosts

- Each tick, a shard sends `GhostUpdate` for every owned entity inside a neighbor's halo, and a removal when one leaves the halo, dies or transfers.
- Receivers store ghosts in a separate map keyed by id, never in their chunks. Ghosts are not ticked.
- Ghosts are used for: sending neighboring entities to the receiver's players, AI targeting, collision checks against entities near the seam, and activating chunks around ghost players.
- Interaction with a ghost always becomes an intent to its owner (damage, leash, mount, trade).
- A ghost is at most 1 tick old and carries its tick number, so staleness is always known and bounded.

### Directory and forwarding

- The coordinator's directory tracks players and entities referenced across shards (pearl throwers, tamed animal owners, projectile shooters).
- Shards cache the directory locally and apply `DirectoryUpdate` in phase 2.
- Old owners keep a forwarding pointer (id → new owner) for 40 ticks. A message for an entity that left is forwarded once. After the TTL, messages are dropped and counted (`forward_dropped`).
- Messages to non-neighbor shards (long teleports, admin commands) are relayed by the coordinator and applied at the destination's next tick.

## 10. Special mechanics at seams

Every mechanic that crosses a seam reduces to one of three tools: an event replayed deterministically on both sides, an intent to the owner, or a handoff. Speed is the one real danger, handled by clamping and swept movement.

### Airborne entities

Ownership is by chunk column, bedrock to sky, so height changes nothing. A flying, falling or launched entity follows the normal hysteresis and handoff rules. Velocity and fall distance transfer, so a fall that starts in shard A deals correct damage when it ends in shard B.

### Explosions

1. The owner of the exploding entity computes the explosion with `(pos, power, seed)`, where `seed = hash(world_seed, tick, source_id)`.
2. It applies block destruction, damage and knockback only to blocks and entities it owns.
3. If the blast sphere (radius E = 8) reaches any neighbor-owned chunk, it sends one `ExplosionEvent` to that neighbor. Not one message per block.
4. The neighbor replays the same deterministic function at N+1 against its own blocks and entities, applying only to what it owns. Ray casts read the neighbor's halo copy of the source side.
5. The two crater halves match because the function, inputs and seed are identical. The test `explosion_seam_matches_reference` compares the crater to a reference run on a shard-less world, allowing the documented one-tick timing difference.
6. Chain reactions: TNT primed by an explosion on the other side is owned there and fuses normally.

### Fast movers (TNT launches, arrows, thrown items)

- Clamp every entity's velocity to V\_max = 4 blocks/tick after all forces. Log clamps (`velocity_clamped`).
- Swept movement: each tick, move along the segment from old to new position with collision checks. If the segment leaves the owner's readable area (owned + halo), stop at the edge and force a handoff with the remaining displacement and velocity.
- Projectiles use the same sweep for hit detection; a hit on a ghost becomes a `DamageIntent` plus a projectile removal or stick event.

### Ender pearls and teleports

1. Pearl is a projectile owned by the thrower's shard; it carries `owner_id`, which is registered in the directory as tracked.
2. Pearl flight crosses seams like any projectile.
3. On landing, the pearl's current owner sends `TeleportIntent{target: owner_id, dest, damage: 5}` to the thrower's owner (from its directory cache). The pearl is removed.
4. The thrower's owner validates (alive, online, not in a vehicle that forbids it), applies damage, then either moves the player locally or performs a forced handoff to the shard owning `dest`, skipping hysteresis and cooldown.
5. Thrower moved while the pearl flew: the old owner forwards the intent once (forwarding pointer). Thrower dead or offline: intent dropped, counted.
6. Destinations in a non-neighbor shard (commands) are relayed through the coordinator.

### Vehicles and rails

- Rails are ordinary blocks. Rail shape resolution reads neighbors through the halo; a shape change needed on the other side is a `BlockIntent`.
- A minecart with passengers is an entity group and transfers as one unit when the cart passes H.
- Rail speed (≈ 0.4 blocks/tick vanilla, higher with custom boosters) is far under V\_max, so no special case. Faster custom trains must stay under V\_max or the halo must be widened for rail corridors (config `halo_overrides`).

```
Tick N:     [cart+rider] ══════════│═══════════   A owns, cart nears seam
Tick N+k:   ════════════[cart+rider]═══H═══════   passes H → EntityTransfer (group)
Tick N+k+1: ══════════════│═[cart+rider]══════   B simulates, A holds a ghost
```

### Fluids (water and lava)

- Fluids step on a cadence: water every 5 ticks, lava every 30 ticks, one block per step.
- A flow step whose target block is neighbor-owned becomes a `BlockIntent{expected: air or flowing, new: fluid level}`. The receiver schedules its own follow-up flow.
- Result: fluid crosses the seam one tick later than it would inside a shard, invisible at a 5-tick cadence.

### Signals (redstone-like)

- Signals propagate up to 15 blocks per tick inside a shard. At a seam, the continuing signal becomes a `BlockIntent` on the first block across, adding 1 tick of delay.
- Documented rule: a signal crossing a seam arrives 1 tick late. Tick-exact circuits must not straddle seams. The sim test `signal_seam_delay_is_one_tick` locks this in.

### Mob AI and pathfinding

- Pathfinders may read halo terrain, so paths can extend up to the halo edge. A goal beyond the halo yields a partial path toward it; the path continues after the mob transfers.
- Targets may be ghosts. Attacks on ghosts are `DamageIntent`s.
- Mob spawning happens only in owned chunks; spawn caps count owned entities plus ghosts inside the player's spawn area to avoid double spawning at seams.

### Items, sounds, particles, weather

- Item entities are ordinary entities; pickup by a ghost player is an intent to the item's owner, which removes the item and sends the item stack to the player's owner as a follow-up intent.
- Sounds and particles near seams go as `Cosmetic` messages.
- Weather needs no messages at all (section 11).

## 11. Weather noise field

Weather is a pure function of (x, z, tick, seed), so every shard computes identical weather anywhere with zero messages, and storms cross seams naturally. Nothing about weather is stored or synchronized except the seed and the global tick.

### Fields

| Field | Range | Built from | Drives |
| --- | --- | --- | --- |
| `wind(t)` | direction 0–360°, speed 0–0.02 blocks/tick | 1-D noise over time | Advection of all other fields |
| `humidity(x,z,t)` | 0–1 | 3-D fBm, 4 octaves, base scale 2048 blocks | Clouds, rain |
| `instability(x,z,t)` | 0–1 | 3-D fBm, 3 octaves, base scale 1024 blocks | Thunder |
| `temperature(x,z,t)` | °C | biome base + season sine + day sine + small noise | Rain vs snow, crop growth |

### Advection and evolution

Sample every field at a position shifted against the accumulated wind, and use slow time as a third noise axis so storms also grow and fade:

```latex
h(x,z,t) = \mathrm{fBm}\left(\frac{x - W_x(t)}{s},\; \frac{z - W_z(t)}{s},\; \frac{t}{\tau}\right)
```

```latex
W_x(t) = \sum_{k=0}^{t} w(k)\cos\theta(k) \qquad W_z(t) = \sum_{k=0}^{t} w(k)\sin\theta(k)
```

W is a cumulative sum, so precompute it per tick once (it is global and cheap) or derive it in closed form from a smooth wind function. `s` is the field scale in blocks; `τ` (default 24,000 ticks, one Minecraft day) controls how fast storms change shape.

### Thresholds

| Condition | Weather |
| --- | --- |
| humidity < 0.60 | Clear |
| 0.60 ≤ humidity < 0.75 | Overcast |
| humidity ≥ 0.75 | Rain (snow if temperature < 0.15 °C-equivalent biome cutoff) |
| humidity ≥ 0.75 and instability ≥ 0.8 | Thunderstorm |

Rain intensity for clients = `clamp((humidity − 0.75) / 0.15, 0, 1)`, smoothed so it changes by at most 0.01 per tick per player.

### Evaluation cost

- Evaluate on a coarse lattice: one sample per 4 × 4 chunks (64 blocks), refreshed every 20 ticks, bilinear interpolation between samples.
- A shard caches the lattice points covering its area plus a one-point margin. Neighbors compute the same margin points independently and get the same values.
- Lightning strikes: per active chunk per tick, probability from instability, drawn from the chunk's deterministic RNG stream.

### What reads the weather

- Per player: rain and thunder intensity at the player's position, sent by the owning shard through the gateway.
- Per block: fire extinguishing, cauldron filling, crop growth modifiers, snow layering in cold biomes, all during random ticks.
- Per mob: spawn rules that depend on storms.

### Visual check

The sim exports a PNG per 200 ticks of the humidity field with shard seams drawn, so a person can see storms drift across seams unbroken (`weather_frames/`).

```
Tick 1000                         Tick 3000
. . ░ ░ ░ . . . . . . .           . . . . . . ░ ░ . . . .
. ░ ▒ ▓ ▒ ░ . . . . . .   wind →  . . . . . ░ ▒ ▓ ▒ ░ . .
. . ░ ▒ ░ . │ . . . . .           . . . . ░ ▒ ▓│▓ ▒ ░ . .
            seam                             crossed with no sync
```

## 12. Gateway and networking

One gateway owns every client connection and routes each player's input to the single shard that owns them; shards never talk to clients directly. All links, client and inter-shard, run through a network emulator that imposes Minecraft-like latency, jitter, bandwidth and loss.

### Gateway

```
 Bots ───► ┌────────────────────────────────┐
 Bots ───► │ tokio runtime (2–4 threads)         │──► Shard (0,0)
 Bots ───► │ • decode + validate packet framing  │──► Shard (1,0)
 Bots ───► │ • routing: player → shard          │──► …
           │ • per-player input buffer          │
 Bots ◄─── │ • outbound compression, batching    │◄── shard packets
           └────────────────────────────────┘
```

- No thread per player: async tasks on a tokio runtime (2–4 threads), real TCP on port 25565.
- Routing table `player_id → (shard, effective_tick)`. A `RoutingChange` takes effect at its tick; inputs tagged earlier still go to the old shard, inputs tagged at or after it go to the new one. Inputs arriving for a player in transit are buffered and flushed at the effective tick.
- Input tagging: the gateway stamps each input with the next tick the owning shard will start (`current_tick + 1`). Late inputs (tagged tick already started) roll to the following tick and are counted (`input_late`).
- The owning shard sends each player everything they see, including ghosts and halo blocks across the seam, so a client only ever hears from one shard.
- Chunk sending: when a player moves, the owner sends newly visible chunks within view distance (10). Chunks across the seam come from the halo when within 2 chunks, otherwise the owner requests them from the neighbor's I/O thread through a `ChunkFetch` control message (read-only snapshot, not in the tick path).

### Minecraft-like client traffic (approximate)

| Traffic | Rate / size | Notes |
| --- | --- | --- |
| Movement input | 20 packets/s, \~30 bytes | Every tick while moving. |
| Action input | 0–5 packets/s, \~20 bytes | Attack, use, place, break. |
| Entity updates out | \~10–50 bytes per visible moving entity per tick | Relative move packets. |
| Chunk data out | \~5–20 KB compressed per chunk | Burst when moving into new terrain. |
| Block changes out | \~15 bytes each |  |

### Network emulator

Every link is a profile applied per packet: `latency = base + jitter`, bandwidth cap with a token bucket, loss probability, and a reorder window. The transport above it restores order and retransmits, like TCP.

| Link class | Base one-way latency | Jitter | Bandwidth | Loss |
| --- | --- | --- | --- | --- |
| Client ↔ gateway (LAN) | 1 ms | 0.5 ms | 100 Mbit/s | 0% |
| Client ↔ gateway (good home) | 20 ms | 5 ms | 20 Mbit/s | 0.1% |
| Client ↔ gateway (bad home) | 75 ms | 30 ms | 5 Mbit/s | 1% |
| Gateway ↔ shard | 0.1 ms | 0.05 ms | 10 Gbit/s | 0% |
| Shard ↔ shard (same machine) | 0.02 ms | 0.01 ms | unlimited | 0% |
| Shard ↔ shard (same rack) | 0.2 ms | 0.1 ms | 10 Gbit/s | 0% |
| Shard ↔ shard (cross-region, stress only) | 15 ms | 5 ms | 1 Gbit/s | 0.01% |

Client mixes per scenario are set in section 17 (default 20% LAN, 60% good, 20% bad).

### Why round trips matter to the design

- Shard-to-shard latency lands directly on the neighbor barrier: every tick waits at least one one-way latency. At 0.2 ms it is negligible; at 15 ms it eats 30% of the budget. The cross-region profile exists to show where the design stops working.
- Client latency does not slow ticks, but it shapes when inputs arrive (late-input rate) and how far a bot's view of the world lags.

### Real networking, processes and ports (decided)

The simulation runs every actor as a separate OS process on real ports, with real TCP and real impairment between them, because the gateway and multi-process behavior are what most need testing. The in-process emulator above remains only for determinism runs.

| Process | Language | Count | Listens on |
| --- | --- | --- | --- |
| Gateway | Rust | 1 by default, `--gateways=N` for scale-out | 25565 + i (client, Minecraft's default port), 9000 + i (metrics) |
| Shard | Rust | 9 | 7100 + id (gateway links), 7200 + id (neighbor links), 9100 + id (metrics) |
| Coordinator | Rust | 1 | 7300 (control), 9300 (metrics) |
| Bot load generator | Rust | 1 per 250 bots | none; dials a gateway |
| Toxiproxy | External tool (not our code) | 1 | 8474 (API), 8000–8999 (one proxy listener per impaired link) |
| Postgres | — | 1 | 5432 |

**Links.** Every link is one TCP connection with length-prefixed frames and `TCP_NODELAY`. The lower actor id dials the higher; each side keeps a send buffer of unacknowledged envelopes by `seq`, so after a dropped connection the link reconnects and resumes without loss or duplicates. Heartbeats run on the same connection.

**Impairment.** The launcher routes every link through its own Toxiproxy listener and applies the link-class profile from the table above (latency, jitter, bandwidth, connection resets, timeouts). Toxiproxy acts on TCP streams, so it cannot drop or reorder individual packets; for real packet loss and reordering, `--impair=netem` runs actors in Linux network namespaces (or docker networks) with `tc netem` on each virtual link. Both are required: Toxiproxy for everyday runs and CI, netem for the loss scenarios.

**Wire formats.** Every link uses one Rust wire format from `sw-proto`: a frame header (magic, protocol version, kind, length) followed by a bincode body. The client-facing message set (gateway↔bot, gateway↔shard) is versioned separately from the internal one (shard↔shard, shard↔coordinator), so the client side can evolve, and later host the Minecraft codec, without touching shard internals.

**Client protocol seam.** Bots speak a simulation protocol shaped like Minecraft's: handshake, login and play states, keep-alives every 15 s with a 30 s timeout, a compression threshold, and numbered packet ids. The gateway's protocol layer is a Rust trait `ClientCodec` with `SimCodec` now and `MinecraftCodec` later, so applying this to Minecraft means writing a codec, not a new gateway.

**Multiple gateways.** Routing is per player, so gateways scale out: each gateway connects to every shard and routes only its own players; shards send each player's packets to that player's gateway. Scenario S15 runs 4 gateways with bots spread across them and kills one mid-run; its players reconnect to another gateway and resume at their shard.

**Run modes.**

- `--run=multiprocess` (default): real processes, real ports, impairment on. Used for every benchmark and all networking scenarios.
- `--run=inprocess`: all Rust actors in one process over the emulated link; the gateway process is replaced by an in-process stub that replays an input log. Used for determinism.
- Determinism bridge: in multi-process runs the gateway writes every tagged input to an input log; the in-process reference run replays that log, and world hashes are compared. This proves the real distributed run produced exactly the world the rules say it should.

**Launcher.** `sw up --profile busy --scenario S02` starts Postgres, Toxiproxy, the coordinator, 9 shards, the gateways and the bot processes, waits for health checks, applies link profiles and starts the clock; `sw down` stops everything. A supervisor restarts processes for crash tests (S13) and writes per-process logs and metrics to `runs/<run-id>/`. Everything also runs under `docker compose` for a clean, reproducible environment.

## 13. Persistence, datasets and checkpoints

Live world state never touches a database during a tick; it lives in memory, owned by shards. Stores exist for three jobs: loading the pre-generated world, saving dirty chunks in the background, and coordinated checkpoints that restore without duplicates.

### Stores

| Data | Store | Why |
| --- | --- | --- |
| Chunks (blocks, block entities, entities at rest) | Embedded KV per shard: RocksDB default, `redb` as a pure-Rust alternative behind a trait | No network hop, high write throughput, one writer per store. |
| Players, inventories, accounts | Postgres (docker compose), one transaction per shard per checkpoint | Small, cross-shard, needs real transactions. |
| Checkpoint manifests | JSON file per checkpoint + a `CURRENT` pointer written last | Atomic switch between checkpoints. |
| Metrics and traces | CSV + JSON lines in `runs/<run-id>/` | Plotting and comparison between runs. |

### Chunk encoding

- Key: 8-byte Morton (Z-order) code of the chunk position, so nearby chunks are nearby on disk and area loads are range scans.
- Value: versioned binary record: 24 palette-compressed sections (palette + packed indices, 4–8 bits per block like Minecraft), heightmaps, block entities, resting entities; compressed with zstd level 3.
- Target size: 5–20 KB compressed per chunk depending on terrain, similar to Minecraft.

### Synthetic world dataset (instead of real worldgen)

A generator writes a Minecraft-shaped world into the shard stores before any run:

- Terrain from 2-D fBm height noise plus 3-D noise caves; biomes from temperature and humidity noise; ores, water bodies, trees and villages-as-block-clusters for realistic palette diversity.
- Generated as one continuous world with one seed, then written to the store of the shard that owns each chunk. Seams match by construction.
- Sizes (approximate, to be measured by the generator ticket): full 4608² world ≈ 83k chunks ≈ 1–2 GB compressed. Option `--dataset=stress` doubles world size to 9216² (≈ 332k chunks, ≈ 4–8 GB) to test cold loads and disk pressure. Option `--dataset=tiny` (768²) for CI.
- The generator is parallel (rayon over region files) and deterministic: same seed, byte-identical output. It records a manifest with chunk count, total bytes and a hash.

### I/O thread

- Loads: keeps chunks within simulation distance + 2 of every owned or ghost player loaded. Requests are prioritised by distance to the nearest player.
- Missing chunk at island build (load not finished): entities in the adjacent active chunk are frozen for that tick (Minecraft behavior), counted as `chunk_not_ready`.
- Saves: dirty chunks are snapshotted (cloned) at phase 9 and written in the background. Unloading happens only between ticks, only for chunks inactive for 600 ticks and not in any footprint or halo.
- Optional disk latency injection (`disk_latency_ms`, `disk_iops_cap`) to model slow hosts.
- `ChunkFetch` requests from the owning shard (for view-distance chunks across a seam) are served from memory if loaded, else from the store, read-only, outside the tick path.

### Coordinated checkpoints

1. At tick N where N % interval == 0, the coordinator sends `Checkpoint(N)` down the tree barrier.
2. Each shard, at its phase 10 of tick N, stops before starting N+1.
3. It snapshots: all owned chunks and entities, its unapplied inbox (messages tagged N, including in-flight `EntityTransfer`s), forwarding pointers, RNG positions, and its directory cache.
4. The I/O thread writes chunks to the KV store under a checkpoint-versioned key prefix; players go to Postgres in one transaction.
5. The shard reports `CheckpointDone(N)` up the tree. When the root has all nine, it writes the manifest, then updates `CURRENT`.
6. Resume N+1.

Because in-flight transfers are saved as inbox messages, an entity mid-handoff restores exactly once. The test `checkpoint_mid_handoff_restores_once` forces a transfer at a checkpoint tick and verifies counts after restore.

### Recovery

- On start, read `CURRENT`, load every shard at tick N, re-inject saved inboxes, resume at N+1.
- After restore, a parallel run and a reference run started from the same checkpoint must produce equal hashes for 1,000 ticks.
- Crash simulation: kill a shard actor at a random tick; the coordinator pauses the world and restores all shards from the last checkpoint. Lost progress is at most one interval.

## 14. Hot spots and load balancing

The tick can never be faster than its heaviest island, so a crowd in one place is the design's main weakness; four techniques, applied in order, keep one island from stalling the world. The key metric is `max_island_share`: the heaviest island's share of the shard's total tick work.

### 1. Make one island fast

- Spatial grid per chunk: 4 × 4 cells of 4 × 4 blocks, entity ids per cell, rebuilt when entities move cells. Neighbor queries check at most 9 cells, never all entities.
- Structure-of-arrays for hot entity fields (positions, velocities, bounding boxes in separate `Vec`s per chunk) so movement loops read memory sequentially.
- Zero allocation in the tick loop: reuse buffers, arena-allocate per-tick scratch, measure with an allocation counter in tests.

### 2. Two-phase ticking inside an island

```
READ phase (parallel over entities, rayon)      WRITE phase (sequential, sorted)
  every entity reads the frozen island state      apply intents in EntityId order
  and emits an Intent:                            conflicts: lowest EntityId wins
    Move(to), Attack(target, dmg), Place(pos)     rejected intents counted
```

- Every entity reads the same snapshot, so results are independent of thread timing and deterministic.
- Enabled per island when its entity count exceeds `two_phase_threshold` (default 256). Reference mode uses the same two-phase logic sequentially so hashes still match.
- This changes semantics slightly (entities see last-tick state of each other). Both modes are defined as correct; the threshold is part of the world rules, not an optimization toggle, so reference runs use it too.

### 3. Checkerboard sub-ticking

```
  ┌───┬───┬───┬───┐   cells of 2 × 2 chunks (> 2r)
  │ 1 │ 2 │ 1 │ 2 │   pass 1: all cells “1” in parallel
  ├───┼───┼───┼───┤   pass 2: all cells “2” …
  │ 3 │ 4 │ 3 │ 4 │   4 passes, mini-barrier between passes
  └───┴───┴───┴───┘   same-colour cells never touch
```

- For huge islands dominated by block updates rather than entities (large fluid spreads, big farms). Entities moving between cells are queued to the end of the pass.
- Behind `checkerboard_threshold` (default 64 chunks). Reference mode runs the same passes sequentially.

### 4. Graceful degradation

- Entity activation range: mobs farther than 32 blocks from any player tick their AI every 4th tick (movement continues).
- Per-chunk entity cap (default 400 including items); excess items merge aggressively, excess mobs stop spawning.
- Tick budget guard: if a shard's p95 tick time exceeds 45 ms for 100 ticks, halve random tick speed and AI rate in its heaviest island until it recovers. Logged as `degradation_level`.

### Shard-level balancing

- Shared worker pool across all shards in one process (default), so an idle shard's cores serve a hot shard's islands.
- Placement: keep spawn and towns inside a shard, away from seams and especially four-shard corners. Scenario configs place towns explicitly.
- Brick layout variant and load-aware shard sizing are benchmark variants, not v1 defaults.

### Hot-spot metrics

| Metric | Meaning |
| --- | --- |
| `max_island_share` | Heaviest island's work ÷ shard work, per tick. Upper bound on speedup = 1 ÷ this. |
| `island_count` / `island_size_p50,p99` | Distribution of island sizes. |
| `pool_utilization` | Busy worker time ÷ (workers × phase 5 wall time). |
| `barrier_wait_us` by shard | Who is waiting on whom. The slowest shard has near-zero wait. |

## 15. Determinism and verification

The project's central test: with the same seed, config and input log, the parallel sharded run and the single-threaded reference run produce the same world hash at every checked tick. Any difference is a concurrency or ownership bug, found the tick it happens.

### Reference mode

- Same code path, same islands, same messages, same seam delays. Only scheduling differs: shards tick one after another in shard-id order, islands one after another in island order, all on one thread, with a zero-latency transport.
- The reference must include seams. Comparing against a shard-less world is a separate, looser test (section 10 explosions) because seam delays legitimately change timing.

### Sources of nondeterminism and their fixes

| Source | Fix |
| --- | --- |
| `HashMap` / `HashSet` iteration order | Never iterate them for world logic. Use `BTreeMap`, sorted `Vec`s, or sort keys first. Lint: a clippy `disallowed_methods` entry for iterating hash collections in `world`, `shard` and `islands` crates. |
| Shared RNG across threads | Counter-based RNG (e.g. Philox or `rand_chacha` seeded per use): `rng(world_seed, tick, stream_kind, id)`. Streams: per entity, per chunk (random ticks, lightning), per explosion. No global RNG. |
| Message arrival timing | Apply in the sort order of section 8, never arrival order. |
| Floating point | Same operations in the same order on every path; no fused multiply-add toggles; no parallel float reductions (sum in fixed order). Positions as `f64`. |
| Wall-clock time | Never read in world logic. Only the tick counter. |
| Timing-driven behavior (degradation, late inputs) | Decisions are made by the shard coordinator and written to the run's input log with their tick; reference mode replays the log instead of measuring. |
| Thread-count-dependent results | Island building and ordering depend only on world state; results must be identical at 1, 2, 8 and 32 workers (test matrix). |
| Bot behavior | Bots are driven by their own seeded RNG and see the world through the same delayed packets; for determinism tests, bot inputs are recorded to the input log in the first run and replayed in both compared runs. |

### World hash

- Walk owned chunks in `ChunkPos` order; hash section palettes and packed data, block entities, and entities in `EntityId` order (all fields of section 9's full state).
- Combine per-shard hashes in shard-id order. Also emit per-chunk hashes on mismatch to locate the first divergent chunk.
- Hash with a fast non-cryptographic 128-bit hash (xxh3). Computed every 20 ticks in tests, every 1,200 in benchmarks.

### Test layers

| Layer | Examples | Runs |
| --- | --- | --- |
| Unit | union-find, coordinate math, Morton codes, palette packing, noise functions, message sort order | every commit |
| Property | random active sets: islands never share a chunk; footprints of different islands never overlap; merge rule holds (proptest) | every commit |
| Scenario | each edge case in section 16 as a scripted scenario with asserted outcomes | every commit, tiny dataset |
| Determinism | parallel vs reference hash equality over 2,000 ticks for small profile; thread-count matrix | every commit |
| Soak | busy profile, 1 hour simulated, hash checks every 1,200 ticks, crash-restore twice | nightly |
| Benchmark | three profiles × scenarios, metrics to `runs/` | on demand |

### Runtime safety nets (debug builds)

- Ownership assertion on every chunk access: the chunk's `owner_island` tag must equal the current island id.
- Any island outbox entry fails the run.
- Entity census after every tick: total entities across shards = previous total + spawned − removed. A mismatch means a lost or duplicated entity.
- `loom` model tests for any hand-written synchronization (barriers, work queue) if not using rayon/std primitives.

## 16. Edge case catalog

Every row is a required scripted scenario test (ticket P9-T2) with the named assertion. Counting in-flight transfers, the entity census must hold in all of them.

| ID | Case | Risk | Handling | Assertion |
| --- | --- | --- | --- | --- |
| E01 | Entity paces back and forth on a seam | Handoff ping-pong | Hysteresis H = 8 + 100-tick cooldown | 0 transfers over 2,000 ticks of pacing within ±7 blocks |
| E02 | Entity stands exactly on x = 1536 | Ambiguous owner | Owner by `div_euclid`; hysteresis from current owner | Exactly one owner every tick |
| E03 | Entity crosses at a four-shard corner diagonally | Transfer to wrong shard or double transfer | Destination = owner of current position; per-axis hysteresis | One transfer, to the diagonal shard, census holds |
| E04 | TNT explodes 3 blocks from a seam | Mismatched crater halves | ExplosionEvent replay with shared seed | Crater equals shard-less reference; 1 event message |
| E05 | TNT launches a player across a seam | Lost velocity or fall distance | Full state transfer | Landing position and fall damage equal reference |
| E06 | Entity launched faster than V\_max | Skips past halo | Clamp + swept movement + forced handoff at readable edge | `velocity_clamped` > 0, no island outbox entries |
| E07 | Ender pearl thrown across a seam | Teleport lost or applied by wrong shard | TeleportIntent via directory, forced handoff | Thrower at landing spot at land tick + 2, damage 5 |
| E08 | Thrower changes shard while pearl flies | Intent to stale owner | Forwarding pointer (40 ticks) | Teleport still applied once |
| E09 | Thrower dies or disconnects before landing | Teleporting a dead player | Owner validates; drop | No teleport, `intent_dropped` = 1 |
| E10 | Minecart with rider crosses seam | Rider and cart split | Entity group transfer | Same tick ownership for both, smooth positions |
| E11 | Leashed mob follows player across seam | Leash across shards | Group membership; split >32 or wider than halo | Leash intact or `group_split` logged |
| E12 | Water source placed at seam | Flow stops at seam | BlockIntent on flow step | Flow pattern equals shard-less reference within 1 tick |
| E13 | Signal line crossing seam | Timing difference | Documented +1 tick | Arrival tick = reference + 1 |
| E14 | Two players on opposite sides break the same seam-adjacent block | Double break / duplicated drops | Only owner writes; intent expected-state check | One break, one drop, `intent_conflicts` = 1 |
| E15 | Player attacks a ghost mob | Double damage or none | DamageIntent to owner | Damage applied once, 1 tick later |
| E16 | Mob pathing toward target beyond halo | Pathfinder reads unknown terrain | Partial path to halo edge | Mob transfers and reaches target |
| E17 | Mob spawning near a seam | Double spawns | Cap counts owned + ghosts | Spawn count within cap across both shards |
| E18 | Item dropped on seam, picked by player on other side | Duplicated item | Pickup intent to item owner, stack sent as follow-up | Item count conserved |
| E19 | Handoff at a checkpoint tick | Duplicate or lost entity on restore | In-flight transfers saved in inbox | Census after restore equals before |
| E20 | Shard crashes mid-tick | Partial state | Coordinator pauses all, restores last checkpoint | Hash after restore equals checkpoint hash |
| E21 | Chunk not loaded when island needs it | Reading missing terrain | Freeze adjacent entities this tick | `chunk_not_ready` > 0, no panic |
| E22 | Island chain across a whole shard | One giant island | Two-phase / checkerboard | Tick time < budget in scenario `chain` busy profile |
| E23 | 300 players in one chunk | Single-thread bottleneck | Two-phase ticking, spatial grid, degradation | p95 tick < 50 ms at busy profile or degradation engaged |
| E24 | Player input arrives late | Input applied to wrong tick | Tagging rolls to next tick | `input_late` counted, no reordering of a player's inputs |
| E25 | Player input during own handoff | Input sent to old shard | Gateway buffers until effective tick | No input lost, none applied twice |
| E26 | Neighbor message delayed (15 ms link) | Barrier stall | Neighbor barrier waits | No hash mismatch; tick time rises as predicted |
| E27 | Packet loss / reorder on a link | Missing message | Transport retransmits and restores order; seq checks | 0 seq gaps at the application layer |
| E28 | Teleport command to a non-neighbor shard | Neighbor-only links | Coordinator relay | Player arrives, census holds |
| E29 | Entity reaches world border | Leaves world | Clamp at border | Position within \[0, 4608) |
| E30 | Explosion at a four-shard corner | Events to 3 neighbors | One ExplosionEvent per affected neighbor | 3 messages, crater equals reference |
| E31 | Weather at seam | Discontinuity | Pure function | Rain intensity continuous across seam (Δ < 0.01) |
| E32 | Degradation engaged in one shard | Nondeterminism | Decisions logged and replayed | Parallel and reference hashes equal |
| E33 | Entity id collision across shards | Two entities one id | Shard-prefixed ids | Ids unique over a soak run |
| E34 | Very long run (tick counter, RNG counters) | Overflow | u64 ticks; RNG keyed by tick | No panic at tick 2^32 + 1 (fast-forward test) |
| E35 | Group transfer of a vehicle with 2 passengers where one passenger is a player | Routing flips for one member only | RoutingChange for each player in the group | Both players' inputs reach new shard at effective tick |

## 17. Simulation specification

The simulation runs the real server architecture against bot players on a synthetic Minecraft-shaped world, at three configurable scale profiles, across sixteen scenarios. Every run writes metrics to `runs/<run-id>/` and a pass/fail summary against the criteria at the end of this section.

### Scale profiles

| Profile | Players | Hostile mobs | Passive mobs | Items | Projectiles (peak) | Vehicles | Total entities (approx.) | TNT / min | Block edits / s |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| small | 50 | 3,500 | 500 | 5,000 | 200 | 50 | \~10,000 | 5 | 100 |
| busy | 500 | 35,000 | 5,000 | 55,000 | 2,000 | 500 | \~100,000 | 50 | 1,000 |
| push | 2,000 | 150,000 | 25,000 | 300,000 | 10,000 | 2,000 | \~500,000 | 200 | 5,000 |

Mob counts follow the spawn caps in section 3 and will self-limit; the table is the target the spawner tunes toward. Items include long-lived drops from mining and farming, which are most of Minecraft's entity load in practice. Profiles are `profiles/*.toml` and every number is overridable.

### Reference hardware

Benchmarks record the machine (cores, RAM, disk). Target: a 16-core, 64 GB workstation with NVMe. The push profile is expected to exceed one machine's budget; the point is to measure where and why.

### Bot behavior models

| Model | Share | Behavior |
| --- | --- | --- |
| wanderer | 30% | Random walk with pauses, sprints 20% of the time, stays within 200 blocks of home. |
| builder | 20% | Stays near home, places or breaks 1 block/s, occasional water and lava placement. |
| miner | 15% | Digs down then along tunnels at 2 blocks/s, drops items. |
| fighter | 15% | Seeks the nearest hostile mob or flagged PvP player, melee and arrows, uses TNT at the scenario's rate. |
| traveler | 10% | Long straight trips across the map, rides minecarts when a rail line is near, throws ender pearls every \~2 min. |
| afk | 10% | Idle; still keeps chunks active. |

Bots receive the same delayed packets a real client would and act on their own view of the world, not on server state. Bots join and leave with a churn rate per scenario.

### World content

- Synthetic dataset from section 13, default 4608².
- Scenario-defined towns (block clusters with farms and animal pens), rail lines, and PvP zones.
- Scheduled block updates: farms (random ticks), fluids from builders, falling blocks from miners.

### Scenarios

| ID | Name | Setup | What it proves |
| --- | --- | --- | --- |
| S01 | spread | Players uniformly spread | Best-case parallelism, baseline numbers |
| S02 | towns | 3 towns, each inside a shard interior | Typical play; islands per town |
| S03 | town\_on\_seam | One town straddling an edge seam | Halo, ghost and intent traffic cost |
| S04 | corner\_town | One town on a four-shard corner | Worst-case seam traffic, 3-way events |
| S05 | crowd | 300 players in one chunk | E23; two-phase ticking and degradation |
| S06 | chain | Players in a line across a shard | E22; giant island from chaining |
| S07 | migration | Everyone walks to the map centre over 10 min | Island merges, middle-shard load |
| S08 | rail\_network | Rail loop crossing 4 seams, 50 carts | Vehicle group transfers |
| S09 | war | Two armies at a seam, heavy TNT, arrows, pearls | Explosions, fast movers, teleports under load |
| S10 | waterworks | Builders flood a valley across a seam | Fluid intents at scale |
| S11 | churn | 20% of players join/leave per minute | Chunk loading, routing churn |
| S12 | bad\_network | Clients 100% bad-home profile; shard links 15 ms | Barrier sensitivity, late inputs |
| S13 | crash\_restore | Kill a random shard every 10 min | Checkpoint and recovery correctness |
| S14 | cold\_start | Stress dataset, empty caches, disk latency 5 ms | Load pipeline and `chunk_not_ready` |
| S15 | multi\_gateway | 4 gateway processes, bots spread across them; one gateway killed mid-run | Gateway scale-out, reconnect and resume with no lost or duplicated inputs |
| S16 | packet\_loss | --impair=netem with 1% loss and reordering on every link; connection resets every 5 min | Link resume, seq integrity and barrier behavior under real packet faults |

Each scenario runs at all three profiles (48 combinations); `sim matrix` runs them all and writes a comparison table.

### Modes and flags

- `--mode=sharded|reference|single` (single = one shard covering the whole world, the vanilla-like baseline).
- `--barrier=neighbor|global`, `--handoff=lockstep|acked`, `--layout=grid|brick`, `--pool=shared|per_shard`, `--run=multiprocess|inprocess --impair=toxiproxy|netem|none --gateways=N`.
- `--record-inputs` / `--replay-inputs <file>` for determinism comparisons.
- `--ticks N`, `--seed S`, `--profile P`, `--scenario X`, `--dataset tiny|default|stress`.

### Metrics (per tick unless noted)

| Group | Metrics |
| --- | --- |
| Timing | `tick_ms` p50/p95/p99/max per shard and world; per-phase durations; `barrier_wait_us` |
| Parallelism | `island_count`, `island_size` distribution, `max_island_share`, `pool_utilization`, speedup vs `single` |
| Seams | messages and bytes per link by kind, `transfers`, `forced_transfers`, `intent_conflicts`, `forward_dropped`, ghost count |
| Correctness | world hash (periodic), entity census, island outbox entries, seq gaps |
| Clients | input late rate, chunk send bytes, per-bot perceived latency |
| Storage | chunks loaded/saved per s, `chunk_not_ready`, checkpoint duration, store size |
| Memory | RSS per shard, bytes per chunk in memory, allocations per tick |

Outputs: `metrics.csv`, `summary.json`, `weather_frames/`, and `islands_frames/` (a PNG per 200 ticks showing chunk ownership and island colours, seams drawn) so a person can watch islands form and merge.

### Success criteria

| Criterion | Target |
| --- | --- |
| Determinism | Equal hashes, sharded vs reference, every scenario at small profile, 2,000 ticks |
| Conservation | Entity census exact in every run |
| Seam correctness | All E01–E35 assertions pass |
| Small profile | p99 tick < 50 ms in every scenario |
| Busy profile | p95 tick < 50 ms in S01–S04, S07–S11; documented results for S05, S06, S12–S14 |
| Speedup | S01 busy: sharded ≥ 4× faster per tick than `single` on 16 cores |
| Recovery | S13: every restore hash-verified, census holds |
| Push profile | No target; report the first bottleneck (CPU, barrier, memory, links, disk) with evidence |

## 18. Worked simulations and the full loop

These two traces are the expected behavior the scenario tests E05 and E07 must reproduce, tick for tick (positions approximate). They also serve as a walkthrough of how every part works together.

### Trace 1: TNT launches a player across a seam

Setup: A owns x < 1536, B owns x ≥ 1536. Player P in A at x = 1533. Lit TNT in A at x = 1528. Handoff line for A → B is x ≥ 1544.

```
Tick 5000
  Map:  x 1528     1533   1536
            [TNT]    P     ║
  A: TNT fuse 1 → 0 next tick. P in island I3.
     P within 32 blocks of seam → GhostUpdate(P) → B
  B: stores ghost of P. TickDone(5000) both ways.

Tick 5001  explosion
  A: TNT explodes (power 4, seed 0x9F3A). Destroys A-owned blocks.
     P: damage, velocity (+1.8, +0.9, 0).
     Blast reaches B-owned x 1536–1537 → ExplosionEvent{1528, 4, 0x9F3A} → B
  A → gateway: explosion, block changes, P velocity (to P and A's nearby players)

Tick 5002
  B: replays ExplosionEvent on B-owned blocks → destroys x 1536–1537.
     HaloDiff → A. Block changes → gateway for B's players.
  A: P x ≈ 1534.8, rising

Tick 5003
  A: P x ≈ 1536.4, over B's land, still owned by A (hysteresis).
     A simulates P against its halo copy of B. GhostUpdate(P) → B.

Ticks 5004–5009: x ≈ 1537.9, 1539.3, 1540.5, 1541.7, 1542.7, 1543.6 (owner A)

Tick 5010  handoff
  A: P x ≈ 1544.5 ≥ 1544 → EntityTransfer{P, pos, vel, fall_distance 1.2, health 11, …} → B
     RoutingChange{P → B @ 5011} → gateway. Coordinator: DirectoryUpdate{P → B}.
  Gateway: buffers P's inputs tagged ≥ 5011 for B.

Tick 5011
  B: inserts P, continues its arc. A: P removed, kept as ghost + forwarding pointer.
  Gateway: P's inputs → B. The client saw nothing change.

Tick 5014  landing
  B: P lands x ≈ 1547; fall damage from the transferred fall distance.
```

### Trace 2: ender pearl, island merge, checkpoint

Setup: shard A, seam at x = 1536. Groups G1 near chunk (89,18) and G2 near (93,18); B = 1 so merge distance is 2 chunks. Player Q in G2 at x = 1500. Checkpoint every 40 ticks.

```
Tick 7000  islands
  Active (sorted): c0=(89,18) c1=(90,18) c2=(93,18)
  union c0–c1 (dx 1); c2 separate (dx 3, 4)
  I0={c0,c1} (G1)   I1={c2} (G2 + Q)   → two worker threads
  Q throws pearl E (owner Q, vel +1.5/tick). E tracked in directory.

Tick 7010  merge
  Active: (89,18) (90,18) (91,18) (95,18)
  (89)–(90)–(91) union; (95) separate (dx 4)
  I0={G1+G2+Q}   I1={pearl}   no special merge logic: rebuilt each tick

Tick 7024  E x ≈ 1536, over the seam, owned by A. GhostUpdate(E) → B.
Tick 7029  E x ≥ 1544 → EntityTransfer{E, owner Q} → B

Tick 7033  landing
  B: E hits ground at (1549, 64, 300). Directory: Q → A.
     TeleportIntent{Q, dest, damage 5} → A. E removed.

Tick 7034  forced handoff
  A: Q alive and online → 5 damage → EntityTransfer{Q at dest} → B (hysteresis skipped)
     RoutingChange{Q → B @ 7035}; DirectoryUpdate{Q → B}

Tick 7035  B: Q appears at landing spot. Gateway sends teleport packet.

Tick 7040  checkpoint
  Coordinator: Checkpoint(7040) down the tree.
  Every shard at its 7040 barrier: stop → snapshot chunks, entities, unapplied
  inbox (in-flight transfers), RNG and forwarding state → I/O writes →
  Postgres transaction → CheckpointDone up the tree → manifest → CURRENT → resume 7041.
```

### The full loop

```
          ┌──────────────────────────────────────────────────────┐
          ▼                                                      │
  ①  BOT CLIENT sends input (move, attack, place, throw)        │
  ②  NETWORK EMULATOR delays / drops / reorders; transport fixes │
  ③  GATEWAY decodes, tags tick, routes player → owning shard    │
  ④  SHARD INBOX for tick N (inputs + neighbor msgs tagged N−1)  │
  ⑤  APPLY INBOX in fixed order (directory → state → events →   │
        intents → inputs → cosmetics)                            │
  ⑥  BUILD ISLANDS: active set → sort → union-find → footprints  │
  ⑦  MOVE CHUNKS INTO ISLANDS (ownership moves, no copying)       │
  ⑧  PARALLEL TICK on shared pool, heaviest first:              │
        block updates → random ticks → entities (clamped, swept) │
        → interactions; outside writes → island outbox           │
  ⑨  LOCAL BARRIER                                              │
  ⑩  CHUNKS BACK; ISLAND OUTBOXES APPLIED                        │
  ⑪  CLASSIFY: handoffs past H │ intents & events │ halo diffs  │
        │ ghost updates │ client packets │ dirty chunks          │
  ⑫  SEND per link, then TickDone(N); packets → gateway;        │
        dirty chunks → I/O thread                                │
  ⑬  NEIGHBOR BARRIER: wait for every neighbor's TickDone(N)    │
        (checkpoint tick? → tree barrier + snapshot first)      │
  ⑭  GATEWAY → emulator → BOT CLIENTS see the result            │
          │                                                      │
          └──────────── tick N+1 ────────────────────────────────────────┘

  Alongside, never blocking the loop:
   • I/O thread per shard: loads ahead of players, writes dirty chunks, checkpoints
   • Coordinator: directory, heartbeats, tree barrier, relay
   • Weather: pure function of (x, z, tick, seed)
   • Metrics thread: per-tick timings → runs/<run-id>/
```

One trip around the loop is one tick: 50 ms, twenty times a second. Everything else in this design protects one property of step ⑧: every chunk has exactly one owner, so nothing needs a lock.

## 19. Repository layout and crates

One Cargo workspace, twelve Rust crates and one Rust binary that runs every process role, with dependencies flowing strictly downward so the world logic never depends on networking, storage or the simulation harness.

```
shardworld/
├─ Cargo.toml                 Rust workspace, shared lints, profile.release with lto = "thin"
├─ config/default.toml        every constant from section 3
├─ config/ports.toml          port plan from section 12
├─ profiles/{small,busy,push}.toml
├─ scenarios/S01_spread.toml … S16_packet_loss.toml
├─ docker-compose.yml         Postgres, Toxiproxy, all process roles
├─ scripts/netem/             namespace + tc netem setup for --impair=netem (Linux)
├─ DECISIONS.md               choices the design left open, one line each
├─ crates/
│  ├─ sw-core/        ids, coords, ChunkPos, Morton codes, config, RNG streams, time
│  ├─ sw-world/       Chunk, Section (palette), BlockState, Entity, groups, spatial grid, hashing
│  ├─ sw-rules/       gameplay: movement, collision, combat, explosions, fluids, signals, AI, spawning
│  ├─ sw-weather/     noise, fBm, wind, lattice cache
│  ├─ sw-islands/     active set, union-find, footprints, scheduling, two-phase, checkerboard
│  ├─ sw-proto/       message types, envelope, frame header, bincode; client and internal message sets
│  ├─ sw-net/         Transport trait, TcpLink (default), EmulatedLink, reconnect/resume, link profiles
│  ├─ sw-store/       ChunkStore trait, RocksDB and redb impls, Postgres player store, checkpoints
│  ├─ sw-shard/       shard role: inbox, tick pipeline, halo, ghosts, handoffs, I/O thread
│  ├─ sw-gateway/     gateway role: ClientCodec (SimCodec now, MinecraftCodec later), routing,
│  │                  input tagging and buffers, input log, multi-gateway support; also the
│  │                  in-process stub for --run=inprocess
│  ├─ sw-coord/       coordinator role: directory, tree barrier, checkpoints, heartbeats, relay
│  └─ sw-sim/         dataset generator, bot load generator, scenarios, metrics, frames, matrix
├─ bin/sw/            one binary, every role and tool:
│                     sw shard --id N | sw gateway --id N | sw coord | sw bots --count N
│                     sw gen-world | sw up | sw down | sw matrix | sw verify | sw replay | sw inspect
└─ tests/             cross-process scenario and determinism tests
```

### Dependency direction

```
sw-core ← sw-world ← sw-rules ← sw-islands ← sw-shard ← sw-sim ← bin/sw
   ↑         ↑                        ↑           ↑
sw-weather  sw-proto ← sw-net ──────────────┘   sw-gateway, sw-coord, sw-store
```

`sw-rules` must stay free of any knowledge of shards: it operates on an island's chunks through an `IslandView` trait that exposes owned chunks (read-write), halo and ghosts (read-only), and an outbox. The same code runs in sharded, reference and single modes.

### Key external crates

| Need | Crate |
| --- | --- |
| Parallelism | `rayon` |
| Async I/O | `tokio` |
| Serialization | `bincode` 2 or `rkyv` |
| Compression | `zstd` |
| Chunk store | `rocksdb`, `redb` |
| Postgres | `sqlx` or `tokio-postgres` |
| Hashing | `xxhash-rust` (xxh3) |
| RNG | `rand_chacha` (seekable) |
| Noise | hand-written OpenSimplex2 (for determinism control) or `noise` crate |
| Property tests | `proptest` |
| Concurrency model tests | `loom` |
| Metrics and images | `hdrhistogram`, `csv`, `serde_json`, `image` |
| CLI | `clap` |

### Coding rules

- `#![forbid(unsafe_code)]` in every crate except where a ticket explicitly allows it with a written reason.
- No `HashMap`/`HashSet` iteration in `sw-world`, `sw-rules`, `sw-islands`, `sw-shard` (clippy `disallowed_methods`).
- No wall-clock reads outside `sw-sim` metrics and the shard's pacing sleep.
- No allocation in the island tick hot path after warm-up (checked by a counting allocator in tests).

## 20. Projects, tickets and tasks

Fourteen projects, built in the order below; each ticket has tasks and one acceptance check, and a ticket is done only when its check passes in CI. Ticket ids are `P<project>-T<n>`; reference them in commit messages.

| Order | Project | Depends on | Outcome |
| --- | --- | --- | --- |
| 1 | P0 Foundations | — | Workspace, CI, config, core types |
| 2 | P1 World model and dataset | P0 | Chunks, entities, synthetic world on disk |
| 3 | P2 Rules (single-threaded) | P1 | Gameplay mechanics on one thread |
| 4 | P3 Islands and parallel tick | P2 | One shard ticking islands in parallel, hash-equal to reference |
| 5 | P4 Messages and network emulation | P0 | Protocol types, real TCP links, launcher, impairment |
| 6 | P5 Multi-shard seams | P3, P4 | Halo, ghosts, intents, events, handoffs |
| 7 | P6 Barriers and coordinator | P5 | Global then neighbor barrier, directory, relay |
| 8 | P7 Gateway and bots | P6 | Routing, input tagging, bot behaviors |
| 9 | P8 Persistence and checkpoints | P6 | Stores, I/O thread, checkpoints, recovery |
| 10 | P9 Determinism and edge-case suite | P5–P8 | E01–E35 scenario tests, determinism matrix |
| 11 | P10 Hot spots and performance | P9 | Two-phase, checkerboard, degradation, SoA |
| 12 | P11 Weather | P1 | Noise field, per-player rain, frames |
| 13 | P12 Benchmarks and reporting | P9–P11 | Profiles, scenarios, matrix, frames, report |
| 14 | P13 Multi-process hardening | P12 | Fault campaign and acked handoffs across real processes |

### P0 — Foundations

#### P0-T1 Workspace and CI

- [ ] Create the workspace and all twelve crates from section 19 with empty `lib.rs` files and the dependency graph wired.
- [ ] Shared lints: `forbid(unsafe_code)`, clippy pedantic subset, `disallowed_methods` for hash-collection iteration in the four world crates.
- [ ] CI: fmt, clippy, test (debug and release), `cargo deny` for licenses.
- [ ] `DECISIONS.md` with a template line.

**Acceptance:** CI green on an empty workspace; a deliberate `HashMap` iteration in `sw-world` fails clippy.

#### P0-T2 Config system

- [ ] `Config` struct covering every value in section 3, loaded from `config/default.toml`, overridable by profile, scenario and CLI flags (in that order).
- [ ] Derived values (R, B, W, merge distance) computed once with startup validation: W × 16 ≥ H + R, shard size a multiple of 32 chunks, world a multiple of shard size.
- [ ] Print the effective config at startup and write it to the run folder.

**Acceptance:** Invalid configs (halo too small, misaligned shard) fail with a clear message; unit tests for each validation.

#### P0-T3 Core types

- [ ] `ChunkPos`, `BlockPos`, `ShardId`, `EntityId` (shard-prefixed), `Tick(u64)`.
- [ ] Coordinate math with `div_euclid` / `rem_euclid`: block → chunk → shard → region file; grid and brick layouts.
- [ ] Morton encode/decode for `ChunkPos`.
- [ ] Counter-based RNG streams: `rng(seed, tick, stream_kind, id)`.

**Acceptance:** Property tests: coordinate round trips, Morton round trips, locality (neighbors differ in low bits), RNG streams reproducible and independent.

### P1 — World model and dataset

#### P1-T1 Chunks and sections

- [ ] `BlockState` registry with about 60 states (air, stone variants, dirt, grass, water levels 0–7, lava levels, sand, gravel, ores, logs, leaves, planks, rails with shapes, TNT, signal wire with power 0–15, farmland, crops with ages).
- [ ] `Section` with palette and packed indices (4–8 bits, grow on demand), get/set, count non-air.
- [ ] `Chunk` with 24 sections, heightmap, block entities, scheduled updates, entity list.

**Acceptance:** Set/get property tests; memory per section measured and logged; palette grows from 4 to 8 bits correctly.

#### P1-T2 Entities and groups

- [ ] `Entity` with the full state of section 9 and kinds: Player, Zombie, Skeleton, Cow, Sheep, Item, Arrow, Pearl, PrimedTnt, Minecart, FallingBlock.
- [ ] Groups: vehicle root, passengers, leash links; group traversal in id order.
- [ ] Per-chunk spatial grid (4 × 4 cells).

**Acceptance:** Group traversal deterministic; spatial query returns the same set as brute force (property test).

#### P1-T3 World hash

- [ ] xxh3 hash over chunks in order and entities in id order, per shard and combined.
- [ ] Per-chunk hash dump for diffing two runs; `sw inspect diff` prints the first divergent chunk and entity.

**Acceptance:** Hash stable across process runs; changing any single field changes the hash.

#### P1-T4 Synthetic world generator

- [ ] Height fBm, 3-D cave noise, biome noise, water level, ores, trees, towns as block clusters, rail lines from scenario files.
- [ ] Chunk serialization (versioned binary + zstd); target 5–20 KB per chunk.
- [ ] `sw gen-world --seed --dataset tiny|default|stress` writing each chunk to its owning shard's store (depends on P8-T1's `ChunkStore`; use a temporary file-per-region store until then).
- [ ] Manifest with chunk count, bytes, hash, generation time.

**Acceptance:** Same seed → byte-identical dataset; default dataset generated and its size recorded in `DECISIONS.md`.

### P2 — Rules (single-threaded)

All rules operate through `IslandView` (owned chunks read-write; halo and ghosts read-only; outbox). In this project the view is the whole world on one thread.

#### P2-T1 IslandView trait and movement

- [ ] `IslandView` trait with block get/set, entity access, halo reads, outbox push.
- [ ] AABB collision against blocks, gravity, drag, jumping, sprinting; velocity clamp to V\_max; swept movement.
- [ ] Chunk crossing queue applied at the end of the tick.

**Acceptance:** Falling, walking into walls and step-up behave as specified; clamp counter increments on over-speed.

#### P2-T2 Combat, projectiles, items

- [ ] Melee with cooldown and knockback; health, death, drops.
- [ ] Arrows and pearls with swept hit detection; pearl landing teleports its owner (local only for now).
- [ ] Items: pickup, merge within 0.5 blocks, 6000-tick despawn.

**Acceptance:** Scripted duel and pearl test produce expected health and positions.

#### P2-T3 Explosions

- [ ] Deterministic explosion function `(pos, power, seed)` with ray casts, block resistance, entity damage and knockback, returning effects filtered by an ownership predicate.
- [ ] Primed TNT with fuse; chain reactions.

**Acceptance:** Same inputs → same crater; filtering by two ownership predicates and unioning equals the unfiltered result.

#### P2-T4 Block updates: fluids, falling blocks, signals, random ticks

- [ ] Scheduled update queue ordered by (tick, block pos, seq).
- [ ] Water (5-tick cadence) and lava (30-tick cadence) spread with levels; sand and gravel fall.
- [ ] Signal wire up to 15 blocks per tick; TNT ignition by signal.
- [ ] Random ticks: crops, fire spread and burnout, leaf decay.

**Acceptance:** Flood-fill and signal scripted tests match expected block states at chosen ticks.

#### P2-T5 Mob AI and spawning

- [ ] Simple goal AI: wander, flee, chase target, attack; A\* pathfinding over the readable area with a node budget.
- [ ] Spawner honoring caps per player area; despawn rules.
- [ ] Activation range: AI every 4th tick beyond 32 blocks from players.

**Acceptance:** Mob population stabilizes near caps in a 10-minute single-thread run; pathfinding respects node budget.

### P3 — Islands and parallel tick (one shard)

In this project the whole world is a single shard (`--mode=single`). The goal is a parallel tick that is hash-equal to its own reference run.

#### P3-T1 Active set

- [ ] Compute active chunks: simulation distance around players, scheduled updates, awake entities.
- [ ] Metrics: active chunk count, active per player.

**Acceptance:** Unit tests for each activation reason; frozen entities outside the set do not move.

#### P3-T2 Union-find island builder

- [ ] Sorted node ids, half-window neighbor scan over (4B+1)², path halving, union by size.
- [ ] Deterministic island numbering; footprints expanded by B and clipped to owned area.
- [ ] Weights and heaviest-first ordering.
- [ ] Benchmark `island_build_us` for 1k, 10k, 50k active chunks.

**Acceptance:** Property tests: no chunk in two islands; any two active chunks within 2B share an island; different islands' footprints are disjoint; numbering identical regardless of input order.

#### P3-T3 Ownership move and IslandView implementation

- [ ] Move footprint chunks from the shard's `BTreeMap` into islands and back.
- [ ] `IslandView` over an island: owned chunks, empty halo for now, island outbox.
- [ ] Debug ownership tag on each chunk checked on every access.

**Acceptance:** A run with ownership assertions on completes 10,000 ticks with zero violations and zero island outbox entries.

#### P3-T4 Parallel tick and reference mode

- [ ] Phase 5 on a rayon pool (`par_iter_mut` over islands sorted by weight); local barrier = scope end.
- [ ] Reference mode: same islands ticked sequentially.
- [ ] Island outbox application in island order.
- [ ] Worker count configurable; test matrix 1, 2, 8, 32.

**Acceptance:** Parallel and reference hashes equal every 20 ticks for 2,000 ticks with scripted players; identical across worker counts.

#### P3-T5 Tick pacing and phase metrics

- [ ] 50 ms pacing, overrun policy (no catch-up).
- [ ] Per-phase timings to metrics; `islands_frames/` PNG export every 200 ticks.

**Acceptance:** Frames show islands forming and merging as scripted players approach each other.

### P4 — Messages and network emulation

#### P4-T1 Protocol types

- [ ] All twelve message kinds of section 8 with serde + binary serialization; envelope with seq.
- [ ] Canonical sort order `(kind rank, source, seq, index)`.
- [ ] Size accounting per kind.

**Acceptance:** Round-trip property tests; sort order unit tests; serialized sizes logged for a sample of each kind.

#### P4-T2 Transport trait and emulated links

- [ ] `Transport` trait: send envelope, receive in order, per-link stats.
- [ ] `EmulatedLink`: latency + jitter, token-bucket bandwidth, loss, reorder window, driven by a timer wheel thread; reliable ordered delivery restored by a sequence/ack layer.
- [ ] Link profiles from section 12 loaded from config.

**Acceptance:** Measured latency distribution matches profile within 5%; with 1% loss and reordering, the application sees every envelope exactly once and in order.

#### P4-T3 Actor harness

- [ ] Actor runtime: each actor has an inbox, runs on its own thread(s), and communicates only via `Transport`.
- [ ] Actor ids and link topology built from the shard layout (grid or brick), plus gateway and coordinator links.

**Acceptance:** A ping-pong test across all links reports per-link round trips matching their profiles.

#### P4-T4 Real TCP links, processes and launcher

- [ ] `TcpLink`: length-prefixed frames, `TCP_NODELAY`, lower actor id dials, per-link send buffer of unacknowledged envelopes, reconnect and resume by `seq`, heartbeats on the same connection.
- [ ] Frame header (magic, version, kind, length); client-facing and internal message sets versioned separately.
- [ ] Port plan from section 12 in `config/ports.toml`; every role runs as its own OS process from the single `sw` binary.
- [ ] `sw up` / `sw down` launcher with health checks and a supervisor that can kill and restart processes; per-process logs and metrics endpoints; `docker compose` equivalent.
- [ ] Toxiproxy integration: one listener per link, link-class profiles applied at startup and changeable mid-run.
- [ ] `--impair=netem`: network namespaces with `tc netem` per virtual link for real packet loss and reordering (Linux only).

**Acceptance:** `sw up` starts coordinator, 9 shards and a gateway as separate processes; measured per-link round trips match their profiles within 10%; dropping and restoring a connection mid-run loses and duplicates nothing (seq audit on both sides).

### P5 — Multi-shard seams

#### P5-T1 Shard actor and world partition

- [ ] Shard actor owning its chunk range; world loaded from the dataset per shard.
- [ ] `--mode=sharded` with 3 × 3 shards; islands clipped at seams.

**Acceptance:** With no players near seams, sharded and reference hashes match for 2,000 ticks.

#### P5-T2 Halo

- [ ] Border band tracking (dirty chunks within W of each seam, including diagonal corner patches).
- [ ] `HaloDiff` send and apply; halo storage read-only in `IslandView`.
- [ ] Startup: full halo exchange before tick 1.

**Acceptance:** After every tick, a shard's halo equals the neighbor's border band as of the previous tick (debug comparison).

#### P5-T3 Ghosts

- [ ] `GhostUpdate` for owned entities inside each neighbor's halo, with removals.
- [ ] Ghost map, exposed read-only; used by targeting, collision, activation around ghost players.

**Acceptance:** Ghost set equals the neighbor's owned entities in that region, one tick old, in every tick of a seam-walking test.

#### P5-T4 Intents and events

- [ ] `BlockIntent` with expected-state check; `DamageIntent`; `Cosmetic`.
- [ ] `ExplosionEvent` emission when a blast reaches neighbor land; replay with the shared function filtered to owned blocks.
- [ ] Fluid and signal steps crossing seams become intents.

**Acceptance:** E04, E12, E13, E14, E15, E30 pass.

#### P5-T5 Handoffs

- [ ] Hysteresis detection per axis, cooldown, forced handoff for readable-edge overflow.
- [ ] Full-state `EntityTransfer` for groups; ghost + forwarding pointer at the old owner.
- [ ] `RoutingChange` for each player in a transferred group.

**Acceptance:** E01, E02, E03, E05, E06, E10, E11, E35 pass; entity census exact.

### P6 — Barriers and coordinator

Until P6-T1 lands, P5 runs shards with a simple in-process global step: all shards finish tick N before any starts N+1.

#### P6-T1 Coordinator and tree barrier

- [ ] Coordinator actor with the tree of section 7 (root → middle → edges → corners).
- [ ] `--barrier=global`: every tick passes the tree barrier.
- [ ] Pause, resume and stop commands through the tree.

**Acceptance:** Global mode hash-equal to reference; message count per tick = 2 × (shards − 1) + 2.

#### P6-T2 Neighbor barrier

- [ ] `TickDone(N)` per link after the tick's envelope; start N+1 only with all neighbors' `TickDone(N)`.
- [ ] Drift tracking per shard pair; assert neighbor drift ≤ 1 and pair drift ≤ hop distance.
- [ ] Barrier wait metrics per shard and per neighbor.

**Acceptance:** Neighbor mode hash-equal to reference; injecting a 40 ms stall into one shard shows the predicted wait pattern in metrics; E26 passes.

#### P6-T3 Directory and relay

- [ ] Directory of players and tracked entities; `DirectoryUpdate` broadcast; shard-local cache.
- [ ] Forwarding pointers with TTL at old owners.
- [ ] Coordinator relay for non-neighbor messages.

**Acceptance:** E07, E08, E09, E28 pass.

#### P6-T4 Heartbeats and failure detection

- [ ] 1 s heartbeats per link; 2 s silence declares failure; coordinator pauses the world.
- [ ] Fault injection: kill a shard actor at a chosen tick.

**Acceptance:** Killing a shard pauses all others within 2.5 s with a clear log line (recovery arrives in P8).

### P7 — Gateway and bots

#### P7-T1 Gateway process

- [ ] `sw gateway --id N`: tokio listener on 25565 + N, one task per connection, `ClientCodec` trait with `SimCodec` (handshake, login, play states, keep-alives, compression threshold, packet ids).
- [ ] Shard links over `TcpLink`; routing table with effective ticks; input tagging `current_tick + 1`, late rollover, buffering across `RoutingChange`.
- [ ] Input log for the determinism bridge; metrics endpoint.
- [ ] Multiple gateways: each owns its players' connections; shards send each player's packets to that player's gateway; players of a dead gateway reconnect to another and resume at their shard.
- [ ] Fuzz the codec (`cargo fuzz`) and property-test framing.

**Acceptance:** E24 and E25 pass across processes; S15 passes; no input lost or duplicated in a 10,000-tick handoff-heavy run, audited against the input log.

#### P7-T2 Client packet model

- [ ] Outbound packets per section 12 (entity moves, block changes, chunk data, weather, health), sized realistically.
- [ ] Chunk sending within view distance; `ChunkFetch` for chunks across seams beyond the halo.
- [ ] Per-bot bandwidth accounting.

**Acceptance:** Chunk bytes per player in a travel test are within the section 12 ranges; bandwidth caps on bad links delay chunk arrival as expected.

#### P7-T3 Bot behaviors

- [ ] The six behavior models of section 17 with shares from the profile.
- [ ] Bots act only on their own delayed view of the world.
- [ ] Churn: join and leave at scenario rates.
- [ ] Input recording and replay (`--record-inputs`, `--replay-inputs`).

**Acceptance:** Small profile runs 30 simulated minutes with realistic activity (edits/s, TNT/min, pearls/min within 20% of profile targets).

### P8 — Persistence and checkpoints

#### P8-T1 Chunk stores

- [ ] `ChunkStore` trait; RocksDB implementation (default) and redb implementation.
- [ ] Morton keys, versioned records, zstd.
- [ ] Store microbenchmarks: random read, range scan of a 17 × 17 area, write throughput.

**Acceptance:** Both stores pass the same test suite; benchmark results recorded in `DECISIONS.md` with the chosen default.

#### P8-T2 I/O thread

- [ ] Priority load queue by player distance; loads for simulation distance + 2.
- [ ] Dirty chunk snapshot at phase 9 and background write; unload after 600 inactive ticks outside footprints and halos.
- [ ] Disk latency and IOPS injection.
- [ ] Freeze rule for missing chunks.

**Acceptance:** E21 passes; S14 cold start completes with bounded `chunk_not_ready` and no panics.

#### P8-T3 Player store

- [ ] Postgres via docker compose; schema for players, inventories, positions, last shard.
- [ ] One transaction per shard per checkpoint; in-memory mock for CI.

**Acceptance:** Player records survive restart; mock and Postgres pass the same tests.

#### P8-T4 Coordinated checkpoints and recovery

- [ ] Checkpoint protocol of section 13 through the tree barrier, including unapplied inbox and RNG and forwarding state.
- [ ] Manifest and `CURRENT` pointer written last.
- [ ] Restore: load all shards at N, re-inject inboxes, resume N+1.
- [ ] Crash recovery wired to P6-T4 failure detection.

**Acceptance:** E19 and E20 pass; S13 runs 1 hour with six crashes, every restore hash-verified, census exact.

### P9 — Determinism and edge-case suite

#### P9-T1 Determinism harness

- [ ] `sw verify`: run sharded and reference from the same seed and input log, compare hashes every 20 ticks, print the first divergent chunk and entity on mismatch.
- [ ] Worker-count matrix (1, 2, 8, 32) and barrier-mode matrix (global, neighbor).
- [ ] Degradation and late-input decisions written to and replayed from the input log (E32).

**Acceptance:** Every scenario at small profile is hash-equal for 2,000 ticks across the full matrix.

#### P9-T2 Scripted scenario framework and E01–E35

- [ ] Scenario DSL (TOML): place entities and blocks, script bot actions at ticks, assert conditions at ticks.
- [ ] One scenario file per edge case in section 16 with its assertion.
- [ ] Entity census check after every tick in all scenario tests.

**Acceptance:** All 35 edge-case scenarios pass in CI on the tiny dataset.

#### P9-T3 Invariant checks and soak

- [ ] Debug invariants: ownership tags, island outbox empty, seq gaps, halo equality, ghost equality.
- [ ] Nightly soak: busy profile, 1 simulated hour, S13 crashes, hashes every 1,200 ticks.
- [ ] Fast-forward overflow test for E34.

**Acceptance:** Nightly soak green for 7 consecutive nights.

### P10 — Hot spots and performance

#### P10-T1 Single-island speed

- [ ] Structure-of-arrays for hot entity fields; spatial grid everywhere neighbor queries happen.
- [ ] Zero-allocation hot path verified by a counting allocator.
- [ ] Profiling guide in `docs/profiling.md` (perf or samply, flamegraphs).

**Acceptance:** S05 crowd at small profile: tick time reduced by at least 30% versus P3 baseline, recorded.

#### P10-T2 Two-phase ticking

- [ ] Read phase in parallel producing intents; write phase sorted by entity id with lowest-id-wins conflicts.
- [ ] `two_phase_threshold` as a world rule used by both modes.

**Acceptance:** Hash-equal to reference; S05 busy p95 below the P10-T1 result.

#### P10-T3 Checkerboard sub-ticking

- [ ] 2 × 2-chunk cells, 4 colors, mini-barriers; entities crossing cells queued.
- [ ] `checkerboard_threshold` as a world rule.

**Acceptance:** Hash-equal to reference; S10 waterworks busy shows parallel speedup inside the flooded island.

#### P10-T4 Degradation and shard-level balancing

- [ ] Activation range, per-chunk entity caps, tick budget guard with logged decisions.
- [ ] Shared vs per-shard pool comparison; brick layout variant.

**Acceptance:** E23 passes; a comparison table (grid vs brick, shared vs per-shard) for S04 and S07 at busy profile in the report.

### P11 — Weather

#### P11-T1 Noise field

- [ ] Deterministic OpenSimplex2 and fBm; wind series; advection and time evolution.
- [ ] Coarse lattice cache per shard with margin; bilinear interpolation.

**Acceptance:** Two shards compute identical lattice values at shared points; E31 passes.

#### P11-T2 Weather effects

- [ ] Per-player rain and thunder intensity with smoothing, sent via gateway.
- [ ] Random-tick effects: fire extinguish, crops, snow layers; lightning from instability.
- [ ] `weather_frames/` PNG export with seams drawn.

**Acceptance:** Frames show storms crossing seams without discontinuity; lightning counts deterministic.

### P12 — Benchmarks and reporting

#### P12-T1 Profiles and scenario files

- [ ] `profiles/small|busy|push.toml` and `scenarios/S01–S14.toml` per section 17.
- [ ] Spawner tuning so entity counts approach profile targets.

**Acceptance:** Each profile reaches within 15% of its entity targets in S01 after warm-up.

#### P12-T2 Matrix runner

- [ ] `sw matrix`: all scenarios × profiles × chosen modes; resumable; one folder per run.
- [ ] `single` baseline for speedup numbers.

**Acceptance:** Full matrix completes unattended; summary table generated.

#### P12-T3 Report

- [ ] `sw report` builds `REPORT.md` with the success criteria table (section 17), per-scenario charts (tick p50/p95/p99, barrier wait, max island share, link bytes), and the first bottleneck for push profile with evidence.
- [ ] Island and weather frame strips per scenario.

**Acceptance:** Report generated from a matrix run with every success criterion marked pass, fail or documented.

### P13 — Multi-process hardening

#### P13-T1 Fault campaign

- [ ] Scripted fault matrix: kill each process role (shard, gateway, coordinator, bot generator, Postgres) at random ticks; partition one shard from one neighbor; throttle one shard's CPU (cgroups).
- [ ] Coordinator restart from checkpoint documented as the v1 failover plan.
- [ ] Recovery-time metrics per fault type.

**Acceptance:** Every fault ends in seamless continuation or a hash-verified restore; entity census exact; report lists recovery times.

#### P13-T2 Acked handoffs

- [ ] `InTransit` state, `TransferAck`, timeout resolution via last checkpoint.
- [ ] Loss injection on TCP (proxy that drops connections).

**Acceptance:** E05, E07, E10 pass with `--handoff=acked` under connection drops; census exact.

## 21. Milestones, acceptance and open questions

Six milestones, each a runnable, demonstrable system; the design is proven when M5's report meets the section 17 success criteria. Open questions below must be implemented behind flags or decided in `DECISIONS.md`, never silently.

### Milestones

| Milestone | Projects | Demo |
| --- | --- | --- |
| M1 World on disk | P0, P1 | Generate the default dataset; inspect chunks and hashes from the CLI. |
| M2 One shard, parallel | P2, P3 | Single-shard world with scripted players; islands frames show merging; parallel = reference hash. |
| M3 Nine shards, seams | P4, P5, P6 | 3 × 3 shard processes over real TCP with neighbor barrier; TNT launch and pearl traces (section 18) reproduce tick for tick. |
| M4 Living server | P7, P8, P11 | Bots at small profile with weather, checkpoints and crash recovery for 1 hour. |
| M5 Proven | P9, P10, P12 | Full edge-case suite green; matrix run and `REPORT.md` against success criteria. |
| M6 Hardened | P13 | Fault campaign passes: process kills, partitions and packet loss across real processes, with acked handoffs. |

### Definition of done for the whole plan

- [ ] All 35 edge-case scenarios pass.
- [ ] Sharded vs reference hash equality across every scenario at small profile, all worker counts and barrier modes.
- [ ] Entity census exact in every run, including crash restores.
- [ ] `REPORT.md` shows small profile under budget everywhere, busy profile results against targets, and the push profile's first bottleneck with evidence.

### Decisions

- **DECIDED** Everything we write is Rust, including the gateway. One toolchain, shared message types in `sw-proto`, one binary for every role.
- **DECIDED** Real networking from M3 onward: every role is its own OS process on its own ports over real TCP, with Toxiproxy (stream faults) and netem (packet faults) impairment. The in-process mode exists only for determinism runs, fed by the gateway's input log.
- **DECIDED** Gateways scale out (`--gateways=N`) and are tested with kills (S15).
- **DECIDED** The client protocol sits behind the `ClientCodec` trait, so Minecraft support is a new codec, not a new gateway.

### Open questions

- **OPEN** Two-phase ticking changes semantics above a threshold. Is a world rule that depends on crowd size acceptable for gameplay, or should two-phase apply everywhere? Implement the threshold; report both at 0 and 256.
- **OPEN** Cross-seam signal delay (+1 tick). Acceptable as documented, or should seams be forbidden to carry signals (block placement rule)? Default: allowed with delay.
- **OPEN** Neighbor barrier vs global barrier in production. Measure both in S07 and S12 before choosing.
- **OPEN** RocksDB vs redb as default chunk store. Decide from P8-T1 benchmarks.
- **OPEN** Brick layout. Decide from P10-T4 comparisons.
- **OPEN** Ghost update frequency for distant, slow entities (every tick vs every 4 ticks with interpolation). Default every tick; measure link bytes.

### Not in this plan (future work)

- A MinecraftCodec for the gateway, pinned to one Minecraft version, replacing bots with real clients. Expect real work here beyond bug fixing: matching client movement physics for validation, encoding chunks in Minecraft's format, and resource-pack items.
- Loading real pre-generated `.mca` region files from a Java server with a worldgen mod, replacing the synthetic generator.
- Custom weapons via server rules plus a resource pack; client movement validation (matching client physics, anti-cheat).
- Incremental islands and independent (non-lockstep) region ticking.
- Multi-machine deployment.
