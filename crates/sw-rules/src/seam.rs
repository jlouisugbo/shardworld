//! Effects that reach a view from outside: from players, and from views that own other chunks.

use std::collections::BTreeMap;

use sw_core::{BlockPos, EntityId};
use sw_world::{BlockState, DVec3, UpdateKind};

use crate::blocks::{prime_tnt, set_block_notify};
use crate::explosion::{ExplosionEffects, ExplosionInput, apply_effects, compute_explosion};
use crate::geom::cube;
use crate::view::{IntentCause, IslandView, OutboxEntry};

/// Applies a block change that another view asked for with [`OutboxEntry::BlockIntent`]. Returns
/// false and changes nothing if the block is no longer what that view saw.
pub fn apply_block_intent<V: IslandView>(
    v: &mut V,
    pos: BlockPos,
    expected: BlockState,
    new: BlockState,
    cause: IntentCause,
) -> bool {
    if v.block(pos) != Some(expected) || !set_block_notify(v, pos, new) {
        v.counters().intent_dropped += 1;
        return false;
    }
    if cause == IntentCause::Signal {
        // The wires behind it must not wait another tick.
        v.schedule(pos, 0, UpdateKind::Signal);
    }
    true
}

/// Applies this view's share of an [`OutboxEntry::Explosion`] that happened in another view.
/// `overlay` holds the blocks that the other view has removed since.
pub fn replay_explosion<V: IslandView>(
    v: &mut V,
    center: DVec3,
    power: f64,
    seed: u64,
    source: Option<EntityId>,
    overlay: &[(BlockPos, BlockState)],
) {
    let rules = v.ctx().rules.clone();
    let overlay: BTreeMap<BlockPos, BlockState> = overlay.iter().copied().collect();
    let input = ExplosionInput {
        center,
        power,
        seed,
        source,
    };
    let mut nearby = Vec::new();
    v.query_entities(&cube(center, 2.0 * power), &mut nearby);
    nearby.retain(|n| !n.ghost);
    let mut effects = ExplosionEffects::default();
    compute_explosion(
        &input,
        &|p| overlay.get(&p).copied().or_else(|| v.block(p)),
        &nearby,
        &|c| v.is_owned(c),
        &rules,
        &v.ctx().cfg.limits,
        &mut effects,
    );
    apply_effects(v, &rules, &effects);
}

/// Uses a lighter on a block: primes TNT, and otherwise sets fire to `beside`.
pub fn ignite<V: IslandView>(v: &mut V, pos: BlockPos, beside: BlockPos) {
    if v.block(pos) == Some(BlockState::TNT) {
        let fuse = v.ctx().rules.tnt_fuse;
        prime_tnt(v, pos, fuse);
        return;
    }
    let Some(expected) = v.block(beside).filter(|s| s.is_air()) else {
        return;
    };
    if v.is_owned(beside.chunk()) {
        set_block_notify(v, beside, BlockState::FIRE);
    } else {
        v.push_outbox(OutboxEntry::BlockIntent {
            pos: beside,
            expected,
            new: BlockState::FIRE,
            cause: IntentCause::PlayerEdit,
        });
    }
}
