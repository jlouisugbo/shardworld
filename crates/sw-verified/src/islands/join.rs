//! Joining the active chunks that must share an island.

use vstd::prelude::*;

use super::union_find::union;
#[cfg(verus_only)]
use super::union_find::{forest, merged, root};
use super::{Pos, seek};
#[cfg(verus_only)]
use super::{before, below, is_chain, linked, near, sorted};

verus! {

/// Chunks `i` and `j` are within `d`, and `j` is exactly `dx` further along `x`.
pub(super) open spec fn pair(active: Seq<Pos>, d: int, dx: int, i: int, j: int) -> bool {
    &&& 0 <= i < active.len()
    &&& 0 <= j < active.len()
    &&& near(active[i], active[j], d)
    &&& active[j].x - active[i].x == dx
}

/// Pairs with an `x` offset below `dx` are joined, and so are those with offset `dx` whose first
/// chunk is below `n`.
#[verifier::opaque]
pub(super) open spec fn joined(active: Seq<Pos>, d: int, p: Seq<u32>, dx: int, n: int) -> bool {
    forall|e: int, i: int, j: int| #[trigger]
        pair(active, d, e, i, j) && 0 <= e && (e < dx || (e == dx && i < n)) ==> root(p, i) == root(
            p,
            j,
        )
}

#[verifier::opaque]
pub(super) open spec fn linked_to_root(active: Seq<Pos>, d: int, p: Seq<u32>) -> bool {
    forall|i: int|
        0 <= i < active.len() ==> linked(active, d, active[i], active[#[trigger] root(p, i)])
}

/// Joins all chunks within `d` of each other, one `x` offset at a time.
pub(super) fn join_near(active: &[Pos], d: i64, parent: &mut [u32])
    requires
        sorted(active@),
        active.len() < u32::MAX,
        0 <= d <= 2 * i32::MAX,
        old(parent).len() == active.len(),
        forall|i: int| 0 <= i < active.len() ==> #[trigger] old(parent)[i] == i,
    ensures
        forest(final(parent)@),
        final(parent).len() == active.len(),
        joined(active@, d as int, final(parent)@, d + 1, 0),
        linked_to_root(active@, d as int, final(parent)@),
{
    proof {
        reveal(joined);
        reveal(linked_to_root);
        assert forall|i: int| 0 <= i < active.len() implies linked(
            active@,
            d as int,
            active[i],
            active[#[trigger] root(parent@, i)],
        ) by {
            lemma_linked_near(active@, d as int, i, i);
        }
    }
    let mut dx: i64 = 0;
    while dx <= d
        invariant
            sorted(active@),
            active.len() < u32::MAX,
            0 <= dx <= d + 1,
            d <= 2 * i32::MAX,
            parent.len() == active.len(),
            forest(parent@),
            joined(active@, d as int, parent@, dx as int, 0),
            linked_to_root(active@, d as int, parent@),
        decreases d + 1 - dx,
    {
        let mut start = 0;
        let mut i = 0;
        while i < active.len()
            invariant
                sorted(active@),
                active.len() < u32::MAX,
                0 <= dx <= d <= 2 * i32::MAX,
                i <= active.len(),
                start <= active.len(),
                i < active.len() ==> forall|j: int|
                    0 <= j < start ==> below(
                        #[trigger] active[j],
                        active[i as int].x + dx,
                        active[i as int].z - d,
                    ),
                parent.len() == active.len(),
                forest(parent@),
                joined(active@, d as int, parent@, dx as int, i as int),
                linked_to_root(active@, d as int, parent@),
            decreases active.len() - i,
        {
            start = join_one(active, d, dx, i, start, parent);
            proof {
                if i + 1 < active.len() {
                    assert(before(active[i as int], active[i + 1]));
                }
            }
            i += 1;
        }
        proof {
            reveal(joined);
        }
        dx += 1;
    }
}

/// Joins chunk `i` with every chunk within `d` that is exactly `dx` further along `x`. `from` and
/// the result are cursors to the first candidate.
pub(super) fn join_one(
    active: &[Pos],
    d: i64,
    dx: i64,
    i: usize,
    from: usize,
    parent: &mut [u32],
) -> (start: usize)
    requires
        sorted(active@),
        active.len() < u32::MAX,
        0 <= dx <= d <= 2 * i32::MAX,
        i < active.len(),
        from <= active.len(),
        forall|j: int|
            0 <= j < from ==> below(
                #[trigger] active[j],
                active[i as int].x + dx,
                active[i as int].z - d,
            ),
        old(parent).len() == active.len(),
        forest(old(parent)@),
        joined(active@, d as int, old(parent)@, dx as int, i as int),
        linked_to_root(active@, d as int, old(parent)@),
    ensures
        start <= active.len(),
        forall|j: int|
            0 <= j < start ==> below(
                #[trigger] active[j],
                active[i as int].x + dx,
                active[i as int].z - d,
            ),
        final(parent).len() == active.len(),
        forest(final(parent)@),
        joined(active@, d as int, final(parent)@, dx as int, i + 1),
        linked_to_root(active@, d as int, final(parent)@),
{
    let (x, z) = (active[i].x as i64 + dx, active[i].z as i64);
    let start = seek(active, from, x, z - d);
    let mut j = start;
    while j < active.len() && active[j].x as i64 == x && active[j].z as i64 <= z + d
        invariant
            active.len() < u32::MAX,
            0 <= dx <= d <= 2 * i32::MAX,
            i < active.len(),
            start <= j <= active.len(),
            x == active[i as int].x + dx,
            z == active[i as int].z,
            forall|m: int|
                start <= m < active.len() ==> !below(#[trigger] active[m], x as int, z - d),
            parent.len() == active.len(),
            forest(parent@),
            joined(active@, d as int, parent@, dx as int, i as int),
            linked_to_root(active@, d as int, parent@),
            forall|m: int|
                start <= m < j ==> #[trigger] root(parent@, m) == root(parent@, i as int),
        decreases active.len() - j,
    {
        let ghost p = parent@;
        union(parent, i as u32, j as u32);
        proof {
            assert(!below(active[j as int], x as int, z - d));
            lemma_union_keeps_links(active@, d as int, p, parent@, i as int, j as int);
            reveal(joined);
        }
        j += 1;
    }
    proof {
        assert forall|m: int| #[trigger]
            pair(active@, d as int, dx as int, i as int, m) implies root(parent@, i as int) == root(
            parent@,
            m,
        ) by {
            assert(start <= m);
            if j < m {
                assert(before(active[j as int], active[m]));
            }
        }
        reveal(joined);
    }
    start
}

pub(super) proof fn lemma_union_keeps_links(
    active: Seq<Pos>,
    d: int,
    p: Seq<u32>,
    q: Seq<u32>,
    a: int,
    b: int,
)
    requires
        forest(p),
        p.len() == active.len(),
        0 <= d,
        0 <= a < active.len(),
        0 <= b < active.len(),
        near(active[a], active[b], d),
        linked_to_root(active, d, p),
        merged(p, q, a, b),
    ensures
        linked_to_root(active, d, q),
{
    reveal(linked_to_root);
    let (ra, rb) = (root(p, a), root(p, b));
    lemma_linked_near(active, d, a, b);
    lemma_linked_sym(active, d, active[a], active[ra]);
    lemma_linked_trans(active, d, active[ra], active[a], active[b]);
    lemma_linked_trans(active, d, active[ra], active[b], active[rb]);
    lemma_linked_sym(active, d, active[ra], active[rb]);
    assert forall|i: int| 0 <= i < active.len() implies linked(
        active,
        d,
        active[i],
        active[#[trigger] root(q, i)],
    ) by {
        let ri = root(p, i);
        assert(linked(active, d, active[i], active[ri]));
        if root(q, i) != ri {
            lemma_linked_trans(active, d, active[i], active[ri], active[root(q, i)]);
        }
    }
}

pub(super) proof fn lemma_linked_near(active: Seq<Pos>, d: int, i: int, j: int)
    requires
        0 <= d,
        0 <= i < active.len(),
        0 <= j < active.len(),
        near(active[i], active[j], d),
    ensures
        linked(active, d, active[i], active[j]),
{
    let path = seq![active[i], active[j]];
    assert(is_chain(active, d, path));
    assert(path.last() == active[j]);
}

pub(super) proof fn lemma_linked_sym(active: Seq<Pos>, d: int, a: Pos, b: Pos)
    requires
        linked(active, d, a, b),
    ensures
        linked(active, d, b, a),
{
    let path = choose|path: Seq<Pos>| #[trigger]
        is_chain(active, d, path) && path[0] == a && path.last() == b;
    let back = path.reverse();
    assert forall|i: int, j: int| 0 <= i && j == i + 1 && j < back.len() implies near(
        #[trigger] back[i],
        #[trigger] back[j],
        d,
    ) by {
        assert(near(path[path.len() - 1 - j], path[path.len() - 1 - i], d));
    }
    assert(is_chain(active, d, back));
    assert(back.last() == a);
}

pub(super) proof fn lemma_linked_trans(active: Seq<Pos>, d: int, a: Pos, b: Pos, c: Pos)
    requires
        linked(active, d, a, b),
        linked(active, d, b, c),
    ensures
        linked(active, d, a, c),
{
    let p = choose|path: Seq<Pos>| #[trigger]
        is_chain(active, d, path) && path[0] == a && path.last() == b;
    let q = choose|path: Seq<Pos>| #[trigger]
        is_chain(active, d, path) && path[0] == b && path.last() == c;
    // `b` ends `p` and starts `q`, so it is dropped from `p`.
    let path = p.drop_last() + q;
    let cut = p.len() - 1;
    assert forall|i: int, j: int| 0 <= i && j == i + 1 && j < path.len() implies near(
        #[trigger] path[i],
        #[trigger] path[j],
        d,
    ) by {
        if j <= cut {
            assert(near(p[i], p[j], d));
        } else {
            assert(near(q[i - cut], q[j - cut], d));
        }
    }
    assert(is_chain(active, d, path));
    assert(path[0] == a);
    assert(path.last() == c);
}

} // verus!
