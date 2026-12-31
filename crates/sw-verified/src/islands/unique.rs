//! The contract of `build` has one solution, so the islands and their numbers depend on nothing
//! but the input.

use vstd::prelude::*;

#[cfg(verus_only)]
use super::{Islands, Pos, all_sorted, before, disjoint, has, is_chain, near, sorted};
#[cfg(verus_only)]
use crate::layout::Rect;

verus! {

pub proof fn lemma_unique(
    active: Seq<Pos>,
    b: int,
    owned: Rect,
    loaded: Seq<Pos>,
    p: Islands,
    q: Islands,
)
    requires
        p.solves(active, b, owned, loaded),
        q.solves(active, b, owned, loaded),
    ensures
        p.active.len() == q.active.len() == p.footprint.len() == q.footprint.len(),
        forall|k: int| 0 <= k < p.active.len() ==> (#[trigger] p.active[k])@ == q.active[k]@,
        forall|k: int| 0 <= k < p.active.len() ==> (#[trigger] p.footprint[k])@ == q.footprint[k]@,
{
    let d = 2 * b;
    let (m, n) = (p.active.len() as int, q.active.len() as int);
    if m <= n {
        lemma_same_active(active, d, p, q, m);
        if m < n {
            lemma_same_island(active, d, q, p, m);
        }
    } else {
        lemma_same_active(active, d, p, q, n);
        lemma_same_island(active, d, p, q, n);
    }
    assert forall|k: int| 0 <= k < m implies (#[trigger] p.footprint[k])@ == q.footprint[k]@ by {
        assert(p.active[k]@ == q.active[k]@);
        assert forall|a: Pos| has(p.active@, k, a) == has(q.active@, k, a) by {}
        assert forall|c: Pos| #[trigger]
            p.footprint[k]@.contains(c) <==> q.footprint[k]@.contains(c) by {
            assert(has(p.footprint@, k, c) == has(q.footprint@, k, c));
        }
        lemma_same_elements(p.footprint[k]@, q.footprint[k]@);
    }
}

/// The part of the contract that concerns active chunks.
spec fn groups(active: Seq<Pos>, d: int, p: Islands) -> bool {
    &&& p.partitions(active)
    &&& p.joins_within(d)
    &&& p.joins_only_linked(active, d)
    &&& p.numbered_by_smallest()
    &&& all_sorted(p.active@)
}

proof fn lemma_same_active(active: Seq<Pos>, d: int, p: Islands, q: Islands, n: int)
    requires
        groups(active, d, p),
        groups(active, d, q),
        0 <= n <= p.active.len(),
        n <= q.active.len(),
    ensures
        forall|k: int| 0 <= k < n ==> (#[trigger] p.active[k])@ == q.active[k]@,
    decreases n,
{
    if n > 0 {
        let k = n - 1;
        lemma_same_active(active, d, p, q, k);
        let i = lemma_same_island(active, d, p, q, k);
        let j = lemma_same_island(active, d, q, p, k);
        if i > k {
            assert(before(q.active[k]@[0], q.active[i]@[0]));
        }
        if j > k {
            assert(before(p.active[k]@[0], p.active[j]@[0]));
        }
    }
}

/// If the first `k` islands agree, then island `k` of `p` is island `k` or a later one of `q`.
proof fn lemma_same_island(active: Seq<Pos>, d: int, p: Islands, q: Islands, k: int) -> (i: int)
    requires
        groups(active, d, p),
        groups(active, d, q),
        0 <= k < p.active.len(),
        k <= q.active.len(),
        forall|h: int| 0 <= h < k ==> (#[trigger] p.active[h])@ == q.active[h]@,
    ensures
        k <= i < q.active.len(),
        p.active[k]@ == q.active[i]@,
{
    let first = p.active[k]@[0];
    assert(has(p.active@, k, first));
    assert(active.contains(first));
    let i = choose|i: int| has(q.active@, i, first);
    if i < k {
        assert(p.active[i]@ == q.active[i]@);
        assert(has(p.active@, i, first));
    }
    assert forall|c: Pos| #[trigger] p.active[k]@.contains(c) implies q.active[i]@.contains(c) by {
        assert(has(p.active@, k, c));
        lemma_stays(active, d, q, i, first, c);
    }
    assert forall|c: Pos| #[trigger] q.active[i]@.contains(c) implies p.active[k]@.contains(c) by {
        assert(has(q.active@, i, c));
        lemma_stays(active, d, p, k, first, c);
    }
    lemma_same_elements(p.active[k]@, q.active[i]@);
    i
}

/// A chain of active chunks never leaves an island.
proof fn lemma_stays(active: Seq<Pos>, d: int, p: Islands, k: int, a: Pos, b: Pos)
    requires
        groups(active, d, p),
        has(p.active@, k, a),
        super::linked(active, d, a, b),
    ensures
        has(p.active@, k, b),
{
    let path = choose|path: Seq<Pos>| #[trigger]
        is_chain(active, d, path) && path[0] == a && path.last() == b;
    lemma_path_stays(active, d, p, k, path, path.len() - 1);
}

proof fn lemma_path_stays(active: Seq<Pos>, d: int, p: Islands, k: int, path: Seq<Pos>, i: int)
    requires
        groups(active, d, p),
        is_chain(active, d, path),
        has(p.active@, k, path[0]),
        0 <= i < path.len(),
    ensures
        has(p.active@, k, path[i]),
    decreases i,
{
    if i > 0 {
        lemma_path_stays(active, d, p, k, path, i - 1);
        assert(near(path[i - 1], path[i], d));
        assert(active.contains(path[i]));
        let j = choose|j: int| has(p.active@, j, path[i]);
        assert(j == k);
    }
}

proof fn lemma_same_elements(s: Seq<Pos>, t: Seq<Pos>)
    requires
        sorted(s),
        sorted(t),
        forall|c: Pos| #[trigger] s.contains(c) ==> t.contains(c),
        forall|c: Pos| #[trigger] t.contains(c) ==> s.contains(c),
    ensures
        s == t,
    decreases s.len(),
{
    if s.len() > 0 {
        assert(s.contains(s.last()));
        assert(t.len() > 0);
    }
    if t.len() > 0 {
        assert(t.contains(t.last()));
        let (i, j) = (t.index_of(s.last()), s.index_of(t.last()));
        assert(t[i] == s.last() && s[j] == t.last());
        if i < t.len() - 1 && j < s.len() - 1 {
            assert(before(t[i], t[t.len() - 1]) && before(s[j], s[s.len() - 1]));
        }
        assert(s.last() == t.last());
        lemma_drop_last(s, t);
        lemma_drop_last(t, s);
        lemma_same_elements(s.drop_last(), t.drop_last());
        assert(s =~= s.drop_last().push(s.last()));
        assert(t =~= t.drop_last().push(t.last()));
    }
    assert(s =~= t);
}

proof fn lemma_drop_last(s: Seq<Pos>, t: Seq<Pos>)
    requires
        sorted(s),
        s.len() > 0,
        t.len() > 0,
        s.last() == t.last(),
        forall|c: Pos| #[trigger] s.contains(c) ==> t.contains(c),
    ensures
        forall|c: Pos| #[trigger] s.drop_last().contains(c) ==> t.drop_last().contains(c),
{
    assert forall|c: Pos| #[trigger] s.drop_last().contains(c) implies t.drop_last().contains(
        c,
    ) by {
        let i = s.drop_last().index_of(c);
        assert(s[i] == c);
        assert(before(s[i], s[s.len() - 1]));
        assert(s.contains(c));
        let j = t.index_of(c);
        assert(t[j] == c && j != t.len() - 1);
        assert(t.drop_last()[j] == c);
    }
}

} // verus!
