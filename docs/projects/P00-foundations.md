# P0 — Foundations (workspace, CI, config, core types)

> Read `00-INDEX.md` first (shared rules, crate map, conventions).
> Source of truth: `docs/projects/DESIGN.md` sections 3, 5, 15, 19, 20 (P0).
> **Status note:** P0 may already exist in the repo (check: `crates/sw-core/src/config.rs`
> exists and `scripts/ci.sh` passes). If so, only verify the acceptance checks below and fix
> gaps. Otherwise build exactly what is described here — every later project depends on
> these names.

## What this project is for

Everything else in shardworld is built on three things this project provides:

1. A Cargo workspace with all 12 library crates, one binary and one test crate, wired in the
   correct dependency direction, with lints that mechanically enforce the determinism rules.
2. A config system: every number in the design lives in `config/default.toml`, can be
   overridden by a profile file, a scenario file and CLI flags (in that order), and is
   validated once at startup, which also computes the derived values (reach R, island buffer B,
   halo W, ...).
3. Core types used by every crate: positions, ids, ticks, shard layout math, Morton keys and
   the deterministic RNG.

## Owned files

```
Cargo.toml                    workspace, shared deps, shared lints, release profile
Cargo.lock
.gitignore                    target/  runs/
deny.toml                     cargo-deny config
.github/workflows/ci.yml
scripts/ci.sh                 local CI equivalent
scripts/lint-probe.sh         P0-T1 acceptance check
config/default.toml
DECISIONS.md
docs/AGENT_RULES.md
crates/*/Cargo.toml           all 12 crate manifests (skeletons)
crates/*/src/lib.rs           skeletons for all crates except sw-core
crates/{sw-world,sw-rules,sw-islands,sw-shard}/src/lint_probe.rs
crates/*/clippy.toml
crates/sw-core/**             whole crate
bin/sw/**                     binary (only the `config` subcommand + global flags)
tests/Cargo.toml, tests/src/lib.rs   (sw-tests skeleton)
```

---

## P0-T1 Workspace and CI

### Workspace layout

```
shardworld/
├─ Cargo.toml              [workspace] resolver = "3", members = 12 crates + bin/sw + tests
├─ config/default.toml
├─ crates/sw-core … sw-sim (12 crates)
├─ bin/sw/                 package name "sw", [[bin]] name "sw"
└─ tests/                  package name "sw-tests" (cross-process tests live here, P9)
```

`[workspace.package]`: `version = "0.1.0"`, `edition = "2024"`, `rust-version = "1.95"`,
`license = "MIT OR Apache-2.0"`, `publish = false`. Every member uses
`version.workspace = true` etc. and `[lints] workspace = true`.

`[workspace.dependencies]` lists every internal crate by path (`sw-core = { path = "crates/sw-core" }` …)
plus shared external crates. Crates reference them with `foo.workspace = true`. Later projects
**add** external crates here (additive only).

Initial external deps: `serde = { version = "1", features = ["derive"] }`, `toml = "0.9"`,
`thiserror = "2"`, `rand_core = "0.9"`, `rand_chacha = "0.9"`,
`clap = { version = "4", features = ["derive"] }`, `proptest = "1"`, `tempfile = "3"`.

`[profile.release]`: `lto = "thin"`, `codegen-units = 16`, `debug = "line-tables-only"`.
`[profile.dev.package."*"] opt-level = 1` (dependencies fast in debug tests).

### Internal dependency graph (exact)

| Crate | Depends on (internal) |
| --- | --- |
| sw-core | — |
| sw-world | sw-core |
| sw-rules | sw-core, sw-world |
| sw-weather | sw-core |
| sw-islands | sw-core, sw-world, sw-rules |
| sw-proto | sw-core, sw-world |
| sw-net | sw-core, sw-proto |
| sw-store | sw-core, sw-world |
| sw-shard | sw-core, sw-world, sw-rules, sw-weather, sw-islands, sw-proto, sw-net, sw-store |
| sw-gateway | sw-core, sw-proto, sw-net |
| sw-coord | sw-core, sw-proto, sw-net, sw-store |
| sw-sim | all 11 above |
| bin/sw (`sw`) | sw-core, sw-sim, sw-shard, sw-gateway, sw-coord, clap |
| tests (`sw-tests`) | sw-core, sw-sim |

Never add an edge that points upward (e.g. sw-rules must never depend on sw-shard or sw-proto).

### Shared lints (root Cargo.toml)

```toml
[workspace.lints.rust]
unsafe_code = "forbid"
unused_must_use = "deny"
unexpected_cfgs = "warn"

[workspace.lints.clippy]
disallowed_methods = "deny"
disallowed_types = "deny"
# curated pedantic subset
cloned_instead_of_copied = "warn"
explicit_iter_loop = "warn"
explicit_into_iter_loop = "warn"
flat_map_option = "warn"
implicit_clone = "warn"
inefficient_to_string = "warn"
manual_let_else = "warn"
needless_pass_by_value = "warn"
redundant_closure_for_method_calls = "warn"
semicolon_if_nothing_returned = "warn"
uninlined_format_args = "warn"
unnested_or_patterns = "warn"
wildcard_imports = "warn"
match_wildcard_for_single_variants = "warn"
range_plus_one = "warn"
unreadable_literal = "warn"
dbg_macro = "warn"
float_cmp_const = "warn"
lossy_float_literal = "warn"
mem_forget = "warn"
rc_mutex = "warn"
```

CI runs clippy with `-D warnings`, so every warning is fatal.

### Determinism bans (per-crate `clippy.toml`)

Clippy reads `clippy.toml` from each crate's own directory.

**Why types are banned, not just methods:** `disallowed_methods` on `HashMap::iter` does
*not* catch `for (k, v) in &map` or `map.into_iter()` (verified — the for-loop desugaring is
skipped). So in the four world crates the *types* `std::collections::HashMap` and
`std::collections::HashSet` are banned outright, and sw-core provides lookup-only wrappers
`LookupMap` / `LookupSet` that have no iteration API.

`crates/{sw-world,sw-rules,sw-islands}/clippy.toml`:
- `disallowed-methods`: every iterator of HashMap (`iter`, `iter_mut`, `keys`, `values`,
  `values_mut`, `into_keys`, `into_values`, `drain`, `retain`, `extract_if`) and HashSet
  (`iter`, `drain`, `retain`, `extract_if`, `union`, `intersection`, `difference`,
  `symmetric_difference`), each with reason "hash iteration order is nondeterministic; use
  BTreeMap/sorted Vec (DESIGN section 15)"; plus `std::time::Instant::now` and
  `std::time::SystemTime::now` with reason "no wall-clock reads in world logic".
- `disallowed-types`: `std::collections::HashMap` ("use sw_core::LookupMap or BTreeMap") and
  `std::collections::HashSet` ("use sw_core::LookupSet or BTreeSet").

`crates/sw-shard/clippy.toml`: same hash bans, **no** wall-clock ban (the shard's pacing
sleep and phase timers need `Instant`).

`crates/{sw-core,sw-weather}/clippy.toml`: wall-clock ban only.

### Lint probe (acceptance)

Each of sw-world, sw-rules, sw-islands, sw-shard has in `Cargo.toml`:

```toml
[features]
# CI-only: compiles a deliberate HashMap iteration that clippy must reject (P0-T1).
lint-probe = []
```

and in `lib.rs`: `#[cfg(feature = "lint-probe")] mod lint_probe;` with `src/lint_probe.rs`:

```rust
#[allow(clippy::disallowed_types)]
pub fn iterate_hash_map() -> u64 {
    let mut m = std::collections::HashMap::new();
    m.insert(1_u64, 2_u64);
    m.iter().map(|(k, v)| k + v).sum()          // must hit disallowed_methods
}

pub fn for_loop_over_hash_map(m: &std::collections::HashMap<u64, u64>) -> u64 {
    let mut s = 0;
    for (k, v) in m { s += k + v; }              // must hit disallowed_types
    s
}
```

`scripts/lint-probe.sh` runs, for each of the four crates,
`cargo clippy -p <crate> --features lint-probe --lib -- -D warnings` and fails unless clippy
**fails** and its output contains both ``disallowed method `std::collections::HashMap::iter` ``
and ``disallowed type `std::collections::HashMap` ``. Prints `ok: <crate> rejects HashMap iteration`.

### CI

`.github/workflows/ci.yml` — env `RUST_TOOLCHAIN: "1.95.0"`, triggers on push to `main`
and `wt/**` and on PRs. Jobs (using `dtolnay/rust-toolchain@master` with that toolchain and
`Swatinem/rust-cache@v2`):
1. `fmt`: `cargo fmt --all --check`
2. `clippy`: `cargo clippy --workspace --all-targets -- -D warnings`, then `./scripts/lint-probe.sh`
3. `test` matrix `[debug, release]`: `cargo test --workspace` / `cargo test --workspace --release`
4. `deny`: `EmbarkStudios/cargo-deny-action@v2` with `check advisories licenses bans sources`

`scripts/ci.sh [--quick]` runs the same locally: fmt → clippy → lint probe → test debug →
(test release unless `--quick`) → cargo deny (advisories need network; falls back to
`licenses bans sources` offline; skipped if cargo-deny is not installed). Ends with `==> CI OK`.

`deny.toml`: advisories `yanked = "deny"`; licenses allow MIT, Apache-2.0,
Apache-2.0 WITH LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0,
Unicode-DFS-2016, CC0-1.0, MPL-2.0, BSL-1.0; `unused-allowed-license = "allow"`;
`[licenses.private] ignore = true`; bans `multiple-versions = "warn"`, `wildcards = "deny"`,
`allow-wildcard-paths = true`; sources: only crates.io.

No `rust-toolchain.toml` (the pin lives in CI and `rust-version`).

### DECISIONS.md

Header explaining the file, the format line `- [ticket] decision — reason`, and a template
line `- [template] <what was chosen> — <one-line reason>`. Add the P0 decisions listed at the
end of this document.

### Acceptance P0-T1
- `scripts/ci.sh` passes on the workspace (all skeleton crates compile, no warnings).
- `scripts/lint-probe.sh` passes (deliberate HashMap iteration in sw-world — and the other
  three world crates — fails clippy).

---

## P0-T2 Config system

All code in `crates/sw-core/src/config.rs`.

### `config/default.toml` (exact keys and defaults)

```toml
[world]
tick_rate_tps = 20
chunk_size_blocks = 16            # Minecraft format constant (validated == 16)
section_height_blocks = 16        # Minecraft format constant (validated == 16)
min_y = -64
height_blocks = 384
size_blocks = 4608                # square world
region_size_chunks = 32
simulation_distance_chunks = 8
view_distance_chunks = 10

[shard]
grid_w = 3
grid_h = 3
size_chunks = 96
layout = "grid"                   # grid | brick
pool = "shared"                   # shared | per_shard
workers = 0                       # 0 = launcher decides

[limits]
max_entity_speed = 4.0            # V_max blocks/tick
interaction_radius = 6.0          # r
max_explosion_radius = 8.0        # E
block_update_spread = 1
signal_propagation_blocks = 15
water_step_ticks = 5
lava_step_ticks = 30

[seams]
hysteresis_blocks = 8.0           # H
halo_width_chunks = 2             # W
handoff_cooldown_ticks = 100
forwarding_ttl_ticks = 40
checkpoint_interval_ticks = 400   # sim default (production 6000)
max_neighbor_drift_ticks = 1
heartbeat_interval_ms = 1000
failure_timeout_ms = 2000
max_group_size = 32

[content]
hostile_mob_cap = 70
passive_mob_cap = 10
item_lifetime_ticks = 6000
item_merge_radius = 0.5
random_ticks_per_section = 3
player_input_rate_hz = 20
melee_cooldown_ticks = 10

[islands]
weight_per_entity = 1
weight_per_scheduled_update = 1
weight_per_player = 10
two_phase_threshold = 256
checkerboard_threshold_chunks = 64

[run]
mode = "sharded"                  # sharded | reference | single
barrier = "neighbor"              # neighbor | global
handoff = "lockstep"              # lockstep | acked
run = "multiprocess"              # multiprocess | inprocess
impair = "toxiproxy"              # toxiproxy | netem | none
gateways = 1
seed = 1
ticks = 0                         # 0 = until stopped
dataset = "default"               # tiny | default | stress
record_inputs = ""
replay_inputs = ""
profile = ""                      # set by loader
scenario = ""                     # set by loader
```

### Types

```rust
pub struct WorldConfig  { tick_rate_tps: u32, chunk_size_blocks: i32, section_height_blocks: i32,
                          min_y: i32, height_blocks: i32, size_blocks: i32, region_size_chunks: i32,
                          simulation_distance_chunks: i32, view_distance_chunks: i32 }
pub struct ShardConfig  { grid_w: i32, grid_h: i32, size_chunks: i32, layout: LayoutKind,
                          pool: PoolKind, workers: u32 }
pub struct LimitsConfig { max_entity_speed: f64, interaction_radius: f64, max_explosion_radius: f64,
                          block_update_spread: i32, signal_propagation_blocks: i32,
                          water_step_ticks: u32, lava_step_ticks: u32 }
pub struct SeamsConfig  { hysteresis_blocks: f64, halo_width_chunks: i32, handoff_cooldown_ticks: u64,
                          forwarding_ttl_ticks: u64, checkpoint_interval_ticks: u64,
                          max_neighbor_drift_ticks: u64, heartbeat_interval_ms: u64,
                          failure_timeout_ms: u64, max_group_size: u32 }
pub struct ContentConfig { hostile_mob_cap: u32, passive_mob_cap: u32, item_lifetime_ticks: u64,
                           item_merge_radius: f64, random_ticks_per_section: u32,
                           player_input_rate_hz: u32, melee_cooldown_ticks: u32 }
pub struct IslandsConfig { weight_per_entity: u32, weight_per_scheduled_update: u32,
                           weight_per_player: u32, two_phase_threshold: u32,
                           checkerboard_threshold_chunks: u32 }
pub struct RunConfig { mode: Mode, barrier: BarrierKind, handoff: HandoffKind, run: RunKind,
                       impair: ImpairKind, gateways: u32, seed: u64, ticks: u64,
                       dataset: DatasetKind, record_inputs: String, replay_inputs: String,
                       profile: String, scenario: String }
pub enum PoolKind { Shared, PerShard }            // serde snake_case: "shared" / "per_shard"
pub enum Mode { Sharded, Reference, Single }
pub enum BarrierKind { Neighbor, Global }
pub enum HandoffKind { Lockstep, Acked }
pub enum RunKind { Multiprocess, Inprocess }
pub enum ImpairKind { Toxiproxy, Netem, None }
pub enum DatasetKind { Tiny, Default, Stress }

pub struct Config {
    pub world, shard, limits, seams, content, islands, run,   // the structs above
    #[serde(flatten)] pub ext: BTreeMap<String, toml::Value>, // crate-owned sections
}
```

All section structs are `pub`, all fields `pub`, derive `Clone, Debug, PartialEq, Serialize,
Deserialize` and use `#[serde(deny_unknown_fields)]` (a typo inside `[world]` is an error).
Enums use `#[serde(rename_all = "snake_case")]`.

**Crate-owned sections.** Unknown *top-level* tables (e.g. `[rules]`, `[weather]`) are kept
in `Config::ext`. The owning crate defines its own struct and reads it with
`cfg.ext_section::<RulesConfig>("rules")?` → `Result<Option<T>, ConfigError>`. This is how
later projects add config without editing sw-core: append their section to
`config/default.toml` and parse it in their crate.

```rust
pub struct Derived {
    pub reach_blocks: f64,          // R = max(V_max + r, E, signal, spread)          = 15
    pub island_buffer_chunks: i32,  // B = ceil(R/16)                                 = 1
    pub merge_distance_chunks: i32, // 2B                                             = 2
    pub halo_width_chunks: i32,     // W (from config, validated)                     = 2
    pub min_halo_width_chunks: i32, // ceil((H+R)/16)                                 = 2
    pub world_size_chunks: i32,     // 288
    pub shard_size_blocks: i32,     // 1536
    pub sections_per_chunk: i32,    // 24
    pub max_y: i32,                 // 320 (exclusive)
    pub shard_count: u32,           // 9 (brick: grid_w*grid_h + grid_h/2)
    pub brick_offset_chunks: i32,   // 0 for grid, 32 for default brick
    pub tick_budget_us: u64,        // 1_000_000 / tps = 50_000
}

pub struct ValidatedConfig { pub cfg: Config, pub derived: Derived, layout: Layout }
impl Deref<Target = Config> for ValidatedConfig
impl ValidatedConfig {
    pub fn layout(&self) -> &Layout;
    pub fn ext_section<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, ConfigError>;
    pub fn to_effective_toml(&self) -> String;   // full config + "# --- derived ---" comment block
    pub fn write_effective(&self, run_dir: &Path) -> Result<PathBuf, ConfigError>; // effective_config.toml
}
impl Config {
    pub fn from_toml_str(src: &str) -> Result<Config, ConfigError>;
    pub fn validate(self) -> Result<ValidatedConfig, ConfigError>;  // ONLY way to get ValidatedConfig
}
pub struct ConfigSources { pub default: PathBuf, pub profile: Option<PathBuf>,
                           pub scenario: Option<PathBuf>, pub overrides: Vec<String> }
impl ConfigSources {
    pub fn from_root(root: &Path, profile: Option<&str>, scenario: Option<&str>,
                     overrides: Vec<String>) -> Result<Self, ConfigError>;
    pub fn load(&self) -> Result<ValidatedConfig, ConfigError>;
}
```

Every other crate takes `&ValidatedConfig` (never `&Config`) so derived values are always valid.

### Loading algorithm

1. Read `default` into a `toml::Table`.
2. If `profile`: read it and **deep-merge** (tables merge recursively key by key, any other
   value replaces). Set `run.profile` to the file stem.
3. If `scenario`: same, set `run.scenario` to the file stem.
4. Apply each override string in order: split at the first `=` into key path and value;
   parse the value as a TOML value (`v = <value>`), falling back to a plain string if that
   fails (so `--set shard.layout=brick` works). The key path must **already exist** in the
   merged table, else `ConfigError::UnknownKey`. An integer written into a float field is
   converted to float.
5. Deserialize the table into `Config`, then `validate()`.

Name resolution in `from_root`: profile `busy` → `<root>/profiles/busy.toml`; scenario `S02`
→ `<root>/scenarios/S02.toml` if it exists, otherwise the alphabetically first
`<root>/scenarios/S02_*.toml`; a value ending in `.toml` or containing `/` is used as a path.
Missing → `ConfigError::NotFound(name, where_looked)`.

### Validation (in this order), each with its own `ConfigError` variant and a clear message

| Check | Error variant | Message must mention |
| --- | --- | --- |
| chunk_size_blocks == 16, section_height_blocks == 16 | `FixedConstant{field,got,expected}` | field name |
| tps, heights, sizes, distances, grid, shard size, V_max, r, E, spread, signal, water/lava steps, H, W, checkpoint interval, drift, heartbeat, max group, gateways all > 0 (floats also finite) | `NotPositive{field,got}` | field name |
| failure_timeout_ms > heartbeat_interval_ms | `TimeoutBelowHeartbeat` | both values |
| min_y and height multiples of 16 | `HeightNotSectionAligned` | |
| size_blocks multiple of 16 | `WorldNotChunkAligned` | |
| shard.size_chunks multiple of region_size_chunks | `ShardNotRegionAligned` | "region-file borders" |
| grid_w*size_chunks == world chunks and grid_h*size_chunks == world chunks | `WorldNotMultipleOfShards` | all numbers |
| W*16 ≥ H + R | `HaloTooSmall{halo_chunks,halo_blocks,needed,min_chunks}` | "halo too small" and the minimum valid W |
| brick: offset = floor((size_chunks/2)/region)*region must be > 0 | `BrickOffsetZero` | |
| shard_count ≤ 256 | `TooManyShards` | |

Other variants: `Io{path,source}`, `Parse{source_name,message}`, `Schema(String)` (serde
errors incl. unknown fields and bad enum values), `BadOverride(String)`, `UnknownKey(String)`,
`NotFound(String,String)`, `ExtSection{section,message}`. Use `thiserror`.

### Startup printing
The `sw` binary loads config through `ConfigSources`, prints `to_effective_toml()` to stderr at
startup, and if `--run-dir <dir>` is given writes `<dir>/effective_config.toml`. The file
must re-parse with `Config::from_toml_str` into an equal `Config`.

### Tests (in config.rs `#[cfg(test)]`, `include_str!("../../../config/default.toml")`)
- `default_is_valid_and_derived_match_design` — R=15, B=1, merge=2, W=2, min W=2, 288 chunks,
  1536 blocks, 24 sections, max_y 320, 9 shards, 50_000 µs.
- `halo_too_small_fails_clearly` — W=1 → HaloTooSmall{min_chunks:2}; signal=30 → min 3; signal=30,W=3 ok.
- `misaligned_shard_fails_clearly` — size_chunks=48 (grid 6×6) → ShardNotRegionAligned.
- `world_not_multiple_of_shard_fails` — size_blocks=4000; grid_w=2; size_blocks=4610 → WorldNotChunkAligned.
- `fixed_constants_enforced` — chunk 32, section 8, min_y −60.
- `non_positive_and_timeouts`.
- `too_many_shards` — 8704-block world, 32-chunk shards, 17×17 → TooManyShards{count:289}.
- `brick_layout_offsets` — brick → offset 32, 10 shards; 1536-block world with 32-chunk shards → BrickOffsetZero.
- `overrides_parse_and_reject_unknown_keys` — `run.mode=reference`, `limits.max_entity_speed=3` (int→float), unknown key, unknown section, missing `=`, bad enum.
- `unknown_field_in_known_section_rejected` — plus `ext_section` round trip and absent section → None.
- `layer_order_default_profile_scenario_cli` — temp dir: profile sets seed/ticks/gateways=2, scenario ticks/gateways=3, CLI gateways=4 → seed 2, ticks 3, gateways 4; profile/scenario names recorded; effective file written and re-parses equal.

### `bin/sw` (this project only adds the shared flags and `sw config`)
clap global args (all `global = true`): `--root <dir>` (default `.`), `--profile`, `--scenario`,
`--set KEY=VALUE` (repeatable), `--run-dir`, and named flags `--mode --barrier --handoff
--layout --pool --run --impair --gateways --ticks --seed --dataset --record-inputs
--replay-inputs`. Named flags are translated to overrides (`run.mode="reference"`,
`shard.layout=…`, `shard.pool` with `-` → `_`, `run.run` for `--run`, …) placed **before**
explicit `--set` entries. Subcommand `config` loads and prints. Errors print
`error: <message>` and exit 1. Tests: flag→override translation order; loading the repo's
default config with `--layout brick` gives 10 shards and writes the run file; W=1 fails with
"halo too small".

**Acceptance P0-T2:** invalid configs (halo too small, misaligned shard) fail with a clear
message; a unit test exists for each validation.

---

## P0-T3 Core types

Module layout of sw-core: `lib.rs` re-exports; `ids.rs`, `coords.rs`, `layout.rs`,
`morton.rs`, `rng.rs`, `lookup.rs`, `config.rs`. Public re-exports from `lib.rs`:

```rust
pub use config::{Config, ConfigError, ConfigSources, Derived, ValidatedConfig};
pub use coords::{BlockPos, CHUNK_SIZE, ChunkPos, ChunkRect, LocalBlockPos, RegionPos, SECTION_HEIGHT};
pub use ids::{ENTITY_COUNTER_BITS, EntityId, MAX_SHARDS, ShardId, Tick};
pub use layout::{Layout, LayoutKind};
pub use lookup::{LookupMap, LookupSet};
pub use morton::MortonKey;
pub use rng::{StreamKind, WorldRng, rng, stream_seed};
```

All types derive `Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize`
(Copy where applicable).

### ids.rs
- `pub const ENTITY_COUNTER_BITS: u32 = 56; pub const MAX_SHARDS: u32 = 256;`
- `ShardId(pub u8)`; `index() -> usize`; Display `S3`.
- `EntityId(pub u64)`: high 8 bits = creating shard, low 56 = per-shard counter.
  `new(creator: ShardId, counter: u64) -> Option<Self>` (None if counter ≥ 2^56),
  `creator() -> ShardId`, `counter() -> u64`. Ids never change on handoff. Display `E3:17`.
- `Tick(pub u64)` with `ZERO`, `next()`, `prev() -> Option`, `plus(n)`, `since(earlier)`
  (saturating), `is_multiple_of(interval)` (false when interval == 0). Display `t42`.

### coords.rs
- `pub const CHUNK_SIZE: i32 = 16; pub const SECTION_HEIGHT: i32 = 16;`
- `BlockPos{x,y,z: i32}`: `new`, `containing(x,y,z: f64)` (floor), `chunk()` via
  `div_euclid(16)`, `local() -> LocalBlockPos` via `rem_euclid(16)`,
  `from_chunk_local(chunk, local)`.
- `LocalBlockPos{x: u8, y: i32, z: u8}`.
- `ChunkPos{x,z: i32}` — field order x then z so derived `Ord` sorts by (x, z) = the island
  sort order. Methods: `new`, `containing(x: f64, z: f64)`, `min_block_x()`, `min_block_z()`,
  `region(region_chunks) -> RegionPos` (div_euclid), `chebyshev(other) -> i32`,
  `offset(dx,dz)`, `morton() -> MortonKey`, `stream_id() -> u64` (= morton value; per-chunk RNG id).
- `RegionPos{x,z}`.
- `ChunkRect{x0,z0,x1,z1}` half-open: `new`, `contains`, `width`, `height`, `is_empty`,
  `touches(other)` (shares edge or corner or overlaps: `x0 <= o.x1 && o.x0 <= x1 && z0 <= o.z1 && o.z0 <= z1`),
  `intersect`, `expand(n)`, `iter()` (all chunks in (x,z) order).
- Never use `/` or `%` on coordinates.

### layout.rs
`LayoutKind { Grid, Brick }` (serde snake_case). `Layout` built by
`Layout::new(kind, world_chunks, shard_chunks, grid_w, grid_h, brick_offset)` (validation
happens in config; `ValidatedConfig::layout()` is the normal way to get one).

- Grid: shard ids row-major: row = z/shard, col = x/shard, id = row*grid_w + col.
  Rect of shard (col,row) = `[col*S, (col+1)*S) × [row*S, (row+1)*S)`.
- Brick: even rows as grid; odd rows hold `grid_w + 1` shards: `[0, off)`, then
  `[off + k*S, off + (k+1)*S)` for k in 0..grid_w, the last clipped to world width. Ids are
  row-major over this list. `shard_of` for odd rows: col = `(x − off).div_euclid(S) + 1`,
  base = `row*grid_w + row/2`.
- `shard_of(ChunkPos) -> Option<ShardId>` (None outside `[0, world)²`),
  `rect(ShardId) -> ChunkRect`, `neighbors(ShardId) -> &[ShardId]` (sorted; computed once by
  `touches` between all rect pairs), `shards()` iterator in id order, `shard_count()`,
  `world_rect()`, `kind()`, `grid()`.

Expected: grid 3×3 neighbor counts by id `[3,5,3,5,8,5,3,5,3]`; `shard_of((96,0)) = S1`
(x = 1536, E02); brick 3×3 has 10 shards (rows 3,4,3), `rect(S3) = [0,32)×[96,192)`,
`rect(S6) = [224,288)×[96,192)`, interior odd-row shards have 6 neighbors.

### morton.rs
`MortonKey(pub u64)`: `encode(ChunkPos)`: bias each axis `(v as u32) ^ 0x8000_0000` (keeps
order for negatives), spread 32→64 bits (x in even bits, z in odd bits) with the standard
magic-mask bit interleave; `decode()` inverse; `to_bytes() -> [u8;8]` big-endian (byte
order == numeric order, for KV range scans); `from_bytes`.

### rng.rs
```rust
pub type WorldRng = rand_chacha::ChaCha8Rng;
#[repr(u32)] pub enum StreamKind { Entity = 1, ChunkRandomTick = 2, Lightning = 3, Explosion = 4,
                                   Spawner = 5, WorldGen = 6, Bot = 7, Weather = 8, Test = 0xFFFF }
pub fn rng(seed: u64, tick: Tick, kind: StreamKind, id: u64) -> WorldRng;
pub fn stream_seed(seed: u64, tick: Tick, kind: StreamKind, id: u64) -> u64; // first next_u64()
```
The 32-byte ChaCha key is exactly `seed.to_le_bytes() ‖ tick.to_le_bytes() ‖
(kind as u64).to_le_bytes() ‖ id.to_le_bytes()`. Distinct tuples → distinct streams; no global
RNG; streams are re-derived every tick, so no RNG position ever has to be stored or
transferred. Discriminants are part of the world format — never renumber. Golden value:
`stream_seed(42, Tick(7), StreamKind::Test, 9) == 0x3d1e_fcee_a9a6_6fa5` (locks the format).

### lookup.rs
`LookupMap<K,V>` wrapping `HashMap` with only: `new`, `with_capacity`, `insert`, `get`,
`get_mut`, `contains_key`, `remove`, `get_or_insert_with`, `len`, `is_empty`, `clear`.
`LookupSet<K>` with `new`, `with_capacity`, `insert -> bool`, `contains`, `remove -> bool`,
`len`, `is_empty`, `clear`. **No** iter/keys/values/IntoIterator. These are what world crates
use for `entity_index`, `pos_to_idx`, etc.

### Tests (property tests with proptest)
- ids: counter overflow rejected; tick math incl. 2^32+1 (E34); id round trip; ids from
  different shards with the same counter differ.
- coords: negative flooring cases; rect touching (edge, corner, gap); block→(chunk,local)→block
  round trip; chunk→region containment; continuous f64 position lands in its chunk.
- layout: grid ids/neighbors; brick rects/neighbors; every chunk has exactly one owner and
  `shard_of` agrees with `rect` (both layouts); neighbor relation symmetric.
- morton: known values ((1,0) differs from origin in bit 0, (0,1) in bit 1); round trip for all
  i32; locality (chunks in one aligned 2^k block differ only in the low 2k bits); aligned 2×2
  neighbors differ only in the low 2 bits; monotone per axis; bytes round trip.
- rng: golden value; reproducible; changing any of seed/tick/kind/id changes output; XOR bit
  balance of adjacent streams within 0.5 ± 0.01 over 2000 pairs; no panic at tick 2^32+1 and u64::MAX.
- lookup: basic map/set behavior.

**Acceptance P0-T3:** property tests — coordinate round trips, Morton round trips, locality
(neighbors differ in low bits), RNG streams reproducible and independent.

---

## Decisions to record (DECISIONS.md)
- [P0-T1] Hash ban = disallowed_types on HashMap/HashSet + disallowed_methods on iterators in the four world crates; lookups via LookupMap/LookupSet — for-loops slip past method bans.
- [P0-T1] Wall-clock ban via clippy.toml in sw-core, sw-world, sw-rules, sw-islands, sw-weather; sw-shard exempt for pacing.
- [P0-T1] Lint acceptance is scripts/lint-probe.sh with a `lint-probe` feature per world crate.
- [P0-T1] Clippy pedantic subset = explicit list in root Cargo.toml.
- [P0-T1] Toolchain 1.95.0 pinned in CI and rust-version; no rust-toolchain.toml.
- [P0-T1] tests/ is the workspace crate sw-tests.
- [P0-T1] Dependency wiring as in the table above.
- [P0-T1] cargo deny advisories need network; offline fallback in scripts/ci.sh.
- [P0-T2] Chunk size and section height are sw-core constants validated == 16.
- [P0-T2] World must equal grid × shard size exactly on both axes (square world).
- [P0-T2] checkpoint_interval default 400 (sim); 6000 goes in a production profile.
- [P0-T2] Heartbeat, failure timeout, max group size, island weights are config values.
- [P0-T2] R includes block_update_spread in the max.
- [P0-T2] Crate-owned config sections via Config::ext + ext_section.
- [P0-T2] Overrides may only change existing keys.
- [P0-T3] Brick offset = half shard rounded down to whole regions; odd rows hold grid_w+1 shards; row-major ids.
- [P0-T3] Neighbors computed geometrically from rects (edge or corner contact).
- [P0-T3] ShardId is u8, max 256 shards.
- [P0-T3] Morton: sign-bit bias, x even bits, big-endian bytes.
- [P0-T3] RNG key = (seed, tick, kind, id); re-derived per tick, no stored RNG position.
- [P0-T3] StreamKind discriminants are world format; golden test locks them.

## Definition of done
`scripts/ci.sh` prints `==> CI OK`; the three acceptance checks above pass; DECISIONS.md has
the lines above.
