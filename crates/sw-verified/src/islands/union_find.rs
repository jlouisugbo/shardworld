//! Union-find over indices. A parent is never larger than its child, so following parents
//! terminates and the root of a set is its smallest member.

use vstd::prelude::*;

verus! {

pub(super) open spec fn forest(p: Seq<u32>) -> bool {
    forall|i: int| 0 <= i < p.len() ==> #[trigger] p[i] <= i
}

pub(super) open spec fn root(p: Seq<u32>, i: int) -> int
    decreases i,
{
    if 0 <= i < p.len() && p[i] < i {
        root(p, p[i] as int)
    } else {
        i
    }
}

/// `q` is `p` with the sets of `a` and `b` merged.
pub(super) open spec fn merged(p: Seq<u32>, q: Seq<u32>, a: int, b: int) -> bool {
    let (ra, rb) = (root(p, a), root(p, b));
    forall|j: int|
        0 <= j < p.len() ==> #[trigger] root(q, j) == if root(p, j) == ra || root(p, j) == rb {
            if ra < rb {
                ra
            } else {
                rb
            }
        } else {
            root(p, j)
        }
}

pub(super) proof fn lemma_root(p: Seq<u32>, i: int)
    requires
        forest(p),
        0 <= i < p.len(),
    ensures
        0 <= root(p, i) <= i,
        p[root(p, i)] == root(p, i),
        root(p, root(p, i)) == root(p, i),
    decreases i,
{
    if p[i] < i {
        lemma_root(p, p[i] as int);
    }
}

/// Pointing `at` further up its own tree changes no root.
pub(super) proof fn lemma_shortcut(p: Seq<u32>, at: int, to: u32, i: int)
    requires
        forest(p),
        0 <= at < p.len(),
        to < at,
        root(p, to as int) == root(p, at),
        0 <= i < p.len(),
    ensures
        root(p.update(at, to), i) == root(p, i),
    decreases i,
{
    if i == at {
        lemma_shortcut(p, at, to, to as int);
    } else if p[i] < i {
        lemma_shortcut(p, at, to, p[i] as int);
    }
}

/// Pointing the root `hi` at the root `lo` merges their sets.
pub(super) proof fn lemma_link(p: Seq<u32>, hi: int, lo: u32, i: int)
    requires
        forest(p),
        0 <= lo < hi < p.len(),
        p[hi] == hi,
        p[lo as int] == lo,
        0 <= i < p.len(),
    ensures
        root(p.update(hi, lo), i) == if root(p, i) == hi {
            lo as int
        } else {
            root(p, i)
        },
    decreases i,
{
    if i == hi {
        assert(root(p.update(hi, lo), lo as int) == lo);
    } else if p[i] < i {
        lemma_link(p, hi, lo, p[i] as int);
    }
}

pub(super) fn reset(parent: &mut Vec<u32>, n: usize)
    requires
        n < u32::MAX,
    ensures
        final(parent).len() == n,
        forall|i: int| 0 <= i < n ==> #[trigger] final(parent)[i] == i,
{
    parent.clear();
    let mut i = 0;
    while i < n
        invariant
            i <= n < u32::MAX,
            parent.len() == i,
            forall|j: int| 0 <= j < i ==> #[trigger] parent[j] == j,
        decreases n - i,
    {
        parent.push(i as u32);
        i += 1;
    }
}

pub(super) fn find(parent: &mut [u32], i: u32) -> (r: u32)
    requires
        forest(old(parent)@),
        i < old(parent).len(),
    ensures
        forest(final(parent)@),
        final(parent).len() == old(parent).len(),
        r == root(old(parent)@, i as int),
        forall|j: int|
            0 <= j < old(parent).len() ==> #[trigger] root(final(parent)@, j) == root(
                old(parent)@,
                j,
            ),
{
    let mut at = i;
    while parent[at as usize] != at
        invariant
            at < parent.len(),
            forest(parent@),
            parent.len() == old(parent).len(),
            root(parent@, at as int) == root(old(parent)@, i as int),
            forall|j: int|
                0 <= j < parent.len() ==> #[trigger] root(parent@, j) == root(old(parent)@, j),
        decreases at,
    {
        let up = parent[at as usize];
        let upper = parent[up as usize];
        proof {
            assert(parent[at as int] < at && parent[up as int] <= up);
            assert(root(parent@, at as int) == root(parent@, up as int));
            assert(root(parent@, up as int) == root(parent@, upper as int));
            assert forall|j: int| 0 <= j < parent.len() implies #[trigger] root(
                parent@.update(at as int, upper),
                j,
            ) == root(parent@, j) by {
                lemma_shortcut(parent@, at as int, upper, j);
            }
        }
        parent[at as usize] = upper;
        at = upper;
    }
    at
}

pub(super) fn union(parent: &mut [u32], a: u32, b: u32)
    requires
        forest(old(parent)@),
        a < old(parent).len(),
        b < old(parent).len(),
    ensures
        forest(final(parent)@),
        final(parent).len() == old(parent).len(),
        merged(old(parent)@, final(parent)@, a as int, b as int),
{
    // Most neighbours are joined already, and usually this shows it without a search.
    if parent[a as usize] == parent[b as usize] {
        assert(root(parent@, a as int) == root(parent@, parent@[a as int] as int));
        assert(root(parent@, b as int) == root(parent@, parent@[b as int] as int));
        return;
    }
    let ra = find(parent, a);
    let rb = find(parent, b);
    proof {
        lemma_root(old(parent)@, a as int);
        lemma_root(old(parent)@, b as int);
        lemma_root(parent@, a as int);
        lemma_root(parent@, b as int);
    }
    if ra == rb {
        return;
    }
    let (lo, hi) = if ra < rb {
        (ra, rb)
    } else {
        (rb, ra)
    };
    proof {
        assert forall|j: int| 0 <= j < parent.len() implies #[trigger] root(
            parent@.update(hi as int, lo),
            j,
        ) == if root(parent@, j) == hi {
            lo as int
        } else {
            root(parent@, j)
        } by {
            lemma_link(parent@, hi as int, lo, j);
        }
    }
    parent[hi as usize] = lo;
}

} // verus!
