//! Splitting the active chunks of a shard into islands that can be ticked in parallel.
//!
//! An island's footprint is every owned, loaded chunk within the buffer distance of one of its
//! active chunks. Active chunks within twice that distance share an island, which is exactly
//! what keeps the footprints of different islands apart.

use vstd::prelude::*;

use crate::layout::Rect;

mod footprint;
mod group;
mod join;
mod union_find;
mod unique;

use footprint::claim;
#[cfg(verus_only)]
use footprint::lemma_footprints;
use group::{distribute, number};
#[cfg(verus_only)]
use group::{lemma_distributed, lemma_joins, lemma_labels_join, lemma_numbered, lemma_partitions};
use join::join_near;
use union_find::reset;
#[cfg(verus_only)]
pub use unique::lemma_unique;

verus! {

/// A chunk position. Positions are ordered by `x`, then `z`.
#[derive(Clone, Copy)]
pub struct Pos {
    pub x: i32,
    pub z: i32,
}

pub open spec fn before(a: Pos, b: Pos) -> bool {
    a.x < b.x || (a.x == b.x && a.z < b.z)
}

/// Strictly ascending, so also free of duplicates.
pub open spec fn sorted(s: Seq<Pos>) -> bool {
    forall|i: int, j: int| 0 <= i < j < s.len() ==> before(#[trigger] s[i], #[trigger] s[j])
}

/// Chebyshev distance at most `d`.
pub open spec fn near(a: Pos, b: Pos, d: int) -> bool {
    -d <= a.x - b.x <= d && -d <= a.z - b.z <= d
}

pub open spec fn is_chain(active: Seq<Pos>, step: int, path: Seq<Pos>) -> bool {
    &&& path.len() > 0
    &&& forall|i: int| 0 <= i < path.len() ==> active.contains(#[trigger] path[i])
    &&& forall|i: int, j: int|
        0 <= i && j == i + 1 && j < path.len() ==> near(
            #[trigger] path[i],
            #[trigger] path[j],
            step,
        )
}

/// Some chain of active chunks leads from `a` to `b` in steps of at most `step`.
pub open spec fn linked(active: Seq<Pos>, step: int, a: Pos, b: Pos) -> bool {
    exists|path: Seq<Pos>| #[trigger]
        is_chain(active, step, path) && path[0] == a && path.last() == b
}

/// Chunk `c` is in group `k`.
pub open spec fn has(groups: Seq<Vec<Pos>>, k: int, c: Pos) -> bool {
    0 <= k < groups.len() && groups[k]@.contains(c)
}

pub open spec fn disjoint(groups: Seq<Vec<Pos>>) -> bool {
    forall|j: int, k: int, c: Pos| #[trigger]
        has(groups, j, c) && #[trigger] has(groups, k, c) ==> j == k
}

pub open spec fn all_sorted(groups: Seq<Vec<Pos>>) -> bool {
    forall|k: int| 0 <= k < groups.len() ==> sorted(#[trigger] groups[k]@)
}

/// Island `k` ticks the chunks `active[k]` and may write the chunks `footprint[k]`.
#[derive(Default)]
pub struct Islands {
    pub active: Vec<Vec<Pos>>,
    pub footprint: Vec<Vec<Pos>>,
}

impl Islands {
    /// The full contract of `build`. `lemma_unique` shows that it leaves no freedom.
    pub open spec fn solves(
        &self,
        active: Seq<Pos>,
        b: int,
        owned: Rect,
        loaded: Seq<Pos>,
    ) -> bool {
        &&& self.partitions(active)
        &&& self.joins_within(2 * b)
        &&& self.joins_only_linked(active, 2 * b)
        &&& self.footprints_exact(b, owned, loaded)
        &&& disjoint(self.footprint@)
        &&& self.numbered_by_smallest()
        &&& all_sorted(self.active@)
        &&& all_sorted(self.footprint@)
    }

    /// Every active chunk is in exactly one island, and islands contain nothing else.
    pub open spec fn partitions(&self, active: Seq<Pos>) -> bool {
        &&& forall|c: Pos| #[trigger] active.contains(c) <==> exists|k: int| has(self.active@, k, c)
        &&& disjoint(self.active@)
    }

    /// Active chunks within `d` of each other share an island.
    pub open spec fn joins_within(&self, d: int) -> bool {
        forall|j: int, k: int, a: Pos, b: Pos| #[trigger]
            has(self.active@, j, a) && #[trigger] has(self.active@, k, b) && near(a, b, d) ==> j
                == k
    }

    /// Chunks share an island only if a chain of active chunks with steps of at most `d`
    /// links them.
    pub open spec fn joins_only_linked(&self, active: Seq<Pos>, d: int) -> bool {
        forall|k: int, a: Pos, b: Pos| #[trigger]
            has(self.active@, k, a) && #[trigger] has(self.active@, k, b) ==> linked(
                active,
                d,
                a,
                b,
            )
    }

    /// Each footprint is exactly the owned, loaded chunks within `b` of one of the island's
    /// active chunks.
    pub open spec fn footprints_exact(&self, b: int, owned: Rect, loaded: Seq<Pos>) -> bool {
        &&& self.footprint.len() == self.active.len()
        &&& forall|k: int, c: Pos|
            0 <= k < self.active.len() ==> (#[trigger] has(self.footprint@, k, c) <==> {
                &&& loaded.contains(c)
                &&& owned.has(c.x as int, c.z as int)
                &&& exists|a: Pos| #[trigger] has(self.active@, k, a) && near(a, c, b)
            })
    }

    /// No island is empty, and islands are numbered by their smallest active chunk, which comes
    /// first because the lists are sorted.
    pub open spec fn numbered_by_smallest(&self) -> bool {
        &&& forall|k: int| 0 <= k < self.active.len() ==> (#[trigger] self.active[k]@).len() > 0
        &&& forall|j: int, k: int|
            0 <= j < k < self.active.len() ==> before(
                #[trigger] self.active[j]@[0],
                #[trigger] self.active[k]@[0],
            )
    }
}

/// Why no islands could be built.
#[derive(Clone, Copy)]
pub enum Invalid {
    NegativeBuffer,
    /// Island numbers and chunk indices are `u32`.
    TooManyActive,
    ActiveNotSorted,
    LoadedNotSorted,
}

impl Invalid {
    pub open spec fn describes(self, active: Seq<Pos>, b: int, loaded: Seq<Pos>) -> bool {
        match self {
            Invalid::NegativeBuffer => b < 0,
            Invalid::TooManyActive => active.len() >= u32::MAX,
            Invalid::ActiveNotSorted => !sorted(active),
            Invalid::LoadedNotSorted => !sorted(loaded),
        }
    }
}

/// Buffers kept between calls so that a warmed-up `build` does not allocate.
#[derive(Default)]
pub struct Scratch {
    parent: Vec<u32>,
    island_of_active: Vec<u32>,
    island_of_loaded: Vec<u32>,
    spare: Vec<Vec<Pos>>,
}

/// Splits `active` into islands with buffer distance `b`. On error `out` is unchanged.
pub fn build(
    active: &[Pos],
    b: i32,
    owned: Rect,
    loaded: &[Pos],
    scratch: &mut Scratch,
    out: &mut Islands,
) -> (r: Result<(), Invalid>)
    ensures
        r is Ok <==> 0 <= b && active@.len() < u32::MAX && sorted(active@) && sorted(loaded@),
        r matches Err(e) ==> e.describes(active@, b as int, loaded@) && *final(out) == *old(out),
        r is Ok ==> final(out).solves(active@, b as int, owned, loaded@),
{
    if b < 0 {
        return Err(Invalid::NegativeBuffer);
    }
    if active.len() >= u32::MAX as usize {
        return Err(Invalid::TooManyActive);
    }
    if !is_sorted(active) {
        return Err(Invalid::ActiveNotSorted);
    }
    if !is_sorted(loaded) {
        return Err(Invalid::LoadedNotSorted);
    }
    reset(&mut scratch.parent, active.len());
    join_near(active, 2 * b as i64, &mut scratch.parent);
    let count = number(&scratch.parent, &mut scratch.island_of_active);
    claim(
        active,
        &scratch.island_of_active,
        b as i64,
        owned,
        loaded,
        &mut scratch.island_of_loaded,
    );
    distribute(active, &scratch.island_of_active, count, &mut out.active, &mut scratch.spare);
    distribute(loaded, &scratch.island_of_loaded, count, &mut out.footprint, &mut scratch.spare);
    proof {
        let (p, of_active, of_loaded) = (
            scratch.parent@,
            scratch.island_of_active@,
            scratch.island_of_loaded@,
        );
        lemma_distributed(active@, of_active, out.active@);
        lemma_distributed(loaded@, of_loaded, out.footprint@);
        lemma_partitions(active@, of_active, *out);
        lemma_labels_join(active@, 2 * b, p, of_active, count as int);
        lemma_joins(active@, 2 * b, p, of_active, count as int, *out);
        lemma_numbered(active@, p, of_active, count as int, *out);
        lemma_footprints(active@, of_active, b as int, owned, loaded@, of_loaded, *out);
    }
    Ok(())
}

fn is_sorted(s: &[Pos]) -> (r: bool)
    ensures
        r == sorted(s@),
{
    let mut i = 1;
    while i < s.len()
        invariant
            1 <= i,
            i <= s.len() || s.len() == 0,
            forall|j: int, k: int|
                0 <= j < k < i && k < s.len() ==> before(#[trigger] s[j], #[trigger] s[k]),
        decreases s.len() - i,
    {
        let (a, b) = (s[i - 1], s[i]);
        if !(a.x < b.x || (a.x == b.x && a.z < b.z)) {
            assert(!before(s[i - 1], s[i as int]));
            return false;
        }
        assert forall|j: int| 0 <= j < i implies before(#[trigger] s[j], s[i as int]) by {
            if j < i - 1 {
                assert(before(s[j], s[i - 1]));
            }
        }
        i += 1;
    }
    true
}

spec fn below(p: Pos, x: int, z: int) -> bool {
    p.x < x || (p.x == x && p.z < z)
}

/// Moves a cursor forward to the first chunk that is not before `(x, z)`.
fn seek(active: &[Pos], from: usize, x: i64, z: i64) -> (at: usize)
    requires
        sorted(active@),
        from <= active.len(),
        forall|j: int| 0 <= j < from ==> below(#[trigger] active[j], x as int, z as int),
    ensures
        from <= at <= active.len(),
        forall|j: int| 0 <= j < at ==> below(#[trigger] active[j], x as int, z as int),
        forall|j: int| at <= j < active.len() ==> !below(#[trigger] active[j], x as int, z as int),
{
    let mut at = from;
    while at < active.len() && ((active[at].x as i64) < x || (active[at].x as i64 == x && (
    active[at].z as i64) < z))
        invariant
            from <= at <= active.len(),
            forall|j: int| 0 <= j < at ==> below(#[trigger] active[j], x as int, z as int),
        decreases active.len() - at,
    {
        at += 1;
    }
    assert forall|j: int| at <= j < active.len() implies !below(
        #[trigger] active[j],
        x as int,
        z as int,
    ) by {
        if at < j {
            assert(before(active[at as int], active[j]));
        }
    }
    at
}

} // verus!
