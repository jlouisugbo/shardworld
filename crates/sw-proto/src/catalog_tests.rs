use proptest::prelude::*;
use sw_core::{BlockPos, ChunkPos, Config, EntityId, ShardId, Tick};
use sw_world::{
    BlockState, Chunk, DVec3, Entity, EntityKind, EntityKindTable, Equipment, ItemKind, ItemStack,
    PlayerAction, PlayerInputState,
};

use crate::envelope::{Envelope, decode_envelope, decode_envelope_head, encode_envelope};
use crate::error::ProtoError;
use crate::frame::{MAX_FRAME, decode_frame};
use crate::ids::ActorId;
use crate::kind_stats::KindStats;
use crate::msg::{Control, GhostState, HaloChunk, Msg};

fn kind_table() -> EntityKindTable {
    let cfg = Config::from_toml_str(include_str!("../../../config/default.toml"))
        .unwrap()
        .validate()
        .unwrap();
    EntityKindTable::from_config(&cfg).expect("entity_kinds in default config")
}

fn arb_entity_id() -> impl Strategy<Value = EntityId> {
    (0u8..=255u8, 1u64..100_000)
        .prop_map(|(shard, acct)| EntityId::new(ShardId(shard), acct).unwrap())
}

fn arb_dvec3() -> impl Strategy<Value = DVec3> {
    (-1000.0f64..1000.0, -64.0f64..320.0, -1000.0f64..1000.0)
        .prop_map(|(x, y, z)| DVec3::new(x, y, z))
}

fn arb_block_pos() -> impl Strategy<Value = BlockPos> {
    (-512i32..512, -64i32..320, -512i32..512).prop_map(|(x, y, z)| BlockPos::new(x, y, z))
}

fn arb_section_bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 8..128)
}

fn arb_halo_chunk() -> impl Strategy<Value = HaloChunk> {
    (
        any::<i32>(),
        any::<i32>(),
        -64i32..0,
        prop::collection::vec(arb_section_bytes(), 1..4),
    )
        .prop_map(|(x, z, min_y, sections)| HaloChunk {
            pos: ChunkPos::new(x, z),
            min_y,
            sections,
        })
}

fn arb_item_stack() -> impl Strategy<Value = ItemStack> {
    (1000u16..1010, 1u8..64).prop_map(|(id, count)| ItemStack::new(ItemKind(id), count))
}

fn arb_equipment() -> impl Strategy<Value = Equipment> {
    (
        prop::option::of(arb_item_stack()),
        prop::collection::vec(prop::option::of(arb_item_stack()), 4),
    )
        .prop_map(|(main, armor)| Equipment {
            main_hand: main,
            armor: armor
                .into_iter()
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or([None, None, None, None]),
        })
}

fn arb_ghost_state() -> impl Strategy<Value = GhostState> {
    (
        prop_oneof![Just(EntityKind::Player), Just(EntityKind::Zombie)],
        arb_dvec3(),
        arb_dvec3(),
        -180.0f64..180.0,
        -90.0f64..90.0,
        0.0f64..20.0,
        arb_equipment(),
        any::<bool>(),
        prop::option::of(arb_entity_id()),
    )
        .prop_map(
            |(kind, pos, vel, yaw, pitch, health, equipment, is_player, vehicle)| GhostState {
                kind,
                pos,
                vel,
                yaw,
                pitch,
                health,
                equipment,
                is_player,
                vehicle,
            },
        )
}

fn arb_entity() -> impl Strategy<Value = Entity> {
    (
        arb_entity_id(),
        prop_oneof![Just(EntityKind::Player), Just(EntityKind::Cow)],
        arb_dvec3(),
    )
        .prop_map(|(id, kind, pos)| Entity::new(id, kind, pos, &kind_table()))
}

fn arb_player_action() -> impl Strategy<Value = PlayerAction> {
    prop_oneof![
        arb_entity_id().prop_map(PlayerAction::Attack),
        (-180.0f64..180.0, -90.0f64..90.0)
            .prop_map(|(yaw, pitch)| PlayerAction::Shoot { yaw, pitch }),
        (-180.0f64..180.0, -90.0f64..90.0)
            .prop_map(|(yaw, pitch)| PlayerAction::ThrowPearl { yaw, pitch }),
        (arb_block_pos(), 0u16..74).prop_map(|(pos, state)| PlayerAction::Place {
            pos,
            state: BlockState(state),
        }),
        arb_block_pos().prop_map(|pos| PlayerAction::Break { pos }),
        arb_entity_id().prop_map(PlayerAction::Mount),
        Just(PlayerAction::Dismount),
        arb_entity_id().prop_map(PlayerAction::Leash),
        arb_block_pos().prop_map(|pos| PlayerAction::Ignite { pos }),
    ]
}

fn arb_actor() -> impl Strategy<Value = ActorId> {
    prop_oneof![
        any::<u32>().prop_map(ActorId::Bot),
        any::<u8>().prop_map(ActorId::Gateway),
        any::<u8>().prop_map(|s| ActorId::Shard(ShardId(s))),
        Just(ActorId::Coordinator),
    ]
}

fn arb_tick() -> impl Strategy<Value = Tick> {
    any::<u64>().prop_map(Tick)
}

fn arb_shard() -> impl Strategy<Value = ShardId> {
    any::<u8>().prop_map(ShardId)
}

fn arb_chunk_pos() -> impl Strategy<Value = ChunkPos> {
    (any::<i32>(), any::<i32>()).prop_map(|(x, z)| ChunkPos::new(x, z))
}

/// Every `Control` variant except `Relay`, which wraps one of the others.
fn arb_control() -> impl Strategy<Value = Control> {
    let lifecycle = prop_oneof![
        arb_tick().prop_map(Control::TickDone),
        arb_tick().prop_map(Control::Checkpoint),
        arb_tick().prop_map(Control::CheckpointDone),
        any::<u64>().prop_map(|sent_ms| Control::Heartbeat { sent_ms }),
        Just(Control::Pause),
        Just(Control::Resume),
        Just(Control::Stop),
        arb_tick().prop_map(Control::BarrierArrive),
        arb_tick().prop_map(Control::BarrierRelease),
        arb_tick().prop_map(|at_tick| Control::Start { at_tick }),
        arb_tick().prop_map(|checkpoint_tick| Control::Restore { checkpoint_tick }),
        arb_tick().prop_map(|tick| Control::RestoreDone { tick }),
    ];
    let world = prop_oneof![
        (arb_entity_id(), arb_shard(), arb_tick()).prop_map(|(entity, owner, tick)| {
            Control::DirectoryNotify {
                entity,
                owner,
                tick,
            }
        }),
        (any::<u64>(), arb_chunk_pos())
            .prop_map(|(request, pos)| Control::ChunkFetch { request, pos }),
        (
            any::<u64>(),
            arb_chunk_pos(),
            prop::option::of(prop::collection::vec(arb_section_bytes(), 0..3)),
        )
            .prop_map(|(request, pos, sections)| Control::ChunkFetchReply {
                request,
                pos,
                sections,
            }),
        (prop::collection::vec(arb_entity_id(), 0..4), arb_tick())
            .prop_map(|(entities, tick)| Control::TransferAck { entities, tick }),
        any::<u8>().prop_map(|gateway| Control::GatewayHello { gateway }),
        (arb_entity_id(), any::<u8>(), arb_dvec3()).prop_map(|(player, gateway, spawn)| {
            Control::PlayerJoin {
                player,
                gateway,
                spawn,
            }
        }),
        arb_entity_id().prop_map(|player| Control::PlayerLeave { player }),
    ];
    let diagnostics = prop_oneof![
        (any::<u64>(), any::<u64>()).prop_map(|(nonce, sent_ns)| Control::Ping { nonce, sent_ns }),
        (any::<u64>(), any::<u64>()).prop_map(|(nonce, sent_ns)| Control::Pong { nonce, sent_ns }),
        any::<String>().prop_map(Control::Fault),
        (arb_tick(), any::<u128>()).prop_map(|(tick, hash)| Control::HashReport { tick, hash }),
        (arb_tick(), any::<[u64; 5]>()).prop_map(
            |(tick, [owned, spawned, removed, transfers_out, transfers_in])| Control::Census {
                tick,
                owned,
                spawned,
                removed,
                transfers_out,
                transfers_in,
            }
        ),
        (arb_shard(), any::<u64>()).prop_map(|(neighbor, silent_ms)| Control::NeighborSilent {
            neighbor,
            silent_ms,
        }),
    ];
    prop_oneof![lifecycle, world, diagnostics]
}

fn arb_msg() -> impl Strategy<Value = Msg> {
    prop_oneof![
        8 => arb_plain_msg(),
        1 => (arb_actor(), arb_actor(), arb_plain_msg()).prop_map(|(to, from, msg)| {
            Msg::Control(Control::Relay {
                to,
                from,
                msg: Box::new(msg),
            })
        }),
    ]
}

fn arb_plain_msg() -> impl Strategy<Value = Msg> {
    prop_oneof![
        (arb_entity_id(), 0u8..=8u8, any::<u64>()).prop_map(|(entity, owner, effective)| {
            Msg::DirectoryUpdate {
                entity,
                owner: ShardId(owner),
                effective: Tick(effective),
            }
        }),
        (arb_entity_id(), 0u8..=8u8, any::<u64>()).prop_map(|(player, new_shard, effective)| {
            Msg::RoutingChange {
                player,
                new_shard: ShardId(new_shard),
                effective: Tick(effective),
            }
        }),
        prop::collection::vec(arb_halo_chunk(), 0..2).prop_map(|chunks| Msg::HaloDiff { chunks }),
        (arb_entity_id(), prop::option::of(arb_ghost_state()))
            .prop_map(|(id, state)| { Msg::GhostUpdate { id, state } }),
        (prop::collection::vec(arb_entity(), 0..3), any::<bool>())
            .prop_map(|(group, forced)| { Msg::EntityTransfer { group, forced } }),
        (
            arb_dvec3(),
            0.0f64..8.0,
            any::<u64>(),
            prop::option::of(arb_entity_id()),
            prop::collection::vec((arb_block_pos(), 0u16..74u16), 0..4),
        )
            .prop_map(
                |(center, power, seed, source, overlay)| Msg::ExplosionEvent {
                    center,
                    power,
                    seed,
                    source,
                    overlay: overlay
                        .into_iter()
                        .map(|(p, s)| (p, BlockState(s)))
                        .collect(),
                }
            ),
        (arb_block_pos(), 0u16..74u16, 0u16..74u16, 0u8..10).prop_map(
            |(pos, expected, new, cause)| {
                Msg::BlockIntent {
                    pos,
                    expected: BlockState(expected),
                    new: BlockState(new),
                    cause,
                }
            }
        ),
        (
            arb_entity_id(),
            0.0f64..20.0,
            0u8..5,
            arb_dvec3(),
            prop::option::of(arb_entity_id()),
            any::<bool>(),
        )
            .prop_map(|(target, amount, kind, knockback, source, forwarded)| {
                Msg::DamageIntent {
                    target,
                    amount,
                    kind,
                    knockback,
                    source,
                    forwarded,
                }
            }),
        (
            arb_entity_id(),
            arb_dvec3(),
            0.0f64..20.0,
            0u8..5,
            any::<bool>(),
        )
            .prop_map(
                |(target, dest, damage, cause, forwarded)| Msg::TeleportIntent {
                    target,
                    dest,
                    damage,
                    cause,
                    forwarded,
                }
            ),
        (
            arb_entity_id(),
            any::<u64>(),
            any::<f64>(),
            prop::collection::vec(arb_player_action(), 0..3),
        )
            .prop_map(|(player, seq, move_x, actions)| Msg::PlayerInput {
                player,
                seq,
                input: PlayerInputState {
                    move_x,
                    move_z: 0.0,
                    jump: false,
                    sprint: true,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                actions,
            }),
        (arb_dvec3(), 0u16..100).prop_map(|(pos, kind)| Msg::Cosmetic { pos, kind }),
        arb_control().prop_map(Msg::Control),
    ]
}

fn arb_envelope() -> impl Strategy<Value = Envelope> {
    (
        arb_actor(),
        arb_actor(),
        any::<u64>(),
        any::<u64>(),
        prop::collection::vec(arb_msg(), 0..6),
    )
        .prop_map(|(from, to, seq, tick, msgs)| Envelope {
            from,
            to,
            tick,
            seq,
            msgs,
        })
}

proptest! {
    #[test]
    fn envelope_catalog_round_trip(env in arb_envelope()) {
        let bytes = encode_envelope(&env).unwrap();
        let decoded = decode_envelope(&bytes).unwrap();
        prop_assert_eq!(env, decoded);
    }

    #[test]
    fn envelope_head_matches_full_decode(env in arb_envelope()) {
        let bytes = encode_envelope(&env).unwrap();
        prop_assert_eq!(decode_envelope_head(&bytes).unwrap(), (env.from, env.seq));
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode_envelope(&bytes);
        let _ = decode_frame(&bytes);
    }

    #[test]
    fn corrupted_envelope_never_panics(
        env in arb_envelope(),
        at in any::<prop::sample::Index>(),
        value in any::<u8>(),
    ) {
        let mut bytes = encode_envelope(&env).unwrap();
        let at = at.index(bytes.len());
        bytes[at] = value;
        let _ = decode_envelope(&bytes);
    }
}

fn control_envelope(control: Control) -> Envelope {
    Envelope {
        from: ActorId::Gateway(0),
        to: ActorId::Coordinator,
        tick: 0,
        seq: 1,
        msgs: vec![Msg::Control(control)],
    }
}

#[test]
fn forged_string_length_is_an_error() {
    let mut bytes = encode_envelope(&control_envelope(Control::Fault(String::new()))).unwrap();
    assert_eq!(bytes.pop(), Some(0), "the empty string is one length byte");
    bytes.push(253); // bincode varint marker: a u64 follows
    bytes.extend_from_slice(&(1_u64 << 62).to_le_bytes());
    assert!(matches!(
        decode_envelope(&bytes),
        Err(ProtoError::Decode(_))
    ));
}

#[test]
fn trailing_and_truncated_bytes_are_errors() {
    let bytes = encode_envelope(&control_envelope(Control::Pause)).unwrap();
    let mut long = bytes.clone();
    long.push(0);
    assert!(matches!(
        decode_envelope(&long),
        Err(ProtoError::TrailingBytes(1))
    ));
    for len in 0..bytes.len() {
        assert!(decode_envelope(&bytes[..len]).is_err(), "prefix {len}");
    }
}

#[test]
fn nested_relay_is_rejected_without_exhausting_the_stack() {
    fn relay(msg: Msg) -> Msg {
        Msg::Control(Control::Relay {
            to: ActorId::Coordinator,
            from: ActorId::Coordinator,
            msg: Box::new(msg),
        })
    }
    let pause = encode_envelope(&control_envelope(Control::Pause)).unwrap();
    let relayed = |msg| {
        let mut env = control_envelope(Control::Pause);
        env.msgs = vec![msg];
        env
    };
    let one = encode_envelope(&relayed(relay(Msg::Control(Control::Pause)))).unwrap();
    assert!(decode_envelope(&one).is_ok());

    // Splice the bytes of one relay level in many times over.
    let msg_at = pause.len() - 2;
    let level = &one[msg_at..one.len() - 2];
    let mut deep = one[..msg_at].to_vec();
    for _ in 0..1_000_000 {
        deep.extend_from_slice(level);
    }
    deep.extend_from_slice(&one[one.len() - 2..]);
    assert!(matches!(decode_envelope(&deep), Err(ProtoError::Decode(_))));

    // The failed decode must not poison later ones on this thread.
    assert!(decode_envelope(&one).is_ok());
}

#[test]
fn oversized_envelope_is_not_encoded() {
    let env = control_envelope(Control::Fault("x".repeat(MAX_FRAME as usize)));
    assert!(matches!(
        encode_envelope(&env),
        Err(ProtoError::TooLarge { .. })
    ));
}

#[test]
fn kind_stats_count_and_size_every_kind() {
    let msgs = sample_each_kind();
    let sizes: Vec<u64> = msgs
        .iter()
        .map(|m| {
            bincode::serde::encode_to_vec(m, bincode::config::standard())
                .unwrap()
                .len() as u64
        })
        .collect();
    let mut env = control_envelope(Control::Pause);
    env.msgs = msgs;
    let mut stats = KindStats::default();
    stats.add_envelope(&env);
    stats.add_envelope(&env);
    assert_eq!(stats.count, [2; 12]);
    assert_eq!(
        stats.bytes.to_vec(),
        sizes.iter().map(|s| s * 2).collect::<Vec<_>>()
    );
}

/// All sections of one generated column: stone, dirt, a grass surface, scattered ore.
fn terrain_sections() -> Vec<Vec<u8>> {
    let cfg = Config::from_toml_str(include_str!("../../../config/default.toml"))
        .unwrap()
        .validate()
        .unwrap();
    let mut chunk = Chunk::new_empty(ChunkPos::new(0, 0), &cfg);
    for x in 0..16 {
        for z in 0..16 {
            let surface = 60 + (x * 3 + z * 5) % 9;
            for y in chunk.min_y()..=surface {
                let state = match surface - y {
                    0 => BlockState::GRASS_BLOCK,
                    1..=3 => BlockState::DIRT,
                    _ => BlockState::STONE,
                };
                chunk.set(BlockPos::new(x, y, z), state);
            }
        }
    }
    chunk
        .sections()
        .iter()
        .map(|s| {
            let palette: Vec<u16> = s.palette().iter().map(|b| b.0).collect();
            bincode::serde::encode_to_vec(
                (s.bits(), palette, s.data()),
                bincode::config::standard(),
            )
            .unwrap()
        })
        .collect()
}

fn sample_each_kind() -> Vec<Msg> {
    let kinds = kind_table();
    let player_id = EntityId::new(ShardId(1), 42).unwrap();
    let mut player = Entity::new(
        player_id,
        EntityKind::Player,
        DVec3::new(10.0, 64.0, 10.0),
        &kinds,
    );
    for i in 0..36 {
        player.inventory[i] = Some(ItemStack::new(ItemKind::WHEAT, 16));
    }
    player.equipment.main_hand = Some(ItemStack::new(ItemKind::ARROW, 32));

    vec![
        Msg::DirectoryUpdate {
            entity: player_id,
            owner: ShardId(1),
            effective: Tick(5),
        },
        Msg::RoutingChange {
            player: player_id,
            new_shard: ShardId(2),
            effective: Tick(5),
        },
        Msg::HaloDiff {
            chunks: vec![HaloChunk {
                pos: ChunkPos::new(0, 0),
                min_y: -64,
                sections: terrain_sections(),
            }],
        },
        Msg::GhostUpdate {
            id: player_id,
            state: Some(GhostState {
                kind: EntityKind::Player,
                pos: player.pos,
                vel: DVec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
                health: 20.0,
                equipment: player.equipment.clone(),
                is_player: true,
                vehicle: None,
            }),
        },
        Msg::EntityTransfer {
            group: vec![player],
            forced: false,
        },
        Msg::ExplosionEvent {
            center: DVec3::new(8.0, 64.0, 8.0),
            power: 4.0,
            seed: 99,
            source: Some(player_id),
            overlay: vec![(BlockPos::new(8, 64, 8), BlockState::STONE)],
        },
        Msg::BlockIntent {
            pos: BlockPos::new(8, 64, 8),
            expected: BlockState::GRASS_BLOCK,
            new: BlockState::AIR,
            cause: 1,
        },
        Msg::DamageIntent {
            target: player_id,
            amount: 2.0,
            kind: 0,
            knockback: DVec3::new(0.1, 0.2, 0.3),
            source: None,
            forwarded: false,
        },
        Msg::TeleportIntent {
            target: player_id,
            dest: DVec3::new(1.0, 70.0, 1.0),
            damage: 0.0,
            cause: 0,
            forwarded: true,
        },
        Msg::PlayerInput {
            player: player_id,
            seq: 7,
            input: PlayerInputState::default(),
            actions: vec![PlayerAction::Break {
                pos: BlockPos::new(9, 64, 9),
            }],
        },
        Msg::Cosmetic {
            pos: DVec3::new(5.0, 65.0, 5.0),
            kind: 3,
        },
        Msg::Control(Control::TickDone(Tick(1))),
    ]
}

#[test]
fn serialized_sizes_logged() {
    let msgs = sample_each_kind();
    let ranks: Vec<u8> = msgs.iter().map(Msg::kind_rank).collect();
    assert_eq!(ranks, (1..=12).collect::<Vec<u8>>());
    for msg in msgs {
        let bytes = bincode::serde::encode_to_vec(&msg, bincode::config::standard()).unwrap();
        eprintln!(
            "{} (rank {}): {} bytes",
            msg.kind_name(),
            msg.kind_rank(),
            bytes.len()
        );
    }
}
