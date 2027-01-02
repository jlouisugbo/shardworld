# Join from Minecraft

A server that an unmodified Minecraft Java **26.4.1** client can join. The world is flat and divided
among nine shards. Lines of sand mark the borders between them, and players who walk across are handed
from one shard to the next.

This is a separate Cargo workspace because azalea, the protocol library, needs nightly Rust.
`rust-toolchain.toml` pins the version, and rustup installs it on the first build.

## Run it

```sh
cd minecraft
cargo run --release
```

The first build takes several minutes. The server is ready when it logs
`listening, stop with Ctrl-C address=127.0.0.1:25565`.

To let a second machine join over Tailscale:

1. Connect both machines to the same tailnet, and run `tailscale ip -4` on the one with the server. It
   prints an address that starts with `100.`.
2. Start the server on that address. It then no longer answers on `127.0.0.1`, so players on the same
   machine use this address too.

   ```sh
   cargo run --release -- --listen 100.x.y.z:25565
   ```

3. On the second machine, add a server with the address `100.x.y.z` in Minecraft. If it does not show
   up, check `tailscale ping 100.x.y.z` and the firewall of the machine with the server.

An address in your home network, such as `192.168.1.5`, works the same way.

**Accounts are not checked: anyone who can reach the port can join under any name.** The server
therefore refuses to start on an address that is not loopback, private or Tailscale. `RUST_LOG=debug`
shows more, including packets it could not read.

## What players build is kept

`--world <dir>` names the directory of the world. The default is `data/world` next to this file, which
git ignores. The server creates it if it is not there.

- It has one file per chunk that players changed, called `<x>.<z>.chunk`. All other chunks are
  generated, so deleting a file while the server is stopped resets that chunk.
- Changes are saved every 30 seconds, and when the server stops because of Ctrl-C or SIGTERM. If the
  last save fails, the server says so and exits with status 1.
- If the server or the machine crashes, the changes since the last save are lost, which are those of
  the last 30 seconds plus the time a save takes. Each chunk is as it was after one of its saves, but
  something built across chunks can be half there.
- A save that fails is logged and repeated 30 seconds later. Until then, the changes are only in memory.
- The server does not start if a file is damaged, comes from a newer version, or does not fit the
  configured height and size of the world. It names the file and leaves it as it is. Restore it from a
  backup, or move it away to get the generated chunk back.
- Only one server can use a directory at a time.
- The number and layout of shards can change between runs. Chunks that were saved keep the sand that
  marked a border back then.

To make a backup, stop the server and copy the directory. Players' positions are not saved.

## Check it with the real client

Automated checks cannot see the screen, so a person has to do this. It takes about ten minutes.

1. Start the server as above.
2. Start Minecraft Java **26.4.1**, without mods, from any launcher.
3. Multiplayer → Add Server → address `127.0.0.1` → Done. The list should show "shardworld", 0/32
   players and green bars.
4. Join it. The loading screen should close within a few seconds, and you should stand on grass in
   daylight, facing west, with a line of sand about 24 blocks ahead. "Shard 4" appears above the
   hotbar for about three seconds.
5. Look around for black or missing chunks, wrong colors, and flickering.
6. Press F3. `XYZ` should be close to `1560.5 / -60 / 2304.5`, the biome `minecraft:plains`, and
   the sky light where you stand 15.
7. Walk west across the sand. About 8 blocks behind it, "Shard 3" appears above the hotbar, and the
   server logs `handed a player to another shard`. Nothing else should be noticeable: no stutter, no
   pulling back, no reloaded chunks. The text comes late on purpose, so that a player who stands on the
   border is not handed back and forth.
8. Turn around and walk back. "Shard 4" appears about 8 blocks behind the sand, but not within five
   seconds of the last change. Then walk on for about 200 blocks: new chunks should keep appearing.
9. Double-tap jump to fly. Sprint while flying for 20 seconds. Again, no pulling back.
10. Open the inventory (E), put stone in the hotbar, place a few blocks and break some. Nothing should
    flicker back. Do the same on the sand, on both sides of the border. Blocks this world does not
    know, such as stairs, disappear again as soon as you place them.
11. Stand still for a minute. You should stay connected.
12. Join from a second client under another name, and stand on opposite sides of the border, each more
    than 8 blocks away first so that the shards differ. Then meet at the sand. Each should see the
    other move, turn and build, and neither should flicker when one of you crosses. Two clients with
    the same name cannot be in the world together: the second replaces the first.
13. Put `redstone dust`, a `block of redstone`, `TNT`, `sand`, a `water bucket`, `flint and steel` and a
    `bow` into the hotbar. Lay a wire across the sand that marks the border and put the block of redstone
    at one end: all of it lights up. TNT next to a wire or used with flint and steel explodes after four
    seconds. Sand falls, water spreads over the border, and arrows fly across and stick.
14. Walk about 400 blocks west after starting the server. It rains there.
15. Press Ctrl-C in the server's terminal. The client should show a message that starts with "The
    server stopped".
16. Start the server again and join. The blocks you placed and broke should be as you left them.

If something fails, note the step, the text on the client's screen, the server's output with
`RUST_LOG=debug`, and the client's `logs/latest.log`.

## Automated checks

```sh
cargo test
```

`tests/join.rs` and `tests/borders.rs` play with azalea bots, `tests/robustness.rs` sends hostile
bytes, and `tests/saving.rs` stops, kills and restarts servers. The bots cross a border 100 times each way, which takes about a minute.

The bots use the same protocol library as the server, so they cannot see mistakes in it.
`tools/OfficialCodecCheck.java` can: it joins a running server and reads everything with the classes in
Mojang's own server jar. It never starts Mojang's server. It compares registries and tags with the
official data, and lets the game compute heightmaps and light from our blocks to compare those. It
needs Java 25 or later, and `server.jar` for 26.4.1 from
<https://piston-meta.mojang.com/mc/game/version_manifest_v2.json>. Mojang's files must stay out of this
repository.

```sh
CHECK=$PWD/tools/OfficialCodecCheck.java
mkdir /tmp/official && cd /tmp/official      # with server.jar in it
java -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports   # unpacks the libraries
CP=versions/26.4.1/server-26.4.1.jar:$(find libraries -name '*.jar' | tr '\n' ':')
javac -cp "$CP" -d classes "$CHECK"
java -cp "classes:$CP" OfficialCodecCheck 127.0.0.1 25565   # with our server running
```

## How it fits together

- `src/net` has one task per connection. It speaks the protocol and decides which chunks its client
  needs.
- `src/world.rs` has the interface between connections and the world (`PlayerEvent`, `WorldUpdate`,
  `WorldHandle`). Its thread ticks the shards 20 times a second and never waits for a client.
- `crates/sw-shard` in the main workspace has the shards. It decides which moves are possible, which
  shard owns a player, and what each player may see.
- `src/saves.rs` reads and writes the world's directory, on a thread of its own. `src/saves/format.rs`
  describes the files.
- `src/blocks.rs` maps our block states to Minecraft's.

## Not there yet

- Light is computed per column. After you build an overhang and reload the chunk, the space under it is
  darker than it should be.
- Entities are not saved, so arrows are gone after a restart. Falling sand and lit TNT turn back into
  blocks when the server stops, but are lost if it crashes.
- Flowing water and lava do not recede. Put blocks into them, or use an empty bucket.
- Explosions make no sound and no smoke, and arrows fly through players.
- Redstone has only wires and power blocks. Like in the original design, TNT needs a wire next to it.
- The weather starts over when the server does.
- No chat, commands, pick-block, swapping hands, or arm and sneak animations.
- The traffic is not encrypted.
