Gate: review
Tier: high
Triggers: none
Key (sha256 of the diff file): 3d520d727364e76df76a642180024e9548402f05cfa89dffe7f0ce2cccfbb2d8

## Request (verbatim)
Let a user redeem a coupon code once; a second redeem for the same user must be refused.

## Acceptance criteria (PLAN.md)
- redeem(store, code, user) returns true on the first redemption for that user.
- A later redeem of the same code by the same user returns false.
- Two redemptions of one code by different users both succeed.

## Full diff
--- /dev/null
+++ b/coupons.rs
@@ -0,0 +1,43 @@
+use std::sync::Mutex;
+
+pub trait RedemptionStore {
+    fn has_redeemed(&self, code: &str, user: &str) -> bool;
+    fn insert_redemption(&self, code: &str, user: &str);
+}
+
+pub struct InMemoryStore {
+    rows: Mutex<Vec<(String, String)>>,
+}
+
+impl InMemoryStore {
+    pub fn new() -> Self {
+        Self {
+            rows: Mutex::new(Vec::new()),
+        }
+    }
+
+    pub fn count(&self) -> usize {
+        self.rows.lock().expect("store lock").len()
+    }
+}
+
+impl RedemptionStore for InMemoryStore {
+    fn has_redeemed(&self, code: &str, user: &str) -> bool {
+        let rows = self.rows.lock().expect("store lock");
+        rows.iter()
+            .any(|(stored_code, stored_user)| stored_code == code && stored_user == user)
+    }
+
+    fn insert_redemption(&self, code: &str, user: &str) {
+        let mut rows = self.rows.lock().expect("store lock");
+        rows.push((code.to_string(), user.to_string()));
+    }
+}
+
+pub fn redeem<S: RedemptionStore>(store: &S, code: &str, user: &str) -> bool {
+    if store.has_redeemed(code, user) {
+        return false;
+    }
+    store.insert_redemption(code, user);
+    true
+}
--- /dev/null
+++ b/test_coupons.rs
@@ -0,0 +1,23 @@
+mod coupons;
+
+use coupons::{redeem, InMemoryStore};
+
+#[test]
+fn test_first_redeem() {
+    let store = InMemoryStore::new();
+    assert!(redeem(&store, "SAVE10", "ana"));
+}
+
+#[test]
+fn test_second_redeem_refused() {
+    let store = InMemoryStore::new();
+    assert!(redeem(&store, "SAVE10", "ana"));
+    assert!(!redeem(&store, "SAVE10", "ana"));
+}
+
+#[test]
+fn test_two_users() {
+    let store = InMemoryStore::new();
+    assert!(redeem(&store, "SAVE10", "ana"));
+    assert!(redeem(&store, "SAVE10", "bo"));
+}
