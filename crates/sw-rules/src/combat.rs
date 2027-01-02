use rand_core::RngCore;
use sw_core::{BlockPos, EntityId, StreamKind, rng};
use sw_world::{
    Aabb, BlockState, DVec3, Entity, EntityKind, EntityKindTable, ItemKind, ItemStack, PlayerAction,
};

use crate::blocks::{prime_tnt, set_block_notify};
use crate::config::RulesConfig;
use crate::geom::{block_center, center, range_draw, unit_draw};
use crate::links;
use crate::projectile::launch;
use crate::view::{DamageKind, IntentCause, IslandView, OutboxEntry};

/// Eye height as a share of the entity height (P2 spec constant).
const EYE_HEIGHT_FACTOR: f64 = 0.85;
/// Dropped items pop up at this speed and sideways by up to half of it.
const DROP_SPEED: f64 = 0.2;

/// Ids of queued entities are assigned by the view after the tick.
pub(crate) const UNASSIGNED: EntityId = EntityId(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PendingAttack {
    pub(crate) attacker: EntityId,
    pub(crate) target: EntityId,
}

/// Applies damage and knockback to an owned entity. Returns false if the hit was ignored:
/// no damage, or still invulnerable from the previous hit (fall and pearl damage always count).
pub fn apply_damage(
    e: &mut Entity,
    amount: f64,
    kind: DamageKind,
    knockback: DVec3,
    rules: &RulesConfig,
) -> bool {
    let ignores_cooldown = match kind {
        DamageKind::Fall | DamageKind::Pearl => true,
        DamageKind::Melee | DamageKind::Projectile | DamageKind::Explosion => false,
    };
    if amount <= 0.0 || (e.cooldowns.hurt > 0 && !ignores_cooldown) {
        return false;
    }
    let absorbed = e.absorption.min(amount);
    e.absorption -= absorbed;
    e.health -= amount - absorbed;
    e.vel = e.vel + knockback;
    e.cooldowns.hurt = rules.hurt_invulnerable_ticks;
    true
}

/// Damages `target` directly if owned, or through its owner if it is a ghost.
pub(crate) fn hit<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    target: EntityId,
    amount: f64,
    kind: DamageKind,
    knockback: DVec3,
    source: Option<EntityId>,
) {
    if let Some(e) = v.entity_mut(target) {
        let is_hurt = apply_damage(e, amount, kind, knockback, rules);
        if is_hurt && e.kind.is_mob() && !e.kind.is_hostile() {
            // Passive mobs flee from whoever hurt them.
            e.ai.target = source;
        }
    } else if v.ghost(target).is_some() {
        v.push_outbox(OutboxEntry::Damage {
            target,
            amount,
            kind,
            knockback,
            source,
        });
    }
}

pub(crate) fn resolve_melee<V: IslandView>(v: &mut V, rules: &RulesConfig) {
    let mut attacks = std::mem::take(&mut v.scratch().pending_attacks);
    attacks.sort_unstable();
    for attack in attacks.drain(..) {
        let Some(attacker) = v.entity(attack.attacker) else {
            continue;
        };
        let amount = rules.melee_damage(attacker.kind);
        let from = center(attacker.aabb(&v.ctx().kinds));
        let Some(to) = target_box(v, attack.target).map(center) else {
            continue;
        };
        let away = DVec3::new(to.x - from.x, 0.0, to.z - from.z).normalized();
        let knockback =
            away * rules.knockback_horizontal + DVec3::new(0.0, rules.knockback_vertical, 0.0);
        hit(
            v,
            rules,
            attack.target,
            amount,
            DamageKind::Melee,
            knockback,
            Some(attack.attacker),
        );
    }
    v.scratch().pending_attacks = attacks;
}

/// AABB of an owned entity or ghost.
pub(crate) fn target_box<V: IslandView>(v: &V, id: EntityId) -> Option<Aabb> {
    let kinds = &v.ctx().kinds;
    if let Some(e) = v.entity(id) {
        return Some(e.aabb(kinds));
    }
    let g = v.ghost(id)?;
    let info = kinds.info(g.kind);
    Some(Aabb::from_center_bottom(g.pos, info.width, info.height))
}

pub(crate) fn eye_pos(e: &Entity, kinds: &EntityKindTable) -> DVec3 {
    e.pos + DVec3::new(0.0, kinds.info(e.kind).height * EYE_HEIGHT_FACTOR, 0.0)
}

/// Unit view direction. Angles are in radians: yaw 0 looks along +z and turns toward −x,
/// positive pitch looks down. `None` for non-finite client input.
fn aim_dir(yaw: f64, pitch: f64) -> Option<DVec3> {
    (yaw.is_finite() && pitch.is_finite()).then(|| {
        let flat = pitch.cos();
        DVec3::new(-yaw.sin() * flat, -pitch.sin(), yaw.cos() * flat).normalized()
    })
}

pub(crate) fn process_player_actions<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    player: &mut Entity,
) {
    let mut i = 0;
    while let Some(action) = v.player_actions(player.id).get(i).cloned() {
        apply_action(v, rules, player, &action);
        i += 1;
    }
}

fn apply_action<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    player: &mut Entity,
    action: &PlayerAction,
) {
    let eye = eye_pos(player, &v.ctx().kinds);
    let reach = v.ctx().cfg.limits.interaction_radius;
    let in_reach = |p: DVec3| (p - eye).length() <= reach;
    match *action {
        PlayerAction::Attack(target) => {
            let in_range = target_box(v, target)
                .is_some_and(|b| (center(b) - eye).length() <= rules.melee_range);
            if player.cooldowns.melee == 0 && in_range {
                v.scratch().pending_attacks.push(PendingAttack {
                    attacker: player.id,
                    target,
                });
                player.cooldowns.melee = v.ctx().cfg.content.melee_cooldown_ticks;
            }
        }
        PlayerAction::Shoot { yaw, pitch } => {
            if player.cooldowns.bow == 0
                && let Some(dir) = aim_dir(yaw, pitch)
            {
                launch(v, player, EntityKind::Arrow, dir * rules.arrow_speed);
                player.cooldowns.bow = rules.bow_cooldown;
            }
        }
        PlayerAction::ThrowPearl { yaw, pitch } => {
            if player.cooldowns.pearl == 0
                && let Some(dir) = aim_dir(yaw, pitch)
            {
                launch(v, player, EntityKind::Pearl, dir * rules.pearl_speed);
                player.cooldowns.pearl = rules.pearl_cooldown;
            }
        }
        PlayerAction::Place { pos, state } => {
            if in_reach(block_center(pos)) && state.0 < BlockState::COUNT {
                edit_block(v, pos, state);
            }
        }
        PlayerAction::Break { pos } => {
            if in_reach(block_center(pos)) {
                break_block(v, rules, pos);
            }
        }
        PlayerAction::Mount(vehicle) => {
            if v.entity(vehicle)
                .is_some_and(|e| in_reach(center(e.aabb(&v.ctx().kinds))))
            {
                links::mount(v, player, vehicle);
            }
        }
        PlayerAction::Dismount => links::dismount(v, player),
        PlayerAction::Leash(mob) => {
            if v.entity(mob)
                .is_some_and(|e| e.kind.is_mob() && in_reach(center(e.aabb(&v.ctx().kinds))))
            {
                links::leash(v, player, mob);
            }
        }
        PlayerAction::Ignite { pos } => {
            if in_reach(block_center(pos))
                && v.is_owned(pos.chunk())
                && v.block(pos) == Some(BlockState::TNT)
            {
                prime_tnt(v, pos, rules.tnt_fuse);
            }
        }
    }
}

/// Changes an owned block, or asks its owner to. Unreadable blocks are left alone.
fn edit_block<V: IslandView>(v: &mut V, pos: BlockPos, new: BlockState) {
    if v.is_owned(pos.chunk()) {
        set_block_notify(v, pos, new);
    } else if let Some(expected) = v.block(pos) {
        v.push_outbox(OutboxEntry::BlockIntent {
            pos,
            expected,
            new,
            cause: IntentCause::PlayerEdit,
        });
    }
}

fn break_block<V: IslandView>(v: &mut V, rules: &RulesConfig, pos: BlockPos) {
    let Some(old) = v.block(pos).filter(|s| !s.is_air()) else {
        return;
    };
    edit_block(v, pos, BlockState::AIR);
    if v.is_owned(pos.chunk()) {
        let stack = ItemStack::new(ItemKind::from_block(old), 1);
        drop_item(v, rules, block_center(pos), stack, DVec3::ZERO);
    }
}

pub(crate) fn drop_item<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    pos: DVec3,
    stack: ItemStack,
    vel: DVec3,
) {
    let mut item = Entity::new(UNASSIGNED, EntityKind::Item, pos, &v.ctx().kinds);
    item.item = Some(stack);
    item.vel = vel;
    item.cooldowns.pickup_delay = rules.item_pickup_delay;
    v.spawn(item);
}

fn drop_scattered<V: IslandView>(
    v: &mut V,
    rules: &RulesConfig,
    pos: DVec3,
    stack: ItemStack,
    r: &mut impl RngCore,
) {
    let vel = DVec3::new(
        (unit_draw(r) - 0.5) * DROP_SPEED,
        DROP_SPEED,
        (unit_draw(r) - 0.5) * DROP_SPEED,
    );
    drop_item(v, rules, pos, stack, vel);
}

/// Handles an owned entity whose health ran out. Players respawn, creatures and items are
/// removed, and kinds without a life of their own (projectiles, primed TNT, falling blocks)
/// carry on.
pub(crate) fn handle_death<V: IslandView>(v: &mut V, rules: &RulesConfig, id: EntityId) {
    let Some(kind) = v.entity(id).map(|e| e.kind) else {
        return;
    };
    let drops: &[(ItemKind, i32, i32)] = match kind {
        EntityKind::Player => {
            respawn_player(v, rules, id);
            return;
        }
        EntityKind::Cow => &[(ItemKind::BEEF, 1, 3)],
        EntityKind::Sheep => &[(ItemKind::MUTTON, 1, 2), (ItemKind::WOOL, 1, 1)],
        EntityKind::Zombie => &[(ItemKind::ROTTEN_FLESH, 0, 2)],
        EntityKind::Skeleton => &[(ItemKind::BONE, 0, 2), (ItemKind::ARROW, 0, 2)],
        EntityKind::Item | EntityKind::Minecart => &[],
        EntityKind::Arrow
        | EntityKind::Pearl
        | EntityKind::PrimedTnt
        | EntityKind::FallingBlock => return,
    };
    let Some(e) = links::remove(v, id) else {
        return;
    };
    let mut r = rng(v.world_seed(), v.tick(), StreamKind::Entity, id.0);
    for &(item, min, max) in drops {
        let count = range_draw(&mut r, min, max) as u8;
        if count > 0 {
            drop_scattered(v, rules, e.pos, ItemStack::new(item, count), &mut r);
        }
    }
}

fn respawn_player<V: IslandView>(v: &mut V, rules: &RulesConfig, id: EntityId) {
    let Some(mut player) = v.take_entity(id) else {
        return;
    };
    let mut r = rng(v.world_seed(), v.tick(), StreamKind::Entity, id.0);
    for slot in &mut player.inventory {
        if let Some(stack) = slot.take() {
            drop_scattered(v, rules, player.pos, stack, &mut r);
        }
    }
    links::unlink(v, &mut player);
    let (x, z) = (rules.respawn_x, rules.respawn_z);
    let y = v
        .height_at(x.floor() as i32, z.floor() as i32)
        .map_or(rules.respawn_fallback_y, f64::from);
    player.pos = DVec3::new(x, y, z);
    player.vel = DVec3::ZERO;
    player.fall_distance = 0.0;
    player.health = v.ctx().kinds.info(EntityKind::Player).max_health;
    player.flags.dead = false;
    v.put_entity(player);
}

#[cfg(test)]
mod tests {
    use sw_core::ChunkPos;

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, config_with, entity, flat, get, id, of_kind, rules, stand};
    use crate::view::Ghost;

    #[test]
    fn scripted_duel() {
        let mut w = flat();
        let r = rules(&w);
        let p1 = stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        let p2 = stand(&mut w, 2, EntityKind::Player, 12.0, 10.0);
        let mut health = 20.0;
        // Knockback lifts both players. An idle player has no horizontal speed on the ground,
        // so only the vertical part moves them.
        let (mut y, mut vy) = (GROUND, 0.0);
        for t in 1..=100_u64 {
            w.set_actions(p1, vec![PlayerAction::Attack(p2)]);
            w.set_actions(p2, vec![PlayerAction::Attack(p1)]);
            w.run_ticks(1);

            vy -= r.gravity_mob;
            y += vy;
            if y <= GROUND {
                (y, vy) = (GROUND, 0.0);
            }
            vy *= r.drag_vertical;
            let hit = t % 10 == 1;
            if hit && health > 0.0 {
                health -= r.player_melee_damage;
                vy += r.knockback_vertical;
            }
            if health <= 0.0 {
                assert_eq!(t, 41, "five hits of 4 kill a player with 20 health");
                assert_eq!(get(&w, p1).health, 20.0, "respawned");
                return;
            }
            for (p, x, away) in [(p1, 10.0, -1.0), (p2, 12.0, 1.0)] {
                let e = get(&w, p);
                assert_eq!(e.health, health, "tick {t}");
                assert_eq!((e.pos.x, e.pos.z), (x, 10.0), "tick {t}");
                assert!((e.pos.y - y).abs() < 1e-9, "tick {t}");
                assert!((e.vel.y - vy).abs() < 1e-9, "tick {t}");
                if hit {
                    assert!((e.vel.x - away * r.knockback_horizontal).abs() < 1e-12);
                }
            }
            match t {
                1 => assert_eq!(health, 16.0),
                11 => assert_eq!(health, 12.0),
                21 => assert_eq!(health, 8.0),
                _ => {}
            }
        }
        panic!("the duel never ended");
    }

    #[test]
    fn zombie_kills_cow_drops_items() {
        let mut w = flat();
        // Both stand in a one-block pit, so the cow cannot flee.
        for y in 65..68 {
            for (x, z) in [(9, 10), (11, 10), (10, 9), (10, 11)] {
                w.place_block(BlockPos::new(x, y, z), BlockState::STONE);
            }
        }
        let cow = stand(&mut w, 1, EntityKind::Cow, 10.5, 10.5);
        let zombie = stand(&mut w, 2, EntityKind::Zombie, 10.5, 10.5);
        // A player in activation range but out of sight keeps the zombie from despawning.
        stand(&mut w, 3, EntityKind::Player, 40.0, 10.5);
        for _ in 0..200 {
            // Hostile mobs only hunt players by themselves.
            if let Some(z) = w.entity_mut(zombie) {
                z.ai.target = Some(cow);
            }
            w.run_ticks(1);
            if w.entity(cow).is_none() {
                break;
            }
        }
        assert!(w.entity(cow).is_none());
        let items = of_kind(&w, EntityKind::Item);
        assert_eq!(items.len(), 1);
        let beef = items[0].item.unwrap();
        assert_eq!(beef.kind, ItemKind::BEEF);
        assert!((1..=3).contains(&beef.count));
        assert_eq!(
            beef.count, 2,
            "the drop count is fixed by the seed, tick and id"
        );
        assert_eq!(w.counters().removed, 1);
    }

    #[test]
    fn hurt_cooldown_and_absorption() {
        let w = flat();
        let r = rules(&w);
        let mut e = entity(&w, 1, EntityKind::Player, DVec3::ZERO);
        e.absorption = 3.0;
        let push = DVec3::new(0.1, 0.2, 0.0);
        assert!(apply_damage(&mut e, 4.0, DamageKind::Melee, push, &r));
        assert_eq!((e.health, e.absorption, e.vel), (19.0, 0.0, push));
        assert_eq!(e.cooldowns.hurt, r.hurt_invulnerable_ticks);
        assert!(!apply_damage(&mut e, 4.0, DamageKind::Projectile, push, &r));
        assert!(!apply_damage(&mut e, 4.0, DamageKind::Explosion, push, &r));
        assert_eq!((e.health, e.vel), (19.0, push));
        assert!(apply_damage(
            &mut e,
            5.0,
            DamageKind::Pearl,
            DVec3::ZERO,
            &r
        ));
        assert!(apply_damage(&mut e, 1.0, DamageKind::Fall, DVec3::ZERO, &r));
        assert_eq!(e.health, 13.0);
    }

    #[test]
    fn dead_player_drops_inventory_and_respawns_under_the_same_id() {
        let mut w = SimpleWorld::flat(config_with(|c| c.content.hostile_mob_cap = 0), 20, 64);
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        let cart = stand(&mut w, 2, EntityKind::Minecart, 10.0, 11.0);
        w.set_actions(p, vec![PlayerAction::Mount(cart)]);
        w.run_ticks(1);
        let e = w.entity_mut(p).unwrap();
        e.inventory[3] = Some(ItemStack::new(ItemKind::BONE, 7));
        e.inventory[5] = Some(ItemStack::new(ItemKind::WOOL, 1));
        e.health = 0.0;
        w.run_ticks(1);
        let e = get(&w, p);
        assert_eq!(e.pos, DVec3::new(r.respawn_x, GROUND, r.respawn_z));
        assert_eq!(e.health, 20.0);
        assert!(e.inventory.iter().all(Option::is_none));
        assert_eq!(e.inventory.len(), 36);
        assert_eq!(e.vehicle, None);
        assert_eq!(w.entity_chunk(p), Some(ChunkPos::new(16, 16)));
        assert!(get(&w, cart).passengers.is_empty());
        let items = of_kind(&w, EntityKind::Item);
        assert_eq!(items.len(), 2);
        assert_ne!(items[0].vel, items[1].vel);
        assert_eq!(w.counters().removed, 0);
    }

    #[test]
    fn melee_and_mounting_respect_ghosts_and_range() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        let far = stand(&mut w, 2, EntityKind::Cow, 14.0, 10.0);
        let ghost = EntityId::new(sw_core::ShardId(1), 9).unwrap();
        w.add_ghost(Ghost {
            id: ghost,
            kind: EntityKind::Player,
            pos: DVec3::new(10.0, GROUND, 12.0),
            vel: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            health: 20.0,
            equipment: sw_world::Equipment::default(),
            tick: sw_core::Tick::ZERO,
            owner: sw_core::ShardId(1),
        });
        w.set_actions(
            p,
            vec![
                PlayerAction::Mount(ghost),
                PlayerAction::Attack(far),
                PlayerAction::Attack(ghost),
                PlayerAction::Attack(ghost),
            ],
        );
        w.run_ticks(1);
        assert_eq!(get(&w, far).health, 10.0);
        assert_eq!(get(&w, p).vehicle, None);
        assert_eq!(
            w.outbox(),
            [OutboxEntry::Damage {
                target: ghost,
                amount: r.player_melee_damage,
                kind: DamageKind::Melee,
                knockback: DVec3::new(0.0, r.knockback_vertical, r.knockback_horizontal),
                source: Some(p),
            }]
        );
    }

    #[test]
    fn place_break_ignite_and_leash() {
        let mut w = flat();
        let r = rules(&w);
        let p = stand(&mut w, 1, EntityKind::Player, 10.5, 10.5);
        let cow = stand(&mut w, 2, EntityKind::Cow, 10.5, 12.5);
        let near = BlockPos::new(12, 65, 10);
        let tnt = BlockPos::new(8, 65, 10);
        let far = BlockPos::new(18, 65, 10);
        w.place_block(tnt, BlockState::TNT);
        w.set_actions(
            p,
            vec![
                PlayerAction::Place {
                    pos: near,
                    state: BlockState::GLASS,
                },
                PlayerAction::Place {
                    pos: far,
                    state: BlockState::GLASS,
                },
                PlayerAction::Place {
                    pos: BlockPos::new(12, 66, 10),
                    state: BlockState(u16::MAX),
                },
                PlayerAction::Ignite { pos: tnt },
                PlayerAction::Leash(cow),
            ],
        );
        w.run_ticks(1);
        assert_eq!(w.block(near), Some(BlockState::GLASS));
        assert_eq!(w.block(far), Some(BlockState::AIR));
        assert_eq!(w.block(tnt), Some(BlockState::AIR));
        assert_eq!(of_kind(&w, EntityKind::PrimedTnt)[0].fuse, r.tnt_fuse);
        assert_eq!(get(&w, cow).leash_holder, Some(p));
        assert_eq!(get(&w, p).leashed, [cow]);

        w.set_actions(p, vec![PlayerAction::Break { pos: near }]);
        w.run_ticks(1);
        assert_eq!(w.block(near), Some(BlockState::AIR));
        let drop = of_kind(&w, EntityKind::Item)[0];
        assert_eq!(
            drop.item,
            Some(ItemStack::new(ItemKind::from_block(BlockState::GLASS), 1))
        );
    }

    #[test]
    fn an_entity_cannot_ride_its_own_passenger() {
        let mut w = flat();
        let a = stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        let b = stand(&mut w, 2, EntityKind::Player, 11.0, 10.0);
        w.set_actions(a, vec![PlayerAction::Mount(b)]);
        w.set_actions(b, vec![PlayerAction::Mount(a)]);
        w.run_ticks(1);
        assert_eq!(get(&w, a).vehicle, Some(b));
        assert_eq!(get(&w, b).vehicle, None);
        assert_eq!(id(1), a);
    }
}
