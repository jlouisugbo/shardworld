//! When an entity group changes shard, and proof that no handoff loses or copies an entity.
//!
//! `decide` applies the transfer rules to a group root. `Owned` holds one shard's entities.
//! `System` models every shard plus the undelivered transfers. Its steps are written with the same
//! predicates as the contracts of `Owned`, so `theorem_inductive` is about the executable code.
//!
//! What the theorem assumes of the code around it:
//! - A sent transfer is received at most once, only by its target, and unaltered. The links provide
//!   this by dropping envelopes whose `seq` was already seen. `Owned::receive` refuses a duplicate
//!   only while the entity is still there; if it has moved on, a late duplicate is accepted.
//! - A spawned id is not live anywhere. A shard can only check its own entities.
//! - `detach` moves exactly the ids it is given. Finding every rider and leashed entity is the
//!   caller's job.
//!
//! Transfers may arrive in any order and after any delay. Nothing here says that one arrives at
//! all, and crashes and checkpoint restores are not modelled.

use std::collections::BTreeMap;

#[cfg(verus_only)]
use vstd::laws_cmp::obeys_cmp;
use vstd::prelude::*;
#[cfg(verus_only)]
use vstd::std_specs::btree::{btree_map_inv, increasing_seq};
#[cfg(verus_only)]
use vstd::std_specs::{cmp::OrdSpec, iter::IteratorSpec};

use crate::coords::CHUNK_SIZE;
use crate::layout::Partition;
#[cfg(verus_only)]
use crate::layout::Rect;

const _: () = assert!(UNITS_PER_CHUNK == UNITS_PER_BLOCK * CHUNK_SIZE as i64);

verus! {

broadcast use {vstd::laws_cmp::group_laws_cmp, vstd::std_specs::btree::group_btree_axioms};

/// Positions are whole numbers of 1/256 block, rounded down. Rounding down never changes a
/// decision: every limit is itself a whole number of units, so `p < limit` and `p >= limit` give
/// the same answer before and after.
pub const UNITS_PER_BLOCK: i64 = 256;

pub const UNITS_PER_CHUNK: i64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// How far past its shard's edge a root must be, in position units.
    pub hysteresis: u32,
    /// How far a shard can see past its edge, in chunks.
    pub halo_chunks: u32,
    pub cooldown_ticks: u64,
}

/// The root of an entity group, at the end of a tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Root {
    /// The shard that owns it now.
    pub shard: u32,
    pub x: i64,
    pub z: i64,
    pub last_transfer: Option<u64>,
    /// Set for teleports, pickups and entities stopped at the edge of the readable area.
    pub forced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Stay,
    /// No shard owns the position, so there is nowhere to send the group.
    OutsideWorld,
    /// `forced` is true if the transfer was requested or overrides the cooldown.
    HandOff { target: u32, forced: bool },
}

impl Root {
    pub open spec fn chunk(self) -> (int, int) {
        (self.x as int / UNITS_PER_CHUNK as int, self.z as int / UNITS_PER_CHUNK as int)
    }

    /// In `area` or less than the hysteresis distance outside it.
    pub open spec fn in_hysteresis_zone(self, rules: Rules, area: Rect) -> bool {
        &&& area.x0 * UNITS_PER_CHUNK - rules.hysteresis <= self.x
        &&& self.x < area.x1 * UNITS_PER_CHUNK + rules.hysteresis
        &&& area.z0 * UNITS_PER_CHUNK - rules.hysteresis <= self.z
        &&& self.z < area.z1 * UNITS_PER_CHUNK + rules.hysteresis
    }

    pub open spec fn beyond_halo(self, rules: Rules, area: Rect) -> bool {
        let (x, z) = self.chunk();
        let w = rules.halo_chunks;
        !(area.x0 - w <= x < area.x1 + w && area.z0 - w <= z < area.z1 + w)
    }

    pub open spec fn cooling_down(self, rules: Rules, now: u64) -> bool {
        self.last_transfer matches Some(t) && now < t + rules.cooldown_ticks
    }

    /// Whether a root that is outside `area` has to leave the shard owning `area`.
    pub open spec fn must_leave(self, rules: Rules, area: Rect, now: u64) -> bool {
        self.forced || {
            &&& !self.in_hysteresis_zone(rules, area)
            &&& self.cooling_down(rules, now) ==> self.beyond_halo(rules, area)
        }
    }
}

/// Whether to transfer the group of `root` at the end of tick `now`. `None` if `root.shard` is not
/// a shard of `partition`.
pub fn decide(partition: &Partition, rules: Rules, root: Root, now: u64) -> (r: Option<Decision>)
    ensures
        r is None <==> root.shard >= partition.count(),
        r matches Some(decision) ==> {
            let (x, z) = root.chunk();
            let area = partition.area(root.shard as int);
            match decision {
                Decision::Stay => area.has(x, z) || partition.in_world(x, z) && !root.must_leave(
                    rules,
                    area,
                    now,
                ),
                Decision::OutsideWorld => !partition.in_world(x, z),
                Decision::HandOff { target, forced } => {
                    &&& !area.has(x, z)
                    &&& root.must_leave(rules, area, now)
                    &&& target != root.shard
                    &&& target < partition.count()
                    &&& partition.area(target as int).has(x, z)
                    &&& forced == (root.forced || root.cooling_down(rules, now))
                },
            }
        },
{
    let area = partition.rect(root.shard)?;
    let (x, z) = (chunk_of_units(root.x), chunk_of_units(root.z));
    if x < 0 || z < 0 || x > i32::MAX as i64 || z > i32::MAX as i64 {
        return Some(Decision::OutsideWorld);
    }
    let Some(target) = partition.shard_at(x as i32, z as i32) else {
        return Some(Decision::OutsideWorld);
    };
    if target == root.shard {
        return Some(Decision::Stay);
    }
    if root.forced {
        return Some(Decision::HandOff { target, forced: true });
    }
    let h = rules.hysteresis as i64;
    let past_x = root.x < area.x0 as i64 * UNITS_PER_CHUNK - h || root.x >= area.x1 as i64
        * UNITS_PER_CHUNK + h;
    let past_z = root.z < area.z0 as i64 * UNITS_PER_CHUNK - h || root.z >= area.z1 as i64
        * UNITS_PER_CHUNK + h;
    if !past_x && !past_z {
        return Some(Decision::Stay);
    }
    let cooling_down = match root.last_transfer {
        Some(t) => now < t || now - t < rules.cooldown_ticks,
        None => false,
    };
    let w = rules.halo_chunks as i64;
    let in_halo = area.x0 as i64 - w <= x && x < area.x1 as i64 + w && area.z0 as i64 - w <= z && z
        < area.z1 as i64 + w;
    if cooling_down && in_halo {
        return Some(Decision::Stay);
    }
    Some(Decision::HandOff { target, forced: cooling_down })
}

/// Unless the halo is narrower than the hysteresis distance, which config validation rejects, a
/// root its shard cannot see always has to leave.
pub proof fn lemma_beyond_halo_must_leave(rules: Rules, root: Root, area: Rect, now: u64)
    requires
        rules.hysteresis <= rules.halo_chunks * UNITS_PER_CHUNK,
        root.beyond_halo(rules, area),
    ensures
        root.must_leave(rules, area, now),
{
}

fn chunk_of_units(v: i64) -> (chunk: i64)
    ensures
        chunk == v as int / UNITS_PER_CHUNK as int,
{
    if v >= 0 {
        v / UNITS_PER_CHUNK
    } else {
        -1 - (-1 - v) / UNITS_PER_CHUNK
    }
}

pub open spec fn ascending(ids: Seq<u64>) -> bool {
    forall|i: int, j: int| 0 <= i < j < ids.len() ==> ids[i] < ids[j]
}

pub open spec fn ids_of<T>(group: Seq<(u64, T)>) -> Seq<u64> {
    group.map_values(|member: (u64, T)| member.0)
}

pub open spec fn spawns<T>(before: Map<u64, T>, id: u64, payload: T, after: Map<u64, T>) -> bool {
    !before.contains_key(id) && after == before.insert(id, payload)
}

pub open spec fn updates<T>(before: Map<u64, T>, id: u64, payload: T, after: Map<u64, T>) -> bool {
    before.contains_key(id) && after == before.insert(id, payload)
}

pub open spec fn removes<T>(before: Map<u64, T>, id: u64, after: Map<u64, T>) -> bool {
    before.contains_key(id) && after == before.remove(id)
}

/// Taking `ids` out of a shard, as one group with every payload unchanged.
pub open spec fn detaches<T>(
    before: Map<u64, T>,
    ids: Seq<u64>,
    after: Map<u64, T>,
    group: Seq<(u64, T)>,
) -> bool {
    &&& ascending(ids)
    &&& ids_of(group) == ids
    &&& forall|i: int|
        0 <= i < group.len() ==> before.contains_pair((#[trigger] group[i]).0, group[i].1)
    &&& after == before.remove_keys(ids.to_set())
}

pub open spec fn can_receive<T>(owned: Map<u64, T>, group: Seq<(u64, T)>) -> bool {
    &&& ascending(ids_of(group))
    &&& forall|i: int| 0 <= i < group.len() ==> !owned.contains_key((#[trigger] group[i]).0)
}

/// Adding a whole group to a shard, with every payload unchanged.
pub open spec fn receives<T>(
    before: Map<u64, T>,
    group: Seq<(u64, T)>,
    after: Map<u64, T>,
) -> bool {
    &&& can_receive(before, group)
    &&& forall|id: u64, payload: T| #[trigger]
        after.contains_pair(id, payload) <==> before.contains_pair(id, payload) || group.contains(
            (id, payload),
        )
}

proof fn lemma_take_push(ids: Seq<u64>, i: int)
    requires
        0 <= i < ids.len(),
    ensures
        ids.take(i + 1) == ids.take(i).push(ids[i]),
        forall|id: u64| #[trigger]
            ids.take(i + 1).contains(id) <==> ids.take(i).contains(id) || id == ids[i],
{
    assert(ids.take(i + 1) =~= ids.take(i).push(ids[i]));
    assert(ids.take(i + 1)[i] == ids[i]);
    assert forall|id: u64| #[trigger] ids.take(i).contains(id) implies ids.take(i + 1).contains(
        id,
    ) by {
        let j = choose|j: int| 0 <= j < i && ids.take(i)[j] == id;
        assert(ids.take(i + 1)[j] == id);
    }
}

proof fn lemma_ascending_push(ids: Seq<u64>, i: int)
    requires
        0 <= i < ids.len(),
        ascending(ids.take(i)),
        i > 0 ==> ids[i - 1] < ids[i],
    ensures
        ascending(ids.take(i + 1)),
{
    assert forall|a: int, b: int| 0 <= a < b < i + 1 implies #[trigger] ids.take(i + 1)[a]
        < #[trigger] ids.take(i + 1)[b] by {
        if b < i {
            assert(ids.take(i)[a] < ids.take(i)[b]);
        } else if a < i - 1 {
            assert(ids.take(i)[a] < ids.take(i)[i - 1]);
        }
    }
}

/// Adding the next member of a group keeps `receives` true for the members added so far.
proof fn lemma_receive_push<T>(
    before: Map<u64, T>,
    group: Seq<(u64, T)>,
    i: int,
    after: Map<u64, T>,
)
    requires
        0 <= i < group.len(),
        can_receive(before, group),
        receives(before, group.take(i), after),
    ensures
        receives(before, group.take(i + 1), after.insert(group[i].0, group[i].1)),
{
    let (id, payload) = group[i];
    let (some, more) = (group.take(i), group.take(i + 1));
    assert(more =~= some.push(group[i]));
    assert(ids_of(more) =~= ids_of(group).take(i + 1));
    assert(more[i] == (id, payload));
    assert(!after.contains_key(id)) by {
        if after.contains_key(id) {
            assert(after.contains_pair(id, after[id]));
            let j = choose|j: int| 0 <= j < i && some[j] == (id, after[id]);
            assert(ids_of(group)[j] < ids_of(group)[i]);
        }
    }
    assert forall|k: u64, v: T| #[trigger]
        after.insert(id, payload).contains_pair(k, v) <==> before.contains_pair(k, v)
            || more.contains((k, v)) by {
        if some.contains((k, v)) {
            let j = choose|j: int| 0 <= j < i && some[j] == (k, v);
            assert(more[j] == (k, v));
            assert(after.contains_pair(k, v));
        }
        if before.contains_pair(k, v) {
            assert(after.contains_pair(k, v));
        }
        if more.contains((k, v)) && k != id {
            let j = choose|j: int| 0 <= j < i + 1 && more[j] == (k, v);
            assert(some[j] == (k, v));
        }
        if after.contains_pair(k, v) {
            assert(k != id);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetachError {
    /// The ids must be strictly ascending.
    NotAscending,
    NotOwned(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveError {
    /// The ids must be strictly ascending.
    NotAscending,
    AlreadyOwned(u64),
}

/// The entities one shard owns, by id.
pub struct Owned<T> {
    entities: BTreeMap<u64, T>,
}

impl<T> View for Owned<T> {
    type V = Map<u64, T>;

    closed spec fn view(&self) -> Map<u64, T> {
        self.entities@
    }
}

impl<T> Owned<T> {
    #[verifier::type_invariant]
    spec fn inv(self) -> bool {
        btree_map_inv(&self.entities)
    }

    pub fn new() -> (r: Self)
        ensures
            r@ == Map::<u64, T>::empty(),
    {
        Owned { entities: BTreeMap::new() }
    }

    pub fn len(&self) -> (n: usize)
        ensures
            n == self@.len(),
    {
        self.entities.len()
    }

    pub fn is_empty(&self) -> (r: bool)
        ensures
            r == (self@.len() == 0),
    {
        self.entities.len() == 0
    }

    pub fn get(&self, id: u64) -> (r: Option<&T>)
        ensures
            r is Some <==> self@.contains_key(id),
            r matches Some(payload) ==> *payload == self@[id],
    {
        proof {
            use_type_invariant(self);
        }
        self.entities.get(&id)
    }

    /// The owned ids, ascending.
    pub fn ids(&self) -> (ids: Vec<u64>)
        ensures
            ascending(ids@),
            forall|id: u64| #[trigger] ids@.contains(id) <==> self@.contains_key(id),
    {
        proof {
            use_type_invariant(self);
        }
        let mut ids = Vec::with_capacity(self.entities.len());
        let keys = self.entities.keys();
        let ghost all = keys.remaining();
        for id in it: keys
            invariant
                it.seq() == all,
                ids@ == all.unref().take(it.index@),
        {
            ids.push(*id);
            assert(ids@ =~= all.unref().take(it.index@ + 1));
        }
        assert(ids@ =~= all.unref());
        assert forall|i: int, j: int| 0 <= i < j < ids.len() implies ids[i] < ids[j] by {
            assert(increasing_seq(all) && obeys_cmp::<&u64>());
            // Spelled out, because `all[i].cmp_spec(..)` would compare `u64`, not `&u64`.
            assert(OrdSpec::cmp_spec(&all[i], &all[j]) is Less);
            assert(*all[i] == ids[i] && *all[j] == ids[j]);
        }
        ids
    }

    /// Moves the map out so it can be changed: Verus does not allow a mutable borrow of a field
    /// that a type invariant covers.
    fn take(&mut self) -> (entities: BTreeMap<u64, T>)
        ensures
            entities@ == old(self)@,
            btree_map_inv(&entities),
    {
        let mut owned = Owned::new();
        std::mem::swap(self, &mut owned);
        proof {
            use_type_invariant(&owned);
        }
        owned.entities
    }

    /// Adds a new entity, or gives the payload back if this shard already owns `id`.
    pub fn spawn(&mut self, id: u64, payload: T) -> (r: Result<(), T>)
        ensures
            r is Ok ==> spawns(old(self)@, id, payload, final(self)@),
            r matches Err(returned) ==> {
                &&& old(self)@.contains_key(id)
                &&& returned == payload
                &&& final(self)@ == old(self)@
            },
    {
        proof {
            use_type_invariant(&*self);
        }
        if self.entities.contains_key(&id) {
            return Err(payload);
        }
        let mut entities = self.take();
        entities.insert(id, payload);
        *self = Owned { entities };
        Ok(())
    }

    /// Replaces the payload of an owned entity and returns the old one, or gives the new one back
    /// if this shard does not own `id`.
    pub fn update(&mut self, id: u64, payload: T) -> (r: Result<T, T>)
        ensures
            r matches Ok(previous) ==> {
                &&& previous == old(self)@[id]
                &&& updates(old(self)@, id, payload, final(self)@)
            },
            r matches Err(returned) ==> {
                &&& !old(self)@.contains_key(id)
                &&& returned == payload
                &&& final(self)@ == old(self)@
            },
    {
        proof {
            use_type_invariant(&*self);
        }
        if !self.entities.contains_key(&id) {
            return Err(payload);
        }
        let mut entities = self.take();
        let previous = entities.insert(id, payload);
        *self = Owned { entities };
        match previous {
            Some(previous) => Ok(previous),
            None => vstd::pervasive::unreached(),
        }
    }

    pub fn remove(&mut self, id: u64) -> (r: Option<T>)
        ensures
            r matches Some(payload) ==> {
                &&& payload == old(self)@[id]
                &&& removes(old(self)@, id, final(self)@)
            },
            r is None ==> !old(self)@.contains_key(id) && final(self)@ == old(self)@,
    {
        let mut entities = self.take();
        let payload = entities.remove(&id);
        *self = Owned { entities };
        payload
    }

    /// Takes a whole group out of this shard, or changes nothing.
    pub fn detach(&mut self, ids: &[u64]) -> (r: Result<Vec<(u64, T)>, DetachError>)
        ensures
            match r {
                Ok(group) => detaches(old(self)@, ids@, final(self)@, group@),
                Err(error) => final(self)@ == old(self)@ && match error {
                    DetachError::NotAscending => !ascending(ids@),
                    DetachError::NotOwned(id) => ids@.contains(id) && !old(self)@.contains_key(id),
                },
            },
    {
        proof {
            use_type_invariant(&*self);
        }
        let n = ids.len();
        for i in 0..n
            invariant
                n == ids.len(),
                btree_map_inv(&self.entities),
                self@ == old(self)@,
                ascending(ids@.take(i as int)),
                forall|j: int| 0 <= j < i ==> old(self)@.contains_key(#[trigger] ids[j]),
        {
            if i > 0 && ids[i - 1] >= ids[i] {
                return Err(DetachError::NotAscending);
            }
            if !self.entities.contains_key(&ids[i]) {
                return Err(DetachError::NotOwned(ids[i]));
            }
            proof {
                lemma_ascending_push(ids@, i as int);
            }
            assert(ascending(ids@.take(i + 1)));
        }
        assert(ids@.take(n as int) == ids@);
        let mut entities = self.take();
        let mut group: Vec<(u64, T)> = Vec::with_capacity(n);
        while group.len() < n
            invariant
                n == ids.len(),
                group.len() <= n,
                ascending(ids@),
                btree_map_inv(&entities),
                forall|j: int| 0 <= j < n ==> old(self)@.contains_key(#[trigger] ids[j]),
                entities@ == old(self)@.remove_keys(ids@.take(group.len() as int).to_set()),
                ids_of(group@) == ids@.take(group.len() as int),
                forall|j: int|
                    0 <= j < group.len() ==> old(self)@.contains_pair(
                        (#[trigger] group[j]).0,
                        group[j].1,
                    ),
            decreases n - group.len(),
        {
            let i = group.len();
            proof {
                lemma_take_push(ids@, i as int);
                assert(!ids@.take(i as int).contains(ids[i as int]));
            }
            match entities.remove(&ids[i]) {
                Some(payload) => group.push((ids[i], payload)),
                None => vstd::pervasive::unreached(),
            }
            assert(entities@ =~= old(self)@.remove_keys(ids@.take(i + 1).to_set()));
            assert(ids_of(group@) =~= ids@.take(i + 1));
        }
        *self = Owned { entities };
        assert(ids@.take(n as int) == ids@);
        Ok(group)
    }

    /// Adds a whole group to this shard, or changes nothing and gives the group back.
    pub fn receive(&mut self, group: Vec<(u64, T)>) -> (r: Result<
        (),
        (ReceiveError, Vec<(u64, T)>),
    >)
        ensures
            match r {
                Ok(()) => receives(old(self)@, group@, final(self)@),
                Err((error, returned)) => {
                    &&& returned == group
                    &&& final(self)@ == old(self)@
                    &&& match error {
                        ReceiveError::NotAscending => !ascending(ids_of(group@)),
                        ReceiveError::AlreadyOwned(id) => ids_of(group@).contains(id) && old(
                            self,
                        )@.contains_key(id),
                    }
                },
            },
    {
        proof {
            use_type_invariant(&*self);
        }
        let n = group.len();
        let ghost ids = ids_of(group@);
        for i in 0..n
            invariant
                n == group.len(),
                ids == ids_of(group@),
                btree_map_inv(&self.entities),
                self@ == old(self)@,
                ascending(ids.take(i as int)),
                forall|j: int| 0 <= j < i ==> !old(self)@.contains_key((#[trigger] group[j]).0),
        {
            let id = group[i].0;
            assert(id == ids[i as int]);
            if i > 0 && group[i - 1].0 >= id {
                assert(ids[i - 1] == group[i - 1].0);
                return Err((ReceiveError::NotAscending, group));
            }
            if self.entities.contains_key(&id) {
                return Err((ReceiveError::AlreadyOwned(id), group));
            }
            proof {
                lemma_ascending_push(ids, i as int);
            }
            assert(ascending(ids.take(i + 1)));
        }
        assert(ids.take(n as int) == ids);
        let mut entities = self.take();
        for member in it: group
            invariant
                btree_map_inv(&entities),
                can_receive(old(self)@, group@),
                it.seq() == group@,
                receives(old(self)@, group@.take(it.index@), entities@),
        {
            proof {
                lemma_receive_push(old(self)@, group@, it.index@, entities@);
            }
            entities.insert(member.0, member.1);
        }
        assert(group@.take(n as int) == group@);
        *self = Owned { entities };
        Ok(())
    }
}

impl<T> Default for Owned<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// A sent transfer that has not been received.
pub ghost struct Transfer<T> {
    pub target: int,
    pub group: Seq<(u64, T)>,
}

pub ghost enum Place {
    Shard(int),
    InFlight(nat),
}

/// All shards and undelivered transfers.
pub ghost struct System<T> {
    pub shards: Seq<Map<u64, T>>,
    /// Keyed by an arbitrary message number.
    pub in_flight: Map<nat, Transfer<T>>,
    /// The entities that should exist: what was spawned and not removed, with the latest payload.
    pub census: Map<u64, T>,
}

pub ghost enum Step<T> {
    Spawn { shard: int, id: u64, payload: T },
    /// The owner simulates an entity.
    Update { shard: int, id: u64, payload: T },
    Remove { shard: int, id: u64 },
    Detach { shard: int, ids: Seq<u64>, message: nat },
    Receive { message: nat },
}

impl<T> System<T> {
    pub open spec fn holds(self, place: Place, id: u64, payload: T) -> bool {
        match place {
            Place::Shard(s) => 0 <= s < self.shards.len() && self.shards[s].contains_pair(
                id,
                payload,
            ),
            Place::InFlight(m) => self.in_flight.contains_key(m)
                && self.in_flight[m].group.contains((id, payload)),
        }
    }

    /// Every entity that should exist is in exactly one place, and nothing else is anywhere.
    pub open spec fn inv(self) -> bool {
        &&& forall|id: u64, payload: T| #[trigger]
            self.census.contains_pair(id, payload) ==> exists|place: Place|
                self.holds(place, id, payload)
        &&& forall|place: Place, id: u64, payload: T| #[trigger]
            self.holds(place, id, payload) ==> self.census.contains_pair(id, payload)
        &&& forall|a: Place, b: Place, id: u64, p: T, q: T| #[trigger]
            self.holds(a, id, p) && #[trigger] self.holds(b, id, q) ==> a == b
        &&& forall|m: nat| #[trigger]
            self.in_flight.contains_key(m) ==> {
                &&& 0 <= self.in_flight[m].target < self.shards.len()
                &&& ascending(ids_of(self.in_flight[m].group))
            }
    }

    pub open spec fn init(self) -> bool {
        &&& forall|s: int| 0 <= s < self.shards.len() ==> #[trigger] self.shards[s] == Map::<u64, T>::empty()
        &&& self.in_flight == Map::<nat, Transfer<T>>::empty()
        &&& self.census == Map::<u64, T>::empty()
    }

    pub open spec fn next(self, post: Self, step: Step<T>) -> bool {
        match step {
            Step::Spawn { shard, id, payload } => {
                &&& 0 <= shard < self.shards.len()
                &&& !self.census.contains_key(id)
                &&& post.shards == self.shards.update(shard, post.shards[shard])
                &&& spawns(self.shards[shard], id, payload, post.shards[shard])
                &&& post.in_flight == self.in_flight
                &&& post.census == self.census.insert(id, payload)
            },
            Step::Update { shard, id, payload } => {
                &&& 0 <= shard < self.shards.len()
                &&& post.shards == self.shards.update(shard, post.shards[shard])
                &&& updates(self.shards[shard], id, payload, post.shards[shard])
                &&& post.in_flight == self.in_flight
                &&& post.census == self.census.insert(id, payload)
            },
            Step::Remove { shard, id } => {
                &&& 0 <= shard < self.shards.len()
                &&& post.shards == self.shards.update(shard, post.shards[shard])
                &&& removes(self.shards[shard], id, post.shards[shard])
                &&& post.in_flight == self.in_flight
                &&& post.census == self.census.remove(id)
            },
            Step::Detach { shard, ids, message } => {
                &&& 0 <= shard < self.shards.len()
                &&& post.shards == self.shards.update(shard, post.shards[shard])
                &&& !self.in_flight.contains_key(message)
                &&& post.in_flight == self.in_flight.insert(message, post.in_flight[message])
                &&& 0 <= post.in_flight[message].target < self.shards.len()
                &&& detaches(
                    self.shards[shard],
                    ids,
                    post.shards[shard],
                    post.in_flight[message].group,
                )
                &&& post.census == self.census
            },
            Step::Receive { message } => {
                let Transfer { target, group } = self.in_flight[message];
                &&& self.in_flight.contains_key(message)
                &&& post.shards == self.shards.update(target, post.shards[target])
                &&& receives(self.shards[target], group, post.shards[target])
                &&& post.in_flight == self.in_flight.remove(message)
                &&& post.census == self.census
            },
        }
    }
}

pub proof fn theorem_init<T>(s: System<T>)
    requires
        s.init(),
    ensures
        s.inv(),
{
}

pub proof fn theorem_inductive<T>(pre: System<T>, post: System<T>, step: Step<T>)
    requires
        pre.inv(),
        pre.next(post, step),
    ensures
        post.inv(),
{
    // Where an entity that is at `place` before the step is after it.
    let moved = |place: Place, id: u64|
        match step {
            Step::Detach { shard, ids, message } if place == Place::Shard(shard) && ids.contains(
                id,
            ) => Place::InFlight(message),
            Step::Receive { message } if place == Place::InFlight(message) => Place::Shard(
                pre.in_flight[message].target,
            ),
            _ => place,
        };
    let touched = |id: u64|
        match step {
            Step::Spawn { id: t, .. } | Step::Update { id: t, .. } | Step::Remove { id: t, .. } => id
                == t,
            Step::Detach { .. } | Step::Receive { .. } => false,
        };
    if let Step::Detach { ids, message, .. } = step {
        lemma_group_contains(post.in_flight[message].group, ids);
    }
    assert forall|place: Place, id: u64, payload: T| #[trigger]
        pre.holds(place, id, payload) && !touched(id) implies post.holds(
        moved(place, id),
        id,
        payload,
    ) by {
    }
    // Every entity after the step was somewhere before it, or is the one the step changed.
    assert forall|place: Place, id: u64, payload: T| #[trigger]
        post.holds(place, id, payload) && !touched(id) implies exists|from: Place|
        pre.holds(from, id, payload) && place == moved(from, id) by {
        let from = match step {
            Step::Detach { shard, message, .. } if place == Place::InFlight(message)
                => Place::Shard(shard),
            Step::Receive { message } if place == Place::Shard(pre.in_flight[message].target)
                && !pre.holds(place, id, payload) => Place::InFlight(message),
            _ => place,
        };
        assert(pre.holds(from, id, payload) && place == moved(from, id));
    }
    assert forall|place: Place, id: u64, payload: T| #[trigger]
        post.holds(place, id, payload) && touched(id) implies match step {
        Step::Spawn { shard, payload: p, .. } | Step::Update { shard, payload: p, .. } => place
            == Place::Shard(shard) && payload == p,
        _ => false,
    } by {
        if step is Update || step is Remove || step is Spawn {
            if pre.holds(place, id, payload) {
                assert(pre.census.contains_pair(id, payload));
            }
        }
        if let Step::Update { shard, .. } | Step::Remove { shard, .. } = step {
            assert(pre.holds(Place::Shard(shard), id, pre.shards[shard][id]));
        }
    }
    assert forall|id: u64, payload: T| #[trigger]
        post.census.contains_pair(id, payload) implies exists|place: Place|
        post.holds(place, id, payload) by {
        if touched(id) {
            if let Step::Spawn { shard, .. } | Step::Update { shard, .. } = step {
                assert(post.holds(Place::Shard(shard), id, payload));
            }
        } else {
            assert(pre.census.contains_pair(id, payload));
            let from = choose|from: Place| pre.holds(from, id, payload);
            assert(post.holds(moved(from, id), id, payload));
        }
    }
    assert forall|place: Place, id: u64, payload: T| #[trigger]
        post.holds(place, id, payload) implies post.census.contains_pair(id, payload) by {
        if !touched(id) {
            let from = choose|from: Place|
                pre.holds(from, id, payload) && place == moved(from, id);
            assert(pre.census.contains_pair(id, payload));
        }
    }
}

/// The ids of a group are the ids of its members.
proof fn lemma_group_contains<T>(group: Seq<(u64, T)>, ids: Seq<u64>)
    requires
        ids_of(group) == ids,
        ascending(ids),
    ensures
        forall|id: u64, payload: T| #[trigger] group.contains((id, payload)) ==> ids.contains(id),
        forall|id: u64| #[trigger]
            ids.contains(id) ==> exists|i: int| 0 <= i < group.len() && (#[trigger] group[i]).0 == id,
{
    assert forall|id: u64, payload: T| #[trigger] group.contains((id, payload)) implies ids.contains(
        id,
    ) by {
        let i = choose|i: int| 0 <= i < group.len() && group[i] == (id, payload);
        assert(ids[i] == id);
    }
    assert forall|id: u64| #[trigger] ids.contains(id) implies exists|i: int|
        0 <= i < group.len() && (#[trigger] group[i]).0 == id by {
        let i = choose|i: int| 0 <= i < ids.len() && ids[i] == id;
        assert(group[i].0 == id);
    }
}

/// A handoff neither creates, destroys nor alters an entity, wherever it is.
pub proof fn theorem_handoff_keeps_entities<T>(
    pre: System<T>,
    post: System<T>,
    step: Step<T>,
    id: u64,
    payload: T,
)
    requires
        pre.inv(),
        pre.next(post, step),
        step is Detach || step is Receive,
    ensures
        (exists|place: Place| pre.holds(place, id, payload)) <==> (exists|place: Place|
            post.holds(place, id, payload)),
{
    theorem_inductive(pre, post, step);
    assert(pre.census.contains_pair(id, payload) == post.census.contains_pair(id, payload));
}

/// While transfers are received at most once, `Owned::receive` never refuses one.
pub proof fn theorem_receive_succeeds<T>(s: System<T>, message: nat)
    requires
        s.inv(),
        s.in_flight.contains_key(message),
    ensures
        can_receive(s.shards[s.in_flight[message].target], s.in_flight[message].group),
{
    let Transfer { target, group } = s.in_flight[message];
    let owned = s.shards[target];
    assert forall|i: int| 0 <= i < group.len() implies !owned.contains_key((#[trigger] group[i]).0) by {
        let (id, payload) = group[i];
        assert(s.holds(Place::InFlight(message), id, payload));
        if owned.contains_key(id) {
            assert(s.holds(Place::Shard(target), id, owned[id]));
        }
    }
}

} // verus!
