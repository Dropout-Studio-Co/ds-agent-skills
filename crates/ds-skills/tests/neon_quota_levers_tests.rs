use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TP: &str = "2026-11-02T00:00:00Z";
const TI: &str = "2026-11-02T12:00:00Z";
const TR: &str = "2026-11-04T00:00:00Z";
const TS: &str = "2026-11-04T01:00:00Z";
const TL: &str = "2026-11-08T00:00:00Z";
const D3: &str = "2026-11-03T00:00:00Z";
const D5: &str = "2026-11-05T00:00:00Z";
const D6: &str = "2026-11-06T00:00:00Z";
const D7: &str = "2026-11-07T00:00:00Z";
const D10: &str = "2026-11-10T00:00:00Z";
const R0: &str = "2026-10-30T00:00:00Z";
const R1: &str = "2026-11-01T00:00:00Z";
const S: &str = "src/a.txt";
const M: &str = "medium";
const L: &str = "low";
const H: &str = "high";
const G: &str = "gates.log";

static COUNTER: AtomicU64 = AtomicU64::new(0);
static SESSION: AtomicU64 = AtomicU64::new(0);

macro_rules! has {
    ($s:expr,$n:expr) => {
        assert!($s.contains($n), "{}: missing {:?}", $s, $n)
    };
}
macro_rules! nhas {
    ($s:expr,$n:expr) => {
        assert!(!$s.contains($n), "{}: unexpected {:?}", $s, $n)
    };
}
macro_rules! gr {
    ($a:expr,$b:expr,$c:expr,$d:expr,$e:expr,$f:expr,$g:expr,$h:expr,$i:expr,$j:expr) => {
        grow($a, $b, $c, $d, $e, ($f, $g, $h, $i, $j))
    };
}
fn gp(e: Env, v: &Path, t: &str, f: &str, s: &str) -> Value {
    let j = json!([]);
    gr!(Some(e.repo), v, "plan", t, f, "ok", "pass", &j, s, Some(f))
}
fn grv(e: Env, v: &Path, t: &str, k: &str, f: &Value, s: &str) -> Value {
    gr!(Some(e.repo), v, "review", t, k, "ok", "pass", f, s, None)
}
fn grf(e: Env, v: &Path, t: &str, k: &str, s: &str) -> Value {
    let j = json!([]);
    gr!(Some(e.repo), v, "review", t, k, "ok", "fail", &j, s, None)
}
fn gsc(e: Env, v: &Path, k: &str, f: &Value, s: &str) -> Value {
    gr!(Some(e.repo), v, "security", H, k, "ok", "pass", f, s, None)
}
macro_rules! std {
    ($e:expr,$v:expr,$t:expr,$g:expr,$f:expr) => {{
        let f = $e.facts($v);
        let s = psha(&gp($e, $v, $t, &f, TP));
        ir($v, "main", "done", &s, TI, &[S]);
        grv($e, $v, $t, $g, $f, TR);
        if $t == H {
            gsc($e, $v, $g, &json!([]), TS);
        }
        s
    }};
}
macro_rules! po {
    ($e:expr,$n:expr,$t:expr,$g:expr,$h:expr,$f:expr,$fs:expr) => {{
        let v = $e.evid($n);
        let s = std!($e, &v, $t, $g, $f);
        ir(&v, "polish-nits", "done", &s, TL, $fs);
        wpf(&v, $h, $g);
        v
    }};
}
macro_rules! ps {
    ($e:expr,$v:expr,$k:expr,$t:expr) => {{
        let (c, o) = $e.pre($v, $k, $t);
        assert!(passes(c, &o), "{o}");
        o
    }};
}
macro_rules! rj {
    ($e:expr,$v:expr,$k:expr,$t:expr) => {{
        let (c, o) = $e.pre($v, $k, $t);
        assert!(!passes(c, &o), "{o}");
        o
    }};
}
macro_rules! xr {
    ($e:expr,$v:expr,$k:expr,$t:expr,$nd:expr) => {{
        let (c, o) = $e.pre($v, $k, $t);
        assert!(!passes(c, &o), "{o}");
        assert!(o.contains("polish-nits carry refused"), "{o}");
        assert!(o.contains($nd), "{o}");
        o
    }};
}
macro_rules! px {
    ($e:expr,$n:expr,$t:expr,$g:expr,$h:expr,$f:expr,$fs:expr,$nd:expr) => {{
        let v = po!($e, $n, $t, $g, $h, $f, $fs);
        xr!($e, &v, $h, $t, $nd);
    }};
}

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
        fs::create_dir_all(&path).unwrap();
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

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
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
    command.output().unwrap()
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
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&target, content).unwrap();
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
        Self::with_base(temp, name, &[("src/base.txt", "base\n")])
    }
    fn with_base(temp: &Temp, name: &str, files: &[(&str, &str)]) -> Self {
        let origin = temp.join(&format!("{name}-origin.git"));
        let repo = temp.join(name);
        git(
            &temp.path,
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        commit(&repo, files, "2026-10-01T00:00:00Z", "base");
        git(&repo, &["push", "-q", "origin", "main"]);
        git(&repo, &["remote", "set-head", "origin", "main"]);
        Self { repo }
    }
    fn fc(&self, files: &[(&str, &str)], date: &str, message: &str) -> String {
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

fn worktree_path(temp: &Temp, tag: &str) -> PathBuf {
    temp.join(&format!(
        "wt-{tag}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

fn branch_commit(
    temp: &Temp,
    repo: &Repo,
    branch: &str,
    start: &str,
    files: &[(&str, &str)],
    date: &str,
    message: &str,
) -> String {
    let wt = worktree_path(temp, branch);
    git(
        &repo.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            wt.to_str().unwrap(),
            start,
        ],
    );
    let sha = commit(&wt, files, date, message);
    git(&repo.repo, &["worktree", "remove", wt.to_str().unwrap()]);
    sha
}

fn branch_merge(
    temp: &Temp,
    repo: &Repo,
    branch: &str,
    start: &str,
    other: &str,
    date: &str,
    message: &str,
) -> String {
    let wt = worktree_path(temp, branch);
    git(
        &repo.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            wt.to_str().unwrap(),
            start,
        ],
    );
    let args = [
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@example.com",
        "-c",
        "commit.gpgsign=false",
        "merge",
        "--no-ff",
        "-m",
        message,
        other,
    ];
    let out = git_raw(&wt, &args, Some(date));
    assert!(
        out.status.success(),
        "git merge: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let sha = git(&wt, &["rev-parse", "HEAD"]);
    git(&repo.repo, &["worktree", "remove", wt.to_str().unwrap()]);
    sha
}

fn push_origin_main(repo: &Repo, rev: &str) -> String {
    git(
        &repo.repo,
        &["push", "-q", "origin", &format!("{rev}:main")],
    );
    git(&repo.repo, &["fetch", "-q", "origin"]);
    git(&repo.repo, &["rev-parse", "origin/main"])
}

fn advance_origin_main(
    temp: &Temp,
    repo: &Repo,
    tag: &str,
    files: &[(&str, &str)],
    date: &str,
    message: &str,
) -> String {
    let wt = worktree_path(temp, tag);
    let start = git(&repo.repo, &["rev-parse", "origin/main"]);
    git(
        &repo.repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            wt.to_str().unwrap(),
            &start,
        ],
    );
    let sha = commit(&wt, files, date, message);
    git(&wt, &["push", "-q", "origin", "HEAD:main"]);
    git(&repo.repo, &["fetch", "-q", "origin"]);
    git(&repo.repo, &["worktree", "remove", wt.to_str().unwrap()]);
    assert_eq!(git(&repo.repo, &["rev-parse", "origin/main"]), sha);
    sha
}

fn advance_origin_merge(
    temp: &Temp,
    repo: &Repo,
    tag: &str,
    main_files: &[(&str, &str)],
    side_files: &[(&str, &str)],
    dates: (&str, &str, &str),
) -> String {
    let start = git(&repo.repo, &["rev-parse", "origin/main"]);
    let side = branch_commit(
        temp,
        repo,
        &format!("{tag}-side-branch"),
        &start,
        side_files,
        dates.0,
        "side",
    );
    let main = branch_commit(
        temp,
        repo,
        &format!("{tag}-main-branch"),
        &start,
        main_files,
        dates.1,
        "main",
    );
    let merged = branch_merge(
        temp,
        repo,
        &format!("{tag}-merged-branch"),
        &main,
        &side,
        dates.2,
        "merge side",
    );
    let tip = push_origin_main(repo, &merged);
    assert_eq!(tip, merged);
    merged
}

fn merge_at(repo: &Path, other: &str, strategy: &[&str], date: &str, message: &str) -> String {
    let mut args = vec![
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@example.com",
        "-c",
        "commit.gpgsign=false",
        "merge",
        "--no-ff",
    ];
    args.extend_from_slice(strategy);
    args.extend_from_slice(&["-m", message, other]);
    let out = git_raw(repo, &args, Some(date));
    assert!(
        out.status.success(),
        "git merge: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    git(repo, &["rev-parse", "HEAD"])
}

fn merge_with_edits(
    repo: &Path,
    other: &str,
    date: &str,
    message: &str,
    edits: &[(&str, &str)],
) -> String {
    let args = [
        "-c",
        "user.name=T",
        "-c",
        "user.email=t@example.com",
        "-c",
        "commit.gpgsign=false",
        "merge",
        "--no-commit",
        "--no-ff",
        other,
    ];
    let out = git_raw(repo, &args, Some(date));
    let code = out.status.code().unwrap_or(-1);
    assert!(
        code == 0 || code == 1,
        "git merge --no-commit: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for (path, content) in edits {
        let target = repo.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&target, content).unwrap();
    }
    git(repo, &["add", "-A"]);
    let out = git_raw(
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
        out.status.success(),
        "git commit merge: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    git(repo, &["rev-parse", "HEAD"])
}

fn rinfo(gate: &str, tier: &str) -> (String, String, String, String) {
    let text = fs::read_to_string(skill_dir().join("routing.json")).unwrap();
    let cfg: Value = serde_json::from_str(&text).unwrap();
    let spec = match &cfg["gates"][gate] {
        Value::Array(items) => items[0].clone(),
        other => other.clone(),
    };
    let route = spec["route"].as_str().unwrap().to_string();
    let entry = &cfg["routes"][&route];
    let model = entry["model"]
        .as_str()
        .or(entry["model_id"].as_str())
        .unwrap()
        .to_string();
    let driver = entry["driver_kind"].as_str().unwrap().to_string();
    let effort = spec["efforts"][tier]
        .as_str()
        .or(spec["efforts"][M].as_str())
        .unwrap()
        .to_string();
    (route, model, driver, effort)
}

fn aj(path: &Path, value: &Value) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{}", serde_json::to_string(value).unwrap()).unwrap();
}

fn next_session() -> String {
    format!("child-{}", SESSION.fetch_add(1, Ordering::Relaxed) + 1)
}

fn wj(path: &Path, value: &Value) -> String {
    fs::write(path, format!("{}\n", serde_json::to_string(value).unwrap())).unwrap();
    sha_file(path)
}

fn psha(value: &Value) -> String {
    value["file_sha256"].as_str().unwrap().to_string()
}

type Rst<'a> = (&'a str, &'a str, &'a Value, &'a str, Option<&'a str>);
fn gb(r: Option<&Repo>, v: &Path, g: &str, t: &str, k: &str, a: Rst) -> Value {
    let (st, vd, f, ts, fa) = a;
    let (route, model, driver, effort) = rinfo(g, t);
    let file_name = format!("{g}-{k}.json");
    let document = if g == "plan" {
        json!({"structured_output": {"gate": "plan", "tier": t, "acceptance_criteria": ["a"], "design": "d", "files": [S], "tests": ["t"], "risks": [], "rollback": "r"}})
    } else {
        json!({"structured_output": {"gate": g, "head_sha": k, "verdict": vd, "summary": "ok", "findings": f}})
    };
    let file_sha = wj(&v.join(&file_name), &document);
    let (base_ref, base_sha, diff_sha) = match r {
        Some(repo) if g != "plan" => repo.bound_fields(k),
        _ => (String::new(), String::new(), String::new()),
    };
    json!({"ts": ts, "engine": "t3-delegate", "provenance_mode": "t3-verified", "gate": g, "tier": t, "round": 1, "key": k, "base_ref": base_ref, "base_sha": base_sha, "diff_sha256": diff_sha, "head_sha": k, "facts_sha256": fa.unwrap_or(""), "route": route, "model": model, "effort": effort, "session_id": next_session(), "parent_thread_id": "parent-1", "account": "acct-1", "driver_kind": driver, "input_tokens": 0, "output_tokens": 0, "cost_usd": 0, "verdict": vd, "status": st, "reason": "", "file": file_name, "file_sha256": file_sha})
}
fn grow(r: Option<&Repo>, v: &Path, g: &str, t: &str, k: &str, a: Rst) -> Value {
    let row = gb(r, v, g, t, k, a);
    aj(&v.join(G), &row);
    row
}

fn high_row(e: &Env, v: &Path, t: &str, k: &str, f: &Value, s: &str) -> Value {
    let a = ("ok", "pass", f, s, None);
    let mut row = gb(Some(e.repo), v, "review", t, k, a);
    row["round"] = json!(3);
    row["effort"] = json!("high");
    row["effort_triggers"] = json!(["reactive-round"]);
    aj(&v.join(G), &row);
    row
}

fn ir(evid: &Path, step: &str, status: &str, plan_sha: &str, ts: &str, files: &[&str]) -> Value {
    let row = json!({"ts": ts, "step": step, "round": 1, "plan_sha256": plan_sha, "tier": L, "route": "deepseek", "model": "deepseek-v4.1-flash", "effort": "high", "status": status, "reason": "", "session_id": next_session(), "files": files, "input_tokens": 0, "output_tokens": 0, "cost_usd": 0});
    aj(&evid.join("impl.log"), &row);
    row
}

fn low_brief(evid: &Path, facts_sha: &str, ts: &str, files: &[&str]) -> String {
    let brief = json!({"structured_output": {"gate": "plan", "tier": L, "acceptance_criteria": ["a"], "design": "d", "files": files, "tests": ["t"], "risks": [], "rollback": "r"}, "facts_sha256": facts_sha, "ts": ts});
    wj(&evid.join("brief-low.json"), &brief)
}

fn passes(code: i32, output: &str) -> bool {
    code == 0 && !output.contains("FAIL ")
}

fn wpf(evid: &Path, h: &str, g: &str) {
    fs::write(
        evid.join(format!("polish-nits-{h}.md")),
        format!("Base-Gate-Head: {g}\nHead: {h}\nChecks: cargo test\nNits-Verified: all fixed\n"),
    )
    .unwrap();
}

fn nf(location: &str) -> Value {
    json!([{"severity": "nit", "location": location, "failure_scenario": "s", "evidence": "e"}])
}

fn gated(
    temp: &Temp,
    name: &str,
    g_files: &[(&str, &str)],
    h_files: &[(&str, &str)],
) -> (Repo, String, String) {
    let repo = Repo::new(temp, name);
    let g = commit(&repo.repo, g_files, D3, "g");
    let h = commit(&repo.repo, h_files, D7, "h");
    (repo, g, h)
}

#[derive(Clone, Copy)]
struct Env<'a> {
    temp: &'a Temp,
    repo: &'a Repo,
}

impl<'a> Env<'a> {
    fn new(temp: &'a Temp, repo: &'a Repo) -> Self {
        Self { temp, repo }
    }
    fn evid(&self, name: &str) -> PathBuf {
        let evid = self.temp.join(name);
        fs::create_dir_all(&evid).unwrap();
        fs::write(evid.join("facts.md"), "facts\n").unwrap();
        evid
    }
    fn facts(&self, evid: &Path) -> String {
        sha_file(&evid.join("facts.md"))
    }
    fn pre(&self, evid: &Path, key: &str, tier: &str) -> (i32, String) {
        let skill = skill_dir();
        let (code, stdout, stderr) = run_command(
            binary(),
            &[
                "premerge",
                "--skill-dir",
                skill.to_str().unwrap(),
                "evidence",
                evid.to_str().unwrap(),
                key,
                tier,
                "main",
                "repo",
            ],
            &self.repo.repo,
            &[],
        );
        (code, format!("{stdout}{stderr}"))
    }
}

#[test]
fn contract_is_eight_and_reference_documents_it() {
    let (code, stdout, _) = run_command(binary(), &["--contract"], &repo_root(), &[]);
    assert_eq!(code, 0);
    assert_eq!(stdout.trim(), "8");
    let reference = fs::read_to_string(skill_dir().join("reference.md")).unwrap();
    for needle in [
        "over 15 files, 400 changed lines, or 1 package",
        "round 3+",
        "brief-low.json",
        "polish-nits",
        "contract 8",
    ] {
        assert!(
            reference.contains(needle),
            "reference.md missing {needle:?}"
        );
    }
    let script = fs::read_to_string(skill_dir().join("scripts/ds-skills.sh")).unwrap();
    assert!(script.contains("-lt 8"));
    assert!(script.contains("older than contract 8"));
    let temp = Temp::new("contract");
    let old = temp.join("old");
    fs::write(&old, "#!/bin/sh\necho 6\n").unwrap();
    let output = Command::new("chmod")
        .args(["+x", old.to_str().unwrap()])
        .status()
        .unwrap();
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
    assert!(stderr.contains("older than contract 8"), "{stderr}");
}

#[test]
fn docs_document_context_discipline_and_repeat_nit_promotion() {
    let skill = fs::read_to_string(skill_dir().join("SKILL.md")).unwrap();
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
    let repo = Repo::new(&temp, "repo");
    let e = Env::new(&temp, &repo);
    let ev = e.evid("evid");
    aj(
        &ev.join(G),
        &json!({"gate": "plan", "status": "ok", "verdict": "pass"}),
    );
    aj(
        &ev.join(G),
        &json!({"gate": "review", "status": "ok", "verdict": "fail"}),
    );
    let skill = skill_dir();
    let pe = |ev: &Path, high: &str| -> String {
        let args = [
            "gate",
            "--skill-dir",
            skill.to_str().unwrap(),
            "packet-effort",
            ev.to_str().unwrap(),
            "review",
            M,
            "false",
            high,
        ];
        let (code, stdout, stderr) = run_command(binary(), &args, &temp.path, &[]);
        assert_eq!(code, 0, "{stderr}");
        stdout.trim().to_string()
    };
    assert_eq!(pe(&ev, ""), M);
    assert_eq!(pe(&ev, "diff-large"), "high (diff-large)");
    aj(
        &ev.join(G),
        &json!({"gate": "review", "status": "ok", "verdict": "pass"}),
    );
    assert_eq!(pe(&ev, ""), "high (reactive-round)");
    let head = repo.fc(&[(S, "change\n")], TR, "feature");
    let make = |name: &str| -> (PathBuf, String) {
        let v = e.evid(name);
        let f = e.facts(&v);
        let sha = psha(&gp(e, &v, M, &f, TP));
        grf(e, &v, M, &head, D5);
        ir(&v, "main", "done", &sha, D3, &[S]);
        (v, head.clone())
    };
    let (r2, head) = make("r2");
    grv(e, &r2, M, &head, &json!([]), D6);
    ps!(e, &r2, &head, M);
    let (r3, head) = make("r3");
    grv(e, &r3, M, &head, &json!([]), D6);
    grv(e, &r3, M, &head, &json!([]), D7);
    let o = rj!(e, &r3, &head, M);
    has!(o, "reactive effort");
    let (r3h, head) = make("r3h");
    grv(e, &r3h, M, &head, &json!([]), D6);
    high_row(&e, &r3h, M, &head, &json!([]), D7);
    ps!(e, &r3h, &head, M);
}

#[test]
fn low_brief_plan_lookup_and_premerge_happy_path() {
    let temp = Temp::new("low-brief");
    let repo = Repo::new(&temp, "repo");
    let head = repo.fc(&[(S, "low\n")], TR, "feature");
    let e = Env::new(&temp, &repo);
    let v = e.evid("evid");
    let f = e.facts(&v);
    let bs = low_brief(&v, &f, TP, &[S]);
    ir(&v, "step-1", "done", &bs, D3, &[S]);
    grv(e, &v, L, &head, &json!([]), D5);
    let plan = |tier: &str| {
        let s = skill_dir();
        let args = [
            "implement",
            "--skill-dir",
            s.to_str().unwrap(),
            "plan",
            v.to_str().unwrap(),
            "step-1",
            tier,
        ];
        run_command(binary(), &args, &repo.repo, &[])
    };
    let (code, stdout, stderr) = plan(L);
    assert_eq!(code, 0, "{stderr}");
    let columns: Vec<&str> = stdout.trim().split('\t').collect();
    assert_eq!(columns.len(), 4, "{stdout}");
    assert_eq!(columns[1], bs);
    assert_eq!(columns[2], "2");
    assert_eq!(columns[3], "1");
    let (code, _, _) = plan(M);
    assert_eq!(code, 1, "medium must never use brief-low.json");
    let out = ps!(e, &v, &head, L);
    has!(out, "PASS low-tier conductor brief ok (brief-low.json)");
    has!(out, "PASS facts.md matches brief-low.json facts_sha256");
    nhas!(out, "not written by gate.sh");
    let o = rj!(e, &v, &head, M);
    has!(o, "FAIL no logged plan row");
    let tampered = e.evid("tampered");
    let tf = e.facts(&tampered);
    low_brief(&tampered, &tf, TP, &[S]);
    aj(
        &tampered.join(G),
        &json!({"gate": "plan", "status": "ok", "verdict": "pass", "key": "k", "file": "plan-k.json", "file_sha256": "00"}),
    );
    let o = rj!(e, &tampered, &head, L);
    has!(o, "plan provenance");
    let mismatch = e.evid("mismatch");
    let mf = e.facts(&mismatch);
    low_brief(&mismatch, &mf, TP, &[S]);
    ir(&mismatch, "main", "done", &"b".repeat(64), D3, &[S]);
    grv(e, &mismatch, L, &head, &json!([]), D5);
    let o = rj!(e, &mismatch, &head, L);
    has!(o, "does not match brief-low.json");
    for (tag, mutate) in [
        ("open-questions", 0u8),
        ("agent-config", 1),
        ("lockfile", 2),
        ("facts", 3),
    ] {
        let bad = e.evid(tag);
        let f_sha = e.facts(&bad);
        let mut plan = json!({"gate": "plan", "tier": L, "acceptance_criteria": ["a"], "design": "d", "files": [S], "tests": ["t"], "risks": [], "rollback": "r"});
        match mutate {
            0 => plan["open_questions"] = json!(["q"]),
            1 => plan["files"] = json!(["AGENTS.md"]),
            2 => plan["files"] = json!(["package-lock.json"]),
            _ => {
                fs::write(bad.join("facts.md"), "changed\n").unwrap();
            }
        }
        wj(
            &bad.join("brief-low.json"),
            &json!({"structured_output": plan, "facts_sha256": f_sha, "ts": TP}),
        );
        let o = rj!(e, &bad, &head, L);
        has!(o, "FAIL");
    }
}

#[test]
fn raised_from_low_accepts_brief_low_and_low_review_or_refusal() {
    let temp = Temp::new("raised");
    let repo = Repo::new(&temp, "repo");
    let head = repo.fc(&[(S, "raised\n")], R1, "feature");
    let e = Env::new(&temp, &repo);
    let build = |v: &Path, low_review: &str| {
        fs::write(v.join("facts.md"), "facts\n").unwrap();
        let f = e.facts(v);
        let bs = low_brief(v, &f, R0, &[S]);
        ir(v, "main", "done", &bs, TP, &[S]);
        match low_review {
            "review" => {
                grv(e, v, L, &head, &json!([]), D3);
            }
            "refusal" => {
                let row = json!({"ts": D3, "engine": "t3-delegate", "provenance_mode": "", "gate": "review", "tier": L, "round": 1, "key": head, "base_ref": "", "base_sha": "", "diff_sha256": "", "head_sha": head, "facts_sha256": "", "route": "", "model": "", "effort": "", "session_id": next_session(), "parent_thread_id": "parent-1", "account": "", "driver_kind": "", "input_tokens": 0, "output_tokens": 0, "cost_usd": 0, "verdict": "", "status": "invalid", "reason": "agent config changed: tier must be at least medium", "file": "", "file_sha256": ""});
                aj(&v.join(G), &row);
            }
            _ => {}
        }
        gp(e, v, M, &f, D5);
        grv(e, v, M, &head, &json!([]), D10);
        f
    };
    let v = e.evid("low-review");
    build(&v, "review");
    has!(ps!(e, &v, &head, M), "raised from Low");
    let v = e.evid("refusal");
    build(&v, "refusal");
    has!(ps!(e, &v, &head, M), "raised from Low");
    let v = e.evid("no-review");
    build(&v, "none");
    has!(rj!(e, &v, &head, M), "code before plan");
    let v = e.evid("with-low-plan");
    let f = build(&v, "review");
    let mut log = fs::read_to_string(v.join(G)).unwrap();
    let bare = json!({"ts": R0, "gate": "plan", "status": "ok", "verdict": "pass", "tier": L, "key": f, "file": "", "file_sha256": "", "engine": "", "provenance_mode": "", "route": "", "model": "", "account": ""});
    log.push_str(&format!("{}\n", serde_json::to_string(&bare).unwrap()));
    fs::write(v.join(G), log).unwrap();
    rj!(e, &v, &head, M);
}

#[test]
fn polish_nits_carry_happy_path_and_fail_closed_boundaries() {
    let temp = Temp::new("polish");
    let (repo, g, h) = gated(&temp, "repo", &[(S, "v1\n")], &[(S, "v2\n")]);
    let e = Env::new(&temp, &repo);
    let nit = nf("src/a.txt:1");
    let v = po!(e, "happy", M, &g, &h, &nit, &[S]);
    let out = ps!(e, &v, &h, M);
    has!(out, &format!("CARRY review {g} -> {h} (polish-nits)"));
    let log = fs::read_to_string(v.join(G)).unwrap();
    has!(log, "\"status\": \"carry\"");
    let reason = format!("\"reason\": \"carried from {g} (polish-nits)\"");
    has!(log, &reason);
    assert_eq!(
        log.lines()
            .filter(|l| l.contains("\"status\": \"carry\""))
            .count(),
        1
    );
    ps!(e, &v, &h, M);
    let log = fs::read_to_string(v.join(G)).unwrap();
    let carries = log
        .lines()
        .filter(|l| l.contains("\"status\": \"carry\""))
        .count();
    assert_eq!(carries, 1, "carry is idempotent on retry");
    let v = po!(e, "high-ok", H, &g, &h, &nit, &[S]);
    has!(ps!(e, &v, &h, H), "(polish-nits)");
    px!(e, "no-nit", M, &g, &h, &json!([]), &[S], "no nit finding");
    let v = e.evid("high-security-nit");
    let f = e.facts(&v);
    let sha = psha(&gp(e, &v, H, &f, TP));
    ir(&v, "main", "done", &sha, TI, &[S]);
    grv(e, &v, H, &g, &nit, TR);
    gsc(e, &v, &g, &nit, TS);
    ir(&v, "polish-nits", "done", &sha, TL, &[S]);
    wpf(&v, &h, &g);
    xr!(e, &v, &h, H, "security at");
    let v = po!(e, "bad-file", M, &g, &h, &nit, &[S]);
    fs::write(
        v.join(format!("polish-nits-{h}.md")),
        format!("Base-Gate-Head: {g}\nHead: {h}\nChecks: test\n"),
    )
    .unwrap();
    xr!(e, &v, &h, M, "Nits-Verified");
    let v = po!(e, "bad-base", M, &g, &h, &nit, &[S]);
    fs::write(
        v.join(format!("polish-nits-{h}.md")),
        format!("Base-Gate-Head: {h}\nHead: {h}\nChecks: test\nNits-Verified: fixed\n"),
    )
    .unwrap();
    xr!(e, &v, &h, M, "equals Head");
    let v = po!(e, "symlink", M, &g, &h, &nit, &[S]);
    let real = v.join("real-polish.md");
    fs::rename(v.join(format!("polish-nits-{h}.md")), &real).unwrap();
    std::os::unix::fs::symlink(&real, v.join(format!("polish-nits-{h}.md"))).unwrap();
    xr!(e, &v, &h, M, "regular file");
    let v = po!(e, "no-row", M, &g, &h, &nit, &[S]);
    let log_path = v.join("impl.log");
    let filtered: String = fs::read_to_string(&log_path)
        .unwrap()
        .lines()
        .filter(|line| !line.contains("\"step\":\"polish-nits\""))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&log_path, filtered).unwrap();
    xr!(e, &v, &h, M, "no polish-nits done row");
    let v = po!(e, "late", M, &g, &h, &nit, &[S]);
    let log = fs::read_to_string(v.join(G)).unwrap();
    let ls: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    let ls = ls["file_sha256"].as_str().unwrap().to_string();
    ir(&v, "fix", "done", &ls, "2026-11-09T00:00:00Z", &[S]);
    xr!(e, &v, &h, M, "non-polish-nits done row");
    px!(
        e,
        "missing-file",
        M,
        &g,
        &h,
        &nit,
        &[],
        "was not changed by a polish-nits row"
    );
    let (outside_repo, g2, h2) = gated(
        &temp,
        "outside",
        &[(S, "v1\n")],
        &[(S, "v2\n"), ("src/new.txt", "new\n")],
    );
    let eo = Env::new(&temp, &outside_repo);
    px!(
        eo,
        "outside",
        M,
        &g2,
        &h2,
        &nit,
        &[S, "src/new.txt"],
        "outside the gated diff"
    );
    let lock_repo = Repo::new(&temp, "lock");
    let lock_g = lock_repo.fc(&[("bun.lock", "lock-v1\n"), (S, "v1\n")], D3, "g");
    let lock_h = lock_repo.fc(&[("bun.lock", "lock-v2\n")], D7, "h");
    let el = Env::new(&temp, &lock_repo);
    px!(
        el,
        "lock-medium",
        M,
        &lock_g,
        &lock_h,
        &nf("src/a.txt:1"),
        &["bun.lock"],
        "bun.lock is a lockfile"
    );
}

#[test]
fn polish_nits_carry_blocks_renames_package_manifests_and_bad_keys() {
    let temp = Temp::new("polish-rename");
    let repo = Repo::new(&temp, "rename-lock");
    let g = repo.fc(&[("bun.lock", "lock-content\n"), (S, "v1\n")], D3, "g");
    fs::remove_file(repo.repo.join("bun.lock")).unwrap();
    fs::create_dir_all(repo.repo.join("src")).unwrap();
    let h = repo.fc(&[("src/new.txt", "lock-content\n")], D7, "h");
    let e = Env::new(&temp, &repo);
    px!(
        e,
        "rename-lock-evid",
        M,
        &g,
        &h,
        &nf("src/new.txt:1"),
        &["src/new.txt", "bun.lock"],
        "bun.lock is a lockfile"
    );
    let repo = Repo::new(&temp, "rename-outside");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    fs::remove_file(repo.repo.join("src/base.txt")).unwrap();
    let h = repo.fc(&[("src/out.txt", "base\n")], D7, "h");
    let e = Env::new(&temp, &repo);
    px!(
        e,
        "rename-outside-evid",
        M,
        &g,
        &h,
        &nf("src/out.txt:1"),
        &["src/out.txt", "src/base.txt"],
        "src/base.txt is outside the gated diff"
    );
    let repo = Repo::new(&temp, "manifest");
    let g = repo.fc(
        &[("package.json", "{\"name\":\"a\"}\n"), (S, "v1\n")],
        D3,
        "g",
    );
    let h = repo.fc(&[("package.json", "{\"name\":\"b\"}\n")], D7, "h");
    let e = Env::new(&temp, &repo);
    px!(
        e,
        "manifest-evid",
        M,
        &g,
        &h,
        &nf("package.json:1"),
        &["package.json"],
        "package.json is a package manifest"
    );
    let repo = Repo::new(&temp, "badkey");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _h = repo.fc(&[(S, "v2\n")], D7, "h");
    let e = Env::new(&temp, &repo);
    let v = e.evid("badkey-evid");
    std!(e, &v, M, &g, &nf("src/a.txt:1"));
    let upper = "A".repeat(40);
    for bad_key in ["--no-renames", upper.as_str()] {
        wpf(&v, bad_key, &g);
        xr!(e, &v, bad_key, M, "40-character lowercase hex commit");
    }
}

#[test]
fn polish_nits_carry_requires_every_post_g_row_and_all_gates_clean() {
    let temp = Temp::new("polish-strict");
    let (repo, g, h) = gated(&temp, "rows", &[(S, "v1\n")], &[(S, "v2\n")]);
    let e = Env::new(&temp, &repo);
    let v = po!(e, "rows-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    ir(
        &v,
        "polish-nits",
        "done",
        &"b".repeat(64),
        "2026-11-08T01:00:00Z",
        &[S],
    );
    xr!(e, &v, &h, M, "does not match the active plan");
    let repo = Repo::new(&temp, "high-partial");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let h = repo.fc(&[(S, "v2\n")], D7, "h");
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
    let e = Env::new(&temp, &repo);
    let v = po!(e, "high-evid", H, &g, &h, &nf("src/a.txt:1"), &[S]);
    grf(e, &v, H, &x, D6);
    let carries = |v: &Path| {
        fs::read_to_string(v.join(G))
            .unwrap()
            .lines()
            .filter(|l| l.contains("\"status\": \"carry\""))
            .count()
    };
    let before = carries(&v);
    let o = rj!(e, &v, &h, H);
    nhas!(o, "CARRY review");
    nhas!(o, "CARRY security");
    assert_eq!(before, carries(&v), "zero carry rows appended");
}

#[test]
fn polish_nits_carry_blocks_github_and_agent_config_on_low_and_medium() {
    let temp = Temp::new("github-tiers");
    for tier in [M, L] {
        for (name, path) in [
            ("lower", ".github/workflows/ci.yml"),
            ("mixed", ".GitHub/workflows/ci.yml"),
        ] {
            let (repo, g, h) = gated(
                &temp,
                &format!("{name}-{tier}"),
                &[(path, "on: push\n"), (S, "v1\n")],
                &[(path, "on: pull_request\n")],
            );
            let e = Env::new(&temp, &repo);
            px!(
                e,
                &format!("{name}-{tier}-evid"),
                tier,
                &g,
                &h,
                &nf(&format!("{path}:1")),
                &[path],
                &format!("is agent config or .github/ on the {tier} tier")
            );
        }
    }
    let (repo, g, h) = gated(
        &temp,
        "agents-low",
        &[("AGENTS.md", "a\n"), (S, "v1\n")],
        &[("AGENTS.md", "b\n")],
    );
    let e = Env::new(&temp, &repo);
    px!(
        e,
        "agents-low-evid",
        L,
        &g,
        &h,
        &nf("AGENTS.md:1"),
        &["AGENTS.md"],
        "AGENTS.md is agent config or .github/ on the low tier"
    );
}

#[test]
fn identical_diff_carry_security_carries_when_other_gate_failed() {
    let temp = Temp::new("carry-other-gate");
    let repo = Repo::new(&temp, "repo");
    let _g = commit(&repo.repo, &[(S, "v1\n")], D3, "g");
    let empty = |date: &str, msg: &str| {
        let out = git_raw(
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
                msg,
            ],
            Some(date),
        );
        assert!(out.status.success(), "empty commit");
        git(&repo.repo, &["rev-parse", "HEAD"])
    };
    let x = empty(D5, "x");
    let h = empty(D7, "h");
    let e = Env::new(&temp, &repo);
    let v = e.evid("evid");
    let f = e.facts(&v);
    let sha = psha(&gp(e, &v, H, &f, TP));
    ir(&v, "main", "done", &sha, TI, &[S]);
    grf(e, &v, H, &x, D6);
    gsc(e, &v, &x, &json!([]), D6);
    grv(e, &v, H, &h, &json!([]), D10);
    let out = ps!(e, &v, &h, H);
    has!(out, &format!("CARRY security {x} -> {h}"));
}

#[test]
fn raised_from_low_requires_a_pre_raise_done_row_bound_to_brief() {
    let temp = Temp::new("raised-no-done");
    let repo = Repo::new(&temp, "repo");
    let head = repo.fc(&[(S, "raised\n")], R1, "feature");
    let e = Env::new(&temp, &repo);
    let v = e.evid("evid");
    let f = e.facts(&v);
    low_brief(&v, &f, R0, &[S]);
    grv(e, &v, L, &head, &json!([]), TP);
    gp(e, &v, M, &f, D5);
    grv(e, &v, M, &head, &json!([]), D10);
    has!(rj!(e, &v, &head, M), "code before plan");
}

#[test]
fn polish_nits_carry_accepts_polish_then_merge_on_moving_main() {
    let temp = Temp::new("polish-then-merge");
    let repo = Repo::new(&temp, "medium");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "m-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "medium-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    let out = ps!(e, &v, &h, M);
    has!(out, &format!("CARRY review {g} -> {h} (polish-nits)"));
    ps!(e, &v, &h, M);
    let log = fs::read_to_string(v.join(G)).unwrap();
    assert_eq!(
        log.lines()
            .filter(|l| l.contains("\"status\": \"carry\""))
            .count(),
        1,
        "merge-aware carry is idempotent on retry"
    );

    let repo = Repo::new(&temp, "high");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let b1 = advance_origin_merge(
        &temp,
        &repo,
        "h-b1",
        &[("docs/main.txt", "main\n")],
        &[("docs/side.txt", "side\n")],
        (
            "2026-10-05T00:00:00Z",
            "2026-10-06T00:00:00Z",
            "2026-10-07T00:00:00Z",
        ),
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let b2 = advance_origin_main(
        &temp,
        &repo,
        "h-b2",
        &[("docs/main2.txt", "main2\n")],
        "2026-10-08T00:00:00Z",
        "main2",
    );
    assert_eq!(
        git(&repo.repo, &["merge-base", "origin/main", &h]),
        b1,
        "H stays based on B1 after origin/main advances to B2"
    );
    assert_eq!(git(&repo.repo, &["rev-parse", "origin/main"]), b2);
    let e = Env::new(&temp, &repo);
    let v = po!(e, "high-evid", H, &g, &h, &nf("src/a.txt:1"), &[S]);
    let out = ps!(e, &v, &h, H);
    has!(out, &format!("CARRY review {g} -> {h} (polish-nits)"));
    has!(out, &format!("CARRY security {g} -> {h} (polish-nits)"));
    ps!(e, &v, &h, H);
    let log = fs::read_to_string(v.join(G)).unwrap();
    assert_eq!(
        log.lines()
            .filter(|l| l.contains("\"status\": \"carry\""))
            .count(),
        2,
        "one review and one security carry row on retry"
    );
}

#[test]
fn polish_nits_carry_accepts_merge_then_polish_and_repeated_merges() {
    let temp = Temp::new("merge-then-polish");
    let repo = Repo::new(&temp, "mtp");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "mtp-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let _m = merge_at(
        &repo.repo,
        "origin/main",
        &[],
        "2026-11-05T00:00:00Z",
        "merge main",
    );
    let h = repo.fc(&[(S, "v2\n")], D7, "polish");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "mtp-m", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    has!(
        ps!(e, &v, &h, M),
        &format!("CARRY review {g} -> {h} (polish-nits)")
    );
    let v = po!(e, "mtp-h", H, &g, &h, &nf("src/a.txt:1"), &[S]);
    let out = ps!(e, &v, &h, H);
    has!(out, &format!("CARRY review {g} -> {h} (polish-nits)"));
    has!(out, &format!("CARRY security {g} -> {h} (polish-nits)"));

    let repo = Repo::new(&temp, "interleaved");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "inter-b1",
        &[("docs/m1.txt", "m1\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let _m1 = merge_at(
        &repo.repo,
        "origin/main",
        &[],
        "2026-11-04T00:00:00Z",
        "merge main1",
    );
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-05T00:00:00Z", "polish1");
    let _b2 = advance_origin_main(
        &temp,
        &repo,
        "inter-b2",
        &[("docs/m2.txt", "m2\n")],
        "2026-10-06T00:00:00Z",
        "main2",
    );
    let _m2 = merge_at(
        &repo.repo,
        "origin/main",
        &[],
        "2026-11-06T00:00:00Z",
        "merge main2",
    );
    let h = repo.fc(&[(S, "v3\n")], D7, "polish2");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "inter-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    has!(
        ps!(e, &v, &h, M),
        &format!("CARRY review {g} -> {h} (polish-nits)")
    );

    let repo = Repo::new(&temp, "pre-g");
    let _b0 = advance_origin_main(
        &temp,
        &repo,
        "pre-b0",
        &[("docs/pre.txt", "pre\n")],
        "2026-10-05T00:00:00Z",
        "main0",
    );
    let _pre = merge_at(
        &repo.repo,
        "origin/main",
        &[],
        "2026-11-03T00:00:00Z",
        "pre merge",
    );
    let g = repo.fc(&[(S, "v1\n")], "2026-11-03T06:00:00Z", "g");
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "pre-b1",
        &[("docs/post.txt", "post\n")],
        "2026-10-06T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "post merge");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "pre-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    has!(
        ps!(e, &v, &h, M),
        &format!("CARRY review {g} -> {h} (polish-nits)")
    );
}

#[test]
fn polish_nits_carry_refuses_non_base_merges() {
    let temp = Temp::new("non-base-merges");
    let repo = Repo::new(&temp, "sibling");
    let base = git(&repo.repo, &["rev-parse", "origin/main"]);
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let f = branch_commit(
        &temp,
        &repo,
        "sibling-branch",
        &base,
        &[("docs/f.txt", "f\n")],
        "2026-11-04T01:00:00Z",
        "sibling",
    );
    assert_eq!(
        git(&repo.repo, &["merge-base", &f, &g]),
        base,
        "sibling splits from origin/main before G"
    );
    let h = merge_at(&repo.repo, &f, &[], D7, "merge sibling");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "sib-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "is not an ancestor of origin/main");

    let repo = Repo::new(&temp, "side");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let s1 = branch_commit(
        &temp,
        &repo,
        "side-branch",
        &g,
        &[("docs/s.txt", "s\n")],
        "2026-11-04T01:00:00Z",
        "side",
    );
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let h = merge_at(&repo.repo, &s1, &[], D7, "merge side");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "side-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "is not an ancestor of origin/main");

    let repo = Repo::new(&temp, "octopus");
    let start = git(&repo.repo, &["rev-parse", "HEAD"]);
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let b1 = branch_commit(
        &temp,
        &repo,
        "oct-b1",
        &start,
        &[("docs/b1.txt", "b1\n")],
        "2026-11-04T01:00:00Z",
        "b1",
    );
    let b2 = branch_commit(
        &temp,
        &repo,
        "oct-b2",
        &start,
        &[("docs/b2.txt", "b2\n")],
        "2026-11-04T02:00:00Z",
        "b2",
    );
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let out = git_raw(
        &repo.repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "merge",
            "--no-ff",
            "-m",
            "octopus",
            &b1,
            &b2,
        ],
        Some(D7),
    );
    assert!(
        out.status.success(),
        "git octopus merge: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let h = git(&repo.repo, &["rev-parse", "HEAD"]);
    assert_eq!(
        git(&repo.repo, &["show", "-s", "--format=%P", &h])
            .split_whitespace()
            .count(),
        3,
        "octopus merge has three parents"
    );
    let e = Env::new(&temp, &repo);
    let v = po!(e, "oct-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "octopus");

    let repo = Repo::new(&temp, "flipped");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let b1 = advance_origin_main(
        &temp,
        &repo,
        "flip-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = branch_merge(
        &temp,
        &repo,
        "flipped-branch",
        &b1,
        &p1,
        D7,
        "flipped merge",
    );
    let e = Env::new(&temp, &repo);
    let v = po!(e, "flip-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "first parent");
}

#[test]
fn polish_nits_carry_refuses_evil_merges_and_ours_merge() {
    let temp = Temp::new("evil-merges");
    type Files = Vec<(&'static str, &'static str)>;
    let cases: Vec<(&str, Files, Files, Files, Files)> = vec![
        (
            "unrelated",
            vec![(S, "v1\n")],
            vec![("docs/main.txt", "main\n")],
            vec![(S, "v2\n")],
            vec![("docs/evil.txt", "evil\n")],
        ),
        (
            "github",
            vec![(S, "v1\n")],
            vec![("docs/main.txt", "main\n")],
            vec![(S, "v2\n")],
            vec![(".github/workflows/ci.yml", "on: push\n")],
        ),
        (
            "lockfile",
            vec![(S, "v1\n")],
            vec![("docs/main.txt", "main\n")],
            vec![(S, "v2\n")],
            vec![("bun.lock", "lock\n")],
        ),
        (
            "manifest",
            vec![(S, "v1\n")],
            vec![("docs/main.txt", "main\n")],
            vec![(S, "v2\n")],
            vec![("package.json", "{\"name\":\"evil\"}\n")],
        ),
        (
            "main-file",
            vec![(S, "v1\n")],
            vec![("docs/main.txt", "main\n")],
            vec![(S, "v2\n")],
            vec![("docs/main.txt", "evil\n")],
        ),
        (
            "allowed-polish-file",
            vec![(S, "v1\n")],
            vec![("docs/main.txt", "main\n")],
            vec![(S, "v2\n")],
            vec![(S, "evil\n")],
        ),
    ];
    for (name, g_files, main_files, p1_files, edits) in cases {
        let repo = Repo::new(&temp, &format!("evil-{name}"));
        let g = repo.fc(&g_files, D3, "g");
        let _b1 = advance_origin_main(
            &temp,
            &repo,
            &format!("evil-b1-{name}"),
            &main_files,
            "2026-10-05T00:00:00Z",
            "main1",
        );
        let _p1 = repo.fc(&p1_files, "2026-11-04T06:00:00Z", "polish");
        let h = merge_with_edits(&repo.repo, "origin/main", D7, "evil merge", &edits);
        let e = Env::new(&temp, &repo);
        let v = po!(
            e,
            &format!("evil-evid-{name}"),
            M,
            &g,
            &h,
            &nf("src/a.txt:1"),
            &[S]
        );
        let out = xr!(e, &v, &h, M, "does not cleanly apply");
        nhas!(out, "CARRY");
    }

    let repo = Repo::new(&temp, "ours");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "ours-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let _p1 = repo.fc(&[(S, "v2\n")], "2026-11-04T06:00:00Z", "polish");
    let h = merge_at(&repo.repo, "origin/main", &["-s", "ours"], D7, "ours merge");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "ours-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "does not cleanly apply");
}

#[test]
fn polish_nits_carry_refuses_overlaps_and_post_merge_base_edits() {
    let temp = Temp::new("merge-overlap");
    let repo = Repo::with_base(
        &temp,
        "clean-overlap",
        &[("src/a.txt", "l1\nl2\nl3\n"), ("src/base.txt", "base\n")],
    );
    let g = repo.fc(&[(S, "g1\nl2\nl3\n")], D3, "g");
    let _p1 = repo.fc(&[(S, "p1\nl2\nl3\n")], "2026-11-04T06:00:00Z", "polish");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "clean-b1",
        &[(S, "l1\nl2\nb3\n")],
        "2026-10-05T00:00:00Z",
        "main",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "clean overlap merge");
    let merged = fs::read_to_string(repo.repo.join(S)).unwrap();
    assert_eq!(merged, "p1\nl2\nb3\n", "clean 3-way merge kept both edits");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "clean-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "does not cleanly apply");

    let repo = Repo::with_base(
        &temp,
        "conflict-overlap",
        &[("src/a.txt", "l1\nl2\nl3\n"), ("src/base.txt", "base\n")],
    );
    let g = repo.fc(&[(S, "l1\nl2\ng3\n")], D3, "g");
    let _p1 = repo.fc(&[(S, "l1\np2\ng3\n")], "2026-11-04T06:00:00Z", "polish");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "conflict-b1",
        &[(S, "l1\nl2\nb3\n")],
        "2026-10-05T00:00:00Z",
        "main",
    );
    let h = merge_with_edits(
        &repo.repo,
        "origin/main",
        D7,
        "conflict overlap merge",
        &[(S, "l1\np2\nresolved\n")],
    );
    let e = Env::new(&temp, &repo);
    let v = po!(e, "conflict-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "does not cleanly apply");

    let repo = Repo::new(&temp, "post-polish");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "post-b1",
        &[("docs/m.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main",
    );
    let _m = merge_at(
        &repo.repo,
        "origin/main",
        &[],
        "2026-11-05T00:00:00Z",
        "merge main",
    );
    let h = repo.fc(&[("docs/m.txt", "polish\n")], D7, "polish");
    let e = Env::new(&temp, &repo);
    let v = po!(
        e,
        "post-evid",
        M,
        &g,
        &h,
        &nf("docs/m.txt:1"),
        &["docs/m.txt"]
    );
    xr!(e, &v, &h, M, "was also modified on origin/main");
}

#[test]
fn polish_nits_carry_refuses_edge_boundaries() {
    let temp = Temp::new("carry-boundaries");
    let repo = Repo::new(&temp, "pure-merge");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "pure-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "pure-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    let out = rj!(e, &v, &h, M);
    has!(out, &format!("CARRY review {g} -> {h}"));
    nhas!(out, "(polish-nits)");

    let repo = Repo::new(&temp, "empty-merge");
    let out = git_raw(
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
            "g",
        ],
        Some(D3),
    );
    assert!(
        out.status.success(),
        "git empty commit: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g = git(&repo.repo, &["rev-parse", "HEAD"]);
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "empty-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "empty-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "polish diff between");

    let repo = Repo::new(&temp, "identical-carry");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "id-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = e.evid("id-evid");
    let f = e.facts(&v);
    let sha = psha(&gp(e, &v, M, &f, TP));
    ir(&v, "main", "done", &sha, TI, &[S]);
    grv(e, &v, M, &g, &json!([]), TR);
    let out = ps!(e, &v, &h, M);
    has!(out, &format!("CARRY review {g} -> {h}"));
    nhas!(out, "(polish-nits)");

    let repo = Repo::new(&temp, "rebase");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    let b1 = advance_origin_main(
        &temp,
        &repo,
        "reb-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = branch_commit(
        &temp,
        &repo,
        "rebased-branch",
        &b1,
        &[(S, "v2\n")],
        D7,
        "rebased",
    );
    let e = Env::new(&temp, &repo);
    let v = po!(e, "reb-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "is not an ancestor of");

    let repo = Repo::new(&temp, "criss-cross");
    let start = git(&repo.repo, &["rev-parse", "HEAD"]);
    let a1 = branch_commit(
        &temp,
        &repo,
        "cc-side-a",
        &start,
        &[("docs/a.txt", "a\n")],
        "2026-10-05T00:00:00Z",
        "a1",
    );
    let b1 = branch_commit(
        &temp,
        &repo,
        "cc-side-b",
        &start,
        &[("docs/b.txt", "b\n")],
        "2026-10-06T00:00:00Z",
        "b1",
    );
    let ma = branch_merge(
        &temp,
        &repo,
        "cc-main-a",
        &b1,
        &a1,
        "2026-10-07T00:00:00Z",
        "ma",
    );
    let mb = branch_merge(
        &temp,
        &repo,
        "cc-main-b",
        &a1,
        &b1,
        "2026-10-08T00:00:00Z",
        "mb",
    );
    assert_eq!(push_origin_main(&repo, &ma), ma);
    let e = Env::new(&temp, &repo);
    let v = po!(e, "cc-evid", M, &a1, &mb, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &mb, M, "multiple merge bases");

    let repo = Repo::new(&temp, "already-main");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    assert_eq!(push_origin_main(&repo, &g), g);
    let h = advance_origin_main(
        &temp,
        &repo,
        "already-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let e = Env::new(&temp, &repo);
    let v = po!(e, "already-evid", M, &g, &h, &nf("src/a.txt:1"), &[S]);
    xr!(e, &v, &h, M, "is already an ancestor of origin/main");
}

#[test]
fn polish_nits_carry_merge_aware_keeps_path_guards() {
    let temp = Temp::new("carry-guards");
    let repo = Repo::new(&temp, "guard-lock");
    let g = repo.fc(&[("bun.lock", "lock-v1\n"), (S, "v1\n")], D3, "g");
    let _p1 = repo.fc(
        &[("bun.lock", "lock-v2\n")],
        "2026-11-04T06:00:00Z",
        "polish",
    );
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "lock-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "lock-evid", M, &g, &h, &nf("src/a.txt:1"), &["bun.lock"]);
    xr!(e, &v, &h, M, "bun.lock is a lockfile");

    let repo = Repo::new(&temp, "guard-manifest");
    let g = repo.fc(
        &[("package.json", "{\"name\":\"a\"}\n"), (S, "v1\n")],
        D3,
        "g",
    );
    let _p1 = repo.fc(
        &[("package.json", "{\"name\":\"b\"}\n")],
        "2026-11-04T06:00:00Z",
        "polish",
    );
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "manifest-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(
        e,
        "manifest-evid",
        M,
        &g,
        &h,
        &nf("src/a.txt:1"),
        &["package.json"]
    );
    xr!(e, &v, &h, M, "package.json is a package manifest");

    let repo = Repo::new(&temp, "guard-agents");
    let g = repo.fc(&[("AGENTS.md", "a\n"), (S, "v1\n")], D3, "g");
    let _p1 = repo.fc(&[("AGENTS.md", "b\n")], "2026-11-04T06:00:00Z", "polish");
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "agents-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(
        e,
        "agents-evid",
        L,
        &g,
        &h,
        &nf("src/a.txt:1"),
        &["AGENTS.md"]
    );
    xr!(
        e,
        &v,
        &h,
        L,
        "AGENTS.md is agent config or .github/ on the low tier"
    );

    let repo = Repo::new(&temp, "guard-github");
    let ci = ".github/workflows/ci.yml";
    let g = repo.fc(&[(ci, "on: push\n"), (S, "v1\n")], D3, "g");
    let _p1 = repo.fc(
        &[(ci, "on: pull_request\n")],
        "2026-11-04T06:00:00Z",
        "polish",
    );
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "gh-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(e, "gh-evid", M, &g, &h, &nf("src/a.txt:1"), &[ci]);
    xr!(
        e,
        &v,
        &h,
        M,
        "is agent config or .github/ on the medium tier"
    );

    let repo = Repo::new(&temp, "guard-renamelock");
    let g = repo.fc(&[("bun.lock", "lock-content\n"), (S, "v1\n")], D3, "g");
    fs::remove_file(repo.repo.join("bun.lock")).unwrap();
    let _p1 = repo.fc(
        &[("src/new.txt", "lock-content\n")],
        "2026-11-04T06:00:00Z",
        "polish",
    );
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "rl-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(
        e,
        "rl-evid",
        M,
        &g,
        &h,
        &nf("src/new.txt:1"),
        &["src/new.txt", "bun.lock"]
    );
    xr!(e, &v, &h, M, "bun.lock is a lockfile");

    let repo = Repo::new(&temp, "guard-renameout");
    let g = repo.fc(&[(S, "v1\n")], D3, "g");
    fs::remove_file(repo.repo.join("src/base.txt")).unwrap();
    let _p1 = repo.fc(
        &[("src/out.txt", "base\n")],
        "2026-11-04T06:00:00Z",
        "polish",
    );
    let _b1 = advance_origin_main(
        &temp,
        &repo,
        "ro-b1",
        &[("docs/main.txt", "main\n")],
        "2026-10-05T00:00:00Z",
        "main1",
    );
    let h = merge_at(&repo.repo, "origin/main", &[], D7, "merge main");
    let e = Env::new(&temp, &repo);
    let v = po!(
        e,
        "ro-evid",
        M,
        &g,
        &h,
        &nf("src/out.txt:1"),
        &["src/out.txt", "src/base.txt"]
    );
    xr!(e, &v, &h, M, "src/base.txt is outside the gated diff");
}
