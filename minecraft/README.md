# Join from Minecraft

A server that an unmodified Minecraft Java **26.4.1** client can join. For now it shows a fixed flat
world. Lines of sand mark where the borders between shards will be.

This is a separate Cargo workspace because azalea, the protocol library, needs nightly Rust.
`rust-toolchain.toml` pins the version, and rustup installs it on the first build.

## Run it

```sh
cd minecraft
cargo run --release
```

The first build takes several minutes. The server is ready when it logs
`listening, stop with Ctrl-C address=127.0.0.1:25565`.

To let another machine on your network or tailnet join, listen on this machine's address there:

```sh
cargo run --release -- --listen 100.x.y.z:25565
```

**Accounts are not checked: anyone who can reach the port can join under any name.** The server
therefore refuses to start on an address that is not loopback, private or Tailscale. `RUST_LOG=debug`
shows more, including packets it could not read.

## Check it with the real client

Automated checks cannot see the screen, so a person has to do this. It takes about five minutes.

1. Start the server as above.
2. Start Minecraft Java **26.4.1**, without mods, from any launcher.
3. Multiplayer → Add Server → address `127.0.0.1` → Done. The list should show "shardworld", 0/32
   players and green bars.
4. Join it. The loading screen should close within a few seconds, and you should stand on grass in
   daylight, facing west, with a line of sand about 24 blocks ahead.
5. Look around for black or missing chunks, wrong colors, and flickering.
6. Press F3. `XYZ` should be close to `1560.5 / -60 / 2304.5`, the biome `minecraft:plains`, and
   the sky light where you stand 15.
7. Walk across the sand and on for about 200 blocks. New chunks should keep appearing, and you should
   never be pulled back.
8. Double-tap jump to fly. Sprint while flying for 20 seconds. Again, no pulling back.
9. Open the inventory (E), put stone in the hotbar, place a few blocks and break some. Nothing should
   flicker back. Blocks this world does not know, such as stairs, disappear again as soon as you place
   them.
10. Stand still for a minute. You should stay connected.
11. Optional: join from a second client under another name. Each should see the other move, turn and
    build. Two clients with the same name cannot be in the world together: the second replaces the first.
12. Press Ctrl-C in the server's terminal. The client should show a message that starts with "The
    server stopped".

If something fails, note the step, the text on the client's screen, the server's output with
`RUST_LOG=debug`, and the client's `logs/latest.log`.

## Automated checks

```sh
cargo test
```

`tests/join.rs` plays with azalea bots and `tests/robustness.rs` sends hostile bytes.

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
  `WorldHandle`), and the fixed world behind it. One task owns the world and never waits for a client.
- `src/movement.rs` decides which moves the world accepts.
- `src/blocks.rs` maps our block states to Minecraft's.

## Not there yet

- Light is computed per column. After you build an overhang and reload the chunk, the space under it is
  darker than it should be.
- Changes to blocks are lost when the server stops, and nothing reacts to them: sand floats, fluids
  stay.
- No chat, commands, pick-block, swapping hands, or arm and sneak animations.
- The traffic is neither compressed nor encrypted.
