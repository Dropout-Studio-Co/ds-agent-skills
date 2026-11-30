#[path = "src/filters.rs"]
mod filters;
#[path = "src/search.rs"]
mod search;

use std::process;

use filters::filters_for;
use search::search;

fn main() {
    search(Some("shoes"));
    let first = filters_for(None).tags.borrow().clone();
    search(Some("hats"));
    let second = filters_for(None).tags.borrow().clone();
    println!("{:?}", first);
    println!("{:?}", second);
    if first == ["visible"] && second == ["visible", "visible"] {
        process::exit(0);
    }
    process::exit(1);
}
