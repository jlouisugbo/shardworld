use std::collections::{BTreeMap, BTreeSet};

use sw_core::EntityId;

use crate::entity::Entity;
use crate::math::{Aabb, DVec3};

pub trait EntityLookup {
    fn entity(&self, id: EntityId) -> Option<&Entity>;
}

pub fn group_root(id: EntityId, l: &impl EntityLookup) -> EntityId {
    let mut current = id;
    let mut visited = BTreeSet::new();
    loop {
        if !visited.insert(current) {
            return *visited.iter().next().expect("non-empty cycle");
        }
        let Some(entity) = l.entity(current) else {
            return current;
        };
        if let Some(holder) = entity.leash_holder
            && l.entity(holder).is_some()
        {
            current = holder;
            continue;
        }
        if let Some(vehicle) = entity.vehicle
            && l.entity(vehicle).is_some()
        {
            current = vehicle;
            continue;
        }
        return current;
    }
}

pub fn group_members(root: EntityId, l: &impl EntityLookup) -> Vec<EntityId> {
    let mut members = BTreeSet::new();
    let mut frontier = BTreeSet::from([root]);
    while let Some(&id) = frontier.iter().next() {
        frontier.remove(&id);
        if !members.insert(id) {
            continue;
        }
        if let Some(entity) = l.entity(id) {
            for passenger in &entity.passengers {
                if l.entity(*passenger).is_some() {
                    frontier.insert(*passenger);
                }
            }
            for leashed in &entity.leashed {
                if l.entity(*leashed).is_some() {
                    frontier.insert(*leashed);
                }
            }
        }
    }
    members.into_iter().collect()
}

pub fn group_of(id: EntityId, l: &impl EntityLookup) -> Vec<EntityId> {
    group_members(group_root(id, l), l)
}

pub fn group_extent(members: &[EntityId], l: &impl EntityLookup) -> Aabb {
    let mut extent: Option<Aabb> = None;
    for id in members {
        if let Some(entity) = l.entity(*id) {
            let pos = entity.pos;
            let half = 0.5;
            let member_box = Aabb::new(
                DVec3::new(pos.x - half, pos.y, pos.z - half),
                DVec3::new(pos.x + half, pos.y + 2.0, pos.z + half),
            );
            extent = Some(match extent {
                Some(e) => e.union(member_box),
                None => member_box,
            });
        }
    }
    extent.unwrap_or_else(|| Aabb::new(DVec3::ZERO, DVec3::ZERO))
}

#[allow(dead_code)]
struct MapLookup(BTreeMap<EntityId, Entity>);

impl EntityLookup for MapLookup {
    fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.0.get(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::ShardId;

    use crate::entity::{Entity, EntityKind};
    use crate::kinds::EntityKindTable;
    use crate::math::DVec3;
    use sw_core::Config;

    fn kind_table() -> EntityKindTable {
        let cfg = Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap();
        EntityKindTable::from_config(&cfg).unwrap()
    }

    fn make_entity(id: u64, kind: EntityKind, kinds: &EntityKindTable) -> Entity {
        let eid = EntityId::new(ShardId(0), id).unwrap();
        Entity::new(eid, kind, DVec3::ZERO, kinds)
    }

    fn build_scenario(kinds: &EntityKindTable) -> BTreeMap<EntityId, Entity> {
        let cart_id = EntityId::new(ShardId(0), 10).unwrap();
        let p3 = EntityId::new(ShardId(0), 3).unwrap();
        let p7 = EntityId::new(ShardId(0), 7).unwrap();
        let cow = EntityId::new(ShardId(0), 12).unwrap();
        let sheep = EntityId::new(ShardId(0), 5).unwrap();

        let mut cart = make_entity(10, EntityKind::Minecart, kinds);
        cart.passengers = vec![p7, p3];

        let mut player = make_entity(3, EntityKind::Player, kinds);
        player.vehicle = Some(cart_id);
        player.leashed = vec![cow, sheep];

        let mut p7e = make_entity(7, EntityKind::Player, kinds);
        p7e.vehicle = Some(cart_id);

        let mut cow_e = make_entity(12, EntityKind::Cow, kinds);
        cow_e.leash_holder = Some(p3);

        let mut sheep_e = make_entity(5, EntityKind::Sheep, kinds);
        sheep_e.leash_holder = Some(p3);

        let mut map = BTreeMap::new();
        map.insert(cart_id, cart);
        map.insert(p3, player);
        map.insert(p7, p7e);
        map.insert(cow, cow_e);
        map.insert(sheep, sheep_e);
        map
    }

    #[test]
    fn group_traversal_deterministic() {
        let kinds = kind_table();
        let scenario = build_scenario(&kinds);
        let expected = vec![
            EntityId::new(ShardId(0), 3).unwrap(),
            EntityId::new(ShardId(0), 5).unwrap(),
            EntityId::new(ShardId(0), 7).unwrap(),
            EntityId::new(ShardId(0), 10).unwrap(),
            EntityId::new(ShardId(0), 12).unwrap(),
        ];

        let orders: [Vec<EntityId>; 3] = [
            vec![
                EntityId::new(ShardId(0), 10).unwrap(),
                EntityId::new(ShardId(0), 3).unwrap(),
                EntityId::new(ShardId(0), 7).unwrap(),
                EntityId::new(ShardId(0), 12).unwrap(),
                EntityId::new(ShardId(0), 5).unwrap(),
            ],
            vec![
                EntityId::new(ShardId(0), 5).unwrap(),
                EntityId::new(ShardId(0), 12).unwrap(),
                EntityId::new(ShardId(0), 3).unwrap(),
                EntityId::new(ShardId(0), 7).unwrap(),
                EntityId::new(ShardId(0), 10).unwrap(),
            ],
            vec![
                EntityId::new(ShardId(0), 3).unwrap(),
                EntityId::new(ShardId(0), 5).unwrap(),
                EntityId::new(ShardId(0), 7).unwrap(),
                EntityId::new(ShardId(0), 10).unwrap(),
                EntityId::new(ShardId(0), 12).unwrap(),
            ],
        ];

        for order in orders {
            let mut map = BTreeMap::new();
            for id in order {
                map.insert(id, scenario.get(&id).unwrap().clone());
            }
            let lookup = MapLookup(map);
            let root = group_root(EntityId::new(ShardId(0), 5).unwrap(), &lookup);
            assert_eq!(root, EntityId::new(ShardId(0), 10).unwrap());
            let members = group_of(EntityId::new(ShardId(0), 12).unwrap(), &lookup);
            assert_eq!(members, expected);
        }
    }

    #[test]
    fn leash_and_vehicle_cycle_guard() {
        let kinds = kind_table();
        let a = EntityId::new(ShardId(0), 1).unwrap();
        let b = EntityId::new(ShardId(0), 2).unwrap();
        let mut ea = make_entity(1, EntityKind::Cow, &kinds);
        ea.vehicle = Some(b);
        let mut eb = make_entity(2, EntityKind::Minecart, &kinds);
        eb.vehicle = Some(a);
        let map = BTreeMap::from([(a, ea), (b, eb)]);
        let lookup = MapLookup(map);
        let root = group_root(a, &lookup);
        assert!(root == a || root == b);
    }
}
