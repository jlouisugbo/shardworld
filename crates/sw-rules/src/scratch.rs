use sw_core::EntityId;
use sw_world::{Aabb, ScheduledUpdate};

use crate::ai::PathScratch;
use crate::blocks::SignalScratch;
use crate::combat::PendingAttack;
use crate::explosion::ExplosionEffects;
use crate::projectile::ProjectileHit;
use crate::spawn::QueuedMob;
use crate::view::NearbyEntity;

/// Buffers reused across ticks so the island tick does not allocate after warm-up.
///
/// A pass moves a buffer out with `std::mem::take`, uses it, and puts it back. The buffers
/// carry no state from one tick to the next, so any `Scratch` can serve any island.
#[derive(Default)]
pub struct Scratch {
    /// Entities ticked by the entity pass, reused by the cleanup pass.
    pub(crate) turn_ids: Vec<EntityId>,
    pub(crate) ids: Vec<EntityId>,
    pub(crate) nearby: Vec<NearbyEntity>,
    pub(crate) due_updates: Vec<ScheduledUpdate>,
    pub(crate) solids: Vec<Aabb>,
    pub(crate) pending_attacks: Vec<PendingAttack>,
    pub(crate) projectile_hits: Vec<ProjectileHit>,
    pub(crate) pending_explosions: Vec<EntityId>,
    pub(crate) queued_mobs: Vec<QueuedMob>,
    pub(crate) explosion: ExplosionEffects,
    pub(crate) path: PathScratch,
    pub(crate) signal: SignalScratch,
}

impl Scratch {
    /// Drops work queued by a tick that did not run to completion.
    pub(crate) fn begin_tick(&mut self) {
        self.pending_attacks.clear();
        self.projectile_hits.clear();
        self.pending_explosions.clear();
        self.queued_mobs.clear();
    }
}
