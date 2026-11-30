use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct Filters {
    pub tags: Rc<RefCell<Vec<String>>>,
    pub sort: String,
    pub tag: Option<String>,
}

thread_local! {
    pub static DEFAULT_FILTERS: Filters = Filters {
        tags: Rc::new(RefCell::new(Vec::new())),
        sort: "relevance".to_string(),
        tag: None,
    };
}

pub fn filters_for(tag: Option<&str>) -> Filters {
    DEFAULT_FILTERS.with(|defaults| {
        let mut filters = defaults.clone();
        filters.tag = tag.map(str::to_string);
        filters
    })
}

pub fn add_tag(filters: Filters, tag: &str) -> Filters {
    filters.tags.borrow_mut().push(tag.to_string());
    filters
}
