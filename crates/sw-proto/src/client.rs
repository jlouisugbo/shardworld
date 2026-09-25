//! Client-facing protocol (filled by P7).

use serde::{Deserialize, Serialize};
use sw_core::EntityId;

/// Bot → gateway packets (skeleton).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClientPacket {}

/// Gateway → bot packets (skeleton).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ServerPacket {}

/// Shard → gateway batch for one player.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerPackets {
    pub player: EntityId,
    pub gateway: u8,
    pub packets: Vec<ServerPacket>,
}
