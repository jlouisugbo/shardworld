# P8 — Persistence and checkpoints (sw-store, shard I/O thread, coordinated checkpoints)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 13, 15 (recovery
> hashes), 16 (E19, E20, E21), 17 (S13, S14), 20 (P8), 21 (OPEN: RocksDB vs redb).
> Dependencies per ticket:
> - **P8-T1** (chunk stores) and **P8-T3** (player store): need only **P0 + P1-T1..T3**. Run
>   them early (they unblock the P1-T4 generator).
> - **P8-T2** (I/O thread) and **P8-T4** (checkpoints/recovery): need **P6** (shard actor,
>   coordinator, failure detection).

## What this project is for

Live world state lives only in shard memory. Stores exist for three jobs: loading the
pre-generated world, saving dirty chunks in the background without touching the tick, and
**coordinated checkpoints** that let the whole world restart from tick N with every entity
existing exactly once — even entities that were mid-handoff when the checkpoint was taken.

## Owned files
```
crates/sw-store/**                 (P8-T1, P8-T3; checkpoint manifest helpers for P8-T4)
crates/sw-shard/src/io.rs          (P8-T2) + hooks in actor.rs/shard.rs
crates/sw-shard/src/checkpoint.rs  (P8-T4)
crates/sw-coord/src/checkpoint.rs  (P8-T4) + hooks in coordinator.rs
config/default.toml                (owns [store] section)
docker-compose.yml                 (postgres service already exists from P4; adjust if needed)
```
Workspace deps: `rocksdb = { version = "0.22", default-features = false, features = ["zstd"] }` (optional,
feature `rocksdb`), `redb = "2"` (feature `redb`), `postgres = "0.19"` (sync client, feature
`postgres`), `criterion` (dev). sw-store features: `default = ["redb", "rocksdb"]`; CI may
build with `--no-default-features --features redb` if RocksDB's C++ build is too slow — the
test suite must pass for every compiled backend.

## Config
```toml
[store]
kind = "rocksdb"               # rocksdb | redb   (OPEN: decided by P8-T1 benchmarks, both kept)
data_dir = "data"              # datasets at data/<dataset>-<seed>/
postgres_url = ""              # empty ⇒ in-memory player store (CI)
unload_after_ticks = 600
load_margin_chunks = 2         # load sim distance + 2 around players
save_batch = 256
disk_latency_ms = 0.0          # injection (S14)
disk_iops_cap = 0              # 0 = unlimited
checkpoint_dir = "checkpoints" # under the dataset dir
keep_checkpoints = 2
```

---

## P8-T1 Chunk stores (sw-store)

### Versioned keys
Every value is stored under **(Morton key, version tick)**, 16-byte key = `morton.to_bytes()`
(8 BE) ‖ `tick.to_be_bytes()` (8 BE). A save at tick t writes version t; the generator writes
version 0. Reading "the chunk as of tick N" = the latest version ≤ N. This is the design's
"checkpoint-versioned key prefix": a checkpoint never needs to copy unchanged chunks, and a
save after a checkpoint never overwrites the checkpoint's version.

```rust
pub trait ChunkStore: Send + Sync {
    /// Latest version <= max_tick.
    fn get_at(&self, key: MortonKey, max_tick: Tick) -> Result<Option<(Tick, Vec<u8>)>, StoreError>;
    fn get_latest(&self, key: MortonKey) -> Result<Option<(Tick, Vec<u8>)>, StoreError> { self.get_at(key, Tick(u64::MAX)) }
    fn put_batch(&self, items: &[(MortonKey, Tick, Vec<u8>)]) -> Result<(), StoreError>;   // atomic batch
    /// Visit every chunk in `rect` (latest version <= max_tick), ascending Morton order.
    fn scan_rect_at(&self, rect: ChunkRect, max_tick: Tick, f: &mut dyn FnMut(ChunkPos, Tick, &[u8])) -> Result<(), StoreError>;
    /// Every (key, version, value) in key order — used for the dataset manifest hash.
    fn scan_all(&self, f: &mut dyn FnMut(MortonKey, Tick, &[u8])) -> Result<(), StoreError>;
    /// Delete versions older than the newest version < `keep_from` for each chunk (GC after a checkpoint).
    fn gc_before(&self, keep_from: Tick) -> Result<u64, StoreError>;
    fn put_meta(&self, name: &str, tick: Tick, bytes: &[u8]) -> Result<(), StoreError>;
    fn get_meta(&self, name: &str, tick: Tick) -> Result<Option<Vec<u8>>, StoreError>;
    fn flush(&self) -> Result<(), StoreError>;
    fn approx_size_bytes(&self) -> u64;
}
pub fn open_store(kind: StoreKind, path: &Path) -> Result<Box<dyn ChunkStore>, StoreError>;
pub enum StoreKind { RocksDb, Redb, Memory }
```
- `get_at`: seek to `(key, max_tick)` and iterate backwards (RocksDB `seek_for_prev`; redb
  `range(..=k).next_back()`), return it if the Morton part matches.
- `scan_rect_at`: Morton codes of a rectangle are not contiguous: scan the key range from
  `min(morton of the 4 corners)` to `max(...)`, decode each key, skip positions outside the
  rect, keep only the latest version ≤ max_tick per chunk. Fine for 17×17 areas and whole shards.
- Meta keys live in a separate column family / table: `meta:<name>` + tick.
- **RocksDbStore**: one DB per shard dir, column families `chunks`, `meta`; values are
  already zstd-compressed ⇒ set CF compression to none; `WriteBatch` for `put_batch`; WAL on.
- **RedbStore**: one file `chunks.redb` per shard dir, tables `chunks: &[u8;16] → &[u8]`,
  `meta: (&str, u64) → &[u8]`; one write transaction per `put_batch`.
- **MemStore**: `BTreeMap<[u8;16], Vec<u8>>` behind a `Mutex` (tests, CI).
- **SlowStore<S>** wrapper (P8-T2 uses it): sleeps `disk_latency_ms` per operation and
  enforces `disk_iops_cap` with a token bucket (wall clock is allowed in sw-store).

### Shared test suite
`fn store_suite(make: impl Fn(&Path) -> Box<dyn ChunkStore>)` run for Memory, Redb, RocksDb:
round trip; versions (`get_at` returns the right version for ticks before/between/after);
`scan_rect_at` equals a brute-force filter (proptest over random rects and random versioned
contents); `gc_before` keeps the newest version < keep_from and everything ≥ keep_from;
meta round trip; reopen after drop keeps data; `scan_all` ordered.

### Microbenchmarks (`benches/store.rs`, criterion), each backend
- random read of 1,000 random chunks out of 10,000 stored (10 KB values);
- range scan of a 17 × 17 area;
- write throughput: 10,000 × 10 KB values in batches of 256.
Record the numbers and the chosen default for `[store] kind` in DECISIONS.md (this resolves
the OPEN item by measurement; the other backend stays available behind the flag).

**Acceptance P8-T1:** both stores pass the same test suite; benchmark results recorded in
DECISIONS.md with the chosen default.

---

## P8-T3 Player store (sw-store `players.rs`)

```rust
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerRecord { pub player: EntityId, pub account_id: u64, pub name: String,
    pub pos: DVec3, pub health: f64, pub inventory: Vec<Option<ItemStack>>, pub last_shard: ShardId,
    pub tick: Tick, pub entity: Vec<u8> /* bincode of the full Entity */ }
pub trait PlayerStore: Send + Sync {
    /// One transaction: upsert `players` rows and insert `player_checkpoints(tick, …)` rows.
    fn save_checkpoint(&self, shard: ShardId, tick: Tick, players: &[PlayerRecord]) -> Result<(), StoreError>;
    fn load_checkpoint(&self, shard: ShardId, tick: Tick) -> Result<Vec<PlayerRecord>, StoreError>; // ascending id
    fn load_latest(&self, player: EntityId) -> Result<Option<PlayerRecord>, StoreError>;         // login restore
    fn gc_checkpoints_before(&self, tick: Tick) -> Result<(), StoreError>;
}
pub struct MemPlayerStore;           // CI
pub struct PgPlayerStore;            // postgres crate, sync client
```
Schema (created on connect if missing):
```sql
CREATE TABLE IF NOT EXISTS players (
  player_id BIGINT PRIMARY KEY, account_id BIGINT NOT NULL, name TEXT NOT NULL,
  x DOUBLE PRECISION NOT NULL, y DOUBLE PRECISION NOT NULL, z DOUBLE PRECISION NOT NULL,
  health DOUBLE PRECISION NOT NULL, last_shard SMALLINT NOT NULL, tick BIGINT NOT NULL,
  entity BYTEA NOT NULL);
CREATE TABLE IF NOT EXISTS inventories (
  player_id BIGINT NOT NULL, slot SMALLINT NOT NULL, item SMALLINT NOT NULL, count SMALLINT NOT NULL,
  PRIMARY KEY (player_id, slot));
CREATE TABLE IF NOT EXISTS player_checkpoints (
  tick BIGINT NOT NULL, shard SMALLINT NOT NULL, player_id BIGINT NOT NULL, entity BYTEA NOT NULL,
  PRIMARY KEY (tick, player_id));
```
(`player_id` stored as the i64 bit pattern of the u64.) `save_checkpoint` runs everything in
one `transaction()`; inventories are replaced per player (delete + insert).
Postgres comes from docker compose (`postgres:16`, user/password `sw`, db `shardworld`).

Tests: the same suite for Mem and Pg (Pg gated by env `SW_POSTGRES_URL`):
round trip; a checkpoint is atomic (inject an error mid-way in Mem via a test hook ⇒ nothing
visible); `player_records_survive_restart` (write, drop the store object, reconnect, read).

**Acceptance P8-T3:** player records survive restart; mock and Postgres pass the same tests.

---

## P8-T2 I/O thread (sw-shard `io.rs`)

```rust
pub enum IoRequest {
    Load { pos: ChunkPos, priority: u32 },                 // priority = Chebyshev distance to nearest player
    Save { tick: Tick, chunks: Vec<(ChunkPos, Vec<u8>)> }, // pre-encoded snapshots
    Fetch { request: u64, pos: ChunkPos, reply_to: ShardId },
    Checkpoint(Box<CheckpointWrite>),                      // P8-T4
    Shutdown,
}
pub enum IoResponse { Loaded(Box<Chunk>), Missing(ChunkPos), Saved { tick: Tick, count: usize },
                      FetchReply { request: u64, pos: ChunkPos, sections: Option<Vec<SectionRecord>>, reply_to: ShardId },
                      CheckpointWritten { tick: Tick } }
pub struct IoThread { tx: Sender<IoRequest>, rx: Receiver<IoResponse>, handle: JoinHandle<()> }
```
The I/O thread owns the `ChunkStore` (wrapped in `SlowStore` when latency/IOPS injection is
configured) and talks to the shard only through these channels. It keeps a priority queue of
pending loads (`BinaryHeap` by (priority, pos)), serves loads in that order, decodes chunks
(`decode_chunk`) off the tick thread, and batches saves (`put_batch`).

Shard side (between ticks, in the actor loop, and in phase 9):
1. **Load policy** (before each step): desired = chunks inside the owned rect within
   `simulation_distance + load_margin_chunks` (Chebyshev) of any owned **or ghost** player.
   Request missing desired chunks (not yet requested) with priority = distance. Drain
   `Loaded` responses: insert into the map (mark `blocks_this_tick` so bands propagate as
   HaloDiff to neighbors). A chunk in a neighbor's band that just loaded is thereby sent to
   that neighbor.
2. **Freeze rule** (phase 3): an active chunk whose B-neighborhood (inside the owned rect)
   contains a chunk that is desired but not loaded is **removed from the active set** this
   tick (its entities freeze, as in Minecraft); `chunk_not_ready += 1` per such chunk. The
   island builder's `loaded` predicate already excludes missing chunks from footprints. No panic, ever.
3. **Saves** (phase 9): every loaded chunk with `dirty.unsaved` is encoded (`encode_chunk`,
   **excluding player entities** — players are persisted to the player store) and sent as
   one `Save{tick: N}`; clear `unsaved`. Encoding happens on the shard thread (it is a
   snapshot); writing happens on the I/O thread.
4. **Unload** (between ticks): chunks with `last_active` older than `unload_after_ticks`, not in
   any island footprint this tick, not in any neighbor band within range of a ghost player,
   and holding no player ⇒ if unsaved, save first; then remove from the map. Track
   `last_active: BTreeMap<ChunkPos, Tick>` updated from the active set.
5. **ChunkFetch** (from neighbors, P7-T2): if the chunk is loaded, answer from memory in the
   actor loop (outside the tick); else forward to the I/O thread (`Fetch`) which reads the
   latest version read-only and replies; the actor sends `ChunkFetchReply`.
6. Metrics: `chunks_loaded_per_s`, `chunks_saved_per_s`, `chunk_not_ready`, `io_queue_len`,
   `store_size`.

Startup changes: `Shard::load_chunks` (P5) now only loads chunks around initial players (and
their bands) instead of the whole rect.

### Tests P8-T2
- **E21** `chunk_not_loaded_freezes`: MemStore wrapped in SlowStore(200 ms); a player
  teleports into unloaded terrain ⇒ for the first ticks `chunk_not_ready > 0`, the player's
  entities are frozen, no panic; after loads complete the player moves normally.
- `dirty_chunks_saved_in_background`: edits ⇒ versions appear in the store with the edit tick.
- `unload_after_600_inactive`: a chunk far from players unloads after 600 ticks and reloads
  identically (hash equal).
- **S14** `cold_start_bounded` (`SW_PROCESS_TESTS=1` or in-process with the stress dataset
  generated to a temp dir — may be `#[ignore]`): stress dataset, empty caches,
  `disk_latency_ms = 5` ⇒ run completes, `chunk_not_ready` bounded (report the max per tick),
  no panics.

**Acceptance P8-T2:** E21 passes; S14 cold start completes with bounded `chunk_not_ready` and no panics.

---

## P8-T4 Coordinated checkpoints and recovery

### Protocol (section 13), checkpoint tick N = every `seams.checkpoint_interval_ticks`
Shards know checkpoint ticks from config (deterministic), so no extra round trip is needed
to *start* one; the coordinator coordinates *completion*:
1. Coordinator: at N (when it sees `TickDone(N)`) sends `Checkpoint(N)` down the tree (for logs
   and for shards that must confirm). A shard that reaches phase 10 of a tick with
   `N.is_multiple_of(interval)` stops before starting N+1 regardless of whether the message
   has arrived.
2. Shard snapshot at phase 10 of N (in `checkpoint.rs`):
   - flush every unsaved loaded chunk as version N (`Save{tick: N}`), players excluded;
   - `ShardCheckpointMeta` (bincode) = { tick N, next_entity_counter, loaded chunk list,
     **unapplied inbox**: every envelope received so far that is tagged N (neighbors), the
     coordinator envelopes tagged ≥ N+1−L not yet applied, gateway inputs tagged > N — these
     include in-flight `EntityTransfer`s, so an entity mid-handoff is restored exactly once;
     forwarding pointers; directory cache; ghost store; halo chunks (as SectionRecords);
     ghost_sent; player_gateway; seam and rule counters; degradation state (P10);
     link seq numbers per peer } ⇒ `put_meta("shard", N, bytes)`;
   - players ⇒ `PlayerStore::save_checkpoint(shard, N, records)` (one transaction);
   - wait for `CheckpointWritten{N}` from the I/O thread (store `flush`);
   - compute the shard hash at N; send `CheckpointDone(N)` + `HashReport{N, hash}` up the tree
     (aggregate like `BarrierArrive`: a shard reports after all its children reported).
3. Coordinator: when all shards are done ⇒ write
   `<data_dir>/<dataset>-<seed>/checkpoints/<N>/manifest.json` = { tick, world_hash (hex),
   shards: [{id, hash, chunks_written, meta_bytes}], coordinator: {directory, pending
   notifies/relays} , created_unix_ms }, fsync, **then** write `checkpoints/CURRENT` (content
   `N`, written to a temp file and renamed — atomic). Then `BarrierRelease(N)` down the tree ⇒
   shards resume N+1. Then GC: `gc_before(previous kept checkpoint)` per store, delete older
   checkpoint dirs beyond `keep_checkpoints`, `gc_checkpoints_before` in the player store.

### Recovery
- `sw coord --restore` (or automatically after a failure, below): read `CURRENT` ⇒ N; load the
  manifest (directory, pending relays) and send `Control::Restore{N}` to every shard.
- Shard on `Restore{N}` (fresh process or live): drop all world memory; `get_meta("shard", N)`;
  load every chunk of the loaded list with `get_at(pos, N)`; restore players from
  `load_checkpoint(shard, N)` into their storage chunks; restore halo, ghosts, forwarding,
  directory, counters, next_entity_counter, seq numbers (links resume: after a restore all
  links reset their seq to the checkpoint values on both sides — both sides restore together);
  set tick = N; **re-inject the saved inbox** as pending input for N+1; compute the hash and
  send `RestoreDone{N}` + `HashReport{N, hash}`.
- Coordinator: when all shards report `RestoreDone(N)` and every shard hash equals the
  manifest's shard hash ⇒ log `RESTORE VERIFIED tick N world_hash <hex>` and send `Resume`;
  mismatch ⇒ log `RESTORE HASH MISMATCH` and stay paused.
- Gateways on Restore: reset routing from the coordinator's directory at N (the coordinator
  sends `DirectoryUpdate{effective: N+1}` for every player); bots keep their connections and
  resend unacked inputs (P7).
- **Crash recovery wired to P6-T4:** failure detected ⇒ world paused ⇒ the supervisor
  (`sw up --supervise`) restarts the dead process ⇒ it connects and waits ⇒ coordinator sends
  `Restore{CURRENT}` to **all** shards ⇒ verify ⇒ `Resume`. Lost progress ≤ one interval.

### Tests P8-T4
- **E19** `checkpoint_mid_handoff_restores_once`: force a handoff exactly at checkpoint tick
  N (the transfer message is in the receiver's unapplied inbox at checkpoint time); restore
  into fresh shards (in-process) ⇒ census after restore equals census before; the entity
  exists exactly once after N+1.
- **E20** `crash_mid_tick_restores_checkpoint_hash`: kill a shard mid-tick (in-process thread
  stop between phases 5 and 9) ⇒ world pauses ⇒ restore ⇒ hash at N equals the manifest hash.
- `restore_then_parallel_equals_reference_1000`: from one checkpoint, run a parallel restore
  and a reference restore for 1,000 ticks ⇒ equal hashes every 20 ticks (section 13 recovery).
- `current_written_last`: kill the coordinator after the manifest but before CURRENT ⇒
  restore uses the previous checkpoint.
- **S13** `crash_restore_1h` (`SW_PROCESS_TESTS=1`, release): 1 simulated hour (72,000 ticks),
  small profile, a random shard killed every 10 minutes (6 crashes) ⇒ every restore
  hash-verified (six `RESTORE VERIFIED` lines), census exact throughout.

**Acceptance P8-T4:** E19 and E20 pass; S13 runs 1 hour with six crashes, every restore
hash-verified, census exact.

---

## Decisions to record
- [P8-T1] Versioned keys (morton ‖ tick); reads "as of tick"; generator writes version 0.
- [P8-T1] Chosen default store + benchmark numbers (fill in).
- [P8-T2] Freeze rule = drop an active chunk from the active set when a chunk in its B-neighborhood is not loaded; counted as chunk_not_ready.
- [P8-T2] Chunk saves exclude player entities; players persist via the player store.
- [P8-T4] Shards stop at checkpoint ticks from config (deterministic); the coordinator only coordinates completion and CURRENT.
- [P8-T4] Checkpoint meta includes halo, ghosts and link seqs so restore needs no re-exchange.

## Definition of done
All four acceptance checks; the shared store suite green for every compiled backend.
