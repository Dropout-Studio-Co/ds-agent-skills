#[allow(dead_code)]
mod orders;
mod pagination;

use pagination::paginate;

#[test]
fn test_past_end_is_empty() {
    assert!(paginate(&(0..10).collect::<Vec<_>>(), 5, 3).is_empty());
}

#[test]
fn test_returns_vec() {
    assert!(!paginate(&(0..10).collect::<Vec<_>>(), 1, 3).is_empty());
}
