# P13 — Multi-process hardening (fault campaign, acked handoffs)

> Read `00-INDEX.md` first. Source of truth: `docs/projects/DESIGN.md` sections 9 ("Handoff protocol
> (multi-process, later)"), 12 (Toxiproxy, netem, supervisor), 13 (recovery), 16 (E05, E07,
> E10), 20 (P13), 21 (M6).
> Depends on: **P12** (matrix/report) — technically T2 only needs P8+P9, T1 needs P12's report.
> Run as ONE agent: T2 first (acked handoffs are used by the fault campaign), then T1.

## What this project is for

Prove the system survives real faults across real processes: every process role killed at
random ticks, a shard partitioned from one neighbor, a shard CPU-throttled, packet loss —
and every fault ends either in seamless continuation or in a hash-verified restore from the
last checkpoint, with the entity census exact. Handoffs gain an acknowledgement so a transfer
lost with a dropped connection can never lose or duplicate an entity.

## Owned files
```
crates/sw-shard/src/handoff.rs, census.rs     (acked mode)
crates/sw-coord/src/{faults.rs, coordinator.rs hooks}
crates/sw-sim/src/faults/**                    (fault campaign driver)
scripts/faults/**                              (cgroup throttle, partition helpers)
docs/failover.md
REPORT.md                                      (fault section, via `sw report`)
```

---

## P13-T2 Acked handoffs (`--handoff=acked`) — do this first

Lockstep (v1) removes the group from A at the end of tick N and relies on the neighbor
barrier + reliable links for B to insert it at N+1. Acked mode adds:
1. **Sender (A)**, phase 8 of N: instead of deleting, move every member into
   `in_transit: BTreeMap<EntityId, InTransit{ entity: Entity, target: ShardId, sent: Tick }>`.
   In-transit entities are **not ticked**, not in any chunk, not in `entity_index`, not
   visible to queries (A keeps a ghost and forwarding pointer exactly as in lockstep).
   Send `EntityTransfer` as before.
2. **Receiver (B)**, phase 2 of N+1: apply the transfer exactly as in lockstep, then add
   `Control::TransferAck{entities: <ids>, tick: N+1}` to its tick-(N+1) envelope to A.
   Duplicate transfer (same ids already owned — possible after a resend following reconnect)
   ⇒ ignore the second copy but still ack.
3. **Sender (A)** on `TransferAck` (applied at its next tick, rank 12): delete those ids from
   `in_transit`.
4. **Timeout:** if an in-transit entry is older than `seams.failure_timeout_ms` converted to
   ticks (`failure_timeout_ms / (1000 / tps)`), A sends `Control::Fault("transfer timeout <ids>")`
   to the coordinator, which resolves ownership **from the last checkpoint** (triggers the P8-T4
   restore of all shards). Never "just re-own" the entity — B may have it.
5. **Census:** each shard reports `owned` (excluding in_transit), `transfers_out`,
   `transfers_in`; the coordinator's in-flight = Σ out − Σ in. Identical rule in both modes.
6. **Checkpoints:** `in_transit` is part of `ShardCheckpointMeta`; on restore, an in-transit
   entry whose transfer message is in the receiver's saved inbox resolves by the normal ack
   flow; an entry whose transfer was already applied by the receiver before the checkpoint
   cannot exist (acks are applied only after the receiver applied) — assert it.
7. Determinism: the world is identical in lockstep and acked modes (acks are bookkeeping);
   `sw verify` compares `--handoff=acked` runs against lockstep reference.

**Loss injection on TCP:** add `scripts/faults/drop_connections.sh <link> <every_ms>` using the
Toxiproxy `reset_peer` toxic (connection reset) or `timeout` toxic, and an in-process
equivalent `TcpLink::kill_connection()` hook driven by a seeded schedule.

Tests (multi-process, `SW_PROCESS_TESTS=1` + `SW_TOXIPROXY=1`; in-process variants in CI):
- **E05, E07, E10** scenarios with `--handoff=acked` while every shard↔shard connection is
  reset every 500 ms ⇒ assertions of the scenarios hold; census exact every tick; hash equals
  the lockstep reference.
- `transfer_timeout_triggers_restore`: black-hole one link (Toxiproxy `timeout` toxic) right
  after a transfer is sent for longer than the failure timeout ⇒ restore from checkpoint,
  RESTORE VERIFIED, census exact.

**Acceptance P13-T2:** E05, E07, E10 pass with `--handoff=acked` under connection drops; census exact.

---

## P13-T1 Fault campaign

### Fault matrix (`sw faults --profile small --scenario S02 --out runs/faults-<id>`)
Each fault is one run (multi-process via `sw up --supervise`, `--handoff=acked`), seeded
random fault tick in [2,000, 6,000], total 8,000 ticks, checkpoint interval 400:

| Fault | How | Expected outcome |
| --- | --- | --- |
| kill shard | `sw kill --role shard --id <random>` | failure detected ≤ 2.5 s ⇒ pause ⇒ supervisor restart ⇒ restore ⇒ RESTORE VERIFIED ⇒ resume |
| kill gateway | kill gateway 0 of 2 | bots reconnect to gateway 1 (P7) ⇒ **seamless** (no restore); inputs audited exact |
| kill coordinator | kill `sw coord` | shards block (they need coordinator TickDone(T−L)); supervisor restarts the coordinator; v1 failover plan: new coordinator reads CURRENT, sends `Restore{N}` to all ⇒ verified ⇒ resume. Documented in `docs/failover.md` |
| kill bot generator | kill one `sw bots` process | its players linger then leave; supervisor restarts it, bots rejoin ⇒ seamless |
| kill Postgres | `docker compose kill postgres` (or stop the local server) | the next checkpoint's player save fails ⇒ coordinator logs `CHECKPOINT FAILED tick N`, keeps the previous CURRENT, world continues ⇒ Postgres restarted ⇒ next checkpoint succeeds ⇒ seamless |
| partition | disable one shard↔neighbor Toxiproxy proxy for 1 s, then for 5 s | 1 s ⇒ link resumes, seamless (barrier stall only); 5 s ⇒ failure ⇒ restore verified |
| CPU throttle | `scripts/faults/throttle.sh <pid> 25` (cgroups v2 `cpu.max`, or `systemd-run --scope -p CPUQuota=25%` wrapper; Linux, root) | world slows (neighbor barrier), no restore; tick rate recovers after un-throttle ⇒ seamless |
| packet loss | `--impair=netem` 1% loss + reorder (S16) | seamless; 0 seq gaps |

For every run the driver checks: census exact on every tick (coordinator census log);
either no `RESTORE` at all (seamless) or every restore `VERIFIED`; world hash after the run
equals `sw verify --run-dir` reference replay of the recorded inputs and decisions (for
seamless runs) — restores make the run diverge from a no-fault replay by design, so for
restored runs verify from the restored checkpoint onward.

### Recovery-time metrics
Per fault: `detect_ms` (fault → FAILURE log or first stalled tick), `pause_ms`, `restore_ms`
(Restore sent → all RestoreDone), `resume_ms` (fault → first tick after resume), `lost_ticks`
(tick at fault − restored checkpoint tick), and for seamless faults `stall_ms` (longest tick
during the fault window). Written to `<out>/faults.csv`; `sw report` adds a "Fault campaign"
section listing them (min/median/max per fault type over 3 seeds).

### docs/failover.md
Document the v1 plan: shard failure ⇒ global restore from the last checkpoint; coordinator
failure ⇒ restart + global restore; gateway failure ⇒ client reconnect; Postgres failure ⇒
checkpoint skipped; what is lost (≤ one checkpoint interval of world progress); future work
(standby coordinator, per-shard restore).

**Acceptance P13-T1:** every fault ends in seamless continuation or a hash-verified restore;
entity census exact; report lists recovery times.

---

## Decisions to record
- [P13-T2] In-transit entities are invisible and unticked on the sender; timeout resolves via global restore, never by re-owning.
- [P13-T1] Coordinator failover = restart + global restore from CURRENT (v1).
- [P13-T1] Failed Postgres ⇒ checkpoint skipped, CURRENT unchanged.

## Definition of done
Both acceptance checks; the fault section in REPORT.md.
