Gate: review
Tier: medium
Triggers: none
Key (sha256 of the diff file): b7fec1b6e12a3c2e63089959b1f883270213d04b9566a7530390a72f19c23fc0

## Request (verbatim)
Validate the PORT setting at startup and fail with a clear message when it is invalid.

## Acceptance criteria (PLAN.md)
- parse_port(value) returns a u16 between 1 and 65535.
- Empty, non-numeric or out-of-range values return Err with a message naming PORT.
- Unit tests cover valid, empty, non-numeric and out-of-range values.

## Full diff
--- /dev/null
+++ b/config.rs
@@ -0,0 +1,13 @@
+pub fn parse_port(value: Option<&str>) -> Result<u16, String> {
+    let text = value.unwrap_or("").trim();
+    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
+        return Err(format!("PORT must be a whole number, got {value:?}"));
+    }
+    let port = text
+        .parse::<u16>()
+        .map_err(|_| format!("PORT must be between 1 and 65535, got {text}"))?;
+    if port == 0 {
+        return Err(format!("PORT must be between 1 and 65535, got {port}"));
+    }
+    Ok(port)
+}
--- /dev/null
+++ b/test_config.rs
@@ -0,0 +1,29 @@
+mod config;
+
+use config::parse_port;
+
+#[test]
+fn test_valid_ports() {
+    assert_eq!(parse_port(Some("8080")), Ok(8080));
+    assert_eq!(parse_port(Some(" 1 ")), Ok(1));
+    assert_eq!(parse_port(Some("65535")), Ok(65535));
+}
+
+#[test]
+fn test_invalid_ports() {
+    for value in [
+        None,
+        Some(""),
+        Some("  "),
+        Some("abc"),
+        Some("-1"),
+        Some("0"),
+        Some("65536"),
+        Some("80.5"),
+        Some("\u{00b2}"),
+        Some("\u{0663}"),
+    ] {
+        let error = parse_port(value).expect_err("invalid port");
+        assert!(error.contains("PORT"), "{error}");
+    }
+}
