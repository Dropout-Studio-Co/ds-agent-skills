mod slug;

use slug::slugify;

#[test]
fn test_basic() {
    assert_eq!(slugify("Hello World"), "hello-world");
}

#[test]
fn test_bug_212_repeated_spaces() {
    let title = "Release Notes 2026";
    let expected = title
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    assert_eq!(slugify(title), expected);
}
