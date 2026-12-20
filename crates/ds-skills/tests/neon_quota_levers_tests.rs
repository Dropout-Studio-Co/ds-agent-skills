//! End-to-end checks for the contract-7 quota levers: Round 3+ reactive
//! rounds, the Low-tier `brief-low.json` starting plan (including raised-from-Low),
//! the Conductor-verified `polish-nits` carry, the contract bump and docs.
//! Every case drives the real `ds-skills` binary against temporary git repos.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

static COUNTER: AtomicU64 = AtomicU64::new(0);
static SESSION: AtomicU64 = AtomicU64::new(0);

struct Temp {
    path: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Self {
        let path = env::temp_dir().join(format!(
            "ds-skills-levers-{}-{tag}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn late_plan_sha(evid: &Path) -> String {
    let log = fs::read_to_string(evid.join("gates.log")).expect("gates log");
    let value: Value = serde_json::from_str(log.lines().next().expect("row")).expect("json");
    value["file_sha256"].as_str().unwrap().to_string()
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

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
}

fn sha_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sha_file(path: &Path) -> String {
    sha_bytes(&fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display())))
}

fn run_command(
    program: &str,
    args: &[&str],
    cwd: &Path,
    envs: &[(&str, &str)],
) -> (i32, String, String) {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd);
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("run {program} {args:?}: {error}"));
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn git_raw(repo: &Path, args: &[&str], date: Option<&str>) -> std::process::Output {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("GIT_CONFIG_SYSTEM");
    if let Some(date) = date {
        command
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date);
    }
    command.output().expect("run git")
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = git_raw(repo, args, None);
    assert!(
        output.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn commit(repo: &Path, files: &[(&str, &str)], date: &str, message: &str) -> String {
    for (path, content) in files {
        let target = repo.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("parent dirs");
        }
        fs::write(&target, content).expect("write file");
    }
    git(repo, &["add", "-A"]);
    let output = git_raw(
        repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
        Some(date),
    );
    assert!(
        output.status.success(),
        "git commit: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    git(repo, &["rev-parse", "HEAD"])
}

struct Repo {
    repo: PathBuf,
}

impl Repo {
    fn new(temp: &Temp, name: &str) -> Self {
        let origin = temp.join(&format!("{name}-origin.git"));
        let repo = temp.join(name);
        let status = Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&origin)
            .status()
            .expect("git init bare");
        assert!(status.success());
        fs::create_dir_all(&repo).expect("repo dir");
        assert!(
            Command::new("git")
                .args(["init", "-q", "-b", "main"])
                .arg(&repo)
                .status()
                .expect("git init")
                .success()
        );
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        commit(
            &repo,
            &[("src/base.txt", "base\n")],
            "2026-10-01T00:00:00Z",
            "base",
        );
        git(&repo, &["push", "-q", "origin", "main"]);
        git(&repo, &["remote", "set-head", "origin", "main"]);
        Self { repo }
    }

    fn feature_commit(&self, files: &[(&str, &str)], date: &str, message: &str) -> String {
        commit(&self.repo, files, date, message)
    }

    fn merge_base(&self, key: &str) -> String {
        git(&self.repo, &["merge-base", "origin/main", key])
    }

    fn diff_sha(&self, base_sha: &str, key: &str) -> String {
        let output = git_raw(
            &self.repo,
            &["diff", "--no-color", "--full-index", base_sha, key],
            None,
        );
        assert!(output.status.success());
        sha_bytes(&output.stdout)
    }

    fn bound_fields(&self, key: &str) -> (String, String, String) {
        let base_sha = self.merge_base(key);
        let diff_sha = self.diff_sha(&base_sha, key);
        ("origin/main".to_string(), base_sha, diff_sha)
    }
}

struct GateRoute {
    route: String,
    model: String,
    driver_kind: String,
    efforts: BTreeMap<String, String>,
}

struct Routes {
    plan: GateRoute,
    review: GateRoute,
    security: GateRoute,
}

impl Routes {
    fn load() -> Self {
        let cfg: Value = serde_json::from_str(
            &fs::read_to_string(skill_dir().join("routing.json")).expect("routing.json"),
        )
        .expect("routing json");
        let route_for = |gate: &str| -> GateRoute {
            let spec = match &cfg["gates"][gate] {
                Value::Array(items) => items[0].clone(),
                other => other.clone(),
            };
            let route = spec["route"].as_str().expect("route").to_string();
            let entry = &cfg["routes"][&route];
            let model = entry["model"]
                .as_str()
                .or_else(|| entry["model_id"].as_str())
                .expect("model")
                .to_string();
            let driver_kind = entry["driver_kind"].as_str().expect("driver").to_string();
            let efforts = spec["efforts"]
                .as_object()
                .expect("efforts")
                .iter()
                .map(|(tier, effort)| (tier.clone(), effort.as_str().expect("effort").to_string()))
                .collect();
            GateRoute {
                route,
                model,
                driver_kind,
                efforts,
            }
        };
        Self {
            plan: route_for("plan"),
            review: route_for("review"),
            security: route_for("security"),
        }
    }

    fn route(&self, gate: &str) -> &GateRoute {
        match gate {
            "plan" => &self.plan,
            "review" => &self.review,
            "security" => &self.security,
            other => panic!("unexpected gate {other}"),
        }
    }
}

fn append_json(path: &Path, value: &Value) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open log");
    writeln!(file, "{}", serde_json::to_string(value).expect("json")).expect("write log");
}

fn next_session() -> String {
    format!("child-{}", SESSION.fetch_add(1, Ordering::Relaxed) + 1)
}

fn write_json(path: &Path, value: &Value) -> String {
    fs::write(
        path,
        format!("{}\n", serde_json::to_string(value).expect("json")),
    )
    .expect("write json");
    sha_file(path)
}

#[allow(clippy::too_many_arguments)]
fn gate_row(
    repo: Option<&Repo>,
    evid: &Path,
    routes: &Routes,
    gate: &str,
    tier: &str,
    key: &str,
    status: &str,
    verdict: &str,
    findings: &Value,
    ts: &str,
    facts_sha: Option<&str>,
) -> Value {
    let route = routes.route(gate);
    let effort = route
        .efforts
        .get(tier)
        .or_else(|| route.efforts.get("medium"))
        .unwrap_or_else(|| panic!("no effort for {gate} {tier}"));
    let file_name = format!("{gate}-{key}.json");
    let document = if gate == "plan" {
        json!({
            "structured_output": {
                "gate": "plan",
                "tier": tier,
                "acceptance_criteria": ["a"],
                "design": "d",
                "files": ["src/a.txt"],
                "tests": ["t"],
                "risks": [],
                "rollback": "r"
            }
        })
    } else {
        json!({
            "structured_output": {
                "gate": gate,
                "head_sha": key,
                "verdict": verdict,
                "summary": "ok",
                "findings": findings
            }
        })
    };
    let file_sha = write_json(&evid.join(&file_name), &document);
    let (base_ref, base_sha, diff_sha) = match repo {
        Some(repo) if gate != "plan" => repo.bound_fields(key),
        _ => (String::new(), String::new(), String::new()),
    };
    let row = json!({
        "ts": ts,
        "engine": "t3-delegate",
        "provenance_mode": "t3-verified",
        "gate": gate,
        "tier": tier,
        "round": 1,
        "key": key,
        "base_ref": base_ref,
        "base_sha": base_sha,
        "diff_sha256": diff_sha,
        "head_sha": key,
        "facts_sha256": facts_sha.unwrap_or(""),
        "route": route.route,
        "model": route.model,
        "effort": effort,
        "session_id": next_session(),
        "parent_thread_id": "parent-1",
        "account": "acct-1",
        "driver_kind": route.driver_kind,
        "input_tokens": 0,
        "output_tokens": 0,
        "cost_usd": 0,
        "verdict": verdict,
        "status": status,
        "reason": "",
        "file": file_name,
        "file_sha256": file_sha
    });
    append_json(&evid.join("gates.log"), &row);
    row
}

fn impl_row(
    evid: &Path,
    step: &str,
    status: &str,
    plan_sha: &str,
    ts: &str,
    files: &[&str],
) -> Value {
    let row = json!({
        "ts": ts,
        "step": step,
        "round": 1,
        "plan_sha256": plan_sha,
        "tier": "low",
        "route": "deepseek",
        "model": "deepseek-v4.1-flash",
        "effort": "high",
        "status": status,
        "reason": "",
        "session_id": next_session(),
        "files": files,
        "input_tokens": 0,
        "output_tokens": 0,
        "cost_usd": 0
    });
    append_json(&evid.join("impl.log"), &row);
    row
}

fn low_brief(evid: &Path, facts_sha: &str, ts: &str, files: &[&str]) -> String {
    let brief = json!({
        "structured_output": {
            "gate": "plan",
            "tier": "low",
            "acceptance_criteria": ["a"],
            "design": "d",
            "files": files,
            "tests": ["t"],
            "risks": [],
            "rollback": "r"
        },
        "facts_sha256": facts_sha,
        "ts": ts
    });
    write_json(&evid.join("brief-low.json"), &brief)
}

fn premerge_evidence(
    repo: &Path,
    evid: &Path,
    key: &str,
    tier: &str,
    base: &str,
    mode: &str,
) -> (i32, String) {
    let skill = skill_dir();
    let args = [
        "premerge",
        "--skill-dir",
        skill.to_str().unwrap(),
        "evidence",
        evid.to_str().unwrap(),
        key,
        tier,
        base,
        mode,
    ];
    let (code, stdout, stderr) = run_command(binary(), &args, repo, &[]);
    (code, format!("{stdout}{stderr}"))
}

fn passes(code: i32, output: &str) -> bool {
    code == 0 && !output.contains("FAIL ")
}

fn setup_evid(temp: &Temp, name: &str) -> PathBuf {
    let evid = temp.join(name);
    fs::create_dir_all(&evid).expect("evid dir");
    fs::write(evid.join("facts.md"), "facts\n").expect("facts");
    evid
}

fn standard_plan_review(
    repo: &Repo,
    evid: &Path,
    routes: &Routes,
    tier: &str,
    g: &str,
    review_findings: &Value,
) -> String {
    let facts_sha = sha_file(&evid.join("facts.md"));
    let plan = gate_row(
        Some(repo),
        evid,
        routes,
        "plan",
        tier,
        &facts_sha,
        "ok",
        "pass",
        &json!([]),
        "2026-11-02T00:00:00Z",
        Some(&facts_sha),
    );
    let plan_sha = plan["file_sha256"].as_str().unwrap().to_string();
    impl_row(
        evid,
        "main",
        "done",
        &plan_sha,
        "2026-11-02T12:00:00Z",
        &["src/a.txt"],
    );
    gate_row(
        Some(repo),
        evid,
        routes,
        "review",
        tier,
        g,
        "ok",
        "pass",
        review_findings,
        "2026-11-04T00:00:00Z",
        None,
    );
    if tier == "high" {
        gate_row(
            Some(repo),
            evid,
            routes,
            "security",
            "high",
            g,
            "ok",
            "pass",
            &json!([]),
            "2026-11-04T01:00:00Z",
            None,
        );
    }
    plan_sha
}

fn write_polish_file(evid: &Path, h: &str, g: &str) {
    fs::write(
        evid.join(format!("polish-nits-{h}.md")),
        format!("Base-Gate-Head: {g}\nHead: {h}\nChecks: cargo test\nNits-Verified: all fixed\n"),
    )
    .expect("polish file");
}

fn nit_finding(location: &str) -> Value {
    json!([{
        "severity": "nit",
        "location": location,
        "failure_scenario": "s",
        "evidence": "e"
    }])
}

#[test]
fn contract_is_seven_and_reference_documents_it() {
    let (code, stdout, _) = run_command(binary(), &["--contract"], &repo_root(), &[]);
    assert_eq!(code, 0);
    assert_eq!(stdout.trim(), "7");
    let reference = fs::read_to_string(skill_dir().join("reference.md")).expect("reference");
    for needle in [
        "over 15 files, 400 changed lines, or 1 package",
        "round 3+",
        "brief-low.json",
        "polish-nits",
        "contract 7",
    ] {
        assert!(
            reference.contains(needle),
            "reference.md missing {needle:?}"
        );
    }
    let script =
        fs::read_to_string(skill_dir().join("scripts/ds-skills.sh")).expect("ds-skills.sh");
    assert!(script.contains("-lt 7"));
    assert!(script.contains("older than contract 7"));
    let temp = Temp::new("contract");
    let old = temp.join("old");
    fs::write(&old, "#!/bin/sh\necho 6\n").expect("old");
    let output = Command::new("chmod")
        .args(["+x", old.to_str().unwrap()])
        .status()
        .expect("chmod");
    assert!(output.success());
    let command = format!(
        ". {}/scripts/ds-skills.sh; ds_skills --contract",
        skill_dir().to_str().unwrap()
    );
    let (code, _, stderr) = run_command(
        "bash",
        &["-c", &command],
        &repo_root(),
        &[("DS_SKILLS_BIN", old.to_str().unwrap())],
    );
    assert_eq!(code, 127);
    assert!(stderr.contains("older than contract 7"), "{stderr}");
}

#[test]
fn docs_document_context_discipline_and_repeat_nit_promotion() {
    let skill = fs::read_to_string(skill_dir().join("SKILL.md")).expect("SKILL.md");
    assert!(skill.len() <= 25600, "SKILL.md is {} bytes", skill.len());
    for needle in [
        "fresh thread",
        "/compact",
        "findings.jsonl",
        ">= 3",
        "polish-nits",
        "brief-low.json",
        "round 3+",
    ] {
        assert!(skill.contains(needle), "SKILL.md missing {needle:?}");
    }
}

#[test]
fn reactive_round_two_stays_medium_and_round_three_is_reactive() {
    let temp = Temp::new("reactive");
    let evid = setup_evid(&temp, "evid");
    let routes = Routes::load();
    append_json(
        &evid.join("gates.log"),
        &json!({"gate": "plan", "status": "ok", "verdict": "pass"}),
    );
    append_json(
        &evid.join("gates.log"),
        &json!({"gate": "review", "status": "ok", "verdict": "fail"}),
    );
    let skill = skill_dir();
    let packet_effort = |evid: &Path, high: &str| -> String {
        let args = [
            "gate",
            "--skill-dir",
            skill.to_str().unwrap(),
            "packet-effort",
            evid.to_str().unwrap(),
            "review",
            "medium",
            "false",
            high,
        ];
        let (code, stdout, stderr) = run_command(binary(), &args, &temp.path, &[]);
        assert_eq!(code, 0, "{stderr}");
        stdout.trim().to_string()
    };
    assert_eq!(packet_effort(&evid, ""), "medium");
    assert_eq!(packet_effort(&evid, "diff-large"), "high (diff-large)");
    append_json(
        &evid.join("gates.log"),
        &json!({"gate": "review", "status": "ok", "verdict": "pass"}),
    );
    assert_eq!(packet_effort(&evid, ""), "high (reactive-round)");

    // Premerge parity: a medium round 2 after one fail passes; round 3 at
    // medium is refused and high passes.
    let repo = Repo::new(&temp, "repo");
    let head = repo.feature_commit(
        &[("src/a.txt", "change\n")],
        "2026-11-04T00:00:00Z",
        "feature",
    );
    let make = |name: &str| -> (PathBuf, String) {
        let evid = setup_evid(&temp, name);
        let facts_sha = sha_file(&evid.join("facts.md"));
        let plan = gate_row(
            Some(&repo),
            &evid,
            &routes,
            "plan",
            "medium",
            &facts_sha,
            "ok",
            "pass",
            &json!([]),
            "2026-11-02T00:00:00Z",
            Some(&facts_sha),
        );
        gate_row(
            Some(&repo),
            &evid,
            &routes,
            "review",
            "medium",
            &head,
            "ok",
            "fail",
            &json!([]),
            "2026-11-05T00:00:00Z",
            None,
        );
        impl_row(
            &evid,
            "main",
            "done",
            plan["file_sha256"].as_str().unwrap(),
            "2026-11-03T00:00:00Z",
            &["src/a.txt"],
        );
        (evid, head.clone())
    };
    let (round2, head) = make("r2");
    gate_row(
        Some(&repo),
        &round2,
        &routes,
        "review",
        "medium",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-06T00:00:00Z",
        None,
    );
    let (code, output) = premerge_evidence(&repo.repo, &round2, &head, "medium", "main", "repo");
    assert!(passes(code, &output), "round 2 medium: {output}");

    let (round3, head) = make("r3");
    gate_row(
        Some(&repo),
        &round3,
        &routes,
        "review",
        "medium",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-06T00:00:00Z",
        None,
    );
    gate_row(
        Some(&repo),
        &round3,
        &routes,
        "review",
        "medium",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-07T00:00:00Z",
        None,
    );
    let (code, output) = premerge_evidence(&repo.repo, &round3, &head, "medium", "main", "repo");
    assert!(!passes(code, &output), "round 3 medium: {output}");
    assert!(output.contains("reactive effort"), "{output}");

    let (round3_high, head) = make("r3h");
    gate_row(
        Some(&repo),
        &round3_high,
        &routes,
        "review",
        "medium",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-06T00:00:00Z",
        None,
    );
    let route = routes.route("review");
    let row = json!({
        "ts": "2026-11-07T00:00:00Z", "engine": "t3-delegate", "provenance_mode": "t3-verified",
        "gate": "review", "tier": "medium", "round": 3, "key": head,
        "base_ref": "origin/main", "base_sha": repo.merge_base(&head),
        "diff_sha256": repo.diff_sha(&repo.merge_base(&head), &head), "head_sha": head,
        "facts_sha256": "", "route": route.route, "model": route.model,
        "effort": "high", "session_id": next_session(), "parent_thread_id": "parent-1",
        "account": "acct-1", "driver_kind": route.driver_kind,
        "input_tokens": 0, "output_tokens": 0, "cost_usd": 0,
        "verdict": "pass", "status": "ok", "reason": "",
        "file": format!("review-{head}.json"),
        "file_sha256": sha_file(&round3_high.join(format!("review-{head}.json"))),
        "effort_triggers": ["reactive-round"]
    });
    append_json(&round3_high.join("gates.log"), &row);
    let (code, output) =
        premerge_evidence(&repo.repo, &round3_high, &head, "medium", "main", "repo");
    assert!(passes(code, &output), "round 3 high: {output}");
}

#[test]
fn low_brief_plan_lookup_and_premerge_happy_path() {
    let temp = Temp::new("low-brief");
    let repo = Repo::new(&temp, "repo");
    let head = repo.feature_commit(&[("src/a.txt", "low\n")], "2026-11-04T00:00:00Z", "feature");
    let evid = setup_evid(&temp, "evid");
    let facts_sha = sha_file(&evid.join("facts.md"));
    let brief_sha = low_brief(&evid, &facts_sha, "2026-11-02T00:00:00Z", &["src/a.txt"]);
    impl_row(
        &evid,
        "step-1",
        "done",
        &brief_sha,
        "2026-11-03T00:00:00Z",
        &["src/a.txt"],
    );
    let routes = Routes::load();
    gate_row(
        Some(&repo),
        &evid,
        &routes,
        "review",
        "low",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-05T00:00:00Z",
        None,
    );

    let skill = skill_dir();
    let plan_args = [
        "implement",
        "--skill-dir",
        skill.to_str().unwrap(),
        "plan",
        evid.to_str().unwrap(),
        "step-1",
        "low",
    ];
    let (code, stdout, stderr) = run_command(binary(), &plan_args, &repo.repo, &[]);
    assert_eq!(code, 0, "{stderr}");
    let columns: Vec<&str> = stdout.trim().split('\t').collect();
    assert_eq!(columns.len(), 4, "{stdout}");
    assert_eq!(columns[1], brief_sha);
    assert_eq!(columns[2], "2");
    assert_eq!(columns[3], "1");
    let (code, _, _) = run_command(
        binary(),
        &[
            "implement",
            "--skill-dir",
            skill.to_str().unwrap(),
            "plan",
            evid.to_str().unwrap(),
            "step-1",
            "medium",
        ],
        &repo.repo,
        &[],
    );
    assert_eq!(code, 1, "medium must never use brief-low.json");

    let (code, output) = premerge_evidence(&repo.repo, &evid, &head, "low", "main", "repo");
    assert!(passes(code, &output), "{output}");
    assert!(
        output.contains("PASS low-tier conductor brief ok (brief-low.json)"),
        "{output}"
    );
    assert!(
        output.contains("PASS facts.md matches brief-low.json facts_sha256"),
        "{output}"
    );
    assert!(!output.contains("not written by gate.sh"), "{output}");

    let run = |evid: &Path| premerge_evidence(&repo.repo, evid, &head, "low", "main", "repo");
    // Missing plan row on a non-low tier always fails closed.
    let (code, output) = premerge_evidence(&repo.repo, &evid, &head, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("FAIL no logged plan row"), "{output}");

    // A tampered ok plan row never falls back to brief-low.json.
    let tampered = setup_evid(&temp, "tampered");
    let t_facts = sha_file(&tampered.join("facts.md"));
    low_brief(&tampered, &t_facts, "2026-11-02T00:00:00Z", &["src/a.txt"]);
    append_json(
        &tampered.join("gates.log"),
        &json!({"gate": "plan", "status": "ok", "verdict": "pass", "key": "k", "file": "plan-k.json", "file_sha256": "00"}),
    );
    let (code, output) = run(&tampered);
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("plan provenance"), "{output}");

    // Latest done row must match the brief sha256.
    let mismatch = setup_evid(&temp, "mismatch");
    let m_facts = sha_file(&mismatch.join("facts.md"));
    low_brief(&mismatch, &m_facts, "2026-11-02T00:00:00Z", &["src/a.txt"]);
    impl_row(
        &mismatch,
        "main",
        "done",
        &"b".repeat(64),
        "2026-11-03T00:00:00Z",
        &["src/a.txt"],
    );
    gate_row(
        Some(&repo),
        &mismatch,
        &routes,
        "review",
        "low",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-05T00:00:00Z",
        None,
    );
    let (code, output) = run(&mismatch);
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("does not match brief-low.json"), "{output}");

    // Invalid brief fields fail closed.
    for (tag, mutate) in [
        ("open-questions", 0u8),
        ("agent-config", 1),
        ("lockfile", 2),
        ("facts", 3),
    ] {
        let evid_bad = setup_evid(&temp, tag);
        let f_sha = sha_file(&evid_bad.join("facts.md"));
        let mut plan = json!({
            "gate": "plan", "tier": "low", "acceptance_criteria": ["a"], "design": "d",
            "files": ["src/a.txt"], "tests": ["t"], "risks": [], "rollback": "r"
        });
        match mutate {
            0 => plan["open_questions"] = json!(["q"]),
            1 => plan["files"] = json!(["AGENTS.md"]),
            2 => plan["files"] = json!(["package-lock.json"]),
            _ => {
                fs::write(evid_bad.join("facts.md"), "changed\n").expect("facts");
            }
        }
        let brief = json!({
            "structured_output": plan,
            "facts_sha256": f_sha,
            "ts": "2026-11-02T00:00:00Z"
        });
        write_json(&evid_bad.join("brief-low.json"), &brief);
        let (code, output) = premerge_evidence(&repo.repo, &evid_bad, &head, "low", "main", "repo");
        assert!(!passes(code, &output), "{tag}: {output}");
        assert!(output.contains("FAIL"), "{tag}: {output}");
    }
}

#[test]
fn raised_from_low_accepts_brief_low_and_low_review_or_refusal() {
    let temp = Temp::new("raised");
    let repo = Repo::new(&temp, "repo");
    let head = repo.feature_commit(
        &[("src/a.txt", "raised\n")],
        "2026-11-01T00:00:00Z",
        "feature",
    );
    let routes = Routes::load();
    let build = |evid: &Path, low_review: &str| {
        fs::write(evid.join("facts.md"), "facts\n").expect("facts");
        let facts_sha = sha_file(&evid.join("facts.md"));
        let brief_sha = low_brief(evid, &facts_sha, "2026-10-30T00:00:00Z", &["src/a.txt"]);
        impl_row(
            evid,
            "main",
            "done",
            &brief_sha,
            "2026-11-02T00:00:00Z",
            &["src/a.txt"],
        );
        match low_review {
            "review" => {
                gate_row(
                    Some(&repo),
                    evid,
                    &routes,
                    "review",
                    "low",
                    &head,
                    "ok",
                    "pass",
                    &json!([]),
                    "2026-11-03T00:00:00Z",
                    None,
                );
            }
            "refusal" => {
                let row = json!({
                    "ts": "2026-11-03T00:00:00Z", "engine": "t3-delegate", "provenance_mode": "",
                    "gate": "review", "tier": "low", "round": 1, "key": head,
                    "base_ref": "", "base_sha": "", "diff_sha256": "", "head_sha": head,
                    "facts_sha256": "", "route": "", "model": "", "effort": "",
                    "session_id": next_session(), "parent_thread_id": "parent-1", "account": "",
                    "driver_kind": "", "input_tokens": 0, "output_tokens": 0, "cost_usd": 0,
                    "verdict": "", "status": "invalid",
                    "reason": "agent config changed: tier must be at least medium",
                    "file": "", "file_sha256": ""
                });
                append_json(&evid.join("gates.log"), &row);
            }
            _ => {}
        }
        gate_row(
            Some(&repo),
            evid,
            &routes,
            "plan",
            "medium",
            &facts_sha,
            "ok",
            "pass",
            &json!([]),
            "2026-11-05T00:00:00Z",
            Some(&facts_sha),
        );
        gate_row(
            Some(&repo),
            evid,
            &routes,
            "review",
            "medium",
            &head,
            "ok",
            "pass",
            &json!([]),
            "2026-11-10T00:00:00Z",
            None,
        );
        facts_sha
    };
    let evid = setup_evid(&temp, "low-review");
    build(&evid, "review");
    let (code, output) = premerge_evidence(&repo.repo, &evid, &head, "medium", "main", "repo");
    assert!(passes(code, &output), "{output}");
    assert!(output.contains("raised from Low"), "{output}");

    let refusal = setup_evid(&temp, "refusal");
    build(&refusal, "refusal");
    let (code, output) = premerge_evidence(&repo.repo, &refusal, &head, "medium", "main", "repo");
    assert!(passes(code, &output), "{output}");
    assert!(output.contains("raised from Low"), "{output}");

    let no_review = setup_evid(&temp, "no-review");
    build(&no_review, "none");
    let (code, output) = premerge_evidence(&repo.repo, &no_review, &head, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("code before plan"), "{output}");

    // A low plan row alongside brief-low.json disqualifies the brief path.
    let with_low_plan = setup_evid(&temp, "with-low-plan");
    let facts_sha = build(&with_low_plan, "review");
    let mut log = fs::read_to_string(with_low_plan.join("gates.log")).expect("gates log");
    let bare_low = json!({
        "ts": "2026-10-30T00:00:00Z", "gate": "plan", "status": "ok", "verdict": "pass",
        "tier": "low", "key": facts_sha, "file": "", "file_sha256": "",
        "engine": "", "provenance_mode": "", "route": "", "model": "", "account": ""
    });
    log.push_str(&format!(
        "{}\n",
        serde_json::to_string(&bare_low).expect("json")
    ));
    fs::write(with_low_plan.join("gates.log"), log).expect("rewrite log");
    let (code, output) =
        premerge_evidence(&repo.repo, &with_low_plan, &head, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
}

#[test]
fn polish_nits_carry_happy_path_and_fail_closed_boundaries() {
    let temp = Temp::new("polish");
    let repo = Repo::new(&temp, "repo");
    let g = repo.feature_commit(&[("src/a.txt", "v1\n")], "2026-11-03T00:00:00Z", "gated");
    let h = repo.feature_commit(&[("src/a.txt", "v2\n")], "2026-11-07T00:00:00Z", "polish");
    let routes = Routes::load();
    let nit = json!([{
        "severity": "nit",
        "location": "src/a.txt:1",
        "failure_scenario": "s",
        "evidence": "e"
    }]);
    let setup =
        |name: &str, review_findings: &Value, tier: &str, polish_files: &[&str]| -> PathBuf {
            let evid = setup_evid(&temp, name);
            let facts_sha = sha_file(&evid.join("facts.md"));
            let plan = gate_row(
                Some(&repo),
                &evid,
                &routes,
                "plan",
                tier,
                &facts_sha,
                "ok",
                "pass",
                &json!([]),
                "2026-11-02T00:00:00Z",
                Some(&facts_sha),
            );
            let plan_sha = plan["file_sha256"].as_str().unwrap().to_string();
            impl_row(
                &evid,
                "main",
                "done",
                &plan_sha,
                "2026-11-02T12:00:00Z",
                &["src/a.txt"],
            );
            gate_row(
                Some(&repo),
                &evid,
                &routes,
                "review",
                tier,
                &g,
                "ok",
                "pass",
                review_findings,
                "2026-11-04T00:00:00Z",
                None,
            );
            if tier == "high" {
                gate_row(
                    Some(&repo),
                    &evid,
                    &routes,
                    "security",
                    "high",
                    &g,
                    "ok",
                    "pass",
                    &json!([]),
                    "2026-11-04T01:00:00Z",
                    None,
                );
            }
            impl_row(
                &evid,
                "polish-nits",
                "done",
                &plan_sha,
                "2026-11-08T00:00:00Z",
                polish_files,
            );
            let file = evid.join(format!("polish-nits-{h}.md"));
            fs::write(
                &file,
                format!(
                    "Base-Gate-Head: {g}\nHead: {h}\nChecks: cargo test\nNits-Verified: all fixed\n"
                ),
            )
            .expect("polish file");
            evid
        };
    let evid = setup("happy", &nit, "medium", &["src/a.txt"]);
    let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "medium", "main", "repo");
    assert!(passes(code, &output), "{output}");
    assert!(
        output.contains(&format!("CARRY review {g} -> {h} (polish-nits)")),
        "{output}"
    );
    let log = fs::read_to_string(evid.join("gates.log")).expect("log");
    assert!(log.contains("\"status\": \"carry\""), "{log}");
    assert!(
        log.contains(&format!("\"reason\": \"carried from {g} (polish-nits)\"")),
        "{log}"
    );
    let carries = log
        .lines()
        .filter(|line| line.contains("\"status\": \"carry\""))
        .count();
    assert_eq!(carries, 1);
    let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "medium", "main", "repo");
    assert!(passes(code, &output), "retry: {output}");
    let log = fs::read_to_string(evid.join("gates.log")).expect("log");
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("\"status\": \"carry\""))
            .count(),
        1,
        "carry is idempotent on retry"
    );

    // High tier with zero security nits carries too.
    let high_ok = setup("high-ok", &nit, "high", &["src/a.txt"]);
    let (code, output) = premerge_evidence(&repo.repo, &high_ok, &h, "high", "main", "repo");
    assert!(passes(code, &output), "{output}");
    assert!(output.contains("(polish-nits)"), "{output}");

    let assert_refused = |name: &str, evid: &Path, tier: &str, needle: &str| {
        let (code, output) = premerge_evidence(&repo.repo, evid, &h, tier, "main", "repo");
        assert!(!passes(code, &output), "{name}: {output}");
        assert!(
            output.contains("polish-nits carry refused"),
            "{name}: {output}"
        );
        assert!(output.contains(needle), "{name}: {output}");
    };

    // Review with zero nits cannot justify a polish carry.
    let no_nit = setup("no-nit", &json!([]), "medium", &["src/a.txt"]);
    assert_refused("no nit", &no_nit, "medium", "no nit finding");

    // High security nits always force a re-gate.
    let high_nits = setup_evid(&temp, "high-security-nit");
    let facts_sha = sha_file(&high_nits.join("facts.md"));
    let plan = gate_row(
        Some(&repo),
        &high_nits,
        &routes,
        "plan",
        "high",
        &facts_sha,
        "ok",
        "pass",
        &json!([]),
        "2026-11-02T00:00:00Z",
        Some(&facts_sha),
    );
    let plan_sha = plan["file_sha256"].as_str().unwrap().to_string();
    impl_row(
        &high_nits,
        "main",
        "done",
        &plan_sha,
        "2026-11-02T12:00:00Z",
        &["src/a.txt"],
    );
    gate_row(
        Some(&repo),
        &high_nits,
        &routes,
        "review",
        "high",
        &g,
        "ok",
        "pass",
        &nit,
        "2026-11-04T00:00:00Z",
        None,
    );
    gate_row(
        Some(&repo),
        &high_nits,
        &routes,
        "security",
        "high",
        &g,
        "ok",
        "pass",
        &nit,
        "2026-11-04T01:00:00Z",
        None,
    );
    impl_row(
        &high_nits,
        "polish-nits",
        "done",
        &plan_sha,
        "2026-11-08T00:00:00Z",
        &["src/a.txt"],
    );
    fs::write(
        high_nits.join(format!("polish-nits-{h}.md")),
        format!("Base-Gate-Head: {g}\nHead: {h}\nChecks: test\nNits-Verified: fixed\n"),
    )
    .expect("polish file");
    assert_refused("security nit", &high_nits, "high", "security at");

    // A polish file missing Nits-Verified or with a wrong base is refused.
    let bad_file = setup("bad-file", &nit, "medium", &["src/a.txt"]);
    fs::write(
        bad_file.join(format!("polish-nits-{h}.md")),
        format!("Base-Gate-Head: {g}\nHead: {h}\nChecks: test\n"),
    )
    .expect("polish file");
    assert_refused("missing nits", &bad_file, "medium", "Nits-Verified");
    let bad_base = setup("bad-base", &nit, "medium", &["src/a.txt"]);
    fs::write(
        bad_base.join(format!("polish-nits-{h}.md")),
        format!("Base-Gate-Head: {h}\nHead: {h}\nChecks: test\nNits-Verified: fixed\n"),
    )
    .expect("polish file");
    assert_refused("same head", &bad_base, "medium", "equals Head");

    // A symlink polish file is refused.
    let link = setup("symlink", &nit, "medium", &["src/a.txt"]);
    let real = link.join("real-polish.md");
    fs::rename(link.join(format!("polish-nits-{h}.md")), &real).expect("rename");
    std::os::unix::fs::symlink(&real, link.join(format!("polish-nits-{h}.md"))).expect("symlink");
    assert_refused("symlink", &link, "medium", "regular file");

    // Missing polish row, non-polish row after the gate, and a diff file
    // outside impl_polish_files are each refused.
    let no_row = setup("no-row", &nit, "medium", &["src/a.txt"]);
    let log_path = no_row.join("impl.log");
    let filtered: String = fs::read_to_string(&log_path)
        .expect("impl log")
        .lines()
        .filter(|line| !line.contains("\"step\":\"polish-nits\""))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&log_path, filtered).expect("impl log");
    assert_refused(
        "no polish row",
        &no_row,
        "medium",
        "no polish-nits done row",
    );

    let late = setup("late", &nit, "medium", &["src/a.txt"]);
    let plan_sha = late_plan_sha(&late);
    impl_row(
        &late,
        "fix",
        "done",
        &plan_sha,
        "2026-11-09T00:00:00Z",
        &["src/a.txt"],
    );
    assert_refused(
        "non-polish after gate",
        &late,
        "medium",
        "non-polish-nits done row",
    );

    let missing_file = setup("missing-file", &nit, "medium", &[]);
    assert_refused(
        "not in impl polish files",
        &missing_file,
        "medium",
        "was not changed by a polish-nits row",
    );

    // A file outside the gated diff and nit locations is refused.
    let outside_repo = Repo::new(&temp, "outside");
    let g2 = outside_repo.feature_commit(&[("src/a.txt", "v1\n")], "2026-11-03T00:00:00Z", "g");
    let h2 = outside_repo.feature_commit(
        &[("src/a.txt", "v2\n"), ("src/new.txt", "new\n")],
        "2026-11-07T00:00:00Z",
        "h",
    );
    let evid2 = setup_evid(&temp, "outside");
    let f2 = sha_file(&evid2.join("facts.md"));
    let plan2 = gate_row(
        Some(&outside_repo),
        &evid2,
        &routes,
        "plan",
        "medium",
        &f2,
        "ok",
        "pass",
        &json!([]),
        "2026-11-02T00:00:00Z",
        Some(&f2),
    );
    let p2 = plan2["file_sha256"].as_str().unwrap().to_string();
    impl_row(
        &evid2,
        "main",
        "done",
        &p2,
        "2026-11-02T12:00:00Z",
        &["src/a.txt"],
    );
    gate_row(
        Some(&outside_repo),
        &evid2,
        &routes,
        "review",
        "medium",
        &g2,
        "ok",
        "pass",
        &nit,
        "2026-11-04T00:00:00Z",
        None,
    );
    impl_row(
        &evid2,
        "polish-nits",
        "done",
        &p2,
        "2026-11-08T00:00:00Z",
        &["src/a.txt", "src/new.txt"],
    );
    fs::write(
        evid2.join(format!("polish-nits-{h2}.md")),
        format!("Base-Gate-Head: {g2}\nHead: {h2}\nChecks: test\nNits-Verified: fixed\n"),
    )
    .expect("polish file");
    let (code, output) =
        premerge_evidence(&outside_repo.repo, &evid2, &h2, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("polish-nits carry refused"), "{output}");
    assert!(output.contains("outside the gated diff"), "{output}");

    // Lockfiles are always refused.
    let lock_repo = Repo::new(&temp, "lock");
    let lock_g = lock_repo.feature_commit(
        &[("bun.lock", "lock-v1\n"), ("src/a.txt", "v1\n")],
        "2026-11-03T00:00:00Z",
        "g",
    );
    let lock_h =
        lock_repo.feature_commit(&[("bun.lock", "lock-v2\n")], "2026-11-07T00:00:00Z", "h");
    let evid = setup_evid(&temp, "lock-medium");
    let plan_sha = standard_plan_review(
        &lock_repo,
        &evid,
        &routes,
        "medium",
        &lock_g,
        &nit_finding("src/a.txt:1"),
    );
    impl_row(
        &evid,
        "polish-nits",
        "done",
        &plan_sha,
        "2026-11-08T00:00:00Z",
        &["bun.lock"],
    );
    write_polish_file(&evid, &lock_h, &lock_g);
    let (code, output) =
        premerge_evidence(&lock_repo.repo, &evid, &lock_h, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("polish-nits carry refused"), "{output}");
    assert!(output.contains("bun.lock is a lockfile"), "{output}");
}

#[test]
fn polish_nits_carry_blocks_renames_package_manifests_and_bad_keys() {
    let temp = Temp::new("polish-rename");
    let routes = Routes::load();

    // A lockfile renamed onto a nit-location path is refused: `--no-renames`
    // exposes the deleted lockfile path.
    let repo = Repo::new(&temp, "rename-lock");
    let g = repo.feature_commit(
        &[("bun.lock", "lock-content\n"), ("src/a.txt", "v1\n")],
        "2026-11-03T00:00:00Z",
        "g",
    );
    fs::remove_file(repo.repo.join("bun.lock")).expect("remove lock");
    fs::create_dir_all(repo.repo.join("src")).expect("src");
    let h = repo.feature_commit(
        &[("src/new.txt", "lock-content\n")],
        "2026-11-07T00:00:00Z",
        "h",
    );
    let evid = setup_evid(&temp, "rename-lock-evid");
    let plan_sha = standard_plan_review(
        &repo,
        &evid,
        &routes,
        "medium",
        &g,
        &nit_finding("src/new.txt:1"),
    );
    impl_row(
        &evid,
        "polish-nits",
        "done",
        &plan_sha,
        "2026-11-08T00:00:00Z",
        &["src/new.txt", "bun.lock"],
    );
    write_polish_file(&evid, &h, &g);
    let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("polish-nits carry refused"), "{output}");
    assert!(output.contains("bun.lock is a lockfile"), "{output}");

    // An out-of-scope base file renamed onto a nit-location path is refused.
    let repo = Repo::new(&temp, "rename-outside");
    let g = repo.feature_commit(&[("src/a.txt", "v1\n")], "2026-11-03T00:00:00Z", "g");
    fs::remove_file(repo.repo.join("src/base.txt")).expect("remove base file");
    let h = repo.feature_commit(&[("src/out.txt", "base\n")], "2026-11-07T00:00:00Z", "h");
    let evid = setup_evid(&temp, "rename-outside-evid");
    let plan_sha = standard_plan_review(
        &repo,
        &evid,
        &routes,
        "medium",
        &g,
        &nit_finding("src/out.txt:1"),
    );
    impl_row(
        &evid,
        "polish-nits",
        "done",
        &plan_sha,
        "2026-11-08T00:00:00Z",
        &["src/out.txt", "src/base.txt"],
    );
    write_polish_file(&evid, &h, &g);
    let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("polish-nits carry refused"), "{output}");
    assert!(
        output.contains("src/base.txt is outside the gated diff"),
        "{output}"
    );

    // A package manifest change is refused even without a lockfile change.
    let repo = Repo::new(&temp, "manifest");
    let g = repo.feature_commit(
        &[
            ("package.json", "{\"name\":\"a\"}\n"),
            ("src/a.txt", "v1\n"),
        ],
        "2026-11-03T00:00:00Z",
        "g",
    );
    let h = repo.feature_commit(
        &[("package.json", "{\"name\":\"b\"}\n")],
        "2026-11-07T00:00:00Z",
        "h",
    );
    let evid = setup_evid(&temp, "manifest-evid");
    let plan_sha = standard_plan_review(
        &repo,
        &evid,
        &routes,
        "medium",
        &g,
        &nit_finding("package.json:1"),
    );
    impl_row(
        &evid,
        "polish-nits",
        "done",
        &plan_sha,
        "2026-11-08T00:00:00Z",
        &["package.json"],
    );
    write_polish_file(&evid, &h, &g);
    let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("polish-nits carry refused"), "{output}");
    assert!(
        output.contains("package.json is a package manifest"),
        "{output}"
    );

    // A non-hex or flag-like HEAD key is refused before touching the polish path.
    let repo = Repo::new(&temp, "badkey");
    let g = repo.feature_commit(&[("src/a.txt", "v1\n")], "2026-11-03T00:00:00Z", "g");
    let _h = repo.feature_commit(&[("src/a.txt", "v2\n")], "2026-11-07T00:00:00Z", "h");
    let evid = setup_evid(&temp, "badkey-evid");
    let _ = standard_plan_review(
        &repo,
        &evid,
        &routes,
        "medium",
        &g,
        &nit_finding("src/a.txt:1"),
    );
    let upper = "A".repeat(40);
    for bad_key in ["--no-renames", upper.as_str()] {
        write_polish_file(&evid, bad_key, &g);
        let (code, output) =
            premerge_evidence(&repo.repo, &evid, bad_key, "medium", "main", "repo");
        assert!(!passes(code, &output), "{bad_key}: {output}");
        assert!(
            output.contains("polish-nits carry refused"),
            "{bad_key}: {output}"
        );
        assert!(
            output.contains("40-character lowercase hex commit"),
            "{bad_key}: {output}"
        );
    }
}

#[test]
fn polish_nits_carry_requires_every_post_g_row_and_all_gates_clean() {
    let temp = Temp::new("polish-strict");
    let routes = Routes::load();

    // One matching and one mismatched post-G polish row: refused.
    let repo = Repo::new(&temp, "rows");
    let g = repo.feature_commit(&[("src/a.txt", "v1\n")], "2026-11-03T00:00:00Z", "g");
    let h = repo.feature_commit(&[("src/a.txt", "v2\n")], "2026-11-07T00:00:00Z", "h");
    let evid = setup_evid(&temp, "rows-evid");
    let plan_sha = standard_plan_review(
        &repo,
        &evid,
        &routes,
        "medium",
        &g,
        &nit_finding("src/a.txt:1"),
    );
    impl_row(
        &evid,
        "polish-nits",
        "done",
        &plan_sha,
        "2026-11-08T00:00:00Z",
        &["src/a.txt"],
    );
    impl_row(
        &evid,
        "polish-nits",
        "done",
        &"b".repeat(64),
        "2026-11-08T01:00:00Z",
        &["src/a.txt"],
    );
    write_polish_file(&evid, &h, &g);
    let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("polish-nits carry refused"), "{output}");
    assert!(
        output.contains("does not match the active plan"),
        "{output}"
    );

    // High tier: a prior review fail on gdiff(H) refuses the carry for both
    // review and security and appends zero carry rows.
    let repo = Repo::new(&temp, "high-partial");
    let g = repo.feature_commit(&[("src/a.txt", "v1\n")], "2026-11-03T00:00:00Z", "g");
    let h = repo.feature_commit(&[("src/a.txt", "v2\n")], "2026-11-07T00:00:00Z", "h");
    let empty = git_raw(
        &repo.repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "same-diff",
        ],
        Some("2026-11-07T01:00:00Z"),
    );
    assert!(empty.status.success(), "empty commit");
    let x = git(&repo.repo, &["rev-parse", "HEAD"]);
    let evid = setup_evid(&temp, "high-evid");
    let plan_sha = standard_plan_review(
        &repo,
        &evid,
        &routes,
        "high",
        &g,
        &nit_finding("src/a.txt:1"),
    );
    impl_row(
        &evid,
        "polish-nits",
        "done",
        &plan_sha,
        "2026-11-08T00:00:00Z",
        &["src/a.txt"],
    );
    write_polish_file(&evid, &h, &g);
    gate_row(
        Some(&repo),
        &evid,
        &routes,
        "review",
        "high",
        &x,
        "ok",
        "fail",
        &json!([]),
        "2026-11-06T00:00:00Z",
        None,
    );
    let carries_before = fs::read_to_string(evid.join("gates.log"))
        .expect("gates log")
        .lines()
        .filter(|line| line.contains("\"status\": \"carry\""))
        .count();
    let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "high", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(!output.contains("CARRY review"), "{output}");
    assert!(!output.contains("CARRY security"), "{output}");
    let carries_after = fs::read_to_string(evid.join("gates.log"))
        .expect("gates log")
        .lines()
        .filter(|line| line.contains("\"status\": \"carry\""))
        .count();
    assert_eq!(carries_before, carries_after, "zero carry rows appended");
}

#[test]
fn polish_nits_carry_blocks_github_on_medium_case_insensitively() {
    let temp = Temp::new("github-medium");
    let routes = Routes::load();
    for (name, path) in [
        ("lower", ".github/workflows/ci.yml"),
        ("mixed", ".GitHub/workflows/ci.yml"),
    ] {
        let repo = Repo::new(&temp, name);
        let g = repo.feature_commit(
            &[(path, "on: push\n"), ("src/a.txt", "v1\n")],
            "2026-11-03T00:00:00Z",
            "g",
        );
        let h = repo.feature_commit(&[(path, "on: pull_request\n")], "2026-11-07T00:00:00Z", "h");
        let evid = setup_evid(&temp, &format!("{name}-evid"));
        let plan_sha = standard_plan_review(
            &repo,
            &evid,
            &routes,
            "medium",
            &g,
            &nit_finding(&format!("{path}:1")),
        );
        impl_row(
            &evid,
            "polish-nits",
            "done",
            &plan_sha,
            "2026-11-08T00:00:00Z",
            &[path],
        );
        write_polish_file(&evid, &h, &g);
        let (code, output) = premerge_evidence(&repo.repo, &evid, &h, "medium", "main", "repo");
        assert!(!passes(code, &output), "{name}: {output}");
        assert!(
            output.contains("polish-nits carry refused"),
            "{name}: {output}"
        );
        assert!(
            output.contains("is agent config or .github/ on the medium tier"),
            "{name}: {output}"
        );
    }
}

#[test]
fn raised_from_low_requires_a_pre_raise_done_row_bound_to_brief() {
    let temp = Temp::new("raised-no-done");
    let repo = Repo::new(&temp, "repo");
    let head = repo.feature_commit(
        &[("src/a.txt", "raised\n")],
        "2026-11-01T00:00:00Z",
        "feature",
    );
    let routes = Routes::load();
    let evid = setup_evid(&temp, "evid");
    let facts_sha = sha_file(&evid.join("facts.md"));
    low_brief(&evid, &facts_sha, "2026-10-30T00:00:00Z", &["src/a.txt"]);
    gate_row(
        Some(&repo),
        &evid,
        &routes,
        "review",
        "low",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-02T00:00:00Z",
        None,
    );
    gate_row(
        Some(&repo),
        &evid,
        &routes,
        "plan",
        "medium",
        &facts_sha,
        "ok",
        "pass",
        &json!([]),
        "2026-11-05T00:00:00Z",
        Some(&facts_sha),
    );
    gate_row(
        Some(&repo),
        &evid,
        &routes,
        "review",
        "medium",
        &head,
        "ok",
        "pass",
        &json!([]),
        "2026-11-10T00:00:00Z",
        None,
    );
    let (code, output) = premerge_evidence(&repo.repo, &evid, &head, "medium", "main", "repo");
    assert!(!passes(code, &output), "{output}");
    assert!(output.contains("code before plan"), "{output}");
}
