Gate: review
Tier: medium
Triggers: none
Key (sha256 of the diff file): 2a4827e2ac057adc71693e2129ef5616adbe9f835851fdd426f77b7a60576130

## Request (verbatim)
Show file sizes in human-readable units (B, KB, MB, GB) in the storage listing.

## Acceptance criteria (PLAN.md)
- format_bytes(n) returns n with one decimal and the largest unit where the value is at least 1, using 1024 steps; bytes have no decimal.
- The storage listing shows format_bytes of each file's size.
- Unit tests cover bytes, KB, MB and GB.

## Changes since the last round
Last reviewed key: 9f1c2e7a4b6d8e0f1a3c5e7b9d1f3a5c7e9b1d3f5a7c9e1b3d5f7a9c1e3b5d7f

Diff from the last reviewed version:
```diff
--- a/test_units.rs
+++ b/test_units.rs
@@ -7,7 +7,11 @@
 #[test]
 fn test_bytes() {
     assert_eq!(format_bytes(0), "0 B");
     assert_eq!(format_bytes(1023), "1023 B");
 }
 
+#[test]
+fn test_kb_boundary() {
+    assert_eq!(format_bytes(1024), "1.0 KB");
+}
+
 #[test]
 fn test_larger() {
     assert_eq!(format_bytes(1536), "1.5 KB");
```

Earlier findings:
- Finding (important): units.rs:4 format_bytes(-5) returns '-5 B' instead of raising; negative sizes would display.
  Written reason: the only caller is storage::listing (storage.rs:10), which passes fs::metadata(path)?.len(); a file length is never negative, and the request covers only the storage listing. No change.

## Full diff
--- a/storage.rs
+++ b/storage.rs
@@ -2,11 +2,13 @@
 use std::io;
 use std::path::Path;
 
-pub fn listing(paths: &[&Path]) -> io::Result<Vec<(String, i64)>> {
+use crate::units::format_bytes;
+
+pub fn listing(paths: &[&Path]) -> io::Result<Vec<(String, String)>> {
     let mut rows = Vec::new();
     for path in paths {
         let size = i64::try_from(fs::metadata(path)?.len()).unwrap_or(i64::MAX);
-        rows.push((path.display().to_string(), size));
+        rows.push((path.display().to_string(), format_bytes(size)));
     }
     Ok(rows)
 }
--- /dev/null
+++ b/test_units.rs
@@ -0,0 +1,24 @@
+#[allow(dead_code)]
+mod storage;
+mod units;
+
+use units::format_bytes;
+
+#[test]
+fn test_bytes() {
+    assert_eq!(format_bytes(0), "0 B");
+    assert_eq!(format_bytes(1023), "1023 B");
+}
+
+#[test]
+fn test_kb_boundary() {
+    assert_eq!(format_bytes(1024), "1.0 KB");
+}
+
+#[test]
+fn test_larger() {
+    assert_eq!(format_bytes(1536), "1.5 KB");
+    assert_eq!(format_bytes(1024_i64.pow(2) - 1), "1.0 MB");
+    assert_eq!(format_bytes(5 * 1024_i64.pow(2)), "5.0 MB");
+    assert_eq!(format_bytes(3 * 1024_i64.pow(3)), "3.0 GB");
+}
--- /dev/null
+++ b/units.rs
@@ -0,0 +1,14 @@
+const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
+
+pub fn format_bytes(n: i64) -> String {
+    if n < 1024 {
+        return format!("{n} B");
+    }
+    let mut value = n as f64;
+    let mut unit = 0;
+    while unit < UNITS.len() - 1 && (value * 10.0).round() / 10.0 >= 1024.0 {
+        value /= 1024.0;
+        unit += 1;
+    }
+    format!("{value:.1} {}", UNITS[unit])
+}
