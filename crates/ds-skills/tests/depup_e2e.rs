//! Offline end-to-end migration test ported from
//! `skills/ds-deps-upgrade/tests/test_e2e_migration.py`.
//!
//! greeter 1.x: `greet(name)` and `farewell(name)`.
//! greeter 2.x: `greet({name})` (throws on a string) and `bye(name)`.
//!
//! The fixture's own tests must fail after the bare version bump, still fail
//! after a partial (wrong) migration, and pass only after the full migration.
//! The test returns early when `npm` or `node` is not on `PATH`.

mod depup_support;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use depup_support::{TempDir, git, git_init, write, write_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const GREETER_V1: &str = "exports.greet = function (name) { return 'Hello, ' + name + '!'; };\n\
exports.farewell = function (name) { return 'Bye, ' + name + '.'; };\n";
const GREETER_V2: &str = "exports.greet = function (opts) {\n  if (typeof opts !== 'object' || opts === null) throw new TypeError('greet() now takes {name}');\n  return 'Hello, ' + opts.name + '!';\n};\nexports.bye = function (name) { return 'Bye, ' + name + '.'; };\n";
const APP_V1: &str = "const { greet, farewell } = require('greeter');\n\
exports.welcome = (n) => greet(n);\nexports.leave = (n) => farewell(n);\n";
const APP_PARTIAL: &str = "const { greet, farewell } = require('greeter');\n\
exports.welcome = (n) => greet({ name: n });\nexports.leave = (n) => farewell(n);\n";
const APP_FULL: &str = "const { greet, bye } = require('greeter');\n\
exports.welcome = (n) => greet({ name: n });\nexports.leave = (n) => bye(n);\n";
const APP_TEST: &str = "const test = require('node:test');\nconst assert = require('node:assert');\n\
const app = require('./index.js');\ntest('welcome', () => assert.strictEqual(app.welcome('Ada'), 'Hello, Ada!'));\n\
test('leave', () => assert.strictEqual(app.leave('Ada'), 'Bye, Ada.'));\n";

fn find_program(program: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let paths = env::var_os("PATH")?;
    for directory in env::split_paths(&paths) {
        let candidate = directory.join(program);
        let executable = fs::metadata(&candidate)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
        if candidate.is_file() && executable {
            return Some(candidate);
        }
    }
    None
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn cli(state: &Path, args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_ds-skills"))
        .arg("depup")
        .args(args)
        .env("DEPUP_STATE_DIR", state)
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00+0000")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00+0000")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("ds-skills depup runs");
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let value = if stdout.trim_start().starts_with('{') || stdout.trim_start().starts_with('[') {
        serde_json::from_str(&stdout)
            .unwrap_or_else(|error| panic!("parse depup {args:?}: {error}\n{stdout}\n{stderr}"))
    } else {
        Value::String(stdout.clone())
    };
    (code, value)
}

fn cli_ok(state: &Path, args: &[&str]) -> Value {
    let (code, value) = cli(state, args);
    assert_eq!(code, 0, "depup {args:?} failed: {value}");
    value
}

fn npm(program: &Path, cache: &Path, args: &[&str], cwd: &Path, check: bool) -> i32 {
    let output = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .env("npm_config_cache", cache)
        .env("npm_config_ignore_scripts", "true")
        .env("npm_config_audit", "false")
        .env("npm_config_fund", "false")
        .env("npm_config_update_notifier", "false")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap_or_else(|error| panic!("npm {args:?}: {error}"));
    let code = output.status.code().unwrap_or(-1);
    if check {
        assert_eq!(
            code,
            0,
            "npm {args:?} failed ({code}): {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    code
}

fn sha256_file(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    format!("{:x}", hasher.finalize())
}

#[test]
fn breaking_upgrade_requires_full_migration() {
    let Some(npm_bin) = find_program("npm") else {
        eprintln!("skipping: npm is not on PATH");
        return;
    };
    if find_program("node").is_none() {
        eprintln!("skipping: node is not on PATH");
        return;
    }

    let temp = TempDir::new("e2e-migration");
    let cache = temp.join("npm-cache");
    let state = temp.join("state");

    let packages = temp.join("pkgsrc");
    let root = temp.join("app");
    let vendor = root.join("vendor");
    fs::create_dir_all(&vendor).expect("vendor dir");
    for (version, body) in [("1.0.0", GREETER_V1), ("2.0.0", GREETER_V2)] {
        let source = packages.join(version);
        write_json(
            &source.join("package.json"),
            &json!({"name": "greeter", "version": version, "main": "index.js"}),
        );
        write(&source.join("index.js"), body);
        npm(
            &npm_bin,
            &cache,
            &["pack", "--pack-destination", &vendor.to_string_lossy()],
            &source,
            true,
        );
    }
    write_json(
        &root.join("package.json"),
        &json!({
            "name": "fixture-app",
            "version": "1.0.0",
            "private": true,
            "scripts": {"test": "node --test test.js"},
            "dependencies": {"greeter": "file:vendor/greeter-1.0.0.tgz"},
        }),
    );
    write(&root.join("index.js"), APP_V1);
    write(&root.join("test.js"), APP_TEST);
    write(&root.join(".gitignore"), "node_modules/\n");
    write(&root.join("README.md"), "fixture\n");
    npm(&npm_bin, &cache, &["install", "--offline"], &root, true);
    git_init(&root);

    let root_text = root.to_string_lossy().into_owned();
    write(&root.join("README.md"), "fixture\nuser edit in progress\n");
    let user_lock = read(&root.join("package-lock.json"));

    let start = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    let run_ref = start["run_ref"].as_str().expect("run_ref").to_string();
    let preserved = start["dirty_files_preserved"]
        .as_array()
        .expect("dirty_files_preserved");
    assert!(
        preserved
            .iter()
            .any(|entry| entry.as_str() == Some("README.md")),
        "dirty README must be preserved: {preserved:?}"
    );
    let run_dir = PathBuf::from(start["run_dir"].as_str().expect("run_dir"));
    let journal_path = PathBuf::from(start["journal"].as_str().expect("journal"));

    let worktree = cli_ok(&state, &["run", "worktree", &run_ref]);
    let work = PathBuf::from(worktree["worktree"].as_str().expect("worktree"));
    let branch = worktree["branch"].as_str().expect("branch").to_string();

    npm(&npm_bin, &cache, &["ci", "--offline"], &work, true);
    assert_eq!(
        npm(&npm_bin, &cache, &["test"], &work, false),
        0,
        "baseline must pass"
    );
    cli_ok(
        &state,
        &[
            "run", "step", &run_ref, "--id", "baseline", "--status", "done",
        ],
    );

    cli_ok(
        &state,
        &[
            "run",
            "step",
            &run_ref,
            "--id",
            "batch-1",
            "--status",
            "running",
            "--dangerous",
        ],
    );
    npm(
        &npm_bin,
        &cache,
        &[
            "install",
            "--offline",
            "greeter@file:vendor/greeter-2.0.0.tgz",
        ],
        &work,
        true,
    );
    assert_ne!(
        npm(&npm_bin, &cache, &["test"], &work, false),
        0,
        "tests must catch the unmigrated breaking change"
    );
    write(&work.join("index.js"), APP_PARTIAL);
    assert_ne!(
        npm(&npm_bin, &cache, &["test"], &work, false),
        0,
        "tests must catch a partial (wrong) migration"
    );
    write(&work.join("index.js"), APP_FULL);
    assert_eq!(
        npm(&npm_bin, &cache, &["test"], &work, false),
        0,
        "full migration passes"
    );

    let lock_after_upgrade = read(&work.join("package-lock.json"));
    fs::remove_dir_all(work.join("node_modules")).expect("remove node_modules");
    npm(&npm_bin, &cache, &["ci", "--offline"], &work, true);
    assert_eq!(
        read(&work.join("package-lock.json")),
        lock_after_upgrade,
        "frozen install must not rewrite the lockfile"
    );
    assert_eq!(npm(&npm_bin, &cache, &["test"], &work, false), 0);
    git(&work, &["add", "-A"]);
    git(
        &work,
        &[
            "commit",
            "-qm",
            "deps: greeter 1.0.0 -> 2.0.0 (greet({name}), farewell -> bye)",
        ],
    );
    cli_ok(
        &state,
        &[
            "run", "step", &run_ref, "--id", "batch-1", "--status", "done",
        ],
    );

    let manifest: Value =
        serde_json::from_str(&read(&work.join("package.json"))).expect("work package.json");
    assert_eq!(
        manifest["dependencies"]["greeter"],
        Value::String("file:vendor/greeter-2.0.0.tgz".to_string())
    );
    let findings = temp.join("findings.json");
    write(
        &run_dir.join("logs/frozen-install.log"),
        "npm ci --offline: passed\n",
    );
    write(
        &run_dir.join("logs/tests.log"),
        "npm test: 2 tests passed\n",
    );
    let status = cli_ok(&state, &["run", "status", &run_ref]);
    let candidate = status["worktree"]["head"].as_str().expect("candidate head");
    let journal: Value = serde_json::from_str(&read(&journal_path)).expect("journal json");
    let run_id = journal["run_id"].as_str().expect("run_id");

    let receipt = |filename: &str, command: &str, artifact: &str| -> String {
        let digest = sha256_file(&run_dir.join(artifact));
        let path = run_dir.join("logs").join(filename);
        write_json(
            &path,
            &json!({
                "run_id": run_id,
                "candidate_head": candidate,
                "kind": "verification",
                "subject": command,
                "result": "pass",
                "reviewer": "test-runner",
                "artifact": artifact,
                "artifact_sha256": digest,
            }),
        );
        format!("logs/{filename}")
    };
    let install_receipt = receipt(
        "frozen-install-evidence.json",
        "npm ci --offline",
        "logs/frozen-install.log",
    );
    let test_receipt = receipt("tests-evidence.json", "npm test", "logs/tests.log");
    write_json(
        &findings,
        &json!({
            "status": "PASS",
            "upgrades": [{"name": "greeter", "from": "1.0.0", "to": "2.0.0", "risk": "high"}],
            "verification": [
                {
                    "check": "frozen install",
                    "command": "npm ci --offline",
                    "result": "pass",
                    "log": "logs/frozen-install.log",
                    "evidence": install_receipt,
                },
                {
                    "check": "tests",
                    "command": "npm test",
                    "result": "pass",
                    "log": "logs/tests.log",
                    "evidence": test_receipt,
                },
            ],
        }),
    );
    for step in ["verify", "review"] {
        cli_ok(
            &state,
            &["run", "step", &run_ref, "--id", step, "--status", "done"],
        );
    }
    let report = cli_ok(
        &state,
        &["report", &run_ref, "--input", &findings.to_string_lossy()],
    );
    assert_eq!(report["status"], Value::String("PASS".to_string()));

    assert_eq!(read(&root.join("package-lock.json")), user_lock);
    assert_eq!(read(&root.join("index.js")), APP_V1);
    assert!(read(&root.join("README.md")).contains("user edit in progress"));
    let dry = cli_ok(&state, &["rollback", &run_ref]);
    let preserved_branches = dry["preserved"].as_array().expect("preserved");
    assert!(
        preserved_branches
            .iter()
            .any(|entry| entry["branch"] == Value::String(branch.clone())),
        "owned commits are preserved on rollback: {preserved_branches:?}"
    );
    let finish = cli_ok(&state, &["run", "finish", &run_ref]);
    assert_eq!(finish["lock_released"], json!(true));
}
