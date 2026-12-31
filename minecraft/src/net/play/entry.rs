//! What a client needs to know on entering the world, before any chunks.

use azalea_auth::game_profile::GameProfile;
use azalea_core::game_type::{GameMode, OptionalGameType};
use azalea_core::identifier::Identifier;
use azalea_core::position::{BlockPos as McBlockPos, GlobalPos};
use azalea_protocol::common::player_spawn_info::CommonPlayerSpawnInfo;
use azalea_protocol::packets::game::c_game_event::{ClientboundGameEvent, EventType};
use azalea_protocol::packets::game::c_initialize_border::ClientboundInitializeBorder;
use azalea_protocol::packets::game::c_login::ClientboundLogin;
use azalea_protocol::packets::game::c_player_abilities::{
    ClientboundPlayerAbilities, PlayerAbilitiesFlags,
};
use azalea_protocol::packets::game::c_player_info_update::{
    ActionEnumSet, ClientboundPlayerInfoUpdate, PlayerInfoEntry,
};
use azalea_protocol::packets::game::c_set_chunk_cache_center::ClientboundSetChunkCacheCenter;
use azalea_protocol::packets::game::c_set_default_spawn_position::ClientboundSetDefaultSpawnPosition;
use azalea_protocol::packets::game::c_set_time::{ClientboundSetTime, ClockState};
use azalea_registry::data::{DimensionKind, WorldClock};
use indexmap::IndexMap;
use sw_core::{CHUNK_SIZE, ChunkRect};

use super::Session;
use crate::net::connection::ConnectionError;
use crate::world::Profile;

const OVERWORLD: Identifier = Identifier::const_new("overworld");
const NOON: u64 = 6000;
const FLYING_SPEED: f32 = 0.05;
const WALKING_SPEED: f32 = 0.1;
/// The largest border the official server allows.
const MAX_BORDER: u32 = 29_999_984;

pub fn send(
    session: &mut Session<'_>,
    profile: Profile,
    bounds: ChunkRect,
    view_distance: u8,
    capacity: usize,
) -> Result<(), ConnectionError> {
    let pose = session.pose;
    let center = pose.chunk();
    session.connection.queue(ClientboundLogin {
        entity_id: session.id.0.into(),
        hardcore: false,
        levels: vec![OVERWORLD],
        max_players: capacity as i32,
        chunk_radius: view_distance.into(),
        simulation_distance: view_distance.into(),
        reduced_debug_info: false,
        show_death_screen: true,
        do_limited_crafting: false,
        common: CommonPlayerSpawnInfo {
            dimension_type: DimensionKind::Overworld,
            dimension: OVERWORLD,
            game_type: GameMode::Creative,
            previous_game_type: OptionalGameType(None),
            is_flat: true,
            last_death_location: None,
            portal_cooldown: 0,
            sea_level: 63,
        },
        online_mode: false,
        enforces_secure_chat: false,
    })?;
    session.connection.queue(ClientboundPlayerAbilities {
        flags: PlayerAbilitiesFlags {
            invulnerable: true,
            flying: false,
            can_fly: true,
            instant_break: true,
        },
        flying_speed: FLYING_SPEED,
        walking_speed: WALKING_SPEED,
    })?;
    session.teleport(pose)?;
    session.connection.queue(list_player(profile))?;
    session.connection.queue(border(bounds))?;
    session.connection.queue(ClientboundSetTime {
        game_time: 0,
        clock_updates: IndexMap::from([(
            WorldClock::Overworld,
            ClockState {
                total_ticks: NOON,
                partial_tick: 0.0,
                rate: 0.0,
            },
        )]),
    })?;
    session
        .connection
        .queue(ClientboundSetDefaultSpawnPosition {
            global_pos: GlobalPos {
                dimension: OVERWORLD,
                pos: McBlockPos::new(
                    pose.pos.x.floor() as i32,
                    pose.pos.y.floor() as i32,
                    pose.pos.z.floor() as i32,
                ),
            },
            yaw: pose.yaw,
            pitch: pose.pitch,
        })?;
    // Lets the client close its loading screen once the chunks around it have arrived.
    session.connection.queue(ClientboundGameEvent {
        event: EventType::LevelChunksLoadStart,
        param: 0.0,
    })?;
    session.connection.queue(ClientboundSetChunkCacheCenter {
        x: center.x,
        z: center.z,
    })
}

/// Adds a player to the client's player list. It cannot show a player who is not on it.
pub fn list_player(profile: Profile) -> ClientboundPlayerInfoUpdate {
    ClientboundPlayerInfoUpdate {
        actions: ActionEnumSet {
            add_player: true,
            initialize_chat: false,
            update_game_mode: true,
            update_listed: true,
            update_latency: true,
            update_display_name: false,
            update_list_order: false,
            update_hat: false,
        },
        entries: vec![PlayerInfoEntry {
            profile: GameProfile::new(profile.uuid, profile.name),
            game_mode: GameMode::Creative,
            listed: true,
            ..PlayerInfoEntry::default()
        }],
    }
}

fn border(bounds: ChunkRect) -> ClientboundInitializeBorder {
    let blocks = |chunks: i32| f64::from(chunks * CHUNK_SIZE);
    let size = blocks(bounds.x1 - bounds.x0);
    ClientboundInitializeBorder {
        new_center_x: blocks(bounds.x0 + bounds.x1) / 2.0,
        new_center_z: blocks(bounds.z0 + bounds.z1) / 2.0,
        old_size: size,
        new_size: size,
        lerp_time: 0,
        new_absolute_max_size: MAX_BORDER,
        warning_blocks: 0,
        warning_time: 0,
    }
}
