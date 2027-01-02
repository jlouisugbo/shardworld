//! Vehicle and leash links, which must always be kept symmetric.

use sw_core::EntityId;
use sw_world::{DVec3, Entity};

use crate::view::IslandView;

fn insert_sorted(ids: &mut Vec<EntityId>, id: EntityId) {
    if let Err(at) = ids.binary_search(&id) {
        ids.insert(at, id);
    }
}

fn remove_id(ids: &mut Vec<EntityId>, id: EntityId) {
    ids.retain(|&other| other != id);
}

/// Seats `rider` (currently taken) on the owned entity `vehicle`. Ignored if that would make
/// the rider its own vehicle.
pub(crate) fn mount<V: IslandView>(v: &mut V, rider: &mut Entity, vehicle: EntityId) {
    let mut below = Some(vehicle);
    while let Some(id) = below {
        if id == rider.id {
            return;
        }
        below = v.entity(id).and_then(|e| e.vehicle);
    }
    dismount(v, rider);
    if let Some(seat) = v.entity_mut(vehicle) {
        insert_sorted(&mut seat.passengers, rider.id);
        rider.vehicle = Some(vehicle);
    }
}

pub(crate) fn dismount<V: IslandView>(v: &mut V, rider: &mut Entity) {
    if let Some(vehicle) = rider.vehicle.take()
        && let Some(seat) = v.entity_mut(vehicle)
    {
        remove_id(&mut seat.passengers, rider.id);
    }
}

/// Leashes the owned mob `mob` to `holder` (currently taken).
pub(crate) fn leash<V: IslandView>(v: &mut V, holder: &mut Entity, mob: EntityId) {
    let Some(old) = v.entity_mut(mob).map(|m| m.leash_holder.replace(holder.id)) else {
        return;
    };
    if let Some(old) = old
        && let Some(old) = v.entity_mut(old)
    {
        remove_id(&mut old.leashed, mob);
    }
    insert_sorted(&mut holder.leashed, mob);
}

/// Clears every link of `e`, which is taken or already removed, on both sides.
pub(crate) fn unlink<V: IslandView>(v: &mut V, e: &mut Entity) {
    dismount(v, e);
    for rider in e.passengers.drain(..) {
        if let Some(rider) = v.entity_mut(rider) {
            rider.vehicle = None;
        }
    }
    if let Some(holder) = e.leash_holder.take()
        && let Some(holder) = v.entity_mut(holder)
    {
        remove_id(&mut holder.leashed, e.id);
    }
    for mob in e.leashed.drain(..) {
        if let Some(mob) = v.entity_mut(mob) {
            mob.leash_holder = None;
        }
    }
}

/// Removes an owned entity and its links from the world.
pub(crate) fn remove<V: IslandView>(v: &mut V, id: EntityId) -> Option<Entity> {
    let mut e = v.remove_entity(id)?;
    unlink(v, &mut e);
    Some(e)
}

/// Moves owned passengers along with `vehicle` after its own movement.
pub(crate) fn carry_passengers<V: IslandView>(v: &mut V, vehicle: EntityId) {
    let mut i = 0;
    while let Some(e) = v.entity(vehicle)
        && let Some(&rider) = e.passengers.get(i)
    {
        let height = v.ctx().kinds.info(e.kind).height;
        let (seat, vel, on_ground) = (e.pos + DVec3::new(0.0, height, 0.0), e.vel, e.on_ground);
        if let Some(mut rider) = v.take_entity(rider) {
            rider.pos = seat;
            rider.vel = vel;
            rider.on_ground = on_ground;
            rider.fall_distance = 0.0;
            v.put_entity(rider);
        }
        i += 1;
    }
}
