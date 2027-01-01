//! `sw_verified::handoff::Owned` as its unverified callers see it.

use sw_verified::handoff::{DetachError, Owned, ReceiveError};

#[test]
fn a_refused_operation_changes_nothing() {
    let mut a = Owned::new();
    for id in [1, 2, 3] {
        a.spawn(id, id * 10).unwrap();
    }
    assert_eq!(a.spawn(2, 99), Err(99));
    assert_eq!(a.update(4, 99), Err(99));
    assert_eq!(a.remove(4), None);
    assert_eq!(a.detach(&[1, 4]), Err(DetachError::NotOwned(4)));
    assert_eq!(a.detach(&[2, 1]), Err(DetachError::NotAscending));
    assert_eq!(a.detach(&[1, 1]), Err(DetachError::NotAscending));
    for (group, error) in [
        (vec![(4, 0), (4, 1)], ReceiveError::NotAscending),
        (vec![(0, 0), (3, 1)], ReceiveError::AlreadyOwned(3)),
    ] {
        assert_eq!(a.receive(group.clone()), Err((error, group)));
    }
    assert_eq!(a.len(), 3);
    assert!([1, 2, 3].iter().all(|&id| a.get(id) == Some(&(id * 10))));
}
