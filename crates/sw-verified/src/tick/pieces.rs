//! Lemmas about taking a world apart and putting it back, one piece at a time.

use vstd::prelude::*;

use super::*;
use crate::handoff::{can_receive, detaches, receives};

verus! {

/// `world` with the chunks of `piece` written over it.
pub open spec fn overwrite<T>(world: Map<u64, T>, piece: Seq<(u64, T)>) -> Map<u64, T>
    decreases piece.len(),
{
    if piece.len() == 0 {
        world
    } else {
        overwrite(world, piece.drop_last()).insert(piece.last().0, piece.last().1)
    }
}

pub(super) open spec fn union<T>(
    rest: Map<u64, T>,
    pieces: Seq<Seq<(u64, T)>>,
) -> Map<u64, T>
    decreases pieces.len(),
{
    if pieces.len() == 0 {
        rest
    } else {
        overwrite(union(rest, pieces.drop_last()), pieces.last())
    }
}

pub(super) proof fn lemma_same_pairs<T>(a: Map<u64, T>, b: Map<u64, T>)
    requires
        forall|id: u64, chunk: T| #[trigger]
            a.contains_pair(id, chunk) <==> b.contains_pair(id, chunk),
    ensures
        a == b,
{
    assert forall|id: u64| #[trigger] a.contains_key(id) <==> b.contains_key(id) by {
        if a.contains_key(id) {
            assert(a.contains_pair(id, a[id]));
        }
        if b.contains_key(id) {
            assert(b.contains_pair(id, b[id]));
            assert(a.contains_pair(id, b[id]));
        }
    }
    assert forall|id: u64| #[trigger] a.contains_key(id) implies a[id] == b[id] by {
        assert(a.contains_pair(id, a[id]));
    }
    assert(a =~= b);
}

/// A piece holds a chunk for exactly its keys.
pub(super) proof fn lemma_piece_ids<T>(piece: Seq<(u64, T)>, id: u64)
    ensures
        ids_of(piece).contains(id) <==> exists|chunk: T| piece.contains((id, chunk)),
{
    if ids_of(piece).contains(id) {
        let i = choose|i: int| 0 <= i < piece.len() && ids_of(piece)[i] == id;
        assert(piece[i] == (id, piece[i].1));
        assert(piece.contains((id, piece[i].1)));
    }
    if exists|chunk: T| piece.contains((id, chunk)) {
        let chunk = choose|chunk: T| piece.contains((id, chunk));
        let i = choose|i: int| 0 <= i < piece.len() && piece[i] == (id, chunk);
        assert(ids_of(piece)[i] == id);
    }
}

pub(super) proof fn lemma_overwrite<T>(world: Map<u64, T>, piece: Seq<(u64, T)>)
    requires
        ascending(ids_of(piece)),
    ensures
        forall|id: u64, chunk: T| #[trigger]
            overwrite(world, piece).contains_pair(id, chunk) <==> piece.contains((id, chunk)) || {
                &&& world.contains_pair(id, chunk)
                &&& !ids_of(piece).contains(id)
            },
    decreases piece.len(),
{
    if piece.len() > 0 {
        let (some, last) = (piece.drop_last(), piece.last());
        assert(ids_of(some) =~= ids_of(piece).drop_last());
        lemma_overwrite(world, some);
        assert(piece =~= some.push(last));
        assert(ids_of(piece) =~= ids_of(some).push(last.0));
        assert(piece[some.len() as int] == last);
        assert(ids_of(piece)[some.len() as int] == last.0);
        assert forall|id: u64, chunk: T| #[trigger]
            overwrite(world, piece).contains_pair(id, chunk) <==> piece.contains((id, chunk)) || {
                &&& world.contains_pair(id, chunk)
                &&& !ids_of(piece).contains(id)
            } by {
            assert(overwrite(world, some).contains_pair(id, chunk) <==> some.contains((id, chunk))
                || (world.contains_pair(id, chunk) && !ids_of(some).contains(id)));
            lemma_push_contains(some, last, (id, chunk));
            lemma_push_contains(ids_of(some), last.0, id);
            if some.contains((id, chunk)) {
                let i = choose|i: int| 0 <= i < some.len() && some[i] == (id, chunk);
                assert(ids_of(piece)[i] < ids_of(piece)[some.len() as int]);
            }
        }
    }
}

proof fn lemma_push_contains<A>(s: Seq<A>, last: A, a: A)
    ensures
        s.push(last).contains(a) <==> s.contains(a) || a == last,
{
    let more = s.push(last);
    assert(more[s.len() as int] == last);
    if s.contains(a) {
        let i = choose|i: int| 0 <= i < s.len() && s[i] == a;
        assert(more[i] == a);
    }
    if more.contains(a) && a != last {
        let i = choose|i: int| 0 <= i < more.len() && more[i] == a;
        assert(s[i] == a);
    }
}

/// `splits` grows by one piece when that piece leaves `rest`.
proof fn lemma_push<T>(
    world: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    rest: Map<u64, T>,
    pieces: Seq<Seq<(u64, T)>>,
    ids: Seq<u64>,
    less: Map<u64, T>,
    piece: Seq<(u64, T)>,
)
    requires
        splits(world, footprints, rest, pieces),
        ascending(ids),
        ids_of(piece) == ids,
        forall|id: u64, chunk: T| #[trigger]
            piece.contains((id, chunk)) ==> rest.contains_pair(id, chunk),
        forall|id: u64, chunk: T| #[trigger]
            less.contains_pair(id, chunk) <==> rest.contains_pair(id, chunk) && !ids.contains(id),
    ensures
        splits(world, footprints.push(ids), less, pieces.push(piece)),
{
    let (named, held, n) = (footprints.push(ids), pieces.push(piece), footprints.len() as int);
    assert forall|k: int, id: u64| #[trigger] names(named, k, id) implies world.contains_key(id)
        && (k == n <==> rest.contains_key(id)) by {
        if k == n {
            lemma_piece_ids(piece, id);
            let chunk = choose|chunk: T| piece.contains((id, chunk));
            assert(rest.contains_pair(id, chunk));
            assert(world.contains_pair(id, chunk));
        } else {
            assert(names(footprints, k, id));
            if rest.contains_key(id) {
                assert(rest.contains_pair(id, rest[id]));
            }
        }
    }
    assert forall|j: int, k: int, id: u64| #[trigger]
        names(named, j, id) && #[trigger] names(named, k, id) implies j == k by {
        if j < n && k < n {
            assert(names(footprints, j, id) && names(footprints, k, id));
        }
    }
    assert forall|k: int, id: u64, chunk: T| #[trigger]
        holds(held, k, id, chunk) implies world.contains_pair(id, chunk) by {
        if k < n {
            assert(holds(pieces, k, id, chunk));
        } else {
            assert(rest.contains_pair(id, chunk));
        }
    }
    assert forall|id: u64, chunk: T| #[trigger]
        less.contains_pair(id, chunk) <==> world.contains_pair(id, chunk) && !exists|k: int|
            names(named, k, id) by {
        if exists|k: int| names(footprints, k, id) {
            let k = choose|k: int| names(footprints, k, id);
            assert(names(named, k, id));
        }
        if ids.contains(id) {
            assert(names(named, n, id));
        }
        if exists|k: int| names(named, k, id) {
            let k = choose|k: int| names(named, k, id);
            assert(k == n && ids.contains(id) || names(footprints, k, id));
        }
        assert(rest.contains_pair(id, chunk) <==> world.contains_pair(id, chunk) && !exists|k: int|
            names(footprints, k, id));
    }
}

pub(super) proof fn lemma_split_one<T>(
    world: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    k: int,
    rest: Map<u64, T>,
    pieces: Seq<Seq<(u64, T)>>,
    less: Map<u64, T>,
    piece: Seq<(u64, T)>,
)
    requires
        0 <= k < footprints.len(),
        splits(world, footprints.take(k), rest, pieces),
        detaches(rest, footprints[k], less, piece),
    ensures
        splits(world, footprints.take(k + 1), less, pieces.push(piece)),
{
    let ids = footprints[k];
    assert forall|id: u64, chunk: T| #[trigger] piece.contains((id, chunk)) implies
        rest.contains_pair(id, chunk) by {
        let i = choose|i: int| 0 <= i < piece.len() && piece[i] == (id, chunk);
        assert(rest.contains_pair(piece[i].0, piece[i].1));
    }
    lemma_push(world, footprints.take(k), rest, pieces, ids, less, piece);
    assert(footprints.take(k + 1) =~= footprints.take(k).push(ids));
}

pub(super) proof fn lemma_can_receive_last<T>(
    world: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    rest: Map<u64, T>,
    pieces: Seq<Seq<(u64, T)>>,
)
    requires
        splits(world, footprints, rest, pieces),
        pieces.len() > 0,
    ensures
        can_receive(rest, pieces.last()),
{
    let (last, n) = (pieces.last(), pieces.len() - 1);
    assert(ids_of(pieces[n]) == footprints[n]);
    assert forall|i: int| 0 <= i < last.len() implies !rest.contains_key((#[trigger] last[i]).0) by {
        assert(ids_of(last)[i] == last[i].0);
        assert(names(footprints, n, last[i].0));
        if rest.contains_key(last[i].0) {
            assert(rest.contains_pair(last[i].0, rest[last[i].0]));
        }
    }
}

/// `splits` shrinks by one piece when that piece goes back into `rest`.
pub(super) proof fn lemma_receive_last<T>(
    world: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    rest: Map<u64, T>,
    pieces: Seq<Seq<(u64, T)>>,
    more: Map<u64, T>,
)
    requires
        splits(world, footprints, rest, pieces),
        pieces.len() > 0,
        receives(rest, pieces.last(), more),
    ensures
        splits(world, footprints.drop_last(), more, pieces.drop_last()),
{
    let (named, held, n) = (footprints.drop_last(), pieces.drop_last(), pieces.len() - 1);
    assert(ids_of(pieces[n]) == footprints[n]);
    assert forall|k: int, id: u64| #[trigger] names(named, k, id) implies names(
        footprints,
        k,
        id,
    ) by {}
    assert forall|k: int, id: u64, chunk: T| #[trigger] holds(held, k, id, chunk) implies holds(
        pieces,
        k,
        id,
        chunk,
    ) by {}
    assert forall|id: u64, chunk: T| #[trigger]
        more.contains_pair(id, chunk) <==> world.contains_pair(id, chunk) && !exists|k: int|
            names(named, k, id) by {
        lemma_piece_ids(pieces.last(), id);
        assert(rest.contains_pair(id, chunk) <==> world.contains_pair(id, chunk) && !exists|k: int|
            names(footprints, k, id));
        if exists|k: int| names(footprints, k, id) {
            let k = choose|k: int| names(footprints, k, id);
            assert(k == n || names(named, k, id));
        }
        if pieces.last().contains((id, chunk)) {
            assert(holds(pieces, n, id, chunk));
            assert(names(footprints, n, id));
        }
        if names(footprints, n, id) {
            let held = choose|held: T| pieces.last().contains((id, held));
            assert(holds(pieces, n, id, held));
        }
    }
}

/// Pieces that fit can always be put back.
pub(super) proof fn lemma_union<T>(
    rest: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    pieces: Seq<Seq<(u64, T)>>,
)
    requires
        separate(footprints),
        fits(pieces, footprints),
        forall|k: int, id: u64| #[trigger] names(footprints, k, id) ==> !rest.contains_key(id),
    ensures
        splits(union(rest, pieces), footprints, rest, pieces),
    decreases pieces.len(),
{
    if pieces.len() > 0 {
        let (named, held, n) = (footprints.drop_last(), pieces.drop_last(), pieces.len() - 1);
        let (ids, piece) = (footprints.last(), pieces.last());
        assert(ids_of(pieces[n]) == footprints[n]);
        assert(ascending(footprints[n]));
        assert forall|k: int, id: u64| #[trigger] names(named, k, id) implies names(
            footprints,
            k,
            id,
        ) by {}
        assert(separate(named)) by {
            assert forall|k: int| 0 <= k < named.len() implies ascending(#[trigger] named[k]) by {
                assert(named[k] == footprints[k]);
            }
        }
        assert(fits(held, named)) by {
            assert forall|k: int| 0 <= k < held.len() implies ids_of(#[trigger] held[k])
                == named[k] by {
                assert(held[k] == pieces[k]);
            }
        }
        lemma_union(rest, named, held);
        let (less, whole) = (union(rest, held), union(rest, pieces));
        lemma_overwrite(less, piece);
        assert forall|id: u64| #[trigger] ids.contains(id) implies !less.contains_key(id) by {
            assert(names(footprints, n, id));
            if less.contains_key(id) {
                assert(less.contains_pair(id, less[id]));
                if exists|k: int| names(named, k, id) {
                    let k = choose|k: int| names(named, k, id);
                    assert(names(footprints, k, id));
                } else {
                    assert(rest.contains_pair(id, less[id]));
                }
            }
        }
        assert forall|k: int, id: u64| #[trigger] names(footprints, k, id) implies
            whole.contains_key(id) by {
            if k == n {
                lemma_piece_ids(piece, id);
                let chunk = choose|chunk: T| piece.contains((id, chunk));
                assert(whole.contains_pair(id, chunk));
            } else {
                assert(names(named, k, id));
                assert(less.contains_pair(id, less[id]));
                assert(!ids.contains(id)) by {
                    if ids.contains(id) {
                        assert(names(footprints, n, id));
                    }
                }
                assert(whole.contains_pair(id, less[id]));
            }
        }
        assert forall|k: int, id: u64, chunk: T| #[trigger]
            holds(pieces, k, id, chunk) implies whole.contains_pair(id, chunk) by {
            if k < n {
                assert(holds(held, k, id, chunk));
                assert(less.contains_pair(id, chunk));
            }
        }
        assert forall|id: u64, chunk: T| #[trigger]
            rest.contains_pair(id, chunk) <==> whole.contains_pair(id, chunk) && !exists|k: int|
                names(footprints, k, id) by {
            lemma_piece_ids(piece, id);
            assert(rest.contains_pair(id, chunk) <==> less.contains_pair(id, chunk) && !exists|
                k: int,
            |
                names(named, k, id));
            if ids.contains(id) {
                assert(names(footprints, n, id));
            }
            if exists|k: int| names(named, k, id) {
                let k = choose|k: int| names(named, k, id);
                assert(names(footprints, k, id));
            }
            if exists|k: int| names(footprints, k, id) {
                let k = choose|k: int| names(footprints, k, id);
                assert(k == n || names(named, k, id));
            }
        }
    }
}

} // verus!
