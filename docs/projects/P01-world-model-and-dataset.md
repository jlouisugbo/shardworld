# P1 — World model and dataset (sw-world, generator in sw-sim)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 2, 5, 9, 13, 15, 20 (P1).
> Depends on: **P0** (sw-core). P1-T4 additionally needs **P8-T1** (`ChunkStore`) and
> **P11-T1** (noise functions) — see "Ordering inside this project".

## What this project is for

P1 defines the data every other crate manipulates: blocks, 16³ palette-compressed sections,
chunks, entities with their *full* transferable state, entity groups (vehicle + passengers +
leashed mobs), the per-chunk spatial index, the deterministic world hash that proves two runs
are identical, the chunk binary format, and a synthetic Minecraft-shaped world written to disk.
There is **no gameplay logic** here (that is P2); these are containers with invariants.

## Owned files
```
crates/sw-world/**                      (all of it, except lint_probe.rs stays as is)
crates/sw-sim/src/worldgen/**           (P1-T4 only)
crates/sw-sim/src/lib.rs                (add `pub mod worldgen;`)
config/datasets/{tiny,default,stress}.toml   (P1-T4)
bin/sw/src/main.rs                      (add `inspect diff` in P1-T3, `gen-world` in P1-T4)
crates/sw-core/src/config.rs            (P1-T4 only: dataset layer, see below)
config/default.toml                     (append [entity_kinds] and [worldgen] sections)
```

## Ordering inside this project
1. P1-T1 → P1-T2 → P1-T3 (sequential, same crate).
2. P1-T4 after P1-T1..T3 **and** after P8-T1 (store) and P11-T1 (noise) are merged.
   P8-T1 needs only P0 + P1-T1..T3, so schedule it right after P1-T3.

## External crates to add to `[workspace.dependencies]`
`xxhash-rust = { version = "0.8", features = ["xxh3"] }`, `bincode = { version = "2", features = ["serde"] }`,
`zstd = "0.13"`, `serde_json = "1"`, `rayon = "1"` (P1-T4).

## Module layout of sw-world
```
src/lib.rs        re-exports
src/math.rs       DVec3, Aabb
src/block.rs      BlockState + registry
src/item.rs       ItemKind, ItemStack
src/section.rs    Section (palette + packed indices)
src/chunk.rs      Chunk, ScheduledUpdate, UpdateKind, BlockEntity, DirtyFlags
src/entity.rs     Entity, EntityKind, AiState, Goal, StatusEffect, Cooldowns, Equipment, Inventory
src/kinds.rs      EntityKindTable (from config [entity_kinds])
src/group.rs      group_root, group_members, EntityLookup
src/grid.rs       SpatialGrid (per chunk 4×4 cells)
src/hash.rs       Canon trait, chunk/shard/world hash, HashDump, diff
src/codec.rs      ChunkRecord, encode_chunk/decode_chunk (P1-T4)
```

---

## P1-T1 Chunks and sections

### math.rs
```rust
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct DVec3 { pub x: f64, pub y: f64, pub z: f64 }
// new, ZERO, add, sub, scale(f64), dot, length, length_sq, normalized (ZERO stays ZERO),
// implement std::ops Add/Sub/Mul<f64>/Neg. No FMA (`mul_add`) anywhere — determinism.

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Aabb { pub min: DVec3, pub max: DVec3 }
// from_center_bottom(pos, width, height): x/z = pos ± width/2, y = pos.y .. pos.y+height
// intersects(&other) (strict: overlap > 0 on all axes), offset(DVec3), expand(f64),
// contains_point, union.
```

### block.rs — `BlockState(u16)` and the registry
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct BlockState(pub u16);
```
The registry is a `static REGISTRY: [BlockInfo; N]` indexed by id. It is **world content
data** (like a Minecraft registry), not tunables, so it lives in code (record in DECISIONS).

```rust
pub struct BlockInfo {
    pub name: &'static str,
    pub solid: bool,            // collides with entities (full cube)
    pub blast_resistance: f64,
    pub flammable: bool,
    pub falls: bool,            // sand, gravel
    pub replaceable: bool,      // air, flowing fluid, fire, snow_layer: placement/flow may overwrite
    pub fluid: Option<(FluidKind, u8)>, // (kind, level) level 0 = source
}
pub enum FluidKind { Water, Lava }
```
Exact ids (tests pin these):

| Id | Name | solid | blast | flammable | falls | replaceable | fluid |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 0 | air | n | 0 | n | n | y | – |
| 1 | stone | y | 6 | n | n | n | – |
| 2 | granite | y | 6 | | | | |
| 3 | diorite | y | 6 | | | | |
| 4 | andesite | y | 6 | | | | |
| 5 | deepslate | y | 6 | | | | |
| 6 | bedrock | y | 3600000 | | | | |
| 7 | cobblestone | y | 6 | | | | |
| 8 | dirt | y | 0.5 | | | | |
| 9 | grass_block | y | 0.6 | | | | |
| 10 | sand | y | 0.5 | n | y | | |
| 11 | gravel | y | 0.6 | n | y | | |
| 12 | clay | y | 0.6 | | | | |
| 13 | coal_ore | y | 3 | | | | |
| 14 | iron_ore | y | 3 | | | | |
| 15 | gold_ore | y | 3 | | | | |
| 16 | diamond_ore | y | 3 | | | | |
| 17 | oak_log | y | 2 | y | | | |
| 18 | oak_leaves | y | 0.2 | y | | | |
| 19 | oak_planks | y | 3 | y | | | |
| 20 | glass | y | 0.3 | | | | |
| 21 | tnt | y | 0 | y | | | |
| 22 | farmland | y | 0.6 | | | | |
| 23–30 | wheat age 0..7 | n | 0 | y | | y | – |
| 31–38 | water level 0..7 | n | 100 | | | level>0 ⇒ y | (Water, level) |
| 39–42 | lava level 0..3 | n | 100 | | | level>0 ⇒ y | (Lava, level) |
| 43–52 | rail shape 0..9 | n | 0.7 | | | | – |
| 53–68 | signal_wire power 0..15 | n | 0 | | | | – |
| 69 | signal_source (power 15) | y | 0.5 | | | | – |
| 70 | fire | n | 0 | | | y | – |
| 71 | snow_layer | n | 0.1 | | | y | – |
| 72 | ice | y | 0.5 | | | | – |
| 73 | obsidian | y | 1200 | | | | – |

Empty cells = false/none. Rail shapes (index 0..9): `NorthSouth, EastWest, AscendingEast,
AscendingWest, AscendingNorth, AscendingSouth, SouthEast, SouthWest, NorthWest, NorthEast`.

Constructors/accessors (all `const fn` where possible): `BlockState::AIR`, `STONE`, … named
consts for singletons; `wheat(age)`, `water(level)`, `lava(level)`, `rail(RailShape)`,
`wire(power)`; queries `info()`, `is_air()`, `wheat_age() -> Option<u8>`,
`fluid() -> Option<(FluidKind,u8)>`, `wire_power() -> Option<u8>`, `rail_shape()`,
`BlockState::COUNT` (= 74), `from_name(&str)`, `name()`. Out-of-range ids are a bug
(`debug_assert!`).

### item.rs
`ItemKind(u16)`: ids `0..BlockState::COUNT` are "block items" (same number as the state);
`1000 beef, 1001 mutton, 1002 wool, 1003 rotten_flesh, 1004 bone, 1005 arrow, 1006 ender_pearl,
1007 wheat, 1008 seeds`. `ItemStack { kind: ItemKind, count: u8 }`. `ItemKind::max_stack()` returns 64 for every kind
except ender_pearl (16) — content data like the block registry, not config.

### section.rs — palette-compressed 16³ section
Index of a block inside a section: `idx = (y_in_section * 16 + z) * 16 + x`, all in 0..16.

```rust
pub struct Section {
    palette: Vec<BlockState>,   // palette[0] is the initial fill (usually AIR)
    bits: u8,                   // 4..=8
    data: Box<[u64]>,           // packed indices, Minecraft style (no value spans two u64s)
    non_air: u16,
}
impl Section {
    pub fn new_filled(state: BlockState) -> Self;       // palette [state], bits 4, all zeros
    pub fn get(&self, x: u8, y: u8, z: u8) -> BlockState;
    pub fn set(&mut self, x: u8, y: u8, z: u8, s: BlockState) -> BlockState; // returns old
    pub fn non_air(&self) -> u16;
    pub fn bits(&self) -> u8;
    pub fn palette(&self) -> &[BlockState];
    pub fn data(&self) -> &[u64];
    pub fn heap_bytes(&self) -> usize;                   // palette + data allocation sizes
    pub fn from_raw(palette: Vec<BlockState>, bits: u8, data: Vec<u64>) -> Result<Self, SectionError>; // codec
}
```
Packing: `per_long = 64 / bits`; `longs = ceil(4096 / per_long)`; value `i` lives in long
`i / per_long` at bit offset `(i % per_long) * bits`. (bits 4→256 longs, 5→342, 6→410,
7→456, 8→512.)

`set` algorithm: find the state in the palette (linear scan — palettes are ≤ 256); if absent,
push it; if `palette.len() > 1 << bits`, **grow**: new_bits = bits+1, repack all 4096 values
into a new array. The registry has 74 states so 8 bits (256 entries) is never exceeded;
`debug_assert!(bits <= 8)`. Palette entries are **never removed or reordered** during play
(the world hash covers the palette; determinism requires identical palette histories). Update
`non_air` when air-ness changes.

### chunk.rs
```rust
pub struct Chunk {
    pub pos: ChunkPos,
    min_y: i32,
    sections: Vec<Section>,                         // len = derived.sections_per_chunk
    heightmap: Box<[i16; 256]>,                     // per (x,z): 1 + highest solid y, or min_y if none
    pub block_entities: BTreeMap<LocalBlockPos, BlockEntity>,
    pub scheduled: BTreeSet<ScheduledUpdate>,
    next_seq: u64,                                  // per-chunk scheduled-update sequence
    pub entities: BTreeMap<EntityId, Entity>,       // owned entities stored in this chunk
    pub grid: SpatialGrid,                          // P1-T2
    pub owner_tag: u32,                             // debug ownership tag (P3); u32::MAX = shard map
    pub dirty: DirtyFlags,
}
#[derive(Default)] pub struct DirtyFlags { pub blocks_this_tick: bool, pub entities_this_tick: bool, pub unsaved: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ScheduledUpdate { pub due: Tick, pub pos: BlockPos, pub seq: u64, pub kind: UpdateKind }
// derived Ord ⇒ ordered by (due, pos, seq, kind) — the order section 7 requires.

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum UpdateKind { Fluid, FallCheck, Signal, NeighborChanged }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockEntity { pub kind: u16, pub data: Vec<u8> }  // opaque (chest contents etc.)

impl Chunk {
    pub fn new_empty(pos: ChunkPos, cfg: &ValidatedConfig) -> Self;   // all air
    pub fn get(&self, p: BlockPos) -> BlockState;       // p must be inside this chunk column (debug_assert); outside y range ⇒ AIR
    pub fn set(&mut self, p: BlockPos, s: BlockState) -> BlockState;  // updates heightmap, dirty flags; y outside ⇒ ignored, returns AIR
    pub fn height_at(&self, lx: u8, lz: u8) -> i32;
    pub fn schedule(&mut self, due: Tick, pos: BlockPos, kind: UpdateKind); // assigns seq = next_seq++
    pub fn pop_due(&mut self, tick: Tick, out: &mut Vec<ScheduledUpdate>);  // removes all with due <= tick, in order
    pub fn sections(&self) -> &[Section];
    pub fn min_y(&self) -> i32;
    pub fn from_parts(...) -> Self;                     // codec use
    pub fn insert_entity(&mut self, e: Entity);          // also inserts into grid
    pub fn remove_entity(&mut self, id: EntityId) -> Option<Entity>;
    pub fn entity_count(&self) -> usize;
}
```
Heightmap maintenance on `set`: if the new block is solid and `y+1 > height`, height = y+1;
if a solid block at `height-1` is removed, scan down to the next solid (or min_y).

**Where an entity is stored:** in the chunk containing its position — *except* the owning shard
stores entities positioned over a neighbor's land (hysteresis zone) in the owned chunk nearest
their position (position chunk clamped into the owned rect). That clamp is done by the shard
(P5); sw-world just stores what it's given.

### Tests P1-T1
- `palette_grows_4_to_8_bits`: set 17 distinct states → bits 5; 33 → 6; 65 → 7; 74 → 8;
  after every growth all previously set values read back.
- proptest `set_get_matches_model`: random sequence of (x,y,z,state) sets on a Section vs a
  plain `Vec<BlockState>` of 4096; every get matches; non_air matches the model count.
- proptest on Chunk: random block sets across all y (−64..320) match a BTreeMap model;
  heightmap equals brute-force recompute after each op.
- `scheduled_updates_ordered`: schedule out of order, `pop_due` returns (due,pos,seq) order.
- `section_memory_logged`: build a section with 4, 16, 74 distinct states; `eprintln!` the
  `heap_bytes()` and `size_of::<Section>()`; assert bits-4 section data is 2048 bytes.
- registry: ids of table above pinned; `from_name(name()) == state` for all 74.

**Acceptance P1-T1:** set/get property tests; memory per section measured and logged;
palette grows from 4 to 8 bits correctly.

---

## P1-T2 Entities and groups

### config: append to `config/default.toml`
```toml
[entity_kinds.player]
width = 0.6
height = 1.8
max_health = 20.0
[entity_kinds.zombie]
width = 0.6
height = 1.95
max_health = 20.0
[entity_kinds.skeleton]
width = 0.6
height = 1.99
max_health = 20.0
[entity_kinds.cow]
width = 0.9
height = 1.4
max_health = 10.0
[entity_kinds.sheep]
width = 0.9
height = 1.3
max_health = 8.0
[entity_kinds.item]
width = 0.25
height = 0.25
max_health = 5.0
[entity_kinds.arrow]
width = 0.5
height = 0.5
max_health = 1.0
[entity_kinds.pearl]
width = 0.25
height = 0.25
max_health = 1.0
[entity_kinds.primed_tnt]
width = 0.98
height = 0.98
max_health = 1.0
[entity_kinds.minecart]
width = 0.98
height = 0.7
max_health = 6.0
[entity_kinds.falling_block]
width = 0.98
height = 0.98
max_health = 1.0
```
`kinds.rs`: `EntityKindTable` parsed via `cfg.ext_section::<BTreeMap<String, KindInfo>>("entity_kinds")`,
missing kind ⇒ config error. `KindInfo { width, height, max_health }`. `max_half_width()` =
largest width/2 (used by grid queries).

### entity.rs — full state (section 9 "Full transferred state"; every field is transferred and hashed)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EntityKind { Player, Zombie, Skeleton, Cow, Sheep, Item, Arrow, Pearl, PrimedTnt, Minecart, FallingBlock }
// fn config_key(self) -> &'static str ("player", "primed_tnt", ...); is_mob(), is_hostile(), is_projectile(), is_awake_kind()

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    pub id: EntityId,
    pub kind: EntityKind,
    pub pos: DVec3,                 // feet position, f64
    pub vel: DVec3,                 // blocks/tick
    pub yaw: f64, pub pitch: f64,   // rotation (degrees)
    pub on_ground: bool,
    pub fall_distance: f64,
    pub health: f64,
    pub absorption: f64,
    pub effects: Vec<StatusEffect>, // sorted by kind
    pub ai: AiState,
    pub inventory: Vec<Option<ItemStack>>, // players: 36 slots; others: empty vec
    pub equipment: Equipment,
    pub cooldowns: Cooldowns,
    pub vehicle: Option<EntityId>,
    pub passengers: Vec<EntityId>,  // sorted ascending
    pub leash_holder: Option<EntityId>,
    pub leashed: Vec<EntityId>,     // sorted; inverse of leash_holder, kept consistent
    pub owner: Option<EntityId>,    // shooter/thrower for arrows and pearls
    pub age: u64,                   // ticks lived (despawn)
    pub fuse: u32,                  // primed TNT
    pub item: Option<ItemStack>,    // Item entities
    pub block: Option<BlockState>,  // FallingBlock
    pub input: PlayerInputState,    // players: last applied movement input
    pub last_input_seq: u64,
    pub last_transfer: Option<Tick>,// handoff cooldown (section 9)
    pub flags: EntityFlags,         // sprinting, sneaking, dead (bitflags as bools)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StatusEffect { pub kind: u8, pub amplifier: u8, pub remaining: u32 }
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct AiState { pub goal: Goal, pub target: Option<EntityId>, pub path: Vec<BlockPos>,
                     pub goal_ticks: u32, pub home: Option<BlockPos> }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Goal { #[default] Idle, Wander, Chase, Attack, Flee }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cooldowns { pub melee: u32, pub bow: u32, pub pearl: u32, pub pickup_delay: u32, pub hurt: u32 }
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Equipment { pub main_hand: Option<ItemStack>, pub armor: [Option<ItemStack>; 4] }
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct PlayerInputState { pub move_x: f64, pub move_z: f64, pub jump: bool, pub sprint: bool, pub yaw: f64, pub pitch: f64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EntityFlags { pub sprinting: bool, pub sneaking: bool, pub dead: bool }

/// Discrete player actions (movement is `PlayerInputState`). Lives here so both sw-rules
/// (which applies them) and sw-proto (which carries them) can use it. Re-exported at crate root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlayerAction {
    Attack(EntityId),
    Shoot { yaw: f64, pitch: f64 },
    ThrowPearl { yaw: f64, pitch: f64 },
    Place { pos: BlockPos, state: BlockState },
    Break { pos: BlockPos },
    Mount(EntityId),
    Dismount,
    Leash(EntityId),
    Ignite { pos: BlockPos },   // flint-and-steel: primes an owned TNT block (fuse = rules.tnt_fuse)
}
```
Constructor `Entity::new(id, kind, pos, kinds: &EntityKindTable)` sets health to max_health,
everything else default (players get 36 empty inventory slots). `aabb(&self, kinds) -> Aabb`.
`chunk() -> ChunkPos` = `ChunkPos::containing(pos.x, pos.z)`.

*RNG stream position:* by the P0 RNG design, an entity's randomness comes from
`rng(seed, tick, StreamKind::Entity, id.0)` re-derived each tick, so nothing needs storing
(record in DECISIONS that section 9's "RNG stream position" is satisfied by construction).

### group.rs
```rust
pub trait EntityLookup { fn entity(&self, id: EntityId) -> Option<&Entity>; }
pub fn group_root(id: EntityId, l: &impl EntityLookup) -> EntityId;
pub fn group_members(root: EntityId, l: &impl EntityLookup) -> Vec<EntityId>;  // sorted ascending, includes root
pub fn group_of(id: EntityId, l: &impl EntityLookup) -> Vec<EntityId>;          // group_members(group_root(id))
pub fn group_extent(members: &[EntityId], l: &impl EntityLookup) -> Aabb;        // union of member positions
```
Rules (section 9 "Entity groups"):
- `group_root(e)`: if `e.leash_holder` is Some(h) and h exists, continue from h; then follow
  `vehicle` upward until None; return that id. (A leashed mob belongs to its holder's group;
  the root is the holder's bottom vehicle.) Guard cycles with a visited `BTreeSet` (a cycle is a
  bug: `debug_assert!`, return smallest id in the cycle).
- `group_members(root)`: worklist starting at root; for each member add its `passengers` and
  its `leashed` entities; members that are missing from the lookup are skipped. Process the
  worklist in ascending id order (`BTreeSet` frontier) so traversal is deterministic. A
  fishing-hook style `owner` link is **not** membership.
- Missing referenced ids are skipped silently (they may be ghosts / other shard).

### grid.rs — per-chunk spatial grid (section 14 "Make one island fast")
4 × 4 cells of 4 × 4 blocks (x,z only; full height). Entities indexed by the cell containing
their position.
```rust
pub struct SpatialGrid { cells: [Vec<EntityId>; 16] }   // each Vec sorted ascending
impl SpatialGrid {
    pub fn cell_of(chunk: ChunkPos, pos: DVec3) -> usize;          // clamp into 0..16 per axis
    pub fn insert(&mut self, chunk: ChunkPos, id: EntityId, pos: DVec3);
    pub fn remove(&mut self, chunk: ChunkPos, id: EntityId, pos: DVec3);
    pub fn moved(&mut self, chunk: ChunkPos, id: EntityId, old: DVec3, new: DVec3); // no-op if same cell
    /// Append ids of entities whose *cell* overlaps `area` expanded by `margin` (x/z only).
    /// Caller filters by exact AABB. Output: ascending, no duplicates.
    pub fn query(&self, chunk: ChunkPos, area: &Aabb, margin: f64, out: &mut Vec<EntityId>);
}
```
Chunk methods `insert_entity`/`remove_entity`/`move_entity_within(id, new_pos)` keep the grid
in sync. `margin` = `kinds.max_half_width()` so an entity whose center is in a neighboring
cell but whose box reaches into the area is found. `query` must not allocate when `out` has
capacity (reuse).

### Tests P1-T2
- `group_traversal_deterministic`: build cart(10) with passengers [7, 3]; player 3 leashes cow
  12 and sheep 5; insert into lookups in 3 different insertion orders → `group_of(any member)`
  is always `[3,5,7,10,12]`; root is 10.
- `leash_and_vehicle_cycle_guard` (debug build panics or returns deterministically — pick one,
  document).
- proptest `grid_query_equals_brute_force`: 0..200 random entities in a chunk (random kinds,
  positions inside the chunk and up to 0.5 outside), random query AABB; grid query +
  exact-AABB filter == brute force exact-AABB filter over all entities; also after random moves.
- `entity_new_uses_kind_table`: health = max_health; players have 36 slots.

**Acceptance P1-T2:** group traversal deterministic; spatial query returns the same set as
brute force (property test).

---

## P1-T3 World hash

### hash.rs
Use `xxhash_rust::xxh3::Xxh3` (streaming) and `digest128()`. **Do not** hash via serde/bincode
output (format drift would change hashes). Implement an explicit canonical encoding:

```rust
pub trait Canon { fn canon(&self, h: &mut Xxh3); }
```
Rules: integers little-endian at their declared width; `f64` → `to_bits()` LE (so −0.0 ≠ 0.0
and NaN payloads count — world logic must not produce NaN); `bool` → 1 byte; `Option` → tag
byte 0/1 then value; `Vec`/slice → length as u64 then items; enums → a stable u8 tag per
variant (write them explicitly, do not use `as` on non-repr enums); structs → fields in
declaration order. Implement `Canon` for every type in `Entity` and for `ScheduledUpdate`,
`BlockEntity`, `ItemStack`, `DVec3`, `BlockPos`, `ChunkPos`, `EntityId`, `Tick`.

```rust
pub fn hash_entity(e: &Entity) -> u128;
pub fn hash_chunk(c: &Chunk) -> u128;
// canon order: pos; min_y; for each section: bits, palette (len + ids), data (len + u64s);
// block_entities in key order; scheduled in set order; next_seq (it affects future ordering);
// entities in EntityId order (canon of the full entity).
// NOT hashed: heightmap (derived), grid (index), owner_tag, dirty.

pub fn hash_shard<'a>(chunks: impl IntoIterator<Item = &'a Chunk>) -> u128;
// Caller passes owned chunks in ascending ChunkPos order (debug_assert!); canon: each (pos, chunk hash).
pub fn combine_world(shards: &[(ShardId, u128)]) -> u128; // input sorted by ShardId (debug_assert!)

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct HashDump { pub tick: u64, pub world: String /*hex u128*/, pub shards: Vec<ShardDump> }
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ShardDump { pub shard: u8, pub hash: String, pub chunks: Vec<ChunkDump> }
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChunkDump { pub x: i32, pub z: i32, pub hash: String, pub entities: Vec<(u64, String)> }
pub fn dump_shard(shard: ShardId, chunks: impl IntoIterator<Item=&Chunk>) -> ShardDump;
pub struct Divergence { pub tick: u64, pub chunk: Option<ChunkPos>, pub entity: Option<EntityId>, pub detail: String }
pub fn diff(a: &HashDump, b: &HashDump) -> Option<Divergence>;
// first differing chunk in ChunkPos order across shards (a chunk present in only one dump counts);
// within it the first differing entity id (present in only one, or different hash);
// if all chunk hashes equal but entity lists differ, report the entity.
```
Hex format: `format!("{:032x}", v)`.

### `sw inspect diff <a.json> <b.json>` (add to bin/sw)
Reads two `HashDump` JSON files, prints `identical` (exit 0) or
`first divergence at tick T: chunk (x,z) entity E3:17: <detail>` (exit 1).

### Tests P1-T3
- `hash_stable_golden`: build a fixed chunk (a few blocks, a scheduled update, two entities
  with non-default fields) → assert `hash_chunk` equals a pinned hex constant (compute once,
  paste). This proves stability across process runs and machines.
- `every_field_changes_hash`: a table of `fn(&mut Entity)` mutators, one per field of
  `Entity` (and nested fields: effects, ai.path, inventory slot, equipment, cooldowns.*,
  passengers, leashed, input.*, flags.*, last_transfer …) — each changes `hash_entity`.
  Same for chunk: one block, palette growth, a scheduled update, a block entity, an entity.
- `order_independence_of_construction`: insert the same entities into a chunk in different
  orders → same hash (BTreeMap).
- `diff_finds_first_divergence`: two dumps differing in one entity of one chunk.

**Acceptance P1-T3:** hash stable across process runs; changing any single field changes the hash.

---

## P1-T4 Synthetic world generator

### Dataset sizes and config layer
The design's `tiny = 768²` gives 16-chunk shards with a 3×3 grid, which violates the P0 rule
"shard size multiple of a region (32 chunks)". Decision (record it): **tiny = 1536² world,
3×3 shards of 32 chunks (one region each)**. default = 4608², 96-chunk shards; stress =
9216², 192-chunk shards.

Create `config/datasets/tiny.toml`:
```toml
[world]
size_blocks = 1536
[shard]
size_chunks = 32
```
`default.toml` (empty tables are fine: `[world]` with `size_blocks = 4608`), `stress.toml`
(`size_blocks = 9216`, `size_chunks = 192`).

Change `sw_core::ConfigSources` (allowed for this ticket only): add
`pub datasets_dir: Option<PathBuf>` (set by `from_root` to `<root>/config/datasets`). In
`load()`, after the scenario layer and **before** overrides: determine the dataset name —
the last override whose key is `run.dataset` if any, else the merged table's `run.dataset` —
and merge `<datasets_dir>/<name>.toml` if it exists. Add a test: `--dataset tiny` yields
world 96 chunks, shard 32 chunks, 9 shards.

### Config section (append to default.toml, parsed by sw-sim `WorldgenConfig`)
```toml
[worldgen]
sea_level = 62
base_height = 64
height_amplitude = 40.0
height_scale = 384.0          # blocks per base noise period
height_octaves = 5
mountain_scale = 1024.0
mountain_amplitude = 48.0
cave_scale = 48.0
cave_octaves = 3
cave_threshold = 0.62
cave_min_y = -58
biome_scale = 1024.0
stone_variant_scale = 24.0
stone_variant_threshold = 0.55
dirt_depth = 3
trees_per_chunk_forest = 8
trees_per_chunk_plains = 1
tree_min_height = 4
tree_max_height = 6
zstd_level = 3
# ore: count per chunk, min_y, max_y, vein size
ore_coal = [20, 0, 128, 8]
ore_iron = [10, -64, 64, 6]
ore_gold = [4, -64, 32, 5]
ore_diamond = [1, -64, 16, 4]
```

### Noise
Use P11-T1's `sw_weather::noise` (see `P11-weather.md`): `OpenSimplex2::new(seed: u64)`,
`noise2(x, z) -> f64` in [-1,1], `noise3(x, y, z)`, and
`fbm2(&OpenSimplex2, x, z, octaves, lacunarity, gain)`, `fbm3(...)` normalized to [-1,1].
Each field gets its own `OpenSimplex2` seeded with `stream_seed(world_seed, Tick(0),
StreamKind::WorldGen, FIELD_ID)` where FIELD_ID: height=1, mountain=2, cave=3, temperature=4,
humidity=5, stone_variant=6.

### Column algorithm (per block column x,z; world coordinates)
1. `h = base_height + fbm2(height, x/height_scale, z/height_scale, height_octaves, 2.0, 0.5) * height_amplitude
       + max(0, fbm2(mountain, x/mountain_scale, z/mountain_scale, 3, 2.0, 0.5)) * mountain_amplitude`;
   `surface = floor(h)` clamped to `[min_y+8, max_y-16]`.
2. Biome from `t = noise2(temperature, x/biome_scale, z/biome_scale)`,
   `u = noise2(humidity, …)`: `t < -0.4` → Snowy; `t > 0.4 && u < -0.2` → Desert;
   `u > 0.2` → Forest; else Plains. Beach if `surface <= sea_level + 2` and not Snowy.
3. For y from min_y to max_y−1:
   - `y == min_y` → bedrock; `y <= min_y + 4` → bedrock with probability 1/2 from
     `rng(seed, Tick(0), WorldGen, morton_of_block_column ^ (y as u64))` — any deterministic
     per-block draw is fine, document it.
   - `y > surface` → air, or water source if `y <= sea_level`.
   - `y == surface` → Desert/Beach: sand; Snowy: grass_block (+ snow_layer above if air);
     else grass_block (dirt if under water).
   - `surface - dirt_depth <= y < surface` → sand (desert/beach) else dirt.
   - below: `y < 0` → deepslate else stone; if `fbm3(stone_variant, …/stone_variant_scale) > threshold`
     replace with granite/diorite/andesite chosen by `floor((noise+1)*1.5)`.
   - caves: if `cave_min_y < y < surface - 4` and `fbm3(cave, x/cave_scale, y/cave_scale, z/cave_scale, cave_octaves) > cave_threshold` → air.
4. Ores (per chunk): chunk rng = `rng(seed, Tick(0), StreamKind::WorldGen, chunk.stream_id())`;
   for each ore in fixed order coal, iron, gold, diamond: `count` veins; each vein: random
   start inside the chunk and y in range, then `size` random-walk steps (±1 on one axis),
   replacing stone/deepslate/granite/diorite/andesite only, **clipped to this chunk**.
5. Trees and towns use the **feature-origin technique** so the result is independent of
   generation order: to generate chunk C, loop over the 3×3 chunks around C in (x,z) order; for
   each such chunk K, derive K's feature list from `rng(seed, Tick(0), WorldGen, K.stream_id() ^ 0x7EE5)`
   (trees: count by K's biome at its center; each tree at random local (x,z), on K's surface
   computed by the column function); place every block of every feature **that falls inside C**.
   Tree: log column of height `tree_min_height..=tree_max_height`, leaves in a 5×5×2 layer below
   the top and a 3×3×2 layer at the top, skipping corners; only on grass/dirt surface above sea.
6. Towns and rails (scenario extras, optional): `WorldgenExtras { towns: Vec<Town>, rails: Vec<RailLine> }`
   deserialized from the scenario TOML `[[worldgen_extras.towns]] x, z, radius` and
   `[[worldgen_extras.rails]] x0, z0, x1, z1` (axis-aligned segments). Town: flatten a disc of
   `radius` to the surface height at its center (fill below with dirt, air above up to +12),
   plaza of cobblestone radius 6, houses on a ring (7×7 footprint, planks walls height 4,
   glass window per wall, planks roof, door gap), farms (9×9 farmland rows with wheat age 0
   and one water source in the middle), animal pens (planks fence ring 8×8). Positions
   derived from town rng `rng(seed, Tick(0), WorldGen, hash(x,z))`. Rails: at the terrain
   height at the segment start, a planks bed with straight rails on top and 3 blocks of air
   above; slopes are not needed. Towns/rails are features too: each chunk places only its own
   blocks (compute from the global description, clip to the chunk).
7. Heightmaps are maintained by `Chunk::set`.

### Chunk serialization (sw-world `codec.rs`)
```rust
#[derive(Serialize, Deserialize)]
pub struct ChunkRecord {
    pub version: u16,                        // 1
    pub pos: ChunkPos, pub min_y: i32,
    pub sections: Vec<SectionRecord>,        // { bits: u8, palette: Vec<u16>, data: Vec<u64> }
    pub block_entities: Vec<(LocalBlockPos, BlockEntity)>,
    pub scheduled: Vec<ScheduledUpdate>, pub next_seq: u64,
    pub entities: Vec<Entity>,               // resting entities, id order
}
pub fn encode_chunk(c: &Chunk, zstd_level: i32) -> Vec<u8>;   // b"SWCK" + u16 version LE + zstd(bincode(record))
pub fn decode_chunk(bytes: &[u8], cfg: &ValidatedConfig) -> Result<Chunk, CodecError>;
```
Also, for halo copies (P5) and client chunk packets (P7):
```rust
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SectionRecord { pub bits: u8, pub palette: Vec<u16>, pub data: Vec<u64> }
pub fn sections_of(c: &Chunk) -> Vec<SectionRecord>;               // blocks only, no entities
pub fn chunk_from_sections(pos: ChunkPos, min_y: i32, s: Vec<SectionRecord>) -> Result<Chunk, CodecError>;
pub fn encode_blocks_only(c: &Chunk, zstd_level: i32) -> Vec<u8>;   // zstd(bincode(Vec<SectionRecord>)), used for chunk packets
```
Bincode config: `bincode::config::standard()`. Decoding rebuilds heightmap and spatial grid.
Palettes are preserved exactly (required by the world hash). Test: round trip of random chunks
gives equal `hash_chunk`; unknown magic/version → error.

### Generator (sw-sim `worldgen/`)
```rust
pub struct Generator { cfg: ValidatedConfig, wg: WorldgenConfig, extras: WorldgenExtras, fields: Fields }
impl Generator {
    pub fn generate_chunk(&self, pos: ChunkPos) -> Chunk;        // pure function of (seed, cfg, extras, pos)
}
pub fn generate_dataset(cfg: &ValidatedConfig, extras: &WorldgenExtras, out_dir: &Path,
                        store_kind: StoreKind) -> Result<Manifest, GenError>;
```
- Parallelism: `rayon` over region files (region list in (x,z) order); inside a region
  generate 32×32 chunks sequentially; encode each; send `(shard, MortonKey, bytes)` to one
  writer thread per shard through a channel; the writer calls
  `ChunkStore::put_batch(&[(key, Tick(0), bytes), ...])` (generated chunks are version 0 —
  see P8-T1 versioned keys). Store content does not depend on write order.
- Output: `<out_dir>/shard-<id>/` store per shard (P8-T1 store at that path) and
  `<out_dir>/manifest.json`.
- `Manifest { seed, dataset, world_size_blocks, shard_size_chunks, chunk_count,
  total_bytes (compressed), avg_bytes_per_chunk, hash: String /*hex*/, per_shard: Vec<{shard, chunks, bytes}>,
  generation_ms }`. `hash` = xxh3-128 streamed over every (key bytes, version, value bytes) of
  every shard via `ChunkStore::scan_all`, shards in id order, keys ascending (read back from
  the stores after writing). This
  is the definition of "byte-identical dataset" (store *files* are not byte-comparable;
  record in DECISIONS).
- `sw gen-world --seed S --dataset tiny|default|stress [--out data/] [--extras scenarios/S02_towns.toml] [--store rocksdb|redb]`
  (default out dir `data/<dataset>-<seed>`), prints the manifest.

### Tests P1-T4
- `same_seed_same_chunks` (runs in CI): generate a 3×3-chunk area around a seam twice with
  `generate_chunk` and compare the encodings byte for byte.
- `same_seed_byte_identical_tiny` (marked `#[ignore]`, run manually in release): generate the
  full tiny dataset twice into two temp dirs and compare manifest hashes.
- `generation_order_independent`: generate chunks of a 4×4 area in (x,z) order and reverse
  order → identical encodings (feature-origin technique works).
- `seams_match_by_construction`: blocks on both sides of x = 512 (tiny seam) are those of the
  same continuous function (compare against generating one big area).
- `chunk_size_in_target_range` (logs average compressed size of 64 chunks; asserts 2–40 KB,
  report the actual number).
- Codec round trip tests (above).

**Acceptance P1-T4:** same seed → byte-identical dataset (manifest hashes equal across two
runs); default dataset generated and its size (chunks, bytes, avg KB/chunk, time) recorded in
`DECISIONS.md`.

---

## Decisions to record
- [P1-T1] Block registry (74 states, ids above) is content data in code, not config.
- [P1-T1] Palettes never shrink or reorder during play; codec preserves them exactly (hash covers palettes).
- [P1-T2] Entity kind dimensions/health live in `[entity_kinds]` config owned by sw-world.
- [P1-T2] "RNG stream position" needs no field: entity RNG is re-derived per tick from (seed, tick, Entity, id).
- [P1-T2] Leashed entities join their holder's group; group root = holder's bottom vehicle.
- [P1-T3] World hash uses an explicit `Canon` encoding (not serde); heightmap/grid/tags excluded, next_seq included.
- [P1-T4] tiny dataset = 1536² with 32-chunk shards (768² would break region alignment).
- [P1-T4] "Byte-identical dataset" = identical xxh3 over all (key, value) pairs in key order; store files themselves are not compared.
- [P1-T4] Features (trees, ores, towns) use the 3×3 feature-origin technique so output is independent of generation order.

## Definition of done
All four acceptance checks pass; `scripts/ci.sh --quick` green; clippy clean with the
world-crate bans (no HashMap in sw-world — use BTreeMap/LookupMap).
