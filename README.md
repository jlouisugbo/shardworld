# shardworld

A Minecraft Java **26.4.1** server whose world is divided among several shards. Players join with the
normal client and walk from one shard to the next without noticing. The rules for who owns which chunk
and player are proved correct with [Verus](https://github.com/verus-lang/verus).

## Run it

```sh
cd minecraft
cargo run --release
```

Then add a server with the address `127.0.0.1` in Minecraft. [minecraft/README.md](minecraft/README.md)
explains how others can join over Tailscale, what to check with the real client, and what is missing.

The world's settings are in `config/default.toml`.

## Check it

```sh
./scripts/ci.sh --quick
```

[docs/dev-setup.md](docs/dev-setup.md) lists the tools this needs.

## Read on

- [docs/DESIGN.md](docs/DESIGN.md): how the server works, and what is proved
- [DECISIONS.md](DECISIONS.md): why things are the way they are
- [docs/projects/JOIN-MINECRAFT.md](docs/projects/JOIN-MINECRAFT.md): the goal and what is left to do

The simulator that this project started as is on the branch `archive/full-simulator`.
