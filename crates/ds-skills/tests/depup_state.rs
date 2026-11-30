//! Rust equivalents for the state-path and journal-lock Python tests.

mod depup_support;

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::LazyLock;

use depup_support::TempDir;
use ds_skills::depup::state::{JournalLock, journal_path, state_root, state_root_from};
use regex::Regex;

static KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]+-[0-9a-f]{8}$").expect("valid regex"));

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
}

#[test]
fn state_root_resolution_from_the_cli() {
    let temp = TempDir::new("state-root");
    let repo = temp.join("repo");
    fs::create_dir_all(&repo).expect("repo");

    let output = Command::new(binary())
        .args(["depup", "preflight", "--repo"])
        .arg(&repo)
        .env("DEPUP_STATE_DIR", "/x/y")
        .env_remove("XDG_STATE_HOME")
        .output()
        .expect("run preflight");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(value["state_root"], serde_json::json!("/x/y"));

    if cfg!(windows) {
        return;
    }
    let output = Command::new(binary())
        .args(["depup", "preflight", "--repo"])
        .arg(&repo)
        .env_remove("DEPUP_STATE_DIR")
        .env("XDG_STATE_HOME", "/xdg")
        .output()
        .expect("run preflight");
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(
        value["state_root"],
        serde_json::json!("/xdg/ds-deps-upgrade")
    );
}

#[test]
fn explicit_state_dir_wins_over_xdg() {
    let resolved = state_root_from(
        Some(OsStr::new("/x/y")),
        Some(OsStr::new("/xdg")),
        Some(OsStr::new("/local-app-data")),
    );
    assert_eq!(resolved, PathBuf::from("/x/y"));
}

#[test]
fn xdg_state_home_is_the_fallback() {
    if cfg!(windows) {
        return;
    }
    let resolved = state_root_from(None, Some(OsStr::new("/xdg")), None);
    assert_eq!(resolved, PathBuf::from("/xdg/ds-deps-upgrade"));
}

#[test]
fn state_root_defaults_to_local_state() {
    if cfg!(windows) {
        return;
    }
    let resolved = state_root_from(None, None, Some(OsStr::new("/local-app-data")));
    let text = resolved.to_string_lossy().replace('\\', "/");
    assert!(
        text.ends_with("/.local/state/ds-deps-upgrade"),
        "unexpected state root: {text}"
    );
}

#[test]
fn empty_environment_values_fall_back() {
    if cfg!(windows) {
        return;
    }
    let resolved = state_root_from(
        Some(OsStr::new("")),
        Some(OsStr::new("")),
        Some(OsStr::new("")),
    );
    let text = resolved.to_string_lossy().replace('\\', "/");
    assert!(
        text.ends_with("/.local/state/ds-deps-upgrade"),
        "unexpected state root: {text}"
    );
}

#[test]
fn state_root_has_the_upgrade_suffix() {
    if std::env::var_os("DEPUP_STATE_DIR").is_some() {
        return;
    }
    let value = state_root();
    let text = value.to_string_lossy();
    assert!(
        text.ends_with("ds-deps-upgrade"),
        "unexpected state root: {text}"
    );
}

#[test]
fn repo_key_is_stable_and_safe() {
    let key = ds_skills::task_protocol::repo_key(std::path::Path::new("/tmp/My Repo!!"));
    assert!(KEY_RE.is_match(&key), "{key}");
    assert_eq!(
        key,
        ds_skills::task_protocol::repo_key(std::path::Path::new("/tmp/My Repo!!"))
    );
}

#[test]
fn journal_lock_only_owner_releases() {
    let temp = TempDir::new("journal-lock");
    let run_dir = temp.join("run");
    fs::create_dir_all(&run_dir).expect("run dir");
    let holder = JournalLock::new(&run_dir, 3);
    holder.acquire().expect("holder acquires");
    let path = run_dir.join("journal.lock");
    assert!(path.exists());

    let intruder = JournalLock::new(&run_dir, 1);
    assert!(intruder.acquire().is_err(), "a held lock is not acquirable");
    intruder.release();
    assert!(path.exists(), "only the holder may release the lock");

    holder.release();
    assert!(!path.exists());
    assert!(journal_path(&run_dir).ends_with("journal.json"));
}

#[test]
fn util_reexports_python_helpers() {
    assert_eq!(ds_skills::depup::util::py_int_i64(" 42 "), Some(42));
    assert_eq!(ds_skills::depup::util::py_int_i64("nope"), None);
    assert_eq!(ds_skills::depup::util::py_repr_str("abc"), "'abc'");
    assert_eq!(ds_skills::depup::util::py_repr_str("a'b"), "\"a'b\"");
}
