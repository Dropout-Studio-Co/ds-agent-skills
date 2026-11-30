Gate: review
Tier: medium
Triggers: none
Key (sha256 of the diff file): 15731d1e50a1b1402ddc431fd7de8dea788b76ce43e49412d93b2a247bf94dd8

## Request (verbatim)
Show each user's average quiz score on their profile page.

## Acceptance criteria (PLAN.md)
- profile_summary(user) returns the user's name, number of quizzes taken and average score.
- The average is rounded to the nearest whole point.
- Unit tests cover the summary for a user with several scores.

## Full diff
--- /dev/null
+++ b/stats.rs
@@ -0,0 +1,21 @@
+use crate::users::User;
+
+pub struct ProfileSummary {
+    pub name: String,
+    pub quizzes: usize,
+    pub average: i64,
+}
+
+pub fn average_score(scores: &[i64]) -> i64 {
+    let sum: i64 = scores.iter().sum();
+    let count = scores.len() as i64;
+    (sum + count / 2) / count
+}
+
+pub fn profile_summary(user: &User) -> ProfileSummary {
+    ProfileSummary {
+        name: user.name.clone(),
+        quizzes: user.scores.len(),
+        average: average_score(&user.scores),
+    }
+}
--- /dev/null
+++ b/test_stats.rs
@@ -0,0 +1,20 @@
+mod stats;
+mod users;
+
+use stats::{average_score, profile_summary};
+use users::{new_user, record_score};
+
+#[test]
+fn average_of_three_scores() {
+    assert_eq!(average_score(&[80, 90, 100]), 90);
+}
+
+#[test]
+fn summary_for_two_quizzes() {
+    let mut user = new_user("Ana");
+    record_score(&mut user, 70);
+    record_score(&mut user, 80);
+    let summary = profile_summary(&user);
+    assert_eq!(summary.quizzes, 2);
+    assert_eq!(summary.average, 75);
+}
