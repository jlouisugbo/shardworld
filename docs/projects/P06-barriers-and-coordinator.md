# P6 — Barriers and coordinator (sw-coord, sw-shard actor)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 7 (barriers, timing
> policy, heartbeats), 9 (directory and forwarding), 10 (teleports), 12 (processes), 16
> (E07–E09, E26, E28), 20 (P6).
> Depends on: **P5** (Shard step machine, LocalCluster) and **P4** (links, TCP, launcher).
> Run as ONE agent, tickets in order.

## What this project is for

P5 ran every shard in lockstep with an in-process global step. P6 makes shards independent
actors that decide *by themselves* when they may start the next tick: with the **neighbor
barrier** (start N+1 once every neighbor declared N done) or the **tree barrier** (a global
barrier through a reporting tree rooted at the coordinator). It builds the real
**coordinator** actor — entity directory, message relay between non-neighbor shards,
pause/resume/stop, heartbeats and failure detection — and the **shard actor** that wraps
`Shard::step` with a real `Endpoint` (emulated in-process or TCP multi-process).

## Owned files
```
crates/sw-coord/**
crates/sw-shard/src/actor.rs, barrier.rs, drift.rs     (+ mod lines in sw-shard lib.rs)
bin/sw/src/main.rs    (replace the P4 stubs for `sw shard` and `sw coord` with the real roles)
config/default.toml   (owns [coord] and [faults] sections)
```

## Config
```toml
[coord]
directory_lag_ticks = 2          # coordinator envelope for tick N is applied by shards at N + lag
tree_root = "auto"               # "auto" = shard nearest the world center
[faults]
kill_shard = -1                  # shard id to kill (-1 = none)
kill_at_tick = 0
stall_shard = -1                 # shard id that stalls
stall_ms = 40
stall_every_ticks = 0            # 0 = off; else stall on ticks N % every == 0
```

---

## Coordinator timing (the rule every driver must follow)

The coordinator must not become a per-tick global barrier, yet everything it sends must be
applied at a deterministic tick. Rule (record in DECISIONS):
- Every shard includes `DirectoryNotify`, `Relay`, `Census`, `HashReport` in its tick-N
  envelope to the coordinator (plus `TickDone(N)`).
- When the coordinator holds `TickDone(N)` from **all** shards, it sends each shard (and each
  gateway) its tick-N envelope: `DirectoryUpdate{…, effective: N + L}` for every notify of
  tick N (ascending entity id), relayed messages for that destination (ascending
  (source numeric, seq, index)), then `TickDone(N)`.
- A shard may start tick T only if it holds the coordinator's `TickDone(T − L)` (for
  T > L). At the start of T it applies the coordinator's tick-(T−L) envelope in canonical order
  (so directory changes and relays take effect at exactly T). L = `directory_lag_ticks` = 2.
- With L = 2 this costs nothing in a 3×3 grid (neighbor drift already bounds global drift to
  the hop distance, 2); it is measured in S07/S12.
The P5 `MiniCoordinator` implements the same rule; hashes must match between LocalCluster and
real actors.

---

## P6-T1 Coordinator and tree barrier

### Tree (sw-coord `tree.rs`)
```rust
pub struct BarrierTree { pub root_child: ShardId, pub parent: BTreeMap<ShardId, Option<ShardId>> /* None = coordinator */,
                         pub children: BTreeMap<ShardId, Vec<ShardId>> }
pub fn build_tree(layout: &Layout) -> BarrierTree;
```
- Root child = the shard whose rect center is nearest the world center (ties: lowest id) —
  the middle shard S4 in 3×3.
- BFS from it over **edge adjacency** (rects sharing an edge segment of positive length, not
  just a corner). Each other shard's parent = its lowest-id edge-adjacent shard with smaller
  BFS depth. 3×3 result: 1,3,5,7 → 4; 0 → 1; 2 → 1; 6 → 3; 8 → 5 ("corners under an
  adjacent edge"). Tree edges are neighbor links, so no new links are needed.
- Test: 3×3 exact tree; brick layout produces a valid spanning tree.

### Tree barrier protocol (`--barrier=global`)
After a shard sends its tick-N envelopes:
1. It waits for `BarrierArrive(N)` from all its tree children, then sends `BarrierArrive(N)`
   to its parent (shard or coordinator).
2. The coordinator, on `BarrierArrive(N)` from the root child, sends `BarrierRelease(N)` to
   it; each shard forwards `BarrierRelease(N)` to its children on receipt.
3. A shard starts N+1 when it holds `BarrierRelease(N)` **and** all neighbors' `TickDone(N)`
   (it still needs their data) **and** the coordinator rule above.
Barrier messages travel in **control envelopes**: extra envelopes on the same link tagged
with the same tick, containing only `Control` messages (seq still increments per envelope).
The "one envelope per link per tick" rule applies to world-state messages; record this.
Message count per global barrier = 2 × (shards − 1) + 2 = 18 for 9 shards (8 arrives between
shards + 1 to the coordinator, 1 release from the coordinator + 8 between shards). Count them
in metrics (`barrier_msgs`).

### Pause / resume / stop
Coordinator sends `Pause` / `Resume` / `Stop` down the tree (each shard forwards to children).
A shard receiving `Pause` finishes its current tick, then waits (still answering heartbeats)
until `Resume`. `Stop` ⇒ finish the current tick, flush, exit. Coordinator HTTP control
(metrics port, from P4): `POST /start`, `/pause`, `/resume`, `/stop`, `GET /status` (JSON:
tick per shard, paused, directory size).

### Coordinator actor (sw-coord `coordinator.rs`)
```rust
pub struct Coordinator { cfg, layout, tree: BarrierTree, directory: BTreeMap<EntityId, ShardId>,
    tick_done: BTreeMap<ShardId, Tick>, pending_notifies: BTreeMap<Tick, Vec<(EntityId, ShardId)>>,
    pending_relays: BTreeMap<Tick, Vec<(ActorId /*to*/, ApplyKey, Msg)>>, hashes: BTreeMap<Tick, BTreeMap<ShardId,u128>>,
    census: CensusTracker, paused: bool, heartbeat: HeartbeatMonitor }
impl Coordinator {
    pub fn on_envelope(&mut self, env: Envelope) -> Vec<(ActorId, Vec<Msg>)>;   // pure; returns what to send
    pub fn on_timer(&mut self, now_ms: u64) -> Vec<(ActorId, Vec<Msg>)>;         // heartbeats, failure checks
}
pub fn run_coordinator(cfg: &ValidatedConfig, ep: Endpoint, control: ControlHttp);   // thread loop
```
Pure core + thin loop, so it runs in-process (Harness) and as `sw coord`.
World hash: when all shards reported `HashReport` for tick T, combine (`combine_world`) and
append `T,<hex>` to `runs/<id>/hashes.csv`. Census: sum `Census` per tick and check
`owned_N = owned_{N−1} + spawned − removed` with `transfers_out − transfers_in` as in-flight
(a mismatch logs `CENSUS MISMATCH at tick N` and increments a counter; tests assert 0).

**Acceptance P6-T1:** global mode hash-equal to reference; message count per tick
= 2 × (shards − 1) + 2. Tests: in-process (Harness with DirectLinks and with emulated
`shard_same_rack` links) 9 shard actors + coordinator, `--barrier=global`, 1,000 ticks of a
seam-crossing scenario ⇒ hashes equal to LocalCluster Sequential every 20 ticks; `barrier_msgs`
per tick == 18.

---

## P6-T2 Neighbor barrier (sw-shard `barrier.rs`, `actor.rs`, `drift.rs`)

### Shard actor
```rust
pub struct ShardActor { shard: Shard, ep: Endpoint, barrier: BarrierKind, lag: u64,
    inbox: BTreeMap<(ActorId, u64 /*tick*/), Vec<Envelope>>, done: BTreeMap<ActorId, Tick>,
    pacer: Pacer, metrics_out: MetricsSink, faults: FaultConfig }
impl ShardActor { pub fn run(mut self) { loop { self.wait_can_start(N); let input = self.collect(N);
    let out = self.shard.step(input); self.send(out); self.pacer.wait(); N += 1; } } }
```
- `TickDone(N)` is the last Msg of each tick-N envelope (P4 decision), so holding it proves
  every tick-N message from that neighbor arrived (FIFO links).
- `can_start(N+1)` (neighbor mode): holds `TickDone(N)` from **every neighbor**, and the
  coordinator's `TickDone(N+1−L)` if N+1 > L, and not paused.
- `collect(N+1)`: all neighbor envelopes tagged N, the coordinator envelope tagged N+1−L, and
  every `PlayerInput` from gateways with tag ≤ N+1 not yet applied. An input whose tag < N+1
  (arrived after its tick started) is applied now and **recorded as a late decision** in the
  shard's input log (`runs/<id>/inputs-shard<id>.log`, line `tick,player,seq,tag`) so the
  determinism replay (P9) applies it at the same tick (E24/E32).
- While waiting, receive with a short timeout (1 ms) and keep heartbeats flowing.
- Pacing (P3 `Pacer`): after sending, sleep until the next 50 ms boundary if early.
- Faults: if `faults.kill_shard == id && N == kill_at_tick` ⇒ `std::process::exit(137)`
  (in-process: stop the thread without sending anything more). Stall: sleep `stall_ms`
  inside the tick when configured.

### Drift and wait metrics (`drift.rs`)
- Per neighbor: last `TickDone` tick seen; `drift = my_tick − their_tick`; debug-assert
  `≤ max_neighbor_drift_ticks` (1). The coordinator checks pair drift ≤ hop distance
  (BFS distance in the neighbor graph) from its `tick_done` map each time it updates.
- `barrier_wait_us` total and **per neighbor** (time from "my tick done" until that neighbor's
  TickDone arrived, 0 if it was already there) → metrics CSV columns
  `barrier_wait_us`, `wait_on_S<id>_us`.

### Tests P6-T2
- `neighbor_mode_equals_reference`: in-process actors over emulated links (`shard_same_rack`),
  neighbor barrier, 1,000 ticks with players crossing seams, TNT at a corner, pearls ⇒ hash
  equals LocalCluster Sequential every 20 ticks.
- `stall_wait_pattern`: shard 0 (a corner) stalls 40 ms every 50 ticks, pacing off so ticks
  run back to back. Predicted pattern: its neighbors S1, S3, S4 show `wait_on_S0_us` > 30 ms
  on the tick after each stall; the non-neighbors (S2, S5, S6, S7, S8) show the wait one tick
  later and on the intermediate shard (e.g. S2 waits on S1), not on S0 directly; the staller's
  own `barrier_wait_us` is ≈ 0 on stall ticks. Assert these three facts from the metrics CSV.
- **E26** `slow_links_no_mismatch`: shard links `shard_cross_region` (15 ms): hashes still equal
  reference; mean tick time ≥ 15 ms (one one-way latency per tick) as predicted.
- `drift_bounded`: randomized stalls; asserted drift never exceeds 1 between neighbors and hop
  distance between any pair.

**Acceptance P6-T2:** neighbor mode hash-equal to reference; injecting a 40 ms stall into one
shard shows the predicted wait pattern in metrics; E26 passes.

---

## P6-T3 Directory and relay

- **Directory** (coordinator): `BTreeMap<EntityId, ShardId>` of players (tracked set, P5
  decision). Initial entries from `PlayerJoin` (P7) or from the scenario's initial players
  (shards send `DirectoryNotify` for their initial players at tick 0). Updated from
  `DirectoryNotify`; broadcast as `DirectoryUpdate` per the lag rule to all shards **and gateways**.
- **Shard cache:** `Shard.directory` updated when DirectoryUpdates are applied (rank 1).
- **Forwarding pointers** (already in P5): TTL `forwarding_ttl_ticks`; a message for an entity
  that left is forwarded once (`forwarded = true`); after the TTL or on a second miss ⇒ drop,
  `forward_dropped += 1`.
- **Relay:** a shard that must send a message to a **non-neighbor** shard (teleport command,
  far teleport handoff, BlockIntent to a far chunk) wraps it: `Control::Relay{to: Shard(x),
  from: Shard(me), msg}` in its tick-N envelope to the coordinator; the coordinator forwards
  the same `Relay` Msg unchanged inside its tick-N envelope for x; x unwraps it at N + L and
  applies the inner `msg` in canonical order using `from` (not the coordinator) as the source
  for the tie-break.
- Teleport command (for tests and E28): `sw` admin control `POST /teleport {player, x, y, z}`
  on the coordinator ⇒ coordinator sends `TeleportIntent{target, dest, damage: 0}` to the
  player's owner (directory), in its next envelope.

### Tests P6-T3 (in-process actors; also as TOML scenarios in P9)
- **E07** `pearl_across_seam`: thrower in A throws a pearl that lands in B at tick T ⇒ the
  thrower is at the landing spot at tick T + 2 with health −5; census holds.
- **E08** `thrower_moves_while_pearl_flies`: thrower crosses into C (a different neighbor)
  while the pearl flies; the intent goes to A, is forwarded once to C ⇒ teleport applied
  exactly once.
- **E09** `thrower_dead_before_landing`: thrower killed (or leaves) before landing ⇒ no
  teleport, `intent_dropped == 1`.
- **E28** `teleport_command_non_neighbor`: player in S0 teleported to S8's area via the
  coordinator ⇒ arrives (owned by S8) and census holds.

**Acceptance P6-T3:** E07, E08, E09, E28 pass.

---

## P6-T4 Heartbeats and failure detection

- Heartbeats: every link sends `FrameKind::Heartbeat` every `seams.heartbeat_interval_ms`
  (P4 TcpLink already does; EmulatedLink: add in the actor loop). Every received frame counts
  as liveness.
- Shards: a neighbor silent for `failure_timeout_ms` ⇒ send `Control::NeighborSilent` to the coordinator.
- Coordinator: a shard silent (no frame) for `failure_timeout_ms`, or a `NeighborSilent`
  report ⇒ declare failure: log exactly
  `FAILURE: shard S<id> silent for <ms> ms (last tick <t>); pausing world`,
  send `Pause` to all live shards (directly on each coordinator link — the tree may be broken),
  set status `paused_failure`. Recovery (restore from checkpoint) is P8-T4; until then the
  world stays paused.
- Fault injection: `[faults] kill_shard / kill_at_tick`, or `sw kill --role shard --id N` (P4 launcher).

Test `kill_shard_pauses_world` (multi-process, gated by `SW_PROCESS_TESTS=1`; plus an
in-process variant that stops a shard thread): kill S4 at tick 200 ⇒ within 2.5 s all other
shards report paused (via `/status`), the log line is present.

**Acceptance P6-T4:** killing a shard pauses all others within 2.5 s with a clear log line
(recovery arrives in P8).

---

## Decisions to record
- [P6] Coordinator timing rule: its tick-N envelope (directory updates, relays) is applied by shards at N + directory_lag_ticks (2); shards wait for it. Keeps determinism without a per-tick global barrier.
- [P6-T1] Tree = BFS over edge adjacency from the most central shard; parent = lowest-id shallower edge neighbor.
- [P6-T1] Barrier/heartbeat control messages may travel in extra control-only envelopes on the same link and tick.
- [P6-T2] Late inputs are applied at the next tick and logged as decisions for replay.
- [P6-T4] Failure pause is sent directly on coordinator links, not through the tree.

## Definition of done
All four acceptance checks; the same scenario gives identical hash sequences for:
LocalCluster Sequential, in-process actors (neighbor), in-process actors (global), and
multi-process `sw up` (neighbor) — the last one gated by `SW_PROCESS_TESTS=1`.
