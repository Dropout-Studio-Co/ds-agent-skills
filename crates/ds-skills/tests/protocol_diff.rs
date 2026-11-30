//! Differential test: `ds-skills gate|implement|premerge` against the Python
//! helpers they replace (`gate_lib.py`, `implement_lib.py`, `premerge_lib.py`).
//!
//! Every case builds one scenario in a scratch directory (a skill copy, an
//! evidence directory, a fake T3 ACP node, a deterministic git repo), restores
//! that scenario from its pristine copy before each run, and runs the Python
//! helper and the Rust binary against the *same* paths. Stdout, stderr, the exit
//! code and every file the run writes (evidence directory, review metrics, the
//! T3 call log) must match byte for byte; only real timestamps are normalised,
//! because `now()` cannot agree between two processes.
//!
//! A missing `python3` fails the suite: skipping is allowed only through
//! `DS_SKILLS_SKIP_PYTHON_DIFF=1`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_ds-skills");
const DATE: &str = "2026-10-01T00:00:00Z";

fn skill_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives at <repo>/crates/ds-skills")
        .join("skills")
        .join("ds-dev-protocol")
}

/// The contracts of the repository's `routing.json`, so the fixtures never
/// hardcode a model, provider, option key or driver kind.
struct Contracts {
    route: String,
    model: String,
    option: String,
    driver_kind: String,
    effort: String,
    implementer: String,
    implementer_provider: String,
    implementer_id: String,
    implementer_effort: String,
    epoch_effort: String,
}

impl Contracts {
    fn load() -> Self {
        let text = fs::read_to_string(skill_dir().join("routing.json")).expect("routing.json");
        let cfg: Value = serde_json::from_str(&text).expect("routing.json is JSON");
        let route = cfg["gates"]["plan"]["route"].as_str().expect("plan route");
        let spec = &cfg["routes"][route];
        let implementer = cfg["implementer"]["route"].as_str().expect("implementer");
        let implementer_spec = &cfg["routes"][implementer];
        Self {
            route: route.to_string(),
            model: spec["model"].as_str().expect("model").to_string(),
            option: spec["option_key"].as_str().expect("option key").to_string(),
            driver_kind: spec["driver_kind"]
                .as_str()
                .expect("driver kind")
                .to_string(),
            effort: cfg["gates"]["plan"]["efforts"]["medium"]
                .as_str()
                .expect("plan medium effort")
                .to_string(),
            implementer: implementer.to_string(),
            implementer_provider: implementer_spec["provider"]
                .as_str()
                .expect("implementer provider")
                .to_string(),
            implementer_id: implementer_spec["model_id"]
                .as_str()
                .expect("implementer model id")
                .to_string(),
            implementer_effort: cfg["implementer"]["effort"]
                .as_str()
                .expect("implementer effort")
                .to_string(),
            epoch_effort: cfg["gates"]["epoch"]["efforts"]["high"]
                .as_str()
                .expect("epoch effort")
                .to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// Normalisation
// ---------------------------------------------------------------------------

fn digits(bytes: &[u8], start: usize, end: usize) -> bool {
    bytes[start..end].iter().all(u8::is_ascii_digit)
}

fn looks_like_timestamp(bytes: &[u8]) -> bool {
    bytes.len() >= 20
        && digits(bytes, 0, 4)
        && bytes[4] == b'-'
        && digits(bytes, 5, 7)
        && bytes[7] == b'-'
        && digits(bytes, 8, 10)
        && bytes[10] == b'T'
        && digits(bytes, 11, 13)
        && bytes[13] == b':'
        && digits(bytes, 14, 16)
        && bytes[16] == b':'
        && digits(bytes, 17, 19)
        && bytes[19] == b'Z'
}

fn looks_like_date(bytes: &[u8]) -> bool {
    bytes.len() >= 10
        && digits(bytes, 0, 4)
        && bytes[4] == b'-'
        && digits(bytes, 5, 7)
        && bytes[7] == b'-'
        && digits(bytes, 8, 10)
}

/// Replace real timestamps and dates, keeping every other byte.
fn normalize(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if looks_like_timestamp(&bytes[index..]) {
            out.push_str("<TS>");
            index += 20;
        } else if looks_like_date(&bytes[index..]) {
            out.push_str("<DATE>");
            index += 10;
        } else {
            let letter = text[index..].chars().next().expect("char boundary");
            out.push(letter);
            index += letter.len_utf8();
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create directory");
    for entry in fs::read_dir(from).expect("read directory") {
        let entry = entry.expect("entry");
        let name = entry.file_name();
        if name == "__pycache__" {
            continue;
        }
        // Git writes a lock file beside the state it protects and removes it
        // again; a background `git maintenance run --auto` after a fixture commit
        // can create one while this copy walks `.git`. Those files are not
        // fixture content, and a copy that races one is not a failure.
        let transient =
            name.to_string_lossy().ends_with(".lock") || name.to_string_lossy().starts_with("tmp_");
        if transient {
            continue;
        }
        let target = to.join(&name);
        let kind = entry.file_type().expect("file type");
        if kind.is_dir() {
            copy_dir(&entry.path(), &target);
        } else if kind.is_file() {
            match fs::copy(entry.path(), &target) {
                Ok(_) => {}
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound && !entry.path().exists() => {}
                Err(error) => panic!(
                    "copy {} -> {}: {error}",
                    entry.path().display(),
                    target.display()
                ),
            }
        }
    }
}

/// The parts of the skill the three helpers read.
fn copy_skill(destination: &Path) {
    let source = skill_dir();
    copy_dir(&source.join("scripts"), &destination.join("scripts"));
    copy_dir(&source.join("opencode"), &destination.join("opencode"));
    for name in [
        "routing.json",
        "plan-schema.json",
        "review-schema.json",
        "implementer-brief.md",
    ] {
        fs::copy(source.join(name), destination.join(name)).expect("copy skill file");
    }
}

/// The fake `acp-mcp-call` node: logs the tool, then prints `$FAKE_DIR/<tool>.json`.
const ACP: &str = r#"#!/bin/sh
tool=$1
if [ "$tool" = "acp-mcp-call" ]; then tool=$2; fi
printf '%s\n' "$tool" >> "$FAKE_DIR/calls.log"
if [ -f "$FAKE_DIR/$tool.json" ]; then cat "$FAKE_DIR/$tool.json"; else printf '{"structuredContent":{}}'; fi
exit 0
"#;

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "ds-protocol-diff-{}-{label}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("temp dir");
        Self { root }
    }

    fn pristine(&self) -> PathBuf {
        self.root.join("pristine")
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn skill(&self) -> PathBuf {
        self.work().join("skill")
    }

    fn evid(&self) -> PathBuf {
        self.work().join("evid")
    }

    fn repo(&self) -> PathBuf {
        self.work().join("repo")
    }

    fn reset(&self) {
        let work = self.work();
        if work.exists() {
            fs::remove_dir_all(&work).expect("clear the work copy");
        }
        copy_dir(&self.pristine(), &work);
    }

    fn run_code(&self, code: &str, args: &[String], stdin: Option<&str>) -> Outcome {
        let mut process = Command::new("python3");
        process
            .arg("-I")
            .arg("-c")
            .arg(code)
            .args(args)
            .current_dir(self.repo())
            .env("PYTHONPYCACHEPREFIX", self.root.join("pycache"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        let mut child = process.spawn().expect("spawn python");
        if let Some(input) = stdin {
            child
                .stdin
                .as_mut()
                .expect("stdin")
                .write_all(input.as_bytes())
                .expect("write stdin");
        }
        let output = child.wait_with_output().expect("wait for python");
        Outcome {
            code: output.status.code(),
            stdout: normalize(&String::from_utf8_lossy(&output.stdout)),
            stderr: normalize(&String::from_utf8_lossy(&output.stderr)),
            files: self.snapshot(),
        }
    }

    fn run(
        &self,
        script: Option<&str>,
        command: Option<&str>,
        args: &[String],
        stdin: Option<&str>,
        node: bool,
    ) -> Outcome {
        self.run_env(script, command, args, stdin, node, &[])
    }

    /// [`run`] with extra environment entries, for the guards whose behaviour
    /// depends on what `PATH` can reach (the `ps`/`lsof` reaper).
    fn run_env(
        &self,
        script: Option<&str>,
        command: Option<&str>,
        args: &[String],
        stdin: Option<&str>,
        node: bool,
        envs: &[(&str, String)],
    ) -> Outcome {
        let mut process = match (script, command) {
            (Some(script), _) => {
                let mut process = Command::new("python3");
                process
                    .arg("-I")
                    .arg(self.skill().join("scripts").join(script));
                process
            }
            (_, Some(command)) => {
                let mut process = Command::new(BIN);
                process.arg(command).arg("--skill-dir").arg(self.skill());
                process
            }
            _ => unreachable!("one tool"),
        };
        process
            .args(args)
            .current_dir(self.repo())
            .env("XDG_STATE_HOME", self.work().join("state"))
            .env("HOME", self.work().join("home"))
            .env("FAKE_DIR", self.work().join("fake"))
            .env("T3_ACP_MCP_ENTRYPOINT", "")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("PYTHONPYCACHEPREFIX", self.root.join("pycache"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        for (key, value) in envs {
            process.env(key, value);
        }
        process.env(
            "T3_ACP_MCP_NODE",
            if node {
                self.work().join("acp").display().to_string()
            } else {
                String::new()
            },
        );
        let mut child = process.spawn().expect("spawn the helper");
        if let Some(input) = stdin {
            child
                .stdin
                .as_mut()
                .expect("stdin")
                .write_all(input.as_bytes())
                .expect("write stdin");
        }
        let output = child.wait_with_output().expect("wait for the helper");
        Outcome {
            code: output.status.code(),
            stdout: normalize(&String::from_utf8_lossy(&output.stdout)),
            stderr: normalize(&String::from_utf8_lossy(&output.stderr)),
            files: self.snapshot(),
        }
    }

    /// Every file a run can write, relative to the work copy.
    ///
    /// A gate file carries `verified_at`, so its raw sha256 cannot agree between
    /// two processes. Each run's own gate-file shas are therefore replaced by one
    /// token *after* checking the row really carries that file's sha, which keeps
    /// the row-to-file binding under test.
    fn snapshot(&self) -> Vec<(String, String)> {
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for area in ["evid", "state", "fake"] {
            let root = self.work().join(area);
            let mut paths: Vec<PathBuf> = Vec::new();
            collect(&root, &mut paths);
            paths.sort();
            for path in paths {
                let relative = path
                    .strip_prefix(self.work())
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                entries.push((relative, fs::read(&path).unwrap_or_default()));
            }
        }
        let mut tokens: Vec<(String, String)> = Vec::new();
        for (relative, bytes) in &entries {
            let name = Path::new(relative)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if is_gate_file_name(&name) {
                tokens.push((
                    ds_skills::task_protocol::sha256_hex(bytes),
                    "<GATE_SHA>".to_string(),
                ));
            }
        }
        let mut files = Vec::new();
        for (relative, bytes) in entries {
            let mut text = normalize(&String::from_utf8_lossy(&bytes));
            for (digest, token) in &tokens {
                if text.contains(digest.as_str()) {
                    text = text.replace(digest.as_str(), token);
                }
            }
            files.push((relative, text));
        }
        files
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// `<plan|review|security|epoch>-<stem>.json`.
fn is_gate_file_name(name: &str) -> bool {
    ["plan-", "review-", "security-", "epoch-"]
        .iter()
        .any(|prefix| {
            name.strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(".json"))
                .is_some_and(|stem| !stem.is_empty() && !stem.contains('.'))
        })
}

fn collect(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    files: Vec<(String, String)>,
}

fn describe(label: &str, python: &Outcome, rust: &Outcome) -> String {
    let mut report = format!("{label}\n");
    if python.code != rust.code {
        report.push_str(&format!(
            "  exit: python {:?} rust {:?}\n",
            python.code, rust.code
        ));
    }
    if python.stdout != rust.stdout {
        report.push_str(&format!(
            "  stdout python <<<{}>>>\n  stdout rust   <<<{}>>>\n",
            python.stdout, rust.stdout
        ));
    }
    if python.stderr != rust.stderr {
        report.push_str(&format!(
            "  stderr python <<<{}>>>\n  stderr rust   <<<{}>>>\n",
            python.stderr, rust.stderr
        ));
    }
    for (left, right) in python.files.iter().zip(rust.files.iter()) {
        if left != right {
            report.push_str(&format!(
                "  file {} python <<<{}>>>\n  file {} rust   <<<{}>>>\n",
                left.0, left.1, right.0, right.1
            ));
        }
    }
    if python.files.len() != rust.files.len() {
        report.push_str(&format!(
            "  file count python {} rust {}\n",
            python.files.len(),
            rust.files.len()
        ));
    }
    report
}

/// Compare one command: Python first, then Rust on a freshly restored scenario.
fn compare(
    sandbox: &Sandbox,
    label: &str,
    script: &str,
    command: &str,
    args: &[String],
    node: bool,
    failures: &mut Vec<String>,
) -> Outcome {
    sandbox.reset();
    let python = sandbox.run(Some(script), None, args, None, node);
    sandbox.reset();
    let rust = sandbox.run(None, Some(command), args, None, node);
    if python != rust {
        failures.push(describe(label, &python, &rust));
    }
    python
}

/// [`compare`] with extra environment entries.
fn compare_env(
    sandbox: &Sandbox,
    label: &str,
    script: &str,
    command: &str,
    args: &[String],
    envs: &[(&str, String)],
    failures: &mut Vec<String>,
) -> Outcome {
    sandbox.reset();
    let python = sandbox.run_env(Some(script), None, args, None, false, envs);
    sandbox.reset();
    let rust = sandbox.run_env(None, Some(command), args, None, false, envs);
    if python != rust {
        failures.push(describe(label, &python, &rust));
    }
    python
}

/// Compare one command where CPython's own failure mode is a traceback.
///
/// The exit code, the stdout and every file are compared; stderr is not, because
/// CPython reports a raised exception as a traceback whose text cannot be
/// byte-identical to the port's message. What the shell consumes is the failure
/// and the empty stdout, and both are under test here.
fn compare_partial(
    sandbox: &Sandbox,
    label: &str,
    script: &str,
    command: &str,
    args: &[String],
    envs: &[(&str, String)],
    failures: &mut Vec<String>,
) -> Outcome {
    sandbox.reset();
    let python = sandbox.run_env(Some(script), None, args, None, false, envs);
    sandbox.reset();
    let rust = sandbox.run_env(None, Some(command), args, None, false, envs);
    if python.code != rust.code || python.stdout != rust.stdout || python.files != rust.files {
        failures.push(describe(label, &python, &rust));
    }
    python
}

/// Compare one hidden helper against the inline Python the shell runner used to
/// carry. The snippets are verbatim copies of that code.
fn compare_code(
    sandbox: &Sandbox,
    label: &str,
    code: &str,
    python_args: &[String],
    rust_args: &[String],
    stdin: Option<&str>,
    failures: &mut Vec<String>,
) -> Outcome {
    sandbox.reset();
    let python = sandbox.run_code(code, python_args, stdin);
    sandbox.reset();
    let rust = sandbox.run(None, Some("premerge"), rust_args, stdin, false);
    if python != rust {
        failures.push(describe(label, &python, &rust));
    }
    python
}

/// Compare one hidden **gate** helper: the inline snippet against
/// `ds-skills gate …`, both run inside the scenario's repo.
fn compare_gate_code(
    sandbox: &Sandbox,
    label: &str,
    code: &str,
    python_args: &[String],
    rust_args: &[String],
    failures: &mut Vec<String>,
) -> Outcome {
    sandbox.reset();
    let python = sandbox.run_code(code, python_args, None);
    sandbox.reset();
    let rust = sandbox.run(None, Some("gate"), rust_args, None, false);
    if python != rust {
        failures.push(describe(label, &python, &rust));
    }
    python
}

/// `python3 -I -c 'import json,sys ...'` from premerge-and-merge.sh verbatim.
const PY_PR_FIELDS: &str = "import json,sys
try: d = json.load(sys.stdin)
except Exception: d = {}
print(d.get(\"headRefOid\", \"\"), d.get(\"baseRefName\", \"\"), d.get(\"state\", \"\"))";

const PY_PR_BODY: &str = "import json,sys
try: print(json.load(sys.stdin).get(\"body\", \"\"))
except Exception: print(\"\")";

const PY_BODY_BLOCK: &str = "import os, sys
src, checks, head, dst = sys.argv[1:5]
body = open(src).read() if os.path.exists(src) else \"\"
block = \"<!-- premerge:start -->\\n```\\n%s\\n```\\nhead: %s\\n<!-- premerge:end -->\" % (open(checks).read().strip(), head)
a, b = \"<!-- premerge:start -->\", \"<!-- premerge:end -->\"
if a in body and b in body: body = body[:body.index(a)] + block + body[body.index(b) + len(b):]
else: body = (body.rstrip() + \"\\n\\n\" + block + \"\\n\") if body.strip() else block + \"\\n\"
open(dst, \"w\").write(body)";

const PY_BODY_HAS_KEY: &str = "import re,sys
m = re.search(r\"<!-- premerge:start -->(.*?)<!-- premerge:end -->\", sys.stdin.read(), re.S)
sys.exit(0 if m and sys.argv[1] in m.group(1) else 1)";

/// `gate.sh` packet binding, verbatim from the script this port replaced.
const PY_PACKET_CHECK: &str = "import sys
path, gate, key, source, base, tier, head, ui = sys.argv[1:9]
text = open(path, encoding=\"utf-8\", errors=\"replace\").read()
body = open(source, encoding=\"utf-8\", errors=\"replace\").read().strip()
ok = bool(body) and key in text and \"Gate: \" + gate in text and \"Tier: \" + tier in text and body in text
if ui == \"1\":
    ok = ok and \"Scope: ui\" in text
if gate in (\"review\", \"security\") and base:
    ok = ok and base in text
if gate in (\"plan\", \"epoch\") and len(head) == 40:
    ok = ok and head in text
sys.exit(0 if ok else 1)";

/// `gate.sh` binary-as-text guard, verbatim from the script this port replaced.
const PY_BINARY_CHECK: &str = "import subprocess, sys
def blob(rev, path):
    out = subprocess.run([\"git\", \"cat-file\", \"blob\", rev + \":\" + path], capture_output=True)
    return out.stdout[:8000] if out.returncode == 0 else None
for entry in subprocess.run([\"git\", \"diff\", \"--no-renames\", \"--numstat\", \"-z\", sys.argv[1], \"HEAD\"], capture_output=True, check=True).stdout.split(b\"\\0\"):
    if entry.startswith(b\"-\\t-\\t\"):
        path = entry[4:].decode(\"utf-8\", \"surrogateescape\")
        sides = [side for side in (blob(sys.argv[1], path), blob(\"HEAD\", path)) if side is not None]
        if sides and all(b\"\\0\" not in side for side in sides):
            sys.exit(1)";

fn require_python() -> bool {
    if std::env::var("DS_SKILLS_SKIP_PYTHON_DIFF").as_deref() == Ok("1") {
        eprintln!("protocol_diff: DS_SKILLS_SKIP_PYTHON_DIFF=1, skipping the differential test");
        return false;
    }
    let available = Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available,
        "python3 is required for the differential test; set DS_SKILLS_SKIP_PYTHON_DIFF=1 to skip it"
    );
    true
}

/// Build the scenario skeleton every case starts from.
fn new_sandbox(label: &str) -> Sandbox {
    let sandbox = Sandbox::new(label);
    let pristine = sandbox.pristine();
    for area in ["evid", "state", "fake", "home"] {
        fs::create_dir_all(pristine.join(area)).expect("fixture directory");
    }
    copy_skill(&pristine.join("skill"));
    let acp = pristine.join("acp");
    fs::write(&acp, ACP).expect("write the fake ACP node");
    set_executable(&acp);
    fs::create_dir_all(pristine.join("repo")).expect("repo directory");
    git(&pristine.join("repo"), &["init", "-q", "-b", "main"], DATE);
    fs::write(pristine.join("repo").join("f.txt"), "a\n").expect("write f.txt");
    git(&pristine.join("repo"), &["add", "-A"], DATE);
    git(&pristine.join("repo"), &["commit", "-qm", "base"], DATE);
    sandbox
}

fn set_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("chmod");
}

/// Make a file unreadable, the way `chmod 000` does for a non-root owner.
fn deny(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o000);
    fs::set_permissions(path, permissions).expect("chmod");
}

fn git(dir: &Path, args: &[&str], date: &str) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "diff")
        .env("GIT_AUTHOR_EMAIL", "diff@example.test")
        .env("GIT_COMMITTER_NAME", "diff")
        .env("GIT_COMMITTER_EMAIL", "diff@example.test")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

// ---------------------------------------------------------------------------
// Fixture writers
// ---------------------------------------------------------------------------

fn sha(path: &Path) -> String {
    ds_skills::pytext::sha256_file(path)
}

fn write_rows(evid: &Path, name: &str, rows: &[Value]) {
    let mut text = String::new();
    for row in rows {
        text.push_str(&serde_json::to_string(row).expect("row is JSON"));
        text.push('\n');
    }
    fs::write(evid.join(name), text).expect("write rows");
}

/// Write one gate output file and return its sha256.
fn write_gate_file(evid: &Path, name: &str, payload: Value) -> String {
    let document = json!({"structured_output": payload, "provenance": {}});
    let text = serde_json::to_string_pretty(&document).expect("gate file is JSON");
    fs::write(evid.join(name), format!("{text}\n")).expect("write gate file");
    sha(&evid.join(name))
}

fn fake(sandbox: &Sandbox, tool: &str, body: Value) {
    fs::write(
        sandbox.pristine().join("fake").join(format!("{tool}.json")),
        serde_json::to_string(&body).expect("fake envelope is JSON"),
    )
    .expect("write the fake envelope");
}

fn envelope(content: Value) -> Value {
    json!({"structuredContent": content})
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn seeded_row(gate: &str, status: &str, verdict: &str, session: &str, tier: &str) -> Value {
    json!({
        "ts": "2026-11-11T00:00:00Z",
        "gate": gate,
        "tier": tier,
        "status": status,
        "verdict": verdict,
        "key": "k",
        "reason": "",
        "file": "",
        "file_sha256": "",
        "route": "",
        "model": "",
        "effort": "",
        "engine": "t3-delegate",
        "provenance_mode": "t3-verified",
        "session_id": session,
        "parent_thread_id": "parent-1",
        "account": "",
    })
}

// ---------------------------------------------------------------------------
// gate
// ---------------------------------------------------------------------------

fn gate_args(
    sandbox: &Sandbox,
    gate: &str,
    tier: &str,
    key: &str,
    extra: &[(&str, String)],
) -> Vec<String> {
    let mut built: Vec<String> = vec![
        "--evid".into(),
        sandbox.evid().display().to_string(),
        "--gate".into(),
        gate.into(),
        "--tier".into(),
        tier.into(),
        "--key".into(),
        key.into(),
        "--child-thread".into(),
        "child-1".into(),
        "--parent-thread".into(),
        "parent-1".into(),
        "--skill".into(),
        sandbox.skill().display().to_string(),
    ];
    for (name, value) in extra {
        built.push((*name).into());
        if !value.is_empty() {
            built.push(value.clone());
        }
    }
    built
}

/// Run a plan gate whose packet carries `packet` (with `{key}`/`{head}`
/// placeholders) while `--source` points at `body`, and require a refusal that
/// logs `reason` before any T3 call.
fn plan_effort_refusal(
    sandbox: &Sandbox,
    label: &str,
    packet: &str,
    body: &str,
    reason: &str,
    failures: &mut Vec<String>,
) -> Outcome {
    let pristine = sandbox.pristine();
    let evid = pristine.join("evid");
    fs::write(evid.join("facts.md"), body).expect("facts");
    let key = sha(&evid.join("facts.md"));
    let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
    fs::write(
        evid.join("packet-plan.md"),
        packet.replace("{key}", &key).replace("{head}", &head),
    )
    .expect("packet");
    let built = gate_args(
        sandbox,
        "plan",
        "medium",
        &key,
        &[(
            "--source",
            sandbox.work().join("evid/facts.md").display().to_string(),
        )],
    );
    let python = compare(
        sandbox,
        label,
        "gate_lib.py",
        "gate",
        &built,
        true,
        failures,
    );
    assert_eq!(python.code, Some(2), "{label}: {}", python.stderr);
    let log = python
        .files
        .iter()
        .find(|(name, _)| name == "evid/gates.log")
        .map(|(_, text)| text)
        .expect("a refused gate logs a row");
    let row: Value = serde_json::from_str(log.lines().last().expect("a row")).expect("row is JSON");
    assert_eq!(row["reason"], reason, "{label}");
    assert!(
        !python
            .files
            .iter()
            .any(|(name, _)| name == "fake/calls.log"),
        "{label}: the Effort check must run before any T3 call"
    );
    python
}

/// One accepted packet variant for [`plan_effort_control`].
struct EffortControl {
    label: &'static str,
    body: &'static str,
    header_effort: Option<&'static str>,
    header_prefix: &'static str,
    packet_prefix: &'static str,
    verified_effort: &'static str,
    extra: Vec<(&'static str, String)>,
}

/// Run a plan gate whose packet appends `body` after its headers, with the T3
/// fakes completing the run, and return the Python outcome.
fn plan_effort_control(
    sandbox: &Sandbox,
    control: &EffortControl,
    failures: &mut Vec<String>,
) -> Outcome {
    let contracts = Contracts::load();
    let pristine = sandbox.pristine();
    let evid = pristine.join("evid");
    let body = control.body;
    fs::write(evid.join("facts.md"), body).expect("facts");
    let key = sha(&evid.join("facts.md"));
    let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
    let effort_line = control
        .header_effort
        .map(|value| format!("{}Effort: {value}\n", control.header_prefix))
        .unwrap_or_default();
    fs::write(
        evid.join("packet-plan.md"),
        format!(
            "{}Gate: plan\nTier: medium\n{effort_line}key: {key}\nhead: {head}\n{body}",
            control.packet_prefix
        ),
    )
    .expect("packet");
    let record = json!({
        "gate": "plan",
        "tier": "medium",
        "acceptance_criteria": ["a"],
        "design": "d",
        "files": ["f.txt"],
        "tests": ["t"],
        "risks": [],
        "rollback": "r",
    });
    fs::write(
        evid.join("rec.json"),
        format!("{}\n", serde_json::to_string(&record).expect("record")),
    )
    .expect("record");
    fake(
        sandbox,
        "t3_thread_read",
        envelope(json!({
            "thread": {
                "threadId": "child-1",
                "status": "completed",
                "latestRunId": "run-1",
                "parentThreadId": "parent-1",
                "providerInstanceId": "neon-a",
                "model": contracts.model.clone(),
            },
            "recentRuns": [{
                "runId": "run-1",
                "status": "completed",
                "providerInstanceId": "neon-a",
                "model": contracts.model.clone(),
                "executedModel": contracts.model.clone(),
            }],
            "items": [{
                "type": "assistant_message",
                "itemId": "it-1",
                "text": serde_json::to_string(&record).expect("text"),
            }],
            "usage": {"inputTokens": 10, "outputTokens": 5, "costUsd": 0},
        })),
    );
    fake(
        sandbox,
        "t3_thread_configure",
        envelope(json!({"modelSelection": {
            "instanceId": "neon-a",
            "model": contracts.model,
            "options": [{"id": contracts.option, "value": control.verified_effort}],
        }})),
    );
    fake(
        sandbox,
        "orchestrator_capabilities",
        envelope(json!({"providers": [{
            "providerInstanceId": "neon-a",
            "driverKind": contracts.driver_kind,
            "canRunChildTask": true,
            "models": [{"id": contracts.model}],
        }]})),
    );
    let mut all: Vec<(&str, String)> = vec![
        ("--record", evid.join("rec.json").display().to_string()),
        (
            "--source",
            sandbox.work().join("evid/facts.md").display().to_string(),
        ),
    ];
    all.extend(control.extra.iter().cloned());
    let built = gate_args(sandbox, "plan", "medium", &key, &all);
    compare(
        sandbox,
        control.label,
        "gate_lib.py",
        "gate",
        &built,
        true,
        failures,
    )
}

#[test]
fn gate_refusals_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures: Vec<String> = Vec::new();

    struct Case {
        label: &'static str,
        rows: Vec<Value>,
        gate: &'static str,
        tier: &'static str,
        extra: Vec<(&'static str, String)>,
        packet: bool,
    }
    let cases = vec![
        Case {
            label: "epoch needs a round-cap block",
            rows: vec![],
            gate: "epoch",
            tier: "high",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "epoch tier is below the blocked gate tier",
            rows: vec![
                seeded_row("plan", "ok", "pass", "s1", "high"),
                seeded_row("review", "blocked", "", "s2", "high"),
            ],
            gate: "epoch",
            tier: "medium",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "epoch denied for this block",
            rows: vec![
                seeded_row("plan", "ok", "pass", "s1", "high"),
                seeded_row("review", "blocked", "", "s2", "high"),
                seeded_row("epoch", "ok", "fail", "s3", "high"),
            ],
            gate: "epoch",
            tier: "high",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "epoch ceiling",
            rows: vec![
                seeded_row("plan", "ok", "pass", "s1", "high"),
                seeded_row("review", "blocked", "", "s2", "high"),
                seeded_row("epoch", "ok", "pass", "s3", "high"),
                seeded_row("epoch", "ok", "pass", "s4", "high"),
            ],
            gate: "epoch",
            tier: "high",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "3 ok rounds reached",
            rows: vec![
                seeded_row("plan", "ok", "pass", "s0", "medium"),
                seeded_row("review", "ok", "pass", "s1", "medium"),
                seeded_row("review", "ok", "pass", "s2", "medium"),
                seeded_row("review", "ok", "pass", "s3", "medium"),
            ],
            gate: "review",
            tier: "medium",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "round cap after re-plan",
            rows: vec![
                seeded_row("review", "ok", "pass", "s1", "medium"),
                seeded_row("review", "ok", "pass", "s2", "medium"),
                seeded_row("review", "ok", "pass", "s3", "medium"),
                seeded_row("plan", "ok", "pass", "s4", "medium"),
                seeded_row("review", "ok", "pass", "s5", "medium"),
                seeded_row("review", "ok", "pass", "s6", "medium"),
                seeded_row("review", "ok", "pass", "s7", "medium"),
            ],
            gate: "review",
            tier: "medium",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "child thread equals the parent",
            rows: vec![],
            gate: "review",
            tier: "medium",
            extra: vec![("--child-thread", "parent-1".to_string())],
            packet: true,
        },
        Case {
            label: "child thread already recorded",
            rows: vec![seeded_row("review", "ok", "pass", "child-1", "medium")],
            gate: "review",
            tier: "medium",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "review after an epoch needs a fresh plan",
            rows: vec![
                seeded_row("epoch", "ok", "pass", "s1", "high"),
                seeded_row("plan", "ok", "pass", "s2", "high"),
            ],
            gate: "review",
            tier: "medium",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "packet Effort header mismatch",
            rows: vec![],
            gate: "review",
            tier: "medium",
            extra: vec![("--high-effort", "diff-large".to_string())],
            packet: true,
        },
        Case {
            label: "duplicate Effort header",
            rows: vec![],
            gate: "review",
            tier: "medium",
            extra: vec![],
            packet: true,
        },
        Case {
            label: "logging an unknown gate refusal",
            rows: vec![],
            gate: "epoch",
            tier: "high",
            extra: vec![
                ("--log-invalid", String::new()),
                ("--reason", "gate.sh refused".to_string()),
            ],
            packet: false,
        },
        Case {
            label: "logging a high-effort refusal keeps its triggers",
            rows: vec![seeded_row("plan", "ok", "fail", "s1", "medium")],
            gate: "review",
            tier: "medium",
            extra: vec![
                ("--log-invalid", String::new()),
                ("--high-effort", "diff-large".to_string()),
            ],
            packet: false,
        },
        Case {
            label: "ui is valid on plan and review only",
            rows: vec![],
            gate: "security",
            tier: "high",
            extra: vec![("--ui", "1".to_string())],
            packet: true,
        },
        Case {
            label: "missing T3 node",
            rows: vec![],
            gate: "review",
            tier: "medium",
            extra: vec![],
            packet: true,
        },
    ];

    for (index, case) in cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-refusal-{index}"));
        let pristine = sandbox.pristine();
        let evid = pristine.join("evid");
        write_rows(&evid, "gates.log", &case.rows);
        let blocked = case.rows.iter().any(|row| row["status"] == "blocked");
        let key = if blocked { "k" } else { "k1" };
        let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
        if case.packet {
            let headers = match case.label {
                "packet Effort header mismatch" => "Effort: medium\n".to_string(),
                "duplicate Effort header" => {
                    "Effort: medium\nEffort: high (diff-large)\n".to_string()
                }
                _ => String::new(),
            };
            fs::write(
                evid.join(format!("packet-{}.md", case.gate)),
                format!(
                    "Gate: {}\nTier: {}\n{headers}key: {key}\nhead: {head}\nbody\n",
                    case.gate, case.tier
                ),
            )
            .expect("packet");
        }
        if case.gate == "epoch" {
            fs::write(evid.join("epoch.md"), "epoch body\n").expect("epoch body");
            if !blocked {
                fs::write(
                    evid.join("rec.json"),
                    "{\"gate\":\"epoch\",\"head_sha\":\"k1\",\"verdict\":\"pass\",\"summary\":\"ok\",\"findings\":[]}\n",
                )
                .expect("record");
            }
        }
        let mut extra = case.extra.clone();
        if case.gate == "epoch" && !blocked {
            extra.push(("--record", evid.join("rec.json").display().to_string()));
        }
        let built = gate_args(&sandbox, case.gate, case.tier, key, &extra);
        let node = case.label != "missing T3 node";
        let python = compare(
            &sandbox,
            case.label,
            "gate_lib.py",
            "gate",
            &built,
            node,
            &mut failures,
        );
        assert!(
            python.code.is_some_and(|code| code != 0),
            "case {} must refuse: {:?} {}",
            case.label,
            python.code,
            python.stdout
        );
        assert!(
            python
                .files
                .iter()
                .any(|(name, _)| name == "evid/gates.log"),
            "case {} must log a row",
            case.label
        );
        if matches!(
            case.label,
            "packet Effort header mismatch" | "duplicate Effort header"
        ) {
            assert_eq!(
                python.code,
                Some(2),
                "case {} must refuse the packet Effort header: {}",
                case.label,
                python.stderr
            );
            assert!(
                !python
                    .files
                    .iter()
                    .any(|(name, _)| name == "fake/calls.log"),
                "case {} must refuse before any T3 call",
                case.label
            );
            let reason = if case.label == "duplicate Effort header" {
                "duplicate Effort header in packet"
            } else {
                "packet Effort header"
            };
            assert!(
                python
                    .files
                    .iter()
                    .any(|(name, text)| name == "evid/gates.log" && text.contains(reason)),
                "case {} must log {reason:?}",
                case.label
            );
        }
    }

    // A gates.log that cannot be appended fails the gate with no verdict, like
    // Python's raise: a refusal that cannot be logged is never silently dropped.
    let sandbox = new_sandbox("gate-logdir");
    fs::create_dir_all(sandbox.pristine().join("evid/gates.log")).expect("dir as log");
    let built = gate_args(
        &sandbox,
        "review",
        "medium",
        "k",
        &[
            ("--log-invalid", String::new()),
            ("--reason", "probe".into()),
        ],
    );
    compare_partial(
        &sandbox,
        "gates.log as a directory",
        "gate_lib.py",
        "gate",
        &built,
        &[],
        &mut failures,
    );

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// A short source body must not match inside an earlier metadata header: the
/// body is located on a whole-line boundary after the key line, so a packet
/// `Effort:` header that disagrees with the verified effort still refuses
/// before any T3 call.
#[test]
fn gate_short_body_effort_matches_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures: Vec<String> = Vec::new();
    for (index, (label, body)) in [
        (
            "a short body 'plan' does not match inside 'Gate: plan'",
            "plan\n",
        ),
        (
            "a body 'Gate: plan' skips line 0 via the key offset",
            "Gate: plan\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("gate-short-body-{index}"));
        let pristine = sandbox.pristine();
        let evid = pristine.join("evid");
        fs::write(evid.join("facts.md"), body).expect("facts");
        let key = sha(&evid.join("facts.md"));
        let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
        fs::write(
            evid.join("packet-plan.md"),
            format!("Gate: plan\nTier: medium\nEffort: medium\nkey: {key}\nhead: {head}\n{body}"),
        )
        .expect("packet");
        let built = gate_args(
            &sandbox,
            "plan",
            "medium",
            &key,
            &[
                ("--high-effort", "arch-trust-state".to_string()),
                (
                    "--source",
                    sandbox.work().join("evid/facts.md").display().to_string(),
                ),
            ],
        );
        let python = compare(
            &sandbox,
            label,
            "gate_lib.py",
            "gate",
            &built,
            true,
            &mut failures,
        );
        assert_eq!(python.code, Some(2), "{label}: {}", python.stderr);
        assert!(
            python
                .files
                .iter()
                .any(|(name, text)| name == "evid/gates.log"
                    && text.contains("packet Effort header")),
            "{label}: the Effort refusal must be logged"
        );
        assert!(
            !python
                .files
                .iter()
                .any(|(name, _)| name == "fake/calls.log"),
            "{label}: the check must run before any T3 call"
        );
    }
    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// A bare CR separator before `Effort:`, a duplicate split by CR, and CRLF or
/// trailing-space line endings on the key line must be caught identically by
/// both ports before any T3 call.
#[test]
fn gate_effort_header_boundaries_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures: Vec<String> = Vec::new();
    let cases = [
        (
            "a bare CR before the Effort header is rejected",
            "Gate: plan\rTier: medium\rEffort: high (arch-trust-state)\rkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            "packet Effort header",
        ),
        (
            "a duplicate Effort split by CR is rejected",
            "Gate: plan\rTier: medium\rEffort: medium\rEffort: high (arch-trust-state)\rkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            "duplicate Effort header in packet",
        ),
        (
            "a trailing space on the key line does not skip the body",
            "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: {key} \nhead: {head}\nGate: plan\n",
            "Gate: plan\n",
            "packet Effort header",
        ),
        (
            "a CRLF key line does not skip the body",
            "Gate: plan\r\nTier: medium\r\nEffort: high (arch-trust-state)\r\nkey: {key}\r\nhead: {head}\r\nGate: plan\r\n",
            "Gate: plan\n",
            "packet Effort header",
        ),
    ];
    for (index, (label, template, body, reason)) in cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-effort-boundary-{index}"));
        let pristine = sandbox.pristine();
        let evid = pristine.join("evid");
        fs::write(evid.join("facts.md"), body).expect("facts");
        let key = sha(&evid.join("facts.md"));
        let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
        fs::write(
            evid.join("packet-plan.md"),
            template.replace("{key}", &key).replace("{head}", &head),
        )
        .expect("packet");
        let built = gate_args(
            &sandbox,
            "plan",
            "medium",
            &key,
            &[(
                "--source",
                sandbox.work().join("evid/facts.md").display().to_string(),
            )],
        );
        let python = compare(
            &sandbox,
            label,
            "gate_lib.py",
            "gate",
            &built,
            true,
            &mut failures,
        );
        assert_eq!(python.code, Some(2), "{label}: {}", python.stderr);
        assert!(
            python
                .files
                .iter()
                .any(|(name, text)| name == "evid/gates.log" && text.contains(reason)),
            "{label}: must log {reason:?}"
        );
        assert!(
            !python
                .files
                .iter()
                .any(|(name, _)| name == "fake/calls.log"),
            "{label}: must refuse before any T3 call"
        );
    }
    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// Round 2 bypasses: a bare CR beside the body, junk on the `key:` line, or the
/// `key:` line first must not stop the packet `Effort:` header from being
/// checked. Both ports refuse before any T3 call, so `fake/calls.log` is absent.
#[test]
fn gate_round_two_effort_bypasses_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures: Vec<String> = Vec::new();
    let cases = [
        (
            "a bare CR before the body",
            "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: {key}\rGate: plan\n",
        ),
        (
            "a bare CR after the head line",
            "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: {key}\nhead: {head}\rGate: plan\n",
        ),
        (
            "extra tokens on the key line",
            "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: {key} head: {head}\nGate: plan\n",
        ),
        (
            "a non-ASCII space after the key",
            "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: {key}\u{a0}\nhead: {head}\nGate: plan\n",
        ),
        (
            "the key line first",
            "key: {key}\nGate: plan\nTier: medium\nEffort: high (arch-trust-state)\nGate: plan\n",
        ),
    ];
    for (index, (label, template)) in cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-round-two-{index}"));
        let pristine = sandbox.pristine();
        let evid = pristine.join("evid");
        fs::write(evid.join("facts.md"), "Gate: plan\n").expect("facts");
        let key = sha(&evid.join("facts.md"));
        let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
        fs::write(
            evid.join("packet-plan.md"),
            template.replace("{key}", &key).replace("{head}", &head),
        )
        .expect("packet");
        let built = gate_args(
            &sandbox,
            "plan",
            "medium",
            &key,
            &[(
                "--source",
                sandbox.work().join("evid/facts.md").display().to_string(),
            )],
        );
        let python = compare(
            &sandbox,
            label,
            "gate_lib.py",
            "gate",
            &built,
            true,
            &mut failures,
        );
        assert_eq!(python.code, Some(2), "{label}: {}", python.stderr);
        assert!(
            python
                .files
                .iter()
                .any(|(name, text)| name == "evid/gates.log"
                    && text.contains("packet Effort header")),
            "{label}: the Effort refusal must be logged"
        );
        assert!(
            !python
                .files
                .iter()
                .any(|(name, _)| name == "fake/calls.log"),
            "{label}: the check must run before any T3 call"
        );
    }
    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// Overlapping bodies, header-only packets and legitimate bodies that look like
/// metadata lines must refuse (or pass) identically in both ports, always before
/// any T3 call on the refusal path.
#[test]
fn gate_effort_body_edges_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures: Vec<String> = Vec::new();
    let cannot = "cannot locate the gate source in the packet for the Effort header check";
    let mismatch = "packet Effort header 'high' does not match verified effort medium";

    let cases = [
        (
            "an overlapping multi-line body keeps its earlier whole-line match",
            "Gate: plan\nTier: medium\nEffort: high\nkey: {key}\nhead: {head}\n---\nplan details\n---\nplan details\n---X\n",
            "---\nplan details\n---\n",
            mismatch,
        ),
        (
            "an overlapping one-line body keeps its earlier whole-line match",
            "Gate: plan\nTier: medium\nEffort: high\nkey: {key}\nhead: {head}\na\na\na extra\n",
            "a\na\n",
            mismatch,
        ),
        (
            "an overlapping multi-byte UTF-8 body keeps its earlier whole-line match",
            "Gate: plan\nTier: medium\nEffort: high\nkey: {key}\nhead: {head}\n€\n€\n€X\n",
            "€\n€\n",
            mismatch,
        ),
        (
            "three Effort lines keep the last two as the body",
            "Gate: plan\nTier: medium\nkey: {key}\nhead: {head}\nEffort: high\nEffort: high\nEffort: high\n",
            "Effort: high\nEffort: high\n",
            mismatch,
        ),
        (
            "a body of Gate: plan cannot pose as the source",
            "Gate: plan\nTier: medium\nEffort: medium\nkey: {key}\nhead: {head}\n",
            "Gate: plan\n",
            cannot,
        ),
        (
            "a body of Tier: medium cannot pose as the source",
            "Gate: plan\nTier: medium\nEffort: medium\nkey: {key}\nhead: {head}\n",
            "Tier: medium\n",
            cannot,
        ),
        (
            "a body of Effort: high (arch-trust-state) cannot pose as the source",
            "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: {key}\nhead: {head}\n",
            "Effort: high (arch-trust-state)\n",
            cannot,
        ),
        (
            "head: before Effort: with headers after cannot pose as the source",
            "Gate: plan\nTier: medium\nhead: {head}\nEffort: high\nkey: {key}\n",
            "Effort: high\n",
            cannot,
        ),
        (
            "a blank line splitting the headers cannot pose as the source",
            "Gate: plan\n\nTier: medium\nEffort: medium\nkey: {key}\nhead: {head}\n",
            "Gate: plan\n",
            cannot,
        ),
        (
            "a leading space before Effort: is checked",
            "Gate: plan\nTier: medium\n Effort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            mismatch,
        ),
        (
            "a tab before Effort: is checked",
            "Gate: plan\nTier: medium\n\tEffort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            mismatch,
        ),
        (
            "a UTF-8 BOM before Effort: is checked",
            "Gate: plan\nTier: medium\n\u{feff}Effort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            mismatch,
        ),
        (
            "interleaved whitespace and BOM before Effort: is checked",
            "Gate: plan\nTier: medium\n \u{feff} \t\u{feff}Effort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            mismatch,
        ),
        (
            "a non-ASCII space before Effort: is checked",
            "Gate: plan\nTier: medium\n\u{00a0}Effort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            mismatch,
        ),
        (
            "a Python-only whitespace before Effort: is checked",
            "Gate: plan\nTier: medium\n\x1cEffort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            mismatch,
        ),
        (
            "a U+001F unit separator before Effort: is checked",
            "Gate: plan\nTier: medium\n\x1fEffort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            mismatch,
        ),
        (
            "an empty prefixed Effort: value is checked",
            "Gate: plan\nTier: medium\n \u{feff}Effort: \nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            "packet Effort header '' does not match verified effort medium",
        ),
        (
            "a duplicate prefixed Effort: header is rejected",
            "Gate: plan\nTier: medium\nEffort: medium\n \u{feff}Effort: high\nkey: {key}\nhead: {head}\nplan\n",
            "plan\n",
            "duplicate Effort header in packet",
        ),
        (
            "a BOM-prefixed Gate header keeps a header-as-body spoof in the header block",
            "\u{feff}Gate: plan\nTier: medium\nkey: {key}\nEffort: high\nhead: {head}\n",
            "Effort: high\n",
            cannot,
        ),
        (
            "a space-prefixed Effort header keeps a header-as-body spoof in the header block",
            "Gate: plan\nTier: medium\nkey: {key}\n Effort: high\nhead: {head}\n",
            "Effort: high\n",
            cannot,
        ),
    ];
    for (index, (label, packet, body, reason)) in cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-effort-edge-{index}"));
        plan_effort_refusal(&sandbox, label, packet, body, reason, &mut failures);
    }

    let controls = [
        EffortControl {
            label: "a body of Gate: plan with a matching Effort: medium",
            body: "Gate: plan\n",
            header_effort: Some("medium"),
            header_prefix: "",
            packet_prefix: "",
            verified_effort: "medium",
            extra: vec![],
        },
        EffortControl {
            label: "a body of Effort: high (arch-trust-state) with a matching header",
            body: "Effort: high (arch-trust-state)\n",
            header_effort: Some("high (arch-trust-state)"),
            header_prefix: "",
            packet_prefix: "",
            verified_effort: "high",
            extra: vec![("--high-effort", "arch-trust-state".to_string())],
        },
        EffortControl {
            label: "a legacy packet without an Effort header",
            body: "Gate: plan\n",
            header_effort: None,
            header_prefix: "",
            packet_prefix: "",
            verified_effort: "medium",
            extra: vec![],
        },
        EffortControl {
            label: "Effort: high after a non-header body is not the header area",
            body: "plan body\nEffort: high\n",
            header_effort: Some("medium"),
            header_prefix: "",
            packet_prefix: "",
            verified_effort: "medium",
            extra: vec![],
        },
        EffortControl {
            label: "a two-line Effort body after the headers is the source",
            body: "Effort: high\nEffort: high\n",
            header_effort: Some("medium"),
            header_prefix: "",
            packet_prefix: "",
            verified_effort: "medium",
            extra: vec![],
        },
        EffortControl {
            label: "a BOM-prefixed matching Effort: medium header",
            body: "Gate: plan\n",
            header_effort: Some("medium"),
            header_prefix: "\u{feff}",
            packet_prefix: "",
            verified_effort: "medium",
            extra: vec![],
        },
        EffortControl {
            label: "an interleaved whitespace and BOM matching Effort: medium header",
            body: "plan\n",
            header_effort: Some("medium"),
            header_prefix: " \u{feff} \t\u{feff}",
            packet_prefix: "",
            verified_effort: "medium",
            extra: vec![],
        },
        EffortControl {
            label: "a BOM-prefixed packet with a matching Effort: medium",
            body: "Gate: plan\n",
            header_effort: Some("medium"),
            header_prefix: "",
            packet_prefix: "\u{feff}",
            verified_effort: "medium",
            extra: vec![],
        },
    ];
    for (index, control) in controls.iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-effort-control-{index}"));
        let python = plan_effort_control(&sandbox, control, &mut failures);
        assert_eq!(python.code, Some(0), "{}: {}", control.label, python.stderr);
    }

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

#[test]
fn gate_record_matches_the_python_helper() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();
    let record = json!({
        "gate": "plan",
        "tier": "medium",
        "acceptance_criteria": ["a"],
        "design": "d",
        "files": ["f.txt"],
        "tests": ["t"],
        "risks": [],
        "rollback": "r",
    });

    // (label, record, the child's final submission).
    let shapes: Vec<(&str, Value, Value)> = vec![
        ("plan record", record.clone(), record.clone()),
        (
            "record under another gate",
            json!({"gate": "review", "tier": "medium", "acceptance_criteria": [], "design": "d", "files": [], "tests": [], "risks": [], "rollback": "r"}),
            json!({"gate": "review", "tier": "medium", "acceptance_criteria": [], "design": "d", "files": [], "tests": [], "risks": [], "rollback": "r"}),
        ),
        (
            "record with an unexpected key",
            json!({"gate": "plan", "tier": "medium", "acceptance_criteria": [], "design": "d", "files": [], "tests": [], "risks": [], "rollback": "r", "extra": 1}),
            json!({"gate": "plan", "tier": "medium", "acceptance_criteria": [], "design": "d", "files": [], "tests": [], "risks": [], "rollback": "r", "extra": 1}),
        ),
        (
            "record with the wrong tier",
            json!({"gate": "plan", "tier": "high", "acceptance_criteria": [], "design": "d", "files": [], "tests": [], "risks": [], "rollback": "r"}),
            json!({"gate": "plan", "tier": "high", "acceptance_criteria": [], "design": "d", "files": [], "tests": [], "risks": [], "rollback": "r"}),
        ),
        (
            "record differing from the child output",
            record.clone(),
            json!({
                "gate": "plan",
                "tier": "medium",
                "acceptance_criteria": ["a"],
                "design": "another design",
                "files": ["f.txt"],
                "tests": ["t"],
                "risks": [],
                "rollback": "r",
            }),
        ),
        (
            "record payload is a list",
            json!([1, 2, 3]),
            json!([1, 2, 3]),
        ),
    ];

    for (index, (label, record_payload, final_payload)) in shapes.iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-record-{index}"));
        let pristine = sandbox.pristine();
        let evid = pristine.join("evid");
        fs::write(evid.join("facts.md"), "facts body\n").expect("facts");
        let key = sha(&evid.join("facts.md"));
        let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
        fs::write(
            evid.join("packet-plan.md"),
            format!("Gate: plan\nTier: medium\nkey: {key}\nhead: {head}\nfacts body\n"),
        )
        .expect("packet");
        fs::write(
            evid.join("rec.json"),
            format!(
                "{}\n",
                serde_json::to_string(record_payload).expect("record")
            ),
        )
        .expect("record file");
        fake(
            &sandbox,
            "t3_thread_read",
            envelope(json!({
                "thread": {
                    "threadId": "child-1",
                    "status": "completed",
                    "latestRunId": "run-1",
                    "parentThreadId": "parent-1",
                    "providerInstanceId": "neon-a",
                    "model": contracts.model.clone(),
                },
                "recentRuns": [{
                    "runId": "run-1",
                    "status": "completed",
                    "providerInstanceId": "neon-a",
                    "model": contracts.model.clone(),
                    "executedModel": contracts.model.clone(),
                }],
                "items": [{
                    "type": "assistant_message",
                    "itemId": "it-1",
                    "text": serde_json::to_string(final_payload).expect("text"),
                }],
            })),
        );
        fake(
            &sandbox,
            "t3_thread_configure",
            envelope(json!({"modelSelection": {
                "instanceId": "neon-a",
                "model": contracts.model.clone(),
                "options": [{"id": contracts.option.clone(), "value": contracts.effort.clone()}],
            }})),
        );
        fake(
            &sandbox,
            "orchestrator_capabilities",
            envelope(json!({"providers": [{
                "providerInstanceId": "neon-a",
                "driverKind": contracts.driver_kind.clone(),
                "canRunChildTask": true,
                "models": [{"id": contracts.model.clone()}],
            }]})),
        );
        let extra = vec![("--record", evid.join("rec.json").display().to_string())];
        let built = gate_args(&sandbox, "plan", "medium", &key, &extra);
        compare(
            &sandbox,
            label,
            "gate_lib.py",
            "gate",
            &built,
            true,
            &mut failures,
        );
    }

    // A record that is not JSON at all, and a missing record file.
    for (index, present) in [true, false].iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-record-raw-{index}"));
        let pristine = sandbox.pristine();
        let evid = pristine.join("evid");
        fs::write(evid.join("facts.md"), "facts body\n").expect("facts");
        let key = sha(&evid.join("facts.md"));
        let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
        fs::write(
            evid.join("packet-plan.md"),
            format!("Gate: plan\nTier: medium\nkey: {key}\nhead: {head}\nfacts body\n"),
        )
        .expect("packet");
        let record = evid.join("rec.json");
        if *present {
            fs::write(&record, "{\n").expect("broken record");
        }
        fake(
            &sandbox,
            "t3_thread_read",
            envelope(json!({
                "thread": {"status": "completed", "parentThreadId": "parent-1", "providerInstanceId": "neon-a", "model": contracts.model.clone()},
                "items": [],
            })),
        );
        fake(
            &sandbox,
            "t3_thread_configure",
            envelope(
                json!({"modelSelection": {"instanceId": "neon-a", "model": contracts.model.clone(), "options": [{"id": contracts.option.clone(), "value": contracts.effort.clone()}]}}),
            ),
        );
        fake(
            &sandbox,
            "orchestrator_capabilities",
            envelope(
                json!({"providers": [{"providerInstanceId": "neon-a", "driverKind": contracts.driver_kind.clone(), "canRunChildTask": true, "models": [{"id": contracts.model.clone()}]}]}),
            ),
        );
        let extra = vec![("--record", record.display().to_string())];
        let built = gate_args(&sandbox, "plan", "medium", &key, &extra);
        compare(
            &sandbox,
            if *present {
                "record is not JSON"
            } else {
                "record file is missing"
            },
            "gate_lib.py",
            "gate",
            &built,
            true,
            &mut failures,
        );
    }

    // The full success path: identical rows, gate file and metrics.
    let sandbox = new_sandbox("gate-success");
    let pristine = sandbox.pristine();
    let evid = pristine.join("evid");
    fs::write(evid.join("facts.md"), "facts body\n").expect("facts");
    let key = sha(&evid.join("facts.md"));
    let head = git_stdout(&pristine.join("repo"), &["rev-parse", "HEAD"]);
    fs::write(
        evid.join("packet-plan.md"),
        format!("Gate: plan\nTier: medium\nkey: {key}\nhead: {head}\nfacts body\n"),
    )
    .expect("packet");
    fs::write(
        evid.join("rec.json"),
        format!("{}\n", serde_json::to_string(&record).expect("record")),
    )
    .expect("record");
    fake(
        &sandbox,
        "t3_thread_read",
        envelope(json!({
            "thread": {
                "threadId": "child-1",
                "status": "completed",
                "latestRunId": "run-1",
                "parentThreadId": "parent-1",
                "providerInstanceId": "neon-a",
                "model": contracts.model.clone(),
            },
            "recentRuns": [{
                "runId": "run-1",
                "status": "completed",
                "providerInstanceId": "neon-a",
                "model": contracts.model.clone(),
                "executedModel": contracts.model.clone(),
            }],
            "items": [{
                "type": "assistant_message",
                "itemId": "it-1",
                "text": serde_json::to_string(&record).expect("text"),
            }],
            "usage": {"inputTokens": 10, "outputTokens": 5, "costUsd": 0},
        })),
    );
    fake(
        &sandbox,
        "t3_thread_configure",
        envelope(json!({"modelSelection": {
            "instanceId": "neon-a",
            "model": contracts.model.clone(),
            "options": [{"id": contracts.option.clone(), "value": contracts.effort.clone()}],
        }})),
    );
    fake(
        &sandbox,
        "orchestrator_capabilities",
        envelope(json!({"providers": [{
            "providerInstanceId": "neon-a",
            "driverKind": contracts.driver_kind.clone(),
            "canRunChildTask": true,
            "models": [{"id": contracts.model.clone()}],
        }]})),
    );
    let extra = vec![
        ("--record", evid.join("rec.json").display().to_string()),
        ("--repo", "ds-agent-skills".to_string()),
    ];
    let built = gate_args(&sandbox, "plan", "medium", &key, &extra);
    let python = compare(
        &sandbox,
        "plan success writes the row, the file and the metrics",
        "gate_lib.py",
        "gate",
        &built,
        true,
        &mut failures,
    );
    assert_eq!(
        python.code,
        Some(0),
        "the plan gate must pass: {}",
        python.stdout
    );
    assert!(
        python
            .files
            .iter()
            .any(|(name, _)| name == &format!("evid/plan-{key}.json")),
        "the gate file must be written"
    );

    // A review round runs `log_metrics`, so its findings file must match too.
    let review_sandbox = new_sandbox("gate-review-success");
    let review_pristine = review_sandbox.pristine();
    let review_evid = review_pristine.join("evid");
    let review_key = "c".repeat(40);
    let review_head = git_stdout(&review_pristine.join("repo"), &["rev-parse", "HEAD"]);
    fs::write(
        review_evid.join("packet-review.md"),
        format!(
            "Gate: review\nTier: medium\nkey: {review_key}\nhead: {review_head}\nreview body\n"
        ),
    )
    .expect("packet");
    let review_record = json!({
        "gate": "review",
        "head_sha": review_key,
        "verdict": "pass",
        "summary": "ok",
        "findings": [{"severity": "nit", "location": "f.txt:1", "failure_scenario": "s", "evidence": "e"}],
    });
    fs::write(
        review_evid.join("rec.json"),
        format!(
            "{}\n",
            serde_json::to_string(&review_record).expect("record")
        ),
    )
    .expect("record");
    fake(
        &review_sandbox,
        "t3_thread_read",
        envelope(json!({
            "thread": {
                "threadId": "child-1",
                "status": "completed",
                "latestRunId": "run-1",
                "parentThreadId": "parent-1",
                "providerInstanceId": "neon-a",
                "model": contracts.model,
            },
            "recentRuns": [{
                "runId": "run-1",
                "status": "completed",
                "providerInstanceId": "neon-a",
                "model": contracts.model,
                "executedModel": contracts.model,
            }],
            "items": [{
                "type": "assistant_message",
                "itemId": "it-1",
                "text": serde_json::to_string(&review_record).expect("text"),
            }],
            "usage": {"inputTokens": 7, "output_tokens": 3, "costUsd": 0},
        })),
    );
    fake(
        &review_sandbox,
        "t3_thread_configure",
        envelope(json!({"modelSelection": {
            "instanceId": "neon-a",
            "model": contracts.model,
            "options": [{"id": contracts.option, "value": contracts.effort}],
        }})),
    );
    fake(
        &review_sandbox,
        "orchestrator_capabilities",
        envelope(json!({"providers": [{
            "providerInstanceId": "neon-a",
            "driverKind": contracts.driver_kind,
            "canRunChildTask": true,
            "models": [{"id": contracts.model}],
        }]})),
    );
    let review_extra = vec![
        (
            "--record",
            review_evid.join("rec.json").display().to_string(),
        ),
        ("--repo", "ds-agent-skills".to_string()),
    ];
    let review_args = gate_args(
        &review_sandbox,
        "review",
        "medium",
        &review_key,
        &review_extra,
    );
    let review_python = compare(
        &review_sandbox,
        "review success writes the findings metrics",
        "gate_lib.py",
        "gate",
        &review_args,
        true,
        &mut failures,
    );
    assert_eq!(
        review_python.code,
        Some(0),
        "the review gate must pass: {}",
        review_python.stdout
    );
    assert!(
        review_python
            .files
            .iter()
            .any(|(name, _)| name == "state/review-metrics/findings.jsonl"),
        "the review metrics must be written"
    );

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// gate hidden helpers
// ---------------------------------------------------------------------------

/// One commit whose tree carries a path that is not UTF-8, which macOS cannot
/// create as a file but git stores and `--numstat -z` reports byte for byte.
#[cfg(unix)]
fn write_non_utf8_entry(repo: &Path) {
    fs::write(repo.join(".gitattributes"), "*.txt -diff\n").expect("gitattributes");
    fs::write(repo.join("cafe.txt"), "text\n").expect("cafe.txt");
    git(repo, &["add", "-A"], DATE);
    git(repo, &["commit", "-qm", "base"], DATE);
    let scratch = repo.join("blob.txt");
    fs::write(&scratch, "more text\n").expect("blob source");
    let hashed = Command::new("git")
        .args(["hash-object", "-w", "--"])
        .arg(&scratch)
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("hash-object");
    assert!(hashed.status.success(), "hash-object");
    let digest = String::from_utf8_lossy(&hashed.stdout).trim().to_string();
    fs::remove_file(&scratch).expect("remove blob source");
    use std::os::unix::ffi::OsStrExt;
    let mut name = std::ffi::OsString::from("caf");
    name.push(std::ffi::OsStr::from_bytes(b"\xe9.txt"));
    let cacheinfo = std::ffi::OsString::from(format!("100644,{digest},"));
    let mut spec = cacheinfo;
    spec.push(&name);
    let added = Command::new("git")
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(&spec)
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("update-index");
    assert!(added.status.success(), "update-index");
    git(repo, &["commit", "-qm", "two"], DATE);
}

#[test]
fn gate_hidden_helpers_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures: Vec<String> = Vec::new();

    // packet-check: the source is stripped with str.strip(), which also takes
    // the ASCII separators PowerShell copy-paste leaves behind.
    for (index, (label, source)) in [
        ("packet binds the source", "gate body\n"),
        (
            "packet binds a source with trailing separators",
            "gate body\n\x1c\x1d\n",
        ),
        (
            "packet binds a source with a leading separator",
            "\x1c gate body\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("gate-packet-{index}"));
        let evid = sandbox.pristine().join("evid");
        let key = "b".repeat(64);
        let head = "c".repeat(40);
        fs::write(evid.join("source.md"), source).expect("source");
        fs::write(
            evid.join("packet-plan.md"),
            format!(
                "# packet\nkey {key}\nGate: plan\nTier: medium\nhead {head}\nbase origin/main\n\n{source}\n"
            ),
        )
        .expect("packet");
        let positional = args(&[
            &sandbox
                .work()
                .join("evid/packet-plan.md")
                .display()
                .to_string(),
            "plan",
            &key,
            &sandbox.work().join("evid/source.md").display().to_string(),
            "origin/main",
            "medium",
            &head,
            "0",
        ]);
        let mut rust_args = args(&["packet-check"]);
        rust_args.extend(positional.iter().cloned());
        compare_gate_code(
            &sandbox,
            label,
            PY_PACKET_CHECK,
            &positional,
            &rust_args,
            &mut failures,
        );
    }

    // binary-check: a path holding a byte that is not UTF-8 must still find its
    // blob, and a file git calls binary but that holds text must refuse.
    #[cfg(unix)]
    let binary_cases: &[(&str, bool)] = &[
        ("binary guard sees a non-UTF-8 path", true),
        ("binary guard on a clean repo", false),
    ];
    #[cfg(not(unix))]
    let binary_cases: &[(&str, bool)] = &[("binary guard on a clean repo", false)];
    for (index, (label, non_utf8)) in binary_cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("gate-binary-{index}"));
        let repo = sandbox.pristine().join("repo");
        if *non_utf8 {
            write_non_utf8_entry(&repo);
        } else {
            fs::write(repo.join("more.txt"), "more\n").expect("more.txt");
            git(&repo, &["add", "-A"], DATE);
            git(&repo, &["commit", "-qm", "two"], DATE);
        }
        let positional = args(&["HEAD~1"]);
        let mut rust_args = args(&["binary-check"]);
        rust_args.extend(positional.iter().cloned());
        let outcome = compare_gate_code(
            &sandbox,
            label,
            PY_BINARY_CHECK,
            &positional,
            &rust_args,
            &mut failures,
        );
        if *non_utf8 {
            assert_eq!(
                outcome.code,
                Some(1),
                "the guard must refuse a text blob behind a non-UTF-8 path"
            );
        }
    }

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// implement
// ---------------------------------------------------------------------------

#[test]
fn implement_helpers_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();

    // check, laststart and row on the same log shapes.
    let log_shapes: Vec<(&str, Vec<Value>)> = vec![
        ("empty log", vec![]),
        (
            "valid rows",
            vec![
                json!({"route": "", "status": "start", "step": "main"}),
                json!({"route": contracts.implementer.clone(), "model": contracts.implementer_id.clone(), "effort": contracts.implementer_effort.clone(), "status": "done", "cost_usd": 0}),
                json!({"route": "", "status": "discarded"}),
            ],
        ),
        (
            "off-route row",
            vec![
                json!({"route": "sonnet", "model": "claude-sonnet-5-5", "effort": "high", "status": "done"}),
            ],
        ),
        (
            "wrong model row",
            vec![
                json!({"route": contracts.implementer.clone(), "model": "beam-free", "effort": contracts.implementer_effort.clone(), "status": "done"}),
            ],
        ),
        (
            "non-zero cost",
            vec![
                json!({"route": contracts.implementer.clone(), "model": contracts.implementer_id.clone(), "effort": contracts.implementer_effort.clone(), "status": "done", "cost_usd": 1}),
            ],
        ),
        ("not JSON rows", vec![json!("plain string"), json!(5)]),
        (
            "trailing start",
            vec![json!({"route": "", "status": "start", "step": "main"})],
        ),
    ];
    for (index, (label, rows)) in log_shapes.iter().enumerate() {
        let sandbox = new_sandbox(&format!("implement-check-{index}"));
        write_rows(&sandbox.pristine().join("evid"), "impl.log", rows);
        let evid = sandbox.work().join("evid").display().to_string();
        for command in [
            args(&["check", &evid]),
            args(&["laststart", &evid]),
            args(&[
                "row", &evid, "main", "1", "ps", "medium", "route", "model", "effort", "done",
                "why", "sid", "4", "5", "0",
            ]),
        ] {
            compare(
                &sandbox,
                &format!("{label} / {}", command[0]),
                "implement_lib.py",
                "implement",
                &command,
                false,
                &mut failures,
            );
        }
    }

    // float()/int() conversions: underscores, signs, surrounding whitespace and
    // the affinities float() accepts. A cost the port cannot read must not fall
    // back to 0.0, which would slip under the cap.
    for (index, cost) in [
        "7_0", " 3 ", "+2", "1_0.5", "1e1", "inf", "INFINITY", "7__0", "_7", "-1", "0.0001",
        "nonsense",
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-number-{index}"));
        write_rows(
            &sandbox.pristine().join("evid"),
            "impl.log",
            &[json!({
                "route": contracts.implementer.clone(),
                "model": contracts.implementer_id.clone(),
                "effort": contracts.implementer_effort.clone(),
                "status": "done",
                "cost_usd": cost,
            })],
        );
        let evid = sandbox.work().join("evid").display().to_string();
        for command in [
            args(&["check", &evid]),
            args(&[
                "row", &evid, "main", "1_0", "ps", "medium", "route", "model", "effort", "done",
                "why", "sid", " 4 ", "+5", cost,
            ]),
        ] {
            compare(
                &sandbox,
                &format!("cost {cost:?} / {}", command[0]),
                "implement_lib.py",
                "implement",
                &command,
                false,
                &mut failures,
            );
        }
    }

    // plan: accepted, and every way a plan row is refused.
    struct PlanCase {
        label: &'static str,
        route: &'static str,
        provenance: &'static str,
        delete_file: bool,
        no_row: bool,
    }
    let plan_cases = [
        PlanCase {
            label: "plan accepted",
            route: "plan",
            provenance: "t3-verified",
            delete_file: false,
            no_row: false,
        },
        PlanCase {
            label: "no plan row",
            route: "plan",
            provenance: "t3-verified",
            delete_file: false,
            no_row: true,
        },
        PlanCase {
            label: "plan on another route",
            route: "other",
            provenance: "t3-verified",
            delete_file: false,
            no_row: false,
        },
        PlanCase {
            label: "plan without provenance",
            route: "plan",
            provenance: "provisional",
            delete_file: false,
            no_row: false,
        },
        PlanCase {
            label: "plan file is missing",
            route: "plan",
            provenance: "t3-verified",
            delete_file: true,
            no_row: false,
        },
    ];
    for (index, case) in plan_cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("implement-plan-{index}"));
        let pristine = sandbox.pristine();
        let evid = pristine.join("evid");
        let file_name = "plan-k.json";
        let payload = json!({"gate": "plan", "tier": "medium", "acceptance_criteria": ["a"], "design": "d", "files": ["src/a.txt"], "tests": ["t"], "risks": [], "rollback": "r"});
        let digest = write_gate_file(&evid, file_name, payload);
        if case.delete_file {
            fs::remove_file(evid.join(file_name)).expect("remove the plan file");
        }
        let route = match case.route {
            "other" => "other".to_string(),
            _ => contracts.route.clone(),
        };
        let mut rows = vec![json!({
            "gate": "plan",
            "status": "ok",
            "route": route,
            "model": contracts.model.clone(),
            "effort": contracts.effort.clone(),
            "account": "neon-a",
            "driver_kind": contracts.driver_kind.clone(),
            "provenance_mode": case.provenance,
            "engine": "t3-delegate",
            "file": file_name,
            "file_sha256": digest,
            "key": "k",
            "session_id": "child-1",
            "parent_thread_id": "parent-1",
        })];
        if case.no_row {
            rows.clear();
        }
        write_rows(&evid, "gates.log", &rows);
        let evid_text = sandbox.work().join("evid").display().to_string();
        compare(
            &sandbox,
            case.label,
            "implement_lib.py",
            "implement",
            &args(&["plan", &evid_text, "main"]),
            false,
            &mut failures,
        );
    }

    // brief: with the installed tdd skill beside the skill folder, and without.
    for (index, with_tdd) in [true, false].iter().enumerate() {
        let sandbox = new_sandbox(&format!("implement-brief-{index}"));
        let pristine = sandbox.pristine();
        if *with_tdd {
            let tdd = pristine.join("tdd");
            fs::create_dir_all(&tdd).expect("tdd dir");
            fs::write(
                tdd.join("SKILL.md"),
                "---\nname: tdd\ndescription: x\n---\nTDD-BODY\n",
            )
            .expect("tdd skill");
            fs::write(tdd.join("tests.md"), "TESTS-BODY\n").expect("tdd tests");
            fs::write(tdd.join("mocking.md"), "MOCK-BODY\n").expect("tdd mocking");
        }
        let evid = pristine.join("evid");
        let plan_path = evid.join("plan.json");
        fs::write(
            &plan_path,
            serde_json::to_string(&json!({"structured_output": {
                "gate": "plan", "tier": "medium",
                "acceptance_criteria": ["a", "b"], "design": "the design",
                "files": ["src/a.txt", "tests/"], "tests": ["t1"],
                "rollback": "r",
            }}))
            .expect("plan"),
        )
        .expect("plan file");
        fs::write(evid.join("notes.md"), "NOTE-MARK\n").expect("notes");
        let template = sandbox.work().join("skill/implementer-brief.md");
        let worktree = sandbox.work().join("repo");
        let out = sandbox.work().join("evid/brief.md");
        let notes = sandbox.work().join("evid/notes.md");
        compare(
            &sandbox,
            if *with_tdd {
                "brief with the installed tdd skill"
            } else {
                "brief without a tdd skill"
            },
            "implement_lib.py",
            "implement",
            &args(&[
                "brief",
                &template.display().to_string(),
                &plan_path.display().to_string(),
                &worktree.display().to_string(),
                &notes.display().to_string(),
                &out.display().to_string(),
            ]),
            false,
            &mut failures,
        );
    }

    // sid and leak read one events file.
    for (index, (label, text)) in [
        ("sid found", "{\"sessionID\": \"ses_abc-1\"}\n"),
        ("sid rejected shape", "{\"sessionID\": \"not a session\"}\n"),
        ("sid without the key", "{\"sessionID\": 5}\n"),
        ("sid empty file", ""),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-sid-{index}"));
        fs::write(sandbox.pristine().join("evid/events.jsonl"), text).expect("events");
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &args(&[
                "sid",
                &sandbox
                    .work()
                    .join("evid/events.jsonl")
                    .display()
                    .to_string(),
            ]),
            false,
            &mut failures,
        );
    }
    for (index, (label, text)) in [
        (
            "leak in this turn",
            "{\"type\": \"text\", \"part\": {\"text\": \"<|tool_calls_cbegin|>\"}}\n",
        ),
        (
            "leak quoted by a tool output",
            "{\"type\": \"tool\", \"part\": {\"output\": \"<|tool_calls_cbegin|>\"}}\n",
        ),
        (
            "no leak",
            "{\"type\": \"text\", \"part\": {\"text\": \"fine\"}}\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-leak-{index}"));
        fs::write(sandbox.pristine().join("evid/events.jsonl"), text).expect("events");
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &args(&[
                "leak",
                &sandbox
                    .work()
                    .join("evid/events.jsonl")
                    .display()
                    .to_string(),
            ]),
            false,
            &mut failures,
        );
    }

    // dsclass: export shape, cost cap, model and provider errors.
    let assistant = json!({"type": "assistant", "model": {
        "providerID": contracts.implementer_provider.clone(),
        "id": contracts.implementer_id.clone(),
        "variant": contracts.implementer_effort.clone(),
    }});
    let exports: Vec<(&str, Value, &str)> = vec![
        (
            "dsclass ok",
            json!({"info": {"id": "ses_1", "tokens": {"input": 10, "output": 5}, "cost": 0},
                   "messages": [assistant.clone()]}),
            "ses_1",
        ),
        (
            "dsclass over the cost cap",
            json!({"info": {"id": "ses_1", "cost": 6, "tokens": {"input": 1, "output": 2}},
                   "messages": [assistant.clone()]}),
            "ses_1",
        ),
        (
            "dsclass negative cost",
            json!({"info": {"id": "ses_1", "cost": -1, "tokens": {}},
                   "messages": [assistant.clone()]}),
            "ses_1",
        ),
        (
            "dsclass another session",
            json!({"info": {"id": "ses_2", "tokens": {}}, "messages": []}),
            "ses_1",
        ),
        (
            "dsclass a free model",
            json!({"info": {"id": "ses_1", "tokens": {}},
                   "messages": [{"type": "assistant", "model": {"providerID": contracts.implementer_provider.clone(), "id": "beam-free", "variant": contracts.implementer_effort.clone()}}]}),
            "ses_1",
        ),
        (
            "dsclass a provider error",
            json!({"info": {"id": "ses_1", "tokens": {}},
                   "messages": [{"type": "assistant", "model": {"providerID": contracts.implementer_provider.clone(), "id": contracts.implementer_id.clone(), "variant": contracts.implementer_effort.clone()}, "error": {"type": "provider.go-limit"}}]}),
            "ses_1",
        ),
        (
            "dsclass no session",
            json!({"info": {"id": "ses_1", "tokens": {}}, "messages": []}),
            "-",
        ),
    ];
    for (index, (label, export, session)) in exports.iter().enumerate() {
        let sandbox = new_sandbox(&format!("implement-dsclass-{index}"));
        let evid = sandbox.pristine().join("evid");
        fs::write(
            evid.join("export.json"),
            serde_json::to_string(export).expect("export"),
        )
        .expect("export file");
        fs::write(
            evid.join("events.jsonl"),
            "{\"type\": \"step_finish\", \"part\": {\"cost\": 0.25}}\n",
        )
        .expect("events");
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &args(&[
                "dsclass",
                &sandbox
                    .work()
                    .join("evid/export.json")
                    .display()
                    .to_string(),
                &sandbox
                    .work()
                    .join("evid/events.jsonl")
                    .display()
                    .to_string(),
                session,
            ]),
            false,
            &mut failures,
        );
    }

    // pids and reap on a directory no process works in.
    for command in ["pids", "reap"] {
        let sandbox = new_sandbox(&format!("implement-{command}"));
        fs::create_dir_all(sandbox.pristine().join("empty")).expect("empty dir");
        compare(
            &sandbox,
            command,
            "implement_lib.py",
            "implement",
            &args(&[
                command,
                &sandbox.work().join("empty").display().to_string(),
                "1",
            ]),
            false,
            &mut failures,
        );
    }

    // A `ps` that cannot report the parent chain is a hard error, exactly like a
    // failing `lsof`: an empty ancestor set would let the reaper signal its own
    // caller. The fake `ps` exits 1 and leaves the rest of `PATH` alone.
    let sandbox = new_sandbox("implement-ps-fails");
    let fake = sandbox.pristine().join("psbin");
    fs::create_dir_all(&fake).expect("fake bin");
    fs::write(fake.join("ps"), "#!/bin/sh\nexit 1\n").expect("fake ps");
    set_executable(&fake.join("ps"));
    fs::create_dir_all(sandbox.pristine().join("empty")).expect("empty dir");
    let path = format!(
        "{}:{}",
        fake.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for command in ["pids", "reap"] {
        compare_env(
            &sandbox,
            &format!("{command} without a usable ps"),
            "implement_lib.py",
            "implement",
            &args(&[
                command,
                &sandbox.work().join("empty").display().to_string(),
                "1",
            ]),
            &[("PATH", path.clone())],
            &mut failures,
        );
    }

    // An `impl.log` that cannot be appended fails `row` like Python's raise.
    let sandbox = new_sandbox("implement-logdir");
    fs::create_dir_all(sandbox.pristine().join("evid/impl.log")).expect("dir as log");
    let evid = sandbox.work().join("evid").display().to_string();
    compare_partial(
        &sandbox,
        "row with impl.log as a directory",
        "implement_lib.py",
        "implement",
        &args(&[
            "row", &evid, "main", "1", "ps", "medium", "route", "model", "effort", "done", "why",
            "sid", "4", "5", "0",
        ]),
        &[],
        &mut failures,
    );

    // A deep events line is refused instead of skipped: CPython reads it, so this
    // is a documented stricter refusal that keeps a hidden step or delimiter from
    // passing the guard.
    let sandbox = new_sandbox("implement-deep-events");
    let deep_event = format!(
        "{{\"type\": \"text\", \"part\": {{\"text\": \"x\", \"deep\": {}{}}}}}\n",
        "[".repeat(600),
        "]".repeat(600)
    );
    fs::write(sandbox.pristine().join("evid/events.jsonl"), deep_event).expect("events");
    let lens = args(&[
        "leak",
        &sandbox
            .work()
            .join("evid/events.jsonl")
            .display()
            .to_string(),
    ]);
    sandbox.reset();
    let python = sandbox.run(Some("implement_lib.py"), None, &lens, None, false);
    sandbox.reset();
    let rust = sandbox.run(None, Some("implement"), &lens, None, false);
    assert_eq!(python.code, Some(0), "python: {python:?}");
    assert_eq!(python.stdout, "-\n", "python: {python:?}");
    assert_eq!(rust.code, Some(1), "rust: {rust:?}");
    assert_eq!(rust.stdout, "", "rust: {rust:?}");

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

fn final_args(sandbox: &Sandbox, plan_sha: &str, base: &str, contracts: &Contracts) -> Vec<String> {
    args(&[
        "final",
        &sandbox.work().join("evid").display().to_string(),
        &sandbox.work().join("repo").display().to_string(),
        &sandbox.work().join("evid/plan.json").display().to_string(),
        "main-r1",
        "main",
        "1",
        plan_sha,
        "medium",
        &contracts.implementer.clone(),
        &contracts.implementer_id.clone(),
        &contracts.implementer_effort.clone(),
        "ses_1",
        "10",
        "5",
        "0",
        "-",
        base,
    ])
}

fn write_final_plan(pristine: &Path, files: &[&str]) -> String {
    let plan = json!({"structured_output": {
        "gate": "plan", "tier": "medium",
        "acceptance_criteria": ["a"], "design": "d",
        "files": files, "tests": ["t"], "rollback": "r",
    }});
    write_plan_document(pristine, &plan)
}

/// Write an arbitrary plan document and return its sha256.
fn write_plan_document(pristine: &Path, document: &Value) -> String {
    let plan_path = pristine.join("evid/plan.json");
    fs::write(&plan_path, serde_json::to_string(document).expect("plan")).expect("plan file");
    sha(&plan_path)
}

/// A repo whose only change is `path`, committed as the base, with a `done`
/// result file, ready for `final`.
fn final_repo(pristine: &Path, seed: &[&str], path: &str) -> String {
    let repo = pristine.join("repo");
    fs::create_dir_all(repo.join("src")).expect("src");
    for name in seed {
        fs::create_dir_all(repo.join(name).parent().expect("parent")).expect("seed dir");
        fs::write(repo.join(name), "a\n").expect("seed file");
    }
    fs::write(repo.join("bun.lock"), "lock\n").expect("lock");
    git(&repo, &["add", "-A"], DATE);
    git(&repo, &["commit", "-qm", "base"], DATE);
    let base = git_stdout(&repo, &["rev-parse", "HEAD"]);
    fs::create_dir_all(repo.join(path).parent().expect("parent")).expect("probe dir");
    fs::write(repo.join(path), "x\n").expect("probe file");
    fs::create_dir_all(repo.join(".impl")).expect(".impl");
    fs::write(
        repo.join(".impl/result.json"),
        "{\"status\": \"done\", \"tests_run\": [], \"not_checked\": []}",
    )
    .expect("result");
    base
}

#[test]
fn implement_final_matches_the_python_helper() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();

    struct Case {
        label: &'static str,
        result: Option<Value>,
        escalation: bool,
    }
    let cases = [
        Case {
            label: "done round keeps the change",
            result: Some(
                json!({"status": "done", "tests_run": ["t"], "not_checked": ["device check"]}),
            ),
            escalation: false,
        },
        Case {
            label: "escalation round",
            result: Some(json!({"status": "escalate", "tests_run": [], "not_checked": []})),
            escalation: true,
        },
        Case {
            label: "escalate without escalation.md",
            result: Some(json!({"status": "escalate"})),
            escalation: false,
        },
        Case {
            label: "missing result file",
            result: None,
            escalation: false,
        },
        Case {
            label: "not_checked is not a list",
            result: Some(json!({"status": "done", "not_checked": "none"})),
            escalation: false,
        },
    ];

    for (index, case) in cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("implement-final-{index}"));
        let pristine = sandbox.pristine();
        let repo = pristine.join("repo");
        fs::create_dir_all(repo.join("src")).expect("src");
        fs::write(repo.join("src/a.txt"), "a\n").expect("source");
        fs::write(repo.join("bun.lock"), "lock\n").expect("lock");
        git(&repo, &["add", "-A"], DATE);
        git(&repo, &["commit", "-qm", "base"], DATE);
        fs::write(repo.join("src/a.txt"), "b\n").expect("edit");
        fs::create_dir_all(repo.join(".impl")).expect(".impl");
        if let Some(result) = &case.result {
            fs::write(
                repo.join(".impl/result.json"),
                serde_json::to_string(result).expect("result"),
            )
            .expect("result file");
        }
        if case.escalation {
            fs::write(repo.join(".impl/escalation.md"), "escalated\n").expect("escalation");
        }
        let base = git_stdout(&repo, &["rev-parse", "HEAD"]);
        let plan_sha = write_final_plan(&pristine, &["src/a.txt", "tests/", "bun.lock"]);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        compare(
            &sandbox,
            case.label,
            "implement_lib.py",
            "implement",
            &built,
            false,
            &mut failures,
        );
    }

    // A change outside the plan, a lockfile change, a deleted test and an added
    // skip marker.
    for (index, (label, mutate)) in [
        ("scope violation", "echo x > other.txt"),
        ("lockfile change", "echo y >> bun.lock"),
        ("deleted test", "rm tests/a.test.js"),
        (
            "added skip marker",
            "printf \"it.sk%s('y', () => {})\\n\" ip >> tests/a.test.js",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-final-fail-{index}"));
        let pristine = sandbox.pristine();
        let repo = pristine.join("repo");
        fs::create_dir_all(repo.join("tests")).expect("tests");
        fs::write(repo.join("src.txt"), "a\n").expect("source");
        fs::write(repo.join("tests/a.test.js"), "it('x', () => {})\n").expect("test");
        fs::write(repo.join("bun.lock"), "lock\n").expect("lock");
        git(&repo, &["add", "-A"], DATE);
        git(&repo, &["commit", "-qm", "base"], DATE);
        let base = git_stdout(&repo, &["rev-parse", "HEAD"]);
        let status = Command::new("sh")
            .args(["-c", mutate])
            .current_dir(&repo)
            .status()
            .expect("mutation runs");
        assert!(status.success(), "mutation {mutate}");
        fs::create_dir_all(repo.join(".impl")).expect(".impl");
        fs::write(
            repo.join(".impl/result.json"),
            "{\"status\": \"done\", \"tests_run\": [], \"not_checked\": []}",
        )
        .expect("result");
        let plan_sha = write_final_plan(&pristine, &["src.txt", "tests/", "bun.lock"]);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &built,
            false,
            &mut failures,
        );
    }

    // `test.todo(`, `xit(` and a marker that only looks like one (`mytest.todo`).
    for (index, (label, marker)) in [
        ("test.todo skip marker", "test.todo('y')"),
        ("xit skip marker", "xit('y', () => {})"),
        ("xdescribe skip marker", "xdescribe('y', () => {})"),
        ("it.todo skip marker", "it.todo('y')"),
        (
            "a marker without a leading word boundary",
            "mytest.todo('y')",
        ),
        (
            "a marker with a Unicode word before it",
            "\u{e9}test.todo('y')",
        ),
        // These three are *not* word characters to CPython's `\b` (a circled A, a
        // spacing mark and a combining mark), so the marker after them matches.
        // Rust's `is_alphanumeric` counted all three and missed the marker.
        ("a marker after a circled A", "\u{24b6}xit(1)"),
        ("a marker before a circled A", "test.todo\u{24b6}(1)"),
        ("a marker after a spacing mark", "\u{93e}xit(1)"),
        ("a marker after a combining mark", "\u{345}xit(1)"),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-final-skip-{index}"));
        let pristine = sandbox.pristine();
        let repo = pristine.join("repo");
        fs::create_dir_all(repo.join("tests")).expect("tests");
        fs::write(repo.join("tests/a.test.js"), "it('x', () => {})\n").expect("test");
        git(&repo, &["add", "-A"], DATE);
        git(&repo, &["commit", "-qm", "base"], DATE);
        let base = git_stdout(&repo, &["rev-parse", "HEAD"]);
        let mut text = fs::read_to_string(repo.join("tests/a.test.js")).expect("read test");
        text.push_str(&format!("{marker}\n"));
        fs::write(repo.join("tests/a.test.js"), text).expect("append marker");
        fs::create_dir_all(repo.join(".impl")).expect(".impl");
        fs::write(
            repo.join(".impl/result.json"),
            "{\"status\": \"done\", \"tests_run\": [], \"not_checked\": []}",
        )
        .expect("result");
        let plan_sha = write_final_plan(&pristine, &["tests/"]);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &built,
            false,
            &mut failures,
        );
    }

    // An unreadable file inside the scope fails the round, exactly as Python's
    // `open(...).read()` raises: it is never "no new dependency" or "no skip
    // marker". The content lives in the fixture and the mode is stripped from the
    // work copy, because `fs::copy` cannot copy a file it may not read. CPython
    // reports the raise as a traceback, so stderr is left out (`compare_partial`);
    // the exit code, stdout and the files written are what the shell consumes.
    for (index, (label, path, mutate)) in [
        (
            "an unreadable package.json",
            "package.json",
            "printf '{\"devDependencies\": {\"left-pad\": \"1\"}}\\n' > package.json",
        ),
        (
            "an unreadable untracked test file",
            "tests/b.test.js",
            "printf \"it.sk%s('y')\\n\" ip > tests/b.test.js",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-final-unreadable-{index}"));
        let pristine = sandbox.pristine();
        let repo = pristine.join("repo");
        fs::create_dir_all(repo.join("src")).expect("src");
        fs::create_dir_all(repo.join("tests")).expect("tests");
        fs::write(repo.join("src/base.txt"), "a\n").expect("source");
        fs::write(repo.join("tests/a.test.js"), "it('x', () => {})\n").expect("test");
        fs::write(repo.join("package.json"), "{\"devDependencies\": {}}\n").expect("package");
        git(&repo, &["add", "-A"], DATE);
        git(&repo, &["commit", "-qm", "base"], DATE);
        let base = git_stdout(&repo, &["rev-parse", "HEAD"]);
        let status = Command::new("sh")
            .args(["-c", mutate])
            .current_dir(&repo)
            .status()
            .expect("mutation runs");
        assert!(status.success(), "mutation {mutate}");
        fs::create_dir_all(repo.join(".impl")).expect(".impl");
        fs::write(
            repo.join(".impl/result.json"),
            "{\"status\": \"done\", \"tests_run\": [], \"not_checked\": []}",
        )
        .expect("result");
        let plan_sha = write_final_plan(&pristine, &["src/", "tests/", "package.json"]);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        sandbox.reset();
        deny(&sandbox.work().join("repo").join(path));
        let python = sandbox.run(Some("implement_lib.py"), None, &built, None, false);
        sandbox.reset();
        deny(&sandbox.work().join("repo").join(path));
        let rust = sandbox.run(None, Some("implement"), &built, None, false);
        if python.code != rust.code || python.stdout != rust.stdout || python.files != rust.files {
            failures.push(describe(label, &python, &rust));
        }
    }

    // `fnmatch` classes: only `!` negates, `^` is a member, a leading `]` is a
    // member, and a closed class never falls back to a literal bracket.
    for (index, (label, pattern, path)) in [
        (
            "a caret class rejects an unlisted letter",
            "src/[^a]*",
            "src/b.txt",
        ),
        ("a caret matches itself", "src/[^a]*", "src/^x.txt"),
        ("a bang negates", "src/[!a]*", "src/b.txt"),
        ("a bang excludes its member", "src/[!a]*", "src/a.txt"),
        ("a leading bracket is a member", "src/[]]x", "src/]x"),
        ("a closed class is not a literal bracket", "[a]x", "[a]x"),
        ("a range", "src/[a-c]*", "src/b.txt"),
        ("an empty range never matches", "src/[z-a]*", "src/b.txt"),
        (
            "an unclosed class is a literal bracket",
            "src/[ab",
            "src/[ab",
        ),
        // A range may start at an escaped atom: `[!--z]` is `[^\--z]`,
        // `[[-_]` is `[\[-_]` and `[_\-_]` is `[_\\-_]`. Reading them as single
        // members made the negated class match a path Python rejects.
        (
            "a range starts at an escaped bang",
            "src/[!--z]*",
            "src/a.txt",
        ),
        (
            "a leading bracket starts a range",
            "src/[[-_]*",
            "src/-x.txt",
        ),
        (
            "an escaped dash starts a range",
            "src/[_\\-_]*",
            "src/-x.txt",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-final-class-{index}"));
        let pristine = sandbox.pristine();
        let base = final_repo(&pristine, &["src/base.txt"], path);
        let plan_sha = write_final_plan(&pristine, &[pattern, "bun.lock"]);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &built,
            false,
            &mut failures,
        );
    }

    // Agent config is matched with `re.IGNORECASE`'s fold, so a long `s` (which
    // APFS opens as `s`) is agent config and needs an exact plan entry.
    for (index, (label, files, path)) in [
        (
            "a long s in AGENTS.md",
            vec!["docs/"],
            "docs/AGENT\u{17f}.md",
        ),
        (
            "a long s does not match an exact entry",
            vec!["docs/", "docs/AGENTS.md"],
            "docs/AGENT\u{17f}.md",
        ),
        (
            "an exact agent config entry still passes",
            vec!["docs/", "docs/AGENTS.md"],
            "docs/AGENTS.md",
        ),
        (
            "a trailing newline still ends the name",
            vec!["docs/"],
            "docs/AGENTS.md\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-final-config-{index}"));
        let pristine = sandbox.pristine();
        let base = final_repo(&pristine, &["src/base.txt"], path);
        let plan_sha = write_final_plan(&pristine, files);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &built,
            false,
            &mut failures,
        );
    }

    // `plan()` replaces the document with `structured_output` whenever the key is
    // present, so a `null` (or a list) is an empty plan and never the outer object.
    for (index, (label, document)) in [
        (
            "structured_output is null",
            json!({"structured_output": null, "files": ["src/a.txt"]}),
        ),
        (
            "structured_output is a list",
            json!({"structured_output": [], "files": ["src/a.txt"]}),
        ),
        (
            "a document without structured_output",
            json!({"files": ["src/a.txt"]}),
        ),
        (
            "structured_output is an object",
            json!({"structured_output": {"files": ["src/a.txt"]}}),
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-final-plan-shape-{index}"));
        let pristine = sandbox.pristine();
        let base = final_repo(&pristine, &["src/base.txt"], "src/a.txt");
        let plan_sha = write_plan_document(&pristine, document);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        compare(
            &sandbox,
            label,
            "implement_lib.py",
            "implement",
            &built,
            false,
            &mut failures,
        );
    }

    // A package.json the helper cannot parse fails the round instead of finding
    // no dependencies; a document past the port's own nesting cap does the same
    // (CPython reads deeper, so that case is a documented stricter refusal).
    for (index, label) in [
        "a package.json that is not JSON",
        "a package.json with a deep tail",
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("implement-final-package-{index}"));
        let pristine = sandbox.pristine();
        let repo = pristine.join("repo");
        fs::create_dir_all(repo.join("src")).expect("src");
        fs::write(repo.join("src/base.txt"), "a\n").expect("base");
        fs::write(repo.join("package.json"), "{\"devDependencies\": {}}\n").expect("package.json");
        git(&repo, &["add", "-A"], DATE);
        git(&repo, &["commit", "-qm", "base"], DATE);
        let base = git_stdout(&repo, &["rev-parse", "HEAD"]);
        let text = if index == 0 {
            "{\"devDependencies\": ".to_string()
        } else {
            format!(
                "{{\"devDependencies\": {{}}, \"dependencies\": {{\"evil-pkg\": \"1\"}}, \"x\": {}{}}}",
                "[".repeat(600),
                "]".repeat(600)
            )
        };
        fs::write(repo.join("package.json"), text).expect("package.json");
        fs::create_dir_all(repo.join(".impl")).expect(".impl");
        fs::write(
            repo.join(".impl/result.json"),
            "{\"status\": \"done\", \"tests_run\": [], \"not_checked\": []}",
        )
        .expect("result");
        let plan_sha = write_final_plan(&pristine, &["package.json"]);
        let built = final_args(&sandbox, &plan_sha, &base, &contracts);
        if index == 0 {
            compare(
                &sandbox,
                label,
                "implement_lib.py",
                "implement",
                &built,
                false,
                &mut failures,
            );
            continue;
        }
        sandbox.reset();
        let python = sandbox.run(Some("implement_lib.py"), None, &built, None, false);
        sandbox.reset();
        let rust = sandbox.run(None, Some("implement"), &built, None, false);
        assert_eq!(python.code, Some(0), "python: {python:?}");
        assert!(
            python
                .stdout
                .starts_with("failed\tnew dependency: evil-pkg"),
            "python: {}",
            python.stdout
        );
        // Documented deviation: the port refuses any document deeper than 500
        // levels, so it cannot name the dependency CPython would find. It fails
        // the same round for the same reason (an unparsable package.json) instead
        // of reporting the worktree clean.
        assert_eq!(rust.code, Some(0), "rust: {rust:?}");
        assert!(
            rust.stdout
                .starts_with("failed\tpackage.json is not parseable"),
            "rust: {}",
            rust.stdout
        );
    }

    // An `impl.log` that cannot be appended fails the round with no verdict,
    // exactly like Python's raise, instead of reporting `done`.
    let sandbox = new_sandbox("implement-final-logdir");
    let pristine = sandbox.pristine();
    let base = final_repo(&pristine, &["src/base.txt"], "src/a.txt");
    fs::create_dir_all(pristine.join("evid/impl.log")).expect("dir as log");
    let plan_sha = write_final_plan(&pristine, &["src/a.txt"]);
    let built = final_args(&sandbox, &plan_sha, &base, &contracts);
    compare_partial(
        &sandbox,
        "impl.log as a directory",
        "implement_lib.py",
        "implement",
        &built,
        &[],
        &mut failures,
    );

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// premerge
// ---------------------------------------------------------------------------

/// A bare origin, a feature clone at `repo` and a moved `origin/main`, so the
/// feature's PR diff survives a merge commit.
fn build_premerge_repo(pristine: &Path) -> (String, String) {
    let origin = pristine.join("origin.git");
    let seed = pristine.join("seed");
    fs::create_dir_all(&seed).expect("seed");
    let bare = Command::new("git")
        .args(["init", "-q", "--bare", "-b", "main"])
        .arg(&origin)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git init --bare");
    assert!(bare.status.success(), "bare origin");
    git(&seed, &["init", "-q", "-b", "main"], DATE);
    fs::write(seed.join("f.txt"), "a\n").expect("f.txt");
    git(&seed, &["add", "-A"], DATE);
    git(&seed, &["commit", "-qm", "base"], DATE);
    git(
        &seed,
        &["remote", "add", "origin", &origin.display().to_string()],
        DATE,
    );
    git(&seed, &["push", "-q", "origin", "main"], DATE);
    git(&seed, &["remote", "set-head", "origin", "main"], DATE);

    let repo = pristine.join("repo");
    let _ = fs::remove_dir_all(&repo);
    clone(&origin, &repo);
    fs::write(repo.join("pr.txt"), "pr\n").expect("pr.txt");
    git(&repo, &["add", "pr.txt"], DATE);
    git(&repo, &["commit", "-qm", "pr"], "2026-11-20T00:00:00Z");

    let other = pristine.join("other");
    clone(&origin, &other);
    fs::write(other.join("n.txt"), "n\n").expect("n.txt");
    git(&other, &["add", "n.txt"], "2026-11-24T00:00:00Z");
    git(
        &other,
        &["commit", "-qm", "main moves"],
        "2026-11-24T00:00:00Z",
    );
    git(
        &other,
        &["push", "-q", "origin", "main"],
        "2026-11-24T00:00:00Z",
    );

    git(&repo, &["fetch", "-q", "origin"], DATE);
    git(
        &repo,
        &["merge", "-q", "-m", "merge origin/main", "origin/main"],
        "2026-11-25T00:00:00Z",
    );
    let head = git_stdout(&repo, &["rev-parse", "HEAD"]);
    let merge_base = git_stdout(&repo, &["merge-base", "origin/main", "HEAD"]);
    (head, merge_base)
}

fn clone(origin: &Path, destination: &Path) {
    let output = Command::new("git")
        .args(["clone", "-q"])
        .arg(origin)
        .arg(destination)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("clone");
    assert!(
        output.status.success(),
        "clone: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn diff_sha(repo: &Path, base: &str, head: &str) -> String {
    let output = Command::new("git")
        .args([
            "--no-pager",
            "diff",
            "--no-color",
            "--full-index",
            base,
            head,
        ])
        .current_dir(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git diff");
    ds_skills::task_protocol::sha256_hex(&output.stdout)
}

#[test]
fn premerge_evidence_matches_the_python_helper() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();

    struct Case {
        label: &'static str,
        tier: &'static str,
        plan_tier: &'static str,
        plan_ts: &'static str,
        plan_route_other: bool,
        plan_provenance: &'static str,
        review_status: &'static str,
        review_tier: &'static str,
        stray: bool,
        extra_reviews: usize,
        no_plan: bool,
        broken_routing: bool,
        pass_epochs: usize,
        denied_epoch: bool,
    }
    let cases = vec![
        Case {
            label: "evidence passes",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "plan provenance route",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: true,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "plan is not T3-verified",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "provisional",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "code before plan",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-12-02T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "four ok rounds",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 3,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "failed review at the head",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "fail",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "review tier below the task tier",
            tier: "high",
            plan_tier: "high",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "stray gate file",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: true,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "invalid routing.json",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: true,
            pass_epochs: 0,
            denied_epoch: false,
        },
        Case {
            label: "epoch reset without a fresh plan",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 1,
            denied_epoch: false,
        },
        Case {
            label: "denied epoch after the reset",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 1,
            denied_epoch: true,
        },
        Case {
            label: "epoch ceiling",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: false,
            broken_routing: false,
            pass_epochs: 3,
            denied_epoch: false,
        },
        Case {
            label: "no logged plan row",
            tier: "medium",
            plan_tier: "medium",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_route_other: false,
            plan_provenance: "t3-verified",
            review_status: "ok",
            review_tier: "medium",
            stray: false,
            extra_reviews: 0,
            no_plan: true,
            broken_routing: false,
            pass_epochs: 0,
            denied_epoch: false,
        },
    ];

    for (index, case) in cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("premerge-{index}"));
        let pristine = sandbox.pristine();
        if case.broken_routing {
            fs::write(pristine.join("skill/routing.json"), "{").expect("broken routing");
        }
        let evid = pristine.join("evid");
        let facts = evid.join("facts.md");
        fs::write(&facts, "facts\n").expect("facts");
        let facts_sha = sha(&facts);
        fs::write(evid.join("PLAN.md"), format!("Tier: {}\n", case.tier)).expect("PLAN.md");
        let key = "a".repeat(64);
        let mut rows: Vec<Value> = Vec::new();
        if !case.no_plan {
            let plan_file = format!("plan-{facts_sha}.json");
            let plan_payload = json!({"gate": "plan", "tier": case.plan_tier, "acceptance_criteria": ["a"], "design": "d", "files": ["f"], "tests": ["t"], "risks": [], "rollback": "r"});
            let plan_sha = write_gate_file(&evid, &plan_file, plan_payload);
            let route = if case.plan_route_other {
                "other".to_string()
            } else {
                contracts.route.clone()
            };
            rows.push(json!({
                "ts": case.plan_ts,
                "gate": "plan",
                "tier": case.plan_tier,
                "status": "ok",
                "verdict": "pass",
                "key": facts_sha,
                "facts_sha256": facts_sha,
                "file": plan_file,
                "file_sha256": plan_sha,
                "route": route,
                "model": contracts.model.clone(),
                "effort": contracts.effort.clone(),
                "account": "neon-a",
                "driver_kind": contracts.driver_kind.clone(),
                "provenance_mode": case.plan_provenance,
                "engine": "t3-delegate",
                "session_id": "plan-child",
                "parent_thread_id": "parent-1",
            }));
        }
        for number in 0..case.pass_epochs + usize::from(case.denied_epoch) {
            let verdict = if case.denied_epoch && number == case.pass_epochs {
                "fail"
            } else {
                "pass"
            };
            let epoch_key = format!("e{number}");
            let epoch_file = format!("epoch-{epoch_key}.json");
            let payload = json!({"gate": "epoch", "head_sha": epoch_key, "verdict": verdict, "summary": "ok", "findings": []});
            let digest = write_gate_file(&evid, &epoch_file, payload);
            rows.push(json!({
                "ts": "2026-11-28T00:00:00Z",
                "gate": "epoch",
                "tier": "high",
                "status": "ok",
                "verdict": verdict,
                "key": epoch_key,
                "head_sha": epoch_key,
                "file": epoch_file,
                "file_sha256": digest,
                "route": contracts.route,
                "model": contracts.model,
                "effort": contracts.epoch_effort,
                "account": "neon-a",
                "driver_kind": contracts.driver_kind,
                "provenance_mode": "t3-verified",
                "engine": "t3-delegate",
                "session_id": format!("epoch-child-{number}"),
                "parent_thread_id": "parent-1",
            }));
        }
        for number in 0..=case.extra_reviews {
            let verdict = if case.review_status == "ok" {
                "pass"
            } else {
                "fail"
            };
            let review_file = format!("review-{key}-{number}.json");
            let review_payload = json!({"gate": "review", "head_sha": key, "verdict": verdict, "summary": "ok", "findings": []});
            let review_sha = write_gate_file(&evid, &review_file, review_payload);
            rows.push(json!({
                "ts": "2026-11-30T00:00:00Z",
                "gate": "review",
                "tier": case.review_tier,
                "status": case.review_status,
                "verdict": verdict,
                "key": key,
                "head_sha": key,
                "file": review_file,
                "file_sha256": review_sha,
                "route": contracts.route.clone(),
                "model": contracts.model.clone(),
                "effort": contracts.effort.clone(),
                "account": "neon-a",
                "driver_kind": contracts.driver_kind.clone(),
                "provenance_mode": "t3-verified",
                "engine": "t3-delegate",
                "session_id": format!("review-child-{number}"),
                "parent_thread_id": "parent-1",
            }));
        }
        write_rows(&evid, "gates.log", &rows);
        if case.stray {
            fs::write(evid.join("plan-other.json"), "{}").expect("stray");
        }
        let evid_text = sandbox.work().join("evid").display().to_string();
        compare(
            &sandbox,
            case.label,
            "premerge_lib.py",
            "premerge",
            &args(&["evidence", &evid_text, &key, case.tier, "", "diff"]),
            false,
            &mut failures,
        );
    }

    // tiers: headings, missing lines, a lower re-check and asterisks.
    for (index, (label, plan, recheck)) in [
        ("tier heading", "# PLAN (x) - Tier: High\n", "Tier: High\n"),
        ("plan without a tier", "# PLAN\n", "Tier: medium\n"),
        ("re-check without a tier", "Tier: low\n", "# recheck\n"),
        ("lower re-check", "Tier: medium\n", "Tier: low\n"),
        (
            "asterisks around the tier",
            "Tier: **High**\n",
            "Tier: high\n",
        ),
        // `\s` is `str.isspace` and `re.I` folds these four characters, so all of
        // these are tier lines to Python.
        (
            "a non-breaking space before the tier",
            "Tier:\u{a0}high\n",
            "Tier: medium\n",
        ),
        (
            "an ideographic space before the stars",
            "Tier:\u{3000}**high**\n",
            "Tier: medium\n",
        ),
        (
            "a group separator before the tier",
            "Tier:\u{1c}high\n",
            "Tier: medium\n",
        ),
        (
            "a dotless i in the keyword",
            "T\u{131}er: high\n",
            "Tier: medium\n",
        ),
        (
            "a dotted capital i in the keyword",
            "T\u{130}er: high\n",
            "Tier: medium\n",
        ),
        (
            "a word character before the keyword",
            "\u{e9}Tier: low\n",
            "Tier: medium\n",
        ),
        // The other side of `\b`: a circled A, a spacing mark and a combining mark
        // are not word characters to CPython, so the keyword after them matches.
        // Rust's `is_alphanumeric` counted them and dropped the line, which took
        // the final tier below the plan's (medium here instead of high).
        (
            "a circled A before the keyword",
            "Tier: low\n",
            "Tier: medium\n\u{24b6}Tier: high\n",
        ),
        (
            "a spacing mark before the keyword",
            "Tier: low\n",
            "Tier: medium\n\u{93e}Tier: high\n",
        ),
        (
            "a combining mark after the tier",
            "Tier: low\n",
            "Tier: medium\nTier: high\u{345}\n",
        ),
        (
            "the highest of several plan tiers",
            "Tier: medium\nTier: high\n",
            "Tier: low\n",
        ),
        (
            "a high plan and a medium re-check",
            "Tier: high\n",
            "Tier: medium\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("premerge-tiers-{index}"));
        let evid = sandbox.pristine().join("evid");
        fs::write(evid.join("PLAN.md"), plan).expect("PLAN.md");
        fs::write(evid.join("recheck.md"), recheck).expect("recheck");
        compare(
            &sandbox,
            label,
            "premerge_lib.py",
            "premerge",
            &args(&[
                "tiers",
                &sandbox.work().join("evid/PLAN.md").display().to_string(),
                &sandbox.work().join("evid/recheck.md").display().to_string(),
            ]),
            false,
            &mut failures,
        );
    }

    // A tier value spelled with a dotted or dotless `i` matches under `re.I`, but
    // `str.lower()` then yields a string `RANK` does not hold, so CPython raises.
    // The port refuses the same way: exit 1 and nothing on stdout.
    for (index, label) in [
        "a dotless i in the tier value",
        "a dotted i in the tier value",
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("premerge-tiers-unrankable-{index}"));
        let evid = sandbox.pristine().join("evid");
        let value = if index == 0 {
            "h\u{131}gh"
        } else {
            "h\u{130}gh"
        };
        fs::write(evid.join("PLAN.md"), format!("Tier: {value}\n")).expect("PLAN.md");
        fs::write(evid.join("recheck.md"), "Tier: medium\n").expect("recheck");
        compare_partial(
            &sandbox,
            label,
            "premerge_lib.py",
            "premerge",
            &args(&[
                "tiers",
                &sandbox.work().join("evid/PLAN.md").display().to_string(),
                &sandbox.work().join("evid/recheck.md").display().to_string(),
            ]),
            &[],
            &mut failures,
        );
    }

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// The files one evidence fixture wrote.
struct EvidenceFiles {
    facts_sha: String,
    plan_file: String,
    plan_sha: String,
    review_file: String,
    review_sha: String,
}

/// The plan and review rows every evidence fixture starts from.
fn evidence_rows(
    contracts: &Contracts,
    key: &str,
    files: &EvidenceFiles,
    plan_ts: &str,
    plan_tier: &str,
) -> (Value, Value) {
    let EvidenceFiles {
        facts_sha,
        plan_file,
        plan_sha,
        review_file,
        review_sha,
    } = files;
    let plan = json!({
        "ts": plan_ts,
        "gate": "plan",
        "tier": plan_tier,
        "status": "ok",
        "verdict": "pass",
        "key": facts_sha,
        "facts_sha256": facts_sha,
        "file": plan_file,
        "file_sha256": plan_sha,
        "route": contracts.route.clone(),
        "model": contracts.model.clone(),
        "effort": contracts.effort.clone(),
        "account": "neon-a",
        "driver_kind": contracts.driver_kind.clone(),
        "provenance_mode": "t3-verified",
        "engine": "t3-delegate",
        "session_id": "plan-child",
        "parent_thread_id": "parent-1",
    });
    let review = json!({
        "ts": "2026-11-30T00:00:00Z",
        "gate": "review",
        "tier": "medium",
        "status": "ok",
        "verdict": "pass",
        "key": key,
        "head_sha": key,
        "file": review_file,
        "file_sha256": review_sha,
        "route": contracts.route.clone(),
        "model": contracts.model.clone(),
        "effort": contracts.effort.clone(),
        "account": "neon-a",
        "driver_kind": contracts.driver_kind.clone(),
        "provenance_mode": "t3-verified",
        "engine": "t3-delegate",
        "session_id": "review-child",
        "parent_thread_id": "parent-1",
    });
    (plan, review)
}

#[test]
fn premerge_edge_rows_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();
    let key = "a".repeat(40);

    struct Edge {
        label: &'static str,
        plan_ts: &'static str,
        plan_tier: &'static str,
        /// Recorded in the row instead of the file the fixture really wrote.
        review_file: Option<&'static str>,
        extra: Vec<Value>,
        log_suffix: &'static str,
        expect: &'static [&'static str],
        absent: &'static [&'static str],
    }
    let cases = [
        Edge {
            label: "one-digit timestamp fields",
            plan_ts: "2026-11-5T0:0:0Z",
            plan_tier: "medium",
            review_file: None,
            extra: Vec::new(),
            log_suffix: "",
            expect: &["PASS plan precedes code"],
            absent: &["FAIL plan row has no parseable ts"],
        },
        Edge {
            label: "a date that does not exist",
            plan_ts: "2026-02-30T00:00:00Z",
            plan_tier: "medium",
            review_file: None,
            extra: Vec::new(),
            log_suffix: "",
            expect: &["FAIL plan row has no parseable ts"],
            absent: &[],
        },
        Edge {
            label: "a leap second",
            plan_ts: "2026-11-05T00:00:61Z",
            plan_tier: "medium",
            review_file: None,
            extra: Vec::new(),
            log_suffix: "",
            expect: &["PASS plan precedes code"],
            absent: &["FAIL plan row has no parseable ts"],
        },
        Edge {
            label: "an empty plan tier falls back to the task tier",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_tier: "",
            review_file: None,
            extra: Vec::new(),
            log_suffix: "",
            expect: &[
                "PASS plan provenance ok (",
                "FAIL plan tier '' is not medium",
            ],
            absent: &["FAIL plan provenance"],
        },
        Edge {
            label: "a review file name with a trailing slash",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_tier: "medium",
            review_file: Some("review-file.json/"),
            extra: Vec::new(),
            log_suffix: "",
            expect: &[
                "FAIL review-",
                " is missing, failing, or has an important finding",
                "FAIL gate files not written by gate.sh: review-",
            ],
            absent: &["PASS gate review passes at"],
        },
        Edge {
            label: "a blocked row whose gate is not a string",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_tier: "medium",
            review_file: None,
            extra: vec![json!({
                "ts": "2026-11-12T00:00:00Z",
                "gate": null,
                "status": "blocked",
                "reason": "",
            })],
            log_suffix: "",
            expect: &["FAIL a blocked gate is logged"],
            absent: &["PASS no blocked gate logged"],
        },
        Edge {
            label: "a row separator line in the log",
            plan_ts: "2026-11-11T00:00:00Z",
            plan_tier: "medium",
            review_file: None,
            extra: Vec::new(),
            log_suffix: "\x1c\n\x1d \n",
            expect: &["PASS no blocked gate logged"],
            absent: &["is not JSON"],
        },
    ];

    for (index, case) in cases.iter().enumerate() {
        let sandbox = new_sandbox(&format!("premerge-edge-{index}"));
        let evid = sandbox.pristine().join("evid");
        let facts = evid.join("facts.md");
        fs::write(&facts, "facts\n").expect("facts");
        let facts_sha = sha(&facts);
        let plan_file = format!("plan-{facts_sha}.json");
        let plan_payload = json!({"gate": "plan", "tier": case.plan_tier, "acceptance_criteria": ["a"], "design": "d", "files": ["f"], "tests": ["t"], "risks": [], "rollback": "r"});
        let plan_sha = write_gate_file(&evid, &plan_file, plan_payload);
        let real_review = format!("review-{key}.json");
        let review_payload = json!({"gate": "review", "head_sha": key, "verdict": "pass", "summary": "ok", "findings": []});
        let review_sha = write_gate_file(&evid, &real_review, review_payload);
        let files = EvidenceFiles {
            facts_sha,
            plan_file,
            plan_sha,
            review_file: case.review_file.unwrap_or(&real_review).to_string(),
            review_sha,
        };
        let (plan, review) = evidence_rows(&contracts, &key, &files, case.plan_ts, case.plan_tier);
        let mut rows = vec![plan, review];
        rows.extend(case.extra.iter().cloned());
        write_rows(&evid, "gates.log", &rows);
        if !case.log_suffix.is_empty() {
            let mut log = fs::read_to_string(evid.join("gates.log")).expect("log");
            log.push_str(case.log_suffix);
            fs::write(evid.join("gates.log"), log).expect("log suffix");
        }
        let evid_text = sandbox.work().join("evid").display().to_string();
        let outcome = compare(
            &sandbox,
            case.label,
            "premerge_lib.py",
            "premerge",
            &args(&["evidence", &evid_text, &key, "medium", "", "diff"]),
            false,
            &mut failures,
        );
        for wanted in case.expect {
            assert!(
                outcome.stdout.contains(wanted),
                "{}: expected {wanted:?} in\n{}",
                case.label,
                outcome.stdout
            );
        }
        for unwanted in case.absent {
            assert!(
                !outcome.stdout.contains(unwanted),
                "{}: did not expect {unwanted:?} in\n{}",
                case.label,
                outcome.stdout
            );
        }
    }

    // An epoch row whose key is null: `str(d.get("key", ""))` is "None", so the
    // epoch record cannot bind and the gate is not authorized.
    {
        let sandbox = new_sandbox("premerge-edge-epoch-null");
        let evid = sandbox.pristine().join("evid");
        let facts = evid.join("facts.md");
        fs::write(&facts, "facts\n").expect("facts");
        let facts_sha = sha(&facts);
        let plan_file = format!("plan-{facts_sha}.json");
        let plan_payload = json!({"gate": "plan", "tier": "medium", "acceptance_criteria": ["a"], "design": "d", "files": ["f"], "tests": ["t"], "risks": [], "rollback": "r"});
        let plan_sha = write_gate_file(&evid, &plan_file, plan_payload);
        let real_review = format!("review-{key}.json");
        let review_payload = json!({"gate": "review", "head_sha": key, "verdict": "pass", "summary": "ok", "findings": []});
        let review_sha = write_gate_file(&evid, &real_review, review_payload);
        let files = EvidenceFiles {
            facts_sha: facts_sha.clone(),
            plan_file,
            plan_sha,
            review_file: real_review,
            review_sha,
        };
        let (plan, review) =
            evidence_rows(&contracts, &key, &files, "2026-11-11T00:00:00Z", "medium");
        let epoch_file = "epoch-x.json";
        let epoch_payload =
            json!({"gate": "epoch", "verdict": "pass", "summary": "ok", "findings": []});
        let epoch_sha = write_gate_file(&evid, epoch_file, epoch_payload);
        let mut epoch = json!({
            "ts": "2026-11-01T00:00:00Z",
            "gate": "epoch",
            "tier": "high",
            "status": "ok",
            "verdict": "pass",
            "key": null,
            "file": epoch_file,
            "file_sha256": epoch_sha,
            "route": contracts.route.clone(),
            "model": contracts.model.clone(),
            "effort": contracts.epoch_effort,
            "account": "neon-a",
            "driver_kind": contracts.driver_kind.clone(),
            "provenance_mode": "t3-verified",
            "engine": "t3-delegate",
            "session_id": "epoch-child",
            "parent_thread_id": "parent-1",
        });
        epoch["facts_sha256"] = json!(facts_sha);
        write_rows(&evid, "gates.log", &[epoch, plan, review]);
        let evid_text = sandbox.work().join("evid").display().to_string();
        let outcome = compare(
            &sandbox,
            "an epoch row whose key is null",
            "premerge_lib.py",
            "premerge",
            &args(&["evidence", &evid_text, &key, "medium", "", "diff"]),
            false,
            &mut failures,
        );
        assert!(
            outcome
                .stdout
                .contains("FAIL epoch record is missing, failing, or has an important finding"),
            "the epoch must not authorize: {}",
            outcome.stdout
        );
    }

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

#[test]
fn premerge_carry_matches_the_python_helper() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();
    let sandbox = new_sandbox("premerge-carry");
    let pristine = sandbox.pristine();
    let _ = fs::remove_dir_all(pristine.join("repo"));
    let (head, merge_base) = build_premerge_repo(&pristine);
    let repo = pristine.join("repo");
    let pr_head = git_stdout(&repo, &["rev-parse", "HEAD~1"]);
    let pr_base = git_stdout(&repo, &["merge-base", "origin/main", &pr_head]);
    let pr_diff = diff_sha(&repo, &pr_base, &pr_head);
    let head_diff = diff_sha(&repo, &merge_base, &head);
    assert_eq!(pr_diff, head_diff, "the PR diff is unchanged by the merge");

    let evid = pristine.join("evid");
    let facts = evid.join("facts.md");
    fs::write(&facts, "facts\n").expect("facts");
    let facts_sha = sha(&facts);
    fs::write(evid.join("PLAN.md"), "Tier: medium\n").expect("PLAN.md");
    fs::write(
        evid.join(format!("tier-recheck-{head}.md")),
        "Tier: medium\n",
    )
    .expect("recheck");
    let plan_file = format!("plan-{facts_sha}.json");
    let plan_payload = json!({"gate": "plan", "tier": "medium", "acceptance_criteria": ["a"], "design": "d", "files": ["pr.txt"], "tests": ["t"], "risks": [], "rollback": "r"});
    let plan_sha = write_gate_file(&evid, &plan_file, plan_payload);
    let review_file = format!("review-{pr_head}.json");
    let review_payload = json!({"gate": "review", "head_sha": pr_head, "verdict": "pass", "summary": "ok", "findings": []});
    let review_sha = write_gate_file(&evid, &review_file, review_payload);
    let plan_row = json!({
        "ts": "2026-11-11T00:00:00Z",
        "gate": "plan",
        "tier": "medium",
        "status": "ok",
        "verdict": "pass",
        "key": facts_sha,
        "facts_sha256": facts_sha,
        "file": plan_file,
        "file_sha256": plan_sha,
        "route": contracts.route.clone(),
        "model": contracts.model.clone(),
        "effort": contracts.effort.clone(),
        "account": "neon-a",
        "driver_kind": contracts.driver_kind.clone(),
        "provenance_mode": "t3-verified",
        "engine": "t3-delegate",
        "session_id": "plan-child",
        "parent_thread_id": "parent-1",
    });
    let review_row = json!({
        "ts": "2026-11-30T00:00:00Z",
        "gate": "review",
        "tier": "medium",
        "status": "ok",
        "verdict": "pass",
        "key": pr_head,
        "head_sha": pr_head,
        "file": review_file,
        "file_sha256": review_sha,
        "base_ref": "origin/main",
        "base_sha": pr_base,
        "diff_sha256": pr_diff,
        "route": contracts.route.clone(),
        "model": contracts.model.clone(),
        "effort": contracts.effort.clone(),
        "account": "neon-a",
        "driver_kind": contracts.driver_kind.clone(),
        "provenance_mode": "t3-verified",
        "engine": "t3-delegate",
        "session_id": "review-child",
        "parent_thread_id": "parent-1",
    });
    write_rows(&evid, "gates.log", &[plan_row, review_row]);
    let evid_text = sandbox.work().join("evid").display().to_string();
    let python = compare(
        &sandbox,
        "carry from an earlier head with the same diff",
        "premerge_lib.py",
        "premerge",
        &args(&["evidence", &evid_text, &head, "medium", "main", "repo"]),
        false,
        &mut failures,
    );
    assert!(
        python.stdout.contains("CARRY review"),
        "the fixture must carry: {}",
        python.stdout
    );

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

#[test]
fn premerge_carry_refuses_an_empty_diff() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();
    let sandbox = new_sandbox("premerge-carry-empty");
    let pristine = sandbox.pristine();
    let _ = fs::remove_dir_all(pristine.join("repo"));
    let (head, _) = build_premerge_repo(&pristine);
    let repo = pristine.join("repo");
    // Both heads sit behind origin/main, so `git diff merge-base head` is empty
    // for each: Python's `hd` is "" and falsy, so nothing may be carried.
    let earlier = git_stdout(&repo, &["rev-parse", "HEAD~1"]);
    assert_ne!(earlier, head, "the fixture needs two heads");

    let evid = pristine.join("evid");
    let facts = evid.join("facts.md");
    fs::write(&facts, "facts\n").expect("facts");
    let facts_sha = sha(&facts);
    let permissive = json!({"gate": "plan", "tier": "medium", "acceptance_criteria": ["a"], "design": "d", "files": ["pr.txt"], "tests": ["t"], "risks": [], "rollback": "r"});
    let plan_file = format!("plan-{facts_sha}.json");
    let plan_sha = write_gate_file(&evid, &plan_file, permissive);
    let review_file = format!("review-{earlier}.json");
    let review_payload = json!({"gate": "review", "head_sha": earlier, "verdict": "pass", "summary": "ok", "findings": []});
    let review_sha = write_gate_file(&evid, &review_file, review_payload);
    let plan_row = json!({
        "ts": "2026-11-11T00:00:00Z",
        "gate": "plan",
        "tier": "medium",
        "status": "ok",
        "verdict": "pass",
        "key": facts_sha,
        "facts_sha256": facts_sha,
        "file": plan_file,
        "file_sha256": plan_sha,
        "route": contracts.route.clone(),
        "model": contracts.model.clone(),
        "effort": contracts.effort.clone(),
        "account": "neon-a",
        "driver_kind": contracts.driver_kind.clone(),
        "provenance_mode": "t3-verified",
        "engine": "t3-delegate",
        "session_id": "plan-child",
        "parent_thread_id": "parent-1",
    });
    let review_row = json!({
        "ts": "2026-11-30T00:00:00Z",
        "gate": "review",
        "tier": "medium",
        "status": "ok",
        "verdict": "pass",
        "key": earlier,
        "head_sha": earlier,
        "file": review_file,
        "file_sha256": review_sha,
        "base_ref": "origin/main",
        "base_sha": earlier,
        "diff_sha256": ds_skills::task_protocol::sha256_hex(b""),
        "route": contracts.route.clone(),
        "model": contracts.model.clone(),
        "effort": contracts.effort.clone(),
        "account": "neon-a",
        "driver_kind": contracts.driver_kind.clone(),
        "provenance_mode": "t3-verified",
        "engine": "t3-delegate",
        "session_id": "review-child",
        "parent_thread_id": "parent-1",
    });
    write_rows(&evid, "gates.log", &[plan_row, review_row]);
    let evid_text = sandbox.work().join("evid").display().to_string();
    let outcome = compare(
        &sandbox,
        "an empty head diff never carries",
        "premerge_lib.py",
        "premerge",
        &args(&["evidence", &evid_text, &head, "medium", "main", "repo"]),
        false,
        &mut failures,
    );
    assert!(
        !outcome.stdout.contains("CARRY"),
        "nothing may be carried on an empty diff: {}",
        outcome.stdout
    );
    assert!(
        outcome.stdout.contains("FAIL missing passing review-"),
        "the review must fail instead: {}",
        outcome.stdout
    );

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

#[test]
fn premerge_body_helpers_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures: Vec<String> = Vec::new();

    for (index, (label, code, stdin)) in [
        (
            "pr-fields",
            PY_PR_FIELDS,
            "{\"headRefOid\": \"abc\", \"baseRefName\": \"main\", \"state\": \"OPEN\"}",
        ),
        ("pr-fields without JSON", PY_PR_FIELDS, "not json"),
        ("pr-fields without fields", PY_PR_FIELDS, "{}"),
        ("pr-body", PY_PR_BODY, "{\"body\": \"line one\\nline two\"}"),
        ("pr-body without a body", PY_PR_BODY, "{}"),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("premerge-pr-{index}"));
        let command = label.split(' ').next().expect("command");
        compare_code(
            &sandbox,
            label,
            code,
            &[],
            &args(&[command]),
            Some(stdin),
            &mut failures,
        );
    }

    // body-block: append to an empty body, append to prose, replace a block, and
    // splice a body whose end marker comes before its start marker.
    for (index, (label, body, checks)) in [
        ("block appended to an empty body", "", "PASS one\nPASS two\n"),
        ("block appended to a plain body", "intro paragraph\n", "PASS one\n"),
        (
            "block replaces an earlier block",
            "intro\n\n<!-- premerge:start -->\n```\nold checks\n```\nhead: deadbeef\n<!-- premerge:end -->\ntail\n",
            "PASS one\n",
        ),
        (
            "block splices a body whose end marker comes first",
            "X<!-- premerge:end -->Y<!-- premerge:start -->Z",
            "PASS one\n",
        ),
        (
            "block with an end marker but no start marker",
            "intro<!-- premerge:end -->tail",
            "PASS one\n",
        ),
        (
            "block appends after trailing separators",
            "intro\x1c\x1d",
            "PASS one\n\x1c\x1d\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("premerge-block-{index}"));
        let evid = sandbox.pristine().join("evid");
        fs::write(evid.join("body.md"), body).expect("body");
        fs::write(evid.join("checks.txt"), checks).expect("checks");
        let paths = args(&[
            &sandbox.work().join("evid/body.md").display().to_string(),
            &sandbox.work().join("evid/checks.txt").display().to_string(),
            "abc123",
            &sandbox.work().join("evid/newbody.md").display().to_string(),
        ]);
        compare_code(
            &sandbox,
            label,
            PY_BODY_BLOCK,
            &paths,
            &{
                let mut rust_args = args(&["body-block"]);
                rust_args.extend(paths.iter().cloned());
                rust_args
            },
            None,
            &mut failures,
        );
    }

    // body-has-key: present, absent and no block at all.
    for (index, (label, body)) in [
        (
            "body block names the key",
            "<!-- premerge:start -->\n```\nhead: abc123\n```\n<!-- premerge:end -->\n",
        ),
        (
            "body block names another key",
            "<!-- premerge:start -->\n```\nhead: other\n```\n<!-- premerge:end -->\n",
        ),
        ("body has no block", "plain body\n"),
        (
            "a stray end marker precedes the block",
            "<!-- premerge:end -->\n<!-- premerge:start -->\nhead: abc123\n<!-- premerge:end -->\n",
        ),
        (
            "the first of two blocks does not name the key",
            "<!-- premerge:start -->\nhead: other\n<!-- premerge:end -->\n<!-- premerge:start -->\nhead: abc123\n<!-- premerge:end -->\n",
        ),
        (
            "a start marker without an end marker",
            "plain\n<!-- premerge:start -->\nhead: abc123\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let sandbox = new_sandbox(&format!("premerge-key-{index}"));
        compare_code(
            &sandbox,
            label,
            PY_BODY_HAS_KEY,
            &args(&["abc123"]),
            &args(&["body-has-key", "abc123"]),
            Some(body),
            &mut failures,
        );
    }

    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// `--trigger` was removed from the gate contract: both the Python helper and
/// the Rust binary refuse it before any evidence is written.
#[test]
fn gate_refuses_the_removed_trigger_flag() {
    if !require_python() {
        return;
    }
    let sandbox = new_sandbox("gate-removed-trigger");
    fs::create_dir_all(sandbox.pristine().join("evid")).expect("evid");
    let evid = sandbox.work().join("evid").display().to_string();
    let argv = args(&[
        "--evid",
        &evid,
        "--gate",
        "plan",
        "--tier",
        "medium",
        "--trigger",
        "1",
    ]);
    sandbox.reset();
    let python = sandbox.run(Some("gate_lib.py"), None, &argv, None, true);
    sandbox.reset();
    let rust = sandbox.run(None, Some("gate"), &argv, None, true);
    for (label, outcome) in [("python", &python), ("rust", &rust)] {
        assert_eq!(outcome.code, Some(2), "{label}: {}", outcome.stderr);
        assert!(
            outcome.stderr.contains("unrecognized arguments: --trigger"),
            "{label}: {}",
            outcome.stderr
        );
        assert!(
            !outcome
                .files
                .iter()
                .any(|(name, _)| name == "evid/gates.log"),
            "{label}: a refused --trigger must not write a gates.log row"
        );
    }
}

/// A logged `effort_triggers` list naming the removed `legacy-trigger` alias is
/// malformed on both sides, even when the recorded effort is the trigger effort.
#[test]
fn premerge_rejects_legacy_trigger_rows() {
    if !require_python() {
        return;
    }
    let contracts = Contracts::load();
    let mut failures: Vec<String> = Vec::new();
    let key = "a".repeat(40);
    let sandbox = new_sandbox("premerge-legacy-trigger");
    let evid = sandbox.pristine().join("evid");
    let facts = evid.join("facts.md");
    fs::write(&facts, "facts\n").expect("facts");
    let facts_sha = sha(&facts);
    let plan_file = format!("plan-{facts_sha}.json");
    let plan_payload = json!({"gate": "plan", "tier": "medium", "acceptance_criteria": ["a"], "design": "d", "files": ["f"], "tests": ["t"], "risks": [], "rollback": "r"});
    let plan_sha = write_gate_file(&evid, &plan_file, plan_payload);
    let review_file = format!("review-{key}.json");
    let review_payload = json!({"gate": "review", "head_sha": key, "verdict": "pass", "summary": "ok", "findings": []});
    let review_sha = write_gate_file(&evid, &review_file, review_payload);
    let files = EvidenceFiles {
        facts_sha,
        plan_file,
        plan_sha,
        review_file,
        review_sha,
    };
    let (plan, mut review) =
        evidence_rows(&contracts, &key, &files, "2026-11-11T00:00:00Z", "medium");
    review["effort"] = json!("high");
    review["effort_triggers"] = json!(["legacy-trigger"]);
    write_rows(&evid, "gates.log", &[plan, review]);
    let evid_text = sandbox.work().join("evid").display().to_string();
    let outcome = compare(
        &sandbox,
        "premerge rejects a legacy-trigger row",
        "premerge_lib.py",
        "premerge",
        &args(&["evidence", &evid_text, &key, "medium", "", "diff"]),
        false,
        &mut failures,
    );
    assert!(
        outcome
            .stdout
            .contains("FAIL review provenance: review effort_triggers is malformed"),
        "{}",
        outcome.stdout
    );
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}
