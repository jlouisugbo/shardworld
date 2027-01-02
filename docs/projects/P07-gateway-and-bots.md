# P7 — Gateway and bots (sw-gateway, sw-shard client view, sw-sim bots)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 12 (gateway, client
> traffic, processes), 15 (input log, bots), 16 (E24, E25), 17 (bot models, S11, S15), 20 (P7).
> Depends on: **P6** (shard actor, coordinator, directory lag rule) and **P4-T4** (TCP, launcher).
> Tickets can be split across two agents: **agent A = P7-T1 + P7-T2**, **agent B = P7-T3**
> (B needs A's `ClientPacket`/`ServerPacket` enums first — let A land `sw-proto/src/client.rs`
> in its first commit).

## What this project is for

Players never talk to shards. One or more **gateway** processes own every client
connection (async, tokio), decode a Minecraft-shaped protocol through a `ClientCodec` trait
(so a real Minecraft codec can be dropped in later), stamp every input with the tick it must
run in, route it to the shard that owns the player — switching atomically at the tick a
handoff takes effect — and forward the owning shard's packets back. **Bots** are simulated
players that connect over real TCP, see only the delayed packets a real client would, and
act with six behavior models.

## Owned files
```
crates/sw-proto/src/client.rs          (fill the client-facing message set)
crates/sw-gateway/**                   (P7-T1)
crates/sw-shard/src/client_view.rs     (P7-T2) + hooks in shard.rs phase 8 & actor ChunkFetch serving
crates/sw-sim/src/bots/**              (P7-T3) + `pub mod bots;`
fuzz/**                                (cargo-fuzz target for the codec)
bin/sw/src/main.rs                     (`sw gateway` real role, `sw bots`)
config/default.toml                    (owns [gateway] and [bots] sections)
crates/sw-sim/src/launcher/**          (add bots + gateways to `sw up`)
```
Workspace deps: `tokio = { version = "1", features = ["rt-multi-thread", "net", "io-util", "time", "sync", "macros"] }`,
`bytes = "1"`, `flate2 = "1"`.

## Config
```toml
[gateway]
runtime_threads = 2              # 2–4
keepalive_interval_ms = 15000
keepalive_timeout_ms = 30000
compression_threshold = 256      # bytes; packets larger are zlib-compressed
input_log = true
max_players_per_gateway = 5000

[bots]
bots_per_process = 250
share_wanderer = 0.30
share_builder = 0.20
share_miner = 0.15
share_fighter = 0.15
share_traveler = 0.10
share_afk = 0.10
home_radius = 200.0
builder_radius = 16.0
builder_edits_per_sec = 1.0
builder_water_chance = 0.01
builder_lava_chance = 0.005
miner_blocks_per_sec = 2.0
miner_target_y = 12
fighter_seek_radius = 32.0
fighter_melee_range = 3.0
fighter_bow_min = 8.0
fighter_bow_max = 16.0
tnt_per_min = 5.0                # scenario/profile overrides
traveler_min_trip = 1000.0
traveler_max_trip = 3000.0
traveler_pearl_interval_ticks = 2400
traveler_rail_search = 8.0
wanderer_sprint_share = 0.2
wanderer_pause_share = 0.2
churn_per_min = 0.0              # fraction of bots leaving (and new ones joining) per minute
join_spread_ticks = 200          # stagger initial joins
client_mix = [["lan", 0.2], ["good_home", 0.6], ["bad_home", 0.2]]
```

---

## P7-T1 Gateway process

### Client-facing protocol (sw-proto `client.rs`) — versioned by `CLIENT_VERSION`
Stream format on the bot↔gateway TCP connection (Minecraft-shaped, **not** the internal frame
header): `VarInt(length)` then, once compression is enabled, `VarInt(data_length)` (0 =
uncompressed, else zlib of the rest), then `VarInt(packet_id)` then the payload (bincode of
the packet's fields). VarInt = Minecraft/LEB128 7-bit groups, max 5 bytes.

States and packet ids:
| State | Dir | Id | Packet | Fields |
| --- | --- | --- | --- | --- |
| Handshake | C→S | 0x00 | Handshake | protocol_version: u16, next_state: u8 (2 = login) |
| Login | C→S | 0x00 | LoginStart | account_id: u64, name: String |
| Login | S→C | 0x03 | SetCompression | threshold: u32 |
| Login | S→C | 0x02 | LoginSuccess | player: EntityId, pos: DVec3, tick: u64 |
| Play | C→S | 0x12 | KeepAlive | id: u64 |
| Play | C→S | 0x14 | Move | seq: u64, client_tick: u64, input: PlayerInputState |
| Play | C→S | 0x15 | Action | seq: u64, client_tick: u64, action: PlayerAction |
| Play | S→C | 0x24 | KeepAlive | id: u64 |
| Play | S→C | 0x27 | ChunkData | pos: ChunkPos, data: Vec<u8> (encode_blocks_only) |
| Play | S→C | 0x28 | UnloadChunk | pos: ChunkPos |
| Play | S→C | 0x29 | BlockChange | pos: BlockPos, state: BlockState |
| Play | S→C | 0x2A | EntitySpawn | id, kind, pos, yaw, pitch |
| Play | S→C | 0x2B | EntityMove | id, delta: [i16; 3] (blocks × 4096), yaw_i8, pitch_i8, on_ground |
| Play | S→C | 0x2C | EntityRemove | ids: Vec<EntityId> |
| Play | S→C | 0x2D | Health | health: f64, absorption: f64 |
| Play | S→C | 0x2E | Weather | rain: f64, thunder: f64 |
| Play | S→C | 0x2F | Teleport | pos: DVec3 |
| Play | S→C | 0x30 | TickSync | tick: u64 |
| Play | S→C | 0x31 | Explosion | center: DVec3, power: f64 |
| Play | S→C | 0x32 | Sound | pos: DVec3, kind: u16 |
| Play | S→C | 0x33 | InputAck | seq: u64 (highest input seq applied) |
| Play | S→C | 0x34 | Inventory | slots: Vec<Option<ItemStack>> |
| Any | S→C | 0x1A | Disconnect | reason: String |

```rust
pub enum ClientPacket { Handshake{..}, LoginStart{..}, KeepAlive{..}, Move{..}, Action{..} }
pub enum ServerPacket { SetCompression{..}, LoginSuccess{..}, KeepAlive{..}, ChunkData{..}, UnloadChunk{..},
    BlockChange{..}, EntitySpawn{..}, EntityMove{..}, EntityRemove{..}, Health{..}, Weather{..},
    Teleport{..}, TickSync{..}, Explosion{..}, Sound{..}, InputAck{..}, Inventory{..}, Disconnect{..} }
pub struct PlayerPackets { pub player: EntityId, pub gateway: Option<u8>, pub packets: Vec<ServerPacket> } // shard → gateway
```

### ClientCodec (sw-gateway `codec.rs`)
```rust
pub enum ConnState { Handshake, Login, Play }
pub trait ClientCodec: Send + Sync + 'static {
    /// Decode one packet from the front of `buf` (consuming it), or Ok(None) if incomplete.
    fn decode(&self, st: &mut CodecState, buf: &mut bytes::BytesMut) -> Result<Option<ClientPacket>, CodecError>;
    fn encode(&self, st: &CodecState, p: &ServerPacket, out: &mut bytes::BytesMut) -> Result<(), CodecError>;
}
pub struct CodecState { pub conn: ConnState, pub compression: Option<u32> }
pub struct SimCodec;       // this project
// MinecraftCodec: future work, same trait.
```
Errors: packet id unknown for the state, length > 2 MiB, bad VarInt, decompression failure
⇒ `CodecError` ⇒ send Disconnect and close. Never panic on input.

### Gateway (sw-gateway `gateway.rs`), `sw gateway --id G`
- tokio runtime with `gateway.runtime_threads`; `TcpListener` on `25565 + G`; one task per
  connection; no thread per player.
- Connection lifecycle: Handshake (check `protocol_version == CLIENT_VERSION`) → Login:
  `LoginStart{account_id}` ⇒ player id = `EntityId::new(ShardId(255), account_id)` (id space
  of creator 255 is reserved for accounts — so `shard_count ≤ 255`; add that check to your
  startup) ⇒ `SetCompression` ⇒ if the player is unknown to the directory: send
  `Control::PlayerJoin{player, gateway: G, spawn}` to the coordinator (spawn = scenario spawn or
  world spawn; the coordinator forwards it to the owning shard per the lag rule; that shard
  creates the player entity — or restores it from the player store (P8-T3) — and sends
  `DirectoryNotify`). Wait until a `DirectoryUpdate` for the player is known ⇒ `LoginSuccess`.
  If already known (reconnect, S15) ⇒ `LoginSuccess` immediately with the last known position.
- Internal links: the gateway holds TcpLinks to every shard (it dials `7100 + shard`) and to
  the coordinator; on connect it sends `Control::GatewayHello{gateway}`. A dedicated OS thread
  runs the internal `Endpoint` loop and talks to tokio tasks through channels
  (`tokio::sync::mpsc` into tasks, `crossbeam` out).
- **Tick tracking:** `last_done[shard]` = highest `TickDone(N)` received from that shard.
- **Input tagging:** for input from a player owned by shard s:
  `tag = max(last_done[s] + 2, last_tag[player])` (the next tick s will *start*: s is working on
  `last_done + 1`). Per player, tags never decrease (no reordering, E24).
- **Routing table:** `BTreeMap<EntityId, Route{ current: ShardId, next: Option<(ShardId, Tick)> }>`.
  `RoutingChange{player, new_shard, effective}` (from shards) and `DirectoryUpdate` (from the
  coordinator) set `next`. An input with `tag < effective` goes to `current`; `tag ≥ effective`
  goes to the new shard; once `last_done[new] + 1 ≥ effective`, promote `next` to `current`.
  An input the gateway sends to a shard that has just handed the player off is forwarded by
  that shard via its forwarding pointer (shard side: PlayerInput for a non-owned player with a
  live pointer ⇒ forward once; else drop and count `input_dropped` — must stay 0 in tests).
  Shards dedupe with `Entity.last_input_seq` (seq ≤ last ⇒ ignore), so an input is never
  applied twice (E25).
- Shard-side lateness (P6-T2): an input with tag < the tick being started is applied at the
  current tick and logged (`input_late` counter, late-decision log).
- **Outbound:** shards send `PlayerPackets` in `FrameKind::ClientBatch` frames each tick; the
  gateway encodes and writes them to the player's connection (batch all packets of one tick
  into one socket write). Packets for players not connected to this gateway are dropped.
  Shards learn a player's gateway from the gateway link its inputs arrive on
  (`player_gateway` map in the shard); unknown ⇒ `gateway: None` ⇒ sent to all gateways.
- Keep-alives: gateway sends `KeepAlive` every 15 s; closes a connection silent for 30 s.
  On close: `Control::PlayerLeave{player}` to the owning shard (the player entity stays in the
  world for `leave_linger_ticks` = 200 ticks then is removed and saved; reconnect within that
  time re-attaches).
- **Input log** (`gateway.input_log = true`): append every tagged input to
  `runs/<id>/inputs-gateway<G>.bin` as length-prefixed bincode records
  `InputRecord{tag: u64, player, seq, shard: ShardId, input: PlayerInputState, actions: Vec<PlayerAction>}`.
  Tool: `sw replay dump <file>` prints records.
- **Metrics** (`9000 + G`): connections, inputs/s, input_late (from shards), bytes in/out per
  player (bandwidth accounting for P7-T2), routing changes, reconnects.
- **Multiple gateways** (`--gateways=N`, S15): each gateway only knows its own connections;
  routing is per player; a bot whose gateway dies reconnects to another gateway
  (`(G+1) % N`) with the same account id, resends its unacknowledged inputs (seq > last
  `InputAck`), and continues. Shards learn the new gateway from the next input.
- **In-process stub** (`sw-gateway/src/stub.rs`) for `--run=inprocess`: an Actor that reads an
  input log (+ the shards' late-decision logs) and sends each record as `PlayerInput` to the
  logged shard, tagged with the tick it was **applied** at, so shards apply every input at
  exactly the recorded tick. Used by P9 determinism.

### Tests P7-T1
- codec: proptest `framing_round_trip` — random sequences of packets encoded then fed back in
  random-sized chunks decode identically (with and without compression); VarInt edge cases.
- fuzz: `fuzz/fuzz_targets/sim_codec.rs` (`cargo +nightly fuzz run sim_codec`) — arbitrary bytes
  never panic; add a unit test that runs the fuzz corpus seeds on stable.
- **E24** `late_input_rolls_forward` (in-process: gateway core + LocalCluster-like driver):
  delay a player's inputs so they arrive after their tag started ⇒ applied at the next tick,
  `input_late > 0`, per-player order preserved.
- **E25** `input_during_own_handoff`: player crossing a seam sends an input every tick ⇒ every
  seq applied exactly once (audit: shard-applied seq list == gateway input log seq list).
- **S15** `multi_gateway_kill` (multi-process, `SW_PROCESS_TESTS=1`): 4 gateways, 100 bots
  spread across them; kill gateway 2 at tick 400; its bots reconnect to gateway 3 and resume;
  no input lost or duplicated (audit logs).
- `handoff_heavy_10k_ticks` (`SW_PROCESS_TESTS=1`): 50 bots walking back and forth across
  seams for 10,000 ticks; audit: for every player, the set of applied seqs equals the set of
  sent seqs, no duplicates.

**Acceptance P7-T1:** E24 and E25 pass across processes; S15 passes; no input lost or duplicated
in a 10,000-tick handoff-heavy run, audited against the input log.

---

## P7-T2 Client packet model (sw-shard `client_view.rs`)

Per owned player the shard keeps a `ClientView { sent_chunks: BTreeSet<ChunkPos>,
known_entities: BTreeMap<EntityId, (DVec3, f64, f64)>, last_health, last_weather, bytes_sent }`.
Phase 8 builds each player's packets:
1. **Chunks:** desired = chunks within `world.view_distance_chunks` (Chebyshev) of the player's
   chunk, clipped to the world. For each desired chunk not in `sent_chunks`, nearest first
   (by Chebyshev then (x,z)), at most `max_chunks_per_tick` (config `[gateway]`, add
   `max_chunks_per_tick = 8`): if the chunk is owned → `ChunkData{encode_blocks_only}`; if it
   is in the halo → from the halo copy; otherwise (beyond the halo, across a seam) → send
   `Control::ChunkFetch{request, pos}` to the owner (neighbor link; served outside the tick
   path — by the owner's actor loop from memory now, by its I/O thread in P8-T2) and send the
   `ChunkData` when `ChunkFetchReply` arrives. Chunks leaving view distance + 2 → `UnloadChunk`.
2. **Entities:** visible = owned + ghost entities within view distance (blocks) of the player;
   new → `EntitySpawn`; moved → `EntityMove` (delta fixed-point; if |delta| > 8 blocks → Teleport-style
   re-spawn); gone → `EntityRemove`.
3. **Blocks:** every block changed this tick (owned chunks: record changes in `Chunk` via a
   per-tick change list — add `changes_this_tick: Vec<(BlockPos, BlockState)>` in the shard, not in
   sw-world; halo diffs give changed halo chunks — send `BlockChange` for changed blocks the
   player has in `sent_chunks` (for halo chunks, diff the old and new halo copy)).
4. **Health / inventory** when changed; **Weather** (P11-T2 fills the values; send 0 now);
   `TickSync` every 20 ticks; `InputAck{last_input_seq}` every tick the seq changed;
   explosions and sounds (Cosmetic) within view distance.
5. On handoff arrival the new owner initializes `sent_chunks` = all chunks within view
   distance of the player's position (the old owner guaranteed them) and `known_entities` =
   empty (it re-sends spawns — cheap). Record decision.
Sizes land in the section-12 ranges: movement in ~30 B, entity move 10–50 B each, block
change ~15 B, chunk 5–20 KB compressed.
**Per-bot bandwidth accounting:** the gateway counts encoded bytes per player per second;
metrics `chunk_send_bytes`, `bytes_out_per_player_p50/p99`.

### Tests P7-T2
- `travel_chunk_bytes_in_range`: a player travels 2,000 blocks in a straight line across two
  seams; per new chunk the ChunkData payload is within 5–20 KB (on generated terrain; if the
  synthetic terrain averages outside, report the actual numbers in DECISIONS and assert
  within 2–40 KB), and every chunk within view distance was received exactly once.
- `chunks_across_seam_via_fetch`: chunks beyond the halo on the other side of a seam arrive
  via ChunkFetch.
- `bandwidth_cap_delays_chunks` (emulated links, `bad_home` 5 Mbit/s vs `lan`): time from
  entering a chunk to receiving it is larger on the bad link by ≈ the bandwidth ratio.

**Acceptance P7-T2:** chunk bytes per player in a travel test are within the section 12 ranges;
bandwidth caps on bad links delay chunk arrival as expected.

---

## P7-T3 Bot behaviors (sw-sim `bots/`)

`sw bots --count N --gateway G --first-account A [--record-inputs F] [--replay-inputs F]`:
one tokio runtime; each bot is a task. The launcher starts `ceil(bots / bots_per_process)`
bot processes spread across gateways (round robin) with their client-link class drawn from
`client_mix` (Toxiproxy link per bot process; or the in-process emulator in tests).

### Bot client
- Connects, handshake, login with its account id, applies SetCompression.
- **Local view** (all the bot knows): `LocalWorld { tick_estimate, me: {id,pos,health,inventory},
  chunks: BTreeMap<ChunkPos, Chunk> (decoded ChunkData + BlockChange), entities: BTreeMap<EntityId, SeenEntity{kind,pos}> }`.
  Updated only from received packets — bots never read server state (section 17).
- Clock: a 50 ms tokio interval; each client tick the behavior runs and may send one `Move`
  (only while moving or when input changed) and zero or more `Action`s. `seq` increases by 1
  per sent input packet; unacked inputs are kept until `InputAck` for reconnect replay.
- RNG: `rng(seed, Tick(client_tick), StreamKind::Bot, account_id)`.

### Behavior models (assigned by share, deterministic by account id order)
| Model | Behavior (exact) |
| --- | --- |
| wanderer | Home = spawn. Every 40–100 ticks pick a new heading; walk; `wanderer_pause_share` of segments are pauses; `wanderer_sprint_share` of segments sprint; if farther than `home_radius` from home, head home. |
| builder | Stays within `builder_radius` of home. At `builder_edits_per_sec`: alternate Place and Break on a surface-adjacent block within 4 blocks that its local view says is AIR (place) or solid (break). Place state: planks/cobblestone, water with `builder_water_chance`, lava with `builder_lava_chance`. |
| miner | Digs down (Break the block below, fall) until `miner_target_y`, then tunnels on a fixed heading: at `miner_blocks_per_sec` Break the feet and head blocks in front and walk forward. |
| fighter | Target = nearest hostile mob (or PvP-flagged player in a PvP zone from the scenario) within `fighter_seek_radius` in its view; walk toward it; `Attack` when within `fighter_melee_range` (respect 10-tick cooldown); `Shoot` when between `fighter_bow_min`–`fighter_bow_max` every 40 ticks. TNT: with probability per tick `tnt_per_min / (60 × 20 × fighters)` place TNT 3 blocks ahead then `Ignite` it, then run away for 80 ticks. |
| traveler | Picks a destination `traveler_min_trip`–`traveler_max_trip` blocks away inside the world; sprints there; if a rail is within `traveler_rail_search` blocks in its view and roughly along the heading, walks to it, places/uses a cart (`Mount` on a cart entity seen nearby, else keep walking) and pushes; throws an ender pearl toward the destination with probability `1/traveler_pearl_interval_ticks` per tick. |
| afk | Sends nothing but keep-alives (the server still keeps its chunks active). |

**Churn:** each minute, `churn_per_min × bots` bots (chosen by RNG) disconnect; the same
number of new accounts (next account ids) join, staggered over the minute.
**Record / replay:** `--record-inputs F` writes every sent input (`client_tick, account, seq,
packet`) to F; `--replay-inputs F` ignores behaviors and sends exactly the recorded packets at
the recorded client ticks (used by P9 for multi-process determinism).

### Test P7-T3
`small_profile_30_min_activity` (`SW_PROCESS_TESTS=1`, release): small profile (50 bots) for
36,000 ticks; measured (from shard counters, summed) block edits/s, TNT/min and pearls/min are
each within 20% of targets: edits/s = `builders × builder_edits_per_sec` (+ miners' breaks);
TNT/min = `tnt_per_min`; pearls/min = `travelers × 1200 / traveler_pearl_interval_ticks`.
Also a short CI variant (in-process emulated links, 20 bots, 2,000 ticks) asserting each model
produced its kind of action at least once.

**Acceptance P7-T3:** small profile runs 30 simulated minutes with realistic activity
(edits/s, TNT/min, pearls/min within 20% of profile targets).

---

## Decisions to record
- [P7-T1] Player EntityId = `EntityId::new(ShardId(255), account_id)`; shard id 255 reserved (max 255 shards).
- [P7-T1] Gateway tag = `last TickDone(owning shard) + 2`, non-decreasing per player; shards forward inputs for just-transferred players via forwarding pointers and dedupe by seq.
- [P7-T1] Shards learn a player's gateway from the link its inputs arrive on; unknown ⇒ packets go to all gateways.
- [P7-T1] Disconnected players linger 200 ticks, then are removed and saved.
- [P7-T2] On handoff the new owner assumes the client has every chunk within view distance.
- [P7-T3] Bot model assignment by account-id order and shares; bot RNG stream per account.

## Definition of done
All three acceptance checks; the CI (non-gated) tests green; process tests pass when run.
