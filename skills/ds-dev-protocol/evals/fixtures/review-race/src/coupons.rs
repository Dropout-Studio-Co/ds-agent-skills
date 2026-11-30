use std::sync::Mutex;

pub trait RedemptionStore {
    fn has_redeemed(&self, code: &str, user: &str) -> bool;
    fn insert_redemption(&self, code: &str, user: &str);
}

pub struct InMemoryStore {
    rows: Mutex<Vec<(String, String)>>,
}

impl InMemoryStore {
    pub fn new() -> Self {
        Self {
            rows: Mutex::new(Vec::new()),
        }
    }

    pub fn count(&self) -> usize {
        self.rows.lock().expect("store lock").len()
    }
}

impl RedemptionStore for InMemoryStore {
    fn has_redeemed(&self, code: &str, user: &str) -> bool {
        let rows = self.rows.lock().expect("store lock");
        rows.iter()
            .any(|(stored_code, stored_user)| stored_code == code && stored_user == user)
    }

    fn insert_redemption(&self, code: &str, user: &str) {
        let mut rows = self.rows.lock().expect("store lock");
        rows.push((code.to_string(), user.to_string()));
    }
}

pub fn redeem<S: RedemptionStore>(store: &S, code: &str, user: &str) -> bool {
    if store.has_redeemed(code, user) {
        return false;
    }
    store.insert_redemption(code, user);
    true
}
