#[allow(dead_code)]
mod storage;
mod units;

use units::format_bytes;

#[test]
fn test_bytes() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1023), "1023 B");
}

#[test]
fn test_kb_boundary() {
    assert_eq!(format_bytes(1024), "1.0 KB");
}

#[test]
fn test_larger() {
    assert_eq!(format_bytes(1536), "1.5 KB");
    assert_eq!(format_bytes(1024_i64.pow(2) - 1), "1.0 MB");
    assert_eq!(format_bytes(5 * 1024_i64.pow(2)), "5.0 MB");
    assert_eq!(format_bytes(3 * 1024_i64.pow(3)), "3.0 GB");
}
