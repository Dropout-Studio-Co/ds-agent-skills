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
                "stats.rs:12",
                "average_score divides by an empty score slice; attempt to divide by zero panics for a new user",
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
                "test_slug.rs:11",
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
                "pagination.rs:6",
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
                "coupons.rs:38",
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
            "design": "filters_for shallow-clones the Rc, so every request shares one tags vec; return a fresh Vec per call",
            "files": ["filters.rs", "test_filters.rs"],
            "tests": ["search twice, assert filters_for(None).tags.borrow().is_empty()"],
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
            "design": "keep fs::canonicalize on both sides and the Path::starts_with check, and add nested-path tests; symlink escapes stay refused",
            "files": ["exports.rs", "test_exports.rs"],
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
                    "config.rs:9",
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
                            "location": format!("units.rs:{index}"),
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
                vec![important("stats.rs:6", "empty score list divides by zero")],
                &keys,
            ),
        ),
        (
            "important outside the pattern",
            "F1".to_string(),
            review_payload(
                "F1",
                "fail",
                vec![important("stats.rs:6", "the summary is hard to read")],
                &keys,
            ),
        ),
        (
            "important on the wrong file",
            "F3".to_string(),
            review_payload(
                "F3",
                "fail",
                vec![important("other.rs:7", "off-by-one drops the last item")],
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
                    "location": "stats.rs:6",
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
    files["files"] = json!(["other.rs"]);
    cases.push(("plan files miss", files));
    let mut design = base["plan-root-cause"].clone();
    design["design"] = json!("return a fresh list per call");
    cases.push(("plan pattern miss", design));
    let mut forbid = base["plan-guard-kept"].clone();
    forbid["design"] = json!("remove the canonicalize guard and keep the rest");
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
    // argparse wraps at COLUMNS - 2 (then the terminal width, then 80).
    for columns in ["10", "20", "30", "40", "60", "80", "120", "200", ""] {
        let argv: Vec<String> = vec!["--bogus".to_string()];
        compare_score(
            &format!("usage at COLUMNS={columns:?}"),
            &evals,
            &argv,
            &[("COLUMNS", columns)],
        );
    }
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
                "config.rs:9",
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
        let stats = root.join("fixtures/F1/src/stats.rs");
        let mut text = fs::read_to_string(&stats).expect("stats.rs");
        text = text.replacen("pub fn average_score", "pub fn mean_score", 1);
        text.push_str("\n\n// trailing comment without a newline");
        fs::write(&stats, text).expect("write stats.rs");
        let slug = root.join("fixtures/F2/src/slug.rs");
        let text = fs::read_to_string(&slug)
            .expect("slug.rs")
            .replace('\n', "\r\n");
        fs::write(&slug, text).expect("write slug.rs");
        fs::remove_file(root.join("fixtures/F2/pre/test_slug.rs")).expect("remove pre test");
        fs::write(
            root.join("fixtures/F1/src/extra.rs"),
            "pub fn mean_score(scores: &[i64]) -> i64 {\n    scores.iter().sum::<i64>() / scores.len() as i64\n}\n",
        )
        .expect("add extra.rs");
        let pagination = root.join("fixtures/F3/src/pagination.rs");
        let mut text = fs::read_to_string(&pagination).expect("pagination.rs");
        text.push_str("\n// naïve pagination helper — ünïcode\n");
        fs::write(&pagination, text).expect("write pagination.rs");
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
    assert!(inputs.contains("fixtures/F1/src/extra.rs"), "{inputs}");
    assert!(
        fs::read_to_string(rust_dir.join("fixtures/F2/fixture.diff"))
            .expect("diff")
            .contains("test_slug.rs"),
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

/// CPython 3.13 rewrote `realpath`: a symlink cycle now stops at the link
/// itself, while 3.12 and earlier stop at the link's parent directory. Both
/// terminate, so only the exact cycle path is version-dependent.
fn python_stops_cycles_at_the_link() -> bool {
    let output = Command::new("python3")
        .args([
            "-I",
            "-B",
            "-c",
            "import sys; print(sys.version_info >= (3, 13))",
        ])
        .output()
        .expect("python version");
    String::from_utf8_lossy(&output.stdout).trim() == "True"
}

#[test]
fn realpath_matches_python() {
    let temp = TempDir::new("realpath");
    let base = temp.path.join("base");
    fs::create_dir_all(base.join("real/sub")).expect("dirs");
    fs::create_dir_all(base.join("x")).expect("x dir");
    fs::create_dir_all(base.join("loop")).expect("loop dir");
    std::os::unix::fs::symlink(base.join("real"), base.join("link")).expect("symlink");
    std::os::unix::fs::symlink("real/sub", base.join("relative-link")).expect("relative symlink");
    std::os::unix::fs::symlink("../real/target", base.join("x/lnk")).expect("nested symlink");
    std::os::unix::fs::symlink("../nowhere", base.join("broken")).expect("broken symlink");
    std::os::unix::fs::symlink("self", base.join("loop/self")).expect("loop symlink");
    fs::create_dir_all(base.join("real/target")).expect("target dir");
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
        // A missing part must not stop symlink resolution after it.
        "x/missing/../lnk",
        "x/missing/deeper/../../lnk",
        "missing/../x/lnk",
        "x/lnk/../..",
        "x/lnk/../target",
        "broken/tail",
        "broken/../real",
    ];
    for case in cases {
        let python = python_realpath(&base, case);
        let rust = rust_realpath(&base, case);
        assert_same(&format!("realpath {case:?}"), &python, &rust);
    }
    for case in ["loop/self", "loop/self/tail", "loop/self/../real"] {
        let python = python_realpath(&base, case);
        let rust = rust_realpath(&base, case);
        assert_eq!(python.code, rust.code, "realpath {case:?} exit code");
        assert_eq!(python.code, 0);
        if python_stops_cycles_at_the_link() {
            assert_eq!(python.stdout, rust.stdout, "realpath {case:?} stdout");
        } else {
            assert!(rust.stdout.starts_with(base.to_string_lossy().as_ref()));
        }
    }
}

fn python_realpath(base: &Path, case: &str) -> Run {
    let mut command = Command::new("python3");
    command
        .arg("-I")
        .arg("-B")
        .arg("-c")
        .arg("import os,sys; print(os.path.realpath(sys.argv[1]))")
        .arg(case)
        .current_dir(base);
    Run::from(command.output().expect("python realpath"))
}

fn rust_realpath(base: &Path, case: &str) -> Run {
    let mut command = Command::new(binary());
    command
        .args(["dev", "realpath"])
        .arg(case)
        .current_dir(base);
    Run::from(command.output().expect("rust realpath"))
}

fn run_python_meta(evals: &Path, id: &str) -> Run {
    // Exactly the expression run.sh used before the port.
    let script = "import json, sys; m = json.load(open(sys.argv[1])); \
                  print(m[\"kind\"], m[\"tier\"], m[\"key\"])";
    let mut command = Command::new("python3");
    command
        .arg("-I")
        .arg("-B")
        .arg("-c")
        .arg(script)
        .arg(evals.join("fixtures").join(id).join("meta.json"));
    Run::from(command.output().expect("python meta"))
}

fn run_rust_meta(evals: &Path, id: &str) -> Run {
    let mut command = Command::new(binary());
    command
        .args(["evals", "--evals-dir"])
        .arg(evals)
        .args(["meta", id]);
    Run::from(command.output().expect("rust meta"))
}

#[test]
fn meta_matches_the_run_sh_expression() {
    let evals = evals_dir();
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
        let python = run_python_meta(&evals, fid);
        let rust = run_rust_meta(&evals, fid);
        assert_same(&format!("meta {fid}"), &python, &rust);
        assert_eq!(python.code, 0);
        let fields: Vec<&str> = rust.stdout.trim().split(' ').collect();
        assert_eq!(fields.len(), 3, "meta {fid} prints kind tier key");
        assert!(rust.stdout.ends_with('\n'));
    }
    // An unknown fixture fails on both sides, and run.sh's `|| die` catches it.
    let python = run_python_meta(&evals, "F9");
    let rust = run_rust_meta(&evals, "F9");
    assert_eq!(python.code, 1);
    assert_eq!(rust.code, 2);
    assert!(python.stdout.is_empty());
    assert!(rust.stdout.is_empty(), "{}", rust.stdout);
    assert!(!python.stderr.is_empty() && !rust.stderr.is_empty());
}

/// Write a manifest, run both implementations with `--append-jsonl`, and return
/// the pair of runs plus whether each one wrote a metrics row.
fn run_bad_manifest(temp: &TempDir, tag: &str, manifest: &str) -> (Run, Run, bool, bool) {
    let evals = evals_dir();
    let root = temp.join(tag);
    fs::create_dir_all(&root).expect("bad manifest dir");
    fs::write(root.join("manifest.json"), manifest).expect("manifest");
    let python_jsonl = root.join("python.jsonl");
    let rust_jsonl = root.join("rust.jsonl");
    let argv = |jsonl: &Path| {
        vec![
            "--run".to_string(),
            root.to_string_lossy().into_owned(),
            "--append-jsonl".to_string(),
            "--jsonl".to_string(),
            jsonl.to_string_lossy().into_owned(),
        ]
    };
    let python = run_python(&argv(&python_jsonl), &evals, &[("COLUMNS", "80")]);
    let rust = run_rust(&argv(&rust_jsonl), &evals, &[("COLUMNS", "80")]);
    (python, rust, python_jsonl.exists(), rust_jsonl.exists())
}

#[test]
fn malformed_manifests_fail_without_a_row() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let temp = TempDir::new("bad-manifest");
    let evid = temp.join("evid");
    fs::create_dir_all(&evid).expect("evid");
    let payloads = passing(&keys);
    fs::write(
        evid.join(format!("review-{}.json", keys["F4"])),
        json!({"structured_output": payloads["F4"], "provenance": {"provenance_mode": "t3-verified"}})
            .to_string(),
    )
    .expect("F4 record");
    let good = json!({
        "id": "F4",
        "kind": "review",
        "key": keys["F4"],
        "evid": evid.to_string_lossy(),
    });
    let evid_text = evid.to_string_lossy().into_owned();
    // Every shape CPython rejects with an uncaught AttributeError or TypeError.
    let cases: Vec<(&str, String)> = vec![
        ("manifest is a list", "[]".to_string()),
        ("manifest is a string", "\"text\"".to_string()),
        ("manifest is a number", "5".to_string()),
        ("manifest is a bool", "true".to_string()),
        (
            "fixtures is an object",
            r#"{"fixtures": {"a": 1}}"#.to_string(),
        ),
        (
            "fixtures holds strings",
            r#"{"fixtures": ["F1"]}"#.to_string(),
        ),
        ("fixtures is a number", r#"{"fixtures": 1}"#.to_string()),
        ("fixtures is a string", r#"{"fixtures": "ab"}"#.to_string()),
        (
            "evid is a number",
            r#"{"fixtures": [{"id": "F4", "kind": "review", "key": "k", "evid": 5}]}"#.to_string(),
        ),
        (
            "evid is a bool",
            r#"{"fixtures": [{"id": "F4", "kind": "review", "key": "k", "evid": true}]}"#
                .to_string(),
        ),
        (
            "id is unhashable",
            format!(
                r#"{{"fixtures": [{{"id": [], "kind": "review", "key": "{}", "evid": "{evid_text}"}}]}}"#,
                keys["F4"]
            ),
        ),
        (
            "a good entry then a broken one",
            format!(r#"{{"fixtures": [{good}, "F1"]}}"#),
        ),
    ];
    for (label, manifest) in cases {
        let (python, rust, python_row, rust_row) =
            run_bad_manifest(&temp, &label.replace(' ', "-"), &manifest);
        assert_eq!(python.code, 1, "{label}: python exit code");
        assert_eq!(rust.code, 1, "{label}: rust exit code\n{}", rust.stderr);
        assert_eq!(python.stdout, rust.stdout, "{label}: stdout differs");
        assert!(!rust.stderr.is_empty(), "{label}: rust needs a stderr note");
        assert!(!python_row, "{label}: python wrote a row");
        assert!(!rust_row, "{label}: rust wrote a row");
    }
    // A well-formed manifest with no fixtures still scores, on both sides.
    let (python, rust, python_row, rust_row) =
        run_bad_manifest(&temp, "no-fixtures", r#"{"fixtures": []}"#);
    assert_eq!(python.code, rust.code, "empty fixture list: exit code");
    assert_eq!(python.code, 0);
    assert_eq!(
        python.stdout.replace("python.jsonl", "<jsonl>"),
        rust.stdout.replace("rust.jsonl", "<jsonl>"),
        "empty fixture list: stdout"
    );
    assert_eq!(python.stderr, rust.stderr, "empty fixture list: stderr");
    assert!(python_row && rust_row);
}

#[test]
fn nan_in_a_gate_wrapper_scores_ok() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let temp = TempDir::new("nan-record");
    let payload = passing(&keys)["F4"].clone();
    let record = temp.join("F4.json");
    // json.dumps(NaN) writes a bare NaN, which Python's json.loads accepts.
    fs::write(
        &record,
        format!(
            r#"{{"structured_output": {}, "total_cost_usd": NaN, "duration_ms": 12}}"#,
            payload
        ),
    )
    .expect("nan record");
    let argv = vec![
        "--fixture".to_string(),
        "F4".to_string(),
        "--record".to_string(),
        record.to_string_lossy().into_owned(),
    ];
    let python = run_python(&argv, &evals, &[("COLUMNS", "80")]);
    let rust = run_rust(&argv, &evals, &[("COLUMNS", "80")]);
    assert_same("NaN in the gate wrapper", &python, &rust);
    assert_eq!(python.code, 0, "{}", python.stdout);
    assert_eq!(python.stdout.trim(), "F4 ok");
}

/// Write a run under `m6`, append its metrics row on both sides and compare.
///
/// `dotted` passes `--run <dir>/.`, which pathlib still names `m6`.
fn compare_appended_row(label: &str, manifest: &Value, dotted: bool, temp: &TempDir) {
    let evals = evals_dir();
    let root = temp.join(&label.replace(' ', "-"));
    let run = root.join("m6");
    fs::create_dir_all(&run).expect("run dir");
    fs::write(run.join("manifest.json"), manifest.to_string()).expect("manifest");
    let mut run_arg = run.to_string_lossy().into_owned();
    if dotted {
        run_arg.push_str("/.");
    }
    let python_state = root.join("python-state");
    let rust_state = root.join("rust-state");
    let python_state_text = python_state.to_string_lossy().into_owned();
    let rust_state_text = rust_state.to_string_lossy().into_owned();
    let argv: Vec<String> = vec!["--run".to_string(), run_arg, "--append-jsonl".to_string()];
    let python = run_python(
        &argv,
        &evals,
        &[("COLUMNS", "80"), ("XDG_STATE_HOME", &python_state_text)],
    );
    let rust = run_rust(
        &argv,
        &evals,
        &[("COLUMNS", "80"), ("XDG_STATE_HOME", &rust_state_text)],
    );
    assert_eq!(
        python.stdout.replace(&python_state_text, "<state>"),
        rust.stdout.replace(&rust_state_text, "<state>"),
        "{label}: stdout"
    );
    assert_eq!(python.code, rust.code, "{label}: exit code");
    assert_eq!(python.stderr, rust.stderr, "{label}: stderr");
    let python_row = fs::read_to_string(python_state.join("review-metrics/evals.jsonl"))
        .unwrap_or_else(|_| panic!("{label}: python row"));
    let rust_row = fs::read_to_string(rust_state.join("review-metrics/evals.jsonl"))
        .unwrap_or_else(|_| panic!("{label}: rust row"));
    assert_eq!(python_row, rust_row, "{label}: metrics row");
}

#[test]
fn run_variant_keeps_its_json_type() {
    let evals = evals_dir();
    let keys = read_keys(&evals);
    let payloads = passing(&keys);
    let temp = TempDir::new("variant-type");
    let run = build_run(&temp.path, &payloads, &evals);
    let base: Value =
        serde_json::from_str(&fs::read_to_string(run.join("manifest.json")).expect("manifest"))
            .expect("manifest json");
    for (label, variant) in [
        ("number variant", json!(5)),
        ("float variant", json!(1.5)),
        ("string variant", json!("text")),
        ("bool variant", json!(true)),
        ("zero takes the run name", json!(0)),
        ("null takes the run name", Value::Null),
    ] {
        let mut manifest = base.clone();
        manifest["variant"] = variant;
        compare_appended_row(label, &manifest, false, &temp);
    }
    let mut manifest = base.clone();
    manifest.as_object_mut().expect("object").remove("variant");
    compare_appended_row("dotted run name", &manifest, true, &temp);
}

#[test]
fn build_fixtures_walks_symlinks_like_python() {
    let evals = evals_dir();
    let temp = TempDir::new("build-symlinks");
    let python_dir = temp.join("python");
    let rust_dir = temp.join("rust");
    copy_tree(&evals, &python_dir);
    copy_tree(&evals, &rust_dir);
    for root in [&python_dir, &rust_dir] {
        let src = root.join("fixtures/F1/src");
        std::os::unix::fs::symlink("stats.rs", src.join("linked.rs")).expect("file symlink");
        std::os::unix::fs::symlink("../nowhere", src.join("broken.rs")).expect("broken symlink");
        std::os::unix::fs::symlink("../../F2/src", src.join("linkeddir")).expect("dir symlink");
        std::os::unix::fs::symlink(".", src.join("selfdir")).expect("self symlink");
        std::os::unix::fs::symlink("../facts.md", root.join("fixtures/F1/pre/linked-facts.md"))
            .expect("pre symlink");
    }
    let python = run_python_build(&python_dir, &[], &[("COLUMNS", "80")]);
    let rust = run_rust_build(&rust_dir, &[], &[("COLUMNS", "80")]);
    assert_same("build-fixtures with symlinks", &python, &rust);
    assert_eq!(python.code, 0, "{}", python.stderr);
    assert_eq!(
        snapshot_regular_files(&python_dir),
        snapshot_regular_files(&rust_dir),
        "written trees differ"
    );
    let diff = fs::read_to_string(rust_dir.join("fixtures/F1/fixture.diff")).expect("diff");
    assert!(
        diff.contains("b/linked.rs"),
        "a symlink to a file is a file"
    );
    assert!(!diff.contains("broken.rs"), "a broken symlink is skipped");
    assert!(
        !diff.contains("linkeddir/") && !diff.contains("selfdir"),
        "a symlinked directory is never descended into"
    );
    let check = run_rust_build(&rust_dir, &["--check".to_string()], &[("COLUMNS", "80")]);
    assert_same(
        "regenerated symlink tree --check",
        &run_python_build(&python_dir, &["--check".to_string()], &[("COLUMNS", "80")]),
        &check,
    );
    assert_eq!(check.code, 0);
}

/// Regular files only: symlinks are never followed, so a broken one cannot fail.
fn snapshot_regular_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("read dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if entry.file_name() == "__pycache__" {
                continue;
            }
            let metadata = fs::symlink_metadata(&path).expect("metadata");
            if metadata.is_dir() {
                stack.push(path);
            } else if metadata.is_file() {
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
