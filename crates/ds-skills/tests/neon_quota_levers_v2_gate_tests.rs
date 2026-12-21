use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

static N: AtomicU64 = AtomicU64::new(0);

struct Temp {
    p: PathBuf,
}
impl Temp {
    fn new(tag: &str) -> Self {
        let p = env::temp_dir().join(format!(
            "ds-v2-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join("home")).unwrap();
        Self { p }
    }
    fn j(&self, name: &str) -> PathBuf {
        self.p.join(name)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.p);
    }
}
type Out = (i32, String, String);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}
fn skill() -> PathBuf {
    root().join("skills/ds-dev-protocol")
}
fn sk() -> &'static str {
    static S: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    S.get_or_init(|| skill().to_str().unwrap().to_string())
}
fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
}
fn e(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}
fn run(program: &str, args: &[&str], cwd: &Path, envs: &[(String, String)]) -> Out {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let o = cmd
        .output()
        .unwrap_or_else(|error| panic!("run {program} {args:?}: {error}"));
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}
fn both(o: &Out) -> String {
    format!("{}{}", o.1, o.2)
}
fn ck(o: &Out, code: i32) {
    assert_eq!(o.0, code, "{}", both(o));
}
fn fullsha(repo: &Path, mb: &str, head: &str) -> String {
    sha_bytes(&git_out(
        repo,
        &["diff", "--no-color", "--full-index", mb, head],
    ))
}
fn mb_of(repo: &Path) -> String {
    git(repo, &["merge-base", "origin/main", "HEAD"])
}
fn perfile_sha(repo: &Path, mb: &str, path: &str) -> String {
    sha_bytes(&git_out(
        repo,
        &[
            "--literal-pathspecs",
            "diff",
            "--no-color",
            "--full-index",
            "--no-renames",
            mb,
            "HEAD",
            "--",
            path,
        ],
    ))
}
fn evdir(t: &Temp, name: &str) -> PathBuf {
    let p = t.j(name);
    fs::create_dir_all(&p).unwrap();
    p
}
fn recp(evid: &Path, v: &Value) -> PathBuf {
    let p = evid.join("rec.json");
    fs::write(&p, format!("{}\n", serde_json::to_string(v).unwrap())).unwrap();
    p
}
fn jout(o: &Out) -> Value {
    serde_json::from_str(o.1.trim()).unwrap()
}
fn base_env(t: &Temp) -> Vec<(String, String)> {
    vec![
        e("HOME", t.j("home").to_str().unwrap()),
        e("XDG_STATE_HOME", t.j("state").to_str().unwrap()),
        e("DS_SKILLS_BIN", bin()),
        e("T3_ACP_MCP_ENTRYPOINT", ""),
    ]
}
fn git_raw(repo: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap()
}
fn git_out(repo: &Path, args: &[&str]) -> Vec<u8> {
    let o = git_raw(repo, args);
    assert!(o.status.success(), "git {args:?}");
    o.stdout
}
fn git(repo: &Path, args: &[&str]) -> String {
    String::from_utf8_lossy(&git_out(repo, args))
        .trim()
        .to_string()
}
fn commit(repo: &Path, files: &[(&str, &str)], msg: &str) -> String {
    for (path, content) in files {
        let target = repo.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&target, content).unwrap();
    }
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", msg]);
    git(repo, &["rev-parse", "HEAD"])
}
fn init_repo(t: &Temp, name: &str) -> PathBuf {
    let origin = t.j(&format!("{name}.git"));
    let repo = t.j(name);
    git(&t.p, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "T"]);
    git(&repo, &["config", "user.email", "t@e"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(
        &repo,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    commit(&repo, &[("src/base.txt", "base\n")], "base");
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);
    repo
}
fn sha_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
fn sha_file(p: &Path) -> String {
    sha_bytes(&fs::read(p).unwrap())
}
fn routing(gate: &str, tier: &str, second: bool) -> (String, String, String, String, String) {
    let text = fs::read_to_string(skill().join("routing.json")).unwrap();
    let cfg: Value = serde_json::from_str(&text).unwrap();
    let arr = &cfg["gates"][gate];
    let spec = if arr.is_array() {
        &arr[if second { 1 } else { 0 }]
    } else {
        arr
    };
    let route = spec["route"].as_str().unwrap().to_string();
    let r = &cfg["routes"][&route];
    (
        route,
        r["model"].as_str().unwrap().to_string(),
        r["option_key"].as_str().unwrap().to_string(),
        r["driver_kind"].as_str().unwrap().to_string(),
        spec["efforts"][tier].as_str().unwrap().to_string(),
    )
}
fn caps(entries: &[(&str, &str, &str)]) -> String {
    let providers: Vec<Value> = entries
        .iter()
        .map(|(model, dk, inst)| {
            json!({"providerInstanceId": inst, "driverKind": dk, "canRunChildTask": true, "models": [{"id": model}]})
        })
        .collect();
    serde_json::to_string(&json!({"providers": providers})).unwrap()
}
fn node_script(t: &Temp) -> PathBuf {
    let p = t.j("acp");
    fs::write(
        &p,
        r#"#!/usr/bin/env bash
set -uo pipefail
[ "${1:-}" = acp-mcp-call ] && shift
tool=${1:-}; [ -z "${ACP_CALLS:-}" ] || printf '%s\n' "$tool" >> "$ACP_CALLS"
case $tool in
orchestrator_capabilities) caps=${CAPS_JSON:-'{"providers":[]}'}; jq -cn --argjson c "$caps" '{structuredContent:$c}' ;;
t3_thread_configure) jq -cn --arg inst "${INST:-}" --arg model "${MODEL:-}" --arg opt "${OPTION:-}" --arg eff "${EFF:-}" '{structuredContent:{modelSelection:{instanceId:$inst,model:$model,options:[{id:$opt,value:$eff}]}}}' ;;
t3_thread_read) rec=$(jq -c . "${REC:-/dev/null}" 2>/dev/null || printf null); [ "$rec" = null ] && rec='{}'
  jq -cn --arg rec "$rec" --arg inst "${INST:-}" --arg model "${MODEL:-}" --arg opt "${OPTION:-}" --arg eff "${EFF:-}" '{structuredContent:{thread:{status:"completed",parentThreadId:"p1",providerInstanceId:$inst,model:$model},recentRuns:[{status:"completed",providerInstanceId:$inst,model:$model}],items:[{type:"assistant_message",text:$rec}]}}' ;;
*) printf '{"structuredContent":{}}\n' ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}
fn build(t: &Temp, repo: &Path, evid: &Path, args: &[&str]) -> Out {
    let script = skill().join("scripts/build-packet.sh");
    let mut argv = vec![script.to_str().unwrap()];
    argv.extend_from_slice(args);
    let mut envs = base_env(t);
    envs.push(e("EVID", evid.to_str().unwrap()));
    run("bash", &argv, repo, &envs)
}
fn gate_run(t: &Temp, repo: &Path, evid: &Path, args: &[&str], extra: &[(String, String)]) -> Out {
    let script = skill().join("scripts/gate.sh");
    let mut argv = vec![script.to_str().unwrap()];
    argv.extend_from_slice(args);
    let mut envs = base_env(t);
    envs.push(e("EVID", evid.to_str().unwrap()));
    envs.extend(extra.iter().cloned());
    run("bash", &argv, repo, &envs)
}
fn fc_env(
    node: &Path,
    rec: &Path,
    inst: &str,
    model: &str,
    opt: &str,
    eff: &str,
    cap: &str,
) -> Vec<(String, String)> {
    vec![
        e("T3_ACP_MCP_NODE", node.to_str().unwrap()),
        e("REC", rec.to_str().unwrap()),
        e("INST", inst),
        e("MODEL", model),
        e("OPTION", opt),
        e("EFF", eff),
        e("CAPS_JSON", cap),
    ]
}
macro_rules! fc {
    ($t:expr,$repo:expr,$evid:expr,$gate:expr,$tier:expr,$child:expr,$rec:expr,$node:expr,$inst:expr,$model:expr,$opt:expr,$eff:expr,$cap:expr) => {{
        let ex = fc_env($node, $rec, $inst, $model, $opt, $eff, $cap);
        let args = [
            $gate,
            $tier,
            "--from-child",
            "--child-thread",
            $child,
            "--parent-thread",
            "p1",
        ];
        gate_run($t, $repo, $evid, &args, &ex)
    }};
}
macro_rules! okb {
    ($($a:expr),+ $(,)?) => {
        ck(&build($($a),+), 0)
    };
}
macro_rules! okf {
    ($($a:expr),+ $(,)?) => {
        ck(&fc!($($a),+), 0)
    };
}
fn plan_rec(evid: &Path, files: &[&str]) -> PathBuf {
    recp(
        evid,
        &json!({"gate":"plan","tier":"medium","acceptance_criteria":["a"],"design":"d","files":files,"tests":["t"],"risks":[],"rollback":"r"}),
    )
}
fn gate_rec(evid: &Path, gate: &str, head: &str, verdict: &str) -> PathBuf {
    recp(
        evid,
        &json!({"gate":gate,"head_sha":head,"verdict":verdict,"summary":"ok","findings":[]}),
    )
}
fn helper_disp(
    t: &Temp,
    evid: &str,
    before: bool,
    extra: &[&str],
    extra_env: &[(String, String)],
) -> Out {
    let mut args: Vec<&str> = vec!["gate"];
    if before {
        args.extend(["--skill-dir", sk()]);
    }
    args.extend([
        "dispatch-args",
        "--evid",
        evid,
        "--gate",
        "plan",
        "--tier",
        "medium",
        "--key",
        "k",
    ]);
    args.extend_from_slice(extra);
    if !before {
        args.extend(["--skill-dir", sk()]);
    }
    let mut all = base_env(t);
    all.extend(extra_env.iter().cloned());
    run(bin(), &args, &t.p, &all)
}
fn append_row(evid: &Path, v: &Value) {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(evid.join("gates.log"))
        .unwrap();
    writeln!(f, "{}", serde_json::to_string(v).unwrap()).unwrap();
}
fn last_row(evid: &Path) -> Value {
    let text = fs::read_to_string(evid.join("gates.log")).unwrap();
    serde_json::from_str(text.lines().last().unwrap()).unwrap()
}
fn gate_cli(t: &Temp, args: &[&str], cwd: &Path, extra: &[(String, String)]) -> Out {
    let mut envs = base_env(t);
    envs.extend(extra.iter().cloned());
    let mut full = vec!["gate", "--skill-dir", sk()];
    full.extend_from_slice(args);
    run(bin(), &full, cwd, &envs)
}
fn fld(text: &str, prefix: &str) -> String {
    text.lines()
        .find_map(|l| l.strip_prefix(prefix).map(|v| v.trim().to_string()))
        .unwrap_or_default()
}
fn gate_call(t: &Temp, cwd: &Path, line: &str, trailing_empty: bool) -> Out {
    let mut args: Vec<&str> = line.split_whitespace().collect();
    if trailing_empty {
        args.push("");
    }
    gate_cli(t, &args, cwd, &[])
}
macro_rules! pk {
    ($t:expr,$cwd:expr,$packet:expr,$gate:expr,$key:expr,$source:expr,$base:expr,$tier:expr,$head:expr,$evid:expr,$dsha:expr) => {{
        let line = format!(
            "packet-check {} {} {} {} {} {} {} 0 {} {}",
            $packet.display(),
            $gate,
            $key,
            $source.display(),
            $base,
            $tier,
            $head,
            $evid.display(),
            $dsha
        );
        gate_call($t, $cwd, &line, false).0
    }};
}
macro_rules! ef {
    ($t:expr,$cwd:expr,$evid:expr,$packet:expr,$gate:expr,$tier:expr,$key:expr,$source:expr,$high:expr) => {{
        let line = format!(
            "effort-check {} {} {} {} {} {} 0 {}",
            $evid.display(),
            $packet.display(),
            $gate,
            $tier,
            $key,
            $source.display(),
            $high
        );
        gate_call($t, $cwd, &line, $high.is_empty())
    }};
}

#[test]
fn contract_eight_and_wrappers_reject_contract_seven() {
    let t = Temp::new("contract");
    let o = run(bin(), &["--contract"], &t.p, &[]);
    ck(&o, 0);
    assert_eq!(o.1.trim(), "8");
    let old = t.j("old");
    fs::write(&old, "#!/bin/sh\necho 7\n").unwrap();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
    let cmd = format!(
        ". {}/scripts/ds-skills.sh; ds_skills --contract",
        skill().display()
    );
    let o = run(
        "bash",
        &["-c", &cmd],
        &t.p,
        &[e("DS_SKILLS_BIN", old.to_str().unwrap())],
    );
    ck(&o, 127);
    assert!(o.2.contains("older than contract 8"), "{}", o.2);
    let evid = evdir(&t, "ev");
    fs::write(evid.join("facts.md"), "facts\n").unwrap();
    let script = skill().join("scripts/build-packet.sh");
    let o = run(
        "bash",
        &[script.to_str().unwrap(), "plan", "medium"],
        &t.p,
        &[
            e("EVID", evid.to_str().unwrap()),
            e("DS_SKILLS_BIN", old.to_str().unwrap()),
        ],
    );
    ck(&o, 2);
    let text = both(&o);
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("build-packet: ds-skills missing or older than contract 8"))
        .collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(!evid.join("packet-plan.md").exists());
}

#[test]
fn gate_from_child_happy_path_all_gates() {
    let t = Temp::new("fc");
    let repo = init_repo(&t, "repo");
    let h = commit(&repo, &[("src/a.txt", "feature\n")], "feat");
    let node = node_script(&t);
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (_, rm, ro, _, re) = routing("review", "medium", false);
    let (_, sm, so, _, se) = routing("security", "high", false);
    let (_, em, eo, _, ee) = routing("epoch", "high", false);
    let cap = caps(&[(&pm, &pdk, "neon-a"), (&pm, &pdk, "neon-b")]);
    let evid = evdir(&t, "plan");
    fs::write(evid.join("facts.md"), "facts\n").unwrap();
    okb!(&t, &repo, &evid, &["plan", "medium"]);
    let key = sha_file(&evid.join("facts.md"));
    let rec = plan_rec(&evid, &["src/a.txt"]);
    okf!(
        &t, &repo, &evid, "plan", "medium", "c-plan", &rec, &node, "neon-a", &pm, &po, &pe, &cap
    );
    let raw = evid.join(format!("raw-plan-{key}.json"));
    assert_eq!(
        fs::metadata(&raw).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(evid.join(format!("plan-{key}.json")).is_file());
    let row = last_row(&evid);
    assert_eq!(row["status"], "ok");
    assert_eq!(row["provenance_mode"], "t3-verified");
    assert_eq!(row["session_id"], "c-plan");
    let evid = evdir(&t, "review");
    okb!(
        &t,
        &repo,
        &evid,
        &["review", "medium", "--base", "origin/main"]
    );
    let rec = gate_rec(&evid, "review", &h, "pass");
    okf!(
        &t, &repo, &evid, "review", "medium", "c-rev", &rec, &node, "neon-a", &rm, &ro, &re, &cap
    );
    assert!(evid.join(format!("raw-review-{h}.json")).is_file());
    assert!(evid.join(format!("review-{h}.json")).is_file());
    let evid = evdir(&t, "security");
    okb!(
        &t,
        &repo,
        &evid,
        &["security", "high", "--base", "origin/main"]
    );
    let rec = gate_rec(&evid, "security", &h, "pass");
    okf!(
        &t, &repo, &evid, "security", "high", "c-sec", &rec, &node, "neon-a", &sm, &so, &se, &cap
    );
    assert!(evid.join(format!("raw-security-{h}.json")).is_file());
    assert!(evid.join(format!("security-{h}.json")).is_file());
    let evid = evdir(&t, "epoch");
    fs::write(evid.join("epoch.md"), "request\n").unwrap();
    append_row(
        &evid,
        &json!({"gate":"review","tier":"high","status":"blocked","verdict":"","reason":"round cap after re-plan"}),
    );
    okb!(&t, &repo, &evid, &["epoch", "high"]);
    let ekey = sha_file(&evid.join("epoch.md"));
    let rec = gate_rec(&evid, "epoch", &ekey, "pass");
    okf!(
        &t, &repo, &evid, "epoch", "high", "c-epoch", &rec, &node, "neon-a", &em, &eo, &ee, &cap
    );
    assert!(evid.join(format!("raw-epoch-{ekey}.json")).is_file());
    assert!(evid.join(format!("epoch-{ekey}.json")).is_file());
}

#[test]
fn gate_from_child_rejects_flag_mix_and_symlink_raw() {
    let t = Temp::new("fcneg");
    let repo = init_repo(&t, "repo");
    let node = node_script(&t);
    let evid = evdir(&t, "ev");
    fs::write(evid.join("facts.md"), "facts\n").unwrap();
    okb!(&t, &repo, &evid, &["plan", "medium"]);
    let key = sha_file(&evid.join("facts.md"));
    let rec = plan_rec(&evid, &["f"]);
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let cap = caps(&[(&pm, &pdk, "neon-a")]);
    let calls = t.j("calls");
    let mut ex = fc_env(&node, &rec, "neon-a", &pm, &po, &pe, &cap);
    ex.push(e("ACP_CALLS", calls.to_str().unwrap()));
    let o = gate_run(
        &t,
        &repo,
        &evid,
        &[
            "plan",
            "medium",
            "--from-child",
            "--record",
            rec.to_str().unwrap(),
            "--child-thread",
            "c",
            "--parent-thread",
            "p1",
        ],
        &ex,
    );
    ck(&o, 2);
    let o = gate_run(
        &t,
        &repo,
        &evid,
        &[
            "plan",
            "medium",
            "--from-child",
            "--preflight",
            "--child-thread",
            "c",
            "--parent-thread",
            "p1",
        ],
        &ex,
    );
    ck(&o, 2);
    assert!(!calls.exists() || fs::read_to_string(&calls).unwrap().is_empty());
    let target = t.j("target.json");
    fs::write(&target, "keep\n").unwrap();
    std::os::unix::fs::symlink(&target, evid.join(format!("raw-plan-{key}.json"))).unwrap();
    let o = gate_run(
        &t,
        &repo,
        &evid,
        &[
            "plan",
            "medium",
            "--from-child",
            "--child-thread",
            "c",
            "--parent-thread",
            "p1",
        ],
        &ex,
    );
    ck(&o, 2);
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep\n");
    assert!(!evid.join(format!("plan-{key}.json")).exists());
}

#[test]
fn gate_from_child_invalid_output_retries_then_blocks() {
    let t = Temp::new("fcretry");
    let repo = init_repo(&t, "repo");
    let node = node_script(&t);
    let evid = evdir(&t, "ev");
    fs::write(evid.join("facts.md"), "facts\n").unwrap();
    okb!(&t, &repo, &evid, &["plan", "medium"]);
    let rec = evid.join("rec.json");
    fs::write(&rec, "[1,2,3]\n").unwrap();
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let cap = caps(&[(&pm, &pdk, "neon-a")]);
    let o = fc!(
        &t, &repo, &evid, "plan", "medium", "c1", &rec, &node, "neon-a", &pm, &po, &pe, &cap
    );
    ck(&o, 2);
    let o = fc!(
        &t, &repo, &evid, "plan", "medium", "c2", &rec, &node, "neon-a", &pm, &po, &pe, &cap
    );
    ck(&o, 3);
    assert_eq!(last_row(&evid)["reason"], "invalid output after retry");
}

#[test]
fn gate_from_child_refuses_downgrades_dirty_tree_and_early_fallback() {
    let t = Temp::new("fcdown");
    let repo = init_repo(&t, "repo");
    let node = node_script(&t);
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (_, fm, fo, fdk, fe) = routing("plan", "medium", true);
    let cap = caps(&[(&pm, &pdk, "neon-a"), (&fm, &fdk, "op-a")]);
    let cases: [(&str, &str, &str, &str, &str, &str); 5] = [
        ("model", "gemini-4-pro", &po, &pe, "neon-a", "child model"),
        ("effort", &pm, &po, "low", "neon-a", "child thought_level"),
        ("account", &pm, &po, &pe, "ghost", "not a live"),
        ("fallback", &fm, &fo, &fe, "op-a", "last-resort only"),
        ("dirty", &pm, &po, &pe, "neon-a", "dirty"),
    ];
    for (name, model, opt, eff, inst, want) in cases {
        let evid = evdir(&t, name);
        fs::write(evid.join("facts.md"), "facts\n").unwrap();
        okb!(&t, &repo, &evid, &["plan", "medium"]);
        let key = sha_file(&evid.join("facts.md"));
        let rec = plan_rec(&evid, &["f"]);
        if name == "dirty" {
            fs::write(repo.join("src/base.txt"), "dirty\n").unwrap();
        }
        let o = fc!(
            &t, &repo, &evid, "plan", "medium", "c", &rec, &node, inst, model, opt, eff, &cap
        );
        ck(&o, 2);
        let mut text = both(&o);
        if name != "dirty" {
            text = last_row(&evid)["reason"].as_str().unwrap().to_string();
        }
        assert!(text.contains(want), "{name}: {text}");
        assert!(!evid.join(format!("plan-{key}.json")).exists());
        if name == "dirty" {
            git(&repo, &["checkout", "-q", "--", "src/base.txt"]);
        }
    }
}

#[test]
fn dispatch_args_position_caps_live_parent_and_slots() {
    let t = Temp::new("dispatch");
    let node = node_script(&t);
    let evid = evdir(&t, "ev");
    let (route, model, opt, dk, effort) = routing("plan", "medium", false);
    let caps3 = caps(&[
        (&model, &dk, "p-a"),
        (&model, &dk, "p-b"),
        (&model, &dk, "p-c"),
    ]);
    let cf = t.j("caps.json");
    fs::write(&cf, &caps3).unwrap();
    let cf_s = cf.to_str().unwrap();
    let evid_s = evid.to_str().unwrap();
    let disp = |before: bool, extra: &[&str], envs: &[(String, String)]| {
        helper_disp(&t, evid_s, before, extra, envs)
    };
    let o = disp(true, &["--caps-file", cf_s], &[]);
    ck(&o, 0);
    let v = jout(&o);
    let mut exp = json!({"target":{"providerInstanceId":"p-a","model":model,"options":{}},"route":route,"driver_kind":dk,"effort":effort,"effort_triggers":[],"fallback":false});
    exp["target"]["options"][&opt] = json!(effort);
    assert_eq!(v, exp);
    let o2 = disp(false, &["--caps-file", cf_s], &[]);
    ck(&o2, 0);
    let calls = t.j("calls");
    let live = disp(
        false,
        &[],
        &[
            e("T3_ACP_MCP_NODE", node.to_str().unwrap()),
            e("CAPS_JSON", &caps3),
            e("ACP_CALLS", calls.to_str().unwrap()),
        ],
    );
    ck(&live, 0);
    assert!(
        fs::read_to_string(&calls)
            .unwrap()
            .contains("orchestrator_capabilities")
    );
    let caps2 = caps(&[(&model, &dk, "p-a"), (&model, &dk, "p-b")]);
    let c2 = t.j("caps2.json");
    fs::write(&c2, &caps2).unwrap();
    let c2_s = c2.to_str().unwrap();
    let o = disp(
        false,
        &["--caps-file", c2_s, "--parent-instance", "p-a"],
        &[],
    );
    ck(&o, 0);
    assert_eq!(jout(&o)["target"]["providerInstanceId"], "p-b");
    let row = |account: &str| json!({"gate":"plan","status":"ok","key":"k","model":model,"account":account});
    for account in ["p-a", "p-a", "p-b"] {
        append_row(&evid, &row(account));
    }
    let o = disp(false, &["--caps-file", c2_s], &[]);
    ck(&o, 0);
    assert_eq!(jout(&o)["target"]["providerInstanceId"], "p-b");
    let evid = evdir(&t, "ev2");
    let evid_s = evid.to_str().unwrap();
    let slot = |n: &str| helper_disp(&t, evid_s, true, &["--caps-file", cf_s, "--slot", n], &[]);
    for (n, want) in [("0", "p-a"), ("1", "p-b"), ("2", "p-c"), ("3", "p-a")] {
        let o = slot(n);
        ck(&o, 0);
        assert_eq!(jout(&o)["target"]["providerInstanceId"], want, "slot {n}");
    }
    ck(
        &disp(
            false,
            &["--caps-file", t.j("missing").to_str().unwrap()],
            &[],
        ),
        2,
    );
    ck(&disp(false, &["--high-effort", "bogus"], &[]), 2);
    let bad = t.j("badcaps.json");
    fs::write(&bad, "{\n").unwrap();
    ck(
        &disp(false, &["--caps-file", bad.to_str().unwrap()], &[]),
        2,
    );
    let line = format!(
        "gate --skill-dir {} dispatch-args --evid {} --gate plan --tier medium --key k --caps-file {} --skill-dir {}",
        sk(),
        evid_s,
        cf_s,
        sk()
    );
    ck(
        &run(
            bin(),
            &line.split_whitespace().collect::<Vec<_>>(),
            &t.p,
            &base_env(&t),
        ),
        2,
    );
    let nodir = format!(
        "gate dispatch-args --evid {} --gate plan --tier medium --key k --caps-file {}",
        evid_s, cf_s
    );
    ck(
        &run(
            bin(),
            &nodir.split_whitespace().collect::<Vec<_>>(),
            &t.p,
            &base_env(&t),
        ),
        2,
    );
}

#[test]
fn dispatch_args_last_resort_exhaustion_and_reactive_round() {
    let t = Temp::new("dispatch2");
    let evid = evdir(&t, "ev");
    let (route, model, _opt, dk, effort) = routing("plan", "medium", false);
    let (froute, fmodel, fopt, fdk, feff) = routing("plan", "medium", true);
    let cap = caps(&[
        (&model, &dk, "p-a"),
        (&model, &dk, "p-b"),
        (&fmodel, &fdk, "op-a"),
    ]);
    let cf = t.j("caps.json");
    fs::write(&cf, &cap).unwrap();
    let cf_s = cf.to_str().unwrap();
    let call = |extra: &[&str]| {
        let mut args = vec![
            "dispatch-args",
            "--evid",
            evid.to_str().unwrap(),
            "--gate",
            "plan",
            "--tier",
            "medium",
            "--key",
            "k",
        ];
        args.extend_from_slice(extra);
        gate_cli(&t, &args, &t.p, &[])
    };
    let o = call(&["--caps-file", cf_s]);
    ck(&o, 0);
    assert_eq!(jout(&o)["target"]["providerInstanceId"], "p-a");
    append_row(
        &evid,
        &json!({"gate":"plan","key":"k","status":"invalid","reason":"usage_limit","model":model,"account":"p-a"}),
    );
    let o = call(&["--caps-file", cf_s]);
    ck(&o, 0);
    let v = jout(&o);
    assert_eq!(v["route"], route);
    assert_eq!(v["target"]["providerInstanceId"], "p-b");
    assert_eq!(v["fallback"], false);
    append_row(
        &evid,
        &json!({"gate":"plan","key":"k","status":"invalid","reason":"usage_limit","model":model,"account":"p-b"}),
    );
    let o = call(&["--caps-file", cf_s]);
    ck(&o, 0);
    let v = jout(&o);
    assert_eq!(v["route"], froute);
    assert_eq!(v["target"]["model"], fmodel);
    assert_eq!(v["target"]["providerInstanceId"], "op-a");
    assert_eq!(v["target"]["options"][&fopt], feff);
    assert_eq!(v["driver_kind"], fdk);
    assert_eq!(v["fallback"], true);
    assert_eq!(v["effort"], effort);
    append_row(
        &evid,
        &json!({"gate":"plan","key":"k","status":"invalid","reason":"usage_limit","model":fmodel,"account":"op-a"}),
    );
    let o = call(&["--caps-file", cf_s]);
    ck(&o, 3);
    let ev2 = evdir(&t, "ev2");
    append_row(&ev2, &json!({"gate":"plan","status":"ok","verdict":"pass"}));
    append_row(
        &ev2,
        &json!({"gate":"review","status":"ok","verdict":"fail"}),
    );
    append_row(
        &ev2,
        &json!({"gate":"review","status":"ok","verdict":"pass"}),
    );
    let (_, rm, ro, rdk, rbase) = routing("review", "medium", false);
    let rcf = t.j("rcaps.json");
    fs::write(&rcf, caps(&[(&rm, &rdk, "p-a")])).unwrap();
    let args = [
        "dispatch-args",
        "--evid",
        ev2.to_str().unwrap(),
        "--gate",
        "review",
        "--tier",
        "medium",
        "--key",
        "k2",
        "--caps-file",
        rcf.to_str().unwrap(),
    ];
    let o = gate_cli(&t, &args, &t.p, &[]);
    ck(&o, 0);
    let v = jout(&o);
    assert_eq!(rbase, "medium");
    assert_eq!(v["effort"], "high");
    assert_eq!(v["target"]["options"][&ro], "high");
    assert_eq!(v["effort_triggers"], json!(["reactive-round"]));
}

#[test]
fn build_packet_u8_u3_fallback_and_oversize_cap() {
    let t = Temp::new("bpctx");
    let repo = init_repo(&t, "repo");
    commit(&repo, &[("src/a.txt", "feature\n")], "feat");
    let evid = evdir(&t, "ev");
    ck(
        &build(
            &t,
            &repo,
            &evid,
            &["review", "medium", "--base", "origin/main"],
        ),
        0,
    );
    let packet = fs::read_to_string(evid.join("packet-review.md")).unwrap();
    assert!(packet.contains("diff_context: 8"));
    let mb = mb_of(&repo);
    let full = fullsha(&repo, &mb, "HEAD");
    assert_eq!(fld(&packet, "diff_sha256: "), full);
    assert!(packet.len() <= 122880);
    let big = init_repo(&t, "big");
    let mut base_lines = String::new();
    for i in 0..3000 {
        base_lines.push_str(&format!("line {i:04} {}\n", "x".repeat(40)));
    }
    commit(&big, &[("big.txt", &base_lines)], "big base");
    git(&big, &["push", "-q", "origin", "main"]);
    let mut changed = String::new();
    for i in 0..3000 {
        let (word, ch) = if i % 20 == 0 {
            ("changed", "y")
        } else {
            ("line", "x")
        };
        changed.push_str(&format!("{word} {i:04} {}\n", ch.repeat(40)));
    }
    commit(&big, &[("big.txt", &changed)], "big change");
    let bev = evdir(&t, "bigev");
    ck(
        &build(
            &t,
            &big,
            &bev,
            &["review", "medium", "--base", "origin/main"],
        ),
        0,
    );
    let bp = fs::read_to_string(bev.join("packet-review.md")).unwrap();
    assert!(bp.contains("diff_context: 3"), "len {}", bp.len());
    let over = evdir(&t, "over");
    fs::write(over.join("facts.md"), "x".repeat(204900)).unwrap();
    let o = build(&t, &t.p, &over, &["plan", "medium"]);
    ck(&o, 2);
    assert!(!over.join("packet-plan.md").exists());
}

#[test]
fn build_packet_security_omission_and_tamper_rejection() {
    let t = Temp::new("bpsec");
    let repo = init_repo(&t, "repo");
    let omitted: Vec<&str> = "snap.snap package-lock.json bun.lock bun.lockb pnpm-lock.yaml yarn.lock Cargo.lock styles.css docs/guide.md".split(' ').collect();
    let kept: Vec<&str> = "AGENTS.md CLAUDE.md .claude/settings.md .agents/rules.md .opencode/agent.md .github/workflows/ci.md bin/tool.md link.md src/a.ts".split(' ').collect();
    for path in omitted.iter().chain(kept.iter()) {
        if *path == "link.md" {
            continue;
        }
        let target = repo.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, format!("content {path}\n")).unwrap();
    }
    fs::set_permissions(repo.join("bin/tool.md"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("docs/guide.md", repo.join("link.md")).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "security files"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let mb = mb_of(&repo);
    let full = fullsha(&repo, &mb, "HEAD");
    let evid = evdir(&t, "ev");
    let sec = ["security", "high", "--base", "origin/main"];
    ck(&build(&t, &repo, &evid, &sec), 0);
    let pp = evid.join("packet-security.md");
    let packet = fs::read_to_string(&pp).unwrap();
    assert_eq!(fld(&packet, "diff_sha256: "), full);
    let marker = "## Omitted non-security files\n";
    let pos = packet.find(marker).unwrap();
    let tail = &packet[pos + marker.len()..];
    let lines: Vec<&str> = tail.lines().take_while(|l| l.starts_with("- ")).collect();
    assert_eq!(lines.len(), omitted.len(), "{tail}");
    for path in &omitted {
        let line = lines
            .iter()
            .find(|l| l.starts_with(&format!("- {path} ")))
            .unwrap();
        let oid = git(&repo, &["rev-parse", &format!("HEAD:{path}")]);
        let parts: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(parts[2], format!("blob={oid}"), "{line}");
        assert_eq!(
            parts[3],
            format!("diff_sha256={}", perfile_sha(&repo, &mb, path)),
            "{line}"
        );
    }
    let source = t.j("source.diff");
    fs::write(&source, "arbitrary source\n").unwrap();
    let pc = |p: &Path| {
        pk!(
            &t, &repo, p, "security", &head, &source, &mb, "high", &head, &evid, &full
        )
    };
    let ec = |p: &Path| ef!(&t, &repo, &evid, p, "security", "high", &head, &source, "");
    assert_eq!(pc(&pp), 0);
    assert_eq!(ec(&pp).0, 0);
    let bad = |name: &str, content: String| {
        let p = t.j(name);
        fs::write(&p, content).unwrap();
        assert_ne!(pc(&p), 0);
    };
    let flip = |text: &str, idx: usize| {
        let mut bad = text.to_string();
        let r = if text.as_bytes()[idx] == b'0' {
            "1"
        } else {
            "0"
        };
        bad.replace_range(idx..idx + 1, r);
        bad
    };
    let oid_pos = packet[pos..].find("blob=").unwrap() + pos + 5;
    bad("bad-oid.md", flip(&packet, oid_pos));
    let sha_pos = packet[pos..].find("diff_sha256=").unwrap() + pos + 12;
    bad("bad-pf.md", flip(&packet, sha_pos));
    bad(
        "forged.md",
        packet.replacen("- snap.snap ", "- AGENTS.md ", 1),
    );
    let extra = format!(
        "{packet}- AGENTS.md blob={} diff_sha256={}\n",
        "0".repeat(40),
        "0".repeat(64)
    );
    bad("extra.md", extra);
    let all_repo = init_repo(&t, "all");
    commit(&all_repo, &[("Cargo.lock", "lock\n")], "lock only");
    let ah = git(&all_repo, &["rev-parse", "HEAD"]);
    let amb = mb_of(&all_repo);
    let afull = fullsha(&all_repo, &amb, "HEAD");
    let aev = evdir(&t, "aevid");
    ck(&build(&t, &all_repo, &aev, &sec), 0);
    let ap = aev.join("packet-security.md");
    let atext = fs::read_to_string(&ap).unwrap();
    assert!(atext.contains("(all changed files omitted by the security filter)"));
    let apk = |p: &Path| {
        pk!(
            &t, &all_repo, p, "security", &ah, &source, &amb, "high", &ah, &aev, &afull
        )
    };
    assert_eq!(apk(&ap), 0);
    assert_eq!(
        ef!(
            &t, &all_repo, &aev, &ap, "security", "high", &ah, &source, ""
        )
        .0,
        0
    );
}

fn mk_delta(t: &Temp, name: &str, delta: &str, mb: &str, tamper: bool) -> PathBuf {
    let evid = evdir(t, name);
    fs::write(evid.join("facts.md"), "facts\n").unwrap();
    let doc = json!({"structured_output":{"gate":"review","head_sha":delta,"verdict":"fail","summary":"prior","findings":[{"severity":"important","location":"src/a.txt:1","failure_scenario":"boom","evidence":"proof"}]}});
    let fname = format!("review-{delta}.json");
    fs::write(
        evid.join(&fname),
        format!("{}\n", serde_json::to_string(&doc).unwrap()),
    )
    .unwrap();
    let fsha = sha_file(&evid.join(&fname));
    append_row(
        &evid,
        &json!({"gate":"plan","status":"ok","verdict":"pass","key":"plan-k","head_sha":"","base_sha":"","file_sha256":""}),
    );
    append_row(
        &evid,
        &json!({"gate":"review","tier":"medium","status":"ok","verdict":"fail","provenance_mode":"t3-verified","key":delta,"head_sha":delta,"base_sha":mb,"file":fname,"file_sha256":fsha}),
    );
    if tamper {
        fs::write(evid.join(&fname), "{}\n").unwrap();
    }
    evid
}

#[test]
fn build_packet_delta_prior_findings_and_packet_checks() {
    let t = Temp::new("bpdelta");
    let repo = init_repo(&t, "repo");
    let a = commit(&repo, &[("src/a.txt", "alpha\n")], "a");
    let head = commit(&repo, &[("src/b.txt", "beta\n")], "b");
    let mb = mb_of(&repo);
    let full = fullsha(&repo, &mb, "HEAD");
    let evid = mk_delta(&t, "ev", &a, &mb, false);
    let bd = |ev: &Path, args: &[&str]| build(&t, &repo, ev, args);
    let ba = |ev: &Path, flag: &str, val: &str| {
        bd(
            ev,
            &["review", "medium", flag, val, "--base", "origin/main"],
        )
    };
    let dargs = ["review", "medium", "--delta", "--base", "origin/main"];
    okb!(&t, &repo, &evid, &dargs);
    let pp = evid.join("packet-review.md");
    let good = fs::read_to_string(&pp).unwrap();
    assert_eq!(fld(&good, "delta_from: "), a);
    assert_eq!(fld(&good, "diff_sha256: "), full);
    assert_eq!(
        (fld(&good, "head: "), fld(&good, "base: ")),
        (head.clone(), mb.clone())
    );
    assert!(good.contains(&format!("## Prior findings (review at {a})")));
    assert!(good.contains("\"failure_scenario\": \"boom\""));
    let source = t.j("source.diff");
    fs::write(&source, "arbitrary\n").unwrap();
    let pc = |p: &Path| {
        pk!(
            &t, &repo, p, "review", &head, &source, &mb, "medium", &head, &evid, &full
        )
    };
    let ec = |p: &Path| ef!(&t, &repo, &evid, p, "review", "medium", &head, &source, "");
    assert_eq!(pc(&pp), 0);
    assert_eq!(ec(&pp).0, 0);
    okb!(
        &t,
        &repo,
        &evid,
        &[
            "review",
            "medium",
            "--delta-from",
            &a,
            "--base",
            "origin/main"
        ]
    );
    assert_eq!(fld(&fs::read_to_string(&pp).unwrap(), "delta_from: "), a);
    let ev2 = mk_delta(&t, "ev2", &a, &mb, false);
    ck(&ba(&ev2, "--delta-from", &"c".repeat(40)), 2);
    let ev3 = mk_delta(&t, "ev3", &a, &mb, true);
    ck(&ba(&ev3, "--delta-from", &a), 2);
    let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]);
    let side = git(&repo, &["commit-tree", &tree, "-m", "side"]);
    let ev4 = mk_delta(&t, "ev4", &side, &mb, false);
    ck(&ba(&ev4, "--delta-from", &side), 2);
    let ev5 = mk_delta(&t, "ev5", &head, &mb, false);
    ck(&bd(&ev5, &dargs), 2);
    let bad = |name: &str, content: &str| {
        let p = t.j(name);
        fs::write(&p, content).unwrap();
        assert_ne!(pc(&p), 0);
    };
    bad("bad-find.md", &good.replacen("\"boom\"", "\"tampered\"", 1));
    let stripped = match good.find("## Prior findings (review") {
        Some(pos) => good[..pos].to_string(),
        None => String::new(),
    };
    bad("stripped-find.md", &stripped);
    bad(
        "forged-delta.md",
        &good.replacen(
            &format!("delta_from: {a}"),
            &format!("delta_from: {side}"),
            1,
        ),
    );
    let dpos = good.find("diff_sha256: ").unwrap() + 13;
    let mut bad_sha = good.clone();
    let r = if good.as_bytes()[dpos] == b'0' {
        "1"
    } else {
        "0"
    };
    bad_sha.replace_range(dpos..dpos + 1, r);
    let bsp = t.j("bad-dsha.md");
    fs::write(&bsp, &bad_sha).unwrap();
    assert_ne!(pc(&bsp), 0);
    assert_ne!(ec(&bsp).0, 0);
    let efmsg = |name: &str, content: &str| {
        let p = t.j(name);
        fs::write(&p, content).unwrap();
        let o = ec(&p);
        assert_ne!(o.0, 0);
        o.2
    };
    let spoof = good.replacen("Effort: medium", "Effort: high", 1);
    assert!(efmsg("spoof.md", &spoof).contains("packet Effort header"));
    let want_bytes = git_out(&repo, &["diff", "--no-color", &mb, &head]);
    let want = t.j("want.diff");
    fs::write(&want, &want_bytes).unwrap();
    let legacy = format!(
        "Gate: review\nTier: medium\nEffort: medium\nkey: {head}\nhead: {head}\nbase_ref: origin/main\nbase: {mb}\n{}",
        String::from_utf8_lossy(&want_bytes)
    );
    let lp = t.j("legacy.md");
    fs::write(&lp, &legacy).unwrap();
    assert_eq!(
        pk!(
            &t, &repo, &lp, "review", &head, &want, &mb, "medium", &head, &evid, &full
        ),
        0
    );
    assert_eq!(
        ef!(&t, &repo, &evid, &lp, "review", "medium", &head, &want, "").0,
        0
    );
    fs::write(&pp, &bad_sha).unwrap();
    let line = format!(
        "--evid {} --gate review --tier medium --key {head} --expected-head {head} --facts-sha x --base-ref origin/main --base-sha {mb} --source {} --diff-sha {full} --repo repo --skill {} --effort medium --from-child --child-thread c1 --parent-thread p1",
        evid.display(),
        source.display(),
        sk()
    );
    let mut full_args = vec!["gate", "--skill-dir", sk()];
    let tokens: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    full_args.extend(tokens.iter().map(String::as_str));
    let mut ex = base_env(&t);
    ex.push(e("T3_ACP_MCP_NODE", ""));
    ck(&run(bin(), &full_args, &repo, &ex), 2);
    let r = last_row(&evid);
    assert!(r["reason"].as_str().unwrap().contains("diff_sha256"));
}
