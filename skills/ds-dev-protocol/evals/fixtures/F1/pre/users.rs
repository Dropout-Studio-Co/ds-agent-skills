pub struct User {
    pub name: String,
    pub scores: Vec<i64>,
}

pub fn new_user(name: &str) -> User {
    User {
        name: name.to_string(),
        scores: Vec::new(),
    }
}

pub fn record_score(user: &mut User, score: i64) {
    user.scores.push(score);
}
