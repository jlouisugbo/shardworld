//! Giving each island its own chunks for a tick, and proof that the order of the islands does not
//! matter.
//!
//! A world is an `Owned` map from `chunk_key` to an opaque chunk. `split` moves the chunks of each
//! footprint out of it into one piece per island. `Split::merge` moves them back. A piece is a
//! plain vector, so parallel ticks need no locks and no `unsafe`.
//!
//! `theorem_any_order` says that splitting, ticking every piece and merging gives the same world
//! and outputs as ticking the islands in place, one after another, in any order. It holds for a
//! tick that is a function `f` of the island number and the island's piece. Real code satisfies
//! this if the closure
//! - is deterministic: no clocks, no thread ids, no iteration over hash maps;
//! - reads nothing that can change during the tick. Shared input is fine while nobody writes it.
//!   Atomics, locks and channels are not;
//! - takes random numbers from the seed, the tick and the island or entity, never from a shared
//!   generator;
//! - keeps the keys of its piece, which `Split::merge` checks.
//!
//! That the closure is such a function, and that the thread pool runs it exactly once on each
//! piece, is assumed. Nothing here says what a tick does to a chunk.

use vstd::prelude::*;

use crate::handoff::{DetachError, Owned};
#[cfg(verus_only)]
use crate::handoff::{ascending, ids_of};
use crate::islands::Pos;
#[cfg(verus_only)]
use crate::islands::before;

#[cfg(verus_only)]
pub mod order;
#[cfg(verus_only)]
mod pieces;

#[cfg(verus_only)]
use pieces::{
    lemma_can_receive_last, lemma_receive_last, lemma_same_pairs, lemma_split_one, lemma_union,
    union,
};

verus! {

/// Orders chunks by `x`, then `z`, as `Pos` does.
pub open spec fn key_of(c: Pos) -> int {
    (c.x + 0x8000_0000) * 0x1_0000_0000 + (c.z + 0x8000_0000)
}

pub fn chunk_key(c: Pos) -> (key: u64)
    ensures
        key == key_of(c),
{
    (c.x as i64 + 0x8000_0000) as u64 * 0x1_0000_0000 + (c.z as i64 + 0x8000_0000) as u64
}

pub fn chunk_at(key: u64) -> (c: Pos)
    ensures
        key_of(c) == key,
{
    Pos {
        x: ((key / 0x1_0000_0000) as i64 - 0x8000_0000) as i32,
        z: ((key % 0x1_0000_0000) as i64 - 0x8000_0000) as i32,
    }
}

pub proof fn lemma_key_order(a: Pos, b: Pos)
    ensures
        0 <= key_of(a) <= u64::MAX,
        key_of(a) < key_of(b) <==> before(a, b),
        key_of(a) == key_of(b) <==> a == b,
{
}

/// The chunks of one island, by ascending key.
pub type Piece<T> = Vec<(u64, T)>;

pub open spec fn views<A>(s: Seq<Vec<A>>) -> Seq<Seq<A>> {
    s.map_values(|v: Vec<A>| v@)
}

/// Footprint `k` names chunk `id`.
pub open spec fn names(footprints: Seq<Seq<u64>>, k: int, id: u64) -> bool {
    0 <= k < footprints.len() && footprints[k].contains(id)
}

pub open spec fn holds<T>(pieces: Seq<Seq<(u64, T)>>, k: int, id: u64, chunk: T) -> bool {
    0 <= k < pieces.len() && pieces[k].contains((id, chunk))
}

/// No chunk is named twice, by one footprint or by two.
pub open spec fn separate(footprints: Seq<Seq<u64>>) -> bool {
    &&& forall|k: int| 0 <= k < footprints.len() ==> ascending(#[trigger] footprints[k])
    &&& forall|j: int, k: int, id: u64| #[trigger]
        names(footprints, j, id) && #[trigger] names(footprints, k, id) ==> j == k
}

pub open spec fn can_split<T>(world: Map<u64, T>, footprints: Seq<Seq<u64>>) -> bool {
    &&& separate(footprints)
    &&& forall|k: int, id: u64| #[trigger] names(footprints, k, id) ==> world.contains_key(id)
}

/// Piece `k` holds one chunk for each key of footprint `k`, in the same order.
pub open spec fn fits<T>(pieces: Seq<Seq<(u64, T)>>, footprints: Seq<Seq<u64>>) -> bool {
    &&& pieces.len() == footprints.len()
    &&& forall|k: int| 0 <= k < pieces.len() ==> ids_of(#[trigger] pieces[k]) == footprints[k]
}

pub open spec fn is_shared(footprints: Seq<Seq<u64>>, id: u64) -> bool {
    exists|j: int, k: int|
        j != k && #[trigger] names(footprints, j, id) && #[trigger] names(footprints, k, id)
}

/// `world` is exactly `rest` and `pieces` put together, and none of them share a chunk. This is
/// the contract of both directions: `split` takes `world` apart, `Split::merge` rebuilds it.
pub open spec fn splits<T>(
    world: Map<u64, T>,
    footprints: Seq<Seq<u64>>,
    rest: Map<u64, T>,
    pieces: Seq<Seq<(u64, T)>>,
) -> bool {
    &&& can_split(world, footprints)
    &&& fits(pieces, footprints)
    &&& forall|k: int, id: u64, chunk: T| #[trigger]
        holds(pieces, k, id, chunk) ==> world.contains_pair(id, chunk)
    &&& forall|id: u64, chunk: T| #[trigger]
        rest.contains_pair(id, chunk) <==> world.contains_pair(id, chunk) && !exists|k: int|
            names(footprints, k, id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitError {
    /// The keys of this footprint must be strictly ascending.
    NotAscending { island: usize },
    /// A footprint names a chunk that is not in the world.
    NotLoaded { id: u64 },
    /// Two footprints name the same chunk.
    Shared { id: u64 },
}

impl SplitError {
    pub open spec fn describes<T>(self, world: Map<u64, T>, footprints: Seq<Seq<u64>>) -> bool {
        match self {
            SplitError::NotAscending { island } => island < footprints.len() && !ascending(
                footprints[island as int],
            ),
            SplitError::NotLoaded { id } => !world.contains_key(id) && exists|k: int|
                names(footprints, k, id),
            SplitError::Shared { id } => is_shared(footprints, id),
        }
    }
}

/// The pieces do not have the keys that `split` gave them. `island` is the first one whose piece
/// is wrong or missing, or the number of islands if there are pieces left over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub island: usize,
}

impl Mismatch {
    pub open spec fn describes<T>(
        self,
        pieces: Seq<Seq<(u64, T)>>,
        footprints: Seq<Seq<u64>>,
    ) -> bool {
        let k = self.island as int;
        &&& fits(pieces.take(k), footprints.take(k))
        &&& k <= pieces.len() && k <= footprints.len()
        &&& k < pieces.len() || k < footprints.len()
        &&& k < pieces.len() && k < footprints.len() ==> ids_of(pieces[k]) != footprints[k]
    }
}

/// A world whose footprints are out in pieces. It is a separate type, so nothing can use it as a
/// whole world before `merge` succeeds.
pub struct Split<T> {
    rest: Owned<T>,
    footprints: Vec<Vec<u64>>,
}

/// A split world and its pieces, by island number.
pub type Parts<T> = (Split<T>, Vec<Piece<T>>);

/// Takes the chunks of every footprint out of `world`. On error the whole world is given back.
pub fn split<T>(world: Owned<T>, footprints: Vec<Vec<u64>>) -> (r: Result<
    Parts<T>,
    (SplitError, Owned<T>),
>)
    ensures
        r is Ok <==> can_split(world@, views(footprints@)),
        match r {
            Ok((split, pieces)) => {
                &&& split.footprints() == views(footprints@)
                &&& splits(world@, split.footprints(), split.rest(), views(pieces@))
            },
            Err((error, returned)) => returned@ == world@ && error.describes(
                world@,
                views(footprints@),
            ),
        },
{
    let ghost all = views(footprints@);
    let mut rest = world;
    let mut pieces: Vec<Piece<T>> = Vec::with_capacity(footprints.len());
    assert(splits(world@, all.take(0), rest@, views(pieces@)));
    while pieces.len() < footprints.len()
        invariant
            all == views(footprints@),
            pieces.len() <= footprints.len(),
            splits(world@, all.take(pieces.len() as int), rest@, views(pieces@)),
        decreases footprints.len() - pieces.len(),
    {
        let k = pieces.len();
        let ghost before = rest@;
        match rest.detach(&footprints[k]) {
            Ok(piece) => {
                proof {
                    lemma_split_one(world@, all, k as int, before, views(pieces@), rest@, piece@);
                    assert(views(pieces@.push(piece)) =~= views(pieces@).push(piece@));
                }
                pieces.push(piece);
            },
            Err(error) => {
                put_back(&mut rest, pieces, Ghost(world@), Ghost(all.take(k as int)));
                proof {
                    assert(all[k as int] == footprints@[k as int]@);
                    if let DetachError::NotOwned(id) = error {
                        assert(names(all, k as int, id));
                        if world@.contains_key(id) {
                            assert(!before.contains_pair(id, world@[id]));
                            let j = choose|j: int| names(all.take(k as int), j, id);
                            assert(names(all, j, id));
                        }
                    }
                }
                let error = explain(&rest, k, error, Ghost(all));
                proof {
                    lemma_describes(error, world@, all);
                }
                return Err((error, rest));
            },
        }
    }
    proof {
        assert(all.take(all.len() as int) =~= all);
        assert forall|k: int, id: u64| #[trigger] names(all, k, id) implies !rest@.contains_key(
            id,
        ) by {
            if rest@.contains_key(id) {
                assert(rest@.contains_pair(id, rest@[id]));
            }
        }
    }
    Ok((Split { rest, footprints }, pieces))
}

/// Tells a chunk that was never loaded from one that an earlier footprint already took.
fn explain<T>(
    world: &Owned<T>,
    island: usize,
    error: DetachError,
    Ghost(footprints): Ghost<Seq<Seq<u64>>>,
) -> (r: SplitError)
    requires
        island < footprints.len(),
        match error {
            DetachError::NotAscending => !ascending(footprints[island as int]),
            DetachError::NotOwned(id) => names(footprints, island as int, id) && (
            world@.contains_key(id) ==> is_shared(footprints, id)),
        },
    ensures
        r.describes(world@, footprints),
{
    match error {
        DetachError::NotAscending => SplitError::NotAscending { island },
        DetachError::NotOwned(id) if world.get(id).is_none() => SplitError::NotLoaded { id },
        DetachError::NotOwned(id) => SplitError::Shared { id },
    }
}

proof fn lemma_describes<T>(error: SplitError, world: Map<u64, T>, footprints: Seq<Seq<u64>>)
    requires
        error.describes(world, footprints),
    ensures
        !can_split(world, footprints),
{
}

impl<T> Split<T> {
    #[verifier::type_invariant]
    spec fn inv(self) -> bool {
        &&& separate(views(self.footprints@))
        &&& forall|k: int, id: u64| #[trigger]
            names(views(self.footprints@), k, id) ==> !self.rest@.contains_key(id)
    }

    pub closed spec fn footprints(self) -> Seq<Seq<u64>> {
        views(self.footprints@)
    }

    /// The chunks outside every footprint.
    pub closed spec fn rest(self) -> Map<u64, T> {
        self.rest@
    }

    /// Puts the pieces back, with whatever chunks they hold now. On error nothing is lost: the
    /// split world and all pieces are given back.
    pub fn merge(self, pieces: Vec<Piece<T>>) -> (r: Result<
        Owned<T>,
        (Mismatch, Parts<T>),
    >)
        ensures
            r is Ok <==> fits(views(pieces@), self.footprints()),
            match r {
                Ok(world) => splits(world@, self.footprints(), self.rest(), views(pieces@)),
                Err((mismatch, parts)) => {
                    &&& mismatch.describes(views(pieces@), self.footprints())
                    &&& parts == (self, pieces)
                },
            },
    {
        proof {
            use_type_invariant(&self);
        }
        if let Some(mismatch) = first_misfit(&pieces, &self.footprints) {
            return Err((mismatch, (self, pieces)));
        }
        let ghost whole = union(self.rest@, views(pieces@));
        proof {
            lemma_union(self.rest@, views(self.footprints@), views(pieces@));
        }
        let ghost footprints = views(self.footprints@);
        let mut world = self.rest;
        put_back(&mut world, pieces, Ghost(whole), Ghost(footprints));
        Ok(world)
    }
}

fn first_misfit<T>(pieces: &[Piece<T>], footprints: &[Vec<u64>]) -> (r: Option<Mismatch>)
    ensures
        r is None <==> fits(views(pieces@), views(footprints@)),
        r matches Some(mismatch) ==> mismatch.describes(views(pieces@), views(footprints@)),
{
    let mut k = 0;
    while k < pieces.len() && k < footprints.len()
        invariant
            k <= pieces.len(),
            k <= footprints.len(),
            forall|j: int|
                0 <= j < k ==> ids_of(#[trigger] views(pieces@)[j]) == views(footprints@)[j],
        decreases pieces.len() - k,
    {
        if !has_ids(&pieces[k], &footprints[k]) {
            assert(ids_of(views(pieces@)[k as int]) != views(footprints@)[k as int]);
            return Some(Mismatch { island: k });
        }
        k += 1;
    }
    if pieces.len() == footprints.len() {
        None
    } else {
        Some(Mismatch { island: k })
    }
}

fn has_ids<T>(piece: &[(u64, T)], ids: &[u64]) -> (r: bool)
    ensures
        r <==> ids_of(piece@) == ids@,
{
    if piece.len() != ids.len() {
        assert(ids_of(piece@).len() != ids@.len());
        return false;
    }
    for i in 0..ids.len()
        invariant
            piece.len() == ids.len(),
            forall|j: int| 0 <= j < i ==> (#[trigger] piece[j]).0 == ids[j],
    {
        if piece[i].0 != ids[i] {
            assert(ids_of(piece@)[i as int] != ids@[i as int]);
            return false;
        }
    }
    assert(ids_of(piece@) =~= ids@);
    true
}

/// Adds the pieces to the rest of `whole`, last piece first.
fn put_back<T>(
    world: &mut Owned<T>,
    pieces: Vec<Piece<T>>,
    Ghost(whole): Ghost<Map<u64, T>>,
    Ghost(footprints): Ghost<Seq<Seq<u64>>>,
)
    requires
        splits(whole, footprints, old(world)@, views(pieces@)),
    ensures
        final(world)@ == whole,
{
    let mut pieces = pieces;
    assert(footprints.take(pieces.len() as int) =~= footprints);
    while !pieces.is_empty()
        invariant
            pieces.len() <= footprints.len(),
            splits(whole, footprints.take(pieces.len() as int), world@, views(pieces@)),
        decreases pieces.len(),
    {
        let ghost left = footprints.take(pieces.len() as int);
        let ghost rest = world@;
        let ghost before = views(pieces@);
        proof {
            lemma_can_receive_last(whole, left, rest, before);
        }
        let Some(piece) = pieces.pop() else {
            return vstd::pervasive::unreached();
        };
        assert(piece@ == before.last());
        if world.receive(piece).is_err() {
            vstd::pervasive::unreached::<()>();
        }
        proof {
            lemma_receive_last(whole, left, rest, before, world@);
        }
        assert(before.drop_last() =~= views(pieces@));
        assert(left.drop_last() =~= footprints.take(pieces.len() as int));
    }
    proof {
        lemma_same_pairs(whole, world@);
    }
    assert(world@ == whole);
}

} // verus!
