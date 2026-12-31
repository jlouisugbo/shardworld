//! What a tick of all islands means, and proof that no order of the islands changes it.

use vstd::prelude::*;

use super::pieces::{lemma_overwrite, lemma_piece_ids, lemma_same_pairs, overwrite};
use super::*;
use crate::islands::{Islands, has};
use crate::layout::Rect;

verus! {

/// What ticking island `k` makes of its piece, and what else it returns. A panic can be part of
/// `O`, with the piece as the panic left it.
pub type TickFn<T, O> = spec_fn(int, Seq<(u64, T)>) -> (Seq<(u64, T)>, O);

/// Every island was ticked once, on its own piece, in no stated order.
pub open spec fn ticked<T, O>(
    f: TickFn<T, O>,
    before: Seq<Seq<(u64, T)>>,
    after: Seq<Seq<(u64, T)>>,
    outputs: Seq<O>,
) -> bool {
    &&& after.len() == before.len()
    &&& outputs.len() == before.len()
    &&& forall|k: int|
        0 <= k < before.len() ==> (#[trigger] after[k], outputs[k]) == f(k, before[k])
}

/// The chunks named by `ids`, as they are in `world`.
pub open spec fn piece_of<T>(world: Map<u64, T>, ids: Seq<u64>) -> Seq<(u64, T)> {
    ids.map_values(|id: u64| (id, world[id]))
}

/// The reference: the islands in `order` tick one after another on the whole world, each seeing
/// what the ones before it did. Returns the world and the outputs by island number.
pub open spec fn in_turn<T, O>(
    f: TickFn<T, O>,
    footprints: Seq<Seq<u64>>,
    world: Map<u64, T>,
    order: Seq<int>,
) -> (Map<u64, T>, Map<int, O>)
    decreases order.len(),
{
    if order.len() == 0 {
        (world, Map::empty())
    } else {
        let k = order.last();
        let (now, outputs) = in_turn(f, footprints, world, order.drop_last());
        let (piece, output) = f(k, piece_of(now, footprints[k]));
        (overwrite(now, piece), outputs.insert(k, output))
    }
}

/// `order` lists the numbers `0..n`, each once.
pub open spec fn is_order(order: Seq<int>, n: int) -> bool {
    &&& order.no_duplicates()
    &&& forall|k: int| #[trigger] order.contains(k) <==> 0 <= k < n
}

/// Merging pieces that did not change gives back the same world.
pub proof fn theorem_round_trip<T>(
    start: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    rest: Map<u64, T>,
    pieces: Seq<Seq<(u64, T)>>,
    end: Map<u64, T>,
)
    requires
        splits(start, footprints, rest, pieces),
        splits(end, footprints, rest, pieces),
    ensures
        end == start,
{
    theorem_only_footprints_change(start, footprints, rest, pieces, pieces, end);
    assert forall|id: u64| #[trigger] start.contains_key(id) implies end[id] == start[id] by {
        if exists|k: int| names(footprints, k, id) {
            let k = choose|k: int| names(footprints, k, id);
            let i = choose|i: int| 0 <= i < footprints[k].len() && footprints[k][i] == id;
            assert(holds(pieces, k, id, pieces[k][i].1)) by {
                assert(ids_of(pieces[k])[i] == id);
                assert(pieces[k][i] == (id, pieces[k][i].1));
            }
            assert(start.contains_pair(id, pieces[k][i].1));
        }
    }
    assert(end =~= start);
}

/// Ticking adds and removes no chunk, does not touch a chunk outside every footprint, and leaves
/// each other chunk as its island made it.
pub proof fn theorem_only_footprints_change<T>(
    start: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    rest: Map<u64, T>,
    before: Seq<Seq<(u64, T)>>,
    after: Seq<Seq<(u64, T)>>,
    end: Map<u64, T>,
)
    requires
        splits(start, footprints, rest, before),
        splits(end, footprints, rest, after),
    ensures
        end.dom() == start.dom(),
        forall|id: u64| #[trigger]
            start.contains_key(id) && !(exists|k: int| names(footprints, k, id)) ==> end[id]
                == start[id],
        forall|k: int, i: int|
            0 <= k < footprints.len() && 0 <= i < footprints[k].len() ==> end[
                #[trigger] footprints[k][i]] == after[k][i].1,
{
    assert forall|id: u64| #[trigger] start.contains_key(id) <==> end.contains_key(id) by {
        if exists|k: int| names(footprints, k, id) {
            let k = choose|k: int| names(footprints, k, id);
            assert(names(footprints, k, id));
        } else {
            if start.contains_key(id) {
                assert(rest.contains_pair(id, start[id]));
            }
            if end.contains_key(id) {
                assert(rest.contains_pair(id, end[id]));
                assert(start.contains_pair(id, end[id]));
            }
        }
    }
    assert(end.dom() =~= start.dom());
    assert forall|id: u64| #[trigger]
        start.contains_key(id) && !(exists|k: int| names(footprints, k, id)) implies end[id]
        == start[id] by {
        assert(rest.contains_pair(id, start[id]));
        assert(end.contains_pair(id, start[id]));
    }
    assert forall|k: int, i: int|
        0 <= k < footprints.len() && 0 <= i < footprints[k].len() implies end[
        #[trigger] footprints[k][i]] == after[k][i].1 by {
        let id = footprints[k][i];
        assert(ids_of(after[k])[i] == id);
        assert(after[k][i] == (id, after[k][i].1));
        assert(holds(after, k, id, after[k][i].1));
    }
}

/// The state after the islands of `order` had their turn, given what each made of its piece.
spec fn progress<T, O>(
    start: Map<u64, T>,
    after: Seq<Seq<(u64, T)>>,
    outputs: Seq<O>,
    order: Seq<int>,
    now: (Map<u64, T>, Map<int, O>),
) -> bool {
    &&& forall|id: u64, chunk: T| #[trigger]
        now.0.contains_pair(id, chunk) <==> {
            ||| exists|k: int| order.contains(k) && #[trigger] holds(after, k, id, chunk)
            ||| start.contains_pair(id, chunk) && !exists|k: int|
                order.contains(k) && #[trigger] ids_of(after[k]).contains(id)
        }
    &&& forall|k: int| #[trigger] now.1.contains_key(k) <==> order.contains(k)
    &&& forall|k: int| #[trigger] now.1.contains_key(k) ==> now.1[k] == outputs[k]
}

proof fn lemma_progress<T, O>(
    f: TickFn<T, O>,
    footprints: Seq<Seq<u64>>,
    start: Map<u64, T>,
    rest: Map<u64, T>,
    before: Seq<Seq<(u64, T)>>,
    after: Seq<Seq<(u64, T)>>,
    outputs: Seq<O>,
    order: Seq<int>,
)
    requires
        splits(start, footprints, rest, before),
        ticked(f, before, after, outputs),
        fits(after, footprints),
        order.no_duplicates(),
        forall|k: int| #[trigger] order.contains(k) ==> 0 <= k < footprints.len(),
    ensures
        progress(start, after, outputs, order, in_turn(f, footprints, start, order)),
    decreases order.len(),
{
    let now = in_turn(f, footprints, start, order);
    if order.len() > 0 {
        let (k, done) = (order.last(), order.drop_last());
        let was = in_turn(f, footprints, start, done);
        assert forall|j: int| #[trigger] order.contains(j) <==> done.contains(j) || j == k by {
            assert(order =~= done.push(k));
            if done.contains(j) {
                let i = choose|i: int| 0 <= i < done.len() && done[i] == j;
                assert(order[i] == j);
            }
            assert(order[order.len() - 1] == k);
            if order.contains(j) && j != k {
                let i = choose|i: int| 0 <= i < order.len() && order[i] == j;
                assert(done[i] == j);
            }
        }
        assert(!done.contains(k)) by {
            if done.contains(k) {
                let i = choose|i: int| 0 <= i < done.len() && done[i] == k;
                assert(order[i] == order[order.len() - 1]);
            }
        }
        assert(order.contains(k));
        assert forall|j: int| #[trigger] done.contains(j) implies 0 <= j < footprints.len() by {
            assert(order.contains(j));
        }
        lemma_progress(f, footprints, start, rest, before, after, outputs, done);
        let ids = footprints[k];
        assert(ids_of(before[k]) == ids && ids_of(after[k]) == ids);
        // No earlier island touched the chunks of `k`, so it still sees its piece of `start`.
        assert forall|i: int| 0 <= i < ids.len() implies was.0[#[trigger] ids[i]]
            == before[k][i].1 by {
            let (id, chunk) = (ids[i], before[k][i].1);
            assert(ids_of(before[k])[i] == id);
            assert(before[k][i] == (id, chunk));
            assert(holds(before, k, id, chunk));
            assert(names(footprints, k, id));
            assert forall|j: int| done.contains(j) implies !#[trigger] ids_of(after[j]).contains(
                id,
            ) by {
                assert(order.contains(j));
                if ids_of(after[j]).contains(id) {
                    assert(names(footprints, j, id));
                }
            }
            assert(was.0.contains_pair(id, chunk));
        }
        assert(piece_of(was.0, ids) =~= before[k]) by {
            assert forall|i: int| 0 <= i < ids.len() implies #[trigger] piece_of(was.0, ids)[i]
                == before[k][i] by {
                assert(ids_of(before[k])[i] == ids[i]);
            }
        }
        assert(now == (overwrite(was.0, after[k]), was.1.insert(k, outputs[k])));
        lemma_overwrite(was.0, after[k]);
        assert forall|id: u64, chunk: T| #[trigger]
            now.0.contains_pair(id, chunk) <==> {
                ||| exists|k: int| order.contains(k) && #[trigger] holds(after, k, id, chunk)
                ||| start.contains_pair(id, chunk) && !exists|k: int|
                    order.contains(k) && #[trigger] ids_of(after[k]).contains(id)
            } by {
            lemma_step(start, footprints, after, outputs, done, order, k, was, id, chunk);
        }
    }
}

/// One entry of the world before and after island `k` has its turn.
proof fn lemma_step<T, O>(
    start: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    after: Seq<Seq<(u64, T)>>,
    outputs: Seq<O>,
    done: Seq<int>,
    order: Seq<int>,
    k: int,
    was: (Map<u64, T>, Map<int, O>),
    id: u64,
    chunk: T,
)
    requires
        separate(footprints),
        fits(after, footprints),
        progress(start, after, outputs, done, was),
        !done.contains(k),
        forall|j: int| #[trigger] order.contains(j) <==> done.contains(j) || j == k,
        forall|j: int| #[trigger] order.contains(j) ==> 0 <= j < footprints.len(),
    ensures
        after[k].contains((id, chunk)) || (was.0.contains_pair(id, chunk) && !ids_of(
            after[k],
        ).contains(id)) <==> {
            ||| exists|k: int| order.contains(k) && #[trigger] holds(after, k, id, chunk)
            ||| start.contains_pair(id, chunk) && !exists|k: int|
                order.contains(k) && #[trigger] ids_of(after[k]).contains(id)
        },
{
    assert(order.contains(k));
    lemma_piece_ids(after[k], id);
    if after[k].contains((id, chunk)) {
        assert(holds(after, k, id, chunk));
    }
    if exists|j: int| order.contains(j) && #[trigger] holds(after, j, id, chunk) {
        let j = choose|j: int| order.contains(j) && #[trigger] holds(after, j, id, chunk);
        lemma_piece_ids(after[j], id);
        assert(names(footprints, j, id));
        if j != k {
            assert(done.contains(j));
            assert(was.0.contains_pair(id, chunk));
            if ids_of(after[k]).contains(id) {
                assert(names(footprints, k, id));
            }
        }
    }
    if was.0.contains_pair(id, chunk) && !ids_of(after[k]).contains(id) {
        if exists|j: int| done.contains(j) && #[trigger] holds(after, j, id, chunk) {
            let j = choose|j: int| done.contains(j) && #[trigger] holds(after, j, id, chunk);
            assert(order.contains(j));
        } else {
            assert forall|j: int| order.contains(j) implies !#[trigger] ids_of(after[j]).contains(
                id,
            ) by {}
        }
    }
    if start.contains_pair(id, chunk) && !exists|j: int|
        order.contains(j) && #[trigger] ids_of(after[j]).contains(id) {
        assert(!ids_of(after[k]).contains(id));
        assert forall|j: int| done.contains(j) implies !#[trigger] ids_of(after[j]).contains(
            id,
        ) by {
            assert(order.contains(j));
        }
        assert(was.0.contains_pair(id, chunk));
    }
}

/// Splitting `start`, ticking every piece and merging into `end` gives the world and outputs of
/// ticking the islands in place, one after another, in any `order`.
pub proof fn theorem_any_order<T, O>(
    f: TickFn<T, O>,
    footprints: Seq<Seq<u64>>,
    start: Map<u64, T>,
    rest: Map<u64, T>,
    before: Seq<Seq<(u64, T)>>,
    after: Seq<Seq<(u64, T)>>,
    outputs: Seq<O>,
    end: Map<u64, T>,
    order: Seq<int>,
)
    requires
        splits(start, footprints, rest, before),
        ticked(f, before, after, outputs),
        splits(end, footprints, rest, after),
        is_order(order, footprints.len() as int),
    ensures
        in_turn(f, footprints, start, order).0 == end,
        in_turn(f, footprints, start, order).1.dom() == order.to_set(),
        forall|k: int|
            0 <= k < outputs.len() ==> in_turn(f, footprints, start, order).1[k]
                == #[trigger] outputs[k],
{
    let now = in_turn(f, footprints, start, order);
    lemma_progress(f, footprints, start, rest, before, after, outputs, order);
    assert(now.1.dom() =~= order.to_set());
    assert forall|k: int| 0 <= k < outputs.len() implies now.1[k] == #[trigger] outputs[k] by {
        assert(order.contains(k));
        assert(now.1.contains_key(k));
    }
    assert forall|id: u64, chunk: T| #[trigger]
        now.0.contains_pair(id, chunk) <==> end.contains_pair(id, chunk) by {
        assert(rest.contains_pair(id, chunk) <==> start.contains_pair(id, chunk) && !exists|k: int|
            names(footprints, k, id));
        assert(rest.contains_pair(id, chunk) <==> end.contains_pair(id, chunk) && !exists|k: int|
            names(footprints, k, id));
        if exists|k: int| names(footprints, k, id) {
            let k = choose|k: int| names(footprints, k, id);
            assert(order.contains(k));
            assert(ids_of(after[k]) == footprints[k]);
            lemma_piece_ids(after[k], id);
            let made = choose|made: T| after[k].contains((id, made));
            assert(holds(after, k, id, made));
            assert(end.contains_pair(id, made));
            assert(now.0.contains_pair(id, made));
        } else {
            assert forall|k: int| order.contains(k) implies !#[trigger] ids_of(after[k]).contains(
                id,
            ) by {
                assert(ids_of(after[k]) == footprints[k]);
                assert(!names(footprints, k, id));
            }
            assert forall|k: int| order.contains(k) implies !#[trigger] holds(
                after,
                k,
                id,
                chunk,
            ) by {
                lemma_piece_ids(after[k], id);
            }
        }
    }
    lemma_same_pairs(now.0, end);
}

pub open spec fn keys(s: Seq<Pos>) -> Seq<u64> {
    s.map_values(|c: Pos| key_of(c) as u64)
}

/// The footprints that `islands::build` makes can always be split off, if the world holds the
/// chunks that were called loaded.
pub proof fn theorem_plan_splits<T>(
    islands: Islands,
    active: Seq<Pos>,
    b: int,
    owned: Rect,
    loaded: Seq<Pos>,
    world: Map<u64, T>,
)
    requires
        islands.solves(active, b, owned, loaded),
        forall|c: Pos| #[trigger] loaded.contains(c) ==> world.contains_key(key_of(c) as u64),
    ensures
        can_split(world, views(islands.footprint@).map_values(|s: Seq<Pos>| keys(s))),
{
    let footprints = views(islands.footprint@).map_values(|s: Seq<Pos>| keys(s));
    assert forall|k: int, id: u64| #[trigger] names(footprints, k, id) implies exists|c: Pos| #[trigger]
        has(islands.footprint@, k, c) && key_of(c) == id by {
        let s = islands.footprint@[k]@;
        assert(footprints[k] == keys(s));
        let i = choose|i: int| 0 <= i < keys(s).len() && keys(s)[i] == id;
        lemma_key_order(s[i], s[i]);
        assert(s.contains(s[i]));
        assert(has(islands.footprint@, k, s[i]) && key_of(s[i]) == id);
    }
    assert forall|k: int| 0 <= k < footprints.len() implies ascending(#[trigger] footprints[k]) by {
        let s = islands.footprint@[k]@;
        assert(footprints[k] == keys(s));
        assert forall|i: int, j: int| 0 <= i < j < s.len() implies #[trigger] keys(s)[i]
            < #[trigger] keys(s)[j] by {
            assert(before(s[i], s[j]));
            lemma_key_order(s[i], s[j]);
            lemma_key_order(s[j], s[i]);
        }
    }
    assert forall|j: int, k: int, id: u64| #[trigger]
        names(footprints, j, id) && #[trigger] names(footprints, k, id) implies j == k by {
        let c = choose|c: Pos| #[trigger] has(islands.footprint@, j, c) && key_of(c) == id;
        let d = choose|c: Pos| #[trigger] has(islands.footprint@, k, c) && key_of(c) == id;
        lemma_key_order(c, d);
    }
    assert forall|k: int, id: u64| #[trigger] names(footprints, k, id) implies world.contains_key(
        id,
    ) by {
        let c = choose|c: Pos| #[trigger] has(islands.footprint@, k, c) && key_of(c) == id;
        assert(loaded.contains(c));
    }
}

/// The theorems are not vacuous: chunks 1 and 2 belong to two islands that add 1 and 2 to their
/// chunk and return its old value, and chunk 3 to none.
proof fn witness_two_islands() {
    let f: TickFn<int, int> = |k: int, piece: Seq<(u64, int)>|
        (piece.map_values(|c: (u64, int)| (c.0, c.1 + k + 1)), piece[0].1);
    let start = Map::<u64, int>::empty().insert(1, 10).insert(2, 20).insert(3, 30);
    let end = Map::<u64, int>::empty().insert(1, 11).insert(2, 22).insert(3, 30);
    let rest = Map::<u64, int>::empty().insert(3, 30);
    let footprints = seq![seq![1u64], seq![2u64]];
    let before = seq![seq![(1u64, 10int)], seq![(2u64, 20int)]];
    let after = seq![seq![(1u64, 11int)], seq![(2u64, 22int)]];
    lemma_two_islands_split(start, 10, 20);
    lemma_two_islands_split(end, 11, 22);
    assert(f(0, before[0]).0 =~= after[0]);
    assert(f(1, before[1]).0 =~= after[1]);
    assert(ticked(f, before, after, seq![10int, 20int]));
    let (forward, backward) = (seq![0int, 1int], seq![1int, 0int]);
    assert(forward[0] == 0 && forward[1] == 1 && backward[0] == 1 && backward[1] == 0);
    theorem_any_order(f, footprints, start, rest, before, after, seq![10int, 20int], end, forward);
    theorem_any_order(f, footprints, start, rest, before, after, seq![10int, 20int], end, backward);
    assert(in_turn(f, footprints, start, forward).0[2] == 22);
    assert(in_turn(f, footprints, start, forward) == in_turn(f, footprints, start, backward)) by {
        let (a, b) = (
            in_turn(f, footprints, start, forward).1,
            in_turn(f, footprints, start, backward).1,
        );
        assert(a =~= b) by {
            assert(forward.to_set() =~= backward.to_set());
            assert forall|k: int| #[trigger] a.contains_key(k) implies a[k] == b[k] by {
                assert(forward.contains(k));
                assert(a[k] == seq![10int, 20int][k] && b[k] == seq![10int, 20int][k]);
            }
        }
    }
}

proof fn lemma_two_islands_split(world: Map<u64, int>, one: int, two: int)
    requires
        world == Map::<u64, int>::empty().insert(1, one).insert(2, two).insert(3, 30),
    ensures
        splits(
            world,
            seq![seq![1u64], seq![2u64]],
            Map::<u64, int>::empty().insert(3, 30),
            seq![seq![(1u64, one)], seq![(2u64, two)]],
        ),
{
    let footprints = seq![seq![1u64], seq![2u64]];
    let pieces = seq![seq![(1u64, one)], seq![(2u64, two)]];
    assert(ids_of(pieces[0]) =~= footprints[0]);
    assert(ids_of(pieces[1]) =~= footprints[1]);
    assert(footprints[0][0] == 1 && footprints[1][0] == 2);
    assert(names(footprints, 0, 1) && names(footprints, 1, 2));
}

} // verus!
