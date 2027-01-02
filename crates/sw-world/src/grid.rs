use sw_core::{ChunkPos, EntityId};

use crate::math::Aabb;

#[derive(Debug, PartialEq)]
pub struct SpatialGrid {
    cells: [Vec<EntityId>; 16],
}

impl Default for SpatialGrid {
    fn default() -> Self {
        Self::new()
    }
}

impl SpatialGrid {
    pub fn new() -> Self {
        Self {
            cells: std::array::from_fn(|_| Vec::new()),
        }
    }

    pub fn cell_of(chunk: ChunkPos, pos: crate::math::DVec3) -> usize {
        let lx = (pos.x.floor() as i32)
            .saturating_sub(chunk.min_block_x())
            .clamp(0, 15);
        let lz = (pos.z.floor() as i32)
            .saturating_sub(chunk.min_block_z())
            .clamp(0, 15);
        let cx = (lx / 4).clamp(0, 3) as usize;
        let cz = (lz / 4).clamp(0, 3) as usize;
        cz * 4 + cx
    }

    pub fn insert(&mut self, chunk: ChunkPos, id: EntityId, pos: crate::math::DVec3) {
        let cell = Self::cell_of(chunk, pos);
        let list = &mut self.cells[cell];
        if let Err(idx) = list.binary_search(&id) {
            list.insert(idx, id);
        }
    }

    pub fn remove(&mut self, chunk: ChunkPos, id: EntityId, pos: crate::math::DVec3) {
        let cell = Self::cell_of(chunk, pos);
        let list = &mut self.cells[cell];
        if let Ok(idx) = list.binary_search(&id) {
            list.remove(idx);
        }
    }

    pub fn moved(
        &mut self,
        chunk: ChunkPos,
        id: EntityId,
        old: crate::math::DVec3,
        new: crate::math::DVec3,
    ) {
        if Self::cell_of(chunk, old) == Self::cell_of(chunk, new) {
            return;
        }
        self.remove(chunk, id, old);
        self.insert(chunk, id, new);
    }

    pub fn query(&self, chunk: ChunkPos, area: &Aabb, margin: f64, out: &mut Vec<EntityId>) {
        let expanded = area.expand(margin);
        let base_x = chunk.min_block_x();
        let base_z = chunk.min_block_z();

        let min_lx = (expanded.min.x.floor() as i32)
            .saturating_sub(base_x)
            .clamp(0, 15);
        let max_lx = (expanded.max.x.ceil() as i32)
            .saturating_sub(1)
            .saturating_sub(base_x)
            .clamp(0, 15);
        let min_lz = (expanded.min.z.floor() as i32)
            .saturating_sub(base_z)
            .clamp(0, 15);
        let max_lz = (expanded.max.z.ceil() as i32)
            .saturating_sub(1)
            .saturating_sub(base_z)
            .clamp(0, 15);

        let min_cx = ((min_lx / 4) - 1).clamp(0, 3) as usize;
        let max_cx = ((max_lx / 4) + 1).clamp(0, 3) as usize;
        let min_cz = ((min_lz / 4) - 1).clamp(0, 3) as usize;
        let max_cz = ((max_lz / 4) + 1).clamp(0, 3) as usize;

        for cz in min_cz..=max_cz {
            for cx in min_cx..=max_cx {
                let cell = cz * 4 + cx;
                for id in &self.cells[cell] {
                    if out.binary_search(id).is_err() {
                        let idx = out.binary_search(id).unwrap_or_else(|i| i);
                        out.insert(idx, *id);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    use sw_core::{Config, ShardId};

    use crate::entity::{Entity, EntityKind};
    use crate::kinds::EntityKindTable;
    use crate::math::DVec3;

    fn kind_table() -> EntityKindTable {
        let cfg = Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap();
        EntityKindTable::from_config(&cfg).unwrap()
    }

    fn brute_query(
        entities: &BTreeMap<EntityId, Entity>,
        kinds: &EntityKindTable,
        area: &Aabb,
    ) -> Vec<EntityId> {
        let mut out = Vec::new();
        for (id, e) in entities {
            if e.aabb(kinds).intersects(*area) {
                out.push(*id);
            }
        }
        out.sort();
        out
    }

    proptest! {
        #[test]
        fn grid_query_equals_brute_force(
            count in 0usize..200,
            seed in any::<u64>(),
        ) {
            let kinds = kind_table();
            let chunk = ChunkPos::new(0, 0);
            let mut grid = SpatialGrid::new();
            let mut entities = BTreeMap::new();
            let mut rng = seed;
            for i in 0..count {
                rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let x = (rng % 170) as f64 / 10.0 - 0.5;
                rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let z = (rng % 170) as f64 / 10.0 - 0.5;
                rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let y = (rng % 320) as f64;
                let kind = match (rng % 4) as u8 {
                    0 => EntityKind::Cow,
                    1 => EntityKind::Player,
                    2 => EntityKind::Sheep,
                    _ => EntityKind::Zombie,
                };
                let id = EntityId::new(ShardId(0), i as u64 + 1).unwrap();
                let e = Entity::new(id, kind, DVec3::new(x, y, z), &kinds);
                entities.insert(id, e);
                grid.insert(chunk, id, DVec3::new(x, y, z));
            }

            for trial in 0..20 {
                rng = rng.wrapping_add(trial as u64);
                let ax = (rng % 160) as f64 / 10.0;
                let az = (rng % 160) as f64 / 10.0;
                rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let bx = ax + (rng % 80) as f64 / 10.0 + 0.1;
                let bz = az + (rng % 80) as f64 / 10.0 + 0.1;
                let area = Aabb::new(
                    DVec3::new(ax, 0.0, az),
                    DVec3::new(bx, 256.0, bz),
                );
                let margin = kinds.max_half_width();
                let mut grid_out = Vec::new();
                grid_out.clear();
                grid.query(chunk, &area, margin, &mut grid_out);
                let expanded = area.expand(margin);
                let filtered: Vec<EntityId> = grid_out
                    .into_iter()
                    .filter(|id| entities[id].aabb(&kinds).intersects(expanded))
                    .collect();
                let brute = brute_query(&entities, &kinds, &expanded);
                prop_assert_eq!(filtered, brute);

                if !entities.is_empty() {
                    let pick = (rng % entities.len() as u64) as usize;
                    let id = *entities.keys().nth(pick).unwrap();
                    let old = entities[&id].pos;
                    rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    let nx = (rng % 170) as f64 / 10.0 - 0.5;
                    let nz = (rng % 170) as f64 / 10.0 - 0.5;
                    let new = DVec3::new(nx, old.y, nz);
                    entities.get_mut(&id).unwrap().pos = new;
                    grid.moved(chunk, id, old, new);
                }
            }
        }
    }
}
