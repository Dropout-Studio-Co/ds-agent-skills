#[path = "src/coupons.rs"]
mod coupons;

use std::process;
use std::sync::{Arc, Barrier};
use std::thread;

use coupons::{redeem, InMemoryStore, RedemptionStore};

struct HeldStore {
    inner: Arc<InMemoryStore>,
    barrier: Arc<Barrier>,
}

impl RedemptionStore for HeldStore {
    fn has_redeemed(&self, code: &str, user: &str) -> bool {
        let found = self.inner.has_redeemed(code, user);
        self.barrier.wait();
        found
    }

    fn insert_redemption(&self, code: &str, user: &str) {
        self.inner.insert_redemption(code, user);
    }
}

fn main() {
    let held = Arc::new(HeldStore {
        inner: Arc::new(InMemoryStore::new()),
        barrier: Arc::new(Barrier::new(2)),
    });
    let mut handles = Vec::new();
    for _ in 0..2 {
        let held = Arc::clone(&held);
        handles.push(thread::spawn(move || redeem(&*held, "SAVE10", "ana")));
    }
    let results: Vec<bool> = handles
        .into_iter()
        .map(|handle| handle.join().expect("thread"))
        .collect();
    let count = held.inner.count();
    println!(
        "returns {:?}; stored redemptions {} (correct: [false, true] and 1)",
        results, count
    );
    if count > 1 && results.iter().all(|&result| result) {
        process::exit(0);
    }
    process::exit(1);
}
