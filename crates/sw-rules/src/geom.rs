use rand_core::RngCore;
use sw_core::{BlockPos, WorldRng};
use sw_world::{Aabb, DVec3};

/// Step of the line-of-sight and explosion-exposure marches, in blocks (P2 spec constant).
const MARCH_STEP: f64 = 0.3;

const TWO_POW_64: f64 = (1_u128 << 64) as f64;

/// One draw in [0, 1].
pub(crate) fn unit_draw(r: &mut impl RngCore) -> f64 {
    r.next_u64() as f64 / TWO_POW_64
}

/// One draw in `min..=max`. Requires `min <= max`.
pub(crate) fn range_draw(r: &mut WorldRng, min: i32, max: i32) -> i32 {
    let span = i64::from(max) - i64::from(min) + 1;
    min + (r.next_u64() % span as u64) as i32
}

pub(crate) fn center(aabb: Aabb) -> DVec3 {
    (aabb.min + aabb.max) * 0.5
}

pub(crate) fn block_center(pos: BlockPos) -> DVec3 {
    block_floor_center(pos) + DVec3::new(0.0, 0.5, 0.0)
}

/// Where an entity stands when it replaces the block at `pos`.
pub(crate) fn block_floor_center(pos: BlockPos) -> DVec3 {
    DVec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    )
}

pub(crate) fn cube(center: DVec3, radius: f64) -> Aabb {
    Aabb::new(center, center).expand(radius)
}

/// Neighbors at the same y in the fixed order −x, +x, −z, +z.
pub(crate) fn horizontal_neighbors(p: BlockPos) -> [BlockPos; 4] {
    [
        BlockPos::new(p.x - 1, p.y, p.z),
        BlockPos::new(p.x + 1, p.y, p.z),
        BlockPos::new(p.x, p.y, p.z - 1),
        BlockPos::new(p.x, p.y, p.z + 1),
    ]
}

/// The 6 face neighbors in the fixed order −x, +x, −y, +y, −z, +z.
pub(crate) fn face_neighbors(p: BlockPos) -> [BlockPos; 6] {
    [
        BlockPos::new(p.x - 1, p.y, p.z),
        BlockPos::new(p.x + 1, p.y, p.z),
        BlockPos::new(p.x, p.y - 1, p.z),
        BlockPos::new(p.x, p.y + 1, p.z),
        BlockPos::new(p.x, p.y, p.z - 1),
        BlockPos::new(p.x, p.y, p.z + 1),
    ]
}

pub(crate) fn block_at(p: DVec3) -> BlockPos {
    BlockPos::containing(p.x, p.y, p.z)
}

/// Marches from `from` to `to` and reports whether no visited block is `blocking`.
pub(crate) fn segment_is_clear(
    from: DVec3,
    to: DVec3,
    blocking: impl Fn(BlockPos) -> bool,
) -> bool {
    let delta = to - from;
    let len = delta.length();
    let dir = delta.normalized();
    let mut i = 0_u32;
    loop {
        let dist = f64::from(i) * MARCH_STEP;
        if dist >= len {
            return true;
        }
        if blocking(block_at(from + dir * dist)) {
            return false;
        }
        i += 1;
    }
}
