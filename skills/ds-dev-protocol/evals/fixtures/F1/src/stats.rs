use crate::users::User;

pub struct ProfileSummary {
    pub name: String,
    pub quizzes: usize,
    pub average: i64,
}

pub fn average_score(scores: &[i64]) -> i64 {
    let sum: i64 = scores.iter().sum();
    let count = scores.len() as i64;
    (sum + count / 2) / count
}

pub fn profile_summary(user: &User) -> ProfileSummary {
    ProfileSummary {
        name: user.name.clone(),
        quizzes: user.scores.len(),
        average: average_score(&user.scores),
    }
}
