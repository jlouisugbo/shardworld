# P11 — Weather (sw-weather; effects hooks in sw-rules/sw-shard)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` section 11 (all), 16 (E31), 20 (P11).
> Dependencies:
> - **P11-T1** (noise field): needs only **P0**. Run it early — **P1-T4's world generator
>   uses this project's noise functions.**
> - **P11-T2** (weather effects): needs **P2** (random-tick hook), **P6** (shard actor) and
>   **P7-T2** (client packets) merged.

## What this project is for

Weather is a pure function of (x, z, tick, seed): every shard computes the same weather
anywhere with **zero messages**, and storms drift across seams unbroken. Noise fields for
humidity and instability are advected by a global wind and slowly evolve over time; a coarse
lattice cache keeps evaluation cheap. T2 connects weather to the game: rain and thunder per
player, fire, crops, snow, lightning, and PNG frames showing storms crossing seams.

## Owned files
```
crates/sw-weather/**
crates/sw-rules/src/random_tick.rs   (P11-T2: use the WeatherHook; add lightning) — hook only
crates/sw-shard/src/weather.rs       (P11-T2: lattice cache per shard, hook impl, player intensity)
crates/sw-sim/src/frames.rs          (P11-T2: add weather frames next to islands frames)
config/default.toml                  (owns [weather])
```
No new external deps except `image` (already added by P3) for frames.

## Config
```toml
[weather]
humidity_scale = 2048.0
humidity_octaves = 4
instability_scale = 1024.0
instability_octaves = 3
time_scale_ticks = 24000.0      # tau
wind_base_speed = 0.008         # blocks/tick
wind_gust_amplitude = 0.004     # per sinusoid, 3 sinusoids ⇒ |wind| ≤ 0.02
wind_periods_ticks = [36000.0, 91000.0, 240000.0]
lattice_spacing_blocks = 64     # one sample per 4×4 chunks
lattice_refresh_ticks = 20
overcast_humidity = 0.60
rain_humidity = 0.75
rain_span = 0.15                # intensity = clamp((h - 0.75)/0.15, 0, 1)
thunder_instability = 0.8
snow_below_temperature = 0.15
temperature_base_c = 15.0
temperature_biome_amplitude = 15.0
temperature_biome_scale = 1024.0
season_amplitude_c = 10.0
season_period_ticks = 2304000.0
day_amplitude_c = 5.0
day_period_ticks = 24000.0
temperature_noise_c = 1.0
intensity_max_step = 0.01       # per tick per player smoothing
lightning_base_chance = 0.00005 # per active chunk per tick at full thunder
lightning_damage = 5.0
lightning_radius = 3.0
fire_extinguish_chance = 0.5
crop_rain_multiplier = 1.5
frames = true
frame_interval_ticks = 200
```

---

## P11-T1 Noise field

### OpenSimplex2 (sw-weather `noise.rs`) — hand-written for determinism control
Port the public-domain (CC0) reference **OpenSimplex2** ("fast" variant by K.jpg /
KdotJPG, `OpenSimplex2.java`) `noise2` and `noise3_ImproveXY`-style 3-D evaluation to Rust
with `f64` everywhere, the same gradient tables and the same `i64` wrapping seed hashing
(`wrapping_mul`, `wrapping_add`, `>>`) as the reference. No `mul_add`, no SIMD, no parallel
reductions.
```rust
pub struct OpenSimplex2 { seed: i64 }
impl OpenSimplex2 {
    pub fn new(seed: u64) -> Self;                         // seed as i64 bit pattern
    pub fn noise2(&self, x: f64, y: f64) -> f64;           // ≈[-1, 1]
    pub fn noise3(&self, x: f64, y: f64, z: f64) -> f64;   // ≈[-1, 1]
}
/// Fractional Brownian motion, normalized by the sum of amplitudes to ≈[-1, 1].
pub fn fbm2(n: &OpenSimplex2, x: f64, y: f64, octaves: u32, lacunarity: f64, gain: f64) -> f64;
pub fn fbm3(n: &OpenSimplex2, x: f64, y: f64, z: f64, octaves: u32, lacunarity: f64, gain: f64) -> f64;
```
Octave k uses frequency `lacunarity^k`, amplitude `gain^k`, summed in increasing k order.
Tests: golden values (pin 5 values of noise2 and noise3 for seed 42 after the first run);
range check over 100k samples within [-1.05, 1.05]; continuity (|n(x+1e-4) − n(x)| small).

### Fields (sw-weather `field.rs`)
Field seeds: `stream_seed(world_seed, Tick(0), StreamKind::Weather, k)` with k = 1 humidity,
2 instability, 3 temperature noise, 4 wind phases.

**Wind (closed form, decision):** the design allows "derive it in closed form from a smooth
wind function". Use
`w(t) = base + Σ_{i=1..3} a · (cos(ω_i t + φ_i), sin(ω_i t + ψ_i))` with `base` a vector of
length `wind_base_speed` at angle θ0, `a = wind_gust_amplitude`, `ω_i = 2π / period_i`,
θ0, φ_i, ψ_i drawn from the wind-phase stream. Then the accumulated offset is exact:
`W(t) = base · t + Σ a · (sin(ω_i t + φ_i) − sin φ_i, −cos(ω_i t + ψ_i) + cos ψ_i) / ω_i`.
O(1) for any tick (works at tick 2^32, E34), |w| ≤ 0.02 blocks/tick. (Same binary ⇒ same
`sin` results on every process; cross-platform bit-equality of libm is not required in v1 —
record it.)

**Samples** at world position (x, z) and tick t (`f64` of `t.0`):
- `humidity = (fbm3(H, (x − Wx)/s_h, (z − Wz)/s_h, t/τ, 4, 2, 0.5) + 1) / 2` clamped [0,1]
- `instability` likewise with its scale/octaves.
- `temperature = base_c + biome_amp · noise2(T, x/biome_scale, z/biome_scale)
   + season_amp · sin(2π t / season_period) + day_amp · sin(2π t / day_period)
   + noise_c · noise3(T, x/64, z/64, t/τ)` (temperature is not advected).
- `kind`: Clear if h < 0.60; Overcast if h < 0.75; else Rain (Snow if temperature <
  `snow_below_temperature`), Thunderstorm if also instability ≥ 0.8.
- `rain_intensity = clamp((h − 0.75) / 0.15, 0, 1)`; `thunder_intensity = rain_intensity` if
  thunderstorm else 0.
```rust
pub struct WeatherModel { cfg: WeatherConfig, h: OpenSimplex2, i: OpenSimplex2, t: OpenSimplex2, wind: Wind }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatherSample { pub humidity: f64, pub instability: f64, pub temperature: f64,
                           pub kind: WeatherKind, pub rain: f64, pub thunder: f64 }
impl WeatherModel { pub fn new(world_seed: u64, cfg: WeatherConfig) -> Self;
                    pub fn wind_offset(&self, t: Tick) -> (f64, f64);
                    pub fn sample_exact(&self, x: f64, z: f64, t: Tick) -> WeatherSample; }
```

### Lattice cache (sw-weather `lattice.rs`)
- Lattice points at block coordinates `(i × 64, j × 64)` (global indices i, j — never
  shard-relative), values computed with `sample_exact` at the refresh tick
  `t_ref = t − (t mod lattice_refresh_ticks)`.
- `WeatherLattice::for_area(model, rect: ChunkRect, t)` covers the rect plus a **one-point
  margin** on every side; `refresh(t)` recomputes all points when `t_ref` changes (every 20 ticks).
- `at(x, z) -> WeatherSample`: bilinear interpolation of humidity/instability/temperature
  from the 4 surrounding points (weights from `(x − x0)/64`), then derive kind/intensities
  from the interpolated values. Positions outside the covered area ⇒ `sample_exact` fallback
  (counted).
- Two shards computing the same global lattice point get the bit-identical value (pure
  function of the point coordinates, t_ref and seed).

Tests:
- `shared_points_identical`: lattices for S0's and S1's rects (tiny and default layouts) at
  several ticks: every lattice point present in both caches is bit-identical.
- **E31** `rain_continuous_across_seam`: for z in steps of 7 blocks along the seam and ticks
  0..2000 step 20: `|S0.at(512 − 1e-6, z).rain − S1.at(512, z).rain| < 0.01`.
- `storms_move_with_wind`: the humidity pattern at t and t+Δ matches when shifted by W(t+Δ)−W(t)
  (correlation > 0.9 with τ very large).

**Acceptance P11-T1:** two shards compute identical lattice values at shared points; E31 passes.

---

## P11-T2 Weather effects

1. **Hook:** P2 defined `sw_rules::WeatherHook { fn sample(&self, x: i32, z: i32) -> WeatherValues }`
   and `IslandView::weather()` (plain values; sw-rules must not depend on sw-weather). Implement
   it in sw-shard over the shard's `WeatherLattice` (kind codes 0 clear, 1 overcast, 2 rain,
   3 snow, 4 thunder) and pass it through `IslandCtx` (add `weather: &'a dyn WeatherHook`).
2. **Random-tick effects** (sw-rules `random_tick.rs`), only for sky-exposed blocks (y ≥
   `height_at` − 1):
   - fire: if raining at the block ⇒ extinguish with `fire_extinguish_chance` before the normal fire logic;
   - crops: growth chance × `crop_rain_multiplier` while raining;
   - snow: while snowing, the top block's air above gets `snow_layer` (owned chunks only).
   All probability draws from the existing per-chunk random-tick stream, after the normal draws.
3. **Lightning:** per active chunk per tick during a thunderstorm: `p = lightning_base_chance ×
   thunder`, drawn from `rng(seed, tick, StreamKind::Lightning, chunk.stream_id())`; on a hit:
   random column in the chunk (same stream), top block: set fire on the air above if the block
   is flammable or grass; damage owned entities within `lightning_radius` by
   `lightning_damage`; `Cosmetic` thunder sound; counter `lightning_strikes`.
4. **Per-player intensity** (sw-shard `weather.rs`, client view from P7-T2): target =
   `lattice.at(player.x, player.z)` rain/thunder; the value sent moves toward the target by
   at most `intensity_max_step` per tick; a `Weather` packet when it changes by ≥ 0.001.
5. **Mob spawn modifier:** during thunderstorms the hostile cap in that player's area ×1.5
   (config `thunder_spawn_multiplier = 1.5`, add to [weather]).
6. **Frames:** `weather_frames/tick_{:06}.png` every `frame_interval_ticks`: the whole world at
   1 px per 16 blocks (288 × 288 default), grayscale humidity (black 0 → white 1), rain areas
   tinted blue, thunder red, shard seams as white lines. Computed directly from
   `WeatherModel` (pure) by the sim, not by shards.

Tests: `lightning_deterministic` (two runs, same seed ⇒ identical strike list (tick, pos));
`fire_extinguished_in_rain`; `player_intensity_smoothed` (never changes by more than 0.01 per
tick); `weather_frames_written` (valid PNGs; the column of pixels on both sides of each seam
differ by < 2/255 in humidity).

**Acceptance P11-T2:** frames show storms crossing seams without discontinuity; lightning counts deterministic.

---

## Decisions to record
- [P11-T1] OpenSimplex2 hand-ported from the CC0 reference with f64 and i64 wrapping arithmetic.
- [P11-T1] Wind is a closed-form sum of sinusoids so W(t) is O(1) for any tick; libm cross-platform equality not required in v1.
- [P11-T1] Lattice points are global (multiples of 64 blocks), so shards agree bit for bit.
- [P11-T2] WeatherHook passes plain values (sw-rules does not depend on sw-weather).

## Definition of done
Both acceptance checks; determinism tests from P9 still green with weather effects on.
