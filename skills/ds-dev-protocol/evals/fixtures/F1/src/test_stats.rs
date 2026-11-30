mod stats;
mod users;

use stats::{average_score, profile_summary};
use users::{new_user, record_score};

#[test]
fn average_of_three_scores() {
    assert_eq!(average_score(&[80, 90, 100]), 90);
}

#[test]
fn summary_for_two_quizzes() {
    let mut user = new_user("Ana");
    record_score(&mut user, 70);
    record_score(&mut user, 80);
    let summary = profile_summary(&user);
    assert_eq!(summary.quizzes, 2);
    assert_eq!(summary.average, 75);
}
