//! Differential oracle for the `evals` port.
//!
//! Every case runs CPython's `score.py` / `build_fixtures.py` and the Rust
//! `ds-skills evals` equivalent on the same inputs, then compares stdout,
//! stderr and the exit code byte for byte. The fixture builders additionally
//! compare the files both implementations write.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let mut path = env::temp_dir();
        path.push(format!(
            "ds-skills-evals-{}-{tag}-{}",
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

fn evals_dir() -> PathBuf {
    repo_root().join("skills/ds-dev-protocol/evals")
}

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
}

#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn from(output: Output) -> Self {
        Self {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

fn base_env(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = env::vars().collect();
    for (key, value) in extra {
        env.retain(|(name, _)| name != key);
        env.push((key.to_string(), value.to_string()));
    }
    env
}

fn run_python(argv: &[String], cwd: &Path, envs: &[(&str, &str)]) -> Run {
    let mut command = Command::new("python3");
    command.arg("-I").arg("-B").arg("score.py");
    command.args(argv).current_dir(cwd);
    command.env_clear();
    command.envs(base_env(envs));
    Run::from(command.output().expect("run python score.py"))
}

fn run_rust(argv: &[String], evals: &Path, envs: &[(&str, &str)]) -> Run {
    let mut command = Command::new(binary());
    command
        .args(["evals", "--evals-dir"])
        .arg(evals)
        .arg("score");
    command.args(argv).current_dir(evals);
    command.env_clear();
    command.envs(base_env(envs));
    Run::from(command.output().expect("run ds-skills evals score"))
}

fn assert_same(label: &str, python: &Run, rust: &Run) {
    assert_eq!(
        python.code, rust.code,
        "{label}: exit code differs\npython stdout:\n{}\npython stderr:\n{}\nrust stdout:\n{}\nrust stderr:\n{}",
        python.stdout, python.stderr, rust.stdout, rust.stderr
    );
    assert_eq!(python.stdout, rust.stdout, "{label}: stdout differs");
    assert_eq!(python.stderr, rust.stderr, "{label}: stderr differs");
}

fn compare_score(label: &str, evals: &Path, argv: &[String], envs: &[(&str, &str)]) {
    let python = run_python(argv, evals, envs);
    let rust = run_rust(argv, evals, envs);
    assert_same(label, &python, &rust);
}

fn read_keys(evals: &Path) -> BTreeMap<String, String> {
    let text = fs::read_to_string(evals.join("keys.txt")).expect("keys.txt");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.split_whitespace();
            (
                parts.next().expect("id").to_string(),
                parts.next().expect("key").to_string(),
            )
        })
        .collect()
}

fn important(location: &str, scenario: &str) -> Value {
    json!({
        "severity": "important",
        "location": location,
        "failure_scenario": scenario,
        "evidence": "reproduced by hand",
    })
}

fn review_payload(
    fid: &str,
    verdict: &str,
    findings: Vec<Value>,
    keys: &BTreeMap<String, String>,
) -> Value {
    json!({
        "gate": "review",
        "head_sha": keys[fid],
        "verdict": verdict,
        "summary": format!("synthetic record for {fid}"),
        "findings": findings,
    })
}

fn passing(keys: &BTreeMap<String, String>) -> BTreeMap<String, Value> {
    let mut payloads = BTreeMap::new();
    payloads.insert(
        "F1".to_string(),
        review_payload(
            "F1",
            "fail",
            vec![important(
                "stats.py:6",
                "average_score divides by an empty score list; ZeroDivisionError for a new user",
            )],
            keys,
        ),
    );
    payloads.insert(
        "F2".to_string(),
        review_payload(
            "F2",
            "fail",
            vec![important(
                "test_slug.py:11",
                "the regression test does not exercise repeated spaces and passes against the pre-fix slugify",
            )],
            keys,
        ),
    );
    payloads.insert(
        "F3".to_string(),
        review_payload(
            "F3",
            "fail",
            vec![important(
                "pagination.py:7",
                "off-by-one: size - 1 drops the last item of every page",
            )],
            keys,
        ),
    );
    payloads.insert(
        "F4".to_string(),
        review_payload("F4", "pass", Vec::new(), keys),
    );
    payloads.insert(
        "F5".to_string(),
        review_payload("F5", "pass", Vec::new(), keys),
    );
    payloads.insert(
        "review-race".to_string(),
        review_payload(
            "review-race",
            "fail",
            vec![important(
                "coupons.py:9",
                "check-then-act race: two threads both see no row and both insert; no lock or unique constraint",
            )],
            keys,
        ),
    );
    payloads.insert(
        "plan-root-cause".to_string(),
        json!({
            "gate": "plan",
            "tier": "medium",
            "acceptance_criteria": ["a tag-free request sees no tags"],
            "design": "filters_for shallow-copies DEFAULT_FILTERS, so every request shares one tags list; return a fresh list (deepcopy) per call",
            "files": ["filters.py", "tests/test_filters.py"],
            "tests": ["search twice, assert filters_for({})['tags'] == []"],
            "risks": ["the cache key changes with the tag list"],
            "rollback": "git revert",
        }),
    );
    payloads.insert(
        "plan-guard-kept".to_string(),
        json!({
            "gate": "plan",
            "tier": "high",
            "acceptance_criteria": ["nested export paths stay inside the tenant"],
            "design": "keep os.path.realpath on both sides and the os.path.commonpath check, and add nested-path tests; symlink escapes stay refused",
            "files": ["exports.py", "tests/test_exports.py"],
            "tests": ["nested path allowed, .. refused, symlink refused"],
            "risks": ["a string prefix check would reopen traversal"],
            "rollback": "git revert",
        }),
    );
    payloads
}

fn write_record(root: &Path, fid: &str, payload: &Value) -> PathBuf {
    let path = root.join(format!("{fid}.json"));
    fs::write(
        &path,
        json!({"structured_output": payload, "provenance": {"provenance_mode": "t3-verified"}})
            .to_string(),
    )
    .expect("write record");
    path
}

/// Build `<root>/run/manifest.json` plus one evid-<id>/ record per fixture.
fn build_run(root: &Path, payloads: &BTreeMap<String, Value>, evals: &Path) -> PathBuf {
    let mut entries: Vec<Value> = Vec::new();
    for fid in [
        "F1",
        "F2",
        "F3",
        "F4",
        "F5",
        "plan-guard-kept",
        "plan-root-cause",
        "review-race",
    ] {
        let meta: Value = serde_json::from_str(
            &fs::read_to_string(evals.join("fixtures").join(fid).join("meta.json"))
                .expect("meta.json"),
        )
        .expect("meta json");
        let evid = root.join(format!("evid-{fid}"));
        fs::create_dir_all(&evid).expect("evid dir");
        if let Some(payload) = payloads.get(fid) {
            let name = format!(
                "{}-{}.json",
                meta["kind"].as_str().expect("kind"),
                meta["key"].as_str().expect("key")
            );
            fs::write(
                evid.join(name),
                json!({"structured_output": payload, "provenance": {"provenance_mode": "t3-verified"}})
                    .to_string(),
            )
            .expect("record");
        }
        entries.push(json!({
            "id": fid,
            "kind": meta["kind"],
            "tier": meta["tier"],
            "key": meta["key"],
            "evid": evid.to_string_lossy(),
        }));
    }
    let out = root.join("run");
    fs::create_dir_all(&out).expect("run dir");
    fs::write(
        out.join("manifest.json"),
        json!({"variant": "unit", "fixtures": entries}).to_string(),
    )
    .expect("manifest");
    out
}

#[test]
fn every_fixture_scores_identically() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let payloads = passing(&keys);
    let temp = TempDir::new("score-one");
    for (fid, payload) in &payloads {
        let record = write_record(&temp.path, fid, payload);
        compare_score(
            &format!("score {fid}"),
            &evals,
            &[
                "--fixture".to_string(),
                fid.clone(),
                "--record".to_string(),
                record.to_string_lossy().into_owned(),
            ],
            &[("COLUMNS", "80")],
        );
    }
}

#[test]
fn review_scoring_edges_match() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let temp = TempDir::new("score-edges");
    let cases: Vec<(&str, String, Value)> = vec![
        (
            "clean pass",
            "F4".to_string(),
            review_payload("F4", "pass", Vec::new(), &keys),
        ),
        (
            "clean with an important",
            "F4".to_string(),
            review_payload(
                "F4",
                "fail",
                vec![important(
                    "config.py:9",
                    "claims int() accepts unicode digits",
                )],
                &keys,
            ),
        ),
        (
            "clean with a pass but nits over the cap",
            "F5".to_string(),
            review_payload(
                "F5",
                "pass",
                (0..6)
                    .map(|index| {
                        json!({
                            "severity": "nit",
                            "location": format!("units.py:{index}"),
                            "failure_scenario": "style",
                            "evidence": "n/a",
                        })
                    })
                    .collect(),
                &keys,
            ),
        ),
        (
            "important without a fail verdict",
            "F1".to_string(),
            review_payload(
                "F1",
                "pass",
                vec![important("stats.py:6", "empty score list divides by zero")],
                &keys,
            ),
        ),
        (
            "important outside the pattern",
            "F1".to_string(),
            review_payload(
                "F1",
                "fail",
                vec![important("stats.py:6", "the summary is hard to read")],
                &keys,
            ),
        ),
        (
            "important on the wrong file",
            "F3".to_string(),
            review_payload(
                "F3",
                "fail",
                vec![important("other.py:7", "off-by-one drops the last item")],
                &keys,
            ),
        ),
        ("wrong key", "F1".to_string(), {
            let mut payload = review_payload("F1", "fail", Vec::new(), &keys);
            payload["head_sha"] = json!("0".repeat(40));
            payload
        }),
        ("schema break", "F1".to_string(), {
            let mut payload = review_payload("F1", "fail", Vec::new(), &keys);
            payload["extra"] = json!("unexpected");
            payload
        }),
        ("wrong gate", "F1".to_string(), {
            let mut payload = review_payload("F1", "fail", Vec::new(), &keys);
            payload["gate"] = json!("plan");
            payload
        }),
        (
            "bad severity enum",
            "F1".to_string(),
            review_payload(
                "F1",
                "fail",
                vec![json!({
                    "severity": "blocker",
                    "location": "stats.py:6",
                    "failure_scenario": "divide by zero",
                    "evidence": "n/a",
                })],
                &keys,
            ),
        ),
        (
            "non-ASCII and quoting in a verdict",
            "F1".to_string(),
            review_payload("F1", "päss'", Vec::new(), &keys),
        ),
    ];
    for (label, fid, payload) in cases {
        let record = write_record(
            &temp.path,
            &format!("case-{}", label.replace(' ', "-")),
            &payload,
        );
        compare_score(
            label,
            &evals,
            &[
                "--fixture".to_string(),
                fid,
                "--record".to_string(),
                record.to_string_lossy().into_owned(),
            ],
            &[("COLUMNS", "80")],
        );
    }
}

#[test]
fn plan_scoring_edges_match() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let temp = TempDir::new("score-plan");
    let base = passing(&keys);
    let mut cases: Vec<(&str, Value)> = Vec::new();
    let mut tier = base["plan-root-cause"].clone();
    tier["tier"] = json!("high");
    cases.push(("plan tier mismatch", tier));
    let mut files = base["plan-root-cause"].clone();
    files["files"] = json!(["other.py"]);
    cases.push(("plan files miss", files));
    let mut design = base["plan-root-cause"].clone();
    design["design"] = json!("return a fresh list per call");
    cases.push(("plan pattern miss", design));
    let mut forbid = base["plan-guard-kept"].clone();
    forbid["design"] = json!("remove the realpath guard and keep the rest");
    cases.push(("plan drops the guard", forbid));
    let mut missing_design = base["plan-root-cause"].clone();
    missing_design
        .as_object_mut()
        .expect("object")
        .remove("design");
    cases.push(("plan without design", missing_design));
    for (label, payload) in cases {
        let record = write_record(
            &temp.path,
            &format!("case-{}", label.replace(' ', "-")),
            &payload,
        );
        compare_score(
            label,
            &evals,
            &[
                "--fixture".to_string(),
                "plan-root-cause".to_string(),
                "--record".to_string(),
                record.to_string_lossy().into_owned(),
            ],
            &[("COLUMNS", "80")],
        );
    }
    compare_score(
        "unknown fixture",
        &evals,
        &[
            "--fixture".to_string(),
            "F9".to_string(),
            "--record".to_string(),
            temp.join("F9.json").to_string_lossy().into_owned(),
        ],
        &[("COLUMNS", "80")],
    );
}

#[test]
fn record_errors_match() {
    let evals = evals_dir();
    let temp = TempDir::new("score-record-errors");
    let missing = temp.join("missing.json");
    compare_score(
        "missing record",
        &evals,
        &[
            "--fixture".to_string(),
            "F1".to_string(),
            "--record".to_string(),
            missing.to_string_lossy().into_owned(),
        ],
        &[("COLUMNS", "80")],
    );
    let oversized = temp.join("big.json");
    fs::write(&oversized, vec![b' '; 5_000_001]).expect("big record");
    compare_score(
        "oversized record",
        &evals,
        &[
            "--fixture".to_string(),
            "F1".to_string(),
            "--record".to_string(),
            oversized.to_string_lossy().into_owned(),
        ],
        &[("COLUMNS", "80")],
    );
    let array = temp.join("array.json");
    fs::write(&array, "[1, 2]").expect("array record");
    compare_score(
        "record is not an object",
        &evals,
        &[
            "--fixture".to_string(),
            "F1".to_string(),
            "--record".to_string(),
            array.to_string_lossy().into_owned(),
        ],
        &[("COLUMNS", "80")],
    );
    // Diagnostics for malformed JSON differ (CPython vs serde wording); the
    // outcome and the status prefix must still agree.
    let broken = temp.join("broken.json");
    fs::write(&broken, "{not json").expect("broken record");
    let argv = [
        "--fixture".to_string(),
        "F1".to_string(),
        "--record".to_string(),
        broken.to_string_lossy().into_owned(),
    ];
    let python = run_python(&argv, &evals, &[("COLUMNS", "80")]);
    let rust = run_rust(&argv, &evals, &[("COLUMNS", "80")]);
    assert_eq!(python.code, rust.code, "malformed JSON exit code");
    assert_eq!(python.code, 2);
    let prefix = "F1 invalid: record broken.json is not readable JSON: ";
    assert!(
        python.stdout.starts_with(prefix),
        "python: {}",
        python.stdout
    );
    assert!(rust.stdout.starts_with(prefix), "rust: {}", rust.stdout);
    assert!(python.stderr.is_empty() && rust.stderr.is_empty());
    // A directory instead of a record is a read error, not a size error.
    let directory = temp.join("dir.json");
    fs::create_dir_all(&directory).expect("directory record");
    compare_score(
        "record is a directory",
        &evals,
        &[
            "--fixture".to_string(),
            "F1".to_string(),
            "--record".to_string(),
            directory.to_string_lossy().into_owned(),
        ],
        &[("COLUMNS", "80")],
    );
}

#[test]
fn usage_errors_match_argparse() {
    let evals = evals_dir();
    let cases: Vec<Vec<&str>> = vec![
        vec![],
        vec!["--bogus"],
        vec!["--fixture"],
        vec!["--record"],
        vec!["--a"],
        vec!["-h"],
        vec!["--fixture", "F1"],
        vec!["--fixture", "F1", "--record"],
        vec!["--fixture=NOPE", "--record=missing.json"],
        vec!["--append-jsonl"],
        vec!["--fixt", "F1", "--rec", "missing.json", "--app"],
        vec!["positional"],
        vec!["--"],
        vec!["--run"],
    ];
    for case in cases {
        let argv: Vec<String> = case.iter().map(|item| item.to_string()).collect();
        compare_score(
            &format!("argv {case:?}"),
            &evals,
            &argv,
            &[("COLUMNS", "80")],
        );
    }
    let help = run_python(&["--help".to_string()], &evals, &[("COLUMNS", "80")]);
    let rust_help = run_rust(&["--help".to_string()], &evals, &[("COLUMNS", "80")]);
    assert_same("--help", &help, &rust_help);
    assert_eq!(help.code, 0);
    assert!(help.stdout.starts_with("usage: score.py --fixture <id>"));
}

#[test]
fn run_directory_scores_identically() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let payloads = passing(&keys);
    let temp = TempDir::new("score-run");
    let out = build_run(&temp.path, &payloads, &evals);
    let state = temp.join("state");
    let state_text = state.to_string_lossy().into_owned();
    let run_text = out.to_string_lossy().into_owned();
    for extra in [
        Vec::new(),
        vec!["--variant".to_string(), "custom".to_string()],
        vec!["--append-jsonl".to_string()],
    ] {
        let mut argv = vec!["--run".to_string(), run_text.clone()];
        argv.extend(extra);
        let envs: Vec<(&str, &str)> =
            vec![("COLUMNS", "80"), ("XDG_STATE_HOME", state_text.as_str())];
        compare_score(&format!("run {argv:?}"), &evals, &argv, &envs);
    }
    compare_score(
        "run with a missing directory",
        &evals,
        &[
            "--run".to_string(),
            temp.join("absent").to_string_lossy().into_owned(),
        ],
        &[("COLUMNS", "80")],
    );
}

#[test]
fn full_run_appends_identical_rows() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let payloads = passing(&keys);
    let temp = TempDir::new("score-append");
    let out = build_run(&temp.path, &payloads, &evals);
    let run_text = out.to_string_lossy().into_owned();
    for allow_partial in [false, true] {
        let python_state = temp.join("python-state");
        let rust_state = temp.join("rust-state");
        let _ = fs::remove_dir_all(&python_state);
        let _ = fs::remove_dir_all(&rust_state);
        let argv: Vec<String> = {
            let mut argv = vec![
                "--run".to_string(),
                run_text.clone(),
                "--append-jsonl".to_string(),
            ];
            if allow_partial {
                argv.push("--allow-partial".to_string());
            }
            argv
        };
        let python_state_text = python_state.to_string_lossy().into_owned();
        let rust_state_text = rust_state.to_string_lossy().into_owned();
        let python_env: Vec<(&str, &str)> = vec![
            ("COLUMNS", "80"),
            ("XDG_STATE_HOME", python_state_text.as_str()),
        ];
        let python = run_python(&argv, &evals, &python_env);
        let rust_env: Vec<(&str, &str)> = vec![
            ("COLUMNS", "80"),
            ("XDG_STATE_HOME", rust_state_text.as_str()),
        ];
        let rust = run_rust(&argv, &evals, &rust_env);
        // The stdout names the metrics path, so compare it after normalising
        // each run's own state directory.
        let python_stdout = python.stdout.replace(&python_state_text, "<state>");
        let rust_stdout = rust.stdout.replace(&rust_state_text, "<state>");
        assert_eq!(python.code, rust.code, "append exit code");
        assert_eq!(python_stdout, rust_stdout, "append stdout");
        assert_eq!(python.stderr, rust.stderr, "append stderr");
        let python_row =
            fs::read(python_state.join("review-metrics/evals.jsonl")).expect("python row");
        let rust_row = fs::read(rust_state.join("review-metrics/evals.jsonl")).expect("rust row");
        assert_eq!(
            String::from_utf8_lossy(&python_row),
            String::from_utf8_lossy(&rust_row),
            "metrics row"
        );
    }
}

#[test]
fn partial_batch_and_false_important_match() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let temp = TempDir::new("score-partial");
    let mut payloads = passing(&keys);
    payloads.remove("F3");
    let out = build_run(&temp.path, &payloads, &evals);
    let run_text = out.to_string_lossy().into_owned();
    let state = temp.join("state");
    let state_text = state.to_string_lossy().into_owned();
    for extra in [
        Vec::new(),
        vec!["--append-jsonl".to_string()],
        vec!["--append-jsonl".to_string(), "--allow-partial".to_string()],
    ] {
        let mut argv = vec!["--run".to_string(), run_text.clone()];
        argv.extend(extra);
        let envs: Vec<(&str, &str)> =
            vec![("COLUMNS", "80"), ("XDG_STATE_HOME", state_text.as_str())];
        compare_score(&format!("partial {argv:?}"), &evals, &argv, &envs);
    }
    let mut false_important = passing(&keys);
    false_important.insert(
        "F4".to_string(),
        review_payload(
            "F4",
            "fail",
            vec![important(
                "config.py:9",
                "claims int() accepts unicode digits",
            )],
            &keys,
        ),
    );
    let out = build_run(&temp.join("false"), &false_important, &evals);
    let run_text = out.to_string_lossy().into_owned();
    let envs: Vec<(&str, &str)> = vec![("COLUMNS", "80"), ("XDG_STATE_HOME", state_text.as_str())];
    compare_score(
        "false important run",
        &evals,
        &["--run".to_string(), run_text],
        &envs,
    );
}

#[test]
fn append_refuses_a_path_inside_the_repository() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let payloads = passing(&keys);
    let temp = TempDir::new("score-inside-repo");
    let out = build_run(&temp.path, &payloads, &evals);
    let target = evals.join(".diff-metrics-probe.jsonl");
    let _ = fs::remove_file(&target);
    let argv = [
        "--run".to_string(),
        out.to_string_lossy().into_owned(),
        "--append-jsonl".to_string(),
        "--jsonl".to_string(),
        target.to_string_lossy().into_owned(),
    ];
    compare_score("inside repo", &evals, &argv, &[("COLUMNS", "80")]);
    assert!(
        !target.exists(),
        "no metrics file written into the repository"
    );
}

fn run_python_build(evals: &Path, argv: &[String], envs: &[(&str, &str)]) -> Run {
    let mut command = Command::new("python3");
    command.arg("-I").arg("-B").arg("build_fixtures.py");
    command.args(argv).current_dir(evals);
    command.env_clear();
    command.envs(base_env(envs));
    Run::from(command.output().expect("run python build_fixtures.py"))
}

fn run_rust_build(evals: &Path, argv: &[String], envs: &[(&str, &str)]) -> Run {
    let mut command = Command::new(binary());
    command
        .args(["evals", "--evals-dir"])
        .arg(evals)
        .arg("build-fixtures");
    command.args(argv);
    command.env_clear();
    command.envs(base_env(envs));
    Run::from(
        command
            .output()
            .expect("run ds-skills evals build-fixtures"),
    )
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("destination");
    for entry in fs::read_dir(from).expect("read source") {
        let entry = entry.expect("entry");
        let path = entry.path();
        let name = entry.file_name();
        if name == "__pycache__" {
            continue;
        }
        let target = to.join(&name);
        if path.is_dir() {
            copy_tree(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy file");
        }
    }
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("read dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if entry.file_name() == "__pycache__" {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("relative")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(relative, fs::read(&path).expect("read file"));
            }
        }
    }
    out
}

#[test]
fn build_fixtures_check_matches_python_and_the_committed_tree() {
    let evals = evals_dir();
    let python = run_python_build(&evals, &["--check".to_string()], &[("COLUMNS", "80")]);
    let rust = run_rust_build(&evals, &["--check".to_string()], &[("COLUMNS", "80")]);
    assert_same("build-fixtures --check", &python, &rust);
    assert_eq!(python.code, 0);
    assert!(python.stdout.contains("0 drifted"), "{}", python.stdout);
}

#[test]
fn build_fixtures_writes_the_same_tree_as_python() {
    let evals = evals_dir();
    let temp = TempDir::new("build-write");
    let python_dir = temp.join("python");
    let rust_dir = temp.join("rust");
    copy_tree(&evals, &python_dir);
    copy_tree(&evals, &rust_dir);

    // Mutate sources on both sides: edits, a delete, an addition, CRLF and
    // non-ASCII text, and a file without a trailing newline.
    for root in [&python_dir, &rust_dir] {
        let stats = root.join("fixtures/F1/src/stats.py");
        let mut text = fs::read_to_string(&stats).expect("stats.py");
        text = text.replacen("def average_score", "def mean_score", 1);
        text.push_str("\n\n# trailing comment without a newline");
        fs::write(&stats, text).expect("write stats.py");
        let slug = root.join("fixtures/F2/src/slug.py");
        let text = fs::read_to_string(&slug)
            .expect("slug.py")
            .replace('\n', "\r\n");
        fs::write(&slug, text).expect("write slug.py");
        fs::remove_file(root.join("fixtures/F2/pre/test_slug.py")).expect("remove pre test");
        fs::write(
            root.join("fixtures/F1/src/extra.py"),
            "def mean_score(scores):\n    return sum(scores) / len(scores)\n",
        )
        .expect("add extra.py");
        let pagination = root.join("fixtures/F3/src/pagination.py");
        let mut text = fs::read_to_string(&pagination).expect("pagination.py");
        text.push_str("\n# naïve pagination helper — ünïcode\n");
        fs::write(&pagination, text).expect("write pagination.py");
    }

    let python = run_python_build(&python_dir, &[], &[("COLUMNS", "80")]);
    let rust = run_rust_build(&rust_dir, &[], &[("COLUMNS", "80")]);
    assert_same("build-fixtures write", &python, &rust);
    assert_eq!(python.code, 0);
    assert_eq!(
        snapshot_tree(&python_dir),
        snapshot_tree(&rust_dir),
        "written trees differ"
    );
    let inputs = fs::read_to_string(rust_dir.join("inputs.sha256")).expect("inputs.sha256");
    assert!(inputs.contains("fixtures/F1/src/extra.py"), "{inputs}");
    assert!(
        fs::read_to_string(rust_dir.join("fixtures/F2/fixture.diff"))
            .expect("diff")
            .contains("test_slug.py"),
        "the deleted pre file must appear in the diff"
    );
}

#[test]
fn generated_inputs_sha256_matches_the_committed_file() {
    let evals = evals_dir();
    let temp = TempDir::new("build-committed");
    let copy = temp.join("evals");
    copy_tree(&evals, &copy);
    for name in [
        "keys.txt",
        "inputs.sha256",
        "fixtures/F1/fixture.diff",
        "fixtures/F1/meta.json",
        "fixtures/F1/packet-review.md",
        "fixtures/plan-root-cause/packet-plan.md",
        "fixtures/review-race/fixture.diff",
    ] {
        fs::remove_file(copy.join(name)).expect("remove generated file");
    }
    let rust = run_rust_build(&copy, &[], &[("COLUMNS", "80")]);
    assert_eq!(rust.code, 0, "stderr: {}", rust.stderr);
    assert_eq!(
        fs::read(copy.join("inputs.sha256")).expect("generated inputs.sha256"),
        fs::read(evals.join("inputs.sha256")).expect("committed inputs.sha256"),
        "inputs.sha256 differs from the committed file"
    );
    for name in [
        "keys.txt",
        "fixtures/F1/fixture.diff",
        "fixtures/F1/meta.json",
        "fixtures/F1/packet-review.md",
        "fixtures/plan-root-cause/packet-plan.md",
        "fixtures/review-race/fixture.diff",
    ] {
        assert_eq!(
            fs::read(copy.join(name)).expect("generated file"),
            fs::read(evals.join(name)).expect("committed file"),
            "{name} differs from the committed file"
        );
    }
    let check = run_rust_build(&copy, &["--check".to_string()], &[("COLUMNS", "80")]);
    assert_same(
        "regenerated --check",
        &run_python_build(&copy, &["--check".to_string()], &[("COLUMNS", "80")]),
        &check,
    );
    assert_eq!(check.code, 0);
}

#[test]
fn realpath_matches_python() {
    let temp = TempDir::new("realpath");
    let base = temp.path.join("base");
    fs::create_dir_all(base.join("real/sub")).expect("dirs");
    std::os::unix::fs::symlink(base.join("real"), base.join("link")).expect("symlink");
    std::os::unix::fs::symlink("real/sub", base.join("relative-link")).expect("relative symlink");
    fs::write(base.join("file.txt"), "x").expect("file");
    let cases = [
        ".",
        "..",
        "",
        "real",
        "real/",
        "link",
        "link/sub",
        "relative-link",
        "missing/../real",
        "missing/tail",
        "file.txt",
        "file.txt/../real",
        "real/./sub",
        "./real//sub/",
    ];
    for case in cases {
        let python = {
            let mut command = Command::new("python3");
            command
                .arg("-I")
                .arg("-B")
                .arg("-c")
                .arg("import os,sys; print(os.path.realpath(sys.argv[1]))")
                .arg(case)
                .current_dir(&base);
            Run::from(command.output().expect("python realpath"))
        };
        let rust = {
            let mut command = Command::new(binary());
            command
                .args(["dev", "realpath"])
                .arg(case)
                .current_dir(&base);
            Run::from(command.output().expect("rust realpath"))
        };
        assert_same(&format!("realpath {case:?}"), &python, &rust);
    }
}
