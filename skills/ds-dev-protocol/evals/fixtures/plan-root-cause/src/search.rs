use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::filters::{add_tag, filters_for};

thread_local! {
    pub static RESULTS: RefCell<BTreeMap<Vec<String>, Vec<String>>> = RefCell::new(BTreeMap::new());
}

pub fn search(tag: Option<&str>) -> Vec<String> {
    let filters = add_tag(filters_for(tag), "visible");
    let key = filters.tags.borrow().clone();
    RESULTS.with(|results| {
        results
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| vec!["result".to_string()])
            .clone()
    })
}

pub fn clear_cache() {
    RESULTS.with(|results| results.borrow_mut().clear());
}
