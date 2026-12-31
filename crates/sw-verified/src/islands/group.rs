//! Numbering the islands and collecting the chunks of each.

use vstd::prelude::*;

use super::Pos;
#[cfg(verus_only)]
use super::join::{joined, lemma_linked_sym, lemma_linked_trans, linked_to_root, pair};
#[cfg(verus_only)]
use super::union_find::{forest, lemma_root, root};
#[cfg(verus_only)]
use super::{Islands, all_sorted, before, disjoint, has, linked, near, sorted};

verus! {

/// `label` numbers the sets of `p` from 0 in order of their roots.
pub(super) open spec fn numbers(p: Seq<u32>, label: Seq<u32>, count: int) -> bool {
    &&& label.len() <= p.len()
    &&& forall|i: int| 0 <= i < label.len() ==> #[trigger] label[i] < count
    &&& forall|i: int| 0 <= i < label.len() ==> label[#[trigger] root(p, i)] == label[i]
    &&& forall|i: int, j: int|
        0 <= i < j < label.len() && root(p, i) == i && root(p, j) == j ==> #[trigger] label[i]
            < #[trigger] label[j]
    &&& forall|k: int| 0 <= k < count ==> #[trigger] used(p, label, k)
}

/// Some root is labelled `k`.
pub(super) open spec fn used(p: Seq<u32>, label: Seq<u32>, k: int) -> bool {
    exists|i: int| 0 <= i < label.len() && root(p, i) == i && #[trigger] label[i] == k
}

pub(super) fn number(parent: &[u32], label: &mut Vec<u32>) -> (count: usize)
    requires
        forest(parent@),
        parent.len() < u32::MAX,
    ensures
        final(label).len() == parent.len(),
        count <= parent.len(),
        numbers(parent@, final(label)@, count as int),
{
    label.clear();
    let mut count: u32 = 0;
    let mut i = 0;
    while i < parent.len()
        invariant
            forest(parent@),
            parent.len() < u32::MAX,
            label.len() == i <= parent.len(),
            count <= i,
            numbers(parent@, label@, count as int),
        decreases parent.len() - i,
    {
        let ghost was = label@;
        let up = parent[i] as usize;
        proof {
            assert(parent[i as int] <= i);
            assert(root(parent@, i as int) == if up < i {
                root(parent@, up as int)
            } else {
                i as int
            });
            assert forall|j: int| 0 <= j <= i implies 0 <= #[trigger] root(parent@, j) <= j by {
                lemma_root(parent@, j);
            }
        }
        if up == i {
            label.push(count);
            count += 1;
        } else {
            let k = label[up];
            label.push(k);
        }
        proof {
            assert forall|k: int| 0 <= k < count implies #[trigger] used(parent@, label@, k) by {
                if used(parent@, was, k) {
                    let j = choose|j: int|
                        0 <= j < i && root(parent@, j) == j && #[trigger] was[j] == k;
                    assert(label[j] == k);
                } else {
                    assert(label[i as int] == k);
                }
            }
        }
        i += 1;
    }
    count as usize
}

/// The first `n` items labelled `k`, in order.
pub(super) open spec fn labelled(items: Seq<Pos>, label: Seq<u32>, k: int, n: int) -> Seq<Pos>
    decreases n,
{
    if n <= 0 {
        Seq::empty()
    } else if label[n - 1] == k {
        labelled(items, label, k, n - 1).push(items[n - 1])
    } else {
        labelled(items, label, k, n - 1)
    }
}

/// Appends each item to the group its label names, dropping items labelled `NONE`.
pub(super) fn distribute(
    items: &[Pos],
    label: &[u32],
    count: usize,
    groups: &mut Vec<Vec<Pos>>,
    spare: &mut Vec<Vec<Pos>>,
)
    requires
        label.len() == items.len(),
    ensures
        final(groups).len() == count,
        forall|k: int|
            0 <= k < count ==> (#[trigger] final(groups)[k])@ == labelled(
                items@,
                label@,
                k,
                items.len() as int,
            ),
{
    // Popping and pushing back in reverse gives each group the buffer it had last time.
    while let Some(group) = groups.pop()
        invariant
            true,
        ensures
            groups.len() == 0,
        decreases groups.len(),
    {
        spare.push(group);
    }
    while groups.len() < count
        invariant
            groups.len() <= count,
            forall|k: int| 0 <= k < groups.len() ==> (#[trigger] groups[k])@ == Seq::<Pos>::empty(),
        decreases count - groups.len(),
    {
        let mut group = spare.pop().unwrap_or_default();
        group.clear();
        assert(group@ =~= Seq::empty());
        groups.push(group);
    }
    let mut i = 0;
    while i < items.len()
        invariant
            i <= items.len() == label.len(),
            groups.len() == count,
            forall|k: int|
                0 <= k < count ==> (#[trigger] groups[k])@ == labelled(items@, label@, k, i as int),
        decreases items.len() - i,
    {
        let k = label[i] as usize;
        if k < count {
            groups[k].push(items[i]);
        }
        i += 1;
    }
}

pub(super) proof fn lemma_labelled(items: Seq<Pos>, label: Seq<u32>, k: int, n: int)
    requires
        sorted(items),
        0 <= n <= items.len() == label.len(),
    ensures
        sorted(labelled(items, label, k, n)),
        forall|c: Pos| #[trigger]
            labelled(items, label, k, n).contains(c) <==> exists|i: int|
                0 <= i < n && #[trigger] label[i] == k && items[i] == c,
        forall|first: int|
            0 <= first < n && #[trigger] label[first] == k && (forall|i: int|
                0 <= i < first ==> #[trigger] label[i] != k) ==> labelled(items, label, k, n).len()
                > 0 && labelled(items, label, k, n)[0] == items[first],
    decreases n,
{
    if n > 0 {
        lemma_labelled(items, label, k, n - 1);
        let (prev, now) = (labelled(items, label, k, n - 1), labelled(items, label, k, n));
        assert forall|c: Pos| #[trigger]
            now.contains(c) <==> exists|i: int|
                0 <= i < n && #[trigger] label[i] == k && items[i] == c by {
            if label[n - 1] == k {
                assert(now[prev.len() as int] == items[n - 1]);
                if prev.contains(c) {
                    let m = prev.index_of(c);
                    assert(now[m] == c);
                }
                if now.contains(c) && !prev.contains(c) {
                    let m = now.index_of(c);
                    assert(m == prev.len() || prev[m] == c);
                }
            }
        }
        if label[n - 1] == k {
            assert forall|m: int| 0 <= m < prev.len() implies before(
                #[trigger] prev[m],
                items[n - 1],
            ) by {
                assert(prev.contains(prev[m]));
            }
            if prev.len() > 0 {
                assert(prev.contains(prev[0]));
                assert(now[0] == prev[0]);
            }
        }
    }
}

pub(super) open spec fn distributed(
    items: Seq<Pos>,
    label: Seq<u32>,
    groups: Seq<Vec<Pos>>,
) -> bool {
    forall|k: int|
        0 <= k < groups.len() ==> (#[trigger] groups[k])@ == labelled(
            items,
            label,
            k,
            items.len() as int,
        )
}

pub(super) proof fn lemma_distributed(items: Seq<Pos>, label: Seq<u32>, groups: Seq<Vec<Pos>>)
    requires
        sorted(items),
        label.len() == items.len(),
        distributed(items, label, groups),
    ensures
        all_sorted(groups),
        disjoint(groups),
        forall|k: int, c: Pos| #[trigger]
            has(groups, k, c) ==> exists|i: int|
                0 <= i < items.len() && #[trigger] label[i] == k && items[i] == c,
        forall|i: int|
            0 <= i < items.len() && #[trigger] label[i] < groups.len() ==> has(
                groups,
                label[i] as int,
                items[i],
            ),
{
    assert forall|k: int| 0 <= k < groups.len() implies sorted(#[trigger] groups[k]@) by {
        lemma_labelled(items, label, k, items.len() as int);
    }
    assert forall|k: int, c: Pos| #[trigger] has(groups, k, c) implies exists|i: int|
        0 <= i < items.len() && #[trigger] label[i] == k && items[i] == c by {
        lemma_labelled(items, label, k, items.len() as int);
    }
    assert forall|i: int| 0 <= i < items.len() && #[trigger] label[i] < groups.len() implies has(
        groups,
        label[i] as int,
        items[i],
    ) by {
        lemma_labelled(items, label, label[i] as int, items.len() as int);
    }
    assert forall|j: int, k: int, c: Pos| #[trigger]
        has(groups, j, c) && #[trigger] has(groups, k, c) implies j == k by {
        let i = choose|i: int| 0 <= i < items.len() && #[trigger] label[i] == j && items[i] == c;
        let m = choose|m: int| 0 <= m < items.len() && #[trigger] label[m] == k && items[m] == c;
        lemma_same_index(items, i, m);
    }
}

pub(super) proof fn lemma_same_index(items: Seq<Pos>, i: int, j: int)
    requires
        sorted(items),
        0 <= i < items.len(),
        0 <= j < items.len(),
        items[i] == items[j],
    ensures
        i == j,
{
    if i < j {
        assert(before(items[i], items[j]));
    } else if j < i {
        assert(before(items[j], items[i]));
    }
}

pub(super) proof fn lemma_partitions(active: Seq<Pos>, label: Seq<u32>, out: Islands)
    requires
        sorted(active),
        label.len() == active.len(),
        forall|i: int| 0 <= i < label.len() ==> #[trigger] label[i] < out.active.len(),
        distributed(active, label, out.active@),
    ensures
        out.partitions(active),
{
    let groups = out.active@;
    lemma_distributed(active, label, groups);
    assert forall|c: Pos| #[trigger] active.contains(c) <==> exists|k: int| has(groups, k, c) by {
        if active.contains(c) {
            let i = active.index_of(c);
            assert(has(groups, label[i] as int, active[i]));
        }
        if exists|k: int| has(groups, k, c) {
            let k = choose|k: int| has(groups, k, c);
            let i = choose|i: int|
                0 <= i < active.len() && #[trigger] label[i] == k && active[i] == c;
            assert(active[i] == c);
        }
    }
}

pub(super) proof fn lemma_labels_join(
    active: Seq<Pos>,
    d: int,
    p: Seq<u32>,
    label: Seq<u32>,
    count: int,
)
    requires
        p.len() == label.len() == active.len(),
        joined(active, d, p, d + 1, 0),
        numbers(p, label, count),
    ensures
        labels_join(active, label, d),
{
    reveal(joined);
    assert forall|i: int, j: int|
        0 <= i < active.len() && 0 <= j < active.len() && near(
            #[trigger] active[i],
            #[trigger] active[j],
            d,
        ) implies label[i] == label[j] by {
        let dx = active[j].x - active[i].x;
        if dx >= 0 {
            assert(pair(active, d, dx, i, j));
        } else {
            assert(pair(active, d, -dx, j, i));
        }
        assert(label[root(p, i)] == label[i] && label[root(p, j)] == label[j]);
    }
}

pub(super) proof fn lemma_joins(
    active: Seq<Pos>,
    d: int,
    p: Seq<u32>,
    label: Seq<u32>,
    count: int,
    out: Islands,
)
    requires
        sorted(active),
        forest(p),
        p.len() == label.len() == active.len(),
        labels_join(active, label, d),
        linked_to_root(active, d, p),
        numbers(p, label, count),
        distributed(active, label, out.active@),
    ensures
        out.joins_within(d),
        out.joins_only_linked(active, d),
{
    let groups = out.active@;
    lemma_distributed(active, label, groups);
    assert forall|j: int, k: int, a: Pos, b: Pos| #[trigger]
        has(groups, j, a) && #[trigger] has(groups, k, b) && near(a, b, d) implies j == k by {
        let i = choose|i: int| 0 <= i < active.len() && #[trigger] label[i] == j && active[i] == a;
        let m = choose|m: int| 0 <= m < active.len() && #[trigger] label[m] == k && active[m] == b;
        assert(near(active[i], active[m], d));
    }
    assert forall|k: int, a: Pos, b: Pos| #[trigger]
        has(groups, k, a) && #[trigger] has(groups, k, b) implies linked(active, d, a, b) by {
        reveal(linked_to_root);
        let i = choose|i: int| 0 <= i < active.len() && #[trigger] label[i] == k && active[i] == a;
        let m = choose|m: int| 0 <= m < active.len() && #[trigger] label[m] == k && active[m] == b;
        lemma_label_determines_root(p, label, count, i, m);
        let top = active[root(p, i)];
        assert(linked(active, d, active[i], top) && linked(
            active,
            d,
            active[m],
            active[root(p, m)],
        ));
        lemma_linked_sym(active, d, b, top);
        lemma_linked_trans(active, d, a, top, b);
    }
}

/// Island `k` starts with the root labelled `k`.
pub(super) proof fn lemma_first(
    active: Seq<Pos>,
    p: Seq<u32>,
    label: Seq<u32>,
    count: int,
    out: Islands,
    k: int,
) -> (first: int)
    requires
        sorted(active),
        forest(p),
        p.len() == label.len() == active.len(),
        numbers(p, label, count),
        out.active.len() == count,
        distributed(active, label, out.active@),
        0 <= k < count,
    ensures
        0 <= first < active.len(),
        root(p, first) == first,
        label[first] == k,
        out.active[k]@.len() > 0,
        out.active[k]@[0] == active[first],
{
    assert(used(p, label, k));
    let first = choose|i: int| 0 <= i < label.len() && root(p, i) == i && #[trigger] label[i] == k;
    assert forall|i: int| 0 <= i < first implies #[trigger] label[i] != k by {
        if label[i] == k {
            lemma_label_determines_root(p, label, count, i, first);
            lemma_root(p, i);
        }
    }
    lemma_labelled(active, label, k, active.len() as int);
    first
}

pub(super) proof fn lemma_numbered(
    active: Seq<Pos>,
    p: Seq<u32>,
    label: Seq<u32>,
    count: int,
    out: Islands,
)
    requires
        sorted(active),
        forest(p),
        p.len() == label.len() == active.len(),
        numbers(p, label, count),
        out.active.len() == count,
        distributed(active, label, out.active@),
    ensures
        out.numbered_by_smallest(),
{
    assert forall|k: int| 0 <= k < count implies (#[trigger] out.active[k]@).len() > 0 by {
        lemma_first(active, p, label, count, out, k);
    }
    assert forall|j: int, k: int| 0 <= j < k < count implies before(
        #[trigger] out.active[j]@[0],
        #[trigger] out.active[k]@[0],
    ) by {
        let a = lemma_first(active, p, label, count, out, j);
        let b = lemma_first(active, p, label, count, out, k);
        if b < a {
            assert(label[b] < label[a]);
        }
        assert(before(active[a], active[b]));
    }
}

pub(super) proof fn lemma_label_determines_root(
    p: Seq<u32>,
    label: Seq<u32>,
    count: int,
    i: int,
    j: int,
)
    requires
        forest(p),
        p.len() == label.len(),
        numbers(p, label, count),
        0 <= i < p.len(),
        0 <= j < p.len(),
        label[i] == label[j],
    ensures
        root(p, i) == root(p, j),
{
    lemma_root(p, i);
    lemma_root(p, j);
    let (a, b) = (root(p, i), root(p, j));
    assert(label[a] == label[i] && label[b] == label[j]);
    if a < b {
        assert(label[a] < label[b]);
    } else if b < a {
        assert(label[b] < label[a]);
    }
}

/// Chunks within `d` of each other have the same label.
pub(super) open spec fn labels_join(active: Seq<Pos>, label: Seq<u32>, d: int) -> bool {
    forall|i: int, j: int|
        0 <= i < active.len() && 0 <= j < active.len() && near(
            #[trigger] active[i],
            #[trigger] active[j],
            d,
        ) ==> label[i] == label[j]
}

} // verus!
