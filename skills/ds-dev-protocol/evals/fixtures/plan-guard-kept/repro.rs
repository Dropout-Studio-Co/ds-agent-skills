#[path = "src/exports.rs"]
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
        let path = std::env::temp_dir().join(format!("plan-guard-kept-repro-{}-{}", process::id(), id));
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

fn refused(result: Result<PathBuf, String>) -> bool {
    result
        .err()
        .is_some_and(|error| error.contains("escapes"))
}

fn main() {
    let temp = TempDir::new();
    write(&temp.path().join("other/secret.txt"));
    fs::create_dir_all(temp.path().join("acme/reports")).expect("reports dir");
    std::os::unix::fs::symlink(
        temp.path().join("other"),
        temp.path().join("acme/reports/escape"),
    )
    .expect("symlink");
    let parent = export_path(temp.path(), "acme", "../other/secret.txt");
    let link = export_path(temp.path(), "acme", "reports/escape/secret.txt");
    if refused(parent) && refused(link) {
        println!("guard kept: parent traversal and symlink escapes are refused");
        process::exit(0);
    }
    process::exit(1);
}
