//! Differential test: CPython `task_protocol.py` against the Rust port.
//!
//! The Python module is loaded by path with `importlib.util` (never from the
//! repository or the current directory), fed a corpus through stdin, and asked
//! for every pure result the port must reproduce byte for byte: redaction,
//! secret-field names, labels, slugs, review/plan parsing, both prompt builders,
//! and `tree_fingerprint` plus `write_diff_bundle` on a real temporary Git repo.
//!
//! The corpus covers secrets, URLs with userinfo and query credentials,
//! Basic/Bearer headers, unicode, empty and malformed results, placeholders,
//! repeated blocks and CPython's JSON syntax errors. The test skips only when
//! `python3` is absent.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use serde_json::{Value, json};

use ds_skills::task_protocol::{
    DiffBundle, PLAN_BEGIN, PLAN_END, RESULT_BEGIN, RESULT_END, build_plan_prompt, build_prompt,
    clean_label, evidence_artifact, expanduser, git_state, is_secret_field_name, parse_plan_result,
    parse_result, read_text_limit, realpath, redact_output, redact_text, repo_key, review_slug,
    tree_fingerprint, within, write_diff_bundle,
};

/// Loads the Python module under test by path and answers the job on stdin.
const PYTHON_HARNESS: &str = r#"
import importlib.util
import json
import os
import sys

if sys.version_info < (3, 9):
    sys.stderr.write("python3 3.9 or newer is required for the differential test\n")
    sys.exit(3)

spec = importlib.util.spec_from_file_location("task_protocol_under_test", sys.argv[1])
tp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tp)

job = json.load(sys.stdin)
out = {}

out["redact"] = [tp.redact_text(text) for text in job["redact"]]
out["redact_output"] = [tp.redact_output(value) for value in job["redact_output"]]
out["secret"] = [tp.is_secret_field_name(key) for key in job["secret"]]

labels = []
for value, flag in job["labels"]:
    try:
        labels.append([1, tp.clean_label(value, flag)])
    except tp.Refusal as exc:
        labels.append([0, str(exc)])
out["labels"] = labels

out["slugs"] = [tp.review_slug(text) for text in job["slugs"]]

results = []
for text in job["results"]:
    parsed, problem = tp.parse_result(text)
    results.append([1, parsed] if parsed is not None else [0, problem])
out["results"] = results

plans = []
for text, kind in job["plans"]:
    parsed, problem = tp.parse_plan_result(text, kind)
    plans.append([1, parsed] if parsed is not None else [0, problem])
out["plans"] = plans

out["prompts"] = [
    tp.build_prompt(case["kind"], case["subject"], case["worktree"], case["base"],
                    case["candidate"], case["files"], case["context"])
    for case in job["prompts"]
]
out["plan_prompts"] = [
    tp.build_plan_prompt(case["kind"], case["subject"], case["target"], case["head"],
                         case["context"], case["note"])
    for case in job["plan_prompts"]
]

if job.get("git_state"):
    out["git_state"] = tp.git_state(job["git_state"]["root"])

if job.get("paths"):
    paths = job["paths"]
    out["repo_key"] = [tp.repo_key(root) for root in paths["repo_key"]]
    out["expanduser"] = [os.path.expanduser(value) for value in paths["expanduser"]]
    out["within"] = [tp.within(root, path) for root, path in paths["within"]]
    out["realpath"] = [os.path.realpath(path) for path in paths["realpath"]]
    out["evidence"] = [tp.evidence_artifact(run_dir, reference)
                       for run_dir, reference in paths["evidence"]]
    out["read_text"] = [tp.read_text(path, limit) for path, limit in paths["read_text"]]

if job.get("trees"):
    trees = []
    for tree in job["trees"]:
        bundle = tp.write_diff_bundle(tree["root"], tree["base"], tree["task_dir"],
                                      candidate=tree["candidate"],
                                      include_untracked=tree["include_untracked"])
        files = {}
        for key in ("code_diff", "lock_diff", "stat", "untracked"):
            path = bundle.get(key)
            if not path:
                continue
            text = open(path, encoding="utf-8").read()
            files[os.path.basename(path)] = {"text": text, "lines": text.count("\n")}
        summarized = {key: (os.path.basename(value) if isinstance(value, str) else value)
                      for key, value in bundle.items()}
        trees.append({"fingerprint": tp.tree_fingerprint(tree["root"]),
                      "files": files, "bundle": summarized})
    out["trees"] = trees

sys.stdout.write(json.dumps(out))
"#;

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
            "ds-skills-tp-diff-{label}-{}-{stamp}",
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

fn module_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/ds-deps-upgrade/scripts/task_protocol.py")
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

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent directory is creatable");
    }
    fs::write(path, text).expect("fixture is writable");
}

fn redact_corpus() -> Vec<&'static str> {
    vec![
        "",
        "plain text, nothing here",
        "token=SECRET-TOKEN-VALUE",
        "GITHUB_TOKEN=GH-ENV-SECRET AWS_SECRET_ACCESS_KEY=\"AWS-SECRET\"",
        "Authorization: Basic dXNlcjpwYXNz",
        "authorization = bearer abc.def",
        "PROXY-AUTHORIZATION: Basic zzz",
        "curl -H 'Authorization: Bearer abc.def' https://example.test",
        "https://alice:GIT-TOKEN-SECRET@github.com/acme/lib.git#main",
        "git+ssh://git@github.com/acme/lib.git",
        "https://user:pa%40ss@example.test:8443/path?x=1",
        "https://registry.example/archive.tgz?token=QUERY-TOKEN-SECRET",
        "https://x.test/p?x-amz-signature=abc&access_token=def#frag",
        "https://x.test/p?api_key=1&client_secret=2&private_key=3&sig=4&credential=5",
        "https://x.test/p?password=1&passwd=2&auth=3&secret=4&npm_token=5&refresh_token=6",
        "https://x.test/p?other=visible",
        "npm_auth_token=abc",
        "password: hunter2",
        "client_secret=abc123; other=visible",
        "private_key: \"-----BEGIN PRIVATE KEY-----\"",
        "set-cookie: session=abc; HttpOnly",
        "Cookie: a=b, c=d",
        "x-api-key: 0123456789abcdef",
        "api_key = 'single quoted'",
        "accessKey: camelCase",
        "signature=abc,def",
        "aws_secret_access_key=SECRET",
        "notatoken foo",
        "Basic usage of the tool",
        "Bearer",
        "Bearer token-only",
        "already https://user:[REDACTED]@host/x",
        "clé=secret é",
        "https://üser:päss@example.com/x",
        "😀 token=é😀",
        "line one\ntoken=abc\nline three",
        "line one\r\ntoken=abc\r\nline three",
        "  spacing around token=abc  ",
        "a=1&b=2&token=xyz&c=3",
        "?TOKEN=UPPER",
        "https://example.test/a@b (an at-sign without userinfo)",
        "scheme+with-dots.1://user:pass@host",
        "x Authorization: Basic; y",
        "url=https://u:p@h/x token=t2 Authorization: Bearer t3",
        "\u{301}token=abc",
        "x\u{200d}Bearer abc",
        "\u{b2}token=abc",
        "\u{bd}password: x",
        "to\u{212a}en=s",
        "pa\u{17f}\u{17f}word=s",
        "s\u{130}gnature=x",
        "s\u{131}gnature=x",
        "token=abc\u{1f}def",
        "Bearer abc\u{1c}def",
        "https://u\u{1f}p@h",
        "a\u{301}Bearer zz",
        "\u{a0}token=tok\u{212a}en",
        "\u{85}set-cookie://\u{bd};",
        "٠token=x",
    ]
}

fn secret_corpus() -> Vec<&'static str> {
    vec![
        "token",
        "TOKEN",
        "GITHUB_TOKEN",
        "accesstoken",
        "access_token",
        "x-api-key",
        "apiKey",
        "privateKey",
        "registryCredential",
        "credentials",
        "authorization",
        "proxy_authorization",
        "cookie",
        "set-cookie",
        "password",
        "Password",
        "passwd",
        "secret",
        "my.secret.value",
        "notsecret",
        "tokens",
        "secretly",
        "access_key_id",
        "name",
        "",
        "é",
        "🙂token",
        "TOKEN_NAME",
    ]
}

fn label_corpus() -> Vec<(Option<&'static str>, &'static str)> {
    vec![
        (Some("  candidate "), "--subject"),
        (Some("db"), "--subject"),
        (None, "--reviewer"),
        (Some(""), "--reviewer"),
        (Some("   "), "--reviewer"),
        (Some("a\nb"), "--reviewer"),
        (Some("a\rb"), "--reviewer"),
        (Some("https://u:p@h/x"), "--subject"),
        (Some("  https://u:p@h/x  "), "--subject"),
        (Some("token=abc"), "--by"),
        (Some("é"), "--subject"),
    ]
}

fn slug_corpus() -> Vec<&'static str> {
    vec![
        "",
        " ",
        "--x--",
        "candidate",
        "db",
        "full-diff",
        "High Risk: DB!",
        "é😀 ünïcode",
        "UPPER_case.1",
        "a - b",
        "a--b",
        "😀",
        "the quick brown fox jumps over the lazy dog",
    ]
}

fn result_corpus() -> Vec<String> {
    let good = format!(
        "Looked at every hunk.\n{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"summary\": \"clean\", \
         \"findings\": [{{\"severity\": \"Nit\", \"file\": \"a.js\", \"line\": 1, \"summary\": \
         \"naming\", \"scenario\": \"none\"}}]}}\n{RESULT_END}\n"
    );
    let failing = format!(
        "Found a bug.\n{RESULT_BEGIN}\n{{\"verdict\": \"fail\", \"summary\": \"broken import\", \
         \"findings\": [{{\"severity\": \"Important\", \"file\": \"src/a.js\", \"line\": 4, \
         \"summary\": \"missing export\", \"scenario\": \"runtime TypeError\"}}]}}\n{RESULT_END}\n"
    );
    let plan_like = format!("Plan follows.\n{PLAN_BEGIN}\n{{\"summary\": \"x\"}}\n{PLAN_END}\n");
    let mut corpus: Vec<String> = vec![
        String::new(),
        "no block".to_string(),
        format!("{RESULT_BEGIN}\n\"]\"\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"<pass|fail>\", \"findings\": []}}\n{RESULT_END}"),
        format!(
            "{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [{{\"severity\": \
             \"Important\", \"summary\": \"bug\"}}]}}\n{RESULT_END}"
        ),
        good,
        failing,
        plan_like,
        // Fenced, indented and repeated blocks: the LAST complete block wins.
        format!(
            "{RESULT_BEGIN}\n```json\n{{\"verdict\": \"fail\", \"findings\": []}}\n```\n{RESULT_END}"
        ),
        format!(
            "  {RESULT_BEGIN}  \n\n  {{\"verdict\": \"pass\", \"findings\": []}}\n\n  {RESULT_END}  "
        ),
        format!(
            "{RESULT_BEGIN}\n{{\"verdict\": \"fail\"}}\n{RESULT_END}\nthen\n{RESULT_BEGIN}\n\
             {{\"verdict\": \"pass\", \"findings\": [], \"corrections\": [\"stale\"]}}\n{RESULT_END}"
        ),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"PASS\"}}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": true}}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"findings\": []}}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n[]\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"pass\"}}\n!!!\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"pass\"\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": {{}}}}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [null]}}\n{RESULT_END}"),
        format!(
            "{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [{{\"severity\": \"Blocker\", \
             \"summary\": \"x\"}}]}}\n{RESULT_END}"
        ),
        format!(
            "{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [{{\"severity\": \"Nit\", \
             \"summary\": \"   \"}}]}}\n{RESULT_END}"
        ),
        format!(
            "{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [{{\"severity\": \"Nit\"}}]}}\n{RESULT_END}"
        ),
        // Malformed JSON inside the block: CPython's own error text is copied.
        format!("{RESULT_BEGIN}\n{{\"verdict\": }}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": [{{]}}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"pass\",}}}}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n[]]\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n{{\"verdict\": \"pass\" \"summary\": \"x\"}}\n{RESULT_END}"),
        format!("{RESULT_BEGIN}\n<style>\n{RESULT_END}"),
        format!(
            "unicode é 😀 before\n{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"summary\": \"é😀\", \
             \"findings\": []}}\n{RESULT_END}"
        ),
        format!("{RESULT_BEGIN}{{\"verdict\": \"pass\", \"findings\": []}}{RESULT_END}"),
        format!(
            "{RESULT_END}\n{{\"verdict\": \"pass\"}}\n{RESULT_BEGIN}\n{{\"verdict\": \"fail\", \
             \"findings\": []}}\n{RESULT_END}"
        ),
        format!("text {RESULT_BEGIN}\n{{\"verdict\": \"pass\"}}\n"),
        format!("text\n{RESULT_END}"),
    ];
    corpus.push(format!(
        "{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": []}}\n{RESULT_END}"
    ));
    corpus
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

fn plan_corpus() -> Vec<(String, &'static str)> {
    let base = plan_document();
    let encode = |value: &Value| serde_json::to_string(value).expect("plan serialises");
    let mut empty_steps = base.clone();
    empty_steps["steps"] = json!([]);
    let mut no_decisions = base.clone();
    no_decisions["decisions"] = json!([]);
    let mut placeholder = base.clone();
    placeholder["summary"] = json!("<one paragraph>");
    let mut blank_summary = base.clone();
    blank_summary["summary"] = json!("   ");
    let mut risks_not_list = base.clone();
    risks_not_list["risks"] = json!("none");
    let mut decisions_bad = base.clone();
    decisions_bad["decisions"] = json!([{"rationale": "no decision key"}]);
    let mut decision_placeholder = base.clone();
    decision_placeholder["decisions"] = json!([{"decision": "<what>", "rationale": "why"}]);
    let mut minimal = json!({"summary": "s", "decisions": [{"decision": "d"}]});
    minimal["steps"] = json!([{"summary": "do it"}]);
    let mut repeated_two = String::new();
    repeated_two.push_str(&format!("{PLAN_BEGIN}\n{}\n{PLAN_END}\n", encode(&base)));
    repeated_two.push_str(&format!(
        "again\n{PLAN_BEGIN}\n{}\n{PLAN_END}\n",
        encode(&minimal)
    ));
    let fenced = format!("{PLAN_BEGIN}\n```json\n{}\n```\n{PLAN_END}", encode(&base));
    let mut corpus: Vec<(String, &'static str)> = vec![
        (String::new(), "plan"),
        ("no block".to_string(), "plan"),
        (fenced, "plan"),
        (repeated_two, "plan"),
        (format!("{PLAN_BEGIN}\n[]\n{PLAN_END}"), "plan"),
        (
            format!("{PLAN_BEGIN}\n{{\"summary\": }}\n{PLAN_END}"),
            "plan",
        ),
        (format!("{PLAN_BEGIN}\n'une chose'\n{PLAN_END}"), "plan"),
        (
            format!(
                "review\n{RESULT_BEGIN}\n{{\"verdict\": \"pass\", \"findings\": []}}\n{RESULT_END}\n"
            ),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&base)),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&base)),
            "architecture",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&empty_steps)),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&empty_steps)),
            "architecture",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&no_decisions)),
            "architecture",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&placeholder)),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&blank_summary)),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&risks_not_list)),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&decisions_bad)),
            "plan",
        ),
        (
            format!(
                "{PLAN_BEGIN}\n{}\n{PLAN_END}",
                encode(&decision_placeholder)
            ),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&minimal)),
            "plan",
        ),
        (
            format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&minimal)),
            "architecture",
        ),
        (
            format!(
                "{PLAN_BEGIN}\n{}\n{PLAN_END}",
                encode(&json!({"summary": "s", "decisions": [{"decision": "d"}]}))
            ),
            "plan",
        ),
        (
            format!(
                "{PLAN_BEGIN}\n{}\n{PLAN_END}",
                encode(&json!({"summary": "s", "decisions": [{"decision": "d"}]}))
            ),
            "architecture",
        ),
    ];
    corpus.push((
        format!("{PLAN_BEGIN}\n{}\n{PLAN_END}", encode(&base)),
        "plan",
    ));
    corpus
}

/// One `build_prompt` input, mirroring the Python call's arguments.
struct PromptCase {
    kind: &'static str,
    subject: &'static str,
    worktree: &'static str,
    base: &'static str,
    candidate: &'static str,
    code_diff: &'static str,
    code_lines: u64,
    context: Option<&'static str>,
}

/// One `build_plan_prompt` input, mirroring the Python call's arguments.
struct PlanPromptCase {
    kind: &'static str,
    subject: &'static str,
    target: &'static str,
    head: &'static str,
    context: &'static str,
    note: &'static str,
}

/// One `write_diff_bundle` scenario over the shared fixture repository.
struct TreeCase {
    task_dir: PathBuf,
    candidate: Option<String>,
    include_untracked: bool,
}

fn prompt_cases() -> Vec<PromptCase> {
    vec![
        PromptCase {
            kind: "critical",
            subject: "full-diff",
            worktree: "/repo/wt",
            base: "abc",
            candidate: "def",
            code_diff: "a",
            code_lines: 1,
            context: None,
        },
        PromptCase {
            kind: "independent",
            subject: "db",
            worktree: "/repo/wt",
            base: "base1",
            candidate: "cand1",
            code_diff: "code.diff",
            code_lines: 42,
            context: Some("/run/ctx/plan.md"),
        },
        PromptCase {
            kind: "security",
            subject: "付款 / payments",
            worktree: "/repo/with space/wt",
            base: "base2",
            candidate: "cand2",
            code_diff: "/run/review/code.diff",
            code_lines: 0,
            context: Some(""),
        },
    ]
}

fn plan_prompt_cases() -> Vec<PlanPromptCase> {
    vec![
        PlanPromptCase {
            kind: "plan",
            subject: "upgrade",
            target: "/repo",
            head: "abc",
            context: "/run/plan/context.md",
            note: "",
        },
        PlanPromptCase {
            kind: "architecture",
            subject: "db",
            target: "/repo/wt",
            head: "none",
            context: "/run/plan/context.txt",
            note: " (the user checkout; it may hold uncommitted work)",
        },
    ]
}

fn bundle_for(case: &PromptCase) -> DiffBundle {
    DiffBundle {
        code_diff: PathBuf::from(case.code_diff),
        code_lines: case.code_lines as usize,
        lock_diff: PathBuf::from("b"),
        lock_lines: 1,
        stat: PathBuf::from("c"),
        untracked: None,
    }
}

fn python_output(job: &Value) -> Option<Value> {
    if std::env::var_os("DS_SKILLS_SKIP_PYTHON_DIFF").is_some() {
        println!("DS_SKILLS_SKIP_PYTHON_DIFF is set; skipping the differential test");
        return None;
    }
    let module = module_path();
    assert!(module.is_file(), "{} is readable", module.display());
    let mut child = Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(PYTHON_HARNESS)
        .arg(&module)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| {
            panic!(
                "python3 is required for the differential test (set \
                 DS_SKILLS_SKIP_PYTHON_DIFF=1 to skip it): {error}"
            )
        });
    child
        .stdin
        .as_mut()
        .expect("stdin is piped")
        .write_all(job.to_string().as_bytes())
        .expect("the job is written");
    let output = child.wait_with_output().expect("python3 runs");
    assert!(
        output.status.success(),
        "python3 failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("python output is UTF-8");
    Some(serde_json::from_str(&text).expect("python output is JSON"))
}

#[test]
fn matches_cpython_task_protocol() {
    let temp = TempDir::new("repo");
    let repo = temp.join("repo");
    fs::create_dir_all(&repo).expect("repo dir");
    write_file(
        &repo.join("package.json"),
        "{\"name\":\"r\",\"dependencies\":{\"a\":\"^1.0.0\"}}\n",
    );
    write_file(
        &repo.join("package-lock.json"),
        "{\"lockfileVersion\":3,\"packages\":{\"a\":\"1.0.0\"}}\n",
    );
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "fixture"]);
    let base = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    write_file(
        &repo.join("package.json"),
        "{\"name\":\"r\",\"dependencies\":{\"a\":\"^2.0.0\"}}\n",
    );
    write_file(
        &repo.join("package-lock.json"),
        "{\"lockfileVersion\":3,\"packages\":{\"a\":\"2.0.0\"}}\n",
    );
    write_file(&repo.join("extra.txt"), "untracked file\n");
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "deps: a 1 -> 2"]);
    let candidate = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
    write_file(&repo.join("staged.txt"), "staged\n");

    let trees: Vec<TreeCase> = vec![
        TreeCase {
            task_dir: temp.join("rust-working"),
            candidate: None,
            include_untracked: true,
        },
        TreeCase {
            task_dir: temp.join("rust-commit"),
            candidate: Some(candidate.clone()),
            include_untracked: false,
        },
    ];
    let python_trees: Vec<TreeCase> = vec![
        TreeCase {
            task_dir: temp.join("python-working"),
            candidate: None,
            include_untracked: true,
        },
        TreeCase {
            task_dir: temp.join("python-commit"),
            candidate: Some(candidate.clone()),
            include_untracked: false,
        },
    ];

    let prompt_cases = prompt_cases();
    let plan_prompt_cases = plan_prompt_cases();
    let mut job = json!({
        "redact": redact_corpus(),
        "redact_output": [
            {"GITHUB_TOKEN": "GH", "nested": {"registryCredential": "REG"}, "list": ["token=abc", 3]},
            {"header": "Authorization: Basic dXNlcjpwYXNz", "ok": true},
            {"url": "https://u:p@h/x?token=t", "count": 2, "ratio": 1.5, "none": null},
            [],
            "plain",
        ],
        "secret": secret_corpus(),
        "labels": label_corpus(),
        "slugs": slug_corpus(),
        "results": result_corpus(),
        "plans": plan_corpus(),
        "prompts": [],
        "plan_prompts": [],
        "trees": [],
    });
    job["prompts"] = Value::Array(
        prompt_cases
            .iter()
            .map(|case| {
                json!({
                    "kind": case.kind,
                    "subject": case.subject,
                    "worktree": case.worktree,
                    "base": case.base,
                    "candidate": case.candidate,
                    "files": {
                        "code_diff": case.code_diff,
                        "code_lines": case.code_lines,
                        "lock_diff": "b",
                        "lock_lines": 1,
                        "stat": "c",
                    },
                    "context": case.context,
                })
            })
            .collect(),
    );
    job["plan_prompts"] = Value::Array(
        plan_prompt_cases
            .iter()
            .map(|case| {
                json!({
                    "kind": case.kind,
                    "subject": case.subject,
                    "target": case.target,
                    "head": case.head,
                    "context": case.context,
                    "note": case.note,
                })
            })
            .collect(),
    );
    job["trees"] = Value::Array(
        python_trees
            .iter()
            .map(|tree| {
                json!({
                    "root": repo.to_string_lossy(),
                    "base": base,
                    "task_dir": tree.task_dir.to_string_lossy(),
                    "candidate": tree.candidate,
                    "include_untracked": tree.include_untracked,
                })
            })
            .collect(),
    );

    let run_dir = temp.join("run");
    write_file(&run_dir.join("logs/tests.json"), "{\"result\": \"pass\"}\n");
    write_file(&run_dir.join("logs/empty.json"), "");
    write_file(&temp.join("outside.json"), "{}\n");
    let invalid = temp.join("invalid.bin");
    fs::write(&invalid, b"a\xffb\xe2\x82A\xe0\x80\x80\xf0\x9f").expect("binary fixture");
    let unicode = temp.join("unicode.txt");
    write_file(&unicode, "é😀 ok\r\nsecond line\n");
    let plain_root = temp.join("plain");
    fs::create_dir_all(&plain_root).expect("plain dir");
    let repo_roots: Vec<String> = vec![
        repo.to_string_lossy().into_owned(),
        plain_root.to_string_lossy().into_owned(),
        temp.join("missing").to_string_lossy().into_owned(),
        "/tmp/My Repo!!".to_string(),
        "/".to_string(),
    ];
    let expand_cases: Vec<String> = vec![
        "~".to_string(),
        "~/sub/file".to_string(),
        "plain".to_string(),
        "~nouser/x".to_string(),
        "".to_string(),
    ];
    let mut within_cases: Vec<(String, String)> = vec![
        (
            run_dir.to_string_lossy().into_owned(),
            run_dir.to_string_lossy().into_owned(),
        ),
        (
            run_dir.to_string_lossy().into_owned(),
            run_dir
                .join("logs/tests.json")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            run_dir.to_string_lossy().into_owned(),
            run_dir.join("logs/missing").to_string_lossy().into_owned(),
        ),
        (
            run_dir.to_string_lossy().into_owned(),
            run_dir
                .join("../outside.json")
                .to_string_lossy()
                .into_owned(),
        ),
        (
            run_dir.to_string_lossy().into_owned(),
            "/etc/passwd".to_string(),
        ),
        (
            plain_root.to_string_lossy().into_owned(),
            run_dir.to_string_lossy().into_owned(),
        ),
    ];
    let mut evidence_cases: Vec<(String, Option<String>)> = vec![
        (
            run_dir.to_string_lossy().into_owned(),
            Some("logs/tests.json".to_string()),
        ),
        (
            run_dir.to_string_lossy().into_owned(),
            Some("logs/empty.json".to_string()),
        ),
        (
            run_dir.to_string_lossy().into_owned(),
            Some("../outside.json".to_string()),
        ),
        (
            run_dir.to_string_lossy().into_owned(),
            Some("  ".to_string()),
        ),
        (run_dir.to_string_lossy().into_owned(), None),
    ];
    // Symlinks make the resolved-path cases real; CPython's non-strict
    // `realpath` reuses a target it already resolved instead of calling the
    // revisit a loop.
    let mut realpath_cases: Vec<String> = vec![
        run_dir
            .join("logs/tests.json")
            .to_string_lossy()
            .into_owned(),
        run_dir
            .join("missing/deep/../x")
            .to_string_lossy()
            .into_owned(),
        format!("{}/", run_dir.display()),
        run_dir
            .join("./logs/./tests.json")
            .to_string_lossy()
            .into_owned(),
    ];
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let outside = temp.join("outside");
        write_file(&outside.join("passwd"), "outside\n");
        symlink("../outside", run_dir.join("evil")).expect("symlink is creatable");
        symlink("logs", run_dir.join("inside")).expect("symlink is creatable");
        symlink("loop_b", run_dir.join("loop_a")).expect("symlink is creatable");
        symlink("loop_a", run_dir.join("loop_b")).expect("symlink is creatable");
        for path in [
            "evil/../run/evil/passwd",
            "evil/../evil",
            "inside/tests.json",
            "loop_a",
            "evil",
        ] {
            within_cases.push((
                run_dir.to_string_lossy().into_owned(),
                run_dir.to_string_lossy().into_owned() + "/" + path,
            ));
            realpath_cases.push(run_dir.to_string_lossy().into_owned() + "/" + path);
        }
        for reference in [
            "evil/../run/evil/passwd",
            "inside/tests.json",
            "evil/../evil",
        ] {
            evidence_cases.push((
                run_dir.to_string_lossy().into_owned(),
                Some(reference.to_string()),
            ));
        }
    }
    let read_cases: Vec<(String, usize)> = vec![
        (invalid.to_string_lossy().into_owned(), 4_000_000),
        (invalid.to_string_lossy().into_owned(), 3),
        (unicode.to_string_lossy().into_owned(), 4),
        (unicode.to_string_lossy().into_owned(), 0),
        (temp.join("missing.txt").to_string_lossy().into_owned(), 10),
    ];
    job["git_state"] = json!({"root": repo.to_string_lossy()});
    job["paths"] = json!({
        "repo_key": repo_roots,
        "expanduser": expand_cases,
        "within": within_cases,
        "evidence": evidence_cases,
        "realpath": realpath_cases,
        "read_text": read_cases,
    });

    let Some(expected) = python_output(&job) else {
        return;
    };

    // ---------------------------------------------------------- git state
    assert_eq!(
        git_state(&repo),
        expected["git_state"],
        "git_state on the fixture repository"
    );

    // ---------------------------------------------------------- paths and decoding
    for (index, root) in repo_roots.iter().enumerate() {
        assert_eq!(
            Value::String(repo_key(Path::new(root))),
            expected["repo_key"][index],
            "repo_key({root:?})"
        );
    }
    for (index, value) in expand_cases.iter().enumerate() {
        assert_eq!(
            Value::String(expanduser(value).to_string_lossy().into_owned()),
            expected["expanduser"][index],
            "expanduser({value:?})"
        );
    }
    for (index, (root, path)) in within_cases.iter().enumerate() {
        assert_eq!(
            Value::Bool(within(Path::new(root), Path::new(path))),
            expected["within"][index],
            "within({root:?}, {path:?})"
        );
    }
    for (index, (directory, reference)) in evidence_cases.iter().enumerate() {
        assert_eq!(
            Value::Bool(evidence_artifact(
                Path::new(directory),
                reference.as_deref()
            )),
            expected["evidence"][index],
            "evidence_artifact(#{index}, {reference:?})"
        );
    }
    for (index, path) in realpath_cases.iter().enumerate() {
        assert_eq!(
            Value::String(realpath(Path::new(path)).to_string_lossy().into_owned()),
            expected["realpath"][index],
            "realpath({path:?})"
        );
    }
    for (index, (path, limit)) in read_cases.iter().enumerate() {
        let ours = match read_text_limit(Path::new(path), *limit) {
            Some(text) => Value::String(text),
            None => Value::Null,
        };
        assert_eq!(
            ours, expected["read_text"][index],
            "read_text({path:?}, {limit})"
        );
    }

    // ---------------------------------------------------------- redaction
    for (index, text) in redact_corpus().iter().enumerate() {
        assert_eq!(
            Value::String(redact_text(text)),
            expected["redact"][index],
            "redact_text({text:?})"
        );
    }
    for (index, key) in secret_corpus().iter().enumerate() {
        assert_eq!(
            Value::Bool(is_secret_field_name(key)),
            expected["secret"][index],
            "is_secret_field_name({key:?})"
        );
    }
    for (index, value) in job["redact_output"]
        .as_array()
        .expect("array")
        .iter()
        .enumerate()
    {
        assert_eq!(
            redact_output(value),
            expected["redact_output"][index],
            "redact_output({value})"
        );
    }

    // ---------------------------------------------------------- labels and slugs
    for (index, (value, flag)) in label_corpus().iter().enumerate() {
        let ours = match clean_label(*value, flag) {
            Ok(label) => json!([1, label]),
            Err(refusal) => json!([0, refusal.message()]),
        };
        assert_eq!(
            ours, expected["labels"][index],
            "clean_label({value:?}, {flag:?})"
        );
    }
    for (index, text) in slug_corpus().iter().enumerate() {
        assert_eq!(
            Value::String(review_slug(text)),
            expected["slugs"][index],
            "review_slug({text:?})"
        );
    }

    // ---------------------------------------------------------- parsing
    for (index, text) in result_corpus().iter().enumerate() {
        let ours = match parse_result(text) {
            Ok(parsed) => json!([1, parsed]),
            Err(problem) => json!([0, problem]),
        };
        assert_eq!(
            ours, expected["results"][index],
            "parse_result(#{index}: {text:?})"
        );
    }
    for (index, (text, kind)) in plan_corpus().iter().enumerate() {
        let ours = match parse_plan_result(text, kind) {
            Ok(parsed) => json!([1, parsed]),
            Err(problem) => json!([0, problem]),
        };
        assert_eq!(
            ours, expected["plans"][index],
            "parse_plan_result(#{index}: {text:?}, {kind:?})"
        );
    }

    // ---------------------------------------------------------- prompts
    for (index, case) in prompt_cases.iter().enumerate() {
        let prompt = build_prompt(
            case.kind,
            case.subject,
            Path::new(case.worktree),
            case.base,
            case.candidate,
            &bundle_for(case),
            case.context,
        )
        .expect("prompt builds");
        assert_eq!(
            Value::String(prompt),
            expected["prompts"][index],
            "build_prompt({}, {})",
            case.kind,
            case.subject
        );
    }
    for (index, case) in plan_prompt_cases.iter().enumerate() {
        let prompt = build_plan_prompt(
            case.kind,
            case.subject,
            Path::new(case.target),
            case.head,
            Path::new(case.context),
            case.note,
        )
        .expect("plan prompt builds");
        assert_eq!(
            Value::String(prompt),
            expected["plan_prompts"][index],
            "build_plan_prompt({}, {})",
            case.kind,
            case.subject
        );
    }

    // ---------------------------------------------------------- tree and bundle
    for (index, tree) in trees.iter().enumerate() {
        assert_eq!(
            Value::String(tree_fingerprint(&repo)),
            expected["trees"][index]["fingerprint"],
            "tree_fingerprint (case {index})"
        );
        let bundle = write_diff_bundle(
            &repo,
            &base,
            &tree.task_dir,
            tree.candidate.as_deref(),
            tree.include_untracked,
        )
        .expect("bundle writes");
        let mut files = serde_json::Map::new();
        for path in [
            Some(bundle.code_diff.clone()),
            Some(bundle.lock_diff.clone()),
            Some(bundle.stat.clone()),
            bundle.untracked.clone(),
        ]
        .into_iter()
        .flatten()
        {
            let text = fs::read_to_string(&path).expect("bundle file readable");
            let name = path
                .file_name()
                .expect("file name")
                .to_string_lossy()
                .into_owned();
            files.insert(
                name,
                json!({"text": text, "lines": text.matches('\n').count()}),
            );
        }
        assert_eq!(
            Value::Object(files),
            expected["trees"][index]["files"],
            "write_diff_bundle file contents (case {index})"
        );
        let mut summarized = serde_json::Map::new();
        for (key, value) in bundle.to_json().as_object().expect("bundle object") {
            let value = match value {
                Value::String(text) => Value::String(
                    Path::new(text)
                        .file_name()
                        .expect("file name")
                        .to_string_lossy()
                        .into_owned(),
                ),
                other => other.clone(),
            };
            summarized.insert(key.clone(), value);
        }
        assert_eq!(
            Value::Object(summarized),
            expected["trees"][index]["bundle"],
            "write_diff_bundle dict (case {index})"
        );
    }

    println!(
        "matched CPython task_protocol on {} redactions, {} field names, {} labels, {} slugs, \
         {} results, {} plans, {} prompts, {} Git bundles and the repository helpers",
        redact_corpus().len(),
        secret_corpus().len(),
        label_corpus().len(),
        slug_corpus().len(),
        result_corpus().len(),
        plan_corpus().len(),
        prompt_cases.len() + plan_prompt_cases.len(),
        trees.len()
    );
}

/// Deterministic generator so the fuzz corpus is identical on every run.
struct Fuzz(u64);

impl Fuzz {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

/// Fragments that separate Rust's regex semantics from Python's: combining
/// marks and join controls (`\w`), `\x1c`-`\x1f` (`\s`), and the four characters
/// Python's `(?i)` folds onto ASCII letters.
const FUZZ_ATOMS: &[&str] = &[
    "token",
    "TOKEN",
    "api_key",
    "api-key",
    "Api.Key",
    "password",
    "passwd",
    "secret",
    "credential",
    "signature",
    "private_key",
    "access-key",
    "authorization",
    "Authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "Set-Cookie",
    "Basic",
    "Bearer",
    "bearer",
    "x-amz-",
    "sig",
    "auth",
    "=",
    ":",
    " = ",
    ": ",
    "\"",
    "'",
    "?",
    "&",
    "#",
    ";",
    ",",
    "@",
    "://",
    "https",
    "git+ssh",
    "user:pw",
    "abc123",
    "\n",
    "\r",
    "\t",
    " ",
    "\u{1c}",
    "\u{1f}",
    "\u{85}",
    "\u{a0}",
    "\u{301}",
    "\u{200d}",
    "\u{b2}",
    "\u{bd}",
    "\u{17f}",
    "\u{212a}",
    "\u{130}",
    "\u{3000}",
    "_",
    "-",
    ".",
    "/",
    "é",
    "ß",
    "x",
    "Z",
    "9",
    "tok\u{212a}en",
    "pa\u{17f}\u{17f}word",
];

/// Fixed cases found by the reviewer, then 30,000 generated inputs.
fn fuzz_corpus() -> Vec<String> {
    let mut inputs: Vec<String> = vec![
        "\u{301}token=abc",
        "x\u{200d}Bearer abc",
        "\u{b2}token=abc",
        "token=abc\u{1f}def",
        "https://u\u{1f}p@h",
        "Bearer abc\u{1c}def",
        "\u{bd}password: x",
        "tok\u{212a}en=s",
        "pa\u{17f}\u{17f}word=s",
        "a\u{301}Bearer zz",
        "AUTHORIZATION: Basic Zm9v",
        "\u{660}token=x",
        "\u{301}secret: \"q\"",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let fixed = inputs.len();
    let mut fuzz = Fuzz(0x5eed_0001);
    while inputs.len() < fixed + 30_000 {
        let parts = 1 + fuzz.below(9);
        let mut text = String::new();
        for _ in 0..parts {
            text.push_str(FUZZ_ATOMS[fuzz.below(FUZZ_ATOMS.len())]);
        }
        inputs.push(text);
    }
    inputs
}

#[test]
fn redaction_fuzz_matches_cpython() {
    let inputs = fuzz_corpus();
    assert!(
        inputs.len() >= 30_000,
        "the corpus needs at least 30,000 inputs, got {}",
        inputs.len()
    );

    // `redact_output` also walks containers and secret-named fields, so the job
    // sends three nested shapes plus the plain strings.
    let mut nested = Vec::new();
    for (index, text) in inputs.iter().enumerate() {
        if index % 97 != 0 {
            continue;
        }
        nested.push(json!({"fuzzed": text}));
        nested.push(json!([text, 3, null]));
        nested.push(json!({
            "token": text,
            "nested": {"registryCredential": text, "keep": index},
        }));
    }

    let job = json!({
        "redact": inputs,
        "redact_output": nested,
        "secret": inputs,
        "labels": [],
        "slugs": [],
        "results": [],
        "plans": [],
        "prompts": [],
        "plan_prompts": [],
    });
    let Some(expected) = python_output(&job) else {
        return;
    };

    for key in ["redact", "secret"] {
        assert_eq!(
            expected[key].as_array().expect("array").len(),
            inputs.len(),
            "python answered every {key} input"
        );
    }
    assert_eq!(
        expected["redact_output"].as_array().expect("array").len(),
        nested.len(),
        "python answered every nested value"
    );

    let mut mismatches: Vec<String> = Vec::new();
    let mut count = 0usize;
    let mut record = |message: String| -> () {
        count += 1;
        if mismatches.len() < 8 {
            mismatches.push(message);
        }
    };
    for (index, text) in inputs.iter().enumerate() {
        let redacted = redact_text(text);
        if Value::String(redacted.clone()) != expected["redact"][index] {
            record(format!(
                "redact_text({text:?}) = {redacted:?}, python = {}",
                expected["redact"][index]
            ));
        }
        let secret = is_secret_field_name(text);
        if Value::Bool(secret) != expected["secret"][index] {
            record(format!(
                "is_secret_field_name({text:?}) = {secret}, python = {}",
                expected["secret"][index]
            ));
        }
    }
    for (index, value) in nested.iter().enumerate() {
        let ours = redact_output(value);
        if ours != expected["redact_output"][index] {
            record(format!(
                "redact_output({value}) = {ours}, python = {}",
                expected["redact_output"][index]
            ));
        }
    }

    assert_eq!(
        count,
        0,
        "{} mismatches over {} inputs and {} nested values:\n{}",
        count,
        inputs.len(),
        nested.len(),
        mismatches.join("\n")
    );
    println!(
        "redaction fuzz matched CPython on {} inputs and {} nested values",
        inputs.len(),
        nested.len()
    );
}
