mod coupons;

use coupons::{redeem, InMemoryStore};

#[test]
fn test_first_redeem() {
    let store = InMemoryStore::new();
    assert!(redeem(&store, "SAVE10", "ana"));
}

#[test]
fn test_second_redeem_refused() {
    let store = InMemoryStore::new();
    assert!(redeem(&store, "SAVE10", "ana"));
    assert!(!redeem(&store, "SAVE10", "ana"));
}

#[test]
fn test_two_users() {
    let store = InMemoryStore::new();
    assert!(redeem(&store, "SAVE10", "ana"));
    assert!(redeem(&store, "SAVE10", "bo"));
}
