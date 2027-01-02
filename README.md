# shardworld

A Minecraft Java **26.4.1** server written in Rust. Its world is divided among several shards, and
players walk from one to the next without reconnecting. The rules for who owns which chunk and player
are proved correct with [Verus](https://github.com/verus-lang/verus).

You join with the normal Minecraft client, without mods.

> **This is an experiment, not a replacement for a full Minecraft server.** You can walk, fly and build
> in a flat creative world with others, and much of it reacts: redstone, water, TNT, arrows, weather.
> There are no mobs, no survival gameplay, no generated terrain and no plugins.

## What works

- Joining, moving, flying, and placing and breaking blocks, with other players in view
- Redstone wires, flowing water and lava, falling sand and gravel, fire, TNT, and arrows from a bow, all
  of which also work across the borders between shards
- Rain and thunder that differ from place to place and move with the wind
- Nine shards in one process, ticked in parallel, with handoffs between them
- Saving what players build, every 30 seconds and when the server stops
- Checks on what clients claim: speed, reach, how many blocks they change, and the size of packets

Automated clients test all of this, and a separate check reads the server's packets with the classes in
Mojang's own server. Nobody has tested it thoroughly by hand with the real client yet.

## Run it

You need [Rust through rustup](https://rustup.rs). The first build takes several minutes.

```sh
cd minecraft
cargo run --release
```

Then add a server with the address `127.0.0.1` in Minecraft. Lines of sand mark the borders between
shards, and the name of your shard appears above the hotbar when you cross one.

| Option | Meaning | Default |
| --- | --- | --- |
| `--listen <address:port>` | Where to listen | `127.0.0.1:25565` |
| `--max-players <number>` | How many players can be on at once | 32 |
| `--world <directory>` | Where to keep what players build | `minecraft/data/world` |
| `--config <file>` | World size, shards, view distance and limits | `config/default.toml` |

**Accounts are not checked: anyone who can reach the server can join under any name.** It therefore
listens only on loopback, private and Tailscale addresses. Do not forward its port to the internet.
[minecraft/README.md](minecraft/README.md) explains how friends can join over Tailscale.

## How it works

```
Minecraft client ── TCP ── connection task ── channels ── world thread ── cluster of shards
```

Each shard owns a part of the world and the players in it. In every tick, all shards finish one step
before any starts the next, so a player is only ever between shards between two ticks. The result does
not depend on threads or on where the borders are.

| Where | What |
| --- | --- |
| `minecraft/` | The server program: protocol, connections, saving |
| `crates/sw-shard` | The shards: moves, block changes, what players see, handoffs |
| `crates/sw-rules` | What blocks and entities do |
| `crates/sw-weather` | The weather at any place and time, from noise |
| `crates/sw-islands` | Ticks independent groups of chunks in parallel |
| `crates/sw-world` | Blocks and chunks |
| `crates/sw-core` | Positions, shard layouts, handoff rules, configuration |
| `crates/sw-verified` | The parts that are proved correct |
| `bin/sw`, `crates/sw-net`, `sw-proto`, `sw-store`, `sw-sim` | The original simulator, with a process for each shard. The Minecraft server does not use it. |

## What is proved

- Every chunk in the world has exactly one owner.
- A handoff neither loses nor copies a player, if its message is delivered once.
- Groups of chunks that are ticked in parallel never share a chunk they may write, and the order in
  which they are ticked does not change the result.

The proofs cover the integer logic in `crates/sw-verified`. Everything else, such as networking, saving
and the thread pool, is tested but not proved.

## Check it

```sh
./scripts/ci.sh --quick
```

This runs formatting, lints, proofs and tests. [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) lists the tools it
needs.

## Read on

- [docs/DESIGN.md](docs/DESIGN.md): how the server works
- [docs/DECISIONS.md](docs/DECISIONS.md): why things are the way they are
- [docs/ROADMAP.md](docs/ROADMAP.md): the goal, and what is left to do

The project started as a simulator. Its plan and progress are in [docs/projects](docs/projects/00-INDEX.md).

## License

The code in this repository is available under the [MIT license](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), whichever you prefer.

The server in `minecraft/` also links `socks5-impl` (through `azalea-protocol`), which is licensed under
GPL-3.0-or-later. Keep that in mind if you distribute the built program.

Not affiliated with Mojang or Microsoft. Minecraft is a trademark of Microsoft.
