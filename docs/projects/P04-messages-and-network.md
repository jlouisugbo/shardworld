# P4 — Messages and network emulation (sw-proto, sw-net, launcher)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 8, 12, 19, 20 (P4).
> Depends on: **P0** for everything except P4-T1b; **P4-T1b** (the message catalog) needs
> **P1-T1..T3** merged (it carries `Entity`, `SectionRecord`, `BlockState`, `PlayerAction`).

## What this project is for

Every actor (shard, gateway, coordinator, bots) is a separate process that shares nothing
and talks only through messages. This project defines those messages (a closed catalog of
12 kinds, each tagged with a tick), the canonical order in which a receiver applies them, the
wire format, and three transports: an **emulated** in-process link (latency, jitter,
bandwidth, loss and reordering, with a reliability layer restoring order — used for
determinism runs), a real **TCP** link with resume-after-reconnect, and the process launcher
(`sw up` / `sw down`) with Toxiproxy and netem impairment.

## Owned files
```
crates/sw-proto/**
crates/sw-net/**
crates/sw-sim/src/launcher/**        (P4-T4) + `pub mod launcher;` in sw-sim lib.rs
config/ports.toml, config/ports.compose.toml, config/ports.netem.toml
config/default.toml                  (append [net] section)
docker-compose.yml, Dockerfile
scripts/netem/**
bin/sw/src/main.rs                   (subcommands: shard/gateway/coord stubs, up, down, kill)
```
Workspace deps to add: `bincode = { version = "2", features = ["serde"] }` (if not yet),
`crossbeam-channel = "0.5"`, `ureq = "2"` (Toxiproxy HTTP API), `serde_json = "1"`.

## Ticket order inside this project
**T1a → T2 → T3 → T1b → T4.** T1a (ids, frame header, generic envelope) has no world
dependencies, so the transport work can start before P1 is finished.

---

## P4-T1 Protocol types (sw-proto)

### T1a: ids, frames, envelope (no sw-world needed)
```rust
// ids.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ActorId { Bot(u32), Gateway(u8), Shard(ShardId), Coordinator }
impl ActorId {
    /// Total order used for "lower id dials higher" and for the apply-order tie-break.
    /// Bot b = 100_000 + b, Gateway g = 100 + g, Shard s = 1_000 + s, Coordinator = 10_000.
    pub fn numeric(self) -> u32;
}
impl Ord for ActorId { /* by numeric() */ }
```
(The numeric order makes the port plan consistent: gateways dial shards, shards dial
higher-id shards, everyone dials the coordinator. Record in DECISIONS.)

```rust
// frame.rs — every link, every direction
pub const MAGIC: u32 = 0x5357_4631;            // "SWF1"
pub const INTERNAL_VERSION: u16 = 1;           // shard↔shard, shard↔coordinator, gateway↔coordinator
pub const CLIENT_VERSION: u16 = 1;             // bot↔gateway, gateway↔shard client packets
#[repr(u8)] pub enum FrameKind {
    Envelope = 1,        // internal Envelope (bincode)
    ClientBatch = 2,     // shard→gateway packets for players, gateway→bot packets (client set)
    ClientInput = 3,     // bot→gateway packets (client set)
    LinkHello = 4,       // TcpLink handshake: {from: ActorId, last_received_seq: u64}
    LinkAck = 5,         // cumulative ack {seq: u64}
    Heartbeat = 6,
}
pub struct FrameHeader { pub magic: u32, pub version: u16, pub kind: FrameKind, pub flags: u8, pub len: u32 }
// wire: magic u32 LE | version u16 LE | kind u8 | flags u8 | len u32 LE | body[len]   (12-byte header)
pub fn encode_frame(kind: FrameKind, body: &[u8], out: &mut Vec<u8>);
pub fn decode_header(b: &[u8; 12]) -> Result<FrameHeader, ProtoError>;  // bad magic / unknown kind /
                                                                        // version mismatch for kind → error
pub const MAX_FRAME: u32 = 64 * 1024 * 1024;   // larger ⇒ ProtoError::TooLarge
```
Envelope body: `bincode::serde::encode_to_vec(&env, bincode::config::standard())`.

```rust
// envelope.rs
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope { pub from: ActorId, pub to: ActorId, pub tick: u64, pub seq: u64, pub msgs: Vec<Msg> }
```
Rule (section 8): **one envelope per link per tick**, then `Control::TickDone(tick)` (it may be
the last message *inside* that same envelope — decision: TickDone is the final `Msg` of the
tick's envelope, so "all tick-N messages then TickDone" holds by construction and costs no extra
frame; record it). `seq` starts at 1 and increases by exactly 1 per envelope per directed link;
a gap or repeat at the receiver is fatal (`ProtoError::SeqGap{link, expected, got}`).

### T1b: the message catalog (needs sw-world)
```rust
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Msg {
    DirectoryUpdate { entity: EntityId, owner: ShardId, effective: Tick },               // 1 coord → shards, gateways
    RoutingChange  { player: EntityId, new_shard: ShardId, effective: Tick },            // 2 shard → gateway
    HaloDiff       { chunks: Vec<HaloChunk> },                                           // 3 shard → neighbor
    GhostUpdate    { id: EntityId, state: Option<GhostState> },                          // 4 None = removal
    EntityTransfer { group: Vec<Entity>, forced: bool },                                 // 5 full state, ascending id
    ExplosionEvent { center: DVec3, power: f64, seed: u64, source: Option<EntityId>,
                     overlay: Vec<(BlockPos, BlockState)> },                              // 6
    BlockIntent    { pos: BlockPos, expected: BlockState, new: BlockState, cause: u8 },   // 7
    DamageIntent   { target: EntityId, amount: f64, kind: u8, knockback: DVec3,
                     source: Option<EntityId>, forwarded: bool },                         // 8
    TeleportIntent { target: EntityId, dest: DVec3, damage: f64, cause: u8, forwarded: bool }, // 9
    PlayerInput    { player: EntityId, seq: u64, input: PlayerInputState, actions: Vec<PlayerAction> }, // 10
    Cosmetic       { pos: DVec3, kind: u16 },                                             // 11
    Control(Control),                                                                     // 12
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HaloChunk { pub pos: ChunkPos, pub min_y: i32, pub sections: Vec<SectionRecord> }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GhostState { pub kind: EntityKind, pub pos: DVec3, pub vel: DVec3, pub yaw: f64, pub pitch: f64,
                        pub health: f64, pub equipment: Equipment, pub is_player: bool, pub vehicle: Option<EntityId> }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Control {
    TickDone(Tick),
    Checkpoint(Tick), CheckpointDone(Tick),
    Heartbeat { sent_ms: u64 },
    Pause, Resume, Stop,
    BarrierArrive(Tick), BarrierRelease(Tick),                // P6 tree barrier
    DirectoryNotify { entity: EntityId, owner: ShardId, tick: Tick }, // shard → coord (handoff happened)
    Relay { to: ActorId, from: ActorId, msg: Box<Msg> },      // non-neighbor messages via coordinator;
                                                              // `from` = original sender (apply-order tie-break)
    ChunkFetch { request: u64, pos: ChunkPos },               // read-only, outside the tick path
    ChunkFetchReply { request: u64, pos: ChunkPos, sections: Option<Vec<SectionRecord>> },
    TransferAck { entities: Vec<EntityId>, tick: Tick },      // P13 acked handoffs
    Ping { nonce: u64, sent_ns: u64 }, Pong { nonce: u64, sent_ns: u64 },   // P4-T3 measurement
    Fault(String),                                            // coordinator log/diagnostics
    Start { at_tick: Tick },                                  // coordinator → all: begin ticking
    HashReport { tick: Tick, hash: u128 },                    // shard → coord every hash interval
    Census { tick: Tick, owned: u64, spawned: u64, removed: u64,
             transfers_out: u64, transfers_in: u64 },          // shard → coord every tick (P6/P9)
    NeighborSilent { neighbor: ShardId, silent_ms: u64 },     // shard → coord (P6-T4)
    Restore { checkpoint_tick: Tick },                        // coord → all (P8-T4)
    RestoreDone { tick: Tick },                               // shard → coord (P8-T4)
    GatewayHello { gateway: u8 },                             // gateway → shard on connect (P7)
    PlayerJoin { player: EntityId, gateway: u8, spawn: DVec3 },   // gateway → coord → owning shard (P7)
    PlayerLeave { player: EntityId },                         // gateway → owning shard (P7)
}
impl Msg { pub fn kind_rank(&self) -> u8 /* 1..=12 = catalog number */; pub fn kind_name(&self) -> &'static str; }
```
`cause`/`kind` u8 codes mirror `sw_rules::IntentCause` / `DamageKind` discriminants (sw-proto
must not depend on sw-rules; the shard converts). The **client-facing** message set is a
separate module `client.rs` (skeleton now, filled by P7-T1/T2): `pub enum ClientPacket`
(bot→gateway) and `pub enum ServerPacket` (gateway→bot) and
`pub struct PlayerPackets { player: EntityId, gateway: u8, packets: Vec<ServerPacket> }`
(shard→gateway, inside `FrameKind::ClientBatch`).

### Canonical apply order (section 8)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApplyKey { pub rank: u8, pub source: u32 /* ActorId::numeric */, pub seq: u64, pub index: u32 }
/// Flatten envelopes into (key, &Msg), sorted by key. Never depends on arrival order.
pub fn sort_for_apply<'a>(envs: &'a [Envelope], out: &mut Vec<(ApplyKey, &'a Msg)>);
```
Rank = catalog number, so: directory(1), routing(2), halo(3), ghosts(4), transfers(5),
events(6), block intents(7), damage(8), teleports(9), inputs(10), cosmetics(11), control(12).

### Size accounting
```rust
#[derive(Default, Clone)] pub struct KindStats { pub count: [u64; 12], pub bytes: [u64; 12] }
impl KindStats { pub fn add_envelope(&mut self, env: &Envelope); } // bytes = bincode size of each Msg
```
Used for the `link_bytes_per_tick` metric (per link, per kind).

### Tests P4-T1
- proptest round trip: random `Envelope`s with every `Msg` variant (write `Arbitrary`-style
  strategies for each) ⇒ `decode(encode(e)) == e`.
- `frame_header_round_trip`, `bad_magic_rejected`, `wrong_version_rejected`, `too_large_rejected`.
- `sort_order_rank_then_source_then_seq_then_index`: hand-built envelopes from Shard(3),
  Shard(1), Coordinator in scrambled order ⇒ exact expected order; permuting the input slice
  never changes the output.
- `serialized_sizes_logged`: build one sample of each kind (HaloDiff with one real chunk of
  terrain, EntityTransfer of a player with full inventory, ...) and `eprintln!` bincode sizes.

**Acceptance P4-T1:** round-trip property tests; sort order unit tests; serialized sizes logged
for a sample of each kind.

---

## P4-T2 Transport trait and emulated links (sw-net)

### Core types
```rust
pub struct Frame { pub kind: FrameKind, pub body: Vec<u8> }
pub struct Inbound { pub from: ActorId, pub frame: Frame }
#[derive(Default, Clone, Debug)]
pub struct LinkStats { pub frames_sent: u64, pub bytes_sent: u64, pub frames_recv: u64, pub bytes_recv: u64,
    pub retransmits: u64, pub dropped_by_emulator: u64, pub reordered: u64, pub reconnects: u64,
    pub last_rtt_us: u64, pub seq_gaps: u64 }

pub trait Link: Send {
    fn peer(&self) -> ActorId;
    /// FIFO, reliable. Never blocks on the network (queues internally).
    fn send(&self, frame: Frame) -> Result<(), NetError>;
    fn stats(&self) -> LinkStats;
}

/// All links of one actor + one inbound channel (per-link FIFO order is preserved).
pub struct Endpoint { me: ActorId, links: BTreeMap<ActorId, Box<dyn Link>>, rx: crossbeam_channel::Receiver<Inbound>,
                      send_seq: BTreeMap<ActorId, u64>, recv_seq: BTreeMap<ActorId, u64> }
impl Endpoint {
    pub fn me(&self) -> ActorId;
    pub fn peers(&self) -> impl Iterator<Item = ActorId> + '_;           // ascending
    /// Assigns the next seq for that link, encodes, sends.
    pub fn send_envelope(&mut self, to: ActorId, tick: u64, msgs: Vec<Msg>) -> Result<u64, NetError>;
    pub fn send_frame(&self, to: ActorId, frame: Frame) -> Result<(), NetError>;
    /// Next inbound envelope; checks seq continuity per link (gap/repeat ⇒ NetError::SeqGap, fatal).
    pub fn recv_envelope(&mut self, timeout: Duration) -> Result<Option<Envelope>, NetError>;
    pub fn recv(&mut self, timeout: Duration) -> Result<Option<Inbound>, NetError>; // raw (client frames)
    pub fn stats(&self) -> BTreeMap<ActorId, LinkStats>;
}
```
("Transport trait" of the design = `Link` + `Endpoint`.)

### Link profiles (config, append)
```toml
[net]
shard_link = "shard_same_machine"      # profile used between shards
gateway_shard_link = "gateway_shard"
coordinator_link = "gateway_shard"
client_mix = [["lan", 0.2], ["good_home", 0.6], ["bad_home", 0.2]]
emulator_seed = 7

[net.profiles.lan]
base_ms = 1.0
jitter_ms = 0.5
bandwidth_mbit = 100.0
loss = 0.0
reorder_prob = 0.0
reorder_window_ms = 0.0
[net.profiles.good_home]
base_ms = 20.0
jitter_ms = 5.0
bandwidth_mbit = 20.0
loss = 0.001
reorder_prob = 0.0
reorder_window_ms = 0.0
[net.profiles.bad_home]
base_ms = 75.0
jitter_ms = 30.0
bandwidth_mbit = 5.0
loss = 0.01
reorder_prob = 0.01
reorder_window_ms = 20.0
[net.profiles.gateway_shard]
base_ms = 0.1
jitter_ms = 0.05
bandwidth_mbit = 10000.0
loss = 0.0
reorder_prob = 0.0
reorder_window_ms = 0.0
[net.profiles.shard_same_machine]
base_ms = 0.02
jitter_ms = 0.01
bandwidth_mbit = 0.0                   # 0 = unlimited
loss = 0.0
reorder_prob = 0.0
reorder_window_ms = 0.0
[net.profiles.shard_same_rack]
base_ms = 0.2
jitter_ms = 0.1
bandwidth_mbit = 10000.0
loss = 0.0
reorder_prob = 0.0
reorder_window_ms = 0.0
[net.profiles.shard_cross_region]
base_ms = 15.0
jitter_ms = 5.0
bandwidth_mbit = 1000.0
loss = 0.0001
reorder_prob = 0.0
reorder_window_ms = 0.0
```
`NetConfig` parsed via `ext_section("net")`. `LinkProfile { base_ms, jitter_ms, bandwidth_mbit, loss, reorder_prob, reorder_window_ms }`.

### EmulatedLink
- `Emulator::start(seed) -> Emulator` spawns **one timer thread** (the "timer wheel";
  a `BinaryHeap` of `(deliver_at: Instant, event_seq: u64, Event)` is fine) and returns a handle.
- `emulator.link_pair(a: ActorId, b: ActorId, profile: LinkProfile, a_rx: Sender<Inbound>,
  b_rx: Sender<Inbound>) -> (EmulatedLink /*a's side*/, EmulatedLink /*b's side*/)`.
- **Per direction, two layers:**
  1. *Reliability layer* (like TCP): sender numbers packets `pseq` 1,2,3…, keeps unacked
     packets, retransmits a packet if not acked after `RTO = 2 × (base + jitter) + 1 ms`
     (doubling on each retry, max 8 retries then `NetError::LinkDead`). Receiver keeps
     `next_expected`, buffers out-of-order packets in a `BTreeMap<pseq, Frame>`, delivers
     in-order runs to the actor's channel, and sends a cumulative ack (the ack itself goes
     through the emulated reverse direction, subject to loss/latency).
  2. *Impairment* applied to every packet (data and acks): drop with probability `loss`;
     bandwidth token bucket (`bandwidth_mbit` → bytes/µs; bucket depth = 1 ms worth or 64 KiB,
     whichever larger; a packet waits until enough tokens); latency =
     `base + uniform(−jitter, +jitter)` clamped at 0; with probability `reorder_prob` add an
     extra `uniform(0, reorder_window)`. Emulator RNG: `ChaCha8Rng::seed_from_u64(seed ^ link_hash)`.
- Stats counted per link.

### Tests P4-T2 (use profiles with base ≥ 5 ms so 2-core CI timing is measurable)
- `latency_matches_profile`: 5,000 small frames one way over `{base 10, jitter 2}`: mean
  one-way latency within 5% of 10 ms; p50 within 5%; min ≥ 8 ms − 0.5.
- `bandwidth_cap`: 10 MB over 80 Mbit/s takes ≈1 s ± 10%.
- `loss_and_reorder_exactly_once_in_order`: `{loss 0.01, reorder_prob 0.05, window 5ms}`,
  20,000 frames with sequence payloads ⇒ receiver sees 1..20000 exactly once in order;
  `retransmits > 0`, `dropped_by_emulator > 0`.
- `endpoint_seq_gap_is_fatal`: inject a hand-made envelope with seq+2 ⇒ `SeqGap`.
- Profiles load from the default config.

**Acceptance P4-T2:** measured latency distribution matches profile within 5%; with 1% loss and
reordering, the application sees every envelope exactly once and in order.

---

## P4-T3 Actor harness (sw-net `harness.rs`, `topology.rs`)

```rust
pub enum LinkClass { ShardShard, GatewayShard, Coordinator }
pub struct Topology { pub links: Vec<(ActorId, ActorId, LinkClass)> }   // (low, high), sorted
/// shard–neighbor (per Layout::neighbors, grid or brick), every shard–coordinator,
/// every shard–every gateway, every gateway–coordinator.
pub fn topology(layout: &Layout, gateways: u8) -> Topology;

pub trait Actor: Send + 'static {
    fn id(&self) -> ActorId;
    fn run(self: Box<Self>, ep: Endpoint);          // owns its thread(s); returns on Stop
}
pub struct Harness { handles: Vec<(ActorId, JoinHandle<()>)>, emulator: Option<Emulator> }
impl Harness {
    /// In-process: builds an Endpoint per actor with EmulatedLinks per topology & profiles,
    /// spawns one OS thread per actor (the actor may spawn more).
    pub fn spawn_emulated(actors: Vec<Box<dyn Actor>>, topo: &Topology, net: &NetConfig) -> Harness;
    /// Zero-latency, lossless, synchronous links (for reference mode/determinism).
    pub fn spawn_direct(actors: Vec<Box<dyn Actor>>, topo: &Topology) -> Harness;
    pub fn join(self);
}
```
`DirectLink`: crossbeam channel straight to the peer's inbound channel (no emulator thread).

### Test P4-T3
`ping_pong_all_links`: a `PingActor` for coordinator, 9 shards (grid), 1 gateway: every
actor sends 200 `Control::Ping` to each linked peer with a lower numeric id, the peer
answers `Pong`; round trip per link class measured. With test profiles (shard 2 ms,
gateway 1 ms, coordinator 1 ms base, jitter 10%) the measured mean RTT is within 10% of
`2 × base`. Also asserts the topology counts: 20 undirected shard–shard links in a 3×3 grid
(sum of neighbor counts 40 / 2), 9 shard–coordinator, 9 shard–gateway, 1 gateway–coordinator.

**Acceptance P4-T3:** a ping-pong test across all links reports per-link round trips matching their profiles.

---

## P4-T4 Real TCP links, processes and launcher

### Port plan `config/ports.toml` (loaded by `PortPlan::load(path)` in sw-net)
```toml
[hosts]                       # where each role listens (compose/netem files override)
coordinator = "127.0.0.1"
shard = "127.0.0.1"           # may be a list per id in other files: shard_0 = "10.77.0.10"
gateway = "127.0.0.1"
[gateway]
client_base = 25565           # + gateway id
metrics_base = 9000           # + gateway id
[shard]
gateway_link_base = 7100      # + shard id  (gateways dial here)
neighbor_link_base = 7200     # + shard id  (lower-id shards dial the higher id here)
metrics_base = 9100           # + shard id
[coordinator]
control = 7300
metrics = 9300
[toxiproxy]
api = 8474
proxy_base = 8000             # one proxy listener per impaired link, 8000..=8999
[postgres]
port = 5432
```
`PortPlan::listen_addr(ActorId, LinkClass)`, `metrics_addr(ActorId)`, `client_addr(gateway)`,
`host_of(ActorId)` (checks `shard_<id>` / `gateway_<id>` keys before the role default).

### TcpLink (sw-net `tcp.rs`)
- One TCP connection per link, `set_nodelay(true)`, frames per P4-T1 header.
- The actor with the **lower** `numeric()` dials; the higher listens (one listener per
  listening port, accepting any number of peers; the first frame on a new connection is
  `LinkHello{from, last_received_seq}`).
- Each side keeps a **send buffer** of envelopes not yet acknowledged (`VecDeque<(seq, bytes)>`).
  Receiver sends `LinkAck{seq}` (cumulative) at least every 10 ms or 64 frames. On ack, drop
  buffered frames ≤ seq.
- **Reconnect and resume:** on any read/write error the dialing side reconnects with backoff
  (10 ms doubling to 1 s); on reconnect both sides exchange `LinkHello` with their
  `last_received_seq`; each resends every buffered envelope with seq > the peer's value.
  Duplicates (seq ≤ last received) are discarded silently; gaps are fatal. Count `reconnects`.
- **Heartbeats** (`FrameKind::Heartbeat`) every `seams.heartbeat_interval_ms` on the same
  connection; `last_heard` per link exposed for P6-T4 failure detection.
- Threads: one reader thread per connection pushes `Inbound` into the endpoint channel; writes
  go through a per-link writer thread fed by a channel (so `send` never blocks the tick).
- `TcpEndpointBuilder::new(me, plan, topology, impair).connect_all(timeout) -> Endpoint`.
  With `--impair=toxiproxy`, the dialing side connects to the Toxiproxy listener assigned to
  that link instead of the peer directly.

### Frame header & separate versions
Implemented in T1a. The gateway↔shard connection carries both internal envelopes
(RoutingChange, PlayerInput, DirectoryUpdate) and `ClientBatch` frames; each frame's version is
checked against its kind's version.

### Process roles (stubs until P5/P6/P7 replace them)
`sw shard --id N`, `sw gateway --id N`, `sw coord`: in this ticket each is a **link test
role**: loads config + port plan, builds its `Endpoint` over TCP per topology, runs a loop:
answers `Ping` with `Pong`, sends heartbeats, records seq audit logs, serves
`GET /health` → `ok` and `GET /metrics` → `key value\n` lines (tiny HTTP/1.1 server on the
metrics port, std `TcpListener`, one thread — put it in `sw-net/src/metrics_http.rs` so all
roles reuse it). Coordinator additionally exposes `POST /ping-all` (triggers a round-trip
measurement across all links, returns JSON) and `POST /stop`.

### Launcher (sw-sim `launcher/`)
```
sw up [--profile P] [--scenario S] [--run-id ID] [--impair toxiproxy|netem|none] [--supervise]
sw down [--run-id ID]            # default: the most recent run in runs/
sw kill --role shard --id 3 [--run-id ID]
```
`sw up`:
1. `run_id` = given or `YYYYMMDD-HHMMSS-<seed>`; create `runs/<run_id>/{logs,metrics}`;
   write `effective_config.toml`.
2. If `--impair=toxiproxy`: start `toxiproxy-server` (path from `[launcher] toxiproxy_bin`,
   default `toxiproxy-server` on PATH) or use one already listening on 8474.
3. Spawn processes with `std::process::Command` on the current `sw` executable
   (`std::env::current_exe()`), passing through the same `--root/--profile/--scenario/--set`
   flags plus `--run-dir runs/<run_id>`: coordinator, then all shards, then gateways
   (bots come in P7). stdout+stderr → `runs/<id>/logs/<role>-<id>.log`.
   Write `runs/<id>/pids.json` `[{role, id, pid, metrics_port}]`.
4. Wait for every `/health` (poll every 100 ms, timeout 30 s; failure ⇒ tear everything down, exit 1).
5. (Runs between steps 2 and 3, i.e. **before any process starts dialing**.) Toxiproxy: for
   each link in the topology (sorted), create proxy
   `POST /proxies {name: "<low>-<high>", listen: "127.0.0.1:<8000+i>", upstream: "<listener of high side>", enabled: true}`
   and toxics per link-class profile: `latency` {latency: base_ms, jitter: jitter_ms} on
   **both** `upstream` and `downstream` streams, `bandwidth` {rate: KB/s} when
   bandwidth_mbit > 0. Write the map link → proxy port to `runs/<id>/proxies.json`; processes
   read it and dial the proxy port instead of the peer. Profiles can be changed mid-run:
   `sw impair --link S0-S1 --profile shard_cross_region`.
6. Tell the coordinator to start (`POST /start` on its metrics port; stub: no-op).
7. `--supervise`: stay in the foreground, poll child exits every 200 ms, restart a crashed
   process with the same args after `restart_delay_ms` (config `[launcher]`), log restarts;
   Ctrl-C ⇒ `sw down`.
`sw down`: read pids.json, SIGTERM (`kill -TERM` via `Command`), wait 5 s, SIGKILL leftovers,
delete Toxiproxy proxies, stop toxiproxy if we started it.

Config (append):
```toml
[launcher]
toxiproxy_bin = "toxiproxy-server"
health_timeout_ms = 30000
restart_delay_ms = 1000
```

### docker compose
`Dockerfile`: multi-stage `rust:1.95` build of `sw` (release) → `debian:bookworm-slim` with
the binary, `config/`, `profiles/`, `scenarios/`. `docker-compose.yml`: services `postgres`
(`postgres:16`, env user/password `sw`/`sw`, db `shardworld`, port 5432), `toxiproxy`
(`ghcr.io/shopify/toxiproxy:2.9.0`, 8474 + 8000-8999), `coord`, `shard0`…`shard8`,
`gateway0`, each `command: ["sw", "<role>", ...]` with `--ports config/ports.compose.toml`
where hosts are the compose service names. (Add a global `--ports <file>` flag, default
`config/ports.toml`.)

### netem (`--impair=netem`, Linux, root)
`scripts/netem/setup.sh <n_shards> <n_gateways> <profile-json>`: creates bridge `br-sw`,
one namespace per actor (`sw-coord`, `sw-s0`…, `sw-g0`) with a veth pair into the bridge,
addresses `10.77.0.2` (coord), `10.77.0.10+id` (shards), `10.77.0.100+id` (gateways); applies
`tc qdisc add dev <veth> root netem delay <base>ms <jitter>ms loss <loss>% reorder <p>% 50%`
per actor interface (link-class profile of that actor's links; shard profile for shards).
`scripts/netem/teardown.sh`. `config/ports.netem.toml` maps hosts to those IPs. The launcher
runs each process via `ip netns exec <ns> sw ...`. Tests gated by env `SW_NETEM=1`.

### Tests P4-T4
- `tcp_link_resume_no_loss_no_dup` (in-process, two TcpLinks on localhost): send 10,000
  envelopes; forcibly shut down the socket (test hook `kill_connection()`) at 3 random points;
  receiver audit: seqs 1..10000 exactly once in order; `reconnects == 3`.
- `frame_versions_checked`.
- `launcher_up_down` (`#[ignore]` unless `SW_PROCESS_TESTS=1`): `sw up --impair none` starts
  coordinator + 9 shards + 1 gateway as separate processes (check 11 pids alive, 11 `/health`
  ok), `POST /ping-all` returns per-link RTTs, `sw down` leaves no process.
- `toxiproxy_profiles` (`#[ignore]` unless `SW_TOXIPROXY=1`): with test profiles
  (shard 2 ms base) measured RTT within 10% of profile.
- `drop_and_restore_connection_mid_run` (`SW_TOXIPROXY=1`): add a `reset_peer` toxic on one
  link for 1 s mid-run, remove it; both sides' seq audit logs show no loss or duplicates.

**Acceptance P4-T4:** `sw up` starts coordinator, 9 shards and a gateway as separate processes;
measured per-link round trips match their profiles within 10%; dropping and restoring a
connection mid-run loses and duplicates nothing (seq audit on both sides).

---

## Decisions to record
- [P4-T1] ActorId numeric order Gateway(100+g) < Shard(1000+s) < Coordinator(10000); makes "lower dials higher" match the port plan.
- [P4-T1] TickDone(N) is the last Msg inside tick N's envelope on each link (not a separate frame).
- [P4-T1] Msg kind rank = catalog number; Control carries barrier/checkpoint/heartbeat/relay/directory-notify/fetch/ack/ping subkinds (closed set).
- [P4-T1] Intent cause/kind codes are u8 in sw-proto (no sw-rules dependency); the shard converts.
- [P4-T2] Emulator jitter is uniform in [−j, +j] (mean = base); reorder adds uniform extra delay.
- [P4-T4] Process roles are link-test stubs until P5/P6/P7; metrics/health HTTP server shared in sw-net.
- [P4-T4] Toxiproxy latency is applied on both directions (one-way latency each).

## Definition of done
All four acceptance checks (process/toxiproxy tests may be env-gated but must pass when run);
`scripts/ci.sh --quick` green.
