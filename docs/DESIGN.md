# How the server works

An unmodified Minecraft Java client joins one server whose world is divided among shards. Each shard
owns a part of the world and the players in it. Players must not notice when they cross from one shard
to the next.

```
Minecraft client ── TCP ── connection task ── channels ── world thread ── cluster of shards
                           (minecraft/)                   (minecraft/)    (crates/sw-shard)
```

Everything runs in one process.

## Code

| Where | What |
| --- | --- |
| `minecraft/` | The server program. `src/net` speaks the Minecraft protocol, with one task per connection. `src/world.rs` has the thread that ticks the cluster. It is a separate workspace because azalea, the protocol library, needs nightly Rust. |
| `crates/sw-shard` | The shards, and `Cluster`, which ticks them together. Decides on moves, block changes, visibility and handoffs. |
| `crates/sw-rules` | What blocks and entities do in a tick. Sees the world only through `IslandView`. |
| `crates/sw-weather` | The weather at a place and time. |
| `crates/sw-islands` | Ticks groups of chunks of one shard in parallel. |
| `crates/sw-world` | Blocks, chunk sections and chunks. |
| `crates/sw-core` | Positions, shard layouts, handoff rules and the configuration. |
| `crates/sw-verified` | The parts that are proved correct with Verus. |

## A tick

`Cluster::tick` takes the inputs of all players and runs three steps. All shards finish one step before
any starts the next.

1. Shards take in the players handed to them in the last tick, and apply the moves of their players.
2. Shards change their blocks in the order of the inputs, run the rules of the game, and answer
   requests for chunks.
3. Shards tell their players what changed in view, and let go of players who have to leave.

A player is therefore in transit only between two ticks, and no input can miss them. The result depends
only on the inputs, not on threads. Where the borders are matters only to the rules of the game, as
described below. Tests compare runs with different thread
counts, and a sharded world with a single shard.

In step 2, a shard groups the chunks where something can happen into islands that share no chunk, and
ticks the islands in parallel. Something can happen where a player edits, an entity is, or an update is
due, and near players also where fire, leaves or wheat are. Their neighbors are generated for the tick
and forgotten if nothing changed in them.

## The rules across borders

A shard changes only its own chunks. It sees the outer two chunks of others as they were at the end of
the last tick (`Halo`), and sends `Mail` for what it cannot do itself: a changed block, an update that
is due, an explosion, or an entity that is now on the other side. Mail arrives in the next tick. So water
spreads the same way as inside a shard, and a redstone signal takes one tick longer for each border.
An entity is in one shard or in one letter, never both.

Blocks from mail change only if they still are what the sender saw.

## Weather

`WeatherModel::sample_exact` computes humidity and instability from simplex noise, as a pure function of
the seed, the position and the tick. Wind moves both fields. Shards therefore agree on the weather
without talking about it. Each player is told the weather where they are, once a second.

## Handoffs

A player changes shard when they are `hysteresis_blocks` past the border. After that they stay in the
new shard for `handoff_cooldown_ticks`, unless they get `halo_width_chunks` away from it. This keeps
someone who walks along a border from being handed back and forth. A player who is put back at the spawn
changes shard at once.

The whole player moves, and the connection stays. `Player` cannot be cloned, so no shard keeps a copy.

## What clients may do

A client reports its own position. The shard accepts a move of at most 10 blocks, and on average
`max_entity_speed` per tick over a second. Otherwise it tells the client where the player really is, and
ignores moves sent before the client knew. It also refuses block changes out of reach, more than 40 of
them in a tick, and chunks further away than the player can see.

A client that does not read its updates is removed, so that it cannot hold up the world.

Accounts are not checked. The server therefore listens only on loopback, private and Tailscale
addresses.

## Terrain

The world is flat, with a line of sand along the shard borders. Chunks are generated when needed, and
only those that players changed are kept in memory.

Changed chunks are written to disk every 30 seconds and when the server stops, one file each, by a thread
of their own (`minecraft/src/saves.rs`). A crash loses at most the changes since the last save. The server
refuses to start with a file it cannot load.

## What is proved

`sw-verified` holds integer logic without input or output:

- Every chunk in the world has exactly one owner, in both layouts.
- The handoff decision follows the rules above. Transfers neither lose nor copy a player, if the
  message is delivered once.
- Islands never share a chunk they may write.
- Splitting a shard's chunks among islands and merging them back loses nothing, and the order in which
  islands are ticked does not change the result.

Rayon, the conversion of positions from floating point, and everything outside the crate are tested, not
proved. `scripts/verify.sh` checks the proofs.

## Configuration

`config/default.toml` sets the size of the world, the shards, the view distance, the speed limit and the
handoff rules. Every key is required, and unknown keys are an error. `layout = "brick"` shifts every
other row of shards, so that no four shards meet in a corner.

## Rules for the code

- World logic does not use `HashMap`, whose order is random. Clippy rejects it, and
  `scripts/lint-probe.sh` checks that it still does.
- World logic reads no clock and counts ticks instead. Clippy rejects clocks too, except in `sw-shard`,
  whose benchmark needs one.
- No `unsafe`.
- [DECISIONS.md](DECISIONS.md) has the reasons behind individual choices.
