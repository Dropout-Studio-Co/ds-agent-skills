//! Security and lifecycle integration tests for the compiled `ds-skills depup` CLI.
//!
//! Ported from `skills/ds-deps-upgrade/tests/test_runs.py` and the
//! `ReviewIntegrationTests` / `PlanningIntegrationTests` classes in
//! `skills/ds-deps-upgrade/tests/test_task_protocol.py`. Every test drives the
//! real binary in an isolated state root and repository, so the seams under
//! test are the documented commands, exit codes, JSON payloads and files.

mod depup_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use depup_support::{TempDir, git, git_init, write, write_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const GOOD: &str = concat!(
    "Looked at every hunk.\nDEPUP_REVIEW_RESULT_BEGIN\n",
    "{\"verdict\": \"pass\", \"summary\": \"clean\", \"findings\": [",
    "{\"severity\": \"Nit\", \"file\": \"a.js\", \"line\": 1, \"summary\": \"naming\", ",
    "\"scenario\": \"none\"}]}\nDEPUP_REVIEW_RESULT_END\n"
);

const FAIL_REVIEW: &str = concat!(
    "Found a bug.\nDEPUP_REVIEW_RESULT_BEGIN\n",
    "{\"verdict\": \"fail\", \"summary\": \"broken import\", \"findings\": [",
    "{\"severity\": \"Important\", \"file\": \"src/a.js\", \"line\": 4, \"summary\": \"missing export\", ",
    "\"scenario\": \"runtime TypeError\"}]}\nDEPUP_REVIEW_RESULT_END\n"
);

const PLAN_TEXT: &str = concat!(
    "Plan follows.\nDEPUP_PLAN_RESULT_BEGIN\n",
    "{\"summary\": \"Upgrade a 1 -> 2 in one batch.\", \"decisions\": [{\"decision\": \"single batch\", ",
    "\"rationale\": \"no coupled family\"}], \"steps\": [{\"id\": \"batch-1\", ",
    "\"summary\": \"npm install a@2\", \"checks\": [\"npm test\"]}], \"risks\": [], \"holds\": [], ",
    "\"open_questions\": []}\nDEPUP_PLAN_RESULT_END\n"
);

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
        serde_json::from_str(&stdout).unwrap_or_else(|error| {
            panic!("parse depup {args:?}: {error}\nstdout: {stdout}\nstderr: {stderr}")
        })
    } else {
        Value::String(stdout)
    };
    (code, value)
}

fn cli_ok(state: &Path, args: &[&str]) -> Value {
    let (code, value) = cli(state, args);
    assert_eq!(code, 0, "depup {args:?} failed: {value}");
    value
}

fn git_stdout(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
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
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn sha256_file(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    format!("{:x}", Sha256::digest(bytes))
}

struct ReceiptSpec<'a> {
    run_id: &'a str,
    candidate: &'a str,
    kind: &'a str,
    subject: &'a str,
    artifact: &'a str,
    reviewer: &'a str,
}

fn write_receipt(run_dir: &Path, filename: &str, spec: ReceiptSpec<'_>) -> String {
    let digest = sha256_file(&run_dir.join(spec.artifact));
    write_json(
        &run_dir.join("logs").join(filename),
        &json!({
            "run_id": spec.run_id,
            "candidate_head": spec.candidate,
            "kind": spec.kind,
            "subject": spec.subject,
            "result": "pass",
            "reviewer": spec.reviewer,
            "artifact": spec.artifact,
            "artifact_sha256": digest,
        }),
    );
    format!("logs/{filename}")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing string {key} in {value}"))
}

fn corrections_text(value: &Value) -> String {
    value
        .get("corrections")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .unwrap_or_default()
}

fn make_repo(dir: &Path, dirty: bool) -> PathBuf {
    write_json(
        &dir.join("package.json"),
        &json!({"name": "repo", "dependencies": {"a": "^1.0.0"}}),
    );
    write(&dir.join("package-lock.json"), "{}");
    git_init(dir);
    if dirty {
        write_json(
            &dir.join("package.json"),
            &json!({"name": "repo", "dependencies": {"a": "^1.0.0"}, "userEdit": true}),
        );
        write(&dir.join("notes-untracked.txt"), "user work");
    }
    dir.to_path_buf()
}

fn upgrade_run(temp: &TempDir, state: &Path, name: &str) -> (Value, PathBuf) {
    let root = make_repo(&temp.join(name), false);
    let root_text = root.to_string_lossy().into_owned();
    let start = cli_ok(
        state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    let run_ref = text(&start, "run_ref").to_string();
    let worktree = cli_ok(state, &["run", "worktree", &run_ref]);
    let work = PathBuf::from(text(&worktree, "worktree"));
    write_json(
        &work.join("package.json"),
        &json!({"name": "repo", "dependencies": {"a": "^2.0.0"}}),
    );
    write_json(
        &work.join("package-lock.json"),
        &json!({"lockfileVersion": 3, "packages": {"a": "2.0.0"}}),
    );
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "deps: a 1 -> 2"]);
    (start, work)
}

fn plan_run(temp: &TempDir, state: &Path) -> (Value, PathBuf) {
    let root = temp.join("repo");
    write_json(
        &root.join("package.json"),
        &json!({"name": "repo", "dependencies": {"a": "^1.0.0"}}),
    );
    git_init(&root);
    let root_text = root.to_string_lossy().into_owned();
    let start = cli_ok(
        state,
        &["run", "start", "--repo", &root_text, "--mode", "plan"],
    );
    (start, root)
}

fn write_handoff(temp: &TempDir) -> PathBuf {
    let path = temp.join("handoff.md");
    write(
        &path,
        "scope: all-stable\noutdated: a 1.0.0 -> 2.0.0 (major)\ntoken=SECRET-TOKEN-VALUE\n",
    );
    path
}

fn write_output(temp: &TempDir, name: &str, body: &str) -> PathBuf {
    let path = temp.join(name);
    write(&path, body);
    path
}

fn run_id_of(start: &Value) -> String {
    let journal_path = PathBuf::from(text(start, "journal"));
    let journal: Value = serde_json::from_str(&read(&journal_path)).expect("journal json");
    text(&journal, "run_id").to_string()
}

fn report(
    state: &Path,
    temp: &TempDir,
    name: &str,
    run_ref: &str,
    payload: &Value,
) -> (i32, Value) {
    let path = temp.join(name);
    write_json(&path, payload);
    let path_text = path.to_string_lossy().into_owned();
    cli(state, &["report", run_ref, "--input", &path_text])
}

fn prepare_review(
    state: &Path,
    run_ref: &str,
    kind: &str,
    subject: Option<&str>,
    required: bool,
    rerun: bool,
) -> Value {
    let mut args = vec!["review", "prepare", run_ref, "--kind", kind];
    if let Some(subject) = subject {
        args.push("--subject");
        args.push(subject);
    }
    if required {
        args.push("--required");
    }
    if rerun {
        args.push("--rerun");
    }
    cli_ok(state, &args)
}

fn record_review(
    state: &Path,
    run_ref: &str,
    prep: &Value,
    output: &Path,
    reviewer: &str,
) -> Value {
    let review_id = text(prep, "id");
    let output_text = output.to_string_lossy().into_owned();
    cli_ok(
        state,
        &[
            "review",
            "record",
            run_ref,
            "--review-id",
            review_id,
            "--output",
            &output_text,
            "--reviewer",
            reviewer,
        ],
    )
}

fn entry_dir(entry: &Value) -> PathBuf {
    PathBuf::from(text(entry, "entry"))
        .parent()
        .expect("entry has a parent")
        .to_path_buf()
}

fn mark_steps_done(state: &Path, run_ref: &str) {
    for id in ["baseline", "verify", "review"] {
        cli_ok(
            state,
            &["run", "step", run_ref, "--id", id, "--status", "done"],
        );
    }
}

fn verification_payload(evidence: &str) -> Value {
    json!({
        "status": "PASS",
        "verification": [{
            "check": "tests",
            "command": "npm test",
            "result": "pass",
            "log": "logs/tests.log",
            "evidence": evidence,
        }],
    })
}

fn high_risk_payload(verification: &str, independent: &str, security: &str) -> Value {
    json!({
        "status": "PASS",
        "verification": [{
            "check": "tests",
            "command": "npm test",
            "result": "pass",
            "log": "logs/tests.log",
            "evidence": verification,
        }],
        "upgrades": [{"name": "db", "impact_tier": "high", "status": "done"}],
        "risks": [{
            "name": "db",
            "summary": "db",
            "severity": "high",
            "disposition": "proceed",
            "analysis": "Impact mapped; migration is additive.",
            "recovery": "Revert code on owned branch; forward-fix persisted state.",
            "sources": [{
                "name": "official guide",
                "url": "https://example.test/guide",
                "version": "2",
                "retrieved": "2026-11-03",
            }],
            "alternatives": ["stay on current", "use supported intermediate"],
            "controls": ["backup", "staged verification"],
            "reviews": [
                {"type": "independent", "status": "pass", "evidence": independent},
                {"type": "security", "status": "pass", "evidence": security},
            ],
        }],
    })
}

#[test]
fn run_reference_traversal_refused() {
    let temp = TempDir::new("runs-traversal");
    let state = temp.join("state");

    let (code, _) = cli(&state, &["run", "status", "../../etc"]);
    assert_eq!(code, 1, "path traversal must be refused");
    let (code, _) = cli(&state, &["rollback", "/etc"]);
    assert_eq!(code, 1, "an absolute outside path must be refused");

    let outside = temp.join("fake-run");
    write_json(&outside.join("journal.json"), &json!({"run_id": "x"}));
    let outside_text = outside.to_string_lossy().into_owned();
    let (code, value) = cli(&state, &["rollback", &outside_text]);
    assert_eq!(code, 1);
    assert!(
        text(&value, "error").contains("outside the state root"),
        "{value}"
    );

    let root = make_repo(&temp.join("repo"), false);
    let root_text = root.to_string_lossy().into_owned();
    let start = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    let run_ref = text(&start, "run_ref").to_string();
    let (code, value) = cli(&state, &["run", "worker", &run_ref, "--domain", "../x"]);
    assert_eq!(code, 1, "a traversal domain must be refused: {value}");
    assert!(text(&value, "error").contains("domain"), "{value}");
}

#[test]
fn upgrade_lock_blocks_concurrent_mutation() {
    let temp = TempDir::new("runs-lock");
    let state = temp.join("state");
    let root = make_repo(&temp.join("repo"), false);
    let root_text = root.to_string_lossy().into_owned();

    let first = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    let (code, second) = cli(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    assert_eq!(code, 1, "a second mutating run must be refused: {second}");
    let error = text(&second, "error");
    assert!(error.contains("mutation lock"), "{error}");
    let first_ref = text(&first, "run_ref").to_string();
    let holder = first_ref.split('/').nth(1).expect("run id in run_ref");
    assert!(error.contains(holder), "{error}");
    assert!(error.contains("journal status: active"), "{error}");

    let plan = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "plan"],
    );
    assert_eq!(text(&plan, "mode"), "plan");

    let finish = cli_ok(&state, &["run", "finish", &first_ref]);
    assert_eq!(finish["lock_released"], json!(true));

    let again = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    assert_eq!(text(&again, "mode"), "upgrade");
}

#[test]
fn dangerous_step_cannot_be_laundered() {
    let temp = TempDir::new("runs-dangerous");
    let state = temp.join("state");
    let root = make_repo(&temp.join("repo"), true);
    let root_text = root.to_string_lossy().into_owned();
    let start = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    let run_ref = text(&start, "run_ref").to_string();
    let worktree = cli_ok(&state, &["run", "worktree", &run_ref]);
    let work = PathBuf::from(text(&worktree, "worktree"));

    cli_ok(
        &state,
        &[
            "run",
            "step",
            &run_ref,
            "--id",
            "codemod",
            "--status",
            "done",
            "--dangerous",
        ],
    );
    for status in ["failed", "blocked", "skipped", "pending", "running"] {
        let (code, value) = cli(
            &state,
            &[
                "run", "step", &run_ref, "--id", "codemod", "--status", status,
            ],
        );
        assert_eq!(code, 1, "{status} must be refused: {value}");
    }

    let note = "Verified preconditions, backup, and idempotent rerun path.";
    let (code, value) = cli(
        &state,
        &[
            "run", "step", &run_ref, "--id", "codemod", "--status", "running", "--force",
        ],
    );
    assert_eq!(code, 1);
    assert!(text(&value, "error").contains("requires --note"), "{value}");
    let (code, value) = cli(
        &state,
        &[
            "run", "step", &run_ref, "--id", "codemod", "--status", "running", "--force", "--note",
            note,
        ],
    );
    assert_eq!(code, 1);
    assert!(
        text(&value, "error").contains("requires structured --evidence"),
        "{value}"
    );

    let outside = temp.join("repeat-review.md");
    write(&outside, "Verified preconditions and recovery.");
    let outside_text = outside.to_string_lossy().into_owned();
    let (code, value) = cli(
        &state,
        &[
            "run",
            "step",
            &run_ref,
            "--id",
            "codemod",
            "--status",
            "running",
            "--force",
            "--note",
            note,
            "--evidence",
            &outside_text,
        ],
    );
    assert_eq!(
        code, 1,
        "evidence outside this run must not unlock a repeat: {value}"
    );

    let run_dir = PathBuf::from(text(&start, "run_dir"));
    let candidate = git_stdout(&work, &["rev-parse", "HEAD"]);
    write_json(
        &run_dir.join("logs/repeat-review.json"),
        &json!({
            "step_id": "codemod",
            "decision": "safe-to-repeat",
            "candidate_head": candidate,
            "preconditions": ["worktree is clean", "backup verified"],
            "reason": "The exact transformation is idempotent for this candidate.",
            "recovery": "Restore from the verified backup if the rerun fails.",
        }),
    );
    let done = cli_ok(
        &state,
        &[
            "run",
            "step",
            &run_ref,
            "--id",
            "codemod",
            "--status",
            "running",
            "--force",
            "--note",
            note,
            "--evidence",
            "logs/repeat-review.json",
        ],
    );
    assert_eq!(text(&done["step"], "status"), "running");
}

#[test]
fn report_downgrades_unsupported_pass() {
    let temp = TempDir::new("runs-report-downgrade");
    let state = temp.join("state");
    let root = make_repo(&temp.join("repo"), false);
    let root_text = root.to_string_lossy().into_owned();
    let start = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    let run_ref = text(&start, "run_ref").to_string();
    cli_ok(&state, &["run", "worktree", &run_ref]);
    let run_dir = PathBuf::from(text(&start, "run_dir"));

    let (code, rep) = report(
        &state,
        &temp,
        "no-verification.json",
        &run_ref,
        &json!({"status": "PASS"}),
    );
    assert_eq!(code, 0);
    assert_eq!(text(&rep, "status"), "PARTIAL");

    let (_, rep) = report(
        &state,
        &temp,
        "baseline-fail.json",
        &run_ref,
        &json!({
            "status": "PASS",
            "verification": [
                {"check": "tests", "result": "pass"},
                {"check": "build", "result": "baseline-fail"},
            ],
        }),
    );
    assert_eq!(text(&rep, "status"), "PARTIAL");

    write(&run_dir.join("logs/tests.log"), "tests passed\n");
    let passing = json!({
        "status": "PASS",
        "verification": [{
            "check": "tests",
            "command": "test command",
            "result": "pass",
            "log": "logs/tests.log",
        }],
    });
    cli_ok(
        &state,
        &[
            "run", "step", &run_ref, "--id", "batch-1", "--status", "failed",
        ],
    );
    let (_, rep) = report(&state, &temp, "open-step.json", &run_ref, &passing);
    assert_eq!(text(&rep, "status"), "PARTIAL", "a failed step blocks PASS");
    cli_ok(
        &state,
        &[
            "run", "step", &run_ref, "--id", "batch-1", "--status", "done",
        ],
    );
    let (_, rep) = report(&state, &temp, "unreceipted.json", &run_ref, &passing);
    assert_eq!(
        text(&rep, "status"),
        "PARTIAL",
        "an unreceipted verification log blocks PASS"
    );
    let summary = read(Path::new(text(&rep, "summary")));
    assert!(
        summary.contains("# Dependency upgrade: PARTIAL"),
        "{summary}"
    );

    let (_, rep) = report(
        &state,
        &temp,
        "unknown-status.json",
        &run_ref,
        &json!({"status": "GREAT"}),
    );
    assert_eq!(text(&rep, "status"), "PARTIAL");

    let (code, _) = report(&state, &temp, "non-object.json", &run_ref, &json!([1, 2]));
    assert_eq!(code, 1, "a non-object report input is refused");
}

#[test]
fn report_enforces_documented_pass_rules() {
    let temp = TempDir::new("runs-report-pass");
    let state = temp.join("state");
    let (start, work) = upgrade_run(&temp, &state, "repo");
    let run_ref = text(&start, "run_ref").to_string();
    let run_dir = PathBuf::from(text(&start, "run_dir"));

    let (_, rep) = report(
        &state,
        &temp,
        "no-evidence.json",
        &run_ref,
        &json!({"status": "PASS", "verification": [{"check": "tests", "result": "pass"}]}),
    );
    assert_eq!(text(&rep, "status"), "PARTIAL");

    let extras = [
        json!({"risks": [{"name": "db", "summary": "db", "severity": "high", "disposition": "proceed"}]}),
        json!({"risks": [{"name": "db", "summary": "db", "severity": "high", "disposition": "blocked"}]}),
        json!({"upgrades": [{"name": "db", "impact_tier": "high", "status": "done"}]}),
        json!({
            "upgrades": [{"name": "db", "impact_tier": "high", "status": "done"}],
            "risks": [{"name": "db", "summary": "lower-tier record", "severity": "medium",
                       "disposition": "proceed"}],
        }),
        json!({"skipped_checks": [{"check": "e2e", "required": true}]}),
        json!({"upgrades": [{"name": "x", "status": "blocked"}]}),
    ];
    for (index, extra) in extras.iter().enumerate() {
        let mut payload =
            json!({"status": "PASS", "verification": [{"check": "tests", "result": "pass"}]});
        if let Some(map) = extra.as_object() {
            for (key, value) in map {
                payload[key.as_str()] = value.clone();
            }
        }
        let name = format!("extra-{index}.json");
        let (_, rep) = report(&state, &temp, &name, &run_ref, &payload);
        assert_eq!(text(&rep, "status"), "PARTIAL", "{extra}");
    }

    write(&run_dir.join("logs/tests.log"), "test command: pass\n");
    write(
        &run_dir.join("logs/review-independent.txt"),
        "Independent review passed.\n",
    );
    write(
        &run_dir.join("logs/review-security.txt"),
        "Security review passed.\n",
    );
    let run_id = run_id_of(&start);
    let candidate = git_stdout(&work, &["rev-parse", "HEAD"]);
    let independent = write_receipt(
        &run_dir,
        "review-independent.json",
        ReceiptSpec {
            run_id: &run_id,
            candidate: &candidate,
            kind: "independent-review",
            subject: "db",
            artifact: "logs/review-independent.txt",
            reviewer: "fresh-reviewer",
        },
    );
    let security = write_receipt(
        &run_dir,
        "review-security.json",
        ReceiptSpec {
            run_id: &run_id,
            candidate: &candidate,
            kind: "security-review",
            subject: "db",
            artifact: "logs/review-security.txt",
            reviewer: "security-reviewer",
        },
    );
    let test_receipt = write_receipt(
        &run_dir,
        "test-evidence.json",
        ReceiptSpec {
            run_id: &run_id,
            candidate: &candidate,
            kind: "verification",
            subject: "npm test",
            artifact: "logs/tests.log",
            reviewer: "test-runner",
        },
    );

    let mut valid = high_risk_payload(&test_receipt, &independent, &security);
    valid["skipped_checks"] = json!([{"check": "browser", "reason": "n/a for CLI"}]);
    valid["rollback"] = json!({"bogus": 1});
    valid["mode"] = json!("plan");
    valid["branch"] = json!("evil");

    let (_, rep) = report(&state, &temp, "valid-before-steps.json", &run_ref, &valid);
    assert_eq!(
        text(&rep, "status"),
        "PARTIAL",
        "PASS needs the baseline/verify/review steps recorded"
    );
    assert!(corrections_text(&rep).contains("baseline"), "{rep}");

    mark_steps_done(&state, &run_ref);
    let (_, pass_rep) = report(&state, &temp, "valid.json", &run_ref, &valid);
    assert_eq!(text(&pass_rep, "status"), "PASS", "{pass_rep}");

    let mut critical = valid.clone();
    critical["risks"].as_array_mut().expect("risks").push(
        json!({"name": "auth", "summary": "session format", "severity": "critical",
                     "disposition": "blocked"}),
    );
    let (_, crit_rep) = report(&state, &temp, "critical.json", &run_ref, &critical);
    assert_eq!(
        text(&crit_rep, "status"),
        "PARTIAL",
        "a blocked critical risk cannot pass"
    );

    let mut reused = valid.clone();
    reused["risks"][0]["reviews"][1]["evidence"] = json!(independent);
    let (_, reused_rep) = report(&state, &temp, "reused.json", &run_ref, &reused);
    assert_eq!(
        text(&reused_rep, "status"),
        "PARTIAL",
        "one receipt cannot satisfy both review roles"
    );

    let mut mismatched = valid.clone();
    mismatched["verification"][0]["log"] = json!("logs/review-independent.txt");
    let (_, mismatch_rep) = report(&state, &temp, "mismatched-log.json", &run_ref, &mismatched);
    assert_eq!(
        text(&mismatch_rep, "status"),
        "PARTIAL",
        "the receipt must hash the report-named log"
    );

    let stale = valid.clone();
    let stale_path = run_dir.join(&test_receipt);
    let mut stale_receipt: Value =
        serde_json::from_str(&read(&stale_path)).expect("stale receipt json");
    stale_receipt["candidate_head"] = json!("0".repeat(candidate.len()));
    write_json(&stale_path, &stale_receipt);
    let (_, stale_rep) = report(&state, &temp, "stale.json", &run_ref, &stale);
    assert_eq!(
        text(&stale_rep, "status"),
        "PARTIAL",
        "stale candidate evidence cannot satisfy PASS"
    );

    let report_data: Value =
        serde_json::from_str(&read(Path::new(text(&pass_rep, "report")))).expect("report json");
    assert_eq!(text(&report_data, "mode"), "upgrade");
    assert!(text(&report_data, "branch").starts_with("depup/"));
    assert_eq!(text(&report_data, "candidate_commit"), candidate.as_str());
    assert_eq!(text(&report_data["rollback"], "run_ref"), run_ref.as_str());
}

#[test]
fn unavailable_and_pending_required_review_prevent_pass() {
    let temp = TempDir::new("runs-review-required");
    let state = temp.join("state");
    let (start, work) = upgrade_run(&temp, &state, "repo");
    let run_ref = text(&start, "run_ref").to_string();
    let run_dir = PathBuf::from(text(&start, "run_dir"));

    let prep = prepare_review(&state, &run_ref, "security", Some("db"), true, false);
    let run_id = run_id_of(&start);
    let candidate = git_stdout(&work, &["rev-parse", "HEAD"]);
    write(&run_dir.join("logs/tests.log"), "pass\n");
    let receipt = write_receipt(
        &run_dir,
        "tests.json",
        ReceiptSpec {
            run_id: &run_id,
            candidate: &candidate,
            kind: "verification",
            subject: "npm test",
            artifact: "logs/tests.log",
            reviewer: "runner",
        },
    );
    mark_steps_done(&state, &run_ref);
    let payload = verification_payload(&receipt);

    let (_, rep) = report(&state, &temp, "pending.json", &run_ref, &payload);
    assert_eq!(text(&rep, "status"), "PARTIAL");
    assert!(corrections_text(&rep).contains("required review"), "{rep}");

    let unavail = cli_ok(
        &state,
        &[
            "review",
            "unavailable",
            &run_ref,
            "--review-id",
            text(&prep, "id"),
            "--reason",
            "harness has no fresh-context mechanism",
        ],
    );
    assert_eq!(text(&unavail, "status"), "unavailable");

    let mut with_review = payload.clone();
    with_review["reviews"] = json!([unavail.clone()]);
    let (_, rep) = report(&state, &temp, "unavailable.json", &run_ref, &with_review);
    assert_eq!(text(&rep, "status"), "PARTIAL");
    let summary = read(Path::new(text(&rep, "summary")));
    assert!(summary.contains("## Reviews"), "{summary}");
    assert!(
        summary.contains("harness has no fresh-context mechanism"),
        "{summary}"
    );

    let mut forged = unavail.clone();
    forged["status"] = json!("completed");
    forged["verdict"] = json!("pass");
    forged["evidence"] = json!("logs/tests.json");
    let mut with_forged = payload.clone();
    with_forged["reviews"] = json!([forged]);
    let (_, rep) = report(&state, &temp, "forged.json", &run_ref, &with_forged);
    assert_eq!(
        text(&rep, "status"),
        "PARTIAL",
        "a forged completed entry cannot unlock PASS"
    );
}

fn assert_duplicate_reviews_fail(case_name: &str, reviewers: [&str; 2], bodies: [String; 2]) {
    let temp = TempDir::new(&format!("runs-duplicate-{case_name}"));
    let state = temp.join("state");
    let (start, work) = upgrade_run(&temp, &state, &format!("repo-{case_name}"));
    let run_ref = text(&start, "run_ref").to_string();
    let run_dir = PathBuf::from(text(&start, "run_dir"));

    let specs = [
        ("independent", reviewers[0], bodies[0].as_str()),
        ("security", reviewers[1], bodies[1].as_str()),
    ];
    let mut recorded = Vec::new();
    for (kind, who, body) in specs {
        let prep = prepare_review(&state, &run_ref, kind, Some("db"), true, false);
        let output = write_output(&temp, &format!("{kind}.md"), body);
        recorded.push(record_review(&state, &run_ref, &prep, &output, who));
    }

    let run_id = run_id_of(&start);
    let candidate = git_stdout(&work, &["rev-parse", "HEAD"]);
    write(&run_dir.join("logs/tests.log"), "pass\n");
    let receipt = write_receipt(
        &run_dir,
        "tests.json",
        ReceiptSpec {
            run_id: &run_id,
            candidate: &candidate,
            kind: "verification",
            subject: "npm test",
            artifact: "logs/tests.log",
            reviewer: "runner",
        },
    );
    mark_steps_done(&state, &run_ref);

    let mut payload = high_risk_payload(
        &receipt,
        text(&recorded[0], "evidence"),
        text(&recorded[1], "evidence"),
    );
    payload["reviews"] = json!([recorded[0].clone(), recorded[1].clone()]);
    let name = format!("in-{case_name}.json");
    let (_, rep) = report(&state, &temp, &name, &run_ref, &payload);
    assert_eq!(
        text(&rep, "status"),
        "PARTIAL",
        "duplicate {case_name} must not pass"
    );
}

#[test]
fn duplicate_reviewer_or_body_cannot_satisfy_high_risk_dossier() {
    assert_duplicate_reviews_fail(
        "same-reviewer",
        ["same-agent", "same-agent"],
        [format!("Ind.\n{GOOD}"), format!("Sec.\n{GOOD}")],
    );
    assert_duplicate_reviews_fail(
        "same-body",
        ["ind-agent", "sec-agent"],
        [GOOD.to_string(), GOOD.to_string()],
    );
}

#[test]
fn rerun_cannot_erase_failed_review_or_leave_stale_receipt() {
    let temp = TempDir::new("runs-review-rerun");
    let state = temp.join("state");
    let (start, work) = upgrade_run(&temp, &state, "repo");
    let run_ref = text(&start, "run_ref").to_string();
    let run_dir = PathBuf::from(text(&start, "run_dir"));

    let prep = prepare_review(&state, &run_ref, "critical", None, false, false);
    let failed_output = write_output(&temp, "failed.md", FAIL_REVIEW);
    let failed = record_review(&state, &run_ref, &prep, &failed_output, "rev-1");
    assert_eq!(text(&failed, "verdict"), "fail");

    let rerun = prepare_review(&state, &run_ref, "critical", None, false, true);
    assert_eq!(
        rerun["prior_failed"],
        json!(true),
        "a rerun must remember the failed review"
    );
    assert!(
        !entry_dir(&rerun).join("receipt.json").exists(),
        "the stale receipt must be removed"
    );

    let run_id = run_id_of(&start);
    let candidate = git_stdout(&work, &["rev-parse", "HEAD"]);
    write(&run_dir.join("logs/tests.log"), "pass\n");
    let receipt = write_receipt(
        &run_dir,
        "tests.json",
        ReceiptSpec {
            run_id: &run_id,
            candidate: &candidate,
            kind: "verification",
            subject: "npm test",
            artifact: "logs/tests.log",
            reviewer: "runner",
        },
    );
    mark_steps_done(&state, &run_ref);
    let (_, rep) = report(
        &state,
        &temp,
        "rerun.json",
        &run_ref,
        &verification_payload(&receipt),
    );
    assert_eq!(
        text(&rep, "status"),
        "PARTIAL",
        "rerunning a failed review to pending must not clear the failure"
    );
}

#[test]
fn prompt_file_refused_as_output_and_required_persists_across_commits() {
    let temp = TempDir::new("runs-review-required-commits");
    let state = temp.join("state");
    let (start, work) = upgrade_run(&temp, &state, "repo");
    let run_ref = text(&start, "run_ref").to_string();
    let run_dir = PathBuf::from(text(&start, "run_dir"));

    let prep = prepare_review(&state, &run_ref, "critical", None, true, false);
    let prompt_path = text(&prep, "prompt_path").to_string();
    let (code, refused) = cli(
        &state,
        &[
            "review",
            "record",
            &run_ref,
            "--review-id",
            text(&prep, "id"),
            "--output",
            &prompt_path,
            "--reviewer",
            "rev-1",
        ],
    );
    assert_eq!(code, 1, "prompt.md is never the answer: {refused}");
    assert!(text(&refused, "error").contains("prompt.md"), "{refused}");

    write(&work.join("extra.txt"), "c2\n");
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "second commit"]);
    let c2 = git_stdout(&work, &["rev-parse", "HEAD"]);

    let run_id = run_id_of(&start);
    write(&run_dir.join("logs/tests.log"), "pass\n");
    let receipt = write_receipt(
        &run_dir,
        "tests.json",
        ReceiptSpec {
            run_id: &run_id,
            candidate: &c2,
            kind: "verification",
            subject: "npm test",
            artifact: "logs/tests.log",
            reviewer: "runner",
        },
    );
    mark_steps_done(&state, &run_ref);
    let (_, rep) = report(
        &state,
        &temp,
        "c2.json",
        &run_ref,
        &verification_payload(&receipt),
    );
    assert_eq!(
        text(&rep, "status"),
        "PARTIAL",
        "the required review on C1 must not vanish on C2"
    );
    assert!(corrections_text(&rep).contains("required review"), "{rep}");
}

#[test]
fn worktree_change_between_prepare_and_record_discards_result() {
    let temp = TempDir::new("runs-review-tree-change");
    let state = temp.join("state");
    let (start, work) = upgrade_run(&temp, &state, "repo");
    let run_ref = text(&start, "run_ref").to_string();

    let prep = prepare_review(&state, &run_ref, "critical", None, true, false);
    write(&work.join("extra.txt"), "mutated\n");
    let output = write_output(&temp, "good.md", GOOD);
    let output_text = output.to_string_lossy().into_owned();
    let (code, entry) = cli(
        &state,
        &[
            "review",
            "record",
            &run_ref,
            "--review-id",
            text(&prep, "id"),
            "--output",
            &output_text,
            "--reviewer",
            "fresh-subagent-1",
        ],
    );
    assert_eq!(code, 0, "{entry}");
    assert_eq!(text(&entry, "status"), "unavailable");
    assert_eq!(entry["tree_changed"], json!(true));
    assert!(
        text(&entry, "reason").contains("changed since the review was prepared"),
        "{entry}"
    );
}

#[test]
fn planning_prepare_record_redacts_handoff_and_reuses() {
    let temp = TempDir::new("runs-planning");
    let state = temp.join("state");
    let (start, root) = plan_run(&temp, &state);
    let run_ref = text(&start, "run_ref").to_string();
    let handoff = write_handoff(&temp);
    let handoff_text = handoff.to_string_lossy().into_owned();

    let prep = cli_ok(
        &state,
        &["planning", "prepare", &run_ref, "--context", &handoff_text],
    );
    assert_eq!(text(&prep, "status"), "pending");
    let root_text = fs::canonicalize(&root)
        .expect("repo realpath")
        .to_string_lossy()
        .into_owned();
    assert_eq!(text(&prep, "target"), root_text);

    let plan_dir = entry_dir(&prep);
    let prompt = read(&plan_dir.join("prompt.md"));
    let context_path = plan_dir.join("context.md");
    assert!(
        prompt.contains(context_path.to_string_lossy().as_ref()),
        "the prompt must reference the context file"
    );
    assert!(prompt.contains("Do not edit or create files"), "{prompt}");
    let context = read(&context_path);
    assert!(context.contains("a 1.0.0 -> 2.0.0"));
    assert!(
        !context.contains("SECRET-TOKEN-VALUE"),
        "the handoff must be redacted"
    );

    let output = write_output(&temp, "plan-output.md", PLAN_TEXT);
    let output_text = output.to_string_lossy().into_owned();
    let entry = cli_ok(
        &state,
        &[
            "planning",
            "record",
            &run_ref,
            "--plan-id",
            text(&prep, "id"),
            "--output",
            &output_text,
            "--planner",
            "fresh-planner-1",
        ],
    );
    assert_eq!(text(&entry, "status"), "completed");
    assert_eq!(text(&entry["plan"]["steps"][0], "id"), "batch-1");
    assert!(plan_dir.join("receipt.json").is_file());
    assert!(
        git_stdout(&root, &["status", "--porcelain"]).is_empty(),
        "recording a plan leaves the repository clean"
    );

    let again = cli_ok(
        &state,
        &["planning", "prepare", &run_ref, "--context", &handoff_text],
    );
    assert_eq!(again["reused"], json!(true));
}

#[test]
fn checkout_change_during_planning_is_discarded_and_reported() {
    let temp = TempDir::new("runs-planning-change");
    let state = temp.join("state");
    let (start, root) = plan_run(&temp, &state);
    let run_ref = text(&start, "run_ref").to_string();
    let handoff = write_handoff(&temp);
    let handoff_text = handoff.to_string_lossy().into_owned();

    let prep = cli_ok(
        &state,
        &["planning", "prepare", &run_ref, "--context", &handoff_text],
    );
    write(&root.join("stray.txt"), "x");
    let output = write_output(&temp, "plan-output.md", PLAN_TEXT);
    let output_text = output.to_string_lossy().into_owned();
    let entry = cli_ok(
        &state,
        &[
            "planning",
            "record",
            &run_ref,
            "--plan-id",
            text(&prep, "id"),
            "--output",
            &output_text,
            "--planner",
            "fresh-planner-1",
        ],
    );
    assert_eq!(text(&entry, "status"), "unavailable");
    assert_eq!(entry["tree_changed"], json!(true));
    assert!(
        entry.get("plan").is_none(),
        "a discarded plan never carries its result"
    );

    let rep = cli_ok(&state, &["report", &run_ref]);
    assert!(
        corrections_text(&rep).contains("user checkout changed"),
        "{rep}"
    );
    let report_data: Value =
        serde_json::from_str(&read(Path::new(text(&rep, "report")))).expect("report json");
    assert_eq!(
        report_data["rollback"]["user_checkout_untouched"],
        json!(false)
    );
}

#[test]
fn rollback_preserves_owned_commits_and_foreign_work() {
    let temp = TempDir::new("runs-rollback");
    let state = temp.join("state");
    let root = make_repo(&temp.join("repo"), true);
    let root_text = root.to_string_lossy().into_owned();
    let start = cli_ok(
        &state,
        &["run", "start", "--repo", &root_text, "--mode", "upgrade"],
    );
    let run_ref = text(&start, "run_ref").to_string();
    let worktree = cli_ok(&state, &["run", "worktree", &run_ref]);
    let work = PathBuf::from(text(&worktree, "worktree"));
    let branch = text(&worktree, "branch").to_string();

    write(&work.join("index.js"), "x");
    let dry = cli_ok(&state, &["rollback", &run_ref]);
    assert_eq!(dry["dry_run"], json!(true));
    assert_eq!(dry["would_do"], json!([]));
    let preserved = dry["preserved"].as_array().expect("preserved");
    assert!(
        preserved.iter().any(|entry| {
            entry
                .get("reason")
                .and_then(Value::as_str)
                .is_some_and(|reason| reason.contains("uncommitted"))
        }),
        "{preserved:?}"
    );
    assert!(
        preserved
            .iter()
            .any(|entry| entry.get("branch").and_then(Value::as_str) == Some(branch.as_str())),
        "{preserved:?}"
    );

    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "owned work"]);
    let applied = cli_ok(&state, &["rollback", &run_ref, "--apply"]);
    assert!(!work.exists(), "a clean worktree is removed");
    let kept: Vec<&Value> = applied["preserved"]
        .as_array()
        .expect("preserved")
        .iter()
        .filter(|entry| entry.get("branch").is_some())
        .collect();
    assert!(!kept.is_empty(), "{applied}");
    assert!(
        kept[0].get("discard_command_for_user").is_none(),
        "owned commits are preserved without a discard instruction"
    );
    assert!(
        git_stdout(&root, &["branch", "--list"]).contains(branch.as_str()),
        "the owned branch keeps its commits"
    );
    assert!(
        root.join("notes-untracked.txt").is_file(),
        "the user checkout keeps its untracked work"
    );
    assert_eq!(applied["lock_released"], json!(true));
}
