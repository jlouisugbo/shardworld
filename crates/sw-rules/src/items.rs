use sw_core::EntityId;
use sw_world::{Aabb, DVec3, EntityKind, ItemStack};

use crate::config::RulesConfig;
use crate::geom::cube;
use crate::links;
use crate::view::{IslandView, OutboxEntry};

/// Pickup area of a player, or symmetrically the area around an item that a player must touch.
fn pickup_area(b: Aabb, rules: &RulesConfig) -> Aabb {
    let reach = DVec3::new(
        rules.pickup_radius_h,
        rules.pickup_radius_v,
        rules.pickup_radius_h,
    );
    Aabb::new(b.min - reach, b.max + reach)
}

fn can_be_picked_up<V: IslandView>(v: &V, item: EntityId) -> Option<ItemStack> {
    v.entity(item)
        .filter(|e| e.kind == EntityKind::Item && e.cooldowns.pickup_delay == 0)?
        .item
}

pub(crate) fn pickup<V: IslandView>(v: &mut V, rules: &RulesConfig) {
    let mut ids = std::mem::take(&mut v.scratch().ids);
    let mut nearby = std::mem::take(&mut v.scratch().nearby);
    v.tickable_entities(&mut ids);
    for &player in &ids {
        let Some(e) = v.entity(player).filter(|e| e.kind == EntityKind::Player) else {
            continue;
        };
        let area = pickup_area(e.aabb(&v.ctx().kinds), rules);
        v.query_entities(&area, &mut nearby);
        for n in &nearby {
            if let Some(stack) = can_be_picked_up(v, n.id) {
                give(v, player, n.id, stack);
            }
        }
    }
    for &item in &ids {
        if can_be_picked_up(v, item).is_none() {
            continue;
        }
        let Some(e) = v.entity(item) else {
            continue;
        };
        let area = pickup_area(e.aabb(&v.ctx().kinds), rules);
        v.query_entities(&area, &mut nearby);
        let taker = nearby
            .iter()
            .find(|n| n.ghost && n.kind == EntityKind::Player);
        if let Some(player) = taker.map(|n| n.id) {
            v.push_outbox(OutboxEntry::PickupByGhost { item, player });
        }
    }
    v.scratch().ids = ids;
    v.scratch().nearby = nearby;
}

/// Moves as much of `stack` as fits from the item entity to the player.
fn give<V: IslandView>(v: &mut V, player: EntityId, item: EntityId, stack: ItemStack) {
    let Some(player) = v.entity_mut(player) else {
        return;
    };
    let left = add_to_inventory(&mut player.inventory, stack);
    if left == 0 {
        links::remove(v, item);
    } else if let Some(e) = v.entity_mut(item) {
        e.item = Some(ItemStack::new(stack.kind, left));
    }
}

/// Fills slots of the same kind first, then the first empty slot. Returns the count left over.
fn add_to_inventory(slots: &mut [Option<ItemStack>], stack: ItemStack) -> u8 {
    let mut left = stack.count;
    for slot in slots.iter_mut().flatten() {
        if slot.kind == stack.kind {
            let moved = left.min(stack.kind.max_stack().saturating_sub(slot.count));
            slot.count += moved;
            left -= moved;
        }
    }
    if left > 0
        && let Some(empty) = slots.iter_mut().find(|s| s.is_none())
    {
        *empty = Some(ItemStack::new(stack.kind, left));
        left = 0;
    }
    left
}

/// Merges nearby stacks into the item with the lowest id. `ids` must be ascending.
pub(crate) fn merge<V: IslandView>(v: &mut V, ids: &[EntityId]) {
    let radius = v.ctx().cfg.content.item_merge_radius;
    let mut nearby = std::mem::take(&mut v.scratch().nearby);
    for &a in ids {
        let Some((pos, mut stack)) = v.entity(a).and_then(|e| Some((e.pos, e.item?))) else {
            continue;
        };
        if stack.count >= stack.kind.max_stack() {
            continue;
        }
        v.query_entities(&cube(pos, radius), &mut nearby);
        for n in nearby.iter().filter(|n| n.id > a) {
            let Some(other) = v.entity(n.id).and_then(|e| e.item) else {
                continue;
            };
            let fits = other.count <= stack.kind.max_stack().saturating_sub(stack.count);
            if other.kind == stack.kind && fits && (n.pos - pos).length() <= radius {
                stack.count += other.count;
                links::remove(v, n.id);
            }
        }
        if let Some(e) = v.entity_mut(a) {
            e.item = Some(stack);
        }
    }
    v.scratch().nearby = nearby;
}

#[cfg(test)]
mod tests {
    use sw_world::{BlockState, ItemKind};

    use super::*;
    use crate::testing::SimpleWorld;
    use crate::testutil::{GROUND, entity, flat, get, id, rules, stand};
    use crate::view::Ghost;

    fn put_item(w: &mut SimpleWorld, n: u64, x: f64, count: u8) -> EntityId {
        let mut e = entity(w, n, EntityKind::Item, DVec3::new(x, GROUND, 10.0));
        e.item = Some(ItemStack::new(ItemKind::BEEF, count));
        e.on_ground = true;
        w.add_entity(e);
        id(n)
    }

    #[test]
    fn items_merge_and_despawn() {
        let mut w = flat();
        let lifetime = w.ctx.cfg.content.item_lifetime_ticks;
        let a = put_item(&mut w, 1, 10.0, 2);
        let b = put_item(&mut w, 2, 10.3, 3);
        let c = put_item(&mut w, 3, 9.8, 4);
        let far = put_item(&mut w, 4, 10.6, 1);
        w.run_ticks(1);
        assert_eq!(get(&w, a).item, Some(ItemStack::new(ItemKind::BEEF, 9)));
        assert!(w.entity(b).is_none() && w.entity(c).is_none());
        assert!(w.entity(far).is_some(), "0.6 blocks is out of merge range");

        w.run_ticks(lifetime - 1);
        assert_eq!(get(&w, a).age, lifetime);
        w.run_ticks(1);
        assert!(w.entity(a).is_none());
        assert_eq!(w.counters().removed, 4);
    }

    #[test]
    fn merging_never_exceeds_a_full_stack() {
        let mut w = flat();
        let a = put_item(&mut w, 1, 10.0, 60);
        let b = put_item(&mut w, 2, 10.1, 5);
        let c = put_item(&mut w, 3, 10.2, 4);
        w.run_ticks(1);
        assert_eq!(get(&w, a).item, Some(ItemStack::new(ItemKind::BEEF, 64)));
        assert_eq!(get(&w, b).item, Some(ItemStack::new(ItemKind::BEEF, 5)));
        assert!(w.entity(c).is_none());
    }

    #[test]
    fn pickup_respects_delay_and_inventory() {
        let mut w = flat();
        let delay = rules(&w).item_pickup_delay;
        let p = stand(&mut w, 1, EntityKind::Player, 10.0, 10.0);
        let near = put_item(&mut w, 2, 11.0, 10);
        w.entity_mut(near).unwrap().cooldowns.pickup_delay = delay;
        let far = put_item(&mut w, 3, 12.0, 1);
        w.run_ticks(u64::from(delay) - 1);
        assert!(w.entity(near).is_some());
        w.run_ticks(1);
        assert!(w.entity(near).is_none());
        assert!(w.entity(far).is_some(), "out of reach");
        assert_eq!(
            get(&w, p).inventory[0],
            Some(ItemStack::new(ItemKind::BEEF, 10))
        );

        // Room for 4 in a full inventory: the rest stays on the ground.
        let stone = ItemStack::new(ItemKind::from_block(BlockState::STONE), 64);
        let e = w.entity_mut(p).unwrap();
        e.inventory.fill(Some(stone));
        e.inventory[7] = Some(ItemStack::new(ItemKind::BEEF, 60));
        let more = put_item(&mut w, 4, 10.5, 10);
        w.run_ticks(1);
        assert_eq!(get(&w, more).item, Some(ItemStack::new(ItemKind::BEEF, 6)));
        assert_eq!(
            get(&w, p).inventory[7],
            Some(ItemStack::new(ItemKind::BEEF, 64))
        );
        w.run_ticks(5);
        assert_eq!(get(&w, more).item, Some(ItemStack::new(ItemKind::BEEF, 6)));
    }

    #[test]
    fn ghost_player_near_an_owned_item_is_reported() {
        let mut w = flat();
        let item = put_item(&mut w, 1, 10.0, 1);
        put_item(&mut w, 2, 20.0, 1);
        let ghost = EntityId::new(sw_core::ShardId(1), 5).unwrap();
        w.add_ghost(Ghost {
            id: ghost,
            kind: EntityKind::Player,
            pos: DVec3::new(11.0, GROUND, 10.0),
            vel: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            health: 20.0,
            equipment: sw_world::Equipment::default(),
            tick: sw_core::Tick::ZERO,
            owner: sw_core::ShardId(1),
        });
        w.run_ticks(1);
        assert_eq!(
            w.outbox(),
            [OutboxEntry::PickupByGhost {
                item,
                player: ghost
            }]
        );
    }
}
