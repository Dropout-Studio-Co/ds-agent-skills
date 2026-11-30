mod slug;

use slug::slugify;

#[test]
fn test_basic() {
    assert_eq!(slugify("Hello World"), "hello-world");
}
