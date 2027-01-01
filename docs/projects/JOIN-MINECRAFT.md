# Join from real Minecraft

**Goal:** a player joins with an unmodified Minecraft Java client, walks across a shard border,
and notices nothing. Two friends can see each other and each other's block changes on both sides
of the border.

This replaces the P0–P13 stage order. Those specs still describe how each part works, but only
the parts listed here are being built.

## How it fits together

```
Minecraft client ── Minecraft protocol ── gateway ── in-process calls ── cluster of shards
```

- The gateway owns the connection for its whole life. A handoff changes which shard owns the
  player, never the socket.
- All shards run in one process. Separate shard processes come later, if at all.
- Decisions about ownership, islands and handoffs come from `sw-verified`.
- The client reports its own position. The shard checks that each move is plausible and
  corrects the client when it isn't.

## Steps

| Step | Result | Needs |
| --- | --- | --- |
| J1 (done) | A real client joins a fixed, flat world and walks around. No shards. | — |
| J2 (done) | Several shards tick in one process, with players, block changes and handoffs. Scripted players test it. | V2 islands, V4 handoffs, V3 parallel tick |
| J3 (done) | The gateway talks to the J2 cluster. The action bar shows the current shard. | J1, J2 |
| J4 | What players build survives a restart (done). It runs on the Linux laptop, and players join over Tailscale. | J3 |

J1 to J3 are checked by tests only. Nobody has joined a sharded world with the real client yet.

## Done when

The first two are tests in `minecraft/tests/borders.rs`. The third is still open.

1. An automated client joins, crosses a border both ways 100 times, and never disconnects, gets
   teleported back, or appears in zero or two shards.
2. Two automated clients on opposite sides of a border see each other move and see each other's
   block changes.
3. A person joins with the normal Minecraft client over Tailscale and does the same.

## Decisions

- **One Minecraft version: 26.4.1.** Supporting several multiplies the work.
- **`azalea-protocol` for packets.** It is MIT licensed and current. Pumpkin is GPL-3.0, so its
  code must not be copied here.
- **`minecraft/` is a separate Cargo workspace on a pinned nightly,** because azalea needs nightly
  Rust. The main workspace never depends on it.
- **Offline mode, private network only.** The server does not check accounts, so anyone who can
  reach it can use any name. It listens on localhost by default and must only be bound to a
  private address such as Tailscale's.

## Not included

Survival gameplay (inventory, crafting, health, mobs, redstone, fluids), the Nether and End,
saving players' positions, several game versions, account checks, and running shards on several machines.
