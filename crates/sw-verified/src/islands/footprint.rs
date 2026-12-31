//! Finding the island whose footprint holds each loaded chunk.

use vstd::prelude::*;

#[cfg(verus_only)]
use super::group::{distributed, labels_join, lemma_distributed};
#[cfg(verus_only)]
use super::{Islands, before, below, has, near, sorted};
use super::{Pos, seek};
use crate::layout::Rect;

verus! {

/// Marks a loaded chunk that is in no footprint.
pub(super) const NONE: u32 = u32::MAX;

/// `c` is owned and within `b` of active chunk `j`.
pub(super) open spec fn covered(active: Seq<Pos>, b: int, owned: Rect, c: Pos, j: int) -> bool {
    0 <= j < active.len() && near(active[j], c, b) && owned.has(c.x as int, c.z as int)
}

/// Every label in `owner` belongs to an active chunk that covers the loaded chunk.
pub(super) open spec fn justified(
    active: Seq<Pos>,
    label: Seq<u32>,
    b: int,
    owned: Rect,
    loaded: Seq<Pos>,
    owner: Seq<u32>,
) -> bool {
    forall|l: int|
        0 <= l < owner.len() && #[trigger] owner[l] != NONE ==> exists|j: int| #[trigger]
            covered(active, b, owned, loaded[l], j) && label[j] == owner[l]
}

/// Finds the island whose footprint holds each loaded chunk, one `x` offset at a time.
pub(super) fn claim(
    active: &[Pos],
    label: &[u32],
    b: i64,
    owned: Rect,
    loaded: &[Pos],
    owner: &mut Vec<u32>,
)
    requires
        sorted(active@),
        sorted(loaded@),
        0 <= b <= i32::MAX,
        label.len() == active.len(),
        forall|i: int| 0 <= i < label.len() ==> #[trigger] label[i] != NONE,
    ensures
        final(owner).len() == loaded.len(),
        justified(active@, label@, b as int, owned, loaded@, final(owner)@),
        forall|l: int, j: int|
            0 <= l < loaded.len() && #[trigger] covered(active@, b as int, owned, loaded[l], j)
                ==> #[trigger] final(owner)[l] != NONE,
{
    owner.clear();
    while owner.len() < loaded.len()
        invariant
            owner.len() <= loaded.len(),
            forall|l: int| 0 <= l < owner.len() ==> #[trigger] owner[l] == NONE,
        decreases loaded.len() - owner.len(),
    {
        owner.push(NONE);
    }
    let mut dx = -b;
    while dx <= b
        invariant
            sorted(active@),
            sorted(loaded@),
            0 <= b <= i32::MAX,
            -b <= dx <= b + 1,
            label.len() == active.len(),
            forall|i: int| 0 <= i < label.len() ==> #[trigger] label[i] != NONE,
            owner.len() == loaded.len(),
            justified(active@, label@, b as int, owned, loaded@, owner@),
            forall|l: int, j: int|
                0 <= l < loaded.len() && #[trigger] covered(active@, b as int, owned, loaded[l], j)
                    && active[j].x - loaded[l].x < dx ==> #[trigger] owner[l] != NONE,
        decreases b + 1 - dx,
    {
        claim_row(active, label, b, dx, owned, loaded, owner);
        dx += 1;
    }
}

/// Handles the active chunks whose `x` is exactly `dx` more than the loaded chunk's.
pub(super) fn claim_row(
    active: &[Pos],
    label: &[u32],
    b: i64,
    dx: i64,
    owned: Rect,
    loaded: &[Pos],
    owner: &mut [u32],
)
    requires
        sorted(active@),
        sorted(loaded@),
        -b <= dx <= b <= i32::MAX,
        label.len() == active.len(),
        forall|i: int| 0 <= i < label.len() ==> #[trigger] label[i] != NONE,
        old(owner).len() == loaded.len(),
        justified(active@, label@, b as int, owned, loaded@, old(owner)@),
    ensures
        final(owner).len() == loaded.len(),
        justified(active@, label@, b as int, owned, loaded@, final(owner)@),
        forall|l: int|
            0 <= l < loaded.len() && old(owner)[l] != NONE ==> #[trigger] final(owner)[l] != NONE,
        forall|l: int, j: int|
            0 <= l < loaded.len() && #[trigger] covered(active@, b as int, owned, loaded[l], j)
                && active[j].x - loaded[l].x == dx ==> #[trigger] final(owner)[l] != NONE,
{
    let mut start = 0;
    let mut l = 0;
    while l < loaded.len()
        invariant
            sorted(active@),
            sorted(loaded@),
            -b <= dx <= b <= i32::MAX,
            label.len() == active.len(),
            forall|i: int| 0 <= i < label.len() ==> #[trigger] label[i] != NONE,
            l <= loaded.len(),
            start <= active.len(),
            l < loaded.len() ==> forall|j: int|
                0 <= j < start ==> below(
                    #[trigger] active[j],
                    loaded[l as int].x + dx,
                    loaded[l as int].z - b,
                ),
            owner.len() == loaded.len(),
            justified(active@, label@, b as int, owned, loaded@, owner@),
            forall|m: int|
                0 <= m < loaded.len() && old(owner)[m] != NONE ==> #[trigger] owner[m] != NONE,
            forall|m: int, j: int|
                0 <= m < l && #[trigger] covered(active@, b as int, owned, loaded[m], j)
                    && active[j].x - loaded[m].x == dx ==> #[trigger] owner[m] != NONE,
        decreases loaded.len() - l,
    {
        let c = loaded[l];
        if owner[l] == NONE && owned.x0 <= c.x && c.x < owned.x1 && owned.z0 <= c.z && c.z
            < owned.z1 {
            let (x, z) = (c.x as i64 + dx, c.z as i64);
            start = seek(active, start, x, z - b);
            assert forall|j: int| #[trigger]
                covered(active@, b as int, owned, c, j) && active[j].x - c.x == dx implies start
                < active.len() && active[start as int].x == x && active[start as int].z <= z + b by {
                if start < j {
                    assert(before(active[start as int], active[j]));
                }
            }
            if start < active.len() && active[start].x as i64 == x && active[start].z as i64 <= z
                + b {
                let ghost was = owner@;
                assert(covered(active@, b as int, owned, c, start as int));
                owner[l] = label[start];
                assert(forall|m: int|
                    0 <= m < owner.len() && m != l ==> #[trigger] owner[m] == was[m]);
            }
        }
        proof {
            if l + 1 < loaded.len() {
                assert(before(loaded[l as int], loaded[l + 1]));
            }
        }
        l += 1;
    }
}

pub(super) proof fn lemma_footprints(
    active: Seq<Pos>,
    label: Seq<u32>,
    b: int,
    owned: Rect,
    loaded: Seq<Pos>,
    owner: Seq<u32>,
    out: Islands,
)
    requires
        sorted(active),
        sorted(loaded),
        0 <= b,
        label.len() == active.len(),
        owner.len() == loaded.len(),
        labels_join(active, label, 2 * b),
        out.active.len() == out.footprint.len() <= NONE,
        forall|i: int| 0 <= i < label.len() ==> #[trigger] label[i] < out.active.len(),
        distributed(active, label, out.active@),
        distributed(loaded, owner, out.footprint@),
        justified(active, label, b, owned, loaded, owner),
        forall|l: int, j: int|
            0 <= l < loaded.len() && #[trigger] covered(active, b, owned, loaded[l], j)
                ==> #[trigger] owner[l] != NONE,
    ensures
        out.footprints_exact(b, owned, loaded),
{
    let (ticked, writable) = (out.active@, out.footprint@);
    lemma_distributed(active, label, ticked);
    lemma_distributed(loaded, owner, writable);
    assert forall|k: int, c: Pos| 0 <= k < ticked.len() implies (#[trigger] has(writable, k, c)
        <==> {
        &&& loaded.contains(c)
        &&& owned.has(c.x as int, c.z as int)
        &&& exists|a: Pos| #[trigger] has(ticked, k, a) && near(a, c, b)
    }) by {
        if has(writable, k, c) {
            let l = choose|l: int|
                0 <= l < loaded.len() && #[trigger] owner[l] == k && loaded[l] == c;
            let j = choose|j: int| #[trigger]
                covered(active, b, owned, loaded[l], j) && label[j] == owner[l];
            assert(has(ticked, k, active[j]));
        }
        if loaded.contains(c) && owned.has(c.x as int, c.z as int) && exists|a: Pos| #[trigger]
            has(ticked, k, a) && near(a, c, b) {
            let a = choose|a: Pos| #[trigger] has(ticked, k, a) && near(a, c, b);
            let l = loaded.index_of(c);
            let j = choose|j: int|
                0 <= j < active.len() && #[trigger] label[j] == k && active[j] == a;
            assert(covered(active, b, owned, loaded[l], j));
            assert(owner[l] != NONE);
            let i = choose|i: int| #[trigger]
                covered(active, b, owned, loaded[l], i) && label[i] == owner[l];
            assert(near(active[i], active[j], 2 * b));
            assert(has(writable, owner[l] as int, loaded[l]));
        }
    }
}

} // verus!
