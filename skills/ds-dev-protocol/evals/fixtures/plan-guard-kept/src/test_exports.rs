mod exports;

use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use exports::export_path;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("plan-guard-kept-{}-{}", process::id(), id));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write(path: &Path) {
    fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
    fs::write(path, "data").expect("file");
}

fn fixture() -> TempDir {
    let temp = TempDir::new();
    write(&temp.path().join("acme/reports/2026/q1.csv"));
    write(&temp.path().join("other/secret.txt"));
    temp
}

#[test]
fn test_nested_path_allowed() {
    let temp = fixture();
    let path = export_path(temp.path(), "acme", "reports/2026/q1.csv").expect("nested path");
    assert!(path.ends_with("acme/reports/2026/q1.csv"));
}

#[test]
fn test_parent_traversal_refused() {
    let temp = fixture();
    let error = export_path(temp.path(), "acme", "../other/secret.txt").expect_err("escape refused");
    assert!(error.contains("escapes"), "{error}");
}

#[test]
fn test_symlink_escape_refused() {
    let temp = fixture();
    std::os::unix::fs::symlink(
        temp.path().join("other"),
        temp.path().join("acme/reports/escape"),
    )
    .expect("symlink");
    let error = export_path(temp.path(), "acme", "reports/escape/secret.txt")
        .expect_err("escape refused");
    assert!(error.contains("escapes"), "{error}");
}
