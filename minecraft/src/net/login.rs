//! Everything before the player is in the world: status pings, login and configuration.

use azalea_auth::game_profile::GameProfile;
use azalea_core::identifier::Identifier;
use azalea_crypto::offline::generate_uuid;
use azalea_protocol::packets::common::c_custom_payload::ClientboundCustomPayload;
use azalea_protocol::packets::common::c_disconnect::ClientboundDisconnect;
use azalea_protocol::packets::config::c_finish_configuration::ClientboundFinishConfiguration;
use azalea_protocol::packets::config::c_select_known_packs::ClientboundSelectKnownPacks;
use azalea_protocol::packets::config::c_update_enabled_features::ClientboundUpdateEnabledFeatures;
use azalea_protocol::packets::config::{ClientboundConfigPacket, ServerboundConfigPacket};
use azalea_protocol::packets::handshake::ServerboundHandshakePacket;
use azalea_protocol::packets::login::ServerboundLoginPacket;
use azalea_protocol::packets::login::c_apply_options::ConnectionOpts;
use azalea_protocol::packets::login::c_login_disconnect::ClientboundLoginDisconnect;
use azalea_protocol::packets::login::c_login_finished::ClientboundLoginFinished;
use azalea_protocol::packets::login::c_setup_compression::ClientboundSetupCompression;
use azalea_protocol::packets::status::ServerboundStatusPacket;
use azalea_protocol::packets::status::c_pong_response::ClientboundPongResponse;
use azalea_protocol::packets::status::c_status_response::{
    ClientboundStatusResponse, Players, Version,
};
use azalea_protocol::packets::{ClientIntention, PROTOCOL_VERSION, ProtocolPacket, VERSION_NAME};
use uuid::Uuid;

use super::compression;
use super::connection::{Connection, ConnectionError, message};
use super::registries::{RegistryPackets, vanilla_pack};
use crate::world::Profile;

const MAX_NAME_LENGTH: usize = 16;
const BRAND: &[u8] = b"shardworld";

pub struct ServerStatus {
    pub online: usize,
    pub capacity: usize,
}

pub struct LoggedIn {
    pub profile: Profile,
    pub view_distance: u8,
}

/// Returns `None` once a status ping has been answered.
pub async fn handshake(
    connection: &mut Connection,
    status: ServerStatus,
    registries: &RegistryPackets,
) -> Result<Option<LoggedIn>, ConnectionError> {
    let ServerboundHandshakePacket::Intention(intention) = connection.read().await?;
    match intention.intention {
        ClientIntention::Status => {
            answer_status(connection, status).await?;
            Ok(None)
        }
        ClientIntention::Login if intention.protocol_version != PROTOCOL_VERSION => {
            refuse(
                connection,
                format!("This server needs Minecraft {VERSION_NAME}"),
            )
            .await
        }
        ClientIntention::Login => {
            let profile = login(connection).await?;
            connection.allow_long_frames();
            let view_distance = configure(connection, registries).await?;
            Ok(Some(LoggedIn {
                profile,
                view_distance,
            }))
        }
        ClientIntention::Transfer => {
            refuse(
                connection,
                "This server does not accept transfers".to_owned(),
            )
            .await
        }
    }
}

async fn answer_status(
    connection: &mut Connection,
    status: ServerStatus,
) -> Result<(), ConnectionError> {
    let response = ClientboundStatusResponse {
        description: message("shardworld"),
        favicon: None,
        players: Some(Players {
            max: status.capacity as i32,
            online: status.online as i32,
            sample: Vec::new(),
        }),
        version: Some(Version {
            name: VERSION_NAME.to_owned(),
            protocol: PROTOCOL_VERSION,
        }),
        enforces_secure_chat: Some(false),
        contact: None,
    };
    let mut response = Some(response);
    loop {
        match connection.read().await {
            Ok(ServerboundStatusPacket::StatusRequest(_)) => {
                let Some(response) = response.take() else {
                    return Err(ConnectionError::Unexpected("status_request"));
                };
                connection.queue(response)?;
                connection.flush().await?;
            }
            Ok(ServerboundStatusPacket::PingRequest(ping)) => {
                connection.queue(ClientboundPongResponse { time: ping.time })?;
                return connection.flush().await;
            }
            // Clients may leave without measuring the ping.
            Err(ConnectionError::Closed) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

async fn login(connection: &mut Connection) -> Result<Profile, ConnectionError> {
    let hello = match connection.read().await? {
        ServerboundLoginPacket::Hello(hello) => hello,
        other => return Err(ConnectionError::Unexpected(other.name())),
    };
    if !is_valid_name(&hello.name) {
        return refuse(connection, "Invalid characters in username".to_owned()).await;
    }
    // Accounts are not checked, so the uuid comes from the name and not from the client.
    let profile = Profile {
        uuid: generate_uuid(&hello.name),
        name: hello.name,
    };
    connection.queue(ClientboundSetupCompression {
        compression_threshold: compression::THRESHOLD as i32,
    })?;
    connection.queue(ClientboundLoginFinished {
        game_profile: GameProfile::new(profile.uuid, profile.name.clone()),
        session_id: Uuid::new_v4(),
        // Both sides do this right after the client's answer.
        options: ConnectionOpts {
            encryption: false,
            compression: true,
        },
    })?;
    connection.flush().await?;
    match connection.read().await? {
        ServerboundLoginPacket::LoginAcknowledged(_) => {
            connection.start_compression();
            Ok(profile)
        }
        other => Err(ConnectionError::Unexpected(other.name())),
    }
}

/// Returns the client's view distance.
async fn configure(
    connection: &mut Connection,
    registries: &RegistryPackets,
) -> Result<u8, ConnectionError> {
    let mut brand = vec![BRAND.len() as u8];
    brand.extend(BRAND);
    connection.queue::<ClientboundConfigPacket>(ClientboundCustomPayload {
        identifier: Identifier::const_new("brand"),
        data: brand.into(),
    })?;
    connection.queue(ClientboundUpdateEnabledFeatures {
        features: vec![Identifier::const_new("vanilla")],
    })?;
    connection.queue(ClientboundSelectKnownPacks {
        known_packs: vec![vanilla_pack()],
    })?;
    connection.flush().await?;

    let mut view_distance = u8::MAX;
    let mut sent_registries = false;
    loop {
        match connection.read().await? {
            ServerboundConfigPacket::ClientInformation(packet) => {
                view_distance = packet.information.view_distance;
            }
            ServerboundConfigPacket::SelectKnownPacks(packet) if !sent_registries => {
                if !packet.known_packs.contains(&vanilla_pack()) {
                    let reason = format!("This server needs the vanilla {VERSION_NAME} data pack");
                    connection
                        .close::<ClientboundConfigPacket>(ClientboundDisconnect {
                            reason: message(reason.as_str()),
                        })
                        .await;
                    return Err(ConnectionError::Refused(reason));
                }
                sent_registries = true;
                for packet in registries.iter() {
                    connection.queue_encoded(packet)?;
                }
                connection.queue(ClientboundFinishConfiguration)?;
                connection.flush().await?;
            }
            ServerboundConfigPacket::FinishConfiguration(_) if sent_registries => {
                return Ok(view_distance);
            }
            packet @ (ServerboundConfigPacket::SelectKnownPacks(_)
            | ServerboundConfigPacket::FinishConfiguration(_)) => {
                return Err(ConnectionError::Unexpected(packet.name()));
            }
            // The client's brand, and answers to things we never ask.
            _ => {}
        }
    }
}

async fn refuse<T>(connection: &mut Connection, reason: String) -> Result<T, ConnectionError> {
    connection
        .close(ClientboundLoginDisconnect {
            reason: message(reason.as_str()),
        })
        .await;
    Err(ConnectionError::Refused(reason))
}

fn is_valid_name(name: &str) -> bool {
    (1..=MAX_NAME_LENGTH).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
