# shardworld progress
Updated: 2026-09-25 06:26 EDT   Stage: 2 complete   Milestone: —

## Tickets
| Ticket | Status (todo/in-progress/review/merged/blocked) | Branch | Agent | Notes |
| --- | --- | --- | --- | --- |
| P0-T1 | merged | main | — | merge 5b4370609fada015eb335cfe4343fc574242b846 |
| P0-T2 | merged | main | — | merge 5b4370609fada015eb335cfe4343fc574242b846 |
| P0-T3 | merged | main | — | merge 5b4370609fada015eb335cfe4343fc574242b846 |
| P1-T1 | merged | main | — | merge 7b8b91778cd812a8bd5ba85de878530680732deb |
| P1-T2 | merged | main | — | merge 7b8b91778cd812a8bd5ba85de878530680732deb |
| P1-T3 | merged | main | — | merge 7b8b91778cd812a8bd5ba85de878530680732deb |
| P1-T4 | todo | — | — | Synthetic world generator; waits for P8-T1 and P11-T1 |
| P2-T1 | todo | — | — | IslandView trait and movement |
| P2-T2 | todo | — | — | Combat, projectiles, items |
| P2-T3 | todo | — | — | Explosions |
| P2-T4 | todo | — | — | Block updates |
| P2-T5 | todo | — | — | Mob AI and spawning |
| P3-T1 | todo | — | — | Active set |
| P3-T2 | todo | — | — | Union-find island builder |
| P3-T3 | todo | — | — | Ownership move and IslandView |
| P3-T4 | todo | — | — | Parallel tick and reference mode |
| P3-T5 | todo | — | — | Tick pacing and phase metrics |
| P4-T1 | todo | — | — | T1a merged 4d9107b3a964d8cf9a0cd437df067c8c48f8638f; T1b catalog not started |
| P4-T2 | merged | main | — | merge 4d9107b3a964d8cf9a0cd437df067c8c48f8638f |
| P4-T3 | merged | main | — | merge 4d9107b3a964d8cf9a0cd437df067c8c48f8638f |
| P4-T4 | todo | — | — | Real TCP links, processes and launcher |
| P5-T1 | todo | — | — | Shard actor and world partition |
| P5-T2 | todo | — | — | Halo |
| P5-T3 | todo | — | — | Ghosts |
| P5-T4 | todo | — | — | Intents and events |
| P5-T5 | todo | — | — | Handoffs |
| P6-T1 | todo | — | — | Coordinator and tree barrier |
| P6-T2 | todo | — | — | Neighbor barrier |
| P6-T3 | todo | — | — | Directory and relay |
| P6-T4 | todo | — | — | Heartbeats and failure detection |
| P7-T1 | todo | — | — | Gateway process |
| P7-T2 | todo | — | — | Client packet model |
| P7-T3 | todo | — | — | Bot behaviors |
| P8-T1 | todo | — | — | Chunk stores |
| P8-T2 | todo | — | — | I/O thread |
| P8-T3 | todo | — | — | Player store |
| P8-T4 | todo | — | — | Coordinated checkpoints and recovery |
| P9-T1 | todo | — | — | Determinism harness |
| P9-T2 | todo | — | — | Scripted scenario framework and E01–E35 |
| P9-T3 | todo | — | — | Invariant checks and soak |
| P10-T1 | todo | — | — | Single-island speed |
| P10-T2 | todo | — | — | Two-phase ticking |
| P10-T3 | todo | — | — | Checkerboard sub-ticking |
| P10-T4 | todo | — | — | Degradation and shard-level balancing |
| P11-T1 | merged | main | — | merge c9b9e32e3d92f04c1bd0396fe782ebeb4bf3ac9d |
| P11-T2 | todo | — | — | Weather effects |
| P12-T1 | todo | — | — | Profiles and scenario files |
| P12-T2 | todo | — | — | Matrix runner |
| P12-T3 | todo | — | — | Report |
| P13-T1 | todo | — | — | Fault campaign |
| P13-T2 | todo | — | — | Acked handoffs |
| SIDE-ci-tools | merged | wt/SIDE-ci-tools | — | merge 3c9b3d0d89097961f5d4ec9b4ad34e7eb24fd607; optional env-gated-toxiproxy / env-gated-postgres jobs |

## Gates
| Stage | ci.sh | determinism | long tests | gated tests not run |
| --- | --- | --- | --- | --- |
| 0 (setup) | n/a | n/a | n/a | n/a |
| 1 (P0) | PASS | n/a (starts stage 4) | not required yet | toxiproxy, tc, ip missing on macOS |
| SIDE-ci-tools | PASS (`==> CI OK`) | n/a | n/a | toxiproxy/netem still gated on this macOS host; optional GHA jobs `env-gated-toxiproxy` / `env-gated-postgres` (skipped on PRs and main pushes) |
| P1-T1 (T1–T3) | PASS (`==> CI OK`) | n/a | n/a | toxiproxy/tc/ip still gated on macOS; merge 7b8b91778cd812a8bd5ba85de878530680732deb |
| P4-T1a (T1a, T2, T3) | PASS (`==> CI OK`) | n/a | n/a | merge 4d9107b3a964d8cf9a0cd437df067c8c48f8638f; P4-T1b and P4-T4 not merged |
| 2 (P1 T1–T3, P4-T1a/T2/T3, P11-T1) | PASS (`==> CI OK`) | n/a (starts stage 4) | not required yet | toxiproxy/tc/ip still gated on macOS; merge c9b9e32e3d92f04c1bd0396fe782ebeb4bf3ac9d |

## Edge cases E01–E35
| ID | Status (pass/fail/pending/gated) | Test or scenario |
| --- | --- | --- |
| E01 | pending | E01_seam_pacing — player paces x∈[505,519] for 2,000 ticks |
| E02 | pending | E02_on_seam — entity at x=512.0, nudged ±0.01 |
| E03 | pending | E03_corner_diagonal — walk (505,·,505) to (520,·,520) |
| E04 | pending | E04_tnt_near_seam — TNT 3 blocks west of x=512 |
| E05 | pending | E05_tnt_launch — trace 1 shifted to x=512 |
| E06 | pending | E06_overspeed — entity vel (10,0,0) toward seam |
| E07 | pending | E07_pearl_seam — pearl trace across seam |
| E08 | pending | E08_thrower_moves — thrower crosses while pearl flies |
| E09 | pending | E09_thrower_dead — thrower killed before landing |
| E10 | pending | E10_minecart_rider — cart + rider on rail across seam |
| E11 | pending | E11_leash — leashed cow / 40-member group across seam |
| E12 | pending | E12_water_seam — source 2 blocks from seam |
| E13 | pending | E13_signal_seam — wire line across seam |
| E14 | pending | E14_double_break — both sides break same block |
| E15 | pending | E15_attack_ghost — player hits ghost zombie |
| E16 | pending | E16_path_beyond_halo — zombie target 60 blocks across seam |
| E17 | pending | E17_spawn_seam — spawn on both sides of seam |
| E18 | pending | E18_item_seam_pickup — item on seam, player other side |
| E19 | pending | E19_checkpoint_handoff — forced transfer at checkpoint, restore |
| E20 | pending | E20_crash_mid_tick — kill_shard mid-tick, restore |
| E21 | pending | E21_chunk_not_loaded — slow store, teleport into unloaded area |
| E22 | gated | E22_chain — tick p95 < 50 (requires P10 at busy) |
| E23 | gated | E23_crowd — 300 players in one chunk (requires P10) |
| E24 | gated | E24_late_input — actors mode, delayed bot link |
| E25 | gated | E25_input_during_handoff — actors mode, input every tick while crossing |
| E26 | gated | E26_slow_links — actors mode, 15 ms shard links |
| E27 | gated | E27_loss_reorder — actors mode, 1% loss + reorder |
| E28 | pending | E28_teleport_far — teleport S0 → S8 |
| E29 | pending | E29_world_border — pushed toward x=0 and world edge |
| E30 | pending | E30_corner_explosion — TNT at (512,·,512) |
| E31 | pass | E31_weather_seam — rain_continuous_across_seam (P11-T1) |
| E32 | pending | E32_degradation_replay — inject degradation decision |
| E33 | pending | E33_id_uniqueness — spawn-heavy 5,000 ticks |
| E34 | pending | E34_fast_forward — start tick 2^32−10, run 20 ticks |
| E35 | pending | E35_vehicle_two_riders — cart with two passengers crossing |

## Open issues / blocked
- P8-T1 / P1-T4 chunk size band — blocked, needs human. At stone_variant_threshold 0.55 and zstd_level 3 the tiny-world probe measures 1.15 KB. The spec probe requires 2–40 KB. Lowering the threshold to 0.36 or zstd_level to -3 meets 2 KB and was rejected. Branch wt/P8-T1 HEAD d9c9c298 still has threshold 0.36; the worktree has an uncommitted restoration to 0.55. Awaiting a human choice before another fix round.
- P11-T1 merged; stage 2 complete; ci.sh PASS. Determinism n/a until stage 4. toxiproxy/tc/ip still gated on macOS. P1-T4, P4-T1b, P4-T4, and P11-T2 are not done.

## Running in parallel right now
- None

## Next
- Stage 3 continues on P2 and P4-T1b. P8 merge waits on the P1-T4 size-band decision. Do not start P1-T4 until P8-T1 is merged. Do not start P4-T4 or P11-T2 until scheduled.
