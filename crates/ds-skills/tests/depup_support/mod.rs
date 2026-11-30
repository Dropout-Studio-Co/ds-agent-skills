//! Shared fixtures for the `depup` integration tests.
#![allow(dead_code)]

pub mod python;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ds_skills::depup::host::Host;
use ds_skills::task_protocol::CmdResult;

/// One recorded `Host::run` call.
#[derive(Clone, Debug)]
pub struct FakeCall {
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Option<Vec<(String, String)>>,
    pub input: Option<String>,
}

/// Response function used by [`FakeHost`].
pub type Responder = Box<dyn Fn(&[String], Option<&Path>) -> CmdResult + Send + Sync>;

/// A fake toolchain: a fixed set of "installed" programs and a responder.
pub struct FakeHost {
    pub available: HashSet<String>,
    pub calls: Mutex<Vec<FakeCall>>,
    pub responder: Responder,
    pub network: bool,
    paths: Vec<PathBuf>,
}

impl FakeHost {
    /// Build a fake host; `paths` are returned verbatim by `which`.
    pub fn new(
        available: &[&str],
        paths: Vec<PathBuf>,
        responder: impl Fn(&[String], Option<&Path>) -> CmdResult + Send + Sync + 'static,
    ) -> Self {
        Self {
            available: available.iter().map(|name| (*name).to_string()).collect(),
            calls: Mutex::new(Vec::new()),
            responder: Box::new(responder),
            network: false,
            paths,
        }
    }

    /// Tool names reported by `which`.
    pub fn recorded(&self) -> Vec<FakeCall> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl Host for FakeHost {
    fn which(&self, name: &str) -> Option<PathBuf> {
        if !self.available.contains(name) {
            return None;
        }
        if let Some(path) = self
            .paths
            .iter()
            .find(|path| path.file_name().is_some_and(|file| file == name))
        {
            return Some(path.clone());
        }
        Some(PathBuf::from(format!("/fixture/{name}")))
    }

    fn run(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        _timeout: Duration,
        env: Option<&[(&str, &str)]>,
        input: Option<&str>,
    ) -> CmdResult {
        self.calls.lock().expect("calls lock").push(FakeCall {
            argv: argv.to_vec(),
            cwd: cwd.map(Path::to_path_buf),
            env: env.map(|pairs| {
                pairs
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                    .collect()
            }),
            input: input.map(ToString::to_string),
        });
        (self.responder)(argv, cwd)
    }

    fn network_ok(&self, _host: &str, _port: u16, _timeout: Duration) -> bool {
        self.network
    }
}

/// A successful command result.
pub fn ok(stdout: &str) -> CmdResult {
    CmdResult {
        rc: Some(0),
        stdout: stdout.to_string(),
        stderr: String::new(),
        error: None,
    }
}

/// A command result with an exit code.
pub fn rc(code: i32, stdout: &str, stderr: &str) -> CmdResult {
    CmdResult {
        rc: Some(code),
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        error: None,
    }
}

/// A command that never ran.
pub fn failed(error: &str) -> CmdResult {
    CmdResult {
        rc: None,
        stdout: String::new(),
        stderr: String::new(),
        error: Some(error.to_string()),
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temp directory tree removed on drop.
pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "depup-rust-{label}-{}-{stamp}-{counter}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Write a file, creating parent directories.
pub fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, content).expect("write fixture");
}

/// Write a JSON fixture the way Python's `json.dumps(indent=2) + '\n'` does.
pub fn write_json(path: &Path, value: &serde_json::Value) {
    write(path, &ds_skills::depup::util::json_indent_newline(value));
}

/// Run git in a fixture with deterministic author/committer metadata.
pub fn git(root: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00+0000")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00+0000")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed");
}

/// Initialize a repository with one commit.
pub fn git_init(root: &Path) {
    fs::create_dir_all(root).expect("repo dir");
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "fixture", "--allow-empty"]);
}

/// The `js_monorepo` fixture from `skills/ds-deps-upgrade/tests/support.py`.
pub fn js_monorepo(root: &Path) {
    write_json(
        &root.join("package.json"),
        &serde_json::json!({
            "name": "mono", "private": true, "packageManager": "npm@10.9.0",
            "workspaces": ["packages/*"], "engines": {"node": ">=20"},
            "devDependencies": {"typescript": "^5.4.0", "eslint": "^8.57.0", "@typescript-eslint/parser": "^7.0.0"},
            "overrides": {"semver": "7.6.0"},
            "scripts": {"postinstall": "node scripts/setup.js", "test": "node --test"}
        }),
    );
    write(
        &root.join("package-lock.json"),
        "{\"lockfileVersion\": 3, \"packages\": {}}\n",
    );
    write_json(
        &root.join("packages/app/package.json"),
        &serde_json::json!({
            "name": "@mono/app",
            "dependencies": {
                "react": "^18.2.0", "react-dom": "^18.2.0", "@mono/lib": "workspace:*",
                "local-thing": "file:../../vendor/local-thing", "gitdep": "github:user/repo#v1",
                "next-canary": "15.0.0-canary.1", "anything": "*", "aliased": "npm:lodash@^4.17.0"
            },
            "peerDependencies": {"react": ">=18"}
        }),
    );
    write_json(
        &root.join("packages/lib/package.json"),
        &serde_json::json!({"name": "@mono/lib", "version": "1.0.0", "dependencies": {"uuid": "^9.0.0"}}),
    );
    write(&root.join(".nvmrc"), "20\n");
    write(
        &root.join(".npmrc"),
        "//registry.npmjs.org/:_authToken=SECRET-TOKEN-VALUE\n",
    );
    write(&root.join(".github/workflows/ci.yml"), "on: push\n");
}
