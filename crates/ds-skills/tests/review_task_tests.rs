//! Behavioural tests for `ds-skills review-task` (the `review_task.py` port).
//!
//! Every test drives the compiled CLI in its own temporary state root, so the
//! seams under test are the documented exit codes, JSON payloads and files.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;
use sha2::{Digest, Sha256};

const BIN: &str = env!("CARGO_BIN_EXE_ds-skills");

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const GOOD: &str = concat!(
    "Looked at every hunk.\nDEPUP_REVIEW_RESULT_BEGIN\n",
    "{\"verdict\": \"pass\", \"summary\": \"clean\", \"findings\": [",
    "{\"severity\": \"Nit\", \"file\": \"a.js\", \"line\": 1, \"summary\": \"naming\", ",
    "\"scenario\": \"none\"}]}\nDEPUP_REVIEW_RESULT_END\n"
);

const FAIL: &str = concat!(
    "Found a bug.\nDEPUP_REVIEW_RESULT_BEGIN\n",
    "{\"verdict\": \"fail\", \"summary\": \"broken\", \"findings\": [",
    "{\"severity\": \"Important\", \"file\": \"a.js\", \"line\": 2, \"summary\": \"missing\", ",
    "\"scenario\": \"runtime error\"}]}\nDEPUP_REVIEW_RESULT_END\n"
);

const PLAN_TEXT: &str = concat!(
    "Plan follows.\nDEPUP_PLAN_RESULT_BEGIN\n",
    "{\"summary\": \"do it\", \"decisions\": [{\"decision\": \"one batch\", ",
    "\"rationale\": \"coupled\"}], \"steps\": [{\"id\": \"step-1\", \"summary\": \"apply\", ",
    "\"checks\": [\"test\"]}], \"risks\": [], \"holds\": [], \"open_questions\": []}\n",
    "DEPUP_PLAN_RESULT_END\n"
);

struct Harness {
    dir: PathBuf,
    repo: PathBuf,
    state: PathBuf,
    skills: Option<PathBuf>,
    base: String,
}

impl Harness {
    fn new() -> Self {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ds-skills-review-task-{}-{counter}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).expect("create repo dir");
        fs::write(repo.join("app.js"), "export const a = 1;\n").expect("write app.js");
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "fixture", "--allow-empty"]);
        let base = py_strip(&git(&repo, &["rev-parse", "HEAD"]));
        Self {
            state: dir.join("state"),
            dir,
            repo,
            skills: None,
            base,
        }
    }

    fn set_skills(&mut self, skills: PathBuf) {
        self.skills = Some(skills);
    }

    fn repo_root(&self) -> String {
        self.repo.to_string_lossy().into_owned()
    }

    fn base(&self) -> String {
        self.base.clone()
    }

    fn commit(&self, name: &str, text: &str) {
        fs::write(self.repo.join(name), text).expect("write tracked file");
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", "change"]);
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, text).expect("write file");
        path
    }

    fn cli(&self, argv: &[&str]) -> Output {
        let mut command = Command::new(BIN);
        command
            .arg("review-task")
            .args(argv)
            .current_dir(&self.dir)
            .env("AGENT_TASK_STATE_DIR", &self.state);
        match &self.skills {
            Some(skills) => {
                command.env("AGENT_TASK_SKILLS_DIR", skills);
            }
            None => {
                command.env_remove("AGENT_TASK_SKILLS_DIR");
            }
        }
        command.output().expect("run ds-skills")
    }

    fn json(&self, argv: &[&str]) -> (i32, Value) {
        let output = self.cli(argv);
        let code = output.status.code().unwrap_or(-1);
        let text = String::from_utf8_lossy(&output.stdout);
        let value = serde_json::from_str(&text).unwrap_or_else(|error| {
            panic!(
                "invalid JSON for {argv:?}: {error}: {text}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (code, value)
    }

    fn start(&self, skill: &str) -> PathBuf {
        let repo = self.repo_root();
        let (code, payload) = self.json(&["start", "--skill", skill, "--repo", &repo]);
        assert_eq!(code, 0, "start failed: {payload}");
        PathBuf::from(text(&payload, "run_dir"))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn py_strip(text: &str) -> String {
    text.trim().to_string()
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing string {key} in {value}"))
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn problem_text(value: &Value) -> String {
    value
        .get("problems")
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

fn prepare_review(harness: &Harness, run: &Path, extra: &[&str]) -> (i32, Value) {
    let run_text = run.to_string_lossy().into_owned();
    let base = harness.base();
    let mut argv = vec!["review", &run_text, "--base", &base];
    argv.extend_from_slice(extra);
    harness.json(&argv)
}

fn record(harness: &Harness, run: &Path, task: &Value, output: &Path) -> (i32, Value) {
    let run_text = run.to_string_lossy().into_owned();
    let output_text = output.to_string_lossy().into_owned();
    let task_id = text(task, "id").to_string();
    harness.json(&[
        "record",
        &run_text,
        "--task-id",
        &task_id,
        "--output",
        &output_text,
        "--by",
        "fresh-context-1",
    ])
}

fn entry_dir(task: &Value) -> PathBuf {
    PathBuf::from(text(task, "entry"))
        .parent()
        .expect("entry has a parent")
        .to_path_buf()
}

#[test]
fn start_plan_record_status_lifecycle() {
    let harness = Harness::new();
    let run = harness.start("ds-consolidate");
    assert!(run.join("run.json").is_file(), "run.json is written");

    let handoff = harness.write(
        "handoff.md",
        "requirements: keep main design\ntoken=SECRET-TOKEN-VALUE\n",
    );
    let (code, plan) = harness.json(&[
        "plan",
        &run.to_string_lossy(),
        "--context",
        &handoff.to_string_lossy(),
    ]);
    assert_eq!(code, 0, "plan failed: {plan}");
    assert_eq!(text(&plan, "status"), "pending");
    assert!(flag(&plan, "advisory"));
    let directory = entry_dir(&plan);
    let context = fs::read_to_string(directory.join("context.md")).expect("context.md");
    assert!(context.contains("keep main design"));
    assert!(
        !context.contains("SECRET-TOKEN-VALUE"),
        "handoff is redacted"
    );
    let prompt = fs::read_to_string(directory.join("prompt.md")).expect("prompt.md");
    assert!(prompt.contains("authorizes nothing"));
    assert!(prompt.contains("ds-consolidate skill"));

    let output = harness.write("plan-output.md", PLAN_TEXT);
    let (code, completed) = record(&harness, &run, &plan, &output);
    assert_eq!(code, 0, "record failed: {completed}");
    assert_eq!(text(&completed, "status"), "completed");

    let (_, again) = harness.json(&[
        "plan",
        &run.to_string_lossy(),
        "--context",
        &handoff.to_string_lossy(),
    ]);
    assert!(flag(&again, "reused"), "same candidate reuses the plan");

    let (code, status) = harness.json(&["status", &run.to_string_lossy()]);
    assert_eq!(code, 0);
    assert_eq!(
        status.get("plans").and_then(Value::as_array).map(Vec::len),
        Some(1)
    );
    assert!(status.get("fingerprint").and_then(Value::as_str).is_some());

    let (_, architecture) = harness.json(&[
        "plan",
        &run.to_string_lossy(),
        "--context",
        &handoff.to_string_lossy(),
        "--kind",
        "architecture",
        "--subject",
        "shared primitive",
    ]);
    let architecture_id = text(&architecture, "id").to_string();
    let (code, unavailable) = harness.json(&[
        "unavailable",
        &run.to_string_lossy(),
        "--task-id",
        &architecture_id,
        "--reason",
        "no subagents",
    ]);
    assert_eq!(code, 0);
    assert_eq!(text(&unavailable, "status"), "unavailable");
    assert_eq!(text(&unavailable, "reason"), "no subagents");

    let (code, refused) = harness.json(&[
        "record",
        &run.to_string_lossy(),
        "--task-id",
        &architecture_id,
        "--output",
        &output.to_string_lossy(),
        "--by",
        "p1",
    ]);
    assert_eq!(code, 1);
    assert!(flag(&refused, "refused"));
    assert!(text(&refused, "error").contains("not pending"));
}

#[test]
fn review_gate_lifecycle_and_tamper_detection() {
    let harness = Harness::new();
    let run = harness.start("ds-ui-overhaul");
    harness.commit("app.js", "export const a = 2;\n");

    let (code, pending) = prepare_review(&harness, &run, &["--kind", "code", "--required"]);
    assert_eq!(code, 0, "review failed: {pending}");
    assert!(flag(&pending, "required"));

    let (code, gate) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(code, 1, "pending review never passes the gate");
    assert!(flag(&gate, "blocked"));
    assert!(problem_text(&gate).contains("not run") || problem_text(&gate).contains("latest:"));

    let output = harness.write("good.md", GOOD);
    let (code, passed) = record(&harness, &run, &pending, &output);
    assert_eq!(code, 0, "record failed: {passed}");
    assert_eq!(text(&passed, "verdict"), "pass");

    let (code, gate) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(
        code, 0,
        "passing required review lets the gate through: {gate}"
    );
    assert!(flag(&gate, "ok"));

    let review_file = entry_dir(&passed).join("review.md");
    let mut tampered = fs::read_to_string(&review_file).expect("review.md");
    tampered.push_str("edited by the author\n");
    fs::write(&review_file, tampered).expect("tamper");

    let (code, gate) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(code, 1, "tampered artifact blocks the gate");
    assert!(!problem_text(&gate).is_empty());

    // A failed required review stays required for later candidates.
    let (_, failed_task) = prepare_review(&harness, &run, &["--kind", "code", "--rerun"]);
    let failed_output = harness.write("fail.md", FAIL);
    let (_, failed) = record(&harness, &run, &failed_task, &failed_output);
    assert_eq!(text(&failed, "verdict"), "fail");
    let (code, _) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(code, 1);
}

#[test]
fn profile_validation_fails_closed() {
    let mut harness = Harness::new();
    let skills = harness.dir.join("skills");
    fs::create_dir_all(skills.join("demo")).expect("create skills root");
    let profile = skills.join("demo/task-profile.json");
    let repo = harness.repo_root();
    harness.set_skills(skills.clone());

    for (key, value) in [
        ("effort", "high"),
        ("model", "claude-opus-5-5"),
        ("harness", "claude-code"),
    ] {
        fs::write(
            &profile,
            format!(
                "{{\"skill\": \"demo\", \"plan_kinds\": {{\"plan\": \"x\"}}, \"review_kinds\": \
                 {{\"code\": {{\"focus\": \"x\", \"{key}\": \"{value}\"}}}}}}"
            ),
        )
        .expect("write profile");
        let (code, refused) = harness.json(&["start", "--skill", "demo", "--repo", &repo]);
        assert_eq!(code, 1, "{key} must be refused");
        assert!(text(&refused, "error").contains("must not declare"));
    }

    fs::write(&profile, "{not json").expect("write malformed profile");
    let (code, refused) = harness.json(&["start", "--skill", "demo", "--repo", &repo]);
    assert_eq!(code, 1);
    assert!(text(&refused, "error").contains("no task profile"));

    let (code, refused) = harness.json(&["start", "--skill", "../escape", "--repo", &repo]);
    assert_eq!(code, 1);
    assert!(text(&refused, "error").contains("invalid skill name"));
}

#[test]
fn path_traversal_and_task_id_validation() {
    let harness = Harness::new();
    let outside = harness.dir.join("outside");
    fs::create_dir_all(&outside).expect("create outside dir");
    fs::write(
        outside.join("run.json"),
        "{\"skill\": \"ds-consolidate\", \"repo_root\": \"/tmp\", \"run_id\": \"x\", \"base\": \"x\"}",
    )
    .expect("write run.json");
    let (code, refused) = harness.json(&["status", &outside.to_string_lossy()]);
    assert_eq!(code, 1, "runs outside the state root are unknown");
    assert!(text(&refused, "error").contains("unknown run"));

    let run = harness.start("ds-consolidate");
    let handoff = harness.write("handoff.md", "requirements\n");
    let (code, plan) = harness.json(&[
        "plan",
        &run.to_string_lossy(),
        "--context",
        &handoff.to_string_lossy(),
    ]);
    assert_eq!(code, 0, "plan failed: {plan}");
    let output = harness.write("answer.md", PLAN_TEXT);
    for task_id in ["../escape", "..", "a/b"] {
        let (code, refused) = harness.json(&[
            "record",
            &run.to_string_lossy(),
            "--task-id",
            task_id,
            "--output",
            &output.to_string_lossy(),
            "--by",
            "p1",
        ]);
        assert_eq!(code, 1);
        assert!(
            text(&refused, "error").contains("invalid task id"),
            "{task_id}"
        );
    }

    // A receipt pointing outside the run directory never satisfies the gate.
    let (_, review) = prepare_review(&harness, &run, &["--kind", "code", "--required"]);
    let good = harness.write("good.md", GOOD);
    let (_, passed) = record(&harness, &run, &review, &good);
    let directory = entry_dir(&passed);
    let outside_receipt = harness.dir.join("outside-receipt.json");
    fs::write(
        &outside_receipt,
        format!(
            "{{\"run\": \"{}\", \"task\": \"{}\", \"kind\": \"code\", \"subject\": \"candidate\", \
             \"fingerprint\": \"{}\", \"by\": \"x\", \"artifact\": \"/etc/hosts\", \
             \"artifact_sha256\": \"deadbeef\"}}",
            run.file_name().unwrap().to_string_lossy(),
            text(&passed, "id"),
            text(&passed, "fingerprint")
        ),
    )
    .expect("write receipt");
    let entry_file = directory.join("entry.json");
    let mut entry: Value =
        serde_json::from_str(&fs::read_to_string(&entry_file).expect("entry")).expect("json");
    entry["evidence"] = Value::String(outside_receipt.to_string_lossy().into_owned());
    fs::write(
        &entry_file,
        serde_json::to_string_pretty(&entry).expect("render"),
    )
    .expect("write");
    let (code, gate) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(code, 1, "path-confined receipts only: {gate}");
}

#[test]
fn missing_findings_and_invalid_output_mark_unavailable() {
    let harness = Harness::new();
    let run = harness.start("ds-ui-overhaul");
    let (_, review) = prepare_review(&harness, &run, &["--kind", "code"]);
    let no_findings = harness.write(
        "no-findings.md",
        concat!(
            "DEPUP_REVIEW_RESULT_BEGIN\n",
            "{\"verdict\": \"pass\", \"summary\": \"clean\"}\n",
            "DEPUP_REVIEW_RESULT_END\n"
        ),
    );
    let (code, entry) = record(&harness, &run, &review, &no_findings);
    assert_eq!(code, 0, "record reports an unavailable task, not a crash");
    assert_eq!(text(&entry, "status"), "unavailable");
    assert!(text(&entry, "reason").contains("findings"));

    let (_, second) = prepare_review(&harness, &run, &["--kind", "code", "--rerun"]);
    let malformed = harness.write("malformed.md", "no block here\n");
    let (code, entry) = record(&harness, &run, &second, &malformed);
    assert_eq!(code, 0);
    assert_eq!(text(&entry, "status"), "unavailable");
    assert!(text(&entry, "reason").contains("fresh-context output invalid"));
}

#[test]
fn tree_and_untracked_changes_invalidate_record() {
    let harness = Harness::new();
    let run = harness.start("ds-ui-overhaul");
    let (_, review) = prepare_review(&harness, &run, &["--kind", "code"]);
    fs::write(harness.repo.join("app.js"), "export const a = 99;\n").expect("edit tracked");
    let output = harness.write("good.md", GOOD);
    let (_, entry) = record(&harness, &run, &review, &output);
    assert_eq!(text(&entry, "status"), "unavailable");
    assert!(flag(&entry, "tree_changed"));

    let second_run = harness.start("ds-ui-overhaul");
    let (_, review) = prepare_review(&harness, &second_run, &["--kind", "code"]);
    fs::write(harness.repo.join("new.js"), "x\n").expect("write untracked");
    let output = harness.write("good2.md", GOOD);
    let (_, entry) = record(&harness, &second_run, &review, &output);
    assert_eq!(text(&entry, "status"), "unavailable");
    assert!(text(&entry, "reason").contains("tree changed"));
}

#[test]
fn concurrent_required_markers_and_legacy_required_deduplicate() {
    let harness = Harness::new();
    let run = harness.start("ds-ui-overhaul");
    let base = harness.base();
    let run_text = run.to_string_lossy().into_owned();
    let state = harness.state.clone();
    let mut handles = Vec::new();
    for (kind, extra) in [
        ("code", Vec::new()),
        ("ui-ux", vec!["--no-rendered-evidence", "no browser"]),
        (
            "accessibility",
            vec!["--no-rendered-evidence", "no browser"],
        ),
    ] {
        let run_text = run_text.clone();
        let base = base.clone();
        let state = state.clone();
        let kind = kind.to_string();
        handles.push(std::thread::spawn(move || {
            let mut argv = vec![
                "review-task",
                "review",
                run_text.as_str(),
                "--kind",
                kind.as_str(),
                "--base",
                base.as_str(),
                "--required",
            ];
            argv.extend(extra);
            let output = Command::new(BIN)
                .args(&argv)
                .env("AGENT_TASK_STATE_DIR", &state)
                .env_remove("AGENT_TASK_SKILLS_DIR")
                .output()
                .expect("run concurrent review");
            assert!(output.status.success(), "{kind}: {output:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        }));
    }
    for handle in handles {
        handle.join().expect("thread");
    }
    let (code, gate) = harness.json(&["gate", &run_text]);
    assert_eq!(code, 1);
    let joined = problem_text(&gate);
    for kind in [
        "code:candidate",
        "ui-ux:candidate",
        "accessibility:candidate",
    ] {
        assert!(joined.contains(kind), "missing {kind} in {joined}");
    }

    let legacy_run = harness.start("ds-ui-overhaul");
    fs::write(
        legacy_run.join("required.json"),
        "[[\"code\", \"candidate\"], [\"code\", \"candidate\"]]\n",
    )
    .expect("write legacy required");
    let (code, gate) = harness.json(&["gate", &legacy_run.to_string_lossy()]);
    assert_eq!(code, 1);
    assert_eq!(
        problem_text(&gate).matches("code:candidate").count(),
        1,
        "legacy and marker requirements deduplicate"
    );
}

#[test]
fn rendered_media_allowlist_and_secret_exclusion() {
    let harness = Harness::new();
    let run = harness.start("ds-ui-overhaul");
    let evidence = harness.dir.join("evidence");
    fs::create_dir_all(&evidence).expect("create evidence");
    let shot = evidence.join("mobile.png");
    fs::write(&shot, "PNGDATA").expect("write screenshot");
    fs::set_permissions(&shot, fs::Permissions::from_mode(0o444)).expect("read-only screenshot");
    let huge = evidence.join("huge.png");
    fs::write(&huge, vec![b'x'; 15 * 1024 * 1024 + 1]).expect("write oversized");
    let secret = evidence.join(".dev.vars");
    fs::write(&secret, "API_TOKEN=SECRET-TOKEN-VALUE\n").expect("write secret");
    let manifest = harness.write(
        "rendered.md",
        &format!(
            "mobile 390x844: {}\noversized: {}\nbuilt with env from {}\n",
            shot.display(),
            huge.display(),
            secret.display()
        ),
    );

    let (code, refused) = prepare_review(&harness, &run, &["--kind", "ui-ux"]);
    assert_eq!(code, 1);
    assert!(text(&refused, "error").contains("--rendered-evidence"));

    let (code, review) = prepare_review(
        &harness,
        &run,
        &[
            "--kind",
            "ui-ux",
            "--rendered-evidence",
            &manifest.to_string_lossy(),
            "--required",
        ],
    );
    assert_eq!(code, 0, "review failed: {review}");
    let directory = entry_dir(&review);
    let mut copied: Vec<String> = fs::read_dir(directory.join("rendered-files"))
        .expect("rendered-files")
        .filter_map(Result::ok)
        .map(|item| item.file_name().to_string_lossy().into_owned())
        .collect();
    copied.sort();
    assert_eq!(copied, vec!["01-mobile.png".to_string()]);
    let prompt = fs::read_to_string(directory.join("prompt.md")).expect("prompt");
    assert!(prompt.contains("Rendered/browser evidence manifest"));
    assert!(prompt.contains("never claim that check happened"));
    assert!(!prompt.contains("SECRET-TOKEN-VALUE"));

    let good = harness.write("good.md", GOOD);
    let (code, entry) = record(&harness, &run, &review, &good);
    assert_eq!(code, 0);
    assert_eq!(text(&entry, "rendered_evidence"), "manifest");

    let (code, rerun) = prepare_review(
        &harness,
        &run,
        &[
            "--kind",
            "ui-ux",
            "--rendered-evidence",
            &manifest.to_string_lossy(),
            "--rerun",
        ],
    );
    assert_eq!(code, 0, "read-only rendered files survive a rerun: {rerun}");

    let (_, no_render) = prepare_review(
        &harness,
        &run,
        &[
            "--kind",
            "accessibility",
            "--no-rendered-evidence",
            "no browser in this sandbox",
        ],
    );
    let rendered =
        fs::read_to_string(entry_dir(&no_render).join("rendered.txt")).expect("rendered.txt");
    assert!(rendered.contains("Visual verification did not happen"));
}

#[test]
fn git_inventory_is_deterministic_and_drift_blocks_the_gate() {
    let harness = Harness::new();
    let repo = &harness.repo;
    git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature.js"), "UNIQUE-PATCH-LINE\n").expect("write feature");
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", "feature work"]);
    git(repo, &["checkout", "-q", "main"]);
    fs::write(repo.join("app.js"), "STASHED-LINE\n").expect("write stash");
    git(repo, &["stash", "push", "-q", "-m", "wip"]);
    let clone = harness.dir.join("clone");
    git(
        &harness.dir,
        &[
            "clone",
            "-q",
            &harness.repo_root(),
            &clone.to_string_lossy(),
        ],
    );
    fs::write(clone.join("clone-only.js"), "UNIQUE-CLONE-LINE\n").expect("write clone file");
    git(&clone, &["add", "-A"]);
    git(&clone, &["commit", "-qm", "clone-only"]);
    let worktree = harness.dir.join("wt");
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &worktree.to_string_lossy(),
        ],
    );
    fs::write(worktree.join("app.js"), "WORKTREE-EDIT\n").expect("write worktree");

    let run = harness.start("ds-consolidate");
    let ledger = harness.write("ledger.md", "feature: proven in main\n");
    let first = prepare_review(
        &harness,
        &run,
        &[
            "--kind",
            "reconciliation",
            "--context",
            &ledger.to_string_lossy(),
            "--location",
            &clone.to_string_lossy(),
            "--required",
        ],
    );
    assert_eq!(first.0, 0, "review failed: {}", first.1);
    let directory = entry_dir(&first.1);
    let inventory = fs::read_to_string(directory.join("git-inventory.md")).expect("inventory");
    for marker in [
        "refs/heads/feature ahead=1 unique=1",
        "UNIQUE-PATCH-LINE",
        "STASHED-LINE",
        "UNIQUE-CLONE-LINE",
        "WORKTREE-EDIT",
        &format!("## location {}", clone.display()),
    ] {
        assert!(inventory.contains(marker), "missing {marker}");
    }
    let read_dirs = first.1["read_dirs"].as_array().expect("read_dirs");
    let clone_real = fs::canonicalize(&clone).expect("canonical clone");
    let worktree_real = fs::canonicalize(&worktree).expect("canonical worktree");
    assert!(read_dirs.contains(&Value::String(clone_real.to_string_lossy().into_owned())));
    assert!(read_dirs.contains(&Value::String(worktree_real.to_string_lossy().into_owned())));

    let second = prepare_review(
        &harness,
        &run,
        &[
            "--kind",
            "reconciliation",
            "--context",
            &ledger.to_string_lossy(),
            "--location",
            &clone.to_string_lossy(),
            "--rerun",
        ],
    );
    assert_eq!(second.0, 0);
    let again =
        fs::read_to_string(entry_dir(&second.1).join("git-inventory.md")).expect("inventory again");
    assert_eq!(
        inventory, again,
        "concurrent inspection stays byte-identical"
    );

    let good = harness.write("good.md", GOOD);
    let (code, entry) = record(&harness, &run, &first.1, &good);
    assert_eq!(code, 0, "record failed: {entry}");
    let (code, gate) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(code, 0, "inventory-bound review passes: {gate}");

    git(repo, &["branch", "late-branch", "feature"]);
    let (code, gate) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(code, 1);
    assert!(
        problem_text(&gate).contains("changed since the review"),
        "drift must block: {gate}"
    );
}

#[test]
fn git_inventory_header_matches_the_python_reference_and_binds_the_gate() {
    let harness = Harness::new();
    let repo = &harness.repo;
    git(repo, &["checkout", "-q", "-b", "feature"]);
    fs::write(repo.join("feature.js"), "UNIQUE-PATCH-LINE\n").expect("write feature");
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", "feature work"]);
    git(repo, &["checkout", "-q", "main"]);

    let run = harness.start("ds-consolidate");
    let meta: Value =
        serde_json::from_str(&fs::read_to_string(run.join("run.json")).expect("run.json"))
            .expect("run.json is JSON");
    let repo_root = text(&meta, "repo_root");
    let ledger = harness.write("ledger.md", "feature: proven in main\n");
    let (code, review) = prepare_review(
        &harness,
        &run,
        &[
            "--kind",
            "reconciliation",
            "--context",
            &ledger.to_string_lossy(),
            "--required",
        ],
    );
    assert_eq!(code, 0, "review failed: {review}");
    let directory = entry_dir(&review);
    let inventory = fs::read_to_string(directory.join("git-inventory.md")).expect("inventory");
    let expected = format!(
        "# Git inventory of {repo_root} against main (collected by review_task.py, read-only)\n"
    );
    assert_eq!(
        inventory.lines().next().map(|line| format!("{line}\n")),
        Some(expected),
        "the header must stay byte-identical to review_task.py so task ids and inventory hashes agree"
    );
    let entry: Value = serde_json::from_str(
        &fs::read_to_string(directory.join("entry.json")).expect("entry.json"),
    )
    .expect("entry.json is JSON");
    let inventory_sha = entry["inventory"]["sha256"]
        .as_str()
        .expect("review entry records the inventory sha256");
    assert_eq!(
        inventory_sha,
        sha256_hex(inventory.as_bytes()),
        "the recorded hash must be the hash of the reviewed inventory"
    );

    let output = harness.write("good.md", GOOD);
    let (code, recorded) = record(&harness, &run, &review, &output);
    assert_eq!(code, 0, "record failed: {recorded}");
    assert_eq!(text(&recorded, "status"), "completed");
    let (code, gate) = harness.json(&["gate", &run.to_string_lossy()]);
    assert_eq!(code, 0, "inventory-bound review passes the gate: {gate}");
    assert!(flag(&gate, "ok"));
}

#[test]
fn blank_rendered_evidence_options_refuse() {
    let harness = Harness::new();
    let run = harness.start("ds-ui-overhaul");
    for flag_name in ["--rendered-evidence", "--no-rendered-evidence"] {
        for value in ["", "   "] {
            let (code, refused) =
                prepare_review(&harness, &run, &["--kind", "ui-ux", flag_name, value]);
            assert_eq!(code, 1, "{flag_name} {value:?} must be refused: {refused}");
            assert!(flag(&refused, "refused"));
            assert!(
                text(&refused, "error").contains("--rendered-evidence"),
                "{flag_name} {value:?}: {refused}"
            );
        }
    }
}

#[test]
fn cli_exit_codes_and_removed_flags() {
    let harness = Harness::new();
    let help = harness.cli(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help_text = String::from_utf8_lossy(&help.stdout);
    for name in [
        "start",
        "plan",
        "review",
        "record",
        "unavailable",
        "gate",
        "status",
    ] {
        assert!(help_text.contains(name), "help lists {name}");
    }

    assert_eq!(
        harness.cli(&[]).status.code(),
        Some(2),
        "bare command exits 2"
    );
    for argv in [
        vec!["probe"],
        vec!["review", "run", "--kind", "code", "--high"],
        vec!["review", "run", "--kind", "code", "--session-harness", "x"],
    ] {
        let output = harness.cli(&argv);
        assert_eq!(output.status.code(), Some(2), "{argv:?} must exit 2");
    }
}
