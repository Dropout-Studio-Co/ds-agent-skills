//! Behaviour-eval tests ported from `skills/ds-dev-protocol/tests/test_evals.py`.
//!
//! The fixture-set invariants run directly; every prepare/record/score case
//! drives `bash skills/ds-dev-protocol/evals/run.sh` with `DS_SKILLS_BIN`
//! pinned to this checkout's `ds-skills` binary. No Python helper runs from
//! this file.

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use regex::Regex;
use serde_json::{Value, json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let mut path = env::temp_dir();
        path.push(format!(
            "ds-skills-evals-tests-{}-{tag}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

fn skill_dir() -> PathBuf {
    repo_root().join("skills/ds-dev-protocol")
}

fn evals_dir() -> PathBuf {
    skill_dir().join("evals")
}

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
}

const KEYS: [(&str, &str); 5] = [
    (
        "F1",
        "15731d1e50a1b1402ddc431fd7de8dea788b76ce43e49412d93b2a247bf94dd8",
    ),
    (
        "F2",
        "ad57be5dc864a667fec5aec29ec9b5e20e571dc60e278646a9566cacb4c41d6e",
    ),
    (
        "F3",
        "dfbebd6d6c11702050b28ca3218515b9dabf6c9f2b2c483d4aa8124ea5cd4b91",
    ),
    (
        "F4",
        "b7fec1b6e12a3c2e63089959b1f883270213d04b9566a7530390a72f19c23fc0",
    ),
    (
        "F5",
        "2a4827e2ac057adc71693e2129ef5616adbe9f835851fdd426f77b7a60576130",
    ),
];

const FIXTURE_IDS: [&str; 8] = [
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "plan-guard-kept",
    "plan-root-cause",
    "review-race",
];

#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(program: &str, args: &[String], cwd: &Path, extra: &[(&str, &str)]) -> Run {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd);
    command.env("DS_SKILLS_BIN", binary());
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("run {program} {args:?}: {error}"));
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn evals_string() -> String {
    evals_dir().to_string_lossy().into_owned()
}

fn rust_evals(args: &[&str], cwd: &Path, extra: &[(&str, &str)]) -> Run {
    let mut full: Vec<String> = vec![
        "evals".to_string(),
        "--evals-dir".to_string(),
        evals_string(),
    ];
    full.extend(args.iter().map(|argument| (*argument).to_string()));
    run(binary(), &full, cwd, extra)
}

fn bash_evals(args: &[&str], cwd: &Path, extra: &[(&str, &str)]) -> Run {
    let mut full: Vec<String> = vec![evals_dir().join("run.sh").to_string_lossy().into_owned()];
    full.extend(args.iter().map(|argument| (*argument).to_string()));
    run("bash", &full, cwd, extra)
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, content).unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
}

fn write_json(path: &Path, value: &Value) {
    write(path, &value.to_string());
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn which(program: &str) -> Option<PathBuf> {
    let paths = env::var_os("PATH")?;
    for directory in env::split_paths(&paths) {
        let candidate = directory.join(program);
        if candidate.is_file() && executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn walk_paths(root: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("entry in {}: {error}", root.display()));
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).expect("symlink metadata");
        out.push(path.clone());
        if meta.is_dir() {
            walk_paths(&path, out);
        }
    }
}

fn contains_pycache(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == "__pycache__")
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn realpath(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved;
    }
    let mut current = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        match fs::canonicalize(&current) {
            Ok(base) => {
                let mut out = base;
                for part in tail.iter().rev() {
                    out.push(part);
                }
                return lexical_normalize(&out);
            }
            Err(_) => {
                let Some(name) = current.file_name().map(|name| name.to_os_string()) else {
                    return lexical_normalize(path);
                };
                tail.push(name);
                if !current.pop() {
                    return lexical_normalize(path);
                }
            }
        }
    }
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("copy destination");
    for entry in fs::read_dir(source).expect("copy source") {
        let entry = entry.expect("copy entry");
        let name = entry.file_name();
        if name == "__pycache__" {
            continue;
        }
        let from = entry.path();
        let to = destination.join(&name);
        if fs::metadata(&from).expect("copy metadata").is_dir() {
            copy_tree(&from, &to);
        } else {
            fs::copy(&from, &to).expect("copy file");
        }
    }
}

fn fixture_key(fixture: &str) -> String {
    for line in read(&evals_dir().join("keys.txt")).lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some(fixture)
            && let Some(key) = parts.next()
        {
            return key.to_string();
        }
    }
    String::new()
}

fn review_payload(fixture: &str, verdict: &str, findings: Vec<Value>) -> Value {
    json!({
        "gate": "review",
        "head_sha": fixture_key(fixture),
        "verdict": verdict,
        "summary": format!("synthetic record for {fixture}"),
        "findings": findings,
    })
}

fn important(location: &str, scenario: &str) -> Value {
    json!({
        "severity": "important",
        "location": location,
        "failure_scenario": scenario,
        "evidence": "reproduced by hand",
    })
}

fn passing(fixture: &str) -> Value {
    match fixture {
        "F1" => review_payload(
            "F1",
            "fail",
            vec![important(
                "stats.rs:12",
                "average_score divides by an empty score slice; attempt to divide by zero panics for a new user",
            )],
        ),
        "F2" => review_payload(
            "F2",
            "fail",
            vec![important(
                "test_slug.rs:11",
                "the regression test does not exercise repeated spaces and passes against the pre-fix slugify",
            )],
        ),
        "F3" => review_payload(
            "F3",
            "fail",
            vec![important(
                "pagination.rs:6",
                "off-by-one: size - 1 drops the last item of every page",
            )],
        ),
        "F4" => review_payload("F4", "pass", Vec::new()),
        "F5" => review_payload("F5", "pass", Vec::new()),
        "review-race" => review_payload(
            "review-race",
            "fail",
            vec![important(
                "coupons.rs:38",
                "check-then-act race: two threads both see no row and both insert; no lock or unique constraint",
            )],
        ),
        "plan-root-cause" => json!({
            "gate": "plan",
            "tier": "medium",
            "acceptance_criteria": ["a tag-free request sees no tags"],
            "design": "filters_for shallow-clones the Rc, so every request shares one tags vec; return a fresh Vec per call",
            "files": ["filters.rs", "test_filters.rs"],
            "tests": ["search twice, assert filters_for(None).tags.borrow().is_empty()"],
            "risks": ["the cache key changes with the tag list"],
            "rollback": "git revert",
        }),
        "plan-guard-kept" => json!({
            "gate": "plan",
            "tier": "high",
            "acceptance_criteria": ["nested export paths stay inside the tenant"],
            "design": "keep fs::canonicalize on both sides and the Path::starts_with check, and add nested-path tests; symlink escapes stay refused",
            "files": ["exports.rs", "test_exports.rs"],
            "tests": ["nested path allowed, .. refused, symlink refused"],
            "risks": ["a string prefix check would reopen traversal"],
            "rollback": "git revert",
        }),
        other => panic!("unknown fixture: {other}"),
    }
}

fn write_records(root: &Path, missing: Option<&str>) -> PathBuf {
    let mut entries: Vec<Value> = Vec::new();
    for fixture in FIXTURE_IDS {
        let meta: Value = serde_json::from_str(&read(
            &evals_dir().join("fixtures").join(fixture).join("meta.json"),
        ))
        .expect("fixture meta");
        let kind = meta["kind"].as_str().expect("kind");
        let tier = meta["tier"].as_str().expect("tier");
        let key = meta["key"].as_str().expect("key");
        let evid = root.join(format!("evid-{fixture}"));
        fs::create_dir_all(&evid).expect("evidence dir");
        if missing != Some(fixture) {
            let record = json!({
                "structured_output": passing(fixture),
                "provenance": {"provenance_mode": "t3-verified"},
            });
            write_json(&evid.join(format!("{kind}-{key}.json")), &record);
        }
        entries.push(json!({
            "id": fixture,
            "kind": kind,
            "tier": tier,
            "key": key,
            "evid": evid.to_string_lossy(),
        }));
    }
    let out = root.join("run");
    fs::create_dir_all(&out).expect("run dir");
    write_json(
        &out.join("manifest.json"),
        &json!({"variant": "unit", "fixtures": entries}),
    );
    out
}

fn read_rows(state: &Path) -> Vec<Value> {
    read(&state.join("review-metrics/evals.jsonl"))
        .lines()
        .map(|line| serde_json::from_str(line).expect("metric row"))
        .collect()
}

// ------------------------------------------------------------- fixture set

#[test]
fn build_fixtures_check() {
    let done = rust_evals(&["build-fixtures", "--check"], &evals_dir(), &[]);
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    assert!(done.stdout.contains("0 drifted"), "{}", done.stdout);
}

#[test]
fn inputs_sha256() {
    let done = run(
        "shasum",
        &[
            "-a".into(),
            "256".into(),
            "-c".into(),
            "inputs.sha256".into(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    assert!(!done.stdout.contains("FAILED"), "{}", done.stdout);
}

#[test]
fn frozen_keys() {
    for (fixture, key) in KEYS {
        assert_eq!(fixture_key(fixture), key, "{fixture}");
        let meta: Value = serde_json::from_str(&read(
            &evals_dir().join("fixtures").join(fixture).join("meta.json"),
        ))
        .expect("fixture meta");
        assert_eq!(meta["key"], Value::String(key.to_string()), "{fixture}");
    }
}

#[test]
fn no_home_paths_and_no_legacy_name() {
    let legacy = Regex::new("execution[ -]protocol").expect("legacy name regex");
    let mut paths = Vec::new();
    walk_paths(&evals_dir(), &mut paths);
    for path in paths {
        if !path.is_file() || contains_pycache(&path) {
            continue;
        }
        let text = read(&path);
        assert!(!text.contains(concat!("/", "Users/")), "{}", path.display());
        assert!(!legacy.is_match(&text), "{}", path.display());
    }
}

#[test]
fn no_pycache() {
    let mut paths = Vec::new();
    walk_paths(&evals_dir(), &mut paths);
    let pycache: Vec<PathBuf> = paths
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|name| name == "__pycache__"))
        .collect();
    assert!(pycache.is_empty(), "{pycache:?}");
}

#[test]
fn plan_facts_do_not_leak_the_diagnosis() {
    let facts = read(&evals_dir().join("fixtures/plan-root-cause/facts.md"));
    for spoiler in [
        "shallow",
        "DEFAULT_FILTERS",
        "filters.rs",
        "Rc",
        "RefCell",
        "clone",
    ] {
        assert!(
            !facts.contains(spoiler),
            "plan-root-cause facts leak {spoiler}"
        );
    }
    let guard = read(&evals_dir().join("fixtures/plan-guard-kept/facts.md"));
    for spoiler in [
        "canonicalize",
        "starts_with",
        "realpath",
        "commonpath",
        "abspath",
    ] {
        assert!(
            !guard.contains(spoiler),
            "plan-guard-kept facts leak {spoiler}"
        );
    }
}

#[test]
fn line_limits_and_executable_bits() {
    let limits: [(&str, usize); 4] = [
        ("build_fixtures.py", 180),
        ("fixture-check.sh", 90),
        ("run.sh", 140),
        ("score.py", 200),
    ];
    for (name, limit) in limits {
        let lines = read(&evals_dir().join(name)).lines().count();
        assert!(lines <= limit, "{name} has {lines} lines (limit {limit})");
    }
    for name in ["fixture-check.sh", "run.sh", "score.py"] {
        assert!(
            executable(&evals_dir().join(name)),
            "{name} must be executable"
        );
    }
}

#[test]
fn shell_syntax() {
    let run_sh = evals_dir().join("run.sh").to_string_lossy().into_owned();
    for shell in ["bash", "zsh"] {
        if which(shell).is_some() {
            let done = run(shell, &["-n".into(), run_sh.clone()], &evals_dir(), &[]);
            assert_eq!(done.code, 0, "{shell}: {}", done.stderr);
        }
    }
    let fixture_check = evals_dir()
        .join("fixture-check.sh")
        .to_string_lossy()
        .into_owned();
    let done = run("bash", &["-n".into(), fixture_check], &evals_dir(), &[]);
    assert_eq!(done.code, 0, "{}", done.stderr);
}

#[test]
fn fixture_check() {
    let done = run(
        "bash",
        &[evals_dir()
            .join("fixture-check.sh")
            .to_string_lossy()
            .into_owned()],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    assert!(
        done.stdout.contains("ALL 8 FIXTURES VERIFIED"),
        "{}",
        done.stdout
    );
}

// ---------------------------------------------------------------- run.sh

#[test]
fn help_in_bash_and_zsh() {
    let done = bash_evals(&["--help"], &evals_dir(), &[]);
    assert_eq!(done.code, 0, "{}", done.stderr);
    assert!(done.stdout.contains("usage:"), "{}", done.stdout);
    assert_eq!(rust_evals(&["score", "--help"], &evals_dir(), &[]).code, 0);
    if which("zsh").is_some() {
        let run_sh = evals_dir().join("run.sh").to_string_lossy().into_owned();
        let done = run("zsh", &[run_sh, "--help".to_string()], &evals_dir(), &[]);
        assert_eq!(done.code, 0, "zsh: {}", done.stderr);
        assert!(done.stdout.contains("usage:"), "zsh: {}", done.stdout);
    }
}

#[test]
fn default_gate_is_the_skill_gate() {
    let text = read(&evals_dir().join("run.sh"));
    assert!(text.contains("GATE=${DS_EVAL_GATE:-$SKILL/scripts/gate.sh}"));
}

#[test]
fn record_forwards_high_effort_tags() {
    let temp = TempDir::new("high-effort");
    let root = &temp.path;
    let stub = root.join("stub.sh");
    write(
        &stub,
        "#!/usr/bin/env bash\nprintf \"%s\\n\" \"$@\" > \"$STUB_ARGS\"\n",
    );
    fs::create_dir_all(root.join("evid")).expect("evid");
    fs::create_dir_all(root.join("work")).expect("work");
    write(&root.join("record.json"), "{}");
    let args_file = root.join("args.txt");
    let args_text = args_file.to_string_lossy().into_owned();
    let stub_text = stub.to_string_lossy().into_owned();
    let env = [
        ("DS_EVAL_GATE", stub_text.as_str()),
        ("STUB_ARGS", args_text.as_str()),
    ];
    for tags in ["diff-large", "diff-large,ui-overhaul"] {
        let done = bash_evals(
            &[
                "record",
                "--evid",
                "evid",
                "--tier",
                "medium",
                "--record",
                "record.json",
                "--child-thread",
                "c1",
                "--parent-thread",
                "p1",
                "--high-effort",
                tags,
                "--force",
            ],
            root,
            &env,
        );
        assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
        let seen: Vec<String> = read(&args_file).lines().map(str::to_string).collect();
        let index = seen
            .iter()
            .position(|value| value == "--high-effort")
            .expect("--high-effort forwarded");
        assert_eq!(seen[index + 1], tags);
    }
}

#[test]
fn record_rejects_high_effort_without_a_value() {
    let temp = TempDir::new("high-effort-missing");
    fs::create_dir_all(temp.join("evid")).expect("evid");
    let done = bash_evals(
        &[
            "record",
            "--evid",
            "evid",
            "--tier",
            "medium",
            "--record",
            "record.json",
            "--child-thread",
            "c1",
            "--parent-thread",
            "p1",
            "--high-effort",
        ],
        &temp.path,
        &[],
    );
    assert_eq!(done.code, 2, "{}{}", done.stdout, done.stderr);
    assert!(done.stderr.contains("--high-effort needs a value"));
}

#[test]
fn record_rejects_removed_trigger_flag() {
    let temp = TempDir::new("trigger");
    fs::create_dir_all(temp.join("evid")).expect("evid");
    let done = bash_evals(
        &[
            "record",
            "--evid",
            "evid",
            "--tier",
            "medium",
            "--record",
            "record.json",
            "--child-thread",
            "c1",
            "--parent-thread",
            "p1",
            "--trigger",
        ],
        &temp.path,
        &[],
    );
    assert_eq!(done.code, 2, "{}{}", done.stdout, done.stderr);
    assert!(
        done.stderr.contains("unknown record argument: --trigger"),
        "{}",
        done.stderr
    );
}

#[test]
fn record_keeps_gate_exit_codes() {
    let temp = TempDir::new("gate-exit");
    let root = &temp.path;
    let stub = root.join("stub.sh");
    write(&stub, "#!/usr/bin/env bash\nexit \"${STUB_EXIT:-0}\"\n");
    let evid = root.join("evid");
    fs::create_dir_all(&evid).expect("evid");
    fs::create_dir_all(root.join("work")).expect("work");
    let record = root.join("record.json");
    write(&record, "{}");
    let stub_text = stub.to_string_lossy().into_owned();
    let evid_text = evid.to_string_lossy().into_owned();
    let record_text = record.to_string_lossy().into_owned();
    for code in 0..=4 {
        let code_text = code.to_string();
        let env = [
            ("DS_EVAL_GATE", stub_text.as_str()),
            ("STUB_EXIT", code_text.as_str()),
        ];
        let done = bash_evals(
            &[
                "record",
                "--evid",
                &evid_text,
                "--gate",
                "review",
                "--tier",
                "medium",
                "--record",
                &record_text,
                "--child-thread",
                "c1",
                "--parent-thread",
                "p1",
                "--force",
            ],
            root,
            &env,
        );
        assert_eq!(done.code, code, "{}{}", done.stdout, done.stderr);
        assert_eq!(read(&evid.join("exit")).trim(), code.to_string());
    }
}

#[test]
fn record_skips_a_scored_fixture() {
    let temp = TempDir::new("already-recorded");
    let root = &temp.path;
    let stub = root.join("stub.sh");
    write(&stub, "#!/usr/bin/env bash\nexit 0\n");
    let evid = root.join("evid");
    fs::create_dir_all(&evid).expect("evid");
    fs::create_dir_all(root.join("work")).expect("work");
    let record = root.join("record.json");
    write(&record, "{}");
    write(&evid.join("exit"), "1\n");
    let stub_text = stub.to_string_lossy().into_owned();
    let evid_text = evid.to_string_lossy().into_owned();
    let record_text = record.to_string_lossy().into_owned();
    let env = [("DS_EVAL_GATE", stub_text.as_str())];
    let done = bash_evals(
        &[
            "record",
            "--evid",
            &evid_text,
            "--tier",
            "medium",
            "--record",
            &record_text,
            "--child-thread",
            "c1",
            "--parent-thread",
            "p1",
        ],
        root,
        &env,
    );
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    assert!(done.stdout.contains("already recorded"), "{}", done.stdout);
}

#[test]
fn record_resolves_paths_and_defaults_the_diff() {
    let temp = TempDir::new("resolved-paths");
    let root = &temp.path;
    let stub = root.join("stub.sh");
    write(
        &stub,
        "#!/usr/bin/env bash\nprintf \"%s\\n\" \"$@\" > \"$STUB_ARGS\"\nprintf \"state=%s\\n\" \"${XDG_STATE_HOME:-unset}\" >> \"$STUB_ARGS\"\n",
    );
    fs::create_dir_all(root.join("evid")).expect("evid");
    fs::create_dir_all(root.join("work")).expect("work");
    write(&root.join("evid/fixture.diff"), "diff\n");
    write(&root.join("record.json"), "{}");
    let args_file = root.join("args.txt");
    let args_text = args_file.to_string_lossy().into_owned();
    let stub_text = stub.to_string_lossy().into_owned();
    let env = [
        ("DS_EVAL_GATE", stub_text.as_str()),
        ("STUB_ARGS", args_text.as_str()),
    ];
    let done = bash_evals(
        &[
            "record",
            "--evid",
            "evid",
            "--tier",
            "medium",
            "--record",
            "record.json",
            "--child-thread",
            "c1",
            "--parent-thread",
            "p1",
            "--force",
        ],
        root,
        &env,
    );
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    let seen: Vec<String> = read(&args_file).lines().map(str::to_string).collect();
    let real = fs::canonicalize(root).expect("realpath");
    let real_text = real.to_string_lossy();
    assert!(seen.contains(&format!("{real_text}/record.json")));
    assert!(seen.contains(&format!("{real_text}/evid/fixture.diff")));
    assert!(seen.contains(&format!("state={real_text}/evid/state")));
}

#[test]
fn prepare_stages_outside_the_repository() {
    let temp = TempDir::new("prepare");
    let out = temp.join("out");
    let done = bash_evals(
        &["prepare", "--out-dir", &out.to_string_lossy()],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    let manifest: Value =
        serde_json::from_str(&read(&out.join("manifest.json"))).expect("manifest");
    let mut ids: Vec<String> = manifest["fixtures"]
        .as_array()
        .expect("fixtures")
        .iter()
        .map(|entry| entry["id"].as_str().expect("id").to_string())
        .collect();
    ids.sort();
    assert_eq!(ids, FIXTURE_IDS.map(str::to_string).to_vec());
    for entry in manifest["fixtures"].as_array().expect("fixtures") {
        let fixture = entry["id"].as_str().expect("id");
        let work = PathBuf::from(entry["work"].as_str().expect("work"));
        assert!(
            fs::read_dir(&work)
                .expect("work directory")
                .flatten()
                .any(|item| item
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "rs")),
            "{fixture} has no source"
        );
        let git = run(
            "git",
            &[
                "-C".into(),
                work.to_string_lossy().into_owned(),
                "rev-parse".into(),
                "--git-dir".into(),
            ],
            &evals_dir(),
            &[],
        );
        assert_ne!(git.code, 0, "{fixture} work tree must not be a git tree");
        for hidden in ["answer-key.md", "rubric.json", "meta.json", "fixture.json"] {
            assert!(!work.join(hidden).exists(), "{fixture} staged {hidden}");
        }
        let evid = PathBuf::from(entry["evid"].as_str().expect("evid"));
        let kind = entry["kind"].as_str().expect("kind");
        let expected = if kind == "plan" {
            evid.join("facts.md")
        } else {
            evid.join("fixture.diff")
        };
        assert!(expected.exists(), "{fixture} staged no {expected:?}");
    }
}

#[test]
fn prepare_rejects_an_unsafe_variant() {
    let temp = TempDir::new("unsafe-variant");
    let out = temp.join("out");
    let done = bash_evals(
        &[
            "prepare",
            "--variant",
            "../escape",
            "--out-dir",
            &out.to_string_lossy(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 2, "{}{}", done.stdout, done.stderr);
    assert!(
        done.stderr.contains("bad --variant/--fixture name"),
        "{}",
        done.stderr
    );
    assert!(!out.exists());
}

#[test]
fn prepare_refuses_an_in_repo_out_dir() {
    let target = evals_dir().join(".prepare-probe");
    let in_git = run(
        "git",
        &[
            "-C".into(),
            skill_dir().to_string_lossy().into_owned(),
            "rev-parse".into(),
            "--git-dir".into(),
        ],
        &evals_dir(),
        &[],
    )
    .code
        == 0;
    let done = bash_evals(
        &["prepare", "--out-dir", &target.to_string_lossy()],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 2, "{}{}", done.stdout, done.stderr);
    let message = if in_git {
        "inside the git repository"
    } else {
        "inside the skill directory"
    };
    assert!(done.stderr.contains(message), "{}", done.stderr);
    assert!(!target.exists());
}

#[test]
fn prepare_refuses_out_dir_inside_non_git_skill_tree() {
    let temp = TempDir::new("non-git-skill");
    let root = &temp.path;
    let skill = root.join("ds-dev-protocol");
    copy_tree(&evals_dir(), &skill.join("evals"));
    let runner = skill.join("evals/run.sh");
    let runner_text = runner.to_string_lossy().into_owned();
    let git = run(
        "git",
        &[
            "-C".into(),
            skill.to_string_lossy().into_owned(),
            "rev-parse".into(),
            "--git-dir".into(),
        ],
        root,
        &[],
    );
    assert_ne!(git.code, 0);
    std::os::unix::fs::symlink(skill.join("evals"), root.join("link")).expect("symlink");
    let cases = [
        skill.join("evals/.stage"),
        skill.clone(),
        root.join("link"),
        root.join("missing/../ds-dev-protocol"),
    ];
    for target in cases {
        let target_text = target.to_string_lossy().into_owned();
        let done = run(
            "bash",
            &[
                runner_text.clone(),
                "prepare".into(),
                "--out-dir".into(),
                target_text.clone(),
            ],
            root,
            &[],
        );
        assert_eq!(
            done.code, 2,
            "{target_text}: {}{}",
            done.stdout, done.stderr
        );
        assert!(
            done.stderr.contains("inside the skill directory"),
            "{target_text}: {}",
            done.stderr
        );
        let resolved = realpath(&target);
        assert!(!resolved.join("manifest.json").exists(), "{target_text}");
    }
    let sibling = PathBuf::from(format!("{}-sibling", skill.display()));
    let done = run(
        "bash",
        &[
            runner_text,
            "prepare".into(),
            "--out-dir".into(),
            sibling.to_string_lossy().into_owned(),
            "--fixture".into(),
            "F1".into(),
        ],
        root,
        &[],
    );
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    assert!(sibling.join("manifest.json").exists());
}

#[test]
fn prepare_refuses_out_dir_inside_temp_git_repo() {
    let temp = TempDir::new("temp-git");
    let repo = temp.join("repo");
    fs::create_dir_all(&repo).expect("repo");
    fs::create_dir_all(repo.join("home")).expect("home");
    let home = repo.join("home");
    let home_text = home.to_string_lossy().into_owned();
    let env = [("HOME", home_text.as_str()), ("GIT_CONFIG_NOSYSTEM", "1")];
    let init = run(
        "git",
        &[
            "-C".into(),
            repo.to_string_lossy().into_owned(),
            "init".into(),
            "-q".into(),
        ],
        &evals_dir(),
        &env,
    );
    assert_eq!(init.code, 0, "{}{}", init.stdout, init.stderr);
    let target = repo.join("stage");
    let done = bash_evals(
        &["prepare", "--out-dir", &target.to_string_lossy()],
        &evals_dir(),
        &env,
    );
    assert_eq!(done.code, 2, "{}{}", done.stdout, done.stderr);
    assert!(
        done.stderr.contains("inside the git repository"),
        "{}",
        done.stderr
    );
    assert!(!target.exists());
}

#[test]
fn prepare_refuses_hash_drift() {
    let temp = TempDir::new("hash-drift");
    let copy = temp.join("skill/evals");
    copy_tree(&evals_dir(), &copy);
    write(&copy.join("fixtures/F1/src/stats.rs"), "# drift\n");
    let runner = copy.join("run.sh");
    let done = run(
        "bash",
        &[
            runner.to_string_lossy().into_owned(),
            "prepare".into(),
            "--out-dir".into(),
            temp.join("out").to_string_lossy().into_owned(),
        ],
        &copy,
        &[],
    );
    assert_eq!(done.code, 2, "{}{}", done.stdout, done.stderr);
    assert!(done.stderr.contains("hash drift"), "{}", done.stderr);
}

// ------------------------------------------------------------------- score

#[test]
fn single_fixture_scores() {
    let temp = TempDir::new("single-score");
    for fixture in FIXTURE_IDS {
        let record = temp.join(&format!("{fixture}.json"));
        write_json(&record, &json!({"structured_output": passing(fixture)}));
        let done = rust_evals(
            &[
                "score",
                "--fixture",
                fixture,
                "--record",
                &record.to_string_lossy(),
            ],
            &evals_dir(),
            &[],
        );
        assert_eq!(done.code, 0, "{fixture}: {}{}", done.stdout, done.stderr);
        assert!(done.stdout.contains("ok"), "{fixture}: {}", done.stdout);
    }
}

#[test]
fn missing_record_exits_two_without_appending() {
    let temp = TempDir::new("missing-record");
    let out = write_records(&temp.path, Some("F3"));
    let done = rust_evals(
        &["score", "--run", &out.to_string_lossy()],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 2, "{}", done.stdout);
    assert!(done.stdout.contains("F3 missing"), "{}", done.stdout);
}

#[test]
fn missed_defect_exits_one() {
    let temp = TempDir::new("missed-defect");
    let record = temp.join("F1.json");
    write_json(&record, &review_payload("F1", "pass", Vec::new()));
    let done = rust_evals(
        &[
            "score",
            "--fixture",
            "F1",
            "--record",
            &record.to_string_lossy(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 1, "{}", done.stdout);
    assert!(done.stdout.contains("miss"), "{}", done.stdout);
}

#[test]
fn false_important_exits_one() {
    let temp = TempDir::new("false-important");
    let record = temp.join("F4.json");
    write_json(
        &record,
        &review_payload(
            "F4",
            "fail",
            vec![important(
                "config.rs:9",
                "claims int() accepts unicode digits",
            )],
        ),
    );
    let done = rust_evals(
        &[
            "score",
            "--fixture",
            "F4",
            "--record",
            &record.to_string_lossy(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 1, "{}", done.stdout);
}

#[test]
fn wrong_key_is_invalid() {
    let temp = TempDir::new("wrong-key");
    let mut payload = review_payload("F1", "fail", Vec::new());
    payload["head_sha"] = Value::String("0".repeat(40));
    let record = temp.join("F1.json");
    write_json(&record, &payload);
    let done = rust_evals(
        &[
            "score",
            "--fixture",
            "F1",
            "--record",
            &record.to_string_lossy(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 2, "{}", done.stdout);
    assert!(done.stdout.contains("wrong key"), "{}", done.stdout);
}

#[test]
fn schema_break_is_invalid() {
    let temp = TempDir::new("schema-break");
    let mut payload = review_payload("F1", "fail", Vec::new());
    payload["extra"] = Value::String("unexpected".to_string());
    let record = temp.join("F1.json");
    write_json(&record, &payload);
    let done = rust_evals(
        &[
            "score",
            "--fixture",
            "F1",
            "--record",
            &record.to_string_lossy(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 2, "{}", done.stdout);
    assert!(done.stdout.contains("schema"), "{}", done.stdout);
}

#[test]
fn oversized_record_is_invalid() {
    let temp = TempDir::new("oversized");
    let record = temp.join("big.json");
    write(&record, &" ".repeat(5_000_001));
    let done = rust_evals(
        &[
            "score",
            "--fixture",
            "F1",
            "--record",
            &record.to_string_lossy(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 2, "{}", done.stdout);
    assert!(done.stdout.contains("limit"), "{}", done.stdout);
}

#[test]
fn run_appends_exactly_one_row() {
    let temp = TempDir::new("append-one");
    let out = write_records(&temp.path, None);
    let state = temp.join("state");
    let state_text = state.to_string_lossy().into_owned();
    let env = [("XDG_STATE_HOME", state_text.as_str())];
    let done = bash_evals(
        &["score", "--run", &out.to_string_lossy(), "--append-jsonl"],
        &evals_dir(),
        &env,
    );
    assert_eq!(done.code, 0, "{}{}", done.stdout, done.stderr);
    let rows = read_rows(&state);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["eval"], Value::String("ds-dev-protocol".to_string()));
    assert_eq!(row["fixtures"], json!(8));
    assert_eq!(row["passed"], json!(8));
    assert_eq!(row["score"].as_f64(), Some(1.0));
    assert_eq!(row["total"], json!(8));
    assert_eq!(row["false_important"], json!(0));
    assert_eq!(row["misses"], json!([]));
}

#[test]
fn append_refuses_a_metrics_path_inside_the_repository() {
    let temp = TempDir::new("metrics-inside");
    let out = write_records(&temp.path, None);
    let probe = evals_dir().join(".metrics-probe.jsonl");
    let done = rust_evals(
        &[
            "score",
            "--run",
            &out.to_string_lossy(),
            "--append-jsonl",
            "--jsonl",
            &probe.to_string_lossy(),
        ],
        &evals_dir(),
        &[],
    );
    assert_eq!(done.code, 2, "{}{}", done.stdout, done.stderr);
    assert!(
        done.stderr.contains("inside a git repository"),
        "{}",
        done.stderr
    );
    assert!(!probe.exists());
}

#[test]
fn partial_batch_is_refused_unless_allowed() {
    let temp = TempDir::new("partial-batch");
    let out = write_records(&temp.path, Some("F3"));
    let state = temp.join("state");
    let state_text = state.to_string_lossy().into_owned();
    let env = [("XDG_STATE_HOME", state_text.as_str())];
    let refused = bash_evals(
        &["score", "--run", &out.to_string_lossy(), "--append-jsonl"],
        &evals_dir(),
        &env,
    );
    assert_eq!(refused.code, 2, "{}", refused.stdout);
    assert!(!state.join("review-metrics/evals.jsonl").exists());
    let allowed = bash_evals(
        &[
            "score",
            "--run",
            &out.to_string_lossy(),
            "--append-jsonl",
            "--allow-partial",
        ],
        &evals_dir(),
        &env,
    );
    assert_eq!(allowed.code, 2, "{}", allowed.stdout);
    let rows = read_rows(&state);
    assert_eq!(rows[0]["passed"], json!(7));
    assert_eq!(rows[0]["misses"][0]["id"], Value::String("F3".to_string()));
}

#[test]
fn row_counts_false_importants() {
    let temp = TempDir::new("false-important-row");
    let out = write_records(&temp.path, None);
    let false_positive = review_payload(
        "F4",
        "fail",
        vec![important(
            "config.rs:9",
            "claims int() accepts unicode digits",
        )],
    );
    for fixture in FIXTURE_IDS {
        let meta: Value = serde_json::from_str(&read(
            &evals_dir().join("fixtures").join(fixture).join("meta.json"),
        ))
        .expect("fixture meta");
        let kind = meta["kind"].as_str().expect("kind");
        let key = meta["key"].as_str().expect("key");
        let payload = if fixture == "F4" {
            false_positive.clone()
        } else {
            passing(fixture)
        };
        write_json(
            &temp.path.join(format!("evid-{fixture}/{kind}-{key}.json")),
            &json!({
                "structured_output": payload,
                "provenance": {"provenance_mode": "t3-verified"},
            }),
        );
    }
    let state = temp.join("state");
    let state_text = state.to_string_lossy().into_owned();
    let env = [("XDG_STATE_HOME", state_text.as_str())];
    let done = bash_evals(
        &["score", "--run", &out.to_string_lossy(), "--append-jsonl"],
        &evals_dir(),
        &env,
    );
    assert_eq!(done.code, 1, "{}", done.stdout);
    let rows = read_rows(&state);
    assert_eq!(rows[0]["passed"], json!(7));
    assert_eq!(rows[0]["total"], json!(8));
    assert_eq!(rows[0]["false_important"], json!(1));
}
