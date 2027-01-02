# P2 — Rules, single-threaded (sw-rules)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 3, 7 ("Inside one island"),
> 10, 14 (degradation hooks), 15, 20 (P2).
> Depends on: **P0**, **P1-T1..T3** (sw-world types). Does **not** need P1-T4.

## What this project is for

sw-rules is the gameplay: movement and collision, combat, projectiles, items, explosions,
fluids, falling blocks, signals, random ticks, mob AI and spawning. It must know **nothing**
about shards, islands, messages or networking. It sees the world only through the
`IslandView` trait: owned chunks (read-write), halo and ghosts (read-only), and an outbox for
anything it wants to change but does not own. In this project the only implementation of
`IslandView` is a simple whole-world single-thread one (`testing::SimpleWorld`); P3 and P5
provide the island and shard implementations later, running the *same* rules code.

Determinism is the main requirement: identical inputs ⇒ identical outputs, bit for bit, no
matter how the world is split. That means: iterate in sorted orders only, RNG only from
`sw_core::rng(...)`, no wall clock, no `mul_add`, no parallel float reductions, positions in `f64`.

## Owned files
```
crates/sw-rules/**
config/default.toml   (append the [rules] section below)
```
Add to workspace deps if needed: nothing beyond sw-core/sw-world (`rand_core` for `RngCore`).

## Module layout
```
src/lib.rs          pub use; pub fn tick_island(...)
src/view.rs         IslandView trait, NearbyEntity, Ghost, OutboxEntry, RuleCounters, RulesCtx
src/config.rs       RulesConfig ([rules] section)
src/physics.rs      movement, collision, sweep, clamp, fall damage          (P2-T1)
src/combat.rs       melee, damage, knockback, death, drops                  (P2-T2)
src/projectile.rs   arrows, pearls                                          (P2-T2)
src/items.rs        pickup, merge, despawn                                  (P2-T2)
src/explosion.rs    compute_explosion, TNT fuse                             (P2-T3)
src/blocks.rs       scheduled updates, fluids, falling blocks, signals      (P2-T4)
src/random_tick.rs  crops, fire, leaf decay                                 (P2-T4)
src/ai.rs           goals, targeting, A* pathfinding                        (P2-T5)
src/spawn.rs        spawner, despawn, activation range                      (P2-T5)
src/scratch.rs      Scratch: reusable buffers (no allocation after warm-up)
src/testing.rs      SimpleWorld: whole-world IslandView for tests (pub, used by later crates' tests)
```

---

## Config: append to `config/default.toml`

```toml
[rules]
# physics (per kind gravity; blocks/tick²)
gravity_mob = 0.08          # player, zombie, skeleton, cow, sheep
gravity_item = 0.04         # item, primed_tnt, minecart, falling_block
gravity_arrow = 0.05
gravity_pearl = 0.03
drag_vertical = 0.98
drag_horizontal_air = 0.91
ground_friction = 0.6       # horizontal drag on ground = drag_horizontal_air * ground_friction
drag_projectile = 0.99
walk_speed = 0.216
sprint_speed = 0.28
air_control = 0.02
jump_velocity = 0.42
step_height = 0.6
sweep_step = 0.5            # max distance per collision sub-step (blocks)
safe_fall_distance = 3.0
fall_damage_per_block = 1.0
# combat
melee_range = 3.0           # must be <= limits.interaction_radius (validated)
player_melee_damage = 4.0
zombie_melee_damage = 3.0
skeleton_melee_damage = 2.0
knockback_horizontal = 0.4
knockback_vertical = 0.36
hurt_invulnerable_ticks = 10
mob_attack_cooldown = 20
respawn_x = 256.0
respawn_z = 256.0
# projectiles
arrow_speed = 3.0
arrow_damage_factor = 2.0
arrow_owner_grace_ticks = 5
arrow_stuck_lifetime = 1200
pearl_speed = 1.5
pearl_damage = 5.0
bow_cooldown = 40
# items
pickup_radius_h = 1.0
pickup_radius_v = 0.5
item_pickup_delay = 10
# explosions
tnt_power = 4.0
tnt_fuse = 80
chain_fuse_min = 10
chain_fuse_max = 30
explosion_ray_step = 0.3
explosion_step_decay = 0.225
explosion_exposure_samples = 3   # per axis (3x3x3)
# blocks
falling_check_delay = 2
# random ticks
crop_growth_chance = 0.333
fire_burnout_chance = 0.25
fire_spread_chance = 0.1
leaf_decay_chance = 0.2
leaf_decay_radius = 4
# AI
hostile_sight = 16.0
retarget_interval = 20
path_recompute_interval = 20
path_node_budget = 200
max_drop_height = 3
zombie_speed = 0.23
skeleton_speed = 0.25
cow_speed = 0.2
sheep_speed = 0.23
flee_speed_factor = 1.5
flee_ticks = 40
wander_chance = 0.0083      # per AI tick (≈1/120)
wander_radius = 8
zombie_attack_range = 1.5
skeleton_shoot_range = 12.0
skeleton_keep_distance = 8.0
activation_range = 32.0
ai_inactive_interval = 4
# spawning
spawn_interval_ticks = 20
passive_spawn_interval_ticks = 400
spawn_attempts_per_player = 4
spawn_area_radius_chunks = 8
spawn_min_distance = 24.0
spawn_max_distance = 128.0
despawn_far = 128.0
despawn_random_min = 32.0
despawn_random_chance = 0.00125   # 1/800 per tick
```
`RulesConfig` mirrors this (`#[serde(deny_unknown_fields)]`), loaded with
`cfg.ext_section::<RulesConfig>("rules")?.expect("[rules] missing")`, then `validate(&cfg)`:
`melee_range <= limits.interaction_radius`, `arrow_speed <= limits.max_entity_speed`,
`pearl_speed <= limits.max_entity_speed`, `tnt_power*2 <= max_explosion_radius*...`
(explosion reach is capped at `max_explosion_radius` anyway), speeds > 0, chances in [0,1].

`RulesCtx { cfg: ValidatedConfig (Arc or &), rules: RulesConfig, kinds: EntityKindTable }`
built once and shared read-only (`Arc<RulesCtx>`).

---

## P2-T1 IslandView trait and movement

### view.rs (exact API — later projects implement this trait)
```rust
pub trait IslandView {
    // ---- context
    fn tick(&self) -> Tick;
    fn world_seed(&self) -> u64;
    fn ctx(&self) -> &RulesCtx;

    // ---- blocks
    /// Owned or halo block. `None` = unreadable (outside owned ∪ halo, or chunk not loaded).
    fn block(&self, p: BlockPos) -> Option<BlockState>;
    fn is_owned(&self, c: ChunkPos) -> bool;      // writable by this view this tick
    fn is_readable(&self, c: ChunkPos) -> bool;   // owned ∪ halo
    /// Writes an owned block (updates heightmap/dirty). Returns false and changes nothing if not owned.
    fn set_block(&mut self, p: BlockPos, s: BlockState) -> bool;
    /// Schedules an update in the owning chunk at tick()+delay. false if not owned.
    fn schedule(&mut self, p: BlockPos, delay: u64, kind: UpdateKind) -> bool;
    /// Active (ticked) chunks of this view, ascending ChunkPos.
    fn active_chunks(&self) -> &[ChunkPos];
    /// Remove and return updates due at <= tick() for an owned chunk, in (due,pos,seq) order.
    fn pop_due_updates(&mut self, c: ChunkPos, out: &mut Vec<ScheduledUpdate>);
    /// 1 + highest solid y at (x,z), None if unreadable.
    fn height_at(&self, x: i32, z: i32) -> Option<i32>;
    fn sections_per_chunk(&self) -> i32;

    // ---- entities
    /// Owned entities stored in active chunks, ascending id.
    fn tickable_entities(&self, out: &mut Vec<EntityId>);
    fn entity(&self, id: EntityId) -> Option<&Entity>;               // owned only
    fn entity_mut(&mut self, id: EntityId) -> Option<&mut Entity>;
    /// Take an owned entity out for exclusive mutation. While taken, queries don't see it.
    fn take_entity(&mut self, id: EntityId) -> Option<Entity>;
    /// Put it back into the chunk it was taken from. If its position now belongs to another
    /// chunk, a crossing is queued and applied in finish_tick (section 6).
    fn put_entity(&mut self, e: Entity);
    fn remove_entity(&mut self, id: EntityId) -> Option<Entity>;
    fn ghost(&self, id: EntityId) -> Option<&Ghost>;
    /// Owned + ghost entities whose AABB intersects `area`, ascending id. Uses spatial grids.
    fn query_entities(&self, area: &Aabb, out: &mut Vec<NearbyEntity>);
    /// Queue a new entity (its `id` field is ignored). Ids are assigned at end of tick, in queue order.
    fn spawn(&mut self, e: Entity);
    /// Actions submitted this tick for an owned player (from client input), in submission order.
    fn player_actions(&self, player: EntityId) -> &[PlayerAction];

    // ---- outbox & counters
    fn push_outbox(&mut self, o: OutboxEntry);
    fn counters(&mut self) -> &mut RuleCounters;
    fn scratch(&mut self) -> &mut Scratch;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearbyEntity { pub id: EntityId, pub kind: EntityKind, pub pos: DVec3, pub aabb: Aabb,
                          pub health: f64, pub ghost: bool }

#[derive(Clone, Debug, PartialEq)]
pub struct Ghost { pub id: EntityId, pub kind: EntityKind, pub pos: DVec3, pub vel: DVec3,
                   pub yaw: f64, pub pitch: f64, pub health: f64, pub equipment: Equipment,
                   pub tick: Tick, pub owner: ShardId }

#[derive(Clone, Debug, PartialEq)]
pub enum OutboxEntry {
    BlockIntent { pos: BlockPos, expected: BlockState, new: BlockState, cause: IntentCause },
    Damage { target: EntityId, amount: f64, kind: DamageKind, knockback: DVec3, source: Option<EntityId> },
    Teleport { target: EntityId, dest: DVec3, damage: f64, cause: IntentCause },
    Explosion { center: DVec3, power: f64, seed: u64, source: Option<EntityId>,
                overlay: Vec<(BlockPos, BlockState)> },   // pre-explosion states of blocks this side destroyed
    ReadableEdge { id: EntityId },                        // entity stopped at readable edge → forced handoff
    PickupByGhost { item: EntityId, player: EntityId },   // owned item, ghost player
    GiveItem { player: EntityId, stack: ItemStack },      // stack for a player we don't own
    Cosmetic { pos: DVec3, kind: u16 },
    Alarm { what: &'static str, id: Option<EntityId> },   // writes outside footprint (should be 0)
}
pub enum IntentCause { Fluid, Signal, Fire, PlayerEdit, Rail, Teleport, Pickup }

pub use sw_world::PlayerAction; // defined in sw-world (P1-T2) so sw-proto can carry it too
pub enum DamageKind { Melee, Projectile, Explosion, Fall, Pearl }

#[derive(Default, Clone, Debug)]
pub struct RuleCounters { pub velocity_clamped: u64, pub spawned: u64, pub removed: u64,
    pub intent_dropped: u64, pub pathfind_budget_hits: u64, pub explosions: u64,
    pub scheduled_updates_run: u64, pub random_ticks: u64 }
```
`Scratch` holds reusable `Vec`s (ids, nearby, due updates, path open/closed sets, explosion
ray sets) — every function takes buffers from scratch and `clear()`s them instead of
allocating.

### The island tick (lib.rs) — fixed order (section 7 "Inside one island")
```rust
pub fn tick_island(v: &mut impl IslandView) {
    blocks::run_scheduled_updates(v);    // 1. due updates, chunks ascending, then (due,pos,seq)
    random_tick::run(v);                 // 2. random ticks
    entities_pass(v);                    // 3. entities ascending id: AI decision, movement
    interactions_pass(v);                // 4. melee, projectile hits, pickup, TNT/explosions
    cleanup_pass(v);                     // 5. deaths+drops, despawn, item merge, age++
    spawn::run(v);                       // 6. spawner (every spawn_interval_ticks)
    // the view's owner calls finish_tick() afterwards: applies chunk crossings and assigns spawn ids
}
```
`entities_pass`: `tickable_entities` into scratch; for each id: `take_entity`; if the entity is
a mob, run AI (P2-T5, activation-range rule); tick cooldowns (`saturating_sub(1)`); run
kind-specific logic (players: apply `input`; TNT: fuse; projectiles: flight with hit
detection storing hits in scratch); run physics; `put_entity`. Attacks decided by AI or
players are stored in `scratch.pending_attacks` (attacker, target), not applied yet.

### physics.rs
Per entity per tick, in this exact order:
1. **Forces.** `vel.y -= gravity(kind)`. Players: if `on_ground`, horizontal velocity =
   normalized(input.move_x, input.move_z) × (`sprint_speed` if sprint else `walk_speed`)
   (zero input ⇒ zero horizontal velocity); in air, add `input_dir × air_control`. Jump: if
   `input.jump && on_ground` then `vel.y = jump_velocity`. Mobs: AI already set horizontal vel.
2. **Clamp.** If `|vel| > limits.max_entity_speed` scale to exactly V_max and
   `counters.velocity_clamped += 1`. Clamp happens after all forces, before moving (section 10).
3. **Swept move.** displacement = vel. Split into `n = max(1, ceil(|disp| / sweep_step))`
   equal sub-steps. For each sub-step: if the chunk of the target position is not
   `is_readable` → stop here, keep velocity, push `OutboxEntry::ReadableEdge{id}`, end movement.
   Otherwise move with axis-separated collision in order **Y, X, Z**: compute the moved AABB,
   collect solid block cubes it overlaps (`block()` returning `Some(s)` with `s.info().solid`;
   `None` counts as solid), clamp the movement on that axis to contact, zero that velocity
   component. If Y movement was negative and got clamped ⇒ `on_ground = true`, else false.
   **Step-up:** if on_ground and an X or Z move was blocked, retry that horizontal move with the
   AABB raised by `step_height` (only if the raised box is free), then move down up to
   `step_height` until contact.
4. **World border.** Clamp `pos.x`, `pos.z` into `[0, world_size_blocks - ε]`, ε = 1e-6 (E29);
   zero the velocity component that hit the border.
5. **Drag.** `vel.y *= drag_vertical`; horizontal `*= drag_horizontal_air` (× `ground_friction`
   if on_ground); projectiles (arrow, pearl) use `drag_projectile` on all axes instead.
6. **Fall distance.** If moved down and not on_ground: `fall_distance += -dy`. On landing:
   damage `floor(max(0, fall_distance - safe_fall_distance) * fall_damage_per_block)` (only for
   players and mobs), then `fall_distance = 0`. Being in a water block resets fall_distance.
7. **Grid.** The view updates the chunk's spatial grid on `put_entity`.

**Vehicles and passengers.** Entities with `vehicle = Some(_)` skip steps 1–6. After a
vehicle finishes its own movement (still inside its turn), for each passenger (ascending id)
that is owned in this view: `pos = vehicle.pos + (0, vehicle height, 0)`, `vel = vehicle.vel`,
`on_ground = vehicle.on_ground`, `fall_distance = 0` (use `entity_mut`; the passenger is not
currently taken). A passenger that is not owned here is left alone (its owner is the same
shard in practice because groups transfer together).
**Minecart on rails:** if the block at the cart's feet is a rail: NorthSouth → snap x to the
block center and zero vel.x; EastWest → snap z and zero vel.z; ascending shapes add
`±rail_slope_accel` along the axis; no horizontal drag on rails; horizontal speed clamped to
`rail_max_speed`. Off rails, normal physics. Players riding a cart push it: cart vel +=
`input_dir × rail_push_accel`. Add to `[rules]`: `rail_max_speed = 0.4`,
`rail_push_accel = 0.02`, `rail_slope_accel = 0.0078`.
**Leash:** in AI (P2-T5), a mob with `leash_holder = Some(h)` where h is owned or a ghost:
if distance > `leash_follow_distance` (6.0) steer toward h at its kind speed; if distance >
`leash_max_distance` (10.0) steer toward h at 2 × its kind speed.
Add `leash_follow_distance = 6.0`, `leash_max_distance = 10.0` to `[rules]`. (Leash snapping
for oversized groups is the shard's job, P5-T5.)

Frozen entities: entities in inactive chunks are never returned by `tickable_entities`.

### testing.rs — `SimpleWorld`
Whole world, one owner, no halo, no ghosts: `BTreeMap<ChunkPos, Chunk>`; every loaded chunk is
owned, readable and active (or an explicit active set for tests); `spawn` queues;
`finish_tick()` applies crossings (in queue order) and assigns ids
`EntityId::new(ShardId(0), next_counter)` to queued spawns in queue order, then increments the
tick. Helpers: `SimpleWorld::flat(cfg, size_chunks, ground_y)`, `set_block`, `add_entity`,
`run_ticks(n)`, `hash()` (uses sw-world hash), `outbox()`, `set_actions(player, Vec<PlayerAction>)`
(consumed by the next tick, cleared by `finish_tick`), `set_input(player, PlayerInputState)`,
`add_ghost(Ghost)`.

### Tests P2-T1 (write first)
- `falling_lands_and_takes_damage`: player dropped from 20 blocks above flat ground lands on
  the ground block's top (y exact), `on_ground`, fall damage = floor(fall_distance − 3).
- `walking_into_wall_stops_at_contact`: player walking +x into a stone wall: final max.x ==
  wall x (within 1e-9), x velocity 0.
- `step_up_rules`: with full-cube blocks only, `step_height` 0.6 never climbs a 1-block
  step: walking into a 1-block step stops at contact; walking with `jump` climbs it. Also a
  unit test of the step-up routine itself with a fake 0.5-high collision box (call the
  collision helper directly) climbs.
- `velocity_clamp_counts`: set vel (10,0,0) ⇒ counter +1, |vel| ≤ 4.0 after clamp.
- `swept_movement_no_tunnelling`: entity with vel 4.0 toward a 1-block-thick wall 2 blocks
  away stops at the wall.
- `readable_edge_stops_and_reports`: SimpleWorld with an unreadable chunk: entity stops at the
  edge and the outbox has `ReadableEdge`.
- `chunk_crossing_applied_at_end`: an entity crossing a chunk boundary is still stored in the
  old chunk during the tick and in the new chunk after `finish_tick`.
- `world_border_clamp`: entity pushed past x=0 stays within `[0, world)`.

**Acceptance P2-T1:** falling, walking into walls and step-up behave as specified; clamp
counter increments on over-speed.

---

## P2-T2 Combat, projectiles, items

### Melee (combat.rs)
- Players: in entities_pass, process `player_actions(id)` in order:
  - `Attack(t)` → `scratch.pending_attacks.push((id, t))` if `cooldowns.melee == 0` and t's
    AABB center (owned or ghost) is within `melee_range`; then `cooldowns.melee = content.melee_cooldown_ticks`.
  - `Shoot`/`ThrowPearl` → spawn Arrow/Pearl (below) if the cooldown is 0.
  - `Place{pos,state}` / `Break{pos}` → only if `pos` center within `limits.interaction_radius`
    of the player's eye; owned chunk → `set_block_notify`; else `BlockIntent{expected: current
    (halo) state, new, cause: PlayerEdit}` (E14: the owner's expected-state check resolves
    races). Break of an owned block spawns an Item of that block (one drop).
  - `Mount(v)` (owned v, within interaction radius): set `vehicle`/`passengers` links both
    ways; `Dismount`: clear them; `Leash(m)` (owned mob): set `leash_holder`/`leashed`.
    If the target is a ghost → ignore (documented v1 limitation; mounting/leashing across a
    seam is not required by any edge case).
  - `Ignite{pos}` (within interaction radius, owned TNT block) → set AIR and spawn PrimedTnt
    with `tnt_fuse`; not owned → ignored (v1 limitation).
- Mobs: AI queues attacks (P2-T5).
- `interactions_pass` resolves pending attacks in (attacker id, target id) order:
  - Target owned in this view → `apply_damage(target, amount, kind, knockback, source)`.
  - Target is a ghost → `OutboxEntry::Damage{..}` (applied by its owner next tick, E15).
- `pub fn apply_damage(e: &mut Entity, amount: f64, kind: DamageKind, knockback: DVec3, rules: &RulesConfig) -> bool`
  (public: the shard uses it to apply `DamageIntent`s and teleport damage; returns false if
  ignored). If `cooldowns.hurt > 0` ignore (except `DamageKind::Pearl` and `Fall`); absorption absorbs first; `health -= rest`;
  `vel += knockback` (knockback = horizontal unit vector attacker→target ×
  `knockback_horizontal`, y = `knockback_vertical`); `cooldowns.hurt = hurt_invulnerable_ticks`.
  Damage amounts: player `player_melee_damage`, zombie `zombie_melee_damage`, skeleton `skeleton_melee_damage`.
- Death (cleanup_pass, ascending id): any owned entity with `health <= 0`:
  - Mobs: drops via entity RNG `rng(seed, tick, StreamKind::Entity, id)`: cow beef 1–3; sheep
    mutton 1–2 + wool 1; zombie rotten_flesh 0–2; skeleton bone 0–2 and arrow 0–2. Each stack
    spawns an Item entity at the mob position with `pickup_delay = item_pickup_delay` and
    velocity `(rand−0.5)*0.2, 0.2, (rand−0.5)*0.2`. Then remove the mob (`counters.removed += 1`).
  - Players: drop every inventory stack as items, then respawn: position
    (`respawn_x`, `height_at` or `sea_level + 1` if unreadable, `respawn_z`), health = max,
    velocity 0, fall 0, empty inventory, `flags.dead = false`. Players are never removed by
    death. The position may now be outside this shard's area; the shard's phase-8
    classification (P5) sees it beyond hysteresis and hands it off as a forced handoff.

### Projectiles (projectile.rs)
- Shooting: skeleton AI or a player `shoot` action spawns an Arrow at eye height
  (pos.y + height×0.85) with velocity = unit(aim) × `arrow_speed`, `owner = shooter`.
  Throwing a pearl spawns Pearl with `pearl_speed`, owner = thrower, `cooldowns.pearl = 20`.
- Flight (entities_pass): before physics, sweep the segment `pos → pos+vel` against:
  blocks (first solid block along the segment, stepping 0.1) and entities from
  `query_entities(segment bounding box expanded by 0.3)` excluding itself and its owner while
  `age < arrow_owner_grace_ticks`, using ray-vs-AABB slab test. The earliest hit wins; ties
  → smaller entity id. Record the hit in `scratch.projectile_hits`; move the projectile to
  the hit point.
- Resolution (interactions_pass, ascending projectile id):
  - Arrow hits entity: damage = `ceil(|vel| × arrow_damage_factor)`; owned target → apply;
    ghost → `Damage` outbox (E15); remove arrow.
  - Arrow hits block: vel = 0, stays ("stuck"); removed when `age >= arrow_stuck_lifetime`.
  - Pearl hits anything: destination = the pearl position just before the hit; remove the pearl;
    if the owner is an owned entity in this view and alive → teleport locally: `pos = dest`,
    `vel = 0`, `fall_distance = 0`, dismount (clear vehicle/passenger links on both sides),
    `apply_damage(pearl_damage, Pearl)` ignoring hurt cooldown; else push
    `Teleport{target: owner, dest, damage: pearl_damage, cause: Teleport}` (P6 routes it).
    If owner is missing *and* this is a SimpleWorld (single world) → drop, `intent_dropped += 1`.

### Items (items.rs)
- `pickup_delay` counts down each tick.
- Pickup (interactions_pass): for each owned **player** ascending: area = player AABB
  expanded by (`pickup_radius_h`, `pickup_radius_v`, `pickup_radius_h`); for each Item in
  `query_entities(area)` ascending with `pickup_delay == 0`: if the item is owned → add to
  inventory (merge into first slot with same kind and room, else first empty slot; if no room
  skip), remove the item entity. Ghost items are ignored by the player's owner (the item's
  owner handles it, see below).
- For each owned **item** whose area contains a **ghost player** (and no owned player took
  it this tick): push `PickupByGhost{item, player}` — P5 turns it into an intent flow (E18).
- Merge (cleanup_pass): items ascending id; for each item A, every item B with id > A, same
  kind, owned, `|A.pos − B.pos| <= content.item_merge_radius`, and combined count ≤ max stack
  → A.count += B.count, remove B.
- Despawn: `age >= content.item_lifetime_ticks` → remove. `age += 1` for all ticked entities.

### Tests P2-T2
- `scripted_duel`: two players 2 blocks apart attack each other every tick for 100 ticks
  (cooldown 10): assert exact health values and knockback positions at ticks 1, 11, 21
  (compute expected in the test from the config constants).
- `zombie_kills_cow_drops_items`: cow dies → 1–3 beef items exist; total item count
  deterministic for a fixed seed (pin the number).
- `arrow_hits_mob`: skeleton-less: spawn an arrow aimed at a zombie 10 blocks away: zombie
  health drops by `ceil(speed*2)` on the hit tick.
- `pearl_teleports_owner`: player throws a pearl onto flat ground: at the landing tick + 0
  (single world) the player is at the landing spot, health −5.
- `items_merge_and_despawn`: two identical items 0.3 apart merge into the lower id; an item
  despawns exactly at `item_lifetime_ticks`.
- `pickup_respects_delay_and_inventory`.

**Acceptance P2-T2:** scripted duel and pearl test produce expected health and positions.

---

## P2-T3 Explosions (explosion.rs)

```rust
pub struct ExplosionInput { pub center: DVec3, pub power: f64, pub seed: u64, pub source: Option<EntityId> }
pub struct EntityHit { pub id: EntityId, pub damage: f64, pub knockback: DVec3 }
#[derive(Default)]
pub struct ExplosionEffects {
    pub destroyed: Vec<(BlockPos, BlockState)>,   // ascending pos; old state; excludes TNT
    pub primed: Vec<(BlockPos, u32)>,             // TNT blocks to prime, with fuse
    pub entity_hits: Vec<EntityHit>,              // ascending id
}
/// Pure and deterministic. `block` reads the world as it was BEFORE this explosion.
/// `owned` filters which blocks/entities the caller may affect.
pub fn compute_explosion(
    input: &ExplosionInput,
    block: &dyn Fn(BlockPos) -> Option<BlockState>,
    entities: &[NearbyEntity],                    // candidates (owned side only), any order
    owned: &dyn Fn(ChunkPos) -> bool,
    rules: &RulesConfig, limits: &LimitsConfig,
    out: &mut ExplosionEffects,
);
```
Algorithm:
1. `rng = ChaCha8Rng::seed_from_u64(input.seed)` (rand_core `SeedableRng`).
2. **Rays.** For i, j, k in 0..16 (nested in that order) where any of i, j, k is 0 or 15
   (1352 rays): `d = normalize(i/15*2−1, j/15*2−1, k/15*2−1)`; draw `r = rng.next_u64() as f64
   / 2^64` **for every ray, before any filtering** (so filtering never changes draws);
   `intensity = power × (0.7 + 0.6 r)`; `p = center`; loop: `bp = floor(p)`; if
   `|p − center| > limits.max_explosion_radius` break; `s = block(bp).unwrap_or(AIR)`;
   if not air: `intensity -= (s.info().blast_resistance + 0.3) × explosion_ray_step`;
   if `intensity > 0` and not air → insert bp into a `BTreeSet`; `p += d × explosion_ray_step`;
   `intensity -= explosion_step_decay`; stop when `intensity <= 0`.
3. **Blocks.** For each pos in the set ascending with `owned(pos.chunk())`: TNT →
   `primed.push((pos, fuse))` with `fuse = chain_fuse_min + (ChaCha8Rng::seed_from_u64(input.seed ^ pos.chunk().morton().0 ^ ((pos.y as u64) << 1)).next_u64() % (chain_fuse_max − chain_fuse_min + 1))`;
   everything else → `destroyed.push((pos, s))`.
4. **Entities.** For each candidate ascending id with `owned(chunk of its pos)`:
   `c = center of its AABB`; `dist = |c − center| / (2 × power)`; skip if `dist > 1`.
   Exposure: sample `n = explosion_exposure_samples` points per axis evenly inside the AABB
   (n³ points, fixed order); for each, march from the point to `center` in 0.3 steps; the point is
   *exposed* if no solid block (via `block`) is hit. `exposure = exposed / n³`.
   `impact = (1 − dist) × exposure`; `damage = floor((impact² + impact) / 2 × 7 × 2 × power + 1)`;
   `knockback = normalize(c − center) × impact`. Push if damage > 0.

Applying (in the island tick, interactions_pass, explosions in ascending source-id order;
TNT with `fuse == 0` explodes this tick):
- `seed = stream_seed(world_seed, tick, StreamKind::Explosion, source_id)`.
- candidates = `query_entities(sphere box of radius 2×power)` filtered to owned.
- `compute_explosion(... owned = view.is_owned ...)`; set destroyed blocks to AIR
  (notify neighbors for falling blocks), remove primed TNT blocks and spawn PrimedTnt entities
  with their fuse, apply damage + knockback to owned entities.
- If the sphere `center ± max_explosion_radius` touches any chunk that is **not owned**,
  push `OutboxEntry::Explosion{center, power, seed, source, overlay}` where `overlay` =
  `destroyed` (the pre-explosion states of blocks this side destroyed). The receiving side
  replays `compute_explosion` with its own `owned`, reading blocks through the overlay first
  (so it sees the same pre-explosion world, even though its halo copy is already updated).
  One outbox entry per explosion; P5 turns it into one `ExplosionEvent` per affected neighbor.
- `counters.explosions += 1`.

PrimedTnt: `fuse` decrements each tick in entities_pass; at 0 it explodes with `tnt_power`
and is removed. TNT placed/ignited by signal (P2-T4) uses `tnt_fuse`.

### Tests P2-T3
- `same_inputs_same_crater`: explode at a fixed point in a generated-like test terrain twice ⇒
  identical effects.
- proptest `ownership_filter_union_equals_unfiltered`: random center/power/seed and a random
  split plane `x < k` ⇒ effects(owned = x<k) ∪ effects(owned = x≥k) == effects(owned = all),
  for both blocks and entities.
- `tnt_chain_reaction`: TNT line of 3 blocks: igniting the first primes the others with fuses
  in [10, 30].
- `explosion_damages_and_knocks_back`: zombie 3 blocks away takes the computed damage and is
  pushed away.
- `overlay_replay_matches`: explode at x=100 in a world; compute with owned x<104 and apply;
  then replay with owned x≥104 reading the *mutated* world through the overlay ⇒ union equals
  the unfiltered result on the original world.

**Acceptance P2-T3:** same inputs → same crater; filtering by two ownership predicates and
unioning equals the unfiltered result.

---

## P2-T4 Block updates: fluids, falling blocks, signals, random ticks

### Scheduled updates (blocks.rs)
`run_scheduled_updates`: for each active chunk ascending, `pop_due_updates` into scratch, and
dispatch each in order: `Fluid` → `fluid_step`, `FallCheck` → `fall_check`,
`Signal` → `signal_update`, `NeighborChanged` → `neighbor_changed`.
`counters.scheduled_updates_run += 1` each.

`set_block_notify(v, pos, state)` is the helper every rule uses to change a block: sets it,
then for pos and its 6 neighbors: if the block `falls` → schedule `FallCheck` with
`falling_check_delay`; if it is a wire or signal_source → schedule `Signal` delay 1; if it is a
fluid → schedule `Fluid` with its cadence.

### Fluids
Cadence: water `limits.water_step_ticks`, lava `limits.lava_step_ticks`; max level water 7,
lava 3. `can_flow_into(target, kind, level)` = target is AIR, or `replaceable` non-fluid
(wheat, fire, snow_layer), or the **same** fluid kind with level > `level`. Other-kind fluid ⇒ false.

`fluid_step(pos)`: `s = block(pos)`; if not a fluid return. (kind, L):
1. below = pos − y. If `can_flow_into(below, kind, 1)` → write `(kind, 1)` there (falling
   fluid restarts at level 1) and **do not** spread horizontally.
2. Else if `L < max`: for neighbors in fixed order −x, +x, −z, +z: if
   `can_flow_into(n, kind, L+1)` → write `(kind, L+1)`.
3. "write" = if `is_owned(chunk)` → `set_block_notify` (which schedules the target's own Fluid
   step at the cadence); else push `BlockIntent{pos: n, expected: <state read from halo>,
   new: fluid(kind, level), cause: Fluid}` (the receiver schedules its own follow-up flow, E12).
Flowing fluid never recedes (documented simplification). Placing a source (tests, builders)
uses `set_block_notify`.

### Falling blocks
`fall_check(pos)`: if block `falls` and the block below is AIR/replaceable/fluid → set pos to
AIR (notify) and spawn a `FallingBlock` entity at (x+0.5, y, z+0.5) with `block = Some(state)`.
FallingBlock physics uses `gravity_item`. When `on_ground` after movement: target =
`floor(pos)`; if target is AIR/replaceable and owned → `set_block_notify(target, state)`, remove
entity; else spawn an Item of that block kind and remove the entity.

### Signals
Wire = `signal_wire(power)` states; `signal_source` is always power 15.
`signal_update(pos)`:
1. BFS over wires from `pos` through the 4 horizontal neighbors at the same y, reading via
   `block()` (owned or halo), up to `limits.signal_propagation_blocks` steps. Collect region
   R (ascending pos order for all later loops) and frontier F (wires at exactly max steps).
2. Recompute power for wires in R by relaxation: seeds = wires in R that are 6-adjacent to a
   `signal_source` (power 15); power(w) = max(seed 15, max over neighbor wires in R of power−1),
   min 0. Iterate (BFS from seeds in ascending order) until stable.
3. For each wire in R whose computed power differs from its current state: owned →
   `set_block` (without re-scheduling itself); not owned → `BlockIntent{expected: current
   halo state, new: wire(p), cause: Signal}`.
4. For each wire in F that changed → schedule `Signal` at it with delay 1 (continues next tick).
5. TNT ignition: every owned TNT block 6-adjacent to an owned wire with power > 0 → set AIR
   and spawn PrimedTnt with `tnt_fuse`.
Receiver rule (implemented by the view owner in P5, documented here): when a `Signal`
BlockIntent is applied at tick N+1, schedule `Signal` at that pos with **delay 0** (due N+1,
processed in step 1) so a seam adds exactly +1 tick (E13).

### Random ticks (random_tick.rs)
For each active chunk ascending: `r = rng(seed, tick, StreamKind::ChunkRandomTick, chunk.stream_id())`;
for section index 0..sections ascending: `content.random_ticks_per_section` times: draw
`v = r.next_u32()`; `x = v & 15`, `z = (v >> 4) & 15`, `y = (v >> 8) & 15` → block in that
section. Effects (probability draws `r.next_u64() as f64 / 2^64` from the same `r`, in order):
- wheat age < 7: with `crop_growth_chance` → age+1.
- fire: with `fire_burnout_chance` → AIR; else for each of 6 neighbors in fixed order
  (−x,+x,−y,+y,−z,+z) that is `flammable`: with `fire_spread_chance` → owned: set fire;
  not owned: `BlockIntent{expected: state, new: FIRE, cause: Fire}`.
- oak_leaves: if no oak_log within Chebyshev `leaf_decay_radius` (reads may use halo; unreadable
  counts as "log present" to be safe) → with `leaf_decay_chance` → AIR.
`counters.random_ticks += 1` per position. Weather modifiers are added by P11-T2 through a
hook; define it now:
```rust
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WeatherValues { pub kind: u8 /*0 clear,1 overcast,2 rain,3 snow,4 thunder*/, pub rain: f64, pub thunder: f64, pub temperature: f64 }
pub trait WeatherHook: Sync { fn sample(&self, x: i32, z: i32) -> WeatherValues; }
pub struct NoWeather; // returns WeatherValues::default()
```
and add to `IslandView`: `fn weather(&self) -> &dyn WeatherHook;` (SimpleWorld returns
`&NoWeather`). P2 does not use the values yet.

### Tests P2-T4
- `flood_fill_water`: source on a flat 20×20 basin: expected levels at ticks 5, 10, 35
  (pin the full block layout of a 9×9 window around the source at those ticks).
- `water_falls_then_spreads`.
- `lava_cadence_30`: lava spreads only on ticks multiple of 30 after placement.
- `sand_falls_and_lands`.
- `signal_line_20_blocks`: source + 20 wires: after tick N+1 wires 1..15 powered 15..1? (power
  decays by 1 per wire: wire k has power 15−k+1); wires beyond 15 steps get updated the next tick.
- `signal_ignites_tnt`.
- `random_ticks_deterministic`: two runs, same seed ⇒ same hash; different seed ⇒ different.

**Acceptance P2-T4:** flood-fill and signal scripted tests match expected block states at chosen ticks.

---

## P2-T5 Mob AI and spawning

### Activation range (spawn.rs / ai.rs)
Mob AI runs only if a player (owned or ghost, via `query_entities` with a box of
`activation_range`) is within `activation_range`, **or** `(tick + id.counter()) %
ai_inactive_interval == 0`. Movement (physics) always runs.

### Goals (ai.rs), evaluated when AI runs
- Hostile (zombie, skeleton): every `retarget_interval` ticks (`(tick + id.counter()) % retarget_interval == 0`)
  or when the target is gone: target = nearest player (owned or ghost) within `hostile_sight`,
  ties → lower id. Target present ⇒ `Goal::Chase`.
  - Zombie: if target AABB center within `zombie_attack_range` and `cooldowns.melee == 0` →
    queue attack, `cooldowns.melee = mob_attack_cooldown`.
  - Skeleton: if distance ≤ `skeleton_shoot_range` and `cooldowns.bow == 0` and a
    line-of-sight ray (0.3 steps, solid blocks block) is clear → spawn Arrow at the target,
    `cooldowns.bow = bow_cooldown`; stop approaching inside `skeleton_keep_distance`.
- Passive (cow, sheep): if `cooldowns.hurt > 0` (recently hit) → `Goal::Flee` for `flee_ticks`
  away from the attacker/damage direction at speed × `flee_speed_factor`. Else Idle → with
  `wander_chance` (entity RNG) pick a random point within `wander_radius` on the surface ⇒ `Wander`.
- Chase/Wander use a path: recompute every `path_recompute_interval` ticks or when the goal
  moved > 2 blocks from the path end. Follow: head to the next waypoint's center;
  horizontal vel = dir × kind speed; jump if next waypoint is higher and on_ground; pop the
  waypoint when within 0.35 horizontally.

### A* (ai.rs)
- Node = `BlockPos` of the feet. Walkable: block below solid, feet and head blocks not solid
  (and readable: `block()` returns `Some`).
- Moves: 4 horizontal neighbors at same y (cost 1); step up 1 (cost 1.5, needs head room at
  +2); drop down 1..=`max_drop_height` (cost 1 + 0.1×drop).
- Heuristic: |dx| + |dz| + |dy|.
- Open set `BinaryHeap` ordered by (f, h, pos) — all integer or exact floats; closed set
  `BTreeSet` or a `LookupSet` (allowed in sw-rules, never iterated) — reuse from scratch.
- Budget: stop after `path_node_budget` expansions ⇒ `counters.pathfind_budget_hits += 1`
  and return the path to the explored node with the smallest h (ties smallest pos) —
  **partial path** (E16: the mob walks toward the halo edge, then transfers and continues).
- Output excludes the start; stored in `ai.path`.

### Spawner (spawn.rs), runs when `tick % spawn_interval_ticks == 0`
For each owned player p, ascending id:
1. Area = chunks within `spawn_area_radius_chunks` (Chebyshev) of p's chunk.
2. Count hostile mobs in the area: owned + ghosts (via `query_entities` over the area box) —
   counting ghosts prevents double spawning at seams (E17).
3. If count < `content.hostile_mob_cap`: `r = rng(seed, tick, StreamKind::Spawner, p.id.0)`;
   `spawn_attempts_per_player` attempts: pick a random chunk of the area; **skip if not
   owned**; random (x,z) in it; y = `height_at`; require distance to p in
   [`spawn_min_distance`, `spawn_max_distance`], block below solid, feet/head AIR; spawn Zombie
   or Skeleton (one draw, 50/50). Count spawned toward the cap immediately.
4. Every `passive_spawn_interval_ticks`: same with `passive_mob_cap`, requires grass_block below,
   Cow or Sheep.
Despawn (cleanup_pass, hostiles only): no player (owned or ghost) within `despawn_far` →
remove; else if nearest player farther than `despawn_random_min` → remove with
`despawn_random_chance` (entity RNG). `counters.spawned/removed` updated.

### Tests P2-T5
- `population_stabilizes_near_cap` (release-friendly; mark `#[ignore]` if > 60 s in debug):
  flat 64×64-chunk SimpleWorld, 4 players far apart standing still, config override
  `hostile_mob_cap = 20` → run 12,000 ticks (10 min); over the last 2,000 ticks the hostile
  count stays within [0.7, 1.05] × cap × players. A fast variant (2,000 ticks, cap 5) runs in CI.
- `pathfinding_respects_budget`: goal behind a long wall: expansions ≤ budget, counter +1,
  partial path moves closer to the goal.
- `path_around_obstacle`: exact path length on a small maze.
- `zombie_chases_and_hits_player`.
- `passive_flees_when_hurt`.
- `activation_range_ai_every_4th_tick`: far mob's AI (goal changes) only on ticks where
  `(tick + id) % 4 == 0`.
- `ghost_counts_toward_cap`: SimpleWorld test hook to inject ghosts (add `add_ghost` to
  SimpleWorld) ⇒ no spawns when ghosts fill the cap.

**Acceptance P2-T5:** mob population stabilizes near caps in a 10-minute single-thread run;
pathfinding respects node budget.

---

## Global test: determinism
`rules_deterministic_10k_ticks`: SimpleWorld with players (scripted inputs from a seeded
generator), mobs, TNT and water; run twice ⇒ identical `hash()` every 100 ticks.

## Decisions to record
- [P2-T1] Spawned entities get ids at end of tick in queue order (by the view owner), so parallel islands stay deterministic.
- [P2-T1] Entities interact with blocks only (no entity-entity pushing) — not needed by the architecture.
- [P2-T1] Unreadable blocks count as solid for collision.
- [P2-T2] Player death = drop inventory + respawn at config point (never removed).
- [P2-T3] Explosion RNG = ChaCha8 seeded from the event seed, one draw per ray before filtering; destroyed blocks drop nothing.
- [P2-T3] ExplosionEvent carries an overlay of pre-explosion states of blocks the source side destroyed, so replay sees the same world.
- [P2-T4] Flowing fluids never recede; other-kind fluids do not mix.
- [P2-T4] Random ticks use a per-chunk RNG stream (section 15), not per-island (section 7 wording), because island membership changes.
- [P2-T4] Signal BlockIntents are applied with a delay-0 Signal update at the receiver, so a seam adds exactly +1 tick.

## Definition of done
Every acceptance test above passes; `rules_deterministic_10k_ticks` passes; clippy clean
(no HashMap, no wall clock); no allocation in `tick_island` after the first tick (P10 will
enforce with a counting allocator — use `Scratch` buffers now).
