use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
fn sl(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}
fn disp(t: &Temp, cwd: &Path, ev: &str, c: &str, extra: &str) -> Out {
    gate_call(
        t,
        cwd,
        &format!(
            "dispatch-args --evid {ev} --gate plan --tier medium --key k --caps-file {c} {extra}"
        ),
        false,
    )
}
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
trait Ps {
    fn s(&self) -> &str;
}
impl Ps for Path {
    fn s(&self) -> &str {
        self.to_str().unwrap()
    }
}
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
    S.get_or_init(|| skill().s().to_string())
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
#[cfg(unix)]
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
        e("HOME", t.j("home").s()),
        e("XDG_STATE_HOME", t.j("state").s()),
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
    git(&t.p, &["init", "-q", "--bare", origin.s()]);
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "T"]);
    git(&repo, &["config", "user.email", "t@e"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["remote", "add", "origin", origin.s()]);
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
            json!({
                "providerInstanceId": inst,
                "driverKind": dk,
                "canRunChildTask": true,
                "models": [{"id": model}]
            })
        })
        .collect();
    serde_json::to_string(&json!({"providers": providers})).unwrap()
}
fn node_script(t: &Temp) -> PathBuf {
    let p = t.j("acp");
    fs::write(&p, r#"#!/usr/bin/env bash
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
"#,).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}
fn build(t: &Temp, repo: &Path, evid: &Path, args: &[&str]) -> Out {
    let script = skill().join("scripts/build-packet.sh");
    let mut argv = vec![script.s()];
    argv.extend_from_slice(args);
    let mut envs = base_env(t);
    envs.push(e("EVID", evid.s()));
    run("bash", &argv, repo, &envs)
}
fn gate_run(t: &Temp, repo: &Path, evid: &Path, args: &[&str], extra: &[(String, String)]) -> Out {
    let script = skill().join("scripts/gate.sh");
    let mut argv = vec![script.s()];
    argv.extend_from_slice(args);
    let mut envs = base_env(t);
    envs.push(e("EVID", evid.s()));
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
        e("T3_ACP_MCP_NODE", node.s()),
        e("REC", rec.s()),
        e("INST", inst),
        e("MODEL", model),
        e("OPTION", opt),
        e("EFF", eff),
        e("CAPS_JSON", cap),
    ]
}
fn wr(p: &Path, d: impl AsRef<[u8]>) {
    fs::write(p, d).unwrap();
}
fn gc(t: &Temp, cwd: &Path, line: &str) -> Out {
    gate_call(t, cwd, line, false)
}
fn hd(t: &Temp, e: &str, b: bool, x: &[&str]) -> Out {
    helper_disp(t, e, b, x, &[])
}
fn fc(
    c: (&Temp, &Path, &Path),
    gt: (&str, &str),
    child: &str,
    rn: (&Path, &Path),
    inst: &str,
    mpe: (&str, &str, &str),
    cp: &str,
) -> Out {
    let ex = fc_env(rn.1, rn.0, inst, mpe.0, mpe.1, mpe.2, cp);
    let args = [
        gt.0,
        gt.1,
        "--from-child",
        "--child-thread",
        child,
        "--parent-thread",
        "p1",
    ];
    gate_run(c.0, c.1, c.2, &args, &ex)
}
fn okb(t: &Temp, repo: &Path, evid: &Path, args: &[&str]) {
    ck(&build(t, repo, evid, args), 0);
}
#[cfg(unix)]
fn okf(
    c: (&Temp, &Path, &Path),
    gt: (&str, &str),
    child: &str,
    rn: (&Path, &Path),
    inst: &str,
    mpe: (&str, &str, &str),
    cp: &str,
) {
    ck(&fc(c, gt, child, rn, inst, mpe, cp), 0);
}
fn pk(
    t: &Temp,
    cwd: &Path,
    pkt: &Path,
    a: (&str, &str, &str),
    b: (&Path, &str, &str, &Path, &str),
) -> i32 {
    let (gate, key, tier) = a;
    let (src, base, head, evid, dsha) = b;
    let line = format!(
        "packet-check {} {} {} {} {} {} {} 0 {} {}",
        pkt.display(),
        gate,
        key,
        src.display(),
        base,
        tier,
        head,
        evid.display(),
        dsha
    );
    gate_call(t, cwd, &line, false).0
}
fn ef(t: &Temp, cwd: &Path, pkt: &Path, a: (&str, &str, &str), b: (&Path, &Path, &str)) -> Out {
    let (gate, tier, key) = a;
    let (evid, src, high) = b;
    let line = format!(
        "effort-check {} {} {} {} {} {} 0 {}",
        evid.display(),
        pkt.display(),
        gate,
        tier,
        key,
        src.display(),
        high
    );
    gate_call(t, cwd, &line, high.is_empty())
}
fn plan_rec(evid: &Path, files: &[&str]) -> PathBuf {
    recp(
        evid,
        &json!({"gate":"plan","tier":"medium","acceptance_criteria":["a"],"design":"d","files":files,"tests":["t"],"risks":[],"rollback":"r"}),
    )
}
#[cfg(unix)]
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
#[cfg(unix)]
#[test]
fn contract_eight_and_wrappers_reject_contract_seven() {
    let t = Temp::new("contract");
    let o = run(bin(), &["--contract"], &t.p, &[]);
    ck(&o, 0);
    assert_eq!(o.1.trim(), "8");
    let old = t.j("old");
    wr(&old, "#!/bin/sh\necho 7\n");
    fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
    let c = format!(
        ". {}/scripts/ds-skills.sh; ds_skills --contract",
        skill().display()
    );
    let env = [e("DS_SKILLS_BIN", old.s())];
    let o = run("bash", &["-c", &c], &t.p, &env);
    ck(&o, 127);
    assert!(o.2.contains("older than contract 8"), "{}", o.2);
    let ev = evdir(&t, "ev");
    wr(&ev.join("facts.md"), "facts\n");
    let sc = skill().join("scripts/build-packet.sh");
    let env = [e("EVID", ev.s()), e("DS_SKILLS_BIN", old.s())];
    let o = run("bash", &[sc.s(), "plan", "medium"], &t.p, &env);
    ck(&o, 2);
    let txt = both(&o);
    let want = "build-packet: ds-skills missing or older than contract 8";
    assert_eq!(
        txt.lines().filter(|l| l.starts_with(want)).count(),
        1,
        "{txt}"
    );
    assert!(!ev.join("packet-plan.md").exists());
}
#[cfg(unix)]
#[test]
fn gate_from_child_happy_path_all_gates() {
    let t = Temp::new("fc");
    let r = init_repo(&t, "repo");
    let n = node_script(&t);
    let h = commit(&r, &[("src/a.txt", "feature\n")], "feat");
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (_, rm, ro, _, re) = routing("review", "medium", false);
    let (_, sm, so, _, se) = routing("security", "high", false);
    let (_, em, eo, _, ee) = routing("epoch", "high", false);
    let cp = caps(&[(&pm, &pdk, "a"), (&pm, &pdk, "b")]);
    let v = evdir(&t, "plan");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let k = sha_file(&v.join("facts.md"));
    let rec = plan_rec(&v, &["src/a.txt"]);
    okf(
        (&t, &r, &v),
        ("plan", "medium"),
        "c",
        (&rec, &n),
        "a",
        (&pm, &po, &pe),
        &cp,
    );
    let raw = v.join(format!("raw-plan-{k}.json"));
    let mode = fs::metadata(&raw).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(v.join(format!("plan-{k}.json")).is_file());
    let row = last_row(&v);
    let got = (row["status"].as_str(), row["provenance_mode"].as_str());
    assert_eq!(got, (Some("ok"), Some("t3-verified")));
    assert_eq!(row["session_id"], "c");
    let v = evdir(&t, "review");
    okb(&t, &r, &v, &["review", "medium", "--base", "origin/main"]);
    let rec = gate_rec(&v, "review", &h, "pass");
    okf(
        (&t, &r, &v),
        ("review", "medium"),
        "c",
        (&rec, &n),
        "a",
        (&rm, &ro, &re),
        &cp,
    );
    let (raw, out) = (format!("raw-review-{h}.json"), format!("review-{h}.json"));
    assert!(v.join(raw).is_file() && v.join(out).is_file());
    let v = evdir(&t, "security");
    okb(&t, &r, &v, &["security", "high", "--base", "origin/main"]);
    let rec = gate_rec(&v, "security", &h, "pass");
    okf(
        (&t, &r, &v),
        ("security", "high"),
        "c",
        (&rec, &n),
        "a",
        (&sm, &so, &se),
        &cp,
    );
    let (raw, out) = (
        format!("raw-security-{h}.json"),
        format!("security-{h}.json"),
    );
    assert!(v.join(raw).is_file() && v.join(out).is_file());
    let v = evdir(&t, "epoch");
    wr(&v.join("epoch.md"), "request\n");
    let row = json!({"gate":"review","tier":"high","status":"blocked","verdict":"","reason":"round cap after re-plan"});
    append_row(&v, &row);
    okb(&t, &r, &v, &["epoch", "high"]);
    let ek = sha_file(&v.join("epoch.md"));
    let rec = gate_rec(&v, "epoch", &ek, "pass");
    okf(
        (&t, &r, &v),
        ("epoch", "high"),
        "c",
        (&rec, &n),
        "a",
        (&em, &eo, &ee),
        &cp,
    );
    let (raw, out) = (format!("raw-epoch-{ek}.json"), format!("epoch-{ek}.json"));
    assert!(v.join(raw).is_file() && v.join(out).is_file());
}
#[cfg(unix)]
#[test]
fn gate_from_child_rejects_flag_mix_and_symlink_raw() {
    let t = Temp::new("fcneg");
    let r = init_repo(&t, "repo");
    let n = node_script(&t);
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let k = sha_file(&v.join("facts.md"));
    let rec = plan_rec(&v, &["f"]);
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let cp = caps(&[(&pm, &pdk, "a")]);
    let calls = t.j("calls");
    let mut ex = fc_env(&n, &rec, "a", &pm, &po, &pe, &cp);
    ex.push(e("ACP_CALLS", calls.s()));
    let g = |a: &str| gate_run(&t, &r, &v, &sl(a), &ex);
    let rs = rec.s();
    let line =
        format!("plan medium --from-child --record {rs} --child-thread c --parent-thread p1");
    ck(&g(&line), 2);
    ck(
        &g("plan medium --from-child --preflight --child-thread c --parent-thread p1"),
        2,
    );
    assert!(!calls.exists() || fs::read_to_string(&calls).unwrap().is_empty());
    let tgt = t.j("target.json");
    wr(&tgt, "keep\n");
    std::os::unix::fs::symlink(&tgt, v.join(format!("raw-plan-{k}.json"))).unwrap();
    ck(
        &g("plan medium --from-child --child-thread c --parent-thread p1"),
        2,
    );
    assert_eq!(fs::read_to_string(&tgt).unwrap(), "keep\n");
    assert!(!v.join(format!("plan-{k}.json")).exists());
}
#[test]
fn gate_from_child_invalid_output_retries_then_blocks() {
    let t = Temp::new("fcretry");
    let r = init_repo(&t, "repo");
    let n = node_script(&t);
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let rec = v.join("rec.json");
    wr(&rec, "[1,2,3]\n");
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let cp = caps(&[(&pm, &pdk, "a")]);
    ck(
        &fc(
            (&t, &r, &v),
            ("plan", "medium"),
            "c1",
            (&rec, &n),
            "a",
            (&pm, &po, &pe),
            &cp,
        ),
        2,
    );
    ck(
        &fc(
            (&t, &r, &v),
            ("plan", "medium"),
            "c2",
            (&rec, &n),
            "a",
            (&pm, &po, &pe),
            &cp,
        ),
        3,
    );
    assert_eq!(last_row(&v)["reason"], "invalid output after retry");
}
#[test]
fn gate_from_child_refuses_downgrades_dirty_tree_and_early_fallback() {
    let t = Temp::new("fcdown");
    let r = init_repo(&t, "repo");
    let n = node_script(&t);
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (_, fm, fo, fdk, fe) = routing("plan", "medium", true);
    let cp = caps(&[(&pm, &pdk, "a"), (&fm, &fdk, "op-a")]);
    let opt_want = format!("child {po}");
    let cases: [(&str, &str, &str, &str, &str, &str); 5] = [
        ("model", "gemini-4-pro", &po, &pe, "a", "child model"),
        ("effort", &pm, &po, "low", "a", opt_want.as_str()),
        ("account", &pm, &po, &pe, "ghost", "not a live"),
        ("fallback", &fm, &fo, &fe, "op-a", "last-resort only"),
        ("dirty", &pm, &po, &pe, "a", "dirty"),
    ];
    for (name, model, opt, eff, inst, want) in cases {
        let v = evdir(&t, name);
        wr(&v.join("facts.md"), "facts\n");
        okb(&t, &r, &v, &["plan", "medium"]);
        let k = sha_file(&v.join("facts.md"));
        let rec = plan_rec(&v, &["f"]);
        if name == "dirty" {
            wr(&r.join("src/base.txt"), "dirty\n");
        }
        let o = fc(
            (&t, &r, &v),
            ("plan", "medium"),
            "c",
            (&rec, &n),
            inst,
            (model, opt, eff),
            &cp,
        );
        ck(&o, 2);
        let txt = if name == "dirty" {
            both(&o)
        } else {
            last_row(&v)["reason"].as_str().unwrap().to_string()
        };
        assert!(txt.contains(want), "{name}: {txt}");
        assert!(!v.join(format!("plan-{k}.json")).exists());
        if name == "dirty" {
            git(&r, &["checkout", "-q", "--", "src/base.txt"]);
        }
    }
}
#[test]
fn dispatch_args_position_caps_live_parent_and_slots() {
    let t = Temp::new("dispatch");
    let n = node_script(&t);
    let v = evdir(&t, "ev");
    let (route, model, opt, dk, effort) = routing("plan", "medium", false);
    let c3 = caps(&[
        (&model, &dk, "p-a"),
        (&model, &dk, "p-b"),
        (&model, &dk, "p-c"),
    ]);
    let cf = t.j("caps.json");
    wr(&cf, &c3);
    let (cs, es) = (cf.s(), v.s());
    let d = |ex: &str| disp(&t, &t.p, es, cs, ex);
    let o = d("");
    ck(&o, 0);
    let schema_text = fs::read_to_string(skill().join("plan-schema.json")).unwrap();
    let schema: Value = serde_json::from_str(&schema_text).unwrap();
    let mut exp = json!({"target":{"providerInstanceId":"p-a","model":model,"options":{}},"route":route,"driver_kind":dk,"effort":effort,"effort_triggers":[],"fallback":false,"outputSchema":schema});
    exp["target"]["options"][&opt] = json!(effort);
    assert_eq!(jout(&o), exp);
    let calls = t.j("calls");
    let ex = [
        e("T3_ACP_MCP_NODE", n.s()),
        e("CAPS_JSON", &c3),
        e("ACP_CALLS", calls.s()),
    ];
    let live = helper_disp(&t, es, false, &[], &ex);
    ck(&live, 0);
    assert!(
        fs::read_to_string(&calls)
            .unwrap()
            .contains("orchestrator_capabilities")
    );
    let c2 = caps(&[(&model, &dk, "p-a"), (&model, &dk, "p-b")]);
    let cf2 = t.j("caps2.json");
    wr(&cf2, &c2);
    let cs2 = cf2.s();
    let o = disp(&t, &t.p, es, cs2, "--parent-instance p-a");
    ck(&o, 0);
    assert_eq!(jout(&o)["target"]["providerInstanceId"], "p-b");
    for a in ["p-a", "p-a", "p-b"] {
        let row = json!({"gate":"plan","status":"ok","key":"k","model":model,"account":a});
        append_row(&v, &row);
    }
    let o = disp(&t, &t.p, es, cs2, "");
    ck(&o, 0);
    assert_eq!(jout(&o)["target"]["providerInstanceId"], "p-b");
    let v2 = evdir(&t, "ev2");
    let es2 = v2.s();
    for (slot, want) in [("0", "p-a"), ("1", "p-b"), ("2", "p-c"), ("3", "p-a")] {
        let ex = format!("--slot {slot}");
        let o = disp(&t, &t.p, es2, cs, &ex);
        ck(&o, 0);
        let got = jout(&o)["target"]["providerInstanceId"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(got, want, "slot {slot}");
    }
    ck(&disp(&t, &t.p, es2, "missing", ""), 2);
    let o = disp(&t, &t.p, es2, cs, "--high-effort bogus");
    ck(&o, 2);
    let bad = t.j("badcaps.json");
    wr(&bad, "{\n");
    let bs = bad.s();
    ck(&disp(&t, &t.p, es2, bs, ""), 2);
    let env = base_env(&t);
    let l1 = format!(
        "gate --skill-dir {} dispatch-args --evid {es2} --gate plan --tier medium --key k --caps-file {cs} --skill-dir {}",
        sk(),
        sk()
    );
    let l2 = format!(
        "gate dispatch-args --evid {es2} --gate plan --tier medium --key k --caps-file {cs}"
    );
    for line in [l1, l2] {
        let a: Vec<&str> = line.split_whitespace().collect();
        ck(&run(bin(), &a, &t.p, &env), 2);
    }
}
#[test]
fn dispatch_args_last_resort_exhaustion_and_reactive_round() {
    let t = Temp::new("dispatch2");
    let v = evdir(&t, "ev");
    let (route, model, _opt, dk, effort) = routing("plan", "medium", false);
    let (froute, fmodel, fopt, fdk, feff) = routing("plan", "medium", true);
    let c = caps(&[
        (&model, &dk, "p-a"),
        (&model, &dk, "p-b"),
        (&fmodel, &fdk, "op-a"),
    ]);
    let cf = t.j("caps.json");
    wr(&cf, &c);
    let es = v.s();
    let cs = cf.s();
    let call = || disp(&t, &t.p, es, cs, "");
    let o = call();
    ck(&o, 0);
    assert_eq!(jout(&o)["target"]["providerInstanceId"], "p-a");
    let row = |key: &str, stat: &str, reason: &str, m: &str, a: &str| json!({"gate":"plan","key":key,"status":stat,"reason":reason,"model":m,"account":a});
    let u = "usage_limit";
    let invalid = "invalid";
    append_row(&v, &row("k", invalid, u, &model, "p-a"));
    let o = call();
    ck(&o, 0);
    let j = jout(&o);
    assert_eq!(j["route"], route);
    assert_eq!(j["target"]["providerInstanceId"], "p-b");
    assert_eq!(j["fallback"], false);
    append_row(&v, &row("k", invalid, u, &model, "p-b"));
    let o = call();
    ck(&o, 0);
    let j = jout(&o);
    assert_eq!(j["route"], froute);
    assert_eq!(j["target"]["model"], fmodel);
    assert_eq!(j["target"]["providerInstanceId"], "op-a");
    assert_eq!(j["target"]["options"][&fopt], feff);
    assert_eq!(j["driver_kind"], fdk);
    assert_eq!(j["fallback"], true);
    assert_eq!(j["effort"], effort);
    append_row(&v, &row("k", invalid, u, &fmodel, "op-a"));
    ck(&call(), 3);
    let v2 = evdir(&t, "ev2");
    append_row(&v2, &json!({"gate":"plan","status":"ok","verdict":"pass"}));
    append_row(
        &v2,
        &json!({"gate":"review","status":"ok","verdict":"fail"}),
    );
    append_row(
        &v2,
        &json!({"gate":"review","status":"ok","verdict":"pass"}),
    );
    let (_, rm, ro, rdk, rbase) = routing("review", "medium", false);
    let rcf = t.j("rcaps.json");
    wr(&rcf, caps(&[(&rm, &rdk, "p-a")]));
    let e2 = v2.s();
    let c2 = rcf.s();
    let line =
        format!("dispatch-args --evid {e2} --gate review --tier medium --key k2 --caps-file {c2}");
    let o = gc(&t, &t.p, &line);
    ck(&o, 0);
    let j = jout(&o);
    assert_eq!(rbase, "medium");
    assert_eq!(j["effort"], "high");
    assert_eq!(j["target"]["options"][&ro], "high");
    assert_eq!(j["effort_triggers"], json!(["reactive-round"]));
}
#[test]
fn build_packet_u8_u3_fallback_and_oversize_cap() {
    let t = Temp::new("bpctx");
    let r = init_repo(&t, "repo");
    commit(&r, &[("src/a.txt", "feature\n")], "feat");
    let v = evdir(&t, "ev");
    let b = |a: &str| build(&t, &r, &v, &sl(a));
    ck(&b("review medium --base origin/main"), 0);
    let p = fs::read_to_string(v.join("packet-review.md")).unwrap();
    assert!(p.contains("diff_context: 8"));
    let m = mb_of(&r);
    let want = fullsha(&r, &m, "HEAD");
    assert_eq!(fld(&p, "diff_sha256: "), want);
    assert!(p.len() <= 122880);
    let big = init_repo(&t, "big");
    let mut base = String::new();
    for i in 0..3000 {
        base.push_str(&format!("line {i:04} {}\n", "x".repeat(40)));
    }
    commit(&big, &[("big.txt", &base)], "big base");
    git(&big, &["push", "-q", "origin", "main"]);
    let mut ch = String::new();
    for i in 0..3000 {
        let (w, c) = if i % 20 == 0 {
            ("changed", "y")
        } else {
            ("line", "x")
        };
        ch.push_str(&format!("{w} {i:04} {}\n", c.repeat(40)));
    }
    commit(&big, &[("big.txt", &ch)], "big change");
    let bv = evdir(&t, "bigev");
    ck(
        &build(&t, &big, &bv, &sl("review medium --base origin/main")),
        0,
    );
    let bp = fs::read_to_string(bv.join("packet-review.md")).unwrap();
    assert!(bp.contains("diff_context: 3"), "len {}", bp.len());
    let over = evdir(&t, "over");
    wr(&over.join("facts.md"), "x".repeat(204900));
    ck(&build(&t, &t.p, &over, &sl("plan medium")), 2);
    assert!(!over.join("packet-plan.md").exists());
}
#[cfg(unix)]
#[test]
fn build_packet_security_omission_and_tamper_rejection() {
    let t = Temp::new("bpsec");
    let r = init_repo(&t, "repo");
    let omitted: Vec<&str> = concat!(
        "snap.snap package-lock.json bun.lock bun.lockb pnpm-lock.yaml ",
        "yarn.lock Cargo.lock styles.css docs/guide.md"
    )
    .split(' ')
    .collect();
    let kept: Vec<&str> = concat!(
        "AGENTS.md CLAUDE.md .claude/settings.md .agents/rules.md ",
        ".opencode/agent.md .github/workflows/ci.md bin/tool.md ",
        "link.md src/a.ts"
    )
    .split(' ')
    .collect();
    for path in omitted.iter().chain(kept.iter()) {
        if *path == "link.md" {
            continue;
        }
        let p = r.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        wr(&p, format!("content {path}\n"));
    }
    fs::set_permissions(r.join("bin/tool.md"), fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("docs/guide.md", r.join("link.md")).unwrap();
    git(&r, &["add", "-A"]);
    git(&r, &["commit", "-q", "-m", "security files"]);
    let head = git(&r, &["rev-parse", "HEAD"]);
    let mb = mb_of(&r);
    let full = fullsha(&r, &mb, "HEAD");
    let v = evdir(&t, "ev");
    let sec = ["security", "high", "--base", "origin/main"];
    okb(&t, &r, &v, &sec);
    let pp = v.join("packet-security.md");
    let p = fs::read_to_string(&pp).unwrap();
    assert_eq!(fld(&p, "diff_sha256: "), full);
    let marker = "## Omitted non-security files\n";
    let pos = p.find(marker).unwrap();
    let tail = &p[pos + marker.len()..];
    let lines: Vec<&str> = tail.lines().take_while(|l| l.starts_with("- ")).collect();
    assert_eq!(lines.len(), omitted.len(), "{tail}");
    for path in &omitted {
        let line = lines
            .iter()
            .find(|l| l.starts_with(&format!("- {path} ")))
            .unwrap();
        let oid = git(&r, &["rev-parse", &format!("HEAD:{path}")]);
        let parts: Vec<&str> = line.split_whitespace().collect();
        let (wb, ws) = (
            format!("blob={oid}"),
            format!("diff_sha256={}", perfile_sha(&r, &mb, path)),
        );
        assert_eq!(parts[2], wb, "{line}");
        assert_eq!(parts[3], ws, "{line}");
    }
    let src = t.j("source.diff");
    wr(&src, "arbitrary source\n");
    let pc = |q: &Path| {
        pk(
            &t,
            &r,
            q,
            ("security", &head, "high"),
            (&src, &mb, &head, &v, &full),
        )
    };
    let ec = |q: &Path| ef(&t, &r, q, ("security", "high", &head), (&v, &src, ""));
    assert_eq!(pc(&pp), 0);
    assert_eq!(ec(&pp).0, 0);
    let bad = |name: &str, content: String| {
        let q = t.j(name);
        wr(&q, content);
        assert_ne!(pc(&q), 0);
    };
    let flip = |text: &str, idx: usize| {
        let mut b = text.to_string();
        let r = if text.as_bytes()[idx] == b'0' {
            "1"
        } else {
            "0"
        };
        b.replace_range(idx..idx + 1, r);
        b
    };
    let oid_pos = p[pos..].find("blob=").unwrap() + pos + 5;
    bad("bad-oid.md", flip(&p, oid_pos));
    let sha_pos = p[pos..].find("diff_sha256=").unwrap() + pos + 12;
    bad("bad-pf.md", flip(&p, sha_pos));
    bad("forged.md", p.replacen("- snap.snap ", "- AGENTS.md ", 1));
    let extra = format!(
        "{p}- AGENTS.md blob={} diff_sha256={}\n",
        "0".repeat(40),
        "0".repeat(64)
    );
    bad("extra.md", extra);
    let ar = init_repo(&t, "all");
    commit(&ar, &[("Cargo.lock", "lock\n")], "lock only");
    let ah = git(&ar, &["rev-parse", "HEAD"]);
    let amb = mb_of(&ar);
    let af = fullsha(&ar, &amb, "HEAD");
    let av = evdir(&t, "aevid");
    okb(&t, &ar, &av, &sec);
    let ap = av.join("packet-security.md");
    assert!(
        fs::read_to_string(&ap)
            .unwrap()
            .contains("(all changed files omitted by the security filter)")
    );
    let got = pk(
        &t,
        &ar,
        &ap,
        ("security", &ah, "high"),
        (&src, &amb, &ah, &av, &af),
    );
    assert_eq!(got, 0);
    assert_eq!(
        ef(&t, &ar, &ap, ("security", "high", &ah), (&av, &src, "")).0,
        0
    );
}
fn mk_delta(t: &Temp, name: &str, delta: &str, mb: &str, tamper: bool) -> PathBuf {
    let v = evdir(t, name);
    wr(&v.join("facts.md"), "facts\n");
    let finding = json!({"severity":"important","location":"src/a.txt:1","failure_scenario":"boom","evidence":"proof"});
    let doc = json!({"structured_output":{"gate":"review","head_sha":delta,"verdict":"fail","summary":"prior","findings":[finding]}});
    let fname = format!("review-{delta}.json");
    let body = format!("{}\n", serde_json::to_string(&doc).unwrap());
    wr(&v.join(&fname), body);
    let fsha = sha_file(&v.join(&fname));
    let plan = json!({"gate":"plan","status":"ok","verdict":"pass","key":"plan-k","head_sha":"","base_sha":"","file_sha256":""});
    append_row(&v, &plan);
    let row = json!({"gate":"review","tier":"medium","status":"ok","verdict":"fail","provenance_mode":"t3-verified","key":delta,"head_sha":delta,"base_sha":mb,"file":fname,"file_sha256":fsha});
    append_row(&v, &row);
    if tamper {
        wr(&v.join(&fname), "{}\n");
    }
    v
}
#[test]
fn build_packet_delta_prior_findings_and_packet_checks() {
    let t = Temp::new("bpdelta");
    let r = init_repo(&t, "repo");
    let a = commit(&r, &[("src/a.txt", "alpha\n")], "a");
    let h = commit(&r, &[("src/b.txt", "beta\n")], "b");
    let m = mb_of(&r);
    let f = fullsha(&r, &m, "HEAD");
    let v = mk_delta(&t, "ev", &a, &m, false);
    let b = |ev: &Path, args: &str| build(&t, &r, ev, &sl(args));
    let dargs = "review medium --delta --base origin/main";
    ck(&b(&v, dargs), 0);
    let pp = v.join("packet-review.md");
    let good = fs::read_to_string(&pp).unwrap();
    assert_eq!(fld(&good, "delta_from: "), a);
    assert_eq!(fld(&good, "diff_sha256: "), f);
    assert_eq!(fld(&good, "head: "), h);
    assert_eq!(fld(&good, "base: "), m);
    assert!(good.contains(&format!("## Prior findings (review at {a})")));
    assert!(good.contains("\"failure_scenario\": \"boom\""));
    let src = t.j("source.diff");
    wr(&src, "arbitrary\n");
    let pc = |q: &Path| pk(&t, &r, q, ("review", &h, "medium"), (&src, &m, &h, &v, &f));
    let ec = |q: &Path| ef(&t, &r, q, ("review", "medium", &h), (&v, &src, ""));
    assert_eq!(pc(&pp), 0);
    assert_eq!(ec(&pp).0, 0);
    let df = format!("review medium --delta-from {a} --base origin/main");
    ck(&b(&v, &df), 0);
    assert_eq!(fld(&fs::read_to_string(&pp).unwrap(), "delta_from: "), a);
    let v2 = mk_delta(&t, "ev2", &a, &m, false);
    let bad_a = format!(
        "review medium --delta-from {} --base origin/main",
        "c".repeat(40)
    );
    ck(&b(&v2, &bad_a), 2);
    let v3 = mk_delta(&t, "ev3", &a, &m, true);
    ck(&b(&v3, &df), 2);
    let tree = git(&r, &["rev-parse", "HEAD^{tree}"]);
    let side = git(&r, &["commit-tree", &tree, "-m", "side"]);
    let v4 = mk_delta(&t, "ev4", &side, &m, false);
    let sf = format!("review medium --delta-from {side} --base origin/main");
    ck(&b(&v4, &sf), 2);
    let v5 = mk_delta(&t, "ev5", &h, &m, false);
    ck(&b(&v5, dargs), 2);
    let bad = |name: &str, content: &str| {
        let q = t.j(name);
        wr(&q, content);
        assert_ne!(pc(&q), 0);
    };
    let bf = good.replacen("\"boom\"", "\"tampered\"", 1);
    bad("bad-find.md", &bf);
    let stripped = match good.find("## Prior findings (review") {
        Some(pos) => good[..pos].to_string(),
        None => String::new(),
    };
    bad("stripped-find.md", &stripped);
    let forged = good.replacen(
        &format!("delta_from: {a}"),
        &format!("delta_from: {side}"),
        1,
    );
    bad("forged-delta.md", &forged);
    let dpos = good.find("diff_sha256: ").unwrap() + 13;
    let mut bad_sha = good.clone();
    let bit = if good.as_bytes()[dpos] == b'0' {
        "1"
    } else {
        "0"
    };
    bad_sha.replace_range(dpos..dpos + 1, bit);
    let bsp = t.j("bad-dsha.md");
    wr(&bsp, &bad_sha);
    assert_ne!(pc(&bsp), 0);
    assert_ne!(ec(&bsp).0, 0);
    let efmsg = |name: &str, content: &str| {
        let q = t.j(name);
        wr(&q, content);
        let o = ec(&q);
        assert_ne!(o.0, 0);
        o.2
    };
    let spoof = good.replacen("Effort: medium", "Effort: high", 1);
    assert!(efmsg("spoof.md", &spoof).contains("packet Effort header"));
    let wb = git_out(&r, &["diff", "--no-color", &m, &h]);
    let want = t.j("want.diff");
    wr(&want, &wb);
    let txt = String::from_utf8_lossy(&wb);
    let legacy = format!(
        "Gate: review\nTier: medium\nEffort: medium\nkey: {h}\nhead: {h}\nbase_ref: origin/main\nbase: {m}\n{txt}"
    );
    let lp = t.j("legacy.md");
    wr(&lp, legacy);
    assert_eq!(
        pk(
            &t,
            &r,
            &lp,
            ("review", &h, "medium"),
            (&want, &m, &h, &v, &f)
        ),
        0
    );
    assert_eq!(
        ef(&t, &r, &lp, ("review", "medium", &h), (&v, &want, "")).0,
        0
    );
    wr(&pp, &bad_sha);
    let line = format!(
        "--evid {} --gate review --tier medium --key {h} --expected-head {h} --facts-sha x --base-ref origin/main --base-sha {m} --source {} --diff-sha {f} --repo repo --skill {} --effort medium --from-child --child-thread c1 --parent-thread p1",
        v.display(),
        src.display(),
        sk()
    );
    let mut fa = vec!["gate", "--skill-dir", sk()];
    let toks: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    fa.extend(toks.iter().map(String::as_str));
    let mut ex = base_env(&t);
    ex.push(e("T3_ACP_MCP_NODE", ""));
    ck(&run(bin(), &fa, &r, &ex), 2);
    assert!(
        last_row(&v)["reason"]
            .as_str()
            .unwrap()
            .contains("diff_sha256")
    );
}
fn rewrite_second_row(evid: &Path, edit: &dyn Fn(&mut Value)) {
    let path = evid.join("gates.log");
    let mut lines: Vec<String> = fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    let mut row: Value = serde_json::from_str(&lines[1]).unwrap();
    edit(&mut row);
    lines[1] = serde_json::to_string(&row).unwrap();
    wr(&path, lines.join("\n") + "\n");
}
#[test]
fn review_injection_crlf() {
    let t = Temp::new("inj");
    let r = init_repo(&t, "repo");
    commit(&r, &[("src/a.txt", "feature\n")], "feat");
    let h = git(&r, &["rev-parse", "HEAD"]);
    let m = mb_of(&r);
    let v = evdir(&t, "ev");
    let f = fullsha(&r, &m, "HEAD");
    let want = git_out(&r, &["diff", "--no-color", &m, &h]);
    let src = t.j("want");
    wr(&src, &want);
    let pwn = t.j("pwn");
    let bad = format!("--output={}", pwn.display());
    let body = String::from_utf8_lossy(&want);
    for (n, hdr) in [
        ("a", format!("diff_sha256: {f}\n")),
        ("b", format!("diff_sha256: {f}\ndiff_context: 8\n")),
    ] {
        let p = t.j(n);
        let txt = format!(
            "Gate: review\nTier: medium\nEffort: medium\nkey: {h}\nhead: {bad}\nbase_ref: origin/main\nbase: {bad}\n{hdr}{body}"
        );
        wr(&p, txt);
        let a = [
            "packet-check",
            p.s(),
            "review",
            &h,
            src.s(),
            "",
            "medium",
            "",
            "0",
            v.s(),
            "",
        ];
        assert_ne!(gate_cli(&t, &a, &r, &[]).0, 0);
        assert!(!pwn.exists(), "{n}");
    }
    let c = init_repo(&t, "c");
    commit(&c, &[("x", "a\r\n\r\n")], "b");
    git(&c, &["push", "-q", "origin", "main"]);
    commit(&c, &[("x", "b\r\n\r\n"), ("docs/note.md", "doc\n")], "c");
    let ce = evdir(&t, "ce");
    let cp = t.j("csrc");
    wr(&cp, "x\n");
    okb(&t, &c, &ce, &["security", "high", "--base", "origin/main"]);
    let ch = git(&c, &["rev-parse", "HEAD"]);
    let cb = mb_of(&c);
    let cf = fullsha(&c, &cb, "HEAD");
    let p = ce.join("packet-security.md");
    assert!(
        fs::read_to_string(&p)
            .unwrap()
            .contains("## Omitted non-security files\n- docs/note.md")
    );
    assert_eq!(
        pk(
            &t,
            &c,
            &p,
            ("security", &ch, "high"),
            (&cp, &cb, &ch, &ce, &cf)
        ),
        0
    );
    assert_eq!(
        ef(&t, &c, &p, ("security", "high", &ch), (&ce, &cp, "")).0,
        0
    );
}
#[test]
fn review_facts_subdir_nonutf8() {
    let t = Temp::new("facts");
    let v = evdir(&t, "pev");
    wr(
        &v.join("facts.md"),
        "facts\n## Omitted non-security files\n",
    );
    okb(&t, &t.p, &v, &["plan", "medium"]);
    let pp = v.join("packet-plan.md");
    let k = sha_file(&v.join("facts.md"));
    let src = v.join("facts.md");
    assert_eq!(
        pk(
            &t,
            &t.p,
            &pp,
            ("plan", &k, "medium"),
            (&src, "x", "", &v, "")
        ),
        0
    );
    assert_eq!(
        ef(&t, &t.p, &pp, ("plan", "medium", &k), (&v, &src, "")).0,
        0
    );
    let r = init_repo(&t, "repo");
    commit(
        &r,
        &[("src/a.ts", "a\n"), ("docs/guide.md", "doc\n")],
        "files",
    );
    let sub = r.join("sub dir");
    let sv = evdir(&t, "sev");
    let ssrc = t.j("csrc");
    wr(&ssrc, "x\n");
    fs::create_dir_all(&sub).unwrap();
    okb(
        &t,
        &sub,
        &sv,
        &["security", "high", "--base", "origin/main"],
    );
    let sp = sv.join("packet-security.md");
    let sh = git(&r, &["rev-parse", "HEAD"]);
    let sm = mb_of(&r);
    let st = fs::read_to_string(&sp).unwrap();
    assert!(
        st.contains("- docs/guide.md blob=") && st.contains("diff --git a/src/a.ts"),
        "{st}"
    );
    let sf = fullsha(&r, &sm, &sh);
    assert_eq!(
        pk(
            &t,
            &sub,
            &sp,
            ("security", &sh, "high"),
            (&ssrc, &sm, &sh, &sv, &sf)
        ),
        0
    );
    assert_eq!(
        ef(&t, &sub, &sp, ("security", "high", &sh), (&sv, &ssrc, "")).0,
        0
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = init_repo(&t, "raw");
        let bad = std::ffi::OsStr::from_bytes(b"bad-\xff.md");
        let oid = git(&raw, &["hash-object", "-w", "src/base.txt"]);
        let mut cache = std::ffi::OsString::from(format!("100644,{oid},"));
        cache.push(bad);
        let gos = |a: &[&str], x: &std::ffi::OsStr| {
            let o = Command::new("git")
                .args(["-C", raw.s()])
                .args(a)
                .arg(x)
                .output()
                .unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        };
        gos(&["update-index", "--add", "--cacheinfo"], &cache);
        let tree = git(&raw, &["write-tree"]);
        let base = git(&raw, &["rev-parse", "HEAD"]);
        let newer = git(&raw, &["commit-tree", &tree, "-p", &base, "-m", "x"]);
        git(&raw, &["update-ref", "refs/heads/main", &newer]);
        gos(&["update-index", "--skip-worktree", "--"], bad);
        let rev = evdir(&t, "rev");
        let o = build(&t, &raw, &rev, &sl("security high --base origin/main"));
        ck(&o, 2);
        assert!(
            !rev.join("packet-security.md").exists() && o.2.contains("non-UTF-8"),
            "{o:?}"
        );
    }
}
#[test]
fn review_delta_anchor_from_child() {
    let t = Temp::new("anchors");
    let r = init_repo(&t, "repo");
    let a = commit(&r, &[("src/a.txt", "alpha\n")], "a");
    commit(&r, &[("src/b.txt", "beta\n")], "b");
    let m = mb_of(&r);
    let b = |ev: &Path, args: &str| build(&t, &r, ev, &sl(args));
    for name in ["tier", "prov", "ui"] {
        let ev = mk_delta(&t, name, &a, &m, false);
        rewrite_second_row(&ev, &|row| match name {
            "tier" => row["tier"] = json!("low"),
            "prov" => row["provenance_mode"] = json!(""),
            _ => row["ui"] = json!(false),
        });
        let ui = if name == "ui" { " --ui" } else { "" };
        let args = format!("review medium --delta-from {a} --base origin/main{ui}");
        ck(&b(&ev, &args), 2);
    }
    let n = node_script(&t);
    let v = evdir(&t, "fc");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let k = sha_file(&v.join("facts.md"));
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let cp = caps(&[(&pm, &pdk, "a")]);
    let valid = json!({"gate":"plan","tier":"medium","acceptance_criteria":["a"],"design":"d","files":["f"],"tests":["t"],"risks":[],"rollback":"r"});
    let w = recp(&v, &json!({"structured_output":valid, "extra":1}));
    ck(
        &fc(
            (&t, &r, &v),
            ("plan", "medium"),
            "cw",
            (&w, &n),
            "a",
            (&pm, &po, &pe),
            &cp,
        ),
        2,
    );
    let reason = last_row(&v)["reason"].as_str().unwrap().to_string();
    assert!(reason.contains("invalid output"));
    assert!(!v.join(format!("plan-{k}.json")).exists());
    #[cfg(unix)]
    {
        let tgt = t.j("target");
        let sym = v.join(format!("plan-{k}.json"));
        wr(&tgt, "keep\n");
        std::os::unix::fs::symlink(&tgt, &sym).unwrap();
        let rec = plan_rec(&v, &["f"]);
        let o = fc(
            (&t, &r, &v),
            ("plan", "medium"),
            "cs",
            (&rec, &n),
            "a",
            (&pm, &po, &pe),
            &cp,
        );
        assert_ne!(o.0, 0);
        assert_eq!(fs::read_to_string(&tgt).unwrap(), "keep\n");
        fs::remove_file(&sym).unwrap();
    }
    let evs = v.s();
    let line = format!(
        "--evid {evs} --gate plan --tier medium --key ../evil --from-child --child-thread c --parent-thread p1"
    );
    ck(&gc(&t, &t.p, &line), 2);
    assert_eq!(last_row(&v)["reason"], "invalid raw output key");
}
#[test]
fn review_flags_tier_dispatch() {
    let t = Temp::new("flags");
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "body\nTier: low\nTier: high\n");
    okb(&t, &t.p, &v, &["plan", "medium"]);
    let k = sha_file(&v.join("facts.md"));
    let src = v.join("facts.md");
    let pp = v.join("packet-plan.md");
    let txt = fs::read_to_string(&pp).unwrap();
    wr(&pp, format!("Tier: low\n{txt}"));
    assert_ne!(
        pk(
            &t,
            &t.p,
            &pp,
            ("plan", &k, "medium"),
            (&src, "x", "", &v, "")
        ),
        0
    );
    assert_ne!(
        ef(&t, &t.p, &pp, ("plan", "medium", &k), (&v, &src, "")).0,
        0
    );
    let body = format!(
        "Gate: plan\nTier: medium\nEffort: medium\nkey: {k}\nbody\nTier: low\nTier: high\n"
    );
    wr(&pp, body);
    let vs = v.s();
    let ps = pp.s();
    let ks = k.as_str();
    let a = ["effort-check", vs, ps, "plan", "medium", ks, "", "0", ""];
    ck(&gate_cli(&t, &a, &t.p, &[]), 0);
    let r = init_repo(&t, "repo");
    commit(&r, &[("src/a.txt", "a\n")], "a");
    let h = git(&r, &["rev-parse", "HEAD"]);
    let dev = evdir(&t, "dev");
    let (_, model, _, dk, eff) = routing("review", "medium", false);
    let cpath = t.j("caps.json");
    let cap = caps(&[(&model, &dk, "p-a"), (&model, &dk, "p-b")]);
    wr(&cpath, cap);
    wr(
        &dev.join("packet-review.md"),
        "Gate: review\nTier: medium\n\ndiff\nkey: bodykey\n",
    );
    let row = json!({"gate":"review","key":h,"status":"invalid","reason":"usage_limit","model":model,"account":"p-a"});
    append_row(&dev, &row);
    let ds = dev.s();
    let cs = cpath.s();
    let line = format!("dispatch-args --evid {ds} --gate review --tier medium --caps-file {cs}");
    let o = gc(&t, &r, &line);
    ck(&o, 0);
    assert_eq!(jout(&o)["target"]["providerInstanceId"], "p-b");
    assert_eq!(jout(&o)["effort"], eff);
    let cf = t.j("cf.json");
    wr(&cf, caps(&[(&model, &dk, "p-a")]));
    let cfs = cf.s();
    let uiarg = format!("--caps-file {cfs} --ui=1");
    let slotarg = format!("--caps-file {cfs} --slot=");
    for a in ["--caps-file=", uiarg.as_str(), slotarg.as_str()] {
        ck(&hd(&t, ds, true, &sl(a)), 2);
    }
    for a in [
        "review medium --base origin/main --ui=1",
        "review medium --base origin/main --delta=1",
        "review medium --base=",
        "review medium --delta-from= --base origin/main",
        "review medium --base origin/main --diff=",
    ] {
        ck(&build(&t, &r, &dev, &sl(a)), 2);
    }
}
#[test]
fn new_format_packet_rejects_forged_headers_sections_and_bad_tier() {
    let t = Temp::new("forge");
    let r = init_repo(&t, "repo");
    let a = commit(&r, &[("src/a.ts", "a\n"), ("docs/note.md", "doc\n")], "a");
    let h = commit(&r, &[("src/b.ts", "b\n")], "b");
    let m = mb_of(&r);
    let f = fullsha(&r, &m, "HEAD");
    let v = evdir(&t, "ev");
    okb(&t, &r, &v, &["security", "high", "--base", "origin/main"]);
    let pp = v.join("packet-security.md");
    let good = fs::read_to_string(&pp).unwrap();
    let src = t.j("source.diff");
    wr(&src, "arbitrary\n");
    let pc = |q: &Path| pk(&t, &r, q, ("security", &h, "high"), (&src, &m, &h, &v, &f));
    let ec = |q: &Path| ef(&t, &r, q, ("security", "high", &h), (&v, &src, ""));
    assert_eq!(pc(&pp), 0);
    let bad = |name: &str, content: String| {
        let q = t.j(name);
        wr(&q, content);
        assert_ne!(pc(&q), 0, "{name}");
    };
    let body = good.find("diff --git").unwrap();
    let triple = good.replacen("Tier: high\n", "Tier: low\nTier: medium\nTier: high\n", 1);
    bad("triple-tier.md", triple);
    let dup = good.replacen("Tier: high\n", "Tier: high\nTier: high\n", 1);
    bad("dup-tier.md", dup);
    let comment = good.replacen("Tier: high\n", "Tier: low\n", 1).replacen(
        "diff_context: 8\n",
        "diff_context: 8\n# Tier: high\n",
        1,
    );
    let cq = t.j("comment-tier.md");
    wr(&cq, comment);
    assert_ne!(pc(&cq), 0, "comment-tier.md");
    let co = ec(&cq);
    assert_ne!(co.0, 0, "{}", both(&co));
    assert!(
        co.2.contains("packet metadata headers do not bind the gate"),
        "{}",
        co.2
    );
    let preamble = good.replacen("diff_context: 8\n", "diff_context: 8\nforged preamble\n", 1);
    let pq = t.j("preamble.md");
    wr(&pq, preamble);
    assert_ne!(pc(&pq), 0, "preamble.md");
    let po = ec(&pq);
    assert_ne!(po.0, 0, "{}", both(&po));
    assert!(
        po.2.contains("packet has unexpected content before the source body"),
        "{}",
        po.2
    );
    let os = good.find("## Omitted non-security files").unwrap();
    let oe = good[os..].find('\n').unwrap() + os + 1;
    let ol = &good[os..oe];
    let pre = format!("{}{ol}{}", &good[..body], &good[body..]);
    bad("pre-omitted.md", pre);
    let prior = format!(
        "{good}\n## Prior findings (security at {})\n- none\n",
        "0".repeat(40)
    );
    bad("forged-prior.md", prior);
    let m2 = mb_of(&r);
    let f2 = fullsha(&r, &m2, "HEAD");
    let dev = mk_delta(&t, "dev", &a, &m2, false);
    okb(
        &t,
        &r,
        &dev,
        &[
            "review",
            "medium",
            "--delta-from",
            &a,
            "--base",
            "origin/main",
        ],
    );
    let up = t.j("tier-ultra.md");
    let dp = dev.join("packet-review.md");
    wr(
        &up,
        fs::read_to_string(&dp)
            .unwrap()
            .replace("Tier: medium", "Tier: ultra"),
    );
    assert_ne!(
        pk(
            &t,
            &r,
            &up,
            ("review", &h, "ultra"),
            (&src, &m2, &h, &dev, &f2)
        ),
        0
    );
}
#[test]
fn split_header_scope_and_prior_findings_smuggling_rejected() {
    let t = Temp::new("smuggle");
    let r = init_repo(&t, "repo");
    let a = commit(&r, &[("src/a.txt", "alpha\n")], "a");
    let h = commit(&r, &[("src/b.txt", "beta\n")], "b");
    let m = mb_of(&r);
    let f = fullsha(&r, &m, "HEAD");
    let want = git_out(&r, &["diff", "--no-color", "-U3", &m, &h]);
    let diff_src = t.j("real.diff");
    wr(&diff_src, &want);
    let diff_body = String::from_utf8_lossy(&want);
    let zeros = "0".repeat(40);
    let empty_ev = evdir(&t, "empty");
    let arbitrary = t.j("arbitrary.diff");
    wr(&arbitrary, "arbitrary\n");
    // (1) Split-header smuggling on a git packet with the real -U3 diff as source.
    let review_split = format!(
        "Gate: review\nTier: low\nEffort: medium\nkey: {h}\nhead: {h}\nbase_ref: origin/main\nbase: {m}\nforged preamble\n# Tier: high\ndiff_sha256: {f}\ndiff_context: 3\ndelta_from: {a}\n{diff_body}## Prior findings (review at {a})\n"
    );
    let rq = t.j("review-split.md");
    wr(&rq, &review_split);
    assert_ne!(
        pk(
            &t,
            &r,
            &rq,
            ("review", &h, "low"),
            (&diff_src, &m, &h, &empty_ev, &f)
        ),
        0,
        "review split packet-check"
    );
    let ro = ef(
        &t,
        &r,
        &rq,
        ("review", "low", &h),
        (&empty_ev, &diff_src, ""),
    );
    assert_ne!(ro.0, 0, "review split effort-check: {}", both(&ro));
    assert!(
        ro.2.contains("git diff metadata headers require a contiguous new-format git packet"),
        "{}",
        ro.2
    );
    // (2) Split-header smuggling on a plan packet after a comment line.
    let pv = evdir(&t, "plan");
    let facts = "facts body\n";
    wr(&pv.join("facts.md"), facts);
    okb(&t, &t.p, &pv, &["plan", "medium"]);
    let k = sha_file(&pv.join("facts.md"));
    let facts_path = pv.join("facts.md");
    let good_plan = fs::read_to_string(pv.join("packet-plan.md")).unwrap();
    let plan_split = format!(
        "Gate: plan\nTier: medium\nEffort: medium\nkey: {k}\n# comment\ndiff_sha256: {f}\ndiff_context: 8\n{facts}"
    );
    let pq = t.j("plan-split.md");
    wr(&pq, &plan_split);
    assert_ne!(
        pk(
            &t,
            &t.p,
            &pq,
            ("plan", &k, "medium"),
            (&facts_path, "x", "", &pv, "")
        ),
        0,
        "plan split packet-check"
    );
    let po = ef(
        &t,
        &t.p,
        &pq,
        ("plan", "medium", &k),
        (&pv, &facts_path, ""),
    );
    assert_ne!(po.0, 0, "plan split effort-check: {}", both(&po));
    assert!(
        po.2.contains("git diff metadata headers are not valid for this packet"),
        "{}",
        po.2
    );
    // (3) Plan outside-body prior findings rejected; body-interior prior findings accepted.
    let plan_outside = format!("{good_plan}## Prior findings (plan at {zeros})\n");
    let poq = t.j("plan-outside-prior.md");
    wr(&poq, &plan_outside);
    assert_ne!(
        pk(
            &t,
            &t.p,
            &poq,
            ("plan", &k, "medium"),
            (&facts_path, "x", "", &pv, "")
        ),
        0,
        "plan outside prior packet-check"
    );
    let poo = ef(
        &t,
        &t.p,
        &poq,
        ("plan", "medium", &k),
        (&pv, &facts_path, ""),
    );
    assert_ne!(poo.0, 0, "plan outside prior effort-check: {}", both(&poo));
    assert!(
        poo.2
            .contains("prior findings section is not valid for this packet"),
        "{}",
        poo.2
    );
    let pv_in = evdir(&t, "plan-in");
    let facts_in = format!("facts\n## Prior findings (plan at {a})\n");
    wr(&pv_in.join("facts.md"), &facts_in);
    okb(&t, &t.p, &pv_in, &["plan", "medium"]);
    let kin = sha_file(&pv_in.join("facts.md"));
    let facts_in_path = pv_in.join("facts.md");
    let pp_in = pv_in.join("packet-plan.md");
    assert_eq!(
        pk(
            &t,
            &t.p,
            &pp_in,
            ("plan", &kin, "medium"),
            (&facts_in_path, "x", "", &pv_in, "")
        ),
        0,
        "plan interior prior packet-check"
    );
    assert_eq!(
        ef(
            &t,
            &t.p,
            &pp_in,
            ("plan", "medium", &kin),
            (&pv_in, &facts_in_path, "")
        )
        .0,
        0,
        "plan interior prior effort-check"
    );
    // (4) Legacy git packet with outside-body indented prior findings.
    let legacy = format!(
        "Gate: review\nTier: medium\nEffort: medium\nkey: {h}\nhead: {h}\nbase_ref: origin/main\nbase: {m}\n{diff_body}  ## Prior findings (review at {zeros})\n"
    );
    let lq = t.j("legacy-prior.md");
    wr(&lq, &legacy);
    assert_ne!(
        pk(
            &t,
            &r,
            &lq,
            ("review", &h, "medium"),
            (&diff_src, &m, &h, &empty_ev, &f)
        ),
        0,
        "legacy prior packet-check"
    );
    let lo = ef(
        &t,
        &r,
        &lq,
        ("review", "medium", &h),
        (&empty_ev, &diff_src, ""),
    );
    assert_ne!(lo.0, 0, "legacy prior effort-check: {}", both(&lo));
    assert!(
        lo.2.contains("prior findings section requires a new-format delta git packet"),
        "{}",
        lo.2
    );
    // (5) Indented prior findings in new-format non-delta and delta tails.
    let sv = evdir(&t, "sec");
    okb(&t, &r, &sv, &["security", "high", "--base", "origin/main"]);
    let sgood = fs::read_to_string(sv.join("packet-security.md")).unwrap();
    let s_indented = format!("{sgood}  ## Prior findings (security at {zeros})\n");
    let sq = t.j("sec-indented-prior.md");
    wr(&sq, &s_indented);
    assert_ne!(
        pk(
            &t,
            &r,
            &sq,
            ("security", &h, "high"),
            (&arbitrary, &m, &h, &sv, &f)
        ),
        0,
        "sec indented prior packet-check"
    );
    let so = ef(&t, &r, &sq, ("security", "high", &h), (&sv, &arbitrary, ""));
    assert_ne!(so.0, 0, "sec indented prior effort-check: {}", both(&so));
    assert!(
        so.2.contains("packet has an unexpected prior findings section"),
        "{}",
        so.2
    );
    let dev = mk_delta(&t, "dev", &a, &m, false);
    okb(
        &t,
        &r,
        &dev,
        &[
            "review",
            "medium",
            "--delta-from",
            &a,
            "--base",
            "origin/main",
        ],
    );
    let dgood = fs::read_to_string(dev.join("packet-review.md")).unwrap();
    let d_indented =
        format!("{dgood}\n## REVIEW.md\nnote\n  ## Prior findings (review at {zeros})\n");
    let dq = t.j("delta-indented-prior.md");
    wr(&dq, &d_indented);
    assert_ne!(
        pk(
            &t,
            &r,
            &dq,
            ("review", &h, "medium"),
            (&arbitrary, &m, &h, &dev, &f)
        ),
        0,
        "delta indented prior packet-check"
    );
    let do_ = ef(
        &t,
        &r,
        &dq,
        ("review", "medium", &h),
        (&dev, &arbitrary, ""),
    );
    assert_ne!(
        do_.0,
        0,
        "delta indented prior effort-check: {}",
        both(&do_)
    );
    assert!(
        do_.2
            .contains("packet must hold exactly one prior findings section"),
        "{}",
        do_.2
    );
    // (6) Forged Scope headers on non-UI new-format security and review packets.
    let sec_scope_ui = sgood.replacen("Tier: high\n", "Tier: high\nScope: ui\n", 1);
    let sec_scope_extra = sgood.replacen("Tier: high\n", "Tier: high\nScope: extra\n", 1);
    for (name, text) in [
        ("sec-scope-ui.md", sec_scope_ui),
        ("sec-scope-extra.md", sec_scope_extra),
    ] {
        let q = t.j(name);
        wr(&q, text);
        assert_ne!(
            pk(
                &t,
                &r,
                &q,
                ("security", &h, "high"),
                (&arbitrary, &m, &h, &sv, &f)
            ),
            0,
            "{name}"
        );
        let o = ef(&t, &r, &q, ("security", "high", &h), (&sv, &arbitrary, ""));
        assert_ne!(o.0, 0, "{name}: {}", both(&o));
        assert!(
            o.2.contains("packet metadata headers do not bind the gate"),
            "{name}: {}",
            o.2
        );
    }
    let rev_scope_ui = dgood.replacen("Tier: medium\n", "Tier: medium\nScope: ui\n", 1);
    let rev_scope_extra = dgood.replacen("Tier: medium\n", "Tier: medium\nScope: extra\n", 1);
    for (name, text) in [
        ("rev-scope-ui.md", rev_scope_ui),
        ("rev-scope-extra.md", rev_scope_extra),
    ] {
        let q = t.j(name);
        wr(&q, text);
        assert_ne!(
            pk(
                &t,
                &r,
                &q,
                ("review", &h, "medium"),
                (&arbitrary, &m, &h, &dev, &f)
            ),
            0,
            "{name}"
        );
        let o = ef(&t, &r, &q, ("review", "medium", &h), (&dev, &arbitrary, ""));
        assert_ne!(o.0, 0, "{name}: {}", both(&o));
        assert!(
            o.2.contains("packet metadata headers do not bind the gate"),
            "{name}: {}",
            o.2
        );
    }
}
#[test]
fn indented_multibyte_and_bom_section_guards() {
    let t = Temp::new("enc");
    let zeros = "0".repeat(40);
    let plan = |name: &str, facts: String| -> (PathBuf, String, PathBuf, PathBuf) {
        let v = evdir(&t, name);
        wr(&v.join("facts.md"), facts);
        okb(&t, &t.p, &v, &["plan", "medium"]);
        let k = sha_file(&v.join("facts.md"));
        let src = v.join("facts.md");
        let pp = v.join("packet-plan.md");
        assert_eq!(
            pk(
                &t,
                &t.p,
                &pp,
                ("plan", &k, "medium"),
                (&src, "x", "", &v, "")
            ),
            0,
            "{name} packet-check"
        );
        let o = ef(&t, &t.p, &pp, ("plan", "medium", &k), (&v, &src, ""));
        assert_eq!(o.0, 0, "{name} effort-check: {}", both(&o));
        (v, k, src, pp)
    };
    let (pv, k, src, pp) = plan("multi", "  item\nend —\n".to_string());
    let pad = " ".repeat(80);
    let _ = plan(
        "inner",
        format!("{pad}note\n  ## Prior findings (plan at {zeros})\n"),
    );
    let pg = fs::read_to_string(&pp).unwrap();
    for (name, suffix, msg) in [
        (
            "bom-prior-plan",
            format!("\u{feff}## Prior findings (plan at {zeros})\n"),
            "prior findings section is not valid for this packet",
        ),
        (
            "bom-omit-plan",
            "\u{feff}## Omitted non-security files\n- x\n".to_string(),
            "security omission section is not valid for this packet",
        ),
    ] {
        let q = t.j(name);
        wr(&q, format!("{pg}{suffix}"));
        assert_ne!(
            pk(
                &t,
                &t.p,
                &q,
                ("plan", &k, "medium"),
                (&src, "x", "", &pv, "")
            ),
            0,
            "{name}"
        );
        let o = ef(&t, &t.p, &q, ("plan", "medium", &k), (&pv, &src, ""));
        assert_ne!(o.0, 0, "{name}: {}", both(&o));
        assert!(o.2.contains(msg), "{name}: {}", o.2);
    }
    let r = init_repo(&t, "repo");
    let h = commit(&r, &[("src/u.txt", "one —\n")], "u");
    let m = mb_of(&r);
    let f = fullsha(&r, &m, &h);
    let rv = evdir(&t, "rev");
    okb(&t, &r, &rv, &["review", "medium", "--base", "origin/main"]);
    let goodp = rv.join("packet-review.md");
    let gp = fs::read_to_string(&goodp).unwrap();
    let arb = t.j("arb.diff");
    wr(&arb, "arbitrary\n");
    let pc = |q: &Path| pk(&t, &r, q, ("review", &h, "medium"), (&arb, &m, &h, &rv, &f));
    let ec = |q: &Path| ef(&t, &r, q, ("review", "medium", &h), (&rv, &arb, ""));
    assert_eq!(pc(&goodp), 0);
    assert_eq!(ec(&goodp).0, 0);
    let lead = t.j("lead-space.md");
    wr(
        &lead,
        format!(
            "{}\n## Prior findings (review at {zeros})\n",
            gp.replacen("\ndiff --git", "\n  diff --git", 1)
        ),
    );
    assert_ne!(pc(&lead), 0, "leading-space diff packet-check");
    let o = ec(&lead);
    assert_ne!(o.0, 0, "leading-space diff effort-check: {}", both(&o));
    assert!(!o.2.contains("panicked"), "{}", o.2);
    assert!(
        o.2.contains("packet has unexpected content before the source body"),
        "{}",
        o.2
    );
    for (name, suffix, msg) in [
        (
            "bom-prior-tail",
            format!("\u{feff}## Prior findings (review at {zeros})\n"),
            "packet has an unexpected prior findings section",
        ),
        (
            "bom-omit-tail",
            "\u{feff}## Omitted non-security files\n- x\n".to_string(),
            "security omission section is allowed on security only",
        ),
    ] {
        let q = t.j(name);
        wr(&q, format!("{gp}{suffix}"));
        assert_ne!(pc(&q), 0, "{name}");
        let o = ec(&q);
        assert_ne!(o.0, 0, "{name}: {}", both(&o));
        assert!(o.2.contains(msg), "{name}: {}", o.2);
    }
}
fn caps_with(
    entries: &[(&str, &str, &str)],
    parent_thread: Option<&str>,
    inherited: Option<&str>,
) -> String {
    let providers: Vec<Value> = entries
        .iter()
        .map(|(model, dk, inst)| {
            json!({
                "providerInstanceId": inst,
                "driverKind": dk,
                "canRunChildTask": true,
                "models": [{"id": model}]
            })
        })
        .collect();
    let mut obj = serde_json::Map::new();
    obj.insert("providers".into(), Value::Array(providers));
    if let Some(pt) = parent_thread {
        obj.insert("parentThreadId".into(), Value::String(pt.into()));
    }
    if let Some(inh) = inherited {
        obj.insert(
            "inheritedProviderInstanceId".into(),
            Value::String(inh.into()),
        );
    }
    serde_json::to_string(&Value::Object(obj)).unwrap()
}
#[cfg(unix)]
fn status_node_script(t: &Temp) -> PathBuf {
    let p = t.j("acp-status");
    fs::write(&p, r#"#!/usr/bin/env bash
set -uo pipefail
[ "${1:-}" = acp-mcp-call ] && shift
tool=${1:-}
case $tool in
orchestrator_capabilities) caps=${CAPS_JSON:-'{"providers":[]}'}; jq -cn --argjson c "$caps" '{structuredContent:$c}' ;;
t3_thread_configure) jq -cn --arg inst "${INST:-}" --arg model "${MODEL:-}" --arg opt "${OPTION:-}" --arg eff "${EFF:-}" '{structuredContent:{modelSelection:{instanceId:$inst,model:$model,options:[{id:$opt,value:$eff}]}}}' ;;
t3_thread_read) rec=$(jq -c . "${REC:-/dev/null}" 2>/dev/null || printf null); [ "$rec" = null ] && rec='{}'
  tstat=${THREAD_STATUS:-completed}
  rstat=${RUN_STATUS:-completed}
  hcode=${HTTP_STATUS:-}
  stopr=${STOP_REASON:-}
  jq -cn --arg rec "$rec" --arg inst "${INST:-}" --arg model "${MODEL:-}" --arg tstat "$tstat" --arg rstat "$rstat" --arg hcode "$hcode" --arg stopr "$stopr" '
    {structuredContent:{
      thread:{status:$tstat,parentThreadId:"p1",providerInstanceId:$inst,model:$model},
      recentRuns:[({status:$rstat,providerInstanceId:$inst,model:$model}
        + (if $hcode == "429" then {errorCode:429} else {} end)
        + (if $stopr != "" then {stopReason:$stopr} else {} end))],
      items:[{type:"assistant_message",text:$rec}]
    }}' ;;
*) printf '{"structuredContent":{}}\n' ;;
esac
"#).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}
#[cfg(unix)]
#[test]
fn provider_affinity_inherited_opencode_pins_dispatch_and_record_without_oscillation() {
    let t = Temp::new("aff-oc");
    let r = init_repo(&t, "repo");
    let n = status_node_script(&t);
    let (pr, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (fr, fm, fo, fdk, fe) = routing("plan", "medium", true);
    let cp = caps_with(
        &[(&pm, &pdk, "p-a"), (&fm, &fdk, "op-a")],
        Some("p1"),
        Some("op-a"),
    );
    let cf = t.j("caps.json");
    wr(&cf, &cp);
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let k = sha_file(&v.join("facts.md"));
    let rec = plan_rec(&v, &["src/a.txt"]);

    // Child gates prioritize tier 0 (neon_opencode) even when the Conductor's
    // inheritedProviderInstanceId is on tier 1 (neon / antigravity).
    let o = disp(&t, &r, v.s(), cf.s(), "");
    ck(&o, 0);
    let j = jout(&o);
    assert_eq!(j["route"], pr);
    assert_eq!(j["driver_kind"], pdk);
    assert_eq!(j["target"]["providerInstanceId"], "p-a");
    assert_eq!(j["fallback"], false);

    // Exhausting tier 0 unlocks tier 1 (neon), and once tier 1 records ok,
    // EVID-wide non-oscillation rejects oscillating back to tier 0.
    let mut ul_env = fc_env(&n, &rec, "p-a", &pm, &po, &pe, &cp);
    ul_env.push(e("HTTP_STATUS", "429"));
    let ul = gate_run(
        &t,
        &r,
        &v,
        &[
            "plan",
            "medium",
            "--from-child",
            "--child-thread",
            "c-ul",
            "--parent-thread",
            "p1",
        ],
        &ul_env,
    );
    ck(&ul, 2);
    assert!(both(&ul).contains("op-a"), "{}", both(&ul));

    let fb_ok = fc(
        (&t, &r, &v),
        ("plan", "medium"),
        "c-fb-ok",
        (&rec, &n),
        "op-a",
        (&fm, &fo, &fe),
        &cp,
    );
    ck(&fb_ok, 0);
    assert!(v.join(format!("plan-{k}.json")).exists());

    // Subsequent attempt to oscillate back to tier 0 in the same EVID is rejected exit 2.
    let osc = fc(
        (&t, &r, &v),
        ("plan", "medium"),
        "c-osc",
        (&rec, &n),
        "p-a",
        (&pm, &po, &pe),
        &cp,
    );
    ck(&osc, 2);
    let osc_reason = last_row(&v)["reason"].as_str().unwrap().to_string();
    assert!(
        osc_reason.contains("violates provider affinity"),
        "{osc_reason}"
    );
    assert!(osc_reason.contains(&fr), "{osc_reason}");

    // Fresh EVID runs tier 0 directly without touching tier 1.
    let v_ok = evdir(&t, "ev-ok");
    wr(&v_ok.join("facts.md"), "facts\n");
    okb(&t, &r, &v_ok, &["plan", "medium"]);
    let k_ok = sha_file(&v_ok.join("facts.md"));
    let rec_ok = plan_rec(&v_ok, &["src/a.txt"]);
    let ok_run = fc(
        (&t, &r, &v_ok),
        ("plan", "medium"),
        "c-ok",
        (&rec_ok, &n),
        "p-a",
        (&pm, &po, &pe),
        &cp,
    );
    ck(&ok_run, 0);
    assert!(v_ok.join(format!("plan-{k_ok}.json")).is_file());
    assert_eq!(last_row(&v_ok)["route"], pr);
    assert_eq!(last_row(&v_ok)["driver_kind"], pdk);
}
#[cfg(unix)]
#[test]
fn provider_affinity_cross_thread_caps_mismatch_ignores_inherited() {
    let t = Temp::new("aff-xthread");
    let r = init_repo(&t, "repo");
    let n = node_script(&t);
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (_, fm, fo, fdk, fe) = routing("plan", "medium", true);
    // caps snapshot claims parentThreadId is "p-other", while gate --parent-thread is "p1".
    let cp = caps_with(
        &[(&pm, &pdk, "p-a"), (&fm, &fdk, "op-a")],
        Some("p-other"),
        Some("op-a"),
    );
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let rec = plan_rec(&v, &["src/a.txt"]);

    // opencode must still be rejected as last-resort only.
    let early = fc(
        (&t, &r, &v),
        ("plan", "medium"),
        "c-oc",
        (&rec, &n),
        "op-a",
        (&fm, &fo, &fe),
        &cp,
    );
    ck(&early, 2);
    assert!(
        last_row(&v)["reason"]
            .as_str()
            .unwrap()
            .contains("last-resort only"),
        "{}",
        last_row(&v)
    );

    // primary neon succeeds normally.
    okf(
        (&t, &r, &v),
        ("plan", "medium"),
        "c-ag",
        (&rec, &n),
        "p-a",
        (&pm, &po, &pe),
        &cp,
    );
}
#[cfg(unix)]
#[test]
fn provider_affinity_evid_non_oscillation_pins_subsequent_review_gate() {
    let t = Temp::new("aff-evid");
    let r = init_repo(&t, "repo");
    let n = node_script(&t);
    let h = commit(&r, &[("src/a.txt", "feature\n")], "feat");
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (fr, fm, fo, fdk, fe) = routing("plan", "medium", true);
    let (_, rm, ro, rdk, re) = routing("review", "medium", false);
    let (rfr, rfm, rfo, rfdk, rfe) = routing("review", "medium", true);
    // Caps omit inheritedProviderInstanceId: only EVID history pins review.
    let cp = caps(&[(&pm, &pdk, "p-a"), (&fm, &fdk, "op-a")]);
    let cf = t.j("caps.json");
    wr(&cf, &cp);
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let k = sha_file(&v.join("facts.md"));
    append_row(
        &v,
        &json!({"gate":"plan","key":k,"status":"invalid","reason":"usage_limit","model":pm,"account":"p-a"}),
    );
    let prec = plan_rec(&v, &["src/a.txt"]);
    okf(
        (&t, &r, &v),
        ("plan", "medium"),
        "c-plan",
        (&prec, &n),
        "op-a",
        (&fm, &fo, &fe),
        &cp,
    );
    assert_eq!(last_row(&v)["route"], fr);
    assert_eq!(last_row(&v)["driver_kind"], fdk);

    // Subsequent review dispatch-args stays pinned to neon_opencode even with live primary neon.
    okb(&t, &r, &v, &["review", "medium", "--base", "origin/main"]);
    let o = gc(
        &t,
        &r,
        &format!(
            "dispatch-args --evid {} --gate review --tier medium --key {h} --caps-file {}",
            v.s(),
            cf.s()
        ),
    );
    ck(&o, 0);
    let j = jout(&o);
    assert_eq!(j["route"], rfr);
    assert_eq!(j["driver_kind"], rfdk);
    assert_eq!(j["target"]["providerInstanceId"], "op-a");
    assert_eq!(j["fallback"], true);

    // Attempting to oscillate back to primary neon on review fails exit 2.
    let rrec = gate_rec(&v, "review", &h, "pass");
    let osc = fc(
        (&t, &r, &v),
        ("review", "medium"),
        "c-rev-ag",
        (&rrec, &n),
        "p-a",
        (&rm, &ro, &re),
        &cp,
    );
    ck(&osc, 2);
    let reason = last_row(&v)["reason"].as_str().unwrap().to_string();
    assert!(reason.contains("violates provider affinity"), "{reason}");
    assert_eq!(rdk, pdk);

    // Review on neon_opencode succeeds without re-exhausting neon.
    okf(
        (&t, &r, &v),
        ("review", "medium"),
        "c-rev-oc",
        (&rrec, &n),
        "op-a",
        (&rfm, &rfo, &rfe),
        &cp,
    );
    assert_eq!(last_row(&v)["route"], rfr);
    let _ = (po, pe);
}
#[cfg(unix)]
#[test]
fn provider_affinity_transient_and_refusal_never_unlock_or_pin() {
    let t = Temp::new("aff-nonexh");
    let r = init_repo(&t, "repo");
    let n = status_node_script(&t);
    let (pr, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (_, fm, fo, fdk, fe) = routing("plan", "medium", true);
    let cp = caps(&[(&pm, &pdk, "p-a"), (&fm, &fdk, "op-a")]);
    let cf = t.j("caps.json");
    wr(&cf, &cp);
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    let rec = plan_rec(&v, &["src/a.txt"]);

    // Transient incomplete run on primary neon fails exit 2 and does not unlock neon_opencode.
    let mut tr_env = fc_env(&n, &rec, "p-a", &pm, &po, &pe, &cp);
    tr_env.push(e("THREAD_STATUS", "failed"));
    let tr = gate_run(
        &t,
        &r,
        &v,
        &[
            "plan",
            "medium",
            "--from-child",
            "--child-thread",
            "c-tr",
            "--parent-thread",
            "p1",
        ],
        &tr_env,
    );
    ck(&tr, 2);

    // Safety refusal on primary neon blocks exit 3 and does not unlock neon_opencode.
    let mut sf_env = fc_env(&n, &rec, "p-a", &pm, &po, &pe, &cp);
    sf_env.push(e("STOP_REASON", "refusal"));
    let sf = gate_run(
        &t,
        &r,
        &v,
        &[
            "plan",
            "medium",
            "--from-child",
            "--child-thread",
            "c-sf",
            "--parent-thread",
            "p1",
        ],
        &sf_env,
    );
    ck(&sf, 3);
    assert_eq!(last_row(&v)["reason"], "safety refusal");

    // dispatch-args stays on primary tier 0.
    let o = disp(&t, &r, v.s(), cf.s(), "");
    ck(&o, 0);
    assert_eq!(jout(&o)["route"], pr);
    assert_eq!(jout(&o)["fallback"], false);

    // Early neon_opencode record is still rejected last-resort only.
    let early = fc(
        (&t, &r, &v),
        ("plan", "medium"),
        "c-oc",
        (&rec, &n),
        "op-a",
        (&fm, &fo, &fe),
        &cp,
    );
    ck(&early, 2);
    assert!(
        last_row(&v)["reason"]
            .as_str()
            .unwrap()
            .contains("last-resort only"),
        "{}",
        last_row(&v)
    );
}
#[test]
fn provider_affinity_unconfigured_driver_falls_back_to_tier_zero_and_parent_instance_balances() {
    let t = Temp::new("aff-misc");
    let v = evdir(&t, "ev");
    let (pr, pm, _, pdk, _) = routing("plan", "medium", false);
    let (_fr, fm, _, fdk, _) = routing("plan", "medium", true);

    // Unconfigured active driverKind falls back to tier 0 primary chain.
    let mut other_caps: Value = serde_json::from_str(&caps_with(
        &[(&pm, &pdk, "p-a"), (&fm, &fdk, "op-a")],
        Some("p1"),
        Some("unconfigured-a"),
    ))
    .unwrap();
    other_caps["providers"].as_array_mut().unwrap().push(json!({
        "providerInstanceId": "unconfigured-a",
        "driverKind": "unconfigured-driver",
        "canRunChildTask": false,
        "models": []
    }));
    let cf_other = t.j("caps-other.json");
    wr(&cf_other, serde_json::to_string(&other_caps).unwrap());
    let o = disp(&t, &t.p, v.s(), cf_other.s(), "");
    ck(&o, 0);
    assert_eq!(jout(&o)["route"], pr);
    assert_eq!(jout(&o)["fallback"], false);

    // --parent-instance on tier 1 does not override child gate priority:
    // dispatch-args still selects tier 0 (neon_opencode) and balances within tier 0.
    let c_op = caps(&[(&pm, &pdk, "p-a"), (&pm, &pdk, "p-b"), (&fm, &fdk, "op-a")]);
    let cf_op = t.j("caps-op.json");
    wr(&cf_op, &c_op);
    let o = disp(&t, &t.p, v.s(), cf_op.s(), "--parent-instance op-a");
    ck(&o, 0);
    let j = jout(&o);
    assert_eq!(j["route"], pr);
    assert_eq!(j["driver_kind"], pdk);
    assert_eq!(j["target"]["providerInstanceId"], "p-a");
    assert_eq!(j["fallback"], false);

    // --parent-instance on p-a balances to secondary tier-0 instance p-b.
    let o2 = disp(&t, &t.p, v.s(), cf_op.s(), "--parent-instance p-a");
    ck(&o2, 0);
    let j2 = jout(&o2);
    assert_eq!(j2["route"], pr);
    assert_eq!(j2["target"]["providerInstanceId"], "p-b");
    assert_eq!(j2["fallback"], false);

    // inheritedProviderInstanceId on p-a also balances to secondary tier-0 instance p-b.
    let c_inh = caps_with(
        &[(&pm, &pdk, "p-a"), (&pm, &pdk, "p-b"), (&fm, &fdk, "op-a")],
        Some("p1"),
        Some("p-a"),
    );
    let cf_inh = t.j("caps-inh.json");
    wr(&cf_inh, &c_inh);
    let o_inh = disp(&t, &t.p, v.s(), cf_inh.s(), "");
    ck(&o_inh, 0);
    let j_inh = jout(&o_inh);
    assert_eq!(j_inh["route"], pr);
    assert_eq!(j_inh["driver_kind"], pdk);
    assert_eq!(j_inh["target"]["providerInstanceId"], "p-b");
    assert_eq!(j_inh["fallback"], false);
}
#[cfg(unix)]
#[test]
fn provider_affinity_disallowed_tier_usage_limit_rejected_exit_2() {
    let t = Temp::new("aff-osc-ul");
    let r = init_repo(&t, "repo");
    let n = status_node_script(&t);
    let (_, pm, po, pdk, pe) = routing("plan", "medium", false);
    let (fr, fm, _, fdk, _) = routing("plan", "medium", true);
    // EVID is already pinned to tier 1 via a prior ok row on fr; a 429 on
    // disallowed tier 0 p-a must be rejected exit 2 (violates provider affinity)
    // before the usage_limit handler runs.
    let mut cp_val: Value =
        serde_json::from_str(&caps_with(&[(&pm, &pdk, "p-a")], Some("p1"), Some("op-a"))).unwrap();
    cp_val["providers"].as_array_mut().unwrap().push(json!({
        "providerInstanceId": "op-a",
        "driverKind": fdk,
        "canRunChildTask": false,
        "models": [{"id": fm}]
    }));
    let cp = serde_json::to_string(&cp_val).unwrap();
    let v = evdir(&t, "ev");
    wr(&v.join("facts.md"), "facts\n");
    okb(&t, &r, &v, &["plan", "medium"]);
    wr(
        &v.join("gates.log"),
        format!(
            "{}\n",
            json!({"gate": "plan", "status": "ok", "route": fr, "driver_kind": fdk, "session_id": "prev-ok"})
        ),
    );
    let rec = plan_rec(&v, &["src/a.txt"]);
    let mut env = fc_env(&n, &rec, "p-a", &pm, &po, &pe, &cp);
    env.push(e("HTTP_STATUS", "429"));
    let out = gate_run(
        &t,
        &r,
        &v,
        &[
            "plan",
            "medium",
            "--from-child",
            "--child-thread",
            "c-osc-ul",
            "--parent-thread",
            "p1",
        ],
        &env,
    );
    ck(&out, 2);
    let row = last_row(&v);
    assert_eq!(row["status"], "invalid", "{row}");
    let reason = row["reason"].as_str().unwrap();
    assert!(reason.contains("violates provider affinity"), "{reason}");
    assert!(reason.contains(&fr), "{reason}");
    assert!(!both(&out).contains("retry this gate on"), "{}", both(&out));
}
