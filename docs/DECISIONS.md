# shardworld decisions

Record one line per ambiguity resolution: `- [ticket-id] decision — reason`.

Ids that start with P are tickets of the simulator this project started as. Their specs are in the
history up to commit `9ece4cb`.

## P0 foundations

- [P0-T1] Hash ban = disallowed_types on HashMap/HashSet + disallowed_methods on iterators in sw-world, sw-islands and sw-shard — for-loops slip past method bans.
- [P0-T1] Wall-clock ban via clippy.toml in sw-core, sw-world and sw-islands; sw-shard is exempt because its benchmark measures time.
- [P0-T1] Lint acceptance is scripts/lint-probe.sh with a `lint-probe` feature per world crate.
- [P0-T1] Clippy pedantic subset = explicit list in root Cargo.toml.
- [P0-T1] Toolchain 1.95.0 pinned in CI and rust-version; no rust-toolchain.toml in the main workspace.
- [P0-T2] World must equal grid × shard size exactly on both axes (square world).
- [P0-T3] Brick offset = half shard rounded down to whole regions; odd rows hold grid_w+1 shards; row-major ids.
- [P0-T3] ShardId is u8, max 256 shards.

## P1 world model

- [P1-T1] Block registry (74 states) is content data in code, not config.
- [P1-T1] Palettes never shrink or reorder during play; growth stops at 7 bits for 74 distinct states (2^7=128 slots).

## Verified core (Verus)

- [V1] Logic worth proving lives in `sw-verified` and is proved with Verus — it checks real Rust that the workspace can call; the Rattle rewrite was dropped because verified Rattle code cannot be linked into Rust.
- [V1] `sw-verified` holds integer logic only, and functions called from other crates have no `requires` — unverified callers could break one unnoticed.
- [V1] `Layout::new` returns `Result` and `Layout::rect` panics on an unknown shard — it used to accept sizes that do not tile the world and return meaningless rectangles.
- [V1] The `vstd` version is pinned to the Verus release in `docs/DEVELOPMENT.md`; upgrade both together.
- [V4] Handoff positions are `i64` counts of 1/256 block, rounded down - every limit is a whole number of units, so rounding down never changes a `<` or `>=` test; `hysteresis_blocks` that is not a multiple of 1/256 is an error.
- [V4] The conversion from `f64` lives in sw-core and is unproved - Verus has little float support; a proptest compares it with the P5-T5 rules on floats.
- [V4] A root over no shard gives `OutsideWorld`, not `Stay` - the spec does not say what to do, and a teleport caller must be able to tell.
- [V4] A transfer that overrides the cooldown is reported as `forced`; the cooldown reads the root's own `last_transfer` - P5-T5 step 4 as written.
- [V4] `detach` and `receive` need strictly ascending ids and change everything or nothing - the wire format is already ascending, and it rules out repeated ids without a set.
- [V4] At-most-once delivery is assumed of the links (`seq` check), not proved - `receive` refuses a duplicate only while the shard still owns the entity.
- [V4] Global freshness of spawned ids is assumed - player ids come from the gateway, so a shard cannot check them.
- [V4] `detach` trusts the caller's member list - group links live in the payload, which the proofs keep opaque.
- [V2] The union-find always links the larger root under the smaller one instead of by size - parents never exceed children, so termination is immediate and each root is its island's smallest chunk, which gives the numbering. It is private to `sw-verified`; `sw-islands` exports no `UnionFind` because nothing needs one.
- [V2] One forward-moving cursor per `dx` replaces `pos_to_idx` and the offset table - both lists are sorted, so no hash lookups are needed.
- [V2] Footprints are found by labelling each loaded chunk with the island that reaches it, not by expanding each island - every loaded chunk gets at most one label, and the lists come out sorted without a sort or dedup.
- [V2] `build_islands` takes the loaded chunks in ascending order (e.g. `chunks.keys().copied()`) instead of a `loaded` closure - a list cannot change its answer between calls, so the footprint contract refers to one fixed set.
- [V2] `build_islands` returns `Result` and rejects unsorted lists, a negative buffer, and `u32::MAX` or more active chunks; `out` is then empty - unverified callers could break a `requires` unnoticed.
- [V2] No `debug_assert!` for disjoint footprints - it is proved. `lemma_unique` also proves that the contract has one solution, so the plan depends only on the input sets.
- [V2] Weights and the schedule stay in unverified `sw-islands`, and weight sums saturate - they affect only load balancing, not safety.
- [V2] `island_build_us` for B = 1 with every chunk of the area loaded, median over four runs on a 10-core Apple Silicon laptop in use: 1k active in 96×96 0.08 ms, 10k in 192×192 0.63 ms (0.59 to 0.69, target < 1 ms), 50k in 288×288 2.8 ms (2.5 to 4.8) - criterion, `cargo bench -p sw-islands`.
- [V3] `Partition::rect` gets its row and column from `cell_at`, which spells out its arithmetic - the inline proof failed under about 1 in 10 solver seeds, so a Verus upgrade could have broken it. It now passes 100 seeds.
- [V3] A world is an `Owned<T>` keyed by a proved order-preserving `chunk_key`, and `split`/`merge` are loops over `Owned::detach` and `receive` - those are already proved to change everything or nothing.
- [V3] `split` returns a separate `Split<T>` type that keeps the checked footprints - a world with chunks missing cannot be used as a whole one, and `merge` can only fail if the pieces themselves are wrong.
- [V3] A tick is modelled as a function of the island number and its piece; that the closure is one (no clocks, atomics, locks or shared RNG) and that rayon runs it once per piece is assumed - Verus sees neither.
- [V3] `tick_islands` lives in `sw-islands`, not `sw-shard` - it needs only `IslandPlan` and `sw-verified`.
- [V3] A panicking tick is caught: the other islands still tick, all chunks go back, and that island's output is an `IslandPanic` - its chunks may be half ticked, so the caller must stop the shard or restore them. Undoing the tick would mean copying every footprint every tick.
- [V3] Islands are handed out with `par_bridge`, not `into_par_iter` as in P3-T4 - `into_par_iter` halves the list, so it does not start the heaviest islands first.
- [V3] A schedule that does not list every island exactly once is an error - skipping an island would silently freeze its chunks.
- [V3] Split plus merge with an empty tick, one thread, 1,471 of 9,216 chunks moved (1k active) / 15,442 of 36,864 (10k active): 0.21 ms / 4.8 ms for boxed chunks, 0.74 ms / 10.4 ms for `sw_world::Chunk` inline (520 bytes) - store chunks as `Box<Chunk>`. Median of three criterion runs on a 10-core laptop with load average about 45, so the parallel numbers (0.9 to 7 ms at 1k boxed) say little.

## Join from Minecraft

- [J1] `minecraft/` is its own Cargo workspace on a pinned nightly - azalea does not build on stable, and the main workspace stays on stable.
- [J1] Use azalea's packets but our own framing - azalea buffers whatever length a client announces, and network input is untrusted.
- [J1] Refuse to listen on addresses that are not loopback, private or Tailscale - accounts are not checked.
- [J1] Refuse clients without the vanilla 26.4.1 data pack - azalea's copy of the registry contents loses data (the overworld's sky, for example), while the names and their order match the official data.
- [J1] Read the creative slot packet ourselves - azalea 0.18.0 expects a length that the game does not send.
- [J1] Drop unreadable packets while playing instead of disconnecting - frames stand alone, and azalea can misread packets we do not need. Unreadable packets before that end the connection.
- [J1] One task owns the world and talks to connections over bounded channels; a player whose channel is full is removed - a slow client must not hold up the world or grow a queue.
- [J1] The world validates moves (at most 10 blocks per packet and `limits.max_entity_speed` over a second) and block reach; connections only forward - in J3 the shard that owns a player decides.
- [J1] Creative mode with noon fixed - no survival systems needed.
- [J1] Generate flat chunks on demand and keep only changed ones - the full 288 x 288 chunks would take gigabytes.
- [J1] Compute sky light per column - exact for the flat world, too dark under overhangs; real light propagation can come with real terrain.
- [J2] A tick has three steps with a barrier after each: players' inputs, block changes and chunk requests, then views and handoffs - a transfer is only ever pending between two ticks, so input is routed after it arrived and never meets a player in transit.
- [J2] Block requests for the player's own shard and for others take the same path and run in the same tick - what players see does not depend on where the borders are, and a test compares it with a single shard. P5's one-tick delay would only matter between processes.
- [J2] Within a tick all moves come before all block changes, and block changes take effect in the order of the inputs - both are the same on every shard. So a block is refused where a player ends up in that tick, even if the placing was sent first.
- [J2] No halo or ghost copies - shards hand read-only data to each other at the barriers, which is enough in one process.
- [J2] `Player` is not `Clone`, and a handoff moves it with `Owned::detach` and `receive` - the compiler then rules out a second copy and a second delivery within the process, which the handoff proof assumes.
- [J2] `Owned` has no mutable access, so changing a player is `remove` and then `spawn` of the same id - both are steps of the proved model, and `sw-verified` stays as it is.
- [J2] The cluster panics if a player id joins while in use - the proof assumes fresh ids, and ids come from one counter.
- [J2] `Cluster::tick` consumes the cluster and returns it only on success - after an `IslandPanic` nobody can keep using half-ticked chunks.
- [J2] The cluster counts its own ticks, and move limits refill per tick - shard logic reads no clock.
- [J2] Terrain generation and move checks moved from `minecraft/` to `sw-shard` - shards decide on both, and neither knows about Minecraft.
- [J2] `sw-shard` depends on `uuid` - a typed account id is clearer than a bare `u128`, and azalea uses the same crate.
- [J2] Tick times with everyone sprinting back and forth over one border, 10 chunks view distance and a block change every 5 ticks, for 1 / 10 / 50 players: median 0.03 / 0.08 / 0.23 ms, 99% 0.7 / 2.8 / 13 ms, worst 11 / 8 / 27 ms of the 50 ms budget - `cargo bench -p sw-shard`, one run on a 10-core laptop with load average about 18. The slow ticks are those in which all players enter new chunks at once; generating and copying a chunk takes about 12 µs.
- [J2] A shard refuses chunks further from the player than the view distance, the ring around it and one chunk of tolerance, and stops watching them when the player moves away - a connection asks around the position its client claims, which could otherwise show distant chunks and players.
- [J2] `world.view_distance_chunks` is the only limit on view distance, and connections learn it on joining - two settings could disagree and leave holes.
- [J2] Moves carry the number of corrections the client had been told of, and a shard ignores those with an old number - they start from a place where the player never was, and accepting them would move a player who was just put back.
- [J3] The cluster ticks on a blocking thread of its own, by deadline - ticks take CPU time, which must not hold up connections, and late ticks are made up for unless the world is more than a second behind.
- [J3] At most 4096 events are handled per tick, and the rest waits in the bounded queue - a flood cannot make a tick endless, and only holds up those who send.
- [J3] The action bar text is sent again when the client reports that it has loaded - the loading screen covers the first one.
- [J3] A refused chunk counts as answered, and a batch without any chunk is followed by the next at once - the client only acknowledges batches it got, so the view would otherwise keep a hole.
- [J3] The crossing test lowers `seams.handoff_cooldown_ticks` to 1 and keeps the 8 blocks of hysteresis - 200 handoffs with the default 5 seconds between them would take over 15 minutes.
- [J3] Each player gets one message per tick with all their updates, and the queue holds as many ticks as the write timeout takes, plus a second - with one message per update, a few clients that changed blocks at the frame limit filled everyone's queue within a tick, and the world removed players who were not slow.
- [J3] With the 15 s write timeout that is 320 ticks. At worst, 31 others change 40 blocks in each, which makes 25 MB of updates for a player who does not read (64 bytes each, up to twice that with spare capacity), until they are removed. A client that is not read from cannot send either, so not everyone can be on both sides of this.
- [J3] A player can change 40 blocks per tick; further requests are refused but answered - holding a button changes a block every 4 or 5 ticks and fast clicking about one per tick, so this is a second of both buttons, which a network stall delivers at once.
- [J3] An edit that leaves a block as it is counts as no change, and a position is told once per tick with its last state - the cost for others then depends on how many blocks changed, not on how many requests there were.
- [J3] No extra limit per player on the shared event queue - a connection has only one event waiting at a time and the queue is first come, first served, so a flood delays others by a few ticks at most. With 28 clients at the frame limit, an honest player's edits were answered in 70 to 130 ms.
- [J4] One file per changed chunk, replaced by writing a temporary file, syncing it, renaming it, and syncing the directory once per save - each chunk is then whole at any moment without a journal or database, and a save writes only what changed.
- [J4] Saved blocks are named as Minecraft names them, such as `water[level=3]` - `BlockState` is an index into a table in the source, so inserting a block renumbers the others, and its own names are the same for all levels of water. A test pins the names.
- [J4] A chunk is saved whole, as runs of equal blocks - a list of differences would change meaning whenever the generated terrain does, for example with the shard grid. A flat chunk takes about 100 bytes.
- [J4] XXH3 as the checksum - it is fast and well known. It is there for accidents; decoding checks everything again, so a forged file is refused or loads as some chunk.
- [J4] The server refuses to start with a file it cannot load, also one that does not fit the configured world - going on would generate the chunk again and overwrite what was built there.
- [J4] The lock is on the directory itself, with `File::try_lock` - the system releases it when a process dies, so no stale lock file can keep a server from starting.
- [J4] `Cluster::take_unsaved` hands out snapshots of changed chunks and the saving thread owns them until they are on disk - a failed save then needs nothing from the tick thread, and `sw-shard` stays free of files and clocks. Newer copies replace older ones that wait.
- [J4] The tick thread hands over at most 256 chunks at once, and nothing while another batch waits - a snapshot is only a pointer, but a chunk that changes again before it is on disk must be copied. Saving 256 took 2 s on a laptop with load average above 30.
- [J4] After a shard fails, chunks that were not handed over yet are not saved - they may be half-ticked. At most that loses what a crash loses.
- [J4] `tempfile` for tests in `minecraft/` - nothing that ships depends on it.
- [J4] A chunk's sections are one `Arc<[Section]>`, copied by the next change only if a snapshot still holds them, and a snapshot is a second pointer to them - copying and generating chunks took nearly all of a tick in which many players load chunks.
- [J4] Untouched chunks share their blocks: there is one kind for every set of sides with a shard border and one outside the world, each generated when first needed. At most 17 kinds of about 50 KB, kept for good.
- [J4] No chunk is generated or encoded for the world on other threads - with shared blocks, answering a request takes under 1 µs.
- [J4] Connections share encoded chunk packets, found by the address of the sections, and write the position into a copy. Sections behind an `Arc` never change, and the cache holds a `Weak` to them so that the address is not reused, so an old packet cannot be found for new blocks.
- [J4] The cache holds 16 MB of packets, about 2300 flat chunks, and forgets the oldest first. Each entry also keeps the emptied allocation of its sections, 1 to 2 KB.
- [J4] Connections ask for chunks once per tick at the rate the client reported, with up to 10 batches unacknowledged, like the official server - before, the next batch waited for the last to be acknowledged, so 150 ms of latency left holes next to a player at top speed. This replaces the J3 rule for batches without chunks.
- [J4] The chunks that arrive in one tick are one batch - the client only needs to know where a batch starts and ends, and this needs no bookkeeping of which request belongs to which batch.
- [J4] With 32 players who each load 64 chunks per tick, the most the protocol allows, a tick takes 0.7 ms instead of 18 (median), and 0.9 to 2.1 ms instead of 26 to 54 at worst - `cargo bench -p sw-shard --bench chunks`, four runs each in turn on a 10-core laptop. In a fifth, with a load average of 34, the worst was 11 ms instead of 431. Encoding a chunk takes 28 µs, and 0.1 µs when it is known.
- [J4] `MAX_EVENTS_PER_TICK` stays - when 32 clients load their whole view again and again in step it limits them to about 700 chunks per second each, and players who fly need 115.
- [J5] Packets from 256 bytes up are compressed with zlib at its fastest level - the threshold is the official server's default. The cache keeps packets uncompressed, because the position inside differs, and each connection compresses its own.
- [J5] The limit on a client's packets holds before and after decompression - a few hundred bytes can claim to be megabytes.
- [J5] Tick times are logged every 200 ticks at the debug level - they are for measuring, and a server nobody measures should not fill its log.

## Simulator removed

- The configuration holds only what the server reads, and unknown sections are errors like unknown keys - a setting without effect misleads whoever changes it.
- The halo must be at least as wide as the hysteresis - if it were narrower, everyone past the hysteresis would be past the halo too, and the cooldown would never hold. It no longer has to cover explosions and signals, which are gone.
- The island buffer is a constant of `sw-shard` instead of being derived from reach limits - block changes are the only thing that ticks.
- `hash_chunk` is gone, and tests compare chunks directly - all clusters in a test get the same edits in the same order, so their palettes agree too.

## Simulator restored

- All its crates are back next to the server, which uses `sw-rules` and `sw-weather`. The process-per-shard tools (`bin/sw`, `sw-net`, `sw-proto`, `sw-store`, `sw-sim`) build and have tests, but the server does not need them. This reverses the removal above, except that one process still runs all shards of the server.
- It rains from a humidity of 0.60 instead of 0.75, and thunders from an instability of 0.6 instead of 0.8 - with the specified values it rained 1.4% of the time and thundered 0.01%, and now it is 21% and 5%, measured over 200 days and the whole world with three seeds.
- Arrows are stopped only by blocks, mobs, players and minecarts - they used to vanish when they hit an arrow that was stuck.
- Overrides reach the processes of `sw up` through the environment, the effective configuration hides the database's address, and control requests from web pages are refused - arguments and run directories are easy to read for others.
- Links between the processes of `sw` are not authenticated - they listen on loopback only. This has to change before they run on several machines.
- Flowing fluids do not spread while they lie on the same fluid, as in Minecraft - a source 40 blocks up had turned into a million blocks of water.
- An island has at most 8 explosions per tick, and primed TNT is pushed without tracing rays to it - a cube of 4096 TNT had stopped the world for up to 1.5 s per tick, and now the worst tick takes 34 ms.
