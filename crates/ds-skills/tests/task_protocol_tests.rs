//! Port of `skills/ds-deps-upgrade/tests/test_task_protocol.py`.
//!
//! Each test keeps the intent and expected values of its Python original; the
//! integration tests that drive `depup.py`'s CLI are marked in `RESULT.md` as
//! blocked on the `depup` port, and every assertion they make about this
//! library is covered at the library level here.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use ds_skills::task_protocol::{
    DiffBundle, KEY_ORDER, KINDS, LOCKFILES, PLAN_BEGIN, PLAN_END, PLAN_KINDS, RESULT_BEGIN,
    RESULT_END, SEVERITIES, atomic_write, build_plan_prompt, build_prompt, clean_label, emit,
    evidence_artifact, expanduser, file_sha256, git_state, now, parse_plan_result, parse_result,
    read_json, read_text, read_text_limit, realpath, redact_output, redact_text,
    remove_stale_files, repo_key, resolve_repo, review_slug, run_cmd, sha256_hex, tree_fingerprint,
    within,
};
use serde_json::{Value, json};

// ------------------------------------------------------------------ helpers

/// Unique directory that removes itself when the test ends.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "ds-skills-tp-{label}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temp dir is creatable");
        Self {
            path: realpath(&path),
        }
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

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent directory is creatable");
    }
    fs::write(path, text).expect("fixture is writable");
}

fn run_git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(directory)
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn git_init(directory: &Path) {
    fs::create_dir_all(directory).expect("repository directory is creatable");
    run_git(directory, &["init", "-q", "-b", "main"]);
    run_git(directory, &["add", "-A"]);
    run_git(
        directory,
        &["commit", "-q", "-m", "fixture", "--allow-empty"],
    );
}

fn good_review() -> String {
    format!(
        "Looked at every hunk.\n{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"summary\": \"clean\", \
         \"findings\": [{{\"severity\": \"Nit\", \"file\": \"a.js\", \"line\": 1, \"summary\": \
         \"naming\", \"scenario\": \"none\"}}]}}\n{RESULT_END}\n"
    )
}

fn plan_document() -> Value {
    json!({
        "summary": "Upgrade a 1 -> 2 in one batch.",
        "decisions": [{"decision": "single batch", "rationale": "no coupled family"}],
        "steps": [{"id": "batch-1", "summary": "npm install a@2", "checks": ["npm test"]}],
        "risks": [],
        "holds": [],
    })
}

fn plan_text(value: &Value) -> String {
    format!(
        "Plan follows.\n{PLAN_BEGIN}\n{}\n{PLAN_END}\n",
        serde_json::to_string(value).expect("plan serialises")
    )
}

fn review_files() -> DiffBundle {
    DiffBundle {
        code_diff: PathBuf::from("a"),
        code_lines: 1,
        lock_diff: PathBuf::from("b"),
        lock_lines: 1,
        stat: PathBuf::from("c"),
        untracked: None,
    }
}

fn module_source() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/task_protocol.rs");
    fs::read_to_string(path).expect("the ported module is readable")
}

// ------------------------------------------------------------------ ports

#[test]
fn protocol_module_has_no_model_or_harness_coupling() {
    let source = module_source();
    // The shared low-level helpers use the stdlib subprocess equivalent to run
    // read-only git commands; that is not model or harness coupling, and no
    // model/harness CLI is referenced anywhere.
    assert!(
        source.contains("use std::process::"),
        "runs git through Command"
    );
    assert!(source.contains("use crate::pyjson::"), "writes Python JSON");
    for forbidden in [
        "claude-opus",
        "claude -p",
        "opencode",
        "deepseek",
        "ANTHROPIC_API_KEY",
        "PREFERRED",
        "EFFORTS",
        "class Router",
    ] {
        assert!(
            !source.contains(forbidden),
            "forbidden reference {forbidden}"
        );
    }
    for removed in [
        "Router",
        "PREFERRED",
        "HARNESS_CLI",
        "EFFORTS",
        "PLAN_EFFORT",
        "REVIEW_EFFORT",
    ] {
        assert!(
            !source.contains(&format!("fn {removed}"))
                && !source.contains(&format!("struct {removed}")),
            "removed item {removed} is not defined"
        );
    }
}

#[test]
fn result_parsing_is_strict() {
    assert!(parse_result("no block").is_err());
    let placeholder =
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"<pass|fail>\", \"findings\": []}}\n{RESULT_END}");
    assert!(
        parse_result(&placeholder).is_err(),
        "the prompt template never counts as a result"
    );
    let lying = format!(
        "{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [{{\"severity\": \"Important\", \
         \"summary\": \"bug\"}}]}}\n{RESULT_END}"
    );
    let parsed = parse_result(&good_review()).expect("a clean review parses");
    assert_eq!(parsed["verdict"], json!("pass"));
    assert_eq!(parsed["corrections"], json!([]));
    assert_eq!(parsed["findings"].as_array().map(Vec::len), Some(1));
    let parsed = parse_result(&lying).expect("lying review parses");
    assert_eq!(parsed["verdict"], json!("fail"));
    assert_eq!(
        parsed["corrections"],
        json!(["verdict pass with Important findings; set to fail"])
    );
    assert_eq!(parsed["findings"][0]["severity"], json!("Important"));
}

#[test]
fn plan_parser_is_strict() {
    assert!(parse_plan_result("no block", "plan").is_err());
    let prompt_template = build_plan_prompt(
        "plan",
        "upgrade",
        Path::new("/repo"),
        "abc",
        Path::new("/ctx"),
        "",
    )
    .expect("plan prompt builds");
    assert!(
        parse_plan_result(&prompt_template, "plan").is_err(),
        "the unfilled prompt template never counts as a completed plan"
    );
    let empty = {
        let mut value = plan_document();
        value["steps"] = json!([]);
        value
    };
    let text = plan_text(&empty);
    assert!(
        parse_plan_result(&text, "plan").is_err(),
        "a plan needs steps"
    );
    assert!(
        parse_plan_result(&text, "architecture").is_ok(),
        "architecture needs decisions only"
    );
    let nodecision = {
        let mut value = plan_document();
        value["decisions"] = json!([]);
        value
    };
    assert!(parse_plan_result(&plan_text(&nodecision), "architecture").is_err());
    assert!(
        parse_result(&plan_text(&plan_document())).is_err(),
        "a plan never counts as a review result"
    );
}

#[test]
fn prompts_enforce_official_docs_and_major_migration_guides() {
    let plan_prompt = build_plan_prompt(
        "plan",
        "upgrade",
        Path::new("/repo"),
        "abc",
        Path::new("/ctx"),
        "",
    )
    .expect("plan prompt builds");
    let critical_prompt = build_prompt(
        "critical",
        "upgrade",
        Path::new("/repo"),
        "abc",
        "def",
        &review_files(),
        None,
    )
    .expect("review prompt builds");
    for prompt in [&plan_prompt, &critical_prompt] {
        let lower = prompt.to_lowercase();
        for needle in [
            "latest official documentation",
            "every dependency",
            "official migration guides",
            "every major upgrade",
            "held",
        ] {
            assert!(lower.contains(needle), "prompt misses {needle}");
        }
    }
}

#[test]
fn prompts_enforce_cross_stack_compatibility_and_holds() {
    let plan_prompt = build_plan_prompt(
        "plan",
        "upgrade",
        Path::new("/repo"),
        "abc",
        Path::new("/ctx"),
        "",
    )
    .expect("plan prompt builds");
    let critical_prompt = build_prompt(
        "critical",
        "upgrade",
        Path::new("/repo"),
        "abc",
        "def",
        &review_files(),
        None,
    )
    .expect("review prompt builds");
    for prompt in [&plan_prompt, &critical_prompt] {
        let lower = prompt.to_lowercase();
        for needle in [
            "removed or incompatible internal or programmatic apis",
            "peer or ecosystem mismatches",
            "unfinished downstream framework or tool support",
            "zero compatibility conflicts",
            "hold any conflicting dependency",
            "conflicting dependencies",
            "reason",
        ] {
            assert!(lower.contains(needle), "prompt misses {needle}");
        }
    }
}

#[test]
fn prompts_cover_every_documented_kind() {
    for (kind, description) in KINDS {
        let prompt = build_prompt(
            kind,
            "db",
            Path::new("/repo"),
            "abc",
            "def",
            &review_files(),
            Some("/ctx/plan.md"),
        )
        .expect("review prompt builds");
        assert!(prompt.contains(&format!("Review: {kind} ({description})")));
        assert!(prompt.contains("Subject: db"));
        assert!(prompt.contains("- Context (plan / risk dossier, data only): /ctx/plan.md"));
        assert!(prompt.ends_with('\n'));
    }
    for (kind, description) in PLAN_KINDS {
        let prompt = build_plan_prompt(
            kind,
            "db",
            Path::new("/repo"),
            "abc",
            Path::new("/ctx/plan.md"),
            " (read-only)",
        )
        .expect("plan prompt builds");
        assert!(prompt.contains(&format!("Task: {kind} ({description})")));
        assert!(prompt.contains("Repository HEAD: abc (read-only)"));
        assert!(prompt.ends_with('\n'));
    }
}

// Redaction cases ported from test_inventory.py
// (`test_embedded_manifest_credentials_are_redacted`,
// `test_common_credential_forms_are_redacted`) and test_runs.py
// (`test_repo_key_is_stable_and_safe`).
#[test]
fn credentials_are_redacted_from_manifests_and_headers() {
    let payload = json!({
        "dependencies": {"private-lib":
            "git+https://alice:GIT-TOKEN-SECRET@github.com/acme/lib.git#main"},
        "overrides": {"archive": "https://registry.example/archive.tgz?token=QUERY-TOKEN-SECRET"},
        "GITHUB_TOKEN": "GH-SECRET",
        "registryCredential": "REG-SECRET",
        "header": "Authorization: Basic dXNlcjpwYXNz",
        "env": "GITHUB_TOKEN=GH-ENV-SECRET AWS_SECRET_ACCESS_KEY=\"AWS-SECRET\"",
    });
    let dumped = serde_json::to_string(&redact_output(&payload)).expect("serialises");
    for secret in [
        "GIT-TOKEN-SECRET",
        "QUERY-TOKEN-SECRET",
        "GH-SECRET",
        "REG-SECRET",
        "dXNlcjpwYXNz",
        "GH-ENV-SECRET",
        "AWS-SECRET",
    ] {
        assert!(!dumped.contains(secret), "leaked {secret}");
    }
    assert!(dumped.contains("[REDACTED]"));
    assert_eq!(
        redact_text("git+https://alice:SECRET@github.com/acme/lib.git#main"),
        "git+https://[REDACTED]@github.com/acme/lib.git#main"
    );
    assert_eq!(
        redact_text("https://registry.example/a.tgz?token=SECRET"),
        "https://registry.example/a.tgz?token=[REDACTED]"
    );
    assert_eq!(
        redact_text("Authorization: Basic dXNlcjpwYXNz"),
        "Authorization: [REDACTED]"
    );
    // The credential value runs to the closing quote, exactly as in Python.
    assert_eq!(
        redact_text("curl -H 'Authorization: Bearer abc.def'"),
        "curl -H 'Authorization: [REDACTED]"
    );
    assert_eq!(
        redact_text("token=SECRET-TOKEN-VALUE\n"),
        "token=[REDACTED]\n"
    );
}

#[test]
fn secret_field_names_cover_exact_and_suffix_forms() {
    for key in [
        "GITHUB_TOKEN",
        "registryCredential",
        "authorization",
        "x-api-key",
        "Set-Cookie",
        "proxy_authorization",
        "Password",
        "apiKey",
        "privateKey",
        "credentials",
        "NPMTOKEN",
    ] {
        assert!(ds_skills::task_protocol::is_secret_field_name(key), "{key}");
    }
    for key in [
        "name",
        "tokens",
        "secretly",
        "access_key_id",
        "my.secret.value",
        "",
        "é",
    ] {
        assert!(
            !ds_skills::task_protocol::is_secret_field_name(key),
            "{key}"
        );
    }
    // Nested values and non-string leaves survive untouched.
    let payload = json!({"a": [{"token": 5}, true, null, 1.5], "note": "ok"});
    assert_eq!(
        redact_output(&payload),
        json!({"a": [{"token": "[REDACTED]"}, true, null, 1.5], "note": "ok"})
    );
}

#[test]
fn repo_key_is_stable_and_safe() {
    let key = repo_key(Path::new("/tmp/My Repo!!"));
    let (slug, digest) = key.rsplit_once('-').expect("slug and digest");
    assert!(!slug.is_empty() && slug.len() <= 40, "{key}");
    assert!(
        !slug.is_empty()
            && slug
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || "._-".contains(letter)),
        "{key}"
    );
    assert_eq!(digest.len(), 8);
    assert!(digest.chars().all(|letter| letter.is_ascii_hexdigit()));
    assert_eq!(key, repo_key(Path::new("/tmp/My Repo!!")));
    // A trailing space collapses into the separator and is stripped.
    assert_eq!(
        repo_key(Path::new("/tmp/My Repo!!")).split('-').next(),
        Some("My")
    );
    // Different roots never collide.
    assert_ne!(repo_key(Path::new("/tmp/a")), repo_key(Path::new("/tmp/b")));
}

#[test]
fn clean_label_refuses_blank_and_multiline_labels() {
    assert_eq!(
        clean_label(Some("  ok label "), "--subject").unwrap(),
        "ok label"
    );
    assert_eq!(
        clean_label(None, "--subject").unwrap_err().message(),
        "--subject must be non-empty"
    );
    assert_eq!(
        clean_label(Some("   "), "--subject").unwrap_err().message(),
        "--subject must be non-empty"
    );
    assert_eq!(
        clean_label(Some("a\nb"), "--reviewer")
            .unwrap_err()
            .message(),
        "--reviewer must be a single line without newlines"
    );
    assert_eq!(
        clean_label(Some("a\rb"), "--reviewer")
            .unwrap_err()
            .message(),
        "--reviewer must be a single line without newlines"
    );
    assert_eq!(
        clean_label(Some("https://u:p@h/x"), "--subject").unwrap(),
        "https://[REDACTED]@h/x"
    );
}

#[test]
fn review_slug_is_readable_stable_and_collision_free() {
    let slug = review_slug("High Risk: DB!");
    assert!(slug.starts_with("high-risk-db-"), "{slug}");
    assert_eq!(slug, review_slug("High Risk: DB!"));
    assert_ne!(slug, review_slug("High Risk: DB"));
    assert_eq!(review_slug("").split('-').next(), Some("subject"));
    assert_eq!(review_slug("  ").split('-').next(), Some("subject"));
    assert_eq!(review_slug("--x--").split('-').next(), Some("x"));
    let long = review_slug(&"a".repeat(50));
    assert_eq!(long.split('-').next(), Some("a".repeat(32).as_str()));
    assert_eq!(review_slug("é😀 ünïcode").split('-').next(), Some("n"));
    assert_eq!(review_slug("é😀 ünïcode"), review_slug("é😀 ünïcode"));
}

#[test]
fn now_is_python_isoformat() {
    let value = now();
    assert_eq!(value.len(), 25, "{value}");
    assert!(value.ends_with("+00:00"), "{value}");
    let bytes: Vec<char> = value.chars().collect();
    assert_eq!(bytes[4], '-');
    assert_eq!(bytes[7], '-');
    assert_eq!(bytes[10], 'T');
    assert_eq!(bytes[13], ':');
    assert_eq!(bytes[16], ':');
}

#[test]
fn tree_fingerprint_changes_after_an_edit() {
    let temp = TempDir::new("fingerprint");
    let repo = temp.join("repo");
    write_file(&repo.join("package.json"), "{\"name\": \"r\"}\n");
    git_init(&repo);
    let start = tree_fingerprint(&repo);
    assert_eq!(start.len(), 64);
    assert_eq!(start, tree_fingerprint(&repo), "stable while unchanged");
    write_file(&repo.join("extra.txt"), "mutated\n");
    assert_ne!(
        start,
        tree_fingerprint(&repo),
        "an untracked edit changes it"
    );
    let dirty = tree_fingerprint(&repo);
    let mut tracked = fs::read_to_string(repo.join("package.json")).expect("readable");
    tracked.push('\n');
    write_file(&repo.join("package.json"), &tracked);
    assert_ne!(dirty, tree_fingerprint(&repo), "a tracked edit changes it");
}

#[test]
fn write_diff_bundle_splits_code_and_lockfiles() {
    let temp = TempDir::new("bundle");
    let repo = temp.join("repo");
    write_file(
        &repo.join("package.json"),
        "{\"name\":\"r\",\"dependencies\":{\"a\":\"^1.0.0\"}}\n",
    );
    write_file(
        &repo.join("package-lock.json"),
        "{\"lockfileVersion\":3,\"packages\":{\"a\":\"1.0.0\"}}\n",
    );
    git_init(&repo);
    let base = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    write_file(
        &repo.join("package.json"),
        "{\"name\":\"r\",\"dependencies\":{\"a\":\"^2.0.0\"}}\n",
    );
    write_file(
        &repo.join("package-lock.json"),
        "{\"lockfileVersion\":3,\"packages\":{\"a\":\"2.0.0\"}}\n",
    );
    write_file(&repo.join("extra.txt"), "untracked\n");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "deps: a 1 -> 2"]);
    let candidate = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_string();

    let task_dir = temp.join("review");
    let bundle = ds_skills::task_protocol::write_diff_bundle(
        &repo,
        &base,
        &task_dir,
        Some(&candidate),
        false,
    )
    .expect("bundle writes");
    let code_diff = fs::read_to_string(&bundle.code_diff).expect("code diff readable");
    let lock_diff = fs::read_to_string(&bundle.lock_diff).expect("lock diff readable");
    assert!(code_diff.contains("package.json"), "{code_diff}");
    assert!(
        !code_diff.contains("package-lock.json"),
        "lockfiles are excluded from the code diff: {code_diff}"
    );
    assert!(
        lock_diff.contains("2.0.0"),
        "the lockfile diff is reviewed in full"
    );
    assert_eq!(bundle.code_lines, code_diff.matches('\n').count());
    assert_eq!(bundle.lock_lines, lock_diff.matches('\n').count());
    assert_eq!(bundle.stat, task_dir.join("diffstat.txt"));
    assert!(bundle.untracked.is_none());
    assert_eq!(
        bundle.to_json()["code_diff"],
        json!(bundle.code_diff.to_string_lossy())
    );

    let with_untracked =
        ds_skills::task_protocol::write_diff_bundle(&repo, &base, &task_dir, None, true)
            .expect("working-tree bundle writes");
    let untracked = fs::read_to_string(with_untracked.untracked.as_ref().expect("untracked path"))
        .expect("untracked list readable");
    assert!(
        !untracked.contains("extra.txt"),
        "committed files are not untracked"
    );

    let missing =
        ds_skills::task_protocol::write_diff_bundle(&repo, "nope", &task_dir, None, false)
            .expect_err("bad base is refused");
    assert_eq!(
        missing.message(),
        format!("base nope is not a commit in {}", repo.display())
    );
    let bad_candidate =
        ds_skills::task_protocol::write_diff_bundle(&repo, &base, &task_dir, Some("nope"), false)
            .expect_err("bad candidate is refused");
    assert_eq!(
        bad_candidate.message(),
        format!("candidate nope is not a commit in {}", repo.display())
    );
}

#[test]
fn git_state_reports_the_same_facts_as_python() {
    let temp = TempDir::new("state");
    let repo = temp.join("repo");
    write_file(&repo.join("package.json"), "{}\n");
    git_init(&repo);
    let state = git_state(&repo);
    assert_eq!(state["branch"], json!("main"));
    assert_eq!(state["detached"], json!(false));
    assert_eq!(state["clean"], json!(true));
    assert_eq!(state["dirty"], json!([]));
    assert_eq!(state["untracked"], json!([]));
    assert_eq!(state["stash_count"], json!(0));
    assert_eq!(state["operation_in_progress"], json!([]));
    assert_eq!(state["submodules"], json!(false));
    assert_eq!(state["shallow"], json!(false));
    assert_eq!(state["upstream"], Value::Null);
    assert_eq!(state["head"].as_str().map(str::len), Some(40));
    assert!(state["git_dir"].as_str().is_some(), "git_dir is a path");
    assert!(
        state["worktrees"]
            .as_array()
            .is_some_and(|list| list.len() == 1)
    );
    assert_eq!(state["worktrees"][0]["branch"], json!("refs/heads/main"));
    let keys: Vec<&str> = state
        .as_object()
        .expect("state object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, KEY_ORDER);

    write_file(&repo.join("extra.txt"), "x\n");
    let dirty_state = git_state(&repo);
    assert_eq!(dirty_state["clean"], json!(false));
    assert_eq!(dirty_state["untracked"], json!(["extra.txt"]));
    assert_eq!(dirty_state["dirty"], json!([]));

    fs::remove_file(repo.join("extra.txt")).expect("removable");
    write_file(&repo.join("package.json"), "{\"changed\": true}\n");
    let modified = git_state(&repo);
    assert_eq!(modified["untracked"], json!([]));
    assert_eq!(modified["dirty"][0]["code"], json!(" M"));
    assert_eq!(modified["dirty"][0]["path"], json!("package.json"));
    assert_eq!(
        modified["dirty"][0]["from"],
        Value::Null,
        "no rename source"
    );
}

#[test]
fn read_text_and_read_json_match_python_semantics() {
    let temp = TempDir::new("read");
    let text = temp.join("text.txt");
    write_file(&text, "abcdef\n");
    assert_eq!(read_text(&text).as_deref(), Some("abcdef\n"));
    assert_eq!(read_text_limit(&text, 3).as_deref(), Some("abc"));
    assert_eq!(read_text_limit(&text, 0).as_deref(), Some(""));
    assert_eq!(read_text(&temp.join("missing.txt")), None);

    let windows = temp.join("windows.txt");
    write_file(&windows, "a\r\nb\rc\r");
    assert_eq!(read_text(&windows).as_deref(), Some("a\nb\nc\n"));
    assert_eq!(read_text_limit(&windows, 4).as_deref(), Some("a\nb\n"));
    assert_eq!(read_text_limit(&windows, 5).as_deref(), Some("a\nb\nc"));
    assert_eq!(read_text_limit(&windows, 6).as_deref(), Some("a\nb\nc\n"));

    let invalid = temp.join("invalid.bin");
    fs::write(&invalid, b"a\xffb\xe2\x82A\xe0\x80\x80\xf0\x9f").expect("binary fixture");
    assert_eq!(
        read_text(&invalid).as_deref(),
        Some("a\u{fffd}b\u{fffd}A\u{fffd}\u{fffd}\u{fffd}\u{fffd}")
    );

    let document = temp.join("document.json");
    write_file(&document, "{\"a\": 1}\n");
    let (value, error) = read_json(&document);
    assert_eq!(value, Some(json!({"a": 1})));
    assert_eq!(error, None);
    let (value, error) = read_json(&temp.join("missing.json"));
    assert_eq!(value, None);
    assert_eq!(error.as_deref(), Some("unreadable"));
    write_file(&document, "{not json");
    let (value, error) = read_json(&document);
    assert_eq!(value, None);
    assert_eq!(
        error.as_deref(),
        Some(
            "invalid json: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"
        )
    );
}

#[test]
fn atomic_write_replaces_and_creates_parents() {
    let temp = TempDir::new("atomic");
    let path = temp.join("nested/dir/file.txt");
    atomic_write(&path, "first\n").expect("write");
    assert_eq!(fs::read_to_string(&path).unwrap(), "first\n");
    atomic_write(&path, "second\n").expect("overwrite");
    assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
    let leftovers: Vec<String> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temporary files are renamed away: {leftovers:?}"
    );
    assert!(atomic_write(Path::new("bare-name.txt"), "x").is_err());
}

#[test]
fn file_sha256_matches_python() {
    let temp = TempDir::new("sha");
    let path = temp.join("evidence.log");
    write_file(&path, "pass\n");
    let digest = file_sha256(&path).expect("digest");
    assert_eq!(digest.len(), 64);
    assert_eq!(digest, sha256_hex(b"pass\n"));
    assert_eq!(
        digest,
        "9f56e761d79bfdb34304a012586cb04d16b435ef6130091a97702e559260a2f2"
    );
    assert_eq!(file_sha256(&temp.join("missing")), None);
    assert_eq!(file_sha256(&temp.path), None, "a directory has no digest");
}

#[test]
fn within_rejects_escapes() {
    let temp = TempDir::new("within");
    let root = temp.join("run");
    fs::create_dir_all(root.join("logs")).expect("logs dir");
    write_file(&root.join("logs/tests.log"), "pass\n");
    assert!(within(&root, &root));
    assert!(within(&root, &root.join("logs/tests.log")));
    assert!(within(&root, &root.join("logs/missing.log")));
    assert!(!within(&root, &temp.join("other.log")));
    assert!(!within(&root, &root.join("../other.log")));
    assert!(!within(&root, &PathBuf::from("/etc/passwd")));
    // A symlink inside the run directory never escapes it.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&temp.path, root.join("escape")).expect("symlink");
        assert!(!within(&root, &root.join("escape/other.log")));
    }
}

#[test]
fn evidence_artifact_accepts_only_nonempty_files_inside_the_run() {
    let temp = TempDir::new("evidence");
    let run_dir = temp.join("run");
    write_file(&run_dir.join("logs/tests.json"), "{\"result\": \"pass\"}\n");
    write_file(&run_dir.join("logs/empty.json"), "");
    write_file(&temp.join("outside.json"), "{}\n");
    assert!(evidence_artifact(&run_dir, Some("logs/tests.json")));
    assert!(evidence_artifact(
        &run_dir,
        Some(run_dir.join("logs/tests.json").to_string_lossy().as_ref())
    ));
    assert!(!evidence_artifact(&run_dir, Some("logs/empty.json")));
    assert!(!evidence_artifact(&run_dir, Some("logs/missing.json")));
    assert!(!evidence_artifact(&run_dir, Some("../outside.json")));
    assert!(!evidence_artifact(&run_dir, Some("  ")));
    assert!(!evidence_artifact(&run_dir, None));
    assert!(!evidence_artifact(
        &run_dir,
        Some(run_dir.to_string_lossy().as_ref())
    ));
    assert!(
        expanduser("~/x").starts_with(
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .expect("HOME is set")
        )
    );
    assert_eq!(expanduser("plain"), PathBuf::from("plain"));
}

#[test]
fn remove_stale_files_ignores_missing_entries() {
    let temp = TempDir::new("stale");
    let directory = temp.join("review");
    write_file(&directory.join("receipt.json"), "{}");
    write_file(&directory.join("review.md"), "x");
    remove_stale_files(&directory, &["receipt.json", "review.md", "plan.md"])
        .expect("stale removal");
    assert!(!directory.join("receipt.json").exists());
    assert!(!directory.join("review.md").exists());
    // A non-empty directory is not a stale file and is reported.
    fs::create_dir_all(directory.join("receipt.json")).expect("dir");
    assert!(remove_stale_files(&directory, &["receipt.json"]).is_err());
}

#[test]
fn resolve_repo_reports_git_and_non_git_directories() {
    let temp = TempDir::new("resolve");
    let repo = temp.join("repo");
    write_file(&repo.join("package.json"), "{}\n");
    git_init(&repo);
    let (root, is_git) = resolve_repo(Some(repo.to_string_lossy().as_ref())).expect("resolves");
    assert_eq!(root, realpath(&repo));
    assert!(is_git);
    let (root, is_git) =
        resolve_repo(Some(repo.join("nested/../").to_string_lossy().as_ref())).expect("resolves");
    assert_eq!(root, realpath(&repo));
    assert!(is_git);
    let plain = temp.join("plain");
    fs::create_dir_all(&plain).expect("dir");
    let (root, is_git) = resolve_repo(Some(plain.to_string_lossy().as_ref())).expect("resolves");
    assert_eq!(root, realpath(&plain));
    assert!(!is_git);
    let refusal =
        resolve_repo(Some(temp.join("missing").to_string_lossy().as_ref())).expect_err("refused");
    assert_eq!(
        refusal.message(),
        format!("not a directory: {}", temp.join("missing").display())
    );
}

#[test]
fn run_cmd_matches_python_subprocess() {
    let success = run_cmd(
        &["sh", "-c", "echo hello"],
        None,
        Duration::from_secs(10),
        None,
        None,
    );
    assert_eq!(success.rc, Some(0));
    assert_eq!(success.stdout, "hello\n");
    assert_eq!(success.stderr, "");
    assert_eq!(success.error, None);

    let failure = run_cmd(
        &["sh", "-c", "echo bad >&2; exit 3"],
        None,
        Duration::from_secs(10),
        None,
        None,
    );
    assert_eq!(failure.rc, Some(3));
    assert_eq!(failure.stderr, "bad\n");
    assert_eq!(failure.error, None);

    let translated = run_cmd(
        &["sh", "-c", r"printf 'a\r\nb\rc'"],
        None,
        Duration::from_secs(10),
        None,
        None,
    );
    assert_eq!(
        translated.stdout, "a\nb\nc",
        "text=True translates newlines"
    );

    let echoed = run_cmd(
        &["cat"],
        None,
        Duration::from_secs(10),
        None,
        Some("piped\n"),
    );
    assert_eq!(echoed.stdout, "piped\n");

    let environment = run_cmd(
        &["sh", "-c", "echo $TP_FLAG"],
        None,
        Duration::from_secs(10),
        Some(&[("TP_FLAG", "on")]),
        None,
    );
    assert_eq!(environment.stdout, "on\n");

    let missing = run_cmd(
        &["definitely-not-a-real-binary"],
        None,
        Duration::from_secs(10),
        None,
        None,
    );
    assert_eq!(missing.rc, None);
    assert_eq!(
        missing.error.as_deref(),
        Some("not-found: definitely-not-a-real-binary")
    );

    let missing_cwd = run_cmd(
        &["sh", "-c", "true"],
        Some(Path::new("/definitely/not/here")),
        Duration::from_secs(10),
        None,
        None,
    );
    assert_eq!(missing_cwd.rc, None);
    assert_eq!(missing_cwd.error.as_deref(), Some("not-found: sh"));

    let started = std::time::Instant::now();
    let timed_out = run_cmd(
        &["sh", "-c", "sleep 5"],
        None,
        Duration::from_millis(200),
        None,
        None,
    );
    assert_eq!(timed_out.rc, None);
    assert_eq!(timed_out.stdout, "");
    assert_eq!(timed_out.stderr, "");
    assert_eq!(timed_out.error.as_deref(), Some("timeout after 0.2s"));
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "the timeout kills the process"
    );

    let invalid = run_cmd(
        &["sh", "-c", r"printf 'a\377b'"],
        None,
        Duration::from_secs(10),
        None,
        None,
    );
    assert_eq!(invalid.rc, None);
    assert_eq!(
        invalid.error.as_deref(),
        Some("'utf-8' codec can't decode byte 0xff in position 1: invalid start byte")
    );
}

#[test]
fn emit_prints_redacted_indented_json() {
    // `emit` writes to the process stdout; the shape is verified through the
    // same redaction and writer it uses.
    let payload = json!({"token": "SECRET", "url": "https://u:p@h/x", "list": [1, "token=abc"]});
    let rendered = ds_skills::pyjson::dumps(
        &redact_output(&payload),
        &ds_skills::pyjson::DumpOpts {
            indent: Some(2),
            ..Default::default()
        },
    );
    assert_eq!(
        rendered,
        "{\n  \"token\": \"[REDACTED]\",\n  \"url\": \"https://[REDACTED]@h/x\",\n  \"list\": [\n    1,\n    \"token=[REDACTED]\"\n  ]\n}"
    );
    assert!(emit(&json!({"ok": true})).is_ok());
}

#[test]
fn constants_keep_the_python_order() {
    assert_eq!(
        KINDS.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        ["critical", "independent", "security"]
    );
    assert_eq!(
        PLAN_KINDS.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        ["plan", "architecture"]
    );
    assert_eq!(SEVERITIES, ["Important", "Nit", "Pre-existing"]);
    assert_eq!(LOCKFILES.len(), 21);
    assert_eq!(LOCKFILES[0], "package-lock.json");
    assert_eq!(LOCKFILES[LOCKFILES.len() - 1], "deno.lock");
}

#[test]
fn keep_clippy_quiet_about_the_helper_imports() {
    // `LOCKFILES`, `PLAN_KINDS` and friends are exercised above; this test keeps
    // the imports honest when the corpus changes shape.
    assert!(!RESULT_END.is_empty() && !PLAN_END.is_empty());
}

// ------------------------------------------------------------------ fix round 1

#[cfg(unix)]
#[test]
fn realpath_reuses_a_symlink_it_already_resolved() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new("realpath");
    let run = temp.join("run");
    let outside = temp.join("outside");
    write_file(&outside.join("passwd"), "secret\n");
    write_file(&run.join("logs/tests.json"), "{}\n");
    symlink("../outside", run.join("evil")).expect("symlink is creatable");
    symlink("logs", run.join("inside")).expect("symlink is creatable");
    symlink("loop_b", run.join("loop_a")).expect("symlink is creatable");
    symlink("loop_a", run.join("loop_b")).expect("symlink is creatable");

    // CPython resolves `evil`, applies `..` to the resolved path, and then reuses
    // the cached target instead of calling the revisit a loop.
    let revisited = run.join("evil/../run/evil/passwd");
    assert_eq!(
        realpath(&revisited),
        realpath(&outside.join("passwd")),
        "a revisited symlink reuses its resolved target"
    );
    assert!(
        !within(&run, &revisited),
        "the escape through the revisited symlink is outside the run"
    );
    assert!(!evidence_artifact(&run, Some("evil/../run/evil/passwd")));
    assert_eq!(realpath(&run.join("evil/../evil")), temp.join("evil"));
    assert_eq!(
        realpath(&run.join("inside/tests.json")),
        realpath(&run.join("logs/tests.json")),
        "a symlink that stays inside resolves normally"
    );
    assert!(evidence_artifact(&run, Some("inside/tests.json")));
    assert_eq!(
        realpath(&run.join("loop_a")),
        run.join("loop_a"),
        "a true loop terminates at the link itself"
    );
    assert_eq!(
        realpath(&run.join("missing/deep/../x")),
        run.join("missing/x"),
        "components past the first missing one stay literal"
    );
}

#[test]
fn run_cmd_bounds_pipe_draining_by_the_timeout() {
    for script in ["sleep 4 & echo hi", "sleep 4 & sleep 10"] {
        let started = std::time::Instant::now();
        let result = run_cmd(
            &["sh", "-c", script],
            None,
            Duration::from_secs(1),
            None,
            None,
        );
        let elapsed = started.elapsed();
        assert_eq!(result.rc, None, "{script}");
        assert_eq!(result.stdout, "", "{script}");
        assert_eq!(result.stderr, "", "{script}");
        assert_eq!(
            result.error.as_deref(),
            Some("timeout after 1s"),
            "{script} keeps the pipes open in a grandchild"
        );
        assert!(
            elapsed < Duration::from_millis(2_500),
            "{script} took {elapsed:?}"
        );
    }
}

#[test]
fn run_cmd_reports_cpython_os_error_text() {
    let temp = TempDir::new("oserror");
    let noexec = temp.join("noexec");
    write_file(&noexec, "#!/bin/sh\ntrue\n");

    let refused = run_cmd(
        &[noexec.to_string_lossy().into_owned()],
        None,
        Duration::from_secs(5),
        None,
        None,
    );
    assert_eq!(refused.rc, None);
    assert_eq!(
        refused.error.as_deref(),
        Some(format!("[Errno 13] Permission denied: '{}'", noexec.display()).as_str())
    );

    let directory = run_cmd(
        &[temp.path.to_string_lossy().into_owned()],
        None,
        Duration::from_secs(5),
        None,
        None,
    );
    assert_eq!(directory.rc, None);
    assert_eq!(
        directory.error.as_deref(),
        Some(format!("[Errno 13] Permission denied: '{}'", temp.path.display()).as_str())
    );

    let missing = run_cmd(
        &["sh", "-c", "true"],
        Some(&temp.join("nope")),
        Duration::from_secs(5),
        None,
        None,
    );
    assert_eq!(missing.error.as_deref(), Some("not-found: sh"));
}

#[test]
fn python_whitespace_drives_every_strip() {
    let spaces = "\u{1c}\u{1d}\u{1e}\u{1f}";

    // `str.strip()` removes `\x1c`-`\x1f`, which Rust's `str::trim` keeps.
    let block = format!(
        "{RESULT_BEGIN}\n{spaces}{{\"verdict\": \"pass\", \"findings\": []}}{spaces}\n{RESULT_END}"
    );
    let parsed = parse_result(&block).expect("the block parses");
    assert_eq!(parsed["verdict"], "pass");

    // The code fence regex uses Python's `\s`, not Rust's.
    let fenced = format!(
        "{RESULT_BEGIN}\n```json{spaces}{{\"verdict\": \"pass\"}}{spaces}```\n{RESULT_END}"
    );
    assert_eq!(
        parse_result(&fenced).expect("the fence is stripped")["verdict"],
        "pass"
    );

    // A summary of only whitespace is blank; a placeholder check strips too.
    let blank = format!(
        "{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [{{\"severity\": \"Nit\", \"summary\": \"  \"}}]}}\n{RESULT_END}"
    );
    assert_eq!(
        parse_result(&blank),
        Err(
            "findings must be a list of {severity: Important|Nit|Pre-existing, summary, ...}"
                .to_string()
        )
    );
    let plan = format!(
        "{PLAN_BEGIN}\n{{\"summary\": \"  <placeholder>\", \"decisions\": [{{\"decision\": \"d\"}}]}}\n{PLAN_END}"
    );
    assert_eq!(
        parse_plan_result(&plan, "plan"),
        Err("plan block has no summary".to_string())
    );

    // `clean_label` strips the same set, and evidence rejects it as blank.
    assert_eq!(
        clean_label(Some(&format!("{spaces}label{spaces}")), "label").as_deref(),
        Ok("label")
    );
    assert!(clean_label(Some(spaces), "label").is_err());
    assert!(!evidence_artifact(Path::new("/tmp"), Some(spaces)));

    // `\x1c`-`\x1f` end a redacted value, as they end a `\s` run in Python.
    assert_eq!(
        redact_text("token=abc\u{1f}def"),
        "token=[REDACTED]\u{1f}def"
    );
    assert_eq!(
        redact_text("Bearer abc\u{1c}def"),
        "Bearer [REDACTED]\u{1c}def"
    );
    assert_eq!(redact_text("https://u\u{1f}p@h"), "https://u\u{1f}p@h");
}

#[test]
fn redaction_uses_pythons_unicode_word_boundaries() {
    // `\u{301}` and ZWJ are not word characters in Python, so a boundary precedes
    // the keyword; `²` and `½` are, so no boundary does.
    assert_eq!(redact_text("\u{301}token=abc"), "\u{301}token=[REDACTED]");
    assert_eq!(
        redact_text("x\u{200d}Bearer abc"),
        "x\u{200d}Bearer [REDACTED]"
    );
    assert_eq!(redact_text("\u{b2}token=abc"), "\u{b2}token=abc");
    assert_eq!(redact_text("\u{bd}password: x"), "\u{bd}password: x");
    assert_eq!(
        redact_text("a\u{301}Bearer zz"),
        "a\u{301}Bearer [REDACTED]"
    );

    // Python's `(?i)` folds these four characters onto ASCII letters.
    assert_eq!(redact_text("to\u{212a}en=s"), "to\u{212a}en=[REDACTED]");
    assert_eq!(
        redact_text("pa\u{17f}\u{17f}word=s"),
        "pa\u{17f}\u{17f}word=[REDACTED]"
    );
    assert_eq!(
        redact_text("s\u{130}gnature=x"),
        "s\u{130}gnature=[REDACTED]"
    );
    assert_eq!(
        redact_text("s\u{131}gnature=x"),
        "s\u{131}gnature=[REDACTED]"
    );
    assert_eq!(redact_text("t\u{131}ken=s"), "t\u{131}ken=s");
}
