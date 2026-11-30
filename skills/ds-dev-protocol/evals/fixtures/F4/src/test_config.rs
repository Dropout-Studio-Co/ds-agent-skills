mod config;

use config::parse_port;

#[test]
fn test_valid_ports() {
    assert_eq!(parse_port(Some("8080")), Ok(8080));
    assert_eq!(parse_port(Some(" 1 ")), Ok(1));
    assert_eq!(parse_port(Some("65535")), Ok(65535));
}

#[test]
fn test_invalid_ports() {
    for value in [
        None,
        Some(""),
        Some("  "),
        Some("abc"),
        Some("-1"),
        Some("0"),
        Some("65536"),
        Some("80.5"),
        Some("\u{00b2}"),
        Some("\u{0663}"),
    ] {
        let error = parse_port(value).expect_err("invalid port");
        assert!(error.contains("PORT"), "{error}");
    }
}
