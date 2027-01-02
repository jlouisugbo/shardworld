//! A player in the world: one task that carries client packets to the world and updates back.

mod entities;
mod entry;

use std::io::Cursor;
use std::time::Duration;

use azalea_buf::{AzBuf, AzBufVar, BufReadError};
use azalea_core::delta::LpVec3;
use azalea_core::direction::Direction;
use azalea_core::position::{BlockPos as McBlockPos, ChunkPos as McChunkPos, Vec3};
use azalea_entity::LookDirection;
use azalea_protocol::common::movements::{PositionMoveRotation, RelativeMovements};
use azalea_protocol::packets::common::c_disconnect::ClientboundDisconnect;
use azalea_protocol::packets::common::c_keep_alive::ClientboundKeepAlive;
use azalea_protocol::packets::game::c_add_entity::ClientboundAddEntity;
use azalea_protocol::packets::game::c_block_changed_ack::ClientboundBlockChangedAck;
use azalea_protocol::packets::game::c_block_update::ClientboundBlockUpdate;
use azalea_protocol::packets::game::c_chunk_batch_finished::ClientboundChunkBatchFinished;
use azalea_protocol::packets::game::c_chunk_batch_start::ClientboundChunkBatchStart;
use azalea_protocol::packets::game::c_entity_position_sync::{
    ClientboundEntityPositionSync, PositionPath,
};
use azalea_protocol::packets::game::c_forget_level_chunk::ClientboundForgetLevelChunk;
use azalea_protocol::packets::game::c_game_event::{ClientboundGameEvent, EventType};
use azalea_protocol::packets::game::c_player_info_remove::ClientboundPlayerInfoRemove;
use azalea_protocol::packets::game::c_player_position::ClientboundPlayerPosition;
use azalea_protocol::packets::game::c_pong_response::ClientboundPongResponse;
use azalea_protocol::packets::game::c_remove_entities::ClientboundRemoveEntities;
use azalea_protocol::packets::game::c_rotate_head::ClientboundRotateHead;
use azalea_protocol::packets::game::c_set_action_bar_text::ClientboundSetActionBarText;
use azalea_protocol::packets::game::c_set_chunk_cache_center::ClientboundSetChunkCacheCenter;
use azalea_protocol::packets::game::c_set_chunk_cache_radius::ClientboundSetChunkCacheRadius;
use azalea_protocol::packets::game::s_interact::InteractionHand;
use azalea_protocol::packets::game::s_player_action::Action as McAction;
use azalea_protocol::packets::game::{ClientboundGamePacket, ServerboundGamePacket};
use azalea_registry::builtin::{EntityKind, ItemKind};
use sw_core::{BlockPos, ChunkPos, ShardId};
use sw_world::{BlockState, DVec3};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval, interval_at};
use tracing::{debug, info};

use self::entities::KnownEntities;
use super::chunk_cache::ChunkCache;
use super::chunk_stream::ChunkStream;
use super::connection::{Connection, ConnectionError, decode, message};
use super::login::LoggedIn;
use super::registries;
use crate::blocks::{Held, held, to_minecraft};
use crate::config::ServerConfig;
use crate::world::{Action, PlayerEvent, PlayerId, Pose, Profile, Weather, WorldHandle};
use crate::world::{WorldStopped, WorldUpdate};

/// How much longer than the write timeout a client may lag behind the world, so that a client that has
/// stopped reading is told so, and one that reads too slowly is removed a little later.
const SPARE_BACKLOG: Duration = Duration::from_secs(1);
/// The id of the packet that [`creative_slot`] reads.
const SET_CREATIVE_SLOT: u8 = 57;
const MIN_VIEW_DISTANCE: u8 = 2;
const MAX_STEP_CHUNKS: i32 = 1;
/// Minecraft ignores shorter draws too.
const MIN_BOW_POWER: f64 = 0.1;
const HOTBAR_SIZE: usize = 9;
/// Where the hotbar starts in the inventory's slot numbers.
const FIRST_HOTBAR_SLOT: u16 = 36;

struct Session<'a> {
    connection: &'a mut Connection,
    world: &'a WorldHandle,
    encoded: &'a ChunkCache,
    id: PlayerId,
    /// Where the client says it is. Only the world knows whether that is true.
    pose: Pose,
    /// How often the world has put the player back.
    corrections: u32,
    /// The shard that owns the player now.
    shard: Option<ShardId>,
    chunks: ChunkStream,
    max_view_distance: u8,
    /// Until the client accepts the last teleport, it still reports positions from before it.
    pending_teleport: Option<u32>,
    last_teleport: u32,
    unanswered_keep_alive: Option<u64>,
    last_keep_alive: u64,
    hotbar: [Option<Held>; HOTBAR_SIZE],
    selected: usize,
    /// When the player began to draw a bow.
    drawing_since: Option<Instant>,
    is_raining: bool,
    entities: KnownEntities,
    /// Requests that the world has not answered yet.
    unanswered_requests: usize,
    /// Waits for the world's answers. For the client, it would confirm all earlier requests too.
    waiting_ack: Option<u32>,
}

/// Runs until the player leaves. Always takes the player out of the world again.
pub async fn run(
    connection: &mut Connection,
    config: &ServerConfig,
    world: &WorldHandle,
    encoded: &ChunkCache,
    id: PlayerId,
    client: LoggedIn,
) -> Result<(), ConnectionError> {
    let name = client.profile.name.clone();
    info!(name, id = id.0, "joined");
    let result = play(connection, config, world, encoded, id, client).await;
    // If the world has stopped, there is nothing left to leave.
    let _ = world.send(id, PlayerEvent::Leave).await;
    let goodbye = match &result {
        Err(ConnectionError::Removed) => {
            "The server stopped, you joined from another client, or your connection was too slow"
                .to_owned()
        }
        Err(ConnectionError::Closed | ConnectionError::Io(_) | ConnectionError::WriteTimeout)
        | Ok(()) => return result,
        Err(error) => error.to_string(),
    };
    connection
        .close::<ClientboundGamePacket>(ClientboundDisconnect {
            reason: message(goodbye),
        })
        .await;
    result
}

async fn play(
    connection: &mut Connection,
    config: &ServerConfig,
    world: &WorldHandle,
    encoded: &ChunkCache,
    id: PlayerId,
    client: LoggedIn,
) -> Result<(), ConnectionError> {
    let (sender, mut updates) = mpsc::channel(world.ticks_in(config.write_timeout + SPARE_BACKLOG));
    let profile = client.profile.clone();
    let join = PlayerEvent::Join {
        profile: client.profile,
        updates: sender,
    };
    world.send(id, join).await?;
    let mut first = updates.recv().await.unwrap_or_default().into_iter();
    let Some(WorldUpdate::Joined {
        pose,
        bounds,
        view_distance: max_view_distance,
    }) = first.next()
    else {
        return Err(ConnectionError::Removed);
    };

    let view_distance = clamp_view(client.view_distance, max_view_distance);
    let mut session = Session {
        connection,
        world,
        encoded,
        id,
        pose,
        corrections: 0,
        shard: None,
        chunks: ChunkStream::new(pose.chunk(), view_distance),
        max_view_distance,
        pending_teleport: None,
        last_teleport: 0,
        unanswered_keep_alive: None,
        last_keep_alive: 0,
        hotbar: [None; HOTBAR_SIZE],
        selected: 0,
        drawing_since: None,
        is_raining: false,
        entities: KnownEntities::default(),
        unanswered_requests: 0,
        waiting_ack: None,
    };
    let capacity = config.max_connections;
    entry::send(&mut session, profile, bounds, view_distance, capacity)?;
    session.handle_updates(first).await?;
    session.connection.flush().await?;

    let period = config.keep_alive_interval;
    let mut keep_alive = interval_at(Instant::now() + period, period);
    keep_alive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut chunk_clock = interval(world.tick_length());
    chunk_clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            frame = session.connection.read_frame() => session.handle_frame(&frame?).await?,
            tick = updates.recv() => {
                session.handle_updates(tick.ok_or(ConnectionError::Removed)?).await?;
            }
            _ = chunk_clock.tick() => session.request_chunks().await?,
            _ = keep_alive.tick() => session.keep_alive()?,
        }
        session.connection.flush().await?;
    }
}

impl Session<'_> {
    async fn act(&self, action: Action) -> Result<(), WorldStopped> {
        self.world.send(self.id, PlayerEvent::Act(action)).await
    }

    async fn handle_frame(&mut self, frame: &[u8]) -> Result<(), ConnectionError> {
        if let Some(&SET_CREATIVE_SLOT) = frame.first() {
            match creative_slot(&frame[1..]) {
                Ok((slot, item)) => self.fill_slot(slot, item),
                Err(error) => debug!(%error, "ignored a creative slot"),
            }
            return Ok(());
        }
        match decode(frame) {
            Ok(packet) => self.handle_packet(packet).await,
            // Every frame stands alone, and most kinds do not matter to us. Better to miss one than
            // to disconnect a real client over a packet that azalea reads wrongly.
            Err(error) => {
                debug!(%error, "ignored a packet");
                Ok(())
            }
        }
    }

    async fn handle_packet(
        &mut self,
        packet: ServerboundGamePacket,
    ) -> Result<(), ConnectionError> {
        match packet {
            ServerboundGamePacket::MovePlayerPos(packet) => {
                self.moved(Some(packet.pos), None, packet.flags.on_ground)
                    .await
            }
            ServerboundGamePacket::MovePlayerPosRot(packet) => {
                let look = Some(packet.look_direction);
                self.moved(Some(packet.pos), look, packet.flags.on_ground)
                    .await
            }
            ServerboundGamePacket::MovePlayerRot(packet) => {
                let look = Some(packet.look_direction);
                self.moved(None, look, packet.flags.on_ground).await
            }
            ServerboundGamePacket::MovePlayerStatusOnly(packet) => {
                self.moved(None, None, packet.flags.on_ground).await
            }
            ServerboundGamePacket::AcceptTeleportation(packet) => {
                if self.pending_teleport == Some(packet.id) {
                    self.pending_teleport = None;
                }
                Ok(())
            }
            ServerboundGamePacket::ChunkBatchReceived(packet) => {
                self.chunks.acknowledged(packet.desired_chunks_per_tick);
                Ok(())
            }
            ServerboundGamePacket::ClientInformation(packet) => {
                self.resize_view(packet.information.view_distance).await
            }
            ServerboundGamePacket::KeepAlive(packet) => {
                if self.unanswered_keep_alive == Some(packet.id) {
                    self.unanswered_keep_alive = None;
                }
                Ok(())
            }
            ServerboundGamePacket::PingRequest(packet) => self
                .connection
                .queue(ClientboundPongResponse { time: packet.time }),
            ServerboundGamePacket::SetCarriedItem(packet) => {
                if usize::from(packet.slot) < HOTBAR_SIZE {
                    self.selected = packet.slot.into();
                    self.drawing_since = None;
                }
                Ok(())
            }
            ServerboundGamePacket::PlayerAction(packet) => {
                if packet.action == McAction::ReleaseUseItem {
                    return self.release_bow().await;
                }
                let breaks = packet.action == McAction::StartDestroyBlock;
                let change = breaks.then(|| Action::SetBlock {
                    pos: from_mc(packet.pos),
                    state: BlockState::AIR,
                    sequence: packet.seq,
                });
                self.change_block(change, packet.seq).await
            }
            ServerboundGamePacket::UseItemOn(packet) => {
                let hit = packet.block_hit;
                let clicked = from_mc(hit.block_pos);
                let beside = neighbor(clicked, hit.direction);
                let sequence = packet.seq;
                let change = match self.in_hand(packet.hand) {
                    Some(Held::Block(state)) => Some(Action::SetBlock {
                        pos: beside,
                        state,
                        sequence,
                    }),
                    Some(Held::Lighter) => Some(Action::Ignite {
                        pos: clicked,
                        beside,
                        sequence,
                    }),
                    Some(Held::Bow) | None => None,
                };
                self.change_block(change, sequence).await
            }
            ServerboundGamePacket::UseItem(packet) => {
                if self.in_hand(packet.hand) == Some(Held::Bow) {
                    self.drawing_since = Some(Instant::now());
                }
                self.change_block(None, packet.seq).await
            }
            // The loading screen has just closed, and covered the text if it was shown before.
            ServerboundGamePacket::PlayerLoaded(_) => self.show_shard(),
            // Chat, inventory, animations and so on. This world has no use for them yet.
            _ => Ok(()),
        }
    }

    fn fill_slot(&mut self, slot: u16, item: Option<Held>) {
        let slot = usize::from(slot.wrapping_sub(FIRST_HOTBAR_SLOT));
        if let Some(slot) = self.hotbar.get_mut(slot) {
            *slot = item;
        }
    }

    /// The server does not know what is in the other hand.
    fn in_hand(&self, hand: InteractionHand) -> Option<Held> {
        match hand {
            InteractionHand::MainHand => self.hotbar[self.selected],
            InteractionHand::OffHand => None,
        }
    }

    async fn release_bow(&mut self) -> Result<(), ConnectionError> {
        let Some(since) = self.drawing_since.take() else {
            return Ok(());
        };
        let power = bow_power(since.elapsed());
        if power >= MIN_BOW_POWER {
            self.act(Action::Shoot { power }).await?;
        }
        Ok(())
    }

    async fn moved(
        &mut self,
        pos: Option<Vec3>,
        look: Option<LookDirection>,
        on_ground: bool,
    ) -> Result<(), ConnectionError> {
        if self.pending_teleport.is_some() {
            return Ok(());
        }
        let pose = Pose {
            pos: pos.map_or(self.pose.pos, |pos| DVec3::new(pos.x, pos.y, pos.z)),
            yaw: look.map_or(self.pose.yaw, |look| look.y_rot()),
            pitch: look.map_or(self.pose.pitch, |look| look.x_rot()),
            on_ground,
        };
        if pose == self.pose {
            return Ok(());
        }
        self.pose = pose;
        let corrections = self.corrections;
        self.act(Action::Move { pose, corrections }).await?;
        // The world will undo a move this large, so do not unload the chunks the player is in.
        if pose.chunk().chebyshev(self.chunks.center()) > MAX_STEP_CHUNKS {
            return Ok(());
        }
        self.follow_player().await
    }

    /// Moves the client's view to the chunk the player is in.
    async fn follow_player(&mut self) -> Result<(), ConnectionError> {
        let center = self.pose.chunk();
        if center == self.chunks.center() {
            return Ok(());
        }
        self.connection.queue(ClientboundSetChunkCacheCenter {
            x: center.x,
            z: center.z,
        })?;
        let dropped = self.chunks.recenter(center);
        self.unload(dropped).await
    }

    async fn resize_view(&mut self, requested: u8) -> Result<(), ConnectionError> {
        let view_distance = clamp_view(requested, self.max_view_distance);
        self.connection.queue(ClientboundSetChunkCacheRadius {
            radius: view_distance.into(),
        })?;
        let dropped = self.chunks.resize(view_distance);
        self.unload(dropped).await
    }

    async fn unload(&mut self, chunks: Vec<ChunkPos>) -> Result<(), ConnectionError> {
        for chunk in chunks {
            self.act(Action::Unwatch(chunk)).await?;
            self.connection.queue(ClientboundForgetLevelChunk {
                pos: McChunkPos::new(chunk.x, chunk.z),
            })?;
        }
        Ok(())
    }

    async fn request_chunks(&mut self) -> Result<(), ConnectionError> {
        for chunk in self.chunks.next_requests() {
            self.act(Action::Watch(chunk)).await?;
        }
        Ok(())
    }

    /// The client shows its own changes at once, and undoes those the world did not confirm by the
    /// time its request is acknowledged.
    async fn change_block(
        &mut self,
        change: Option<Action>,
        sequence: u32,
    ) -> Result<(), ConnectionError> {
        match change {
            Some(action) => {
                self.unanswered_requests += 1;
                Ok(self.act(action).await?)
            }
            None if self.unanswered_requests > 0 => {
                self.waiting_ack = Some(sequence);
                Ok(())
            }
            None => self.acknowledge(sequence),
        }
    }

    fn acknowledge(&mut self, sequence: u32) -> Result<(), ConnectionError> {
        self.connection
            .queue(ClientboundBlockChangedAck { seq: sequence })
    }

    /// Takes what happened in one tick. Its chunks make up one batch.
    async fn handle_updates(
        &mut self,
        updates: impl IntoIterator<Item = WorldUpdate>,
    ) -> Result<(), ConnectionError> {
        let mut batch_size = 0;
        for update in updates {
            let WorldUpdate::Chunk(chunk) = update else {
                self.handle_update(update).await?;
                continue;
            };
            if self.chunks.arrived(chunk.pos) {
                if batch_size == 0 {
                    self.connection.queue(ClientboundChunkBatchStart)?;
                }
                self.connection
                    .queue_encoded(&self.encoded.packet(&chunk)?)?;
                batch_size += 1;
            }
        }
        if batch_size > 0 {
            self.connection
                .queue(ClientboundChunkBatchFinished { batch_size })?;
            self.chunks.sent_batch();
        }
        Ok(())
    }

    async fn handle_update(&mut self, update: WorldUpdate) -> Result<(), ConnectionError> {
        match update {
            // The first is sent only once and taken on joining, and `handle_updates` takes the second.
            WorldUpdate::Joined { .. } | WorldUpdate::Chunk(_) => Ok(()),
            WorldUpdate::Shard(shard) => {
                self.shard = Some(shard);
                self.show_shard()
            }
            WorldUpdate::Corrected(pose) => {
                self.corrections += 1;
                self.teleport(pose)?;
                self.follow_player().await
            }
            WorldUpdate::ChunkRefused(chunk) => {
                self.chunks.refused(chunk);
                Ok(())
            }
            WorldUpdate::BlockChanged { pos, state } => {
                if !self.chunks.is_loaded(pos.chunk()) {
                    return Ok(());
                }
                self.connection.queue(ClientboundBlockUpdate {
                    pos: McBlockPos::new(pos.x, pos.y, pos.z),
                    block_state: to_minecraft(state),
                })
            }
            WorldUpdate::BlockRequestDone { sequence } => {
                self.unanswered_requests = self.unanswered_requests.saturating_sub(1);
                self.acknowledge(sequence)?;
                if self.unanswered_requests > 0 {
                    return Ok(());
                }
                match self.waiting_ack.take() {
                    Some(sequence) => self.acknowledge(sequence),
                    None => Ok(()),
                }
            }
            WorldUpdate::Weather(weather) => self.show_weather(weather),
            WorldUpdate::EntityAppeared(entity) => self.entities.appeared(&entity, self.connection),
            WorldUpdate::EntityMoved {
                id,
                pos,
                vel,
                on_ground,
            } => self
                .entities
                .moved(id, pos, vel, on_ground, self.connection),
            WorldUpdate::EntityVanished(id) => self.entities.vanished(id, self.connection),
            WorldUpdate::PlayerAppeared { id, profile, pose } => {
                self.show(id, Profile::clone(&profile), &pose)
            }
            WorldUpdate::PlayerMoved { id, pose } => {
                self.connection.queue(ClientboundEntityPositionSync {
                    id: id.0.into(),
                    position: PositionPath::Linear(to_mc(pose.pos)),
                    look_direction: LookDirection::new(pose.yaw, pose.pitch),
                    y_head_rot: pose.yaw,
                    on_ground: pose.on_ground,
                })?;
                self.turn_head(id, pose.yaw)
            }
            WorldUpdate::PlayerVanished { id, uuid } => {
                self.connection.queue(ClientboundRemoveEntities {
                    entity_ids: vec![id.0.into()],
                })?;
                self.connection.queue(ClientboundPlayerInfoRemove {
                    profile_ids: vec![uuid],
                })
            }
        }
    }

    fn show_weather(&mut self, weather: Weather) -> Result<(), ConnectionError> {
        let mut tell = |event, param| self.connection.queue(ClientboundGameEvent { event, param });
        let is_raining = weather.rain > 0.0;
        if is_raining != self.is_raining {
            let event = if is_raining {
                EventType::StartRaining
            } else {
                EventType::StopRaining
            };
            tell(event, 0.0)?;
            self.is_raining = is_raining;
        }
        // Starting and stopping also set the level, so it has to come after them.
        tell(EventType::RainLevelChange, weather.rain)?;
        tell(EventType::ThunderLevelChange, weather.thunder)
    }

    /// The text stays on the client's screen for three seconds.
    fn show_shard(&mut self) -> Result<(), ConnectionError> {
        let Some(shard) = self.shard else {
            return Ok(());
        };
        self.connection.queue(ClientboundSetActionBarText {
            text: message(format!("Shard {}", shard.0)),
        })
    }

    fn teleport(&mut self, pose: Pose) -> Result<(), ConnectionError> {
        self.pose = pose;
        self.last_teleport += 1;
        self.pending_teleport = Some(self.last_teleport);
        self.connection.queue(ClientboundPlayerPosition {
            id: self.last_teleport,
            change: PositionMoveRotation {
                pos: to_mc(pose.pos),
                delta: Vec3::ZERO,
                look_direction: LookDirection::new(pose.yaw, pose.pitch),
            },
            relative: RelativeMovements::all_absolute(),
        })
    }

    fn show(&mut self, id: PlayerId, profile: Profile, pose: &Pose) -> Result<(), ConnectionError> {
        let uuid = profile.uuid;
        self.connection.queue(entry::list_player(profile))?;
        self.connection.queue(ClientboundAddEntity {
            id: id.0.into(),
            uuid,
            entity_type: EntityKind::Player,
            position: to_mc(pose.pos),
            movement: LpVec3::Zero,
            x_rot: angle(pose.pitch),
            y_rot: angle(pose.yaw),
            y_head_rot: angle(pose.yaw),
            data: 0,
        })
    }

    fn turn_head(&mut self, id: PlayerId, yaw: f32) -> Result<(), ConnectionError> {
        self.connection.queue(ClientboundRotateHead {
            entity_id: id.0.into(),
            y_head_rot: angle(yaw),
        })
    }

    fn keep_alive(&mut self) -> Result<(), ConnectionError> {
        if self.unanswered_keep_alive.is_some() {
            return Err(ConnectionError::KeepAliveTimeout);
        }
        self.last_keep_alive += 1;
        self.unanswered_keep_alive = Some(self.last_keep_alive);
        self.connection
            .queue::<ClientboundGamePacket>(ClientboundKeepAlive {
                id: self.last_keep_alive,
            })
    }
}

/// How far a bow is drawn after `time`, from 0 to 1. The same curve as in Minecraft.
fn bow_power(time: Duration) -> f64 {
    let seconds = time.as_secs_f64();
    ((seconds * seconds + 2.0 * seconds) / 3.0).min(1.0)
}

/// Reads the slot and what its new item can do, and leaves the rest of the item.
///
/// Azalea 0.18.0 expects a length before the item's components that the game does not send.
fn creative_slot(body: &[u8]) -> Result<(u16, Option<Held>), BufReadError> {
    let (ctx, mut body) = (registries::context(), Cursor::new(body));
    let slot = u16::azalea_read(ctx, &mut body)?;
    let count = i32::azalea_read_var(ctx, &mut body)?;
    if count <= 0 {
        return Ok((slot, None));
    }
    Ok((slot, held(ItemKind::azalea_read(ctx, &mut body)?)))
}

fn clamp_view(requested: u8, max: u8) -> u8 {
    requested.max(MIN_VIEW_DISTANCE).min(max)
}

fn to_mc(pos: DVec3) -> Vec3 {
    Vec3::new(pos.x, pos.y, pos.z)
}

fn from_mc(pos: McBlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y, pos.z)
}

fn neighbor(pos: BlockPos, face: Direction) -> BlockPos {
    let BlockPos { x, y, z } = pos;
    match face {
        Direction::Down => BlockPos::new(x, y.saturating_sub(1), z),
        Direction::Up => BlockPos::new(x, y.saturating_add(1), z),
        Direction::North => BlockPos::new(x, y, z.saturating_sub(1)),
        Direction::South => BlockPos::new(x, y, z.saturating_add(1)),
        Direction::West => BlockPos::new(x.saturating_sub(1), y, z),
        Direction::East => BlockPos::new(x.saturating_add(1), y, z),
    }
}

/// Entity packets give angles in 256ths of a turn.
fn angle(degrees: f32) -> i8 {
    (degrees.rem_euclid(360.0) * 256.0 / 360.0) as u8 as i8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_creative_slots_written_by_the_game() {
        // Encoded by the official 26.4.1 classes, the last with a custom name.
        for (bytes, block) in [
            (
                &[0x00, 0x24, 0x01, 0x01, 0x00, 0x00][..],
                Some(BlockState::STONE),
            ),
            (
                &[0x00, 0x24, 0x40, 0xaf, 0x01, 0x00, 0x00],
                Some(BlockState::OAK_LOG),
            ),
            (&[0x00, 0x24, 0x00], None),
            (
                &[
                    0x00, 0x24, 0x01, 0x01, 0x01, 0x00, 0x06, 0x05, 0x08, 0x00, 0x02, 0x68, 0x69,
                ],
                Some(BlockState::STONE),
            ),
        ] {
            let item = block.map(Held::Block);
            assert_eq!(creative_slot(bytes).unwrap(), (36, item));
        }
        assert!(creative_slot(&[0x00, 0x24, 0x01]).is_err());
    }

    #[test]
    fn a_bow_is_fully_drawn_after_a_second() {
        for (millis, expected) in [(0, 0.0), (500, 1.25 / 3.0), (1000, 1.0), (9000, 1.0)] {
            let power = bow_power(Duration::from_millis(millis));
            assert!((power - expected).abs() < 1e-9, "{millis} ms: {power}");
        }
    }

    #[test]
    fn angles_wrap_around() {
        for (degrees, expected) in [
            (0.0, 0),
            (90.0, 64),
            (-90.0, -64),
            (450.0, 64),
            (180.0, -128),
        ] {
            assert_eq!(angle(degrees), expected, "{degrees}");
        }
    }
}
