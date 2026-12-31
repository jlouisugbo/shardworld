//! The registries and tags sent during configuration. Their contents come with azalea.

use azalea_buf::Ctx;
use azalea_codec::Codec;
use azalea_codec::error::{ReadError, WriteError};
use azalea_core::identifier::Identifier;
use azalea_protocol::packets::common::c_update_tags::ClientboundUpdateTags;
use azalea_protocol::packets::config::ClientboundConfigPacket;
use azalea_protocol::packets::config::c_registry_data::ClientboundRegistryData;
use azalea_protocol::packets::config::s_select_known_packs::KnownPack;
use azalea_protocol::packets::{Packet, VERSION_NAME};
use azalea_protocol::write::{PacketEncodeError, serialize_packet};
use azalea_registry::builtin;
use azalea_registry::holder::RegistryContents;
use azalea_registry::holder::default::{VANILLA_SYNCHRONIZED_REGISTRIES, VANILLA_TAGS};
use azalea_registry::holder::tags::TagContents;
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("could not encode a registry packet: {0}")]
    Encode(#[from] PacketEncodeError),
    #[error("could not read the tags: {0}")]
    ReadTags(#[from] ReadError),
    #[error("could not write the tags: {0}")]
    WriteTags(#[from] WriteError),
}

/// The registry and tag packets, encoded once, since every client gets the same.
///
/// They name the registries' entries, whose order defines the numeric ids, but leave out their
/// contents. Clients take those from their own copy of the vanilla data pack.
pub struct RegistryPackets(Vec<Box<[u8]>>);

impl RegistryPackets {
    pub fn encode() -> Result<Self, RegistryError> {
        let registries = synchronized();
        let mut packets = registries
            .registry_ids()
            .into_iter()
            .filter(is_synchronized)
            .map(|registry_id| {
                let names = registries.keys(&registry_id).into_iter();
                encode(ClientboundRegistryData {
                    entries: names.map(|name| (name, None)).collect(),
                    registry_id,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        packets.push(encode(ClientboundUpdateTags {
            tags: networked_tags()?,
        })?);
        Ok(Self(packets))
    }

    pub fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.0.iter().map(AsRef::as_ref)
    }
}

pub fn context() -> Ctx<'static> {
    Ctx::from(&*VANILLA_SYNCHRONIZED_REGISTRIES)
}

pub fn vanilla_pack() -> KnownPack {
    KnownPack {
        namespace: "minecraft".to_owned(),
        id: "core".to_owned(),
        version: VERSION_NAME.to_owned(),
    }
}

/// The biome of the whole world. The fallback is unreachable, since azalea has all vanilla biomes.
pub fn plains_id() -> u32 {
    synchronized()
        .identifier_to_protocol_id(
            &Identifier::const_new("worldgen/biome"),
            &Identifier::const_new("plains"),
        )
        .unwrap_or(0)
}

fn synchronized() -> &'static RegistryContents {
    &VANILLA_SYNCHRONIZED_REGISTRIES.contents
}

/// A client rejects tags for a registry it does not have, so world generation's have to go.
fn networked_tags() -> Result<TagContents, RegistryError> {
    let mut tags: Value = VANILLA_TAGS.codec_write()?;
    if let Value::Object(registries) = &mut tags {
        registries.retain(|name, _| {
            let registry = Identifier::new(name.as_str());
            is_synchronized(&registry) || builtin::protocol_id_to_identifier(&registry, 0).is_some()
        });
    }
    Ok(TagContents::codec_read(&tags)?)
}

fn is_synchronized(registry: &Identifier) -> bool {
    !synchronized().keys(registry).is_empty()
}

fn encode(packet: impl Packet<ClientboundConfigPacket>) -> Result<Box<[u8]>, PacketEncodeError> {
    serialize_packet(context(), &packet.into_variant())
}
