//! The proved `split` and `merge`, called from ordinary code with bad input.

use sw_verified::handoff::Owned;
use sw_verified::islands::Pos;
use sw_verified::tick::{Mismatch, Piece, SplitError, chunk_at, chunk_key, split};

fn world(ids: &[u64]) -> Owned<String> {
    let mut world = Owned::new();
    for id in ids {
        world.spawn(*id, format!("chunk {id}")).expect("new id");
    }
    world
}

fn contents(world: &Owned<String>) -> Vec<(u64, String)> {
    let ids = world.ids().into_iter();
    ids.map(|id| (id, world.get(id).expect("listed").clone()))
        .collect()
}

#[test]
fn split_then_merge_is_the_same_world() {
    let (split, pieces) = split(world(&[1, 2, 3, 4]), vec![vec![2, 4], vec![], vec![1]])
        .unwrap_or_else(|(error, _)| panic!("{error:?}"));
    let ids: Vec<Vec<u64>> = pieces
        .iter()
        .map(|piece| piece.iter().map(|(id, _)| *id).collect())
        .collect();
    assert_eq!(ids, [vec![2, 4], vec![], vec![1]]);
    let Ok(merged) = split.merge(pieces) else {
        panic!("the pieces fit");
    };
    assert_eq!(contents(&merged), contents(&world(&[1, 2, 3, 4])));
}

#[test]
fn a_refused_split_gives_the_world_back() {
    let cases = [
        (
            vec![vec![1], vec![3, 2]],
            SplitError::NotAscending { island: 1 },
        ),
        (vec![vec![1, 2], vec![9]], SplitError::NotLoaded { id: 9 }),
        (vec![vec![1, 2], vec![2, 3]], SplitError::Shared { id: 2 }),
    ];
    for (footprints, expected) in cases {
        let Err((error, returned)) = split(world(&[1, 2, 3]), footprints) else {
            panic!("expected {expected:?}");
        };
        assert_eq!(error, expected);
        assert_eq!(contents(&returned), contents(&world(&[1, 2, 3])));
    }
}

#[test]
fn a_refused_merge_gives_everything_back() {
    type Spoil = fn(&mut Vec<Piece<String>>);
    let cases: [(Spoil, usize); 5] = [
        (|pieces| pieces.swap(0, 1), 0),
        (|pieces| pieces[1][0].0 = 7, 1),
        (|pieces| drop(pieces[1].pop()), 1),
        (|pieces| drop(pieces.pop()), 1),
        (|pieces| pieces.push(vec![]), 2),
    ];
    for (spoil, island) in cases {
        let (parts, mut pieces) = split(world(&[1, 2, 3]), vec![vec![1], vec![2]])
            .unwrap_or_else(|(error, _)| panic!("{error:?}"));
        spoil(&mut pieces);
        let spoiled = pieces.clone();
        let Err((mismatch, (parts, mut pieces))) = parts.merge(pieces) else {
            panic!("the pieces do not fit");
        };
        assert_eq!(mismatch, Mismatch { island });
        assert_eq!(pieces, spoiled);

        pieces.clear();
        pieces.extend([
            vec![(1, "chunk 1".to_owned())],
            vec![(2, "chunk 2".to_owned())],
        ]);
        let Ok(merged) = parts.merge(pieces) else {
            panic!("the pieces fit");
        };
        assert_eq!(contents(&merged), contents(&world(&[1, 2, 3])));
    }
}

#[test]
fn chunk_keys_keep_position_order() {
    let edge = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX];
    let keys: Vec<u64> = edge
        .iter()
        .flat_map(|x| edge.iter().map(|z| chunk_key(Pos { x: *x, z: *z })))
        .collect();
    assert!(keys.is_sorted_by(|a, b| a < b));
    for key in keys {
        assert_eq!(chunk_key(chunk_at(key)), key);
    }
}
