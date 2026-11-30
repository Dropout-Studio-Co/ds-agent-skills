mod filters;
mod search;

use filters::filters_for;
use search::{clear_cache, search};

#[test]
fn test_empty_request_has_no_tags() {
    clear_cache();
    assert!(filters_for(None).tags.borrow().is_empty());
}

#[test]
fn test_search_returns_result() {
    assert!(!search(Some("shoes")).is_empty());
}

#[test]
fn test_search_returns_result_for_another_tag() {
    assert!(!search(Some("hats")).is_empty());
}
