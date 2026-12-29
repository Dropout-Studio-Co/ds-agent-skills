//! Integration tests for ds-dev-protocol mechanical upgrades (AC1–AC7, AC10).

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

static SEQ: AtomicU64 = AtomicU64::new(0);
type Out = (i32, String, String);
type Env = [(String, String)];

const UPD: &str = "docs/updates.md";
const INV: &str = "docs/architecture/rendering-route-inventory.json";
const STR: &str = "docs/architecture/rendering-strategy.md";
const BIN: &str = env!("CARGO_BIN_EXE_ds-skills");
const MED: &str = "medium";
const OOE: &str = "use std::os::unix::fs::OpenOptionsExt;";

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> Self {
        let p = env::temp_dir().join(format!(
            "ds-p12-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        ["home", "state", "bin"].iter().for_each(|d| mk(&p.join(d)));
        Self(p)
    }
    fn p(&self, r: &str) -> PathBuf {
        self.0.join(r)
    }
    fn env(&self) -> Vec<(String, String)> {
        vec![
            ("HOME".into(), self.p("home").s().into()),
            ("XDG_STATE_HOME".into(), self.p("state").s().into()),
        ]
    }
    fn senv(&self, ev: &Path, b: &str, pb: bool) -> Vec<(String, String)> {
        let mut e = self.env();
        e.extend([
            ("EVID".into(), ev.s().into()),
            ("DS_SKILLS_BIN".into(), b.into()),
        ]);
        if pb {
            let p = env::var("PATH").unwrap_or_default();
            e.push(("PATH".into(), format!("{}:{p}", self.p("bin").s())));
        }
        e
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
fn sk() -> PathBuf {
    root().join("skills/ds-dev-protocol")
}
fn sc(n: &str) -> PathBuf {
    sk().join("scripts").join(n)
}
fn mk(p: &Path) {
    fs::create_dir_all(p).unwrap();
}
fn evd(t: &Temp) -> PathBuf {
    let e = t.p("evid");
    mk(&e);
    e
}
fn rd(p: &Path) -> String {
    fs::read_to_string(p).unwrap()
}
fn jp(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}
fn wr(p: &Path, s: &str) {
    mk(p.parent().unwrap());
    fs::write(p, s).unwrap();
}
fn wj(p: &Path, v: &Value) {
    wr(p, &v.to_string());
}
fn wex(p: &Path, s: &str) {
    wr(p, s);
    mx(p);
}
#[cfg(unix)]
fn mx(p: &Path) {
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
}
#[cfg(not(unix))]
fn mx(_: &Path) {}
#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}
fn sha(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn fsha(p: &Path) -> String {
    sha(&fs::read(p).unwrap())
}

fn run(prog: &str, a: &[&str], cwd: &Path, env: &Env) -> Out {
    let o = Command::new(prog)
        .args(a)
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .output()
        .unwrap();
    let s = |b: &[u8]| String::from_utf8_lossy(b).into();
    (o.status.code().unwrap_or(-1), s(&o.stdout), s(&o.stderr))
}
fn dsk(sub: &str, d: &Path, a: &[&str], cwd: &Path, e: &Env) -> Out {
    run(BIN, &[&[sub, "--skill-dir", d.s()], a].concat(), cwd, e)
}
fn sh(s: &Path, a: &[&str], cwd: &Path, e: &Env) -> Out {
    run("bash", &[&[s.s()], a].concat(), cwd, e)
}
fn both(o: &Out) -> String {
    format!("out:\n{}\nerr:\n{}", o.1, o.2)
}
fn ec(o: Out, w: i32) -> Out {
    assert_eq!(o.0, w, "{}", both(&o));
    o
}
fn ok(o: Out) -> String {
    ec(o, 0).1
}

fn gcmd(r: &Path, a: &[&str]) -> Output {
    let c = [
        "-C",
        r.s(),
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@x",
        "-c",
        "commit.gpgsign=false",
    ];
    Command::new("git").args(c).args(a).output().unwrap()
}
fn git(r: &Path, a: &[&str]) -> String {
    let o = gcmd(r, a);
    assert!(
        o.status.success(),
        "git {a:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().into()
}
fn commit(r: &Path, m: &str) -> String {
    git(r, &["add", "-A"]);
    git(r, &["commit", "-qm", m]);
    git(r, &["rev-parse", "HEAD"])
}
fn fx_repo(tag: &str) -> (Temp, PathBuf) {
    let t = Temp::new(tag);
    let (ori, r) = (t.p("repo.git"), t.p("repo"));
    mk(&ori);
    mk(&r);
    git(&ori, &["init", "--bare", "-q", "-b", "main"]);
    git(&r, &["init", "-q", "-b", "main"]);
    git(&r, &["remote", "add", "origin", ori.s()]);
    for (p, s) in [
        ("src/app.txt", "b\n"),
        (UPD, "u\n"),
        (INV, "{\"r\":[]}\n"),
        (STR, "s\n"),
    ] {
        wr(&r.join(p), s);
    }
    commit(&r, "base");
    for a in ["push -q origin main", "remote set-head origin main"] {
        git(&r, &a.split(' ').collect::<Vec<_>>());
    }
    (t, r)
}

fn rcols(a: &[&str]) -> Vec<String> {
    let o = ok(dsk("routing", &sk(), a, &root(), &[]));
    o.lines()
        .next()
        .unwrap()
        .split('\t')
        .map(String::from)
        .collect()
}
fn rgate(g: &str) -> (String, String, String, String) {
    let (c, e) = (rcols(&["gate-tsv", g]), rcols(&["effort", g, MED, ""]));
    (c[1].clone(), c[2].clone(), c[4].clone(), e[0].clone())
}
fn rimpl() -> (String, String, String, String) {
    let c = rcols(&["impl-tsv"]);
    (c[0].clone(), c[2].clone(), c[4].clone(), c[5].clone())
}
fn caps(t: &Temp, g: &str, ids: &[&str]) -> (PathBuf, String, String) {
    let (_, m, dk, _) = rgate(g);
    let ps: Vec<Value> = ids.iter().map(|i| json!({"providerInstanceId":i,"driverKind":dk,"canRunChildTask":true,"models":[{"id":m}]})).collect();
    let p = t.p("caps.json");
    wj(&p, &json!({"providers":ps}));
    (p, dk, m)
}
fn disp(d: &Path, ev: &Path, g: &str, tr: &str, cf: &Path, ex: &[&str], e: &Env) -> Out {
    let mut a = vec!["dispatch-args", "--evid", ev.s(), "--gate", g, "--tier", tr];
    a.extend(["--key", "k1", "--caps-file", cf.s()]);
    a.extend_from_slice(ex);
    dsk("gate", d, &a, ev, e)
}
fn pm_ev(ev: &Path, h: &str, ex: &[&str], r: &Path, t: &Temp) -> String {
    let a = ["evidence", ev.s(), h, MED, "main", "repo"];
    ok(dsk("premerge", &sk(), &[&a[..], ex].concat(), r, &t.env()))
}

fn grow(g: &str, ts: &str, f: &str, h: &str, nm: &str, sh: &str) -> Value {
    let (r, m, dk, e) = rgate(g);
    json!({"ts":ts,"engine":"t3-delegate","provenance_mode":"t3-verified","gate":g,"tier":MED,"round":1,"key":f,"facts_sha256":f,"base_ref":"","base_sha":"","diff_sha256":"","head_sha":h,"route":r,"model":m,"effort":e,"session_id":g,"parent_thread_id":"p1","account":"neon-a","driver_kind":dk,"verdict":"pass","status":"ok","reason":"","file":nm,"file_sha256":sh})
}
fn mk_plan(ev: &Path, ts: &str, h: &str, fs: &[&str]) -> (String, String, Value) {
    mk(ev);
    wr(&ev.join("facts.md"), "f\n");
    let f = fsha(&ev.join("facts.md"));
    let nm = format!("plan-{f}.json");
    let d = json!({"structured_output":{"gate":"plan","tier":MED,"acceptance_criteria":["ac"],"design":"d","files":fs,"tests":["t"],"risks":[],"rollback":"r"}});
    wj(&ev.join(&nm), &d);
    let ps = fsha(&ev.join(&nm));
    (f.clone(), ps.clone(), grow("plan", ts, &f, h, &nm, &ps))
}
fn seed_ev(r: &Path, ev: &Path, h: &str) {
    let (f, ps, pr) = mk_plan(
        ev,
        "2026-10-01T10:00:00Z",
        h,
        &["src/app.txt", UPD, INV, STR],
    );
    wr(&ev.join("PLAN.md"), "Tier: medium\n");
    let mb = git(r, &["merge-base", "origin/main", h]);
    let dsh = sha(&gcmd(r, &["diff", "--no-color", "--full-index", &mb, h]).stdout);
    let rn = format!("review-{h}.json");
    let rd_ = json!({"structured_output":{"gate":"review","head_sha":h,"verdict":"pass","summary":"ok","findings":[]}});
    wj(&ev.join(&rn), &rd_);
    let rs = fsha(&ev.join(&rn));
    let mut rr = grow("review", "2026-10-01T10:10:00Z", &f, h, &rn, &rs);
    rr["key"] = h.into();
    rr["base_ref"] = "origin/main".into();
    rr["base_sha"] = mb.into();
    rr["diff_sha256"] = dsh.into();
    wr(&ev.join("gates.log"), &format!("{pr}\n{rr}\n"));
    let (ir, im, ie, _) = rimpl();
    let irj = json!({"ts":"2026-10-01T10:05:00Z","step":"main","round":1,"plan_sha256":ps,"tier":MED,"route":ir,"model":im,"effort":ie,"status":"done","reason":"","session_id":"s1","files":["src/app.txt"],"input_tokens":10,"output_tokens":10,"cost_usd":0});
    wr(&ev.join("impl.log"), &format!("{irj}\n"));
}
fn ac1_fx(tag: &str) -> (Temp, PathBuf, PathBuf, String) {
    let (t, r) = fx_repo(tag);
    git(&r, &["checkout", "-qb", "feat"]);
    wr(&r.join("src/app.txt"), "f\n");
    wr(&r.join(UPD), "uf\n");
    let g = commit(&r, "f");
    let ev = t.p("evid");
    seed_ev(&r, &ev, &g);
    git(&r, &["checkout", "-q", "main"]);
    wr(&r.join(UPD), "um\n");
    commit(&r, "m");
    git(&r, &["push", "-q", "origin", "main"]);
    git(&r, &["checkout", "-q", "feat"]);
    (t, r, ev, g)
}
fn merge_docs(r: &Path) {
    let _ = gcmd(r, &["merge", "--no-commit", "--no-ff", "origin/main"]);
    wr(&r.join(UPD), "umf\n");
}
fn iso(off: i64) -> String {
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        + off;
    ds_skills::cooldown::format_timestamp(s)
}
fn wt_setup(t: &Temp, r: &Path, slp: &str) -> (PathBuf, PathBuf) {
    let wt = t.p("wt");
    git(r, &["worktree", "add", "-q", "--detach", wt.s()]);
    let ev = t.p("evid");
    let pr = mk_plan(&ev, &iso(-60), "", &["src/app.txt"]).2;
    wr(&ev.join("gates.log"), &format!("{pr}\n"));
    let pin = rimpl().3;
    let body = format!(
        "#!/bin/bash\n[ \"$1 $2\" = \"session export\" ] && {{ x=\"{pin}\"; p=${{x%%/*}}; r=${{x#*/}}; printf '{{\"info\":{{\"id\":\"%s\",\"cost\":0,\"tokens\":{{\"input\":5,\"output\":2}}}},\"messages\":[{{\"type\":\"assistant\",\"model\":{{\"providerID\":\"%s\",\"id\":\"%s\",\"variant\":\"%s\"}},\"error\":null}}]}}\\n' \"${{!#}}\" \"$p\" \"${{r%%#*}}\" \"${{r#*#}}\"; exit 0; }}\na=\"\"; while [ $# -gt 0 ]; do [ \"$1\" = --agent ] && a=$2; shift; done\n[ \"$a\" = implementer-probe ] && {{ echo '{{\"type\":\"step_finish\",\"sessionID\":\"sp\",\"part\":{{\"cost\":0}}}}'; exit 0; }}\n{slp}\necho c > src/app.txt\necho '{{\"status\":\"done\",\"tests_run\":[\"t\"],\"not_checked\":[]}}' > .impl/result.json\necho '{{\"type\":\"step_finish\",\"sessionID\":\"sm\",\"part\":{{\"cost\":0}}}}'\n"
    );
    wex(&t.p("bin/opencode"), &body);
    let to = "#!/usr/bin/env bash\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    -k) shift 2 ;;\n    -*) shift ;;\n    *) shift; break ;;\n  esac\ndone\nexec \"$@\"\n";
    wex(&t.p("bin/timeout"), to);
    (wt, ev)
}

#[test]
fn ac1_docs_only_merge_carry_passes_and_is_idempotent() {
    let (t, r, ev, g) = ac1_fx("ac1-ok");
    merge_docs(&r);
    wr(&r.join(INV), "{\"r\":[\"f\"]}\n");
    let h = commit(&r, "merge");
    let (gl, want) = (
        ev.join("gates.log"),
        format!("CARRY review {g} -> {h} (docs-only-merge)"),
    );
    let p = |ex: &[&str]| pm_ev(&ev, &h, ex, &r, &t);
    let bef = rd(&gl);
    let dry = p(&["--no-log-carry"]);
    assert!(
        dry.contains(&want) && !dry.lines().any(|l| l.starts_with("FAIL ")),
        "{dry}"
    );
    assert_eq!(rd(&gl), bef);
    assert!(p(&[]).contains(&want));
    p(&[]);
    let log = rd(&gl);
    let n = log
        .lines()
        .filter(|l| l.contains("\"status\": \"carry\"") && l.contains("(docs-only-merge)"))
        .count();
    assert_eq!(n, 1, "{log}");
}

#[test]
fn ac1_docs_only_merge_carry_allows_updates_fragments_and_rejects_nested_or_non_md() {
    let (t, r, ev, g) = ac1_fx("ac1-frag-ok");
    merge_docs(&r);
    wr(
        &r.join("docs/updates/fragments/2026-12-30-feat-x.md"),
        "- feat x\n",
    );
    let h = commit(&r, "merge-frag");
    let want = format!("CARRY review {g} -> {h} (docs-only-merge)");
    let out = pm_ev(&ev, &h, &["--no-log-carry"], &r, &t);
    assert!(
        out.contains(&want) && !out.lines().any(|l| l.starts_with("FAIL ")),
        "{out}"
    );

    for (tag, bad_path) in [
        ("frag-nested", "docs/updates/fragments/sub/bad.md"),
        ("frag-non-md", "docs/updates/fragments/bad.txt"),
    ] {
        let (t, r, ev, _) = ac1_fx(tag);
        merge_docs(&r);
        wr(&r.join(bad_path), "bad\n");
        let h = commit(&r, "merge-bad-frag");
        let out = pm_ev(&ev, &h, &["--no-log-carry"], &r, &t);
        assert!(
            out.lines().any(|l| l.starts_with("FAIL ")) && !out.contains("(docs-only-merge)"),
            "{tag}: {out}"
        );
    }
}

#[test]
fn ac1_docs_only_merge_carry_fails_closed_on_code_symlink_exec_non_merge_and_post_g_impl() {
    let cases: &[&str] = &[
        "code",
        #[cfg(unix)]
        "symlink",
        "exec",
        "non_merge",
        "noop_merge",
        "post_g_impl",
    ];
    for &c in cases {
        let (t, r, ev, _) = ac1_fx(&format!("ac1-{c}"));
        let h = if c == "non_merge" {
            wr(&r.join(UPD), "ul\n");
            commit(&r, "l")
        } else if c == "noop_merge" {
            let _ = gcmd(&r, &["merge", "--no-ff", "--no-commit", "origin/main~1"]);
            wr(&r.join(UPD), "syn\n");
            commit(&r, "noop")
        } else {
            merge_docs(&r);
            match c {
                "code" => wr(&r.join("src/evil.txt"), "x\n"),
                #[cfg(unix)]
                "symlink" => {
                    fs::remove_file(r.join(UPD)).unwrap();
                    symlink("../src/app.txt", r.join(UPD)).unwrap();
                }
                "exec" => mx(&r.join(UPD)),
                "post_g_impl" => {
                    let il = ev.join("impl.log");
                    let x = json!({"ts":"2026-10-01T10:15:00Z","step":"main","round":2,"status":"done"});
                    wr(&il, &format!("{}{x}\n", rd(&il)));
                }
                _ => unreachable!(),
            }
            commit(&r, "m")
        };
        let o = pm_ev(&ev, &h, &[], &r, &t);
        assert!(
            o.lines().any(|l| l.starts_with("FAIL ")) && !o.contains("(docs-only-merge)"),
            "{c}: {o}"
        );
    }
}

#[test]
fn ac2_dispatch_args_skips_active_cooldowns_and_honors_ignore_flag() {
    let t = Temp::new("ac2");
    let ev = evd(&t);
    let (cf, dk, m) = caps(&t, "plan", &["inst-a", "inst-b"]);
    let (ka, kb) = (
        format!("gate:{dk}:{m}:inst-a"),
        format!("gate:{dk}:{m}:inst-b"),
    );
    let (dir, env) = (sk(), t.env());
    let cd = |a: &[&str]| dsk("implement", &dir, a, &t.0, &env);
    let dp = |ex: &[&str], e: &Env| disp(&dir, &ev, "plan", MED, &cf, ex, e);
    let set = |k: &str, s: &str| {
        let a = ["cooldown", "set", k, "usage_limit", "--seconds", s];
        ok(cd(&a)).trim().to_string()
    };
    let ra = set(&ka, "600");
    let led = t.p("state/ds-skills/quota-cooldowns.json");
    assert!(led.is_file());
    #[cfg(unix)]
    assert_eq!(mode(&led), 0o600);
    let inst = &jp(ok(dp(&[], &env)).trim())["target"]["providerInstanceId"];
    assert_eq!(inst, "inst-b");
    let rb = set(&kb, "900");
    let d2 = ec(dp(&[], &env), 3);
    assert!(d2.2.contains(&ra) && d2.2.contains(&rb), "{}", both(&d2));
    ok(dp(&["--ignore-cooldowns"], &env));
    let mut ig = t.env();
    ig.push(("DS_SKILLS_IGNORE_COOLDOWNS".into(), "1".into()));
    ok(dp(&[], &ig));
    #[cfg(unix)]
    {
        wr(&t.p("evil.json"), "{\"schema_version\":1,\"entries\":{}}\n");
        fs::remove_file(&led).unwrap();
        symlink(t.p("evil.json"), &led).unwrap();
        ec(cd(&["cooldown", "check", &ka]), 2);
    }
}

#[test]
fn ac3_dsclass_surfaces_error_events_and_preserves_cost_precedence() {
    let t = Temp::new("ac3");
    let (exp, evf) = (t.p("e.json"), t.p("e.jsonl"));
    wr(&exp, "{}");
    let (dir, env) = (sk(), t.env());
    let dc = |body: String| {
        wr(&evf, &body);
        let a = ["dsclass", exp.s(), evf.s(), "-"];
        let o = ok(dsk("implement", &dir, &a, &t.0, &env));
        let c: Vec<&str> = o.trim_end().split('\t').collect();
        assert_eq!(c.len(), 5, "{o:?}");
        (c[0].to_string(), c[1].to_string())
    };
    let e = |v: Value| json!({"type":"error","error":v}).to_string();
    let v1 = json!({"type":"provider.auth","message":"invalid\tkey\nfrom upstream"});
    let r1 = dc(e(v1));
    assert_eq!(r1.0, "unavailable");
    assert_eq!(r1.1, "provider.auth: invalid key from upstream");
    let sf = json!({"type":"step_finish","part":{"cost":0.5}});
    let v2 = json!({"name":"provider.go-limit","data":{"message":"limit"}});
    let r2 = dc(format!("{sf}\n{}", e(v2)));
    assert!(
        r2.0 == "unavailable" && r2.1.starts_with("cost: "),
        "{r2:?}"
    );
    let r3 = dc(e(
        json!({"type":"provider.go-limit","message":"x".repeat(400)}),
    ));
    assert!(r3.1.starts_with("provider.go-limit: "), "{r3:?}");
    assert!(r3.1.chars().count() <= 240, "{r3:?}");
}

#[test]
fn ac4_gate_diff_guard_in_git_repo_and_outside_repo_opt_in() {
    let (t, r) = fx_repo("ac4");
    let (ev, diff) = (evd(&t), t.p("p.diff"));
    wr(&diff, "diff --git a/x b/x\n+h\n");
    let cf = caps(&t, "review", &["neon-a"]).0;
    let (env, dir, gs) = (t.senv(&ev, BIN, false), sk(), sc("gate.sh"));
    let gsh = |a: &[&str]| sh(&gs, a, &r, &env);
    let g1 = ec(gsh(&["review", MED, "--preflight", "--diff", diff.s()]), 2);
    assert!(
        g1.2.contains("outside-repo") && !ev.join("gates.log").exists(),
        "{}",
        both(&g1)
    );
    let gp = |ex: &[&str]| {
        let mut a = vec!["--evid", ev.s(), "review", MED, "--diff", diff.s()];
        a.extend(["--caps-file", cf.s()]);
        a.extend_from_slice(ex);
        dsk("gate-prep", &dir, &a, &r, &env)
    };
    ec(gp(&[]), 2);
    ok(gp(&["--outside-repo"]));
    ec(gsh(&["review", MED, "--preflight", "--outside-repo"]), 2);
    let pa = [
        "plan",
        MED,
        "--preflight",
        "--outside-repo",
        "--diff",
        diff.s(),
    ];
    ec(gsh(&pa), 2);
}

#[test]
fn ac5_premerge_preflight_is_read_only_and_checks_release_trailer() {
    let (t, r) = fx_repo("ac5");
    let gh = t.p("gh.calls");
    let sh_gh = format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 99\n", gh.s());
    wex(&t.p("bin/gh"), &sh_gh);
    git(&r, &["checkout", "-qb", "feat"]);
    wr(&r.join("src/app.txt"), "f\n");
    wr(&r.join("scripts/release/cli.mjs"), "throw 1\n");
    let h = commit(&r, "f");
    let ev = t.p("evid");
    seed_ev(&r, &ev, &h);
    wr(&ev.join(format!("tier-recheck-{h}.md")), "Tier: medium\n");
    let gl = ev.join("gates.log");
    let bef = rd(&gl);
    let (env, pm) = (t.senv(&ev, BIN, true), sc("premerge-and-merge.sh"));
    let pmr = |a: &[&str]| sh(&pm, a, &r, &env);
    let o = ok(pmr(&["--preflight", "--base", "main"]));
    assert!(o.contains("INFO release-trailer:") && !gh.exists(), "{o}");
    assert_eq!(rd(&gl), bef);
    wr(&r.join("untracked.txt"), "d\n");
    ec(pmr(&["--preflight"]), 1);
    assert!(!gh.exists());
    ec(pmr(&["--preflight", "123"]), 2);
    for b in ["-bad", "a//b", "a.lock/b", "main\nother"] {
        ec(pmr(&["--preflight", "--base", b]), 2);
    }
}

#[test]
fn ac6_implement_pidfile_detach_status_attach_and_duplicate_refusal() {
    let (t, r) = fx_repo("ac6");
    let (wt, ev) = wt_setup(&t, &r, "sleep 1");
    let (env, im) = (t.senv(&ev, BIN, true), sc("implement.sh"));
    let ims = |a: &[&str]| sh(&im, a, &wt, &env);
    assert!(ok(ims(&["--status"])).contains("idle"));
    let det = ok(ims(&[MED, "--bootstrap", "none", "--detach"]));
    let pid = det
        .split_whitespace()
        .find_map(|w| w.strip_prefix("pid="))
        .unwrap();
    let pf = ev.join("impl.pid");
    assert!(pf.is_file());
    #[cfg(unix)]
    assert_eq!(mode(&pf), 0o600);
    assert!(ok(ims(&["--status"])).contains("running"));
    assert!(
        ec(ims(&[MED, "--bootstrap", "none"]), 2)
            .2
            .contains("active")
    );
    let _ = Command::new("kill").args(["-HUP", pid]).status();
    ok(ims(&["--attach"]));
    assert!(ev.join("impl-detached.log").is_file() && !pf.exists());
    assert!(rd(&ev.join("impl.log")).contains("\"status\": \"done\""));
    std::thread::sleep(Duration::from_millis(50));
}

#[test]
fn fix_r1_pidfile_outcome_and_clear_fail_closed() {
    let t = Temp::new("r1pf");
    let ev = evd(&t);
    let (dir, env) = (sk(), t.env());
    let im = |a: &[&str]| dsk("implement", &dir, a, &t.0, &env);
    let log = ev.join("impl.log");
    let done = json!({"status":"done","route":"r","reason":""});
    let start = json!({"status":"start","route":"","reason":""});
    let taint = json!({"status":"discarded","route":"r","reason":"worktree processes survived: 1"});
    wr(&log, &format!("{done}\n{start}\n"));
    ec(im(&["pidfile", "outcome", ev.s()]), 1);
    wr(&log, &format!("{taint}\n"));
    ec(im(&["pidfile", "outcome", ev.s()]), 6);
    let pf = ev.join("impl.pid");
    wr(&pf, "{bad");
    ec(im(&["pidfile", "clear", ev.s(), "--if-pid", "1"]), 2);
    assert!(pf.exists());
    // Oversized impl.pid fails closed on clear --if-pid without deleting it.
    wr(
        &pf,
        &format!("{{\"pid\":1,\"pad\":\"{}\"}}", "x".repeat(70_000)),
    );
    ec(im(&["pidfile", "clear", ev.s(), "--if-pid", "1"]), 2);
    assert!(pf.exists());
}

#[test]
fn fix_r2_pidfile_handoff_and_detach_log_mode_and_discard_holds_pid() {
    let t = Temp::new("r2pf");
    let ev = evd(&t);
    let (dir, env) = (sk(), t.env());
    let im = |a: &[&str]| dsk("implement", &dir, a, &t.0, &env);
    let me = std::process::id().to_string();
    // --handoff-pid fails when impl.pid is missing.
    ec(
        im(&[
            "pidfile",
            "write",
            ev.s(),
            &me,
            &me,
            "main",
            "0",
            t.0.s(),
            "-",
            "--handoff-pid",
            "999999",
        ]),
        2,
    );
    // --handoff-pid fails on owner mismatch.
    ok(im(&[
        "pidfile",
        "write",
        ev.s(),
        "111",
        "111",
        "main",
        "0",
        t.0.s(),
        "-",
    ]));
    ec(
        im(&[
            "pidfile",
            "write",
            ev.s(),
            &me,
            &me,
            "main",
            "0",
            t.0.s(),
            "-",
            "--handoff-pid",
            "222",
        ]),
        2,
    );
    // --handoff-pid transfers ownership when expected owner matches.
    ok(im(&[
        "pidfile",
        "write",
        ev.s(),
        &me,
        &me,
        "main",
        "0",
        t.0.s(),
        "-",
        "--handoff-pid",
        "111",
    ]));
    assert_eq!(
        jp(&rd(&ev.join("impl.pid")))["pid"],
        json!(std::process::id())
    );

    // --detach tightens a pre-existing 0644 impl-detached.log to 0600, and
    // failed outcome holds impl.pid through discard/bootstrap.
    let (tr, r) = fx_repo("r2det");
    let (wt, ev2) = wt_setup(&tr, &r, "sleep 1");
    let dlog = ev2.join("impl-detached.log");
    wr(&dlog, "old\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dlog, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let senv = tr.senv(&ev2, BIN, true);
    let sc_im = sc("implement.sh");
    ok(sh(
        &sc_im,
        &[MED, "--bootstrap", "none", "--detach"],
        &wt,
        &senv,
    ));
    #[cfg(unix)]
    assert_eq!(mode(&dlog), 0o600);
    ok(sh(&sc_im, &["--attach"], &wt, &senv));

    // On a failed round (no result.json), bootstrap runs while impl.pid is still held.
    let (tr2, r2) = fx_repo("r2hold");
    let (wt2, ev3) = wt_setup(&tr2, &r2, "");
    let pin = rimpl().3;
    let body = format!(
        "#!/bin/bash\n[ \"$1 $2\" = \"session export\" ] && {{ x=\"{pin}\"; p=${{x%%/*}}; r=${{x#*/}}; printf '{{\"info\":{{\"id\":\"%s\",\"cost\":0,\"tokens\":{{\"input\":5,\"output\":2}}}},\"messages\":[{{\"type\":\"assistant\",\"model\":{{\"providerID\":\"%s\",\"id\":\"%s\",\"variant\":\"%s\"}},\"error\":null}}]}}\\n' \"${{!#}}\" \"$p\" \"${{r%%#*}}\" \"${{r#*#}}\"; exit 0; }}\na=\"\"; while [ $# -gt 0 ]; do [ \"$1\" = --agent ] && a=$2; shift; done\n[ \"$a\" = implementer-probe ] && {{ echo '{{\"type\":\"step_finish\",\"sessionID\":\"sp\",\"part\":{{\"cost\":0}}}}'; exit 0; }}\necho '{{\"type\":\"step_finish\",\"sessionID\":\"sm\",\"part\":{{\"cost\":0}}}}'\n"
    );
    wex(&tr2.p("bin/opencode"), &body);
    let e2 = tr2.senv(&ev3, BIN, true);
    let mark = tr2.p("pid-during-boot");
    let boot = format!("test -f '{}/impl.pid' && touch '{}'", ev3.s(), mark.s());
    ec(sh(&sc_im, &[MED, "--bootstrap", &boot], &wt2, &e2), 1);
    assert!(
        mark.is_file(),
        "impl.pid must remain held while discard/bootstrap runs"
    );
    assert!(!ev3.join("impl.pid").exists());
}

#[test]
fn ac7_dispatch_args_emits_output_schema_and_fails_closed() {
    let t = Temp::new("ac7");
    let ev = evd(&t);
    let cf = caps(&t, "plan", &["neon-a"]).0;
    let (dir, env) = (sk(), t.env());
    let dp = |d: &Path, g: &str, tr: &str| disp(d, &ev, g, tr, &cf, &[], &env);
    let js = |f: &str| jp(&rd(&dir.join(f)));
    let (ps, rs) = (js("plan-schema.json"), js("review-schema.json"));
    for (g, tr, w) in [
        ("plan", MED, &ps),
        ("review", MED, &rs),
        ("security", "high", &rs),
        ("epoch", "high", &rs),
    ] {
        assert_eq!(&jp(ok(dp(&dir, g, tr)).trim())["outputSchema"], w, "{g}");
    }
    let bad = t.p("sk-bad");
    mk(&bad);
    fs::copy(dir.join("routing.json"), bad.join("routing.json")).unwrap();
    ec(dp(&bad, "plan", MED), 2);
    #[cfg(unix)]
    symlink(dir.join("plan-schema.json"), bad.join("plan-schema.json")).unwrap();
    ec(dp(&bad, "plan", MED), 2);
}

#[test]
fn ac10_implement_done_with_gitignored_ds_skills_bin_exits_zero() {
    let (t, r) = fx_repo("ac10");
    wr(&r.join(".gitignore"), "local-bin/\n");
    commit(&r, "ig");
    let (wt, ev) = wt_setup(&t, &r, "");
    let wb = wt.join("local-bin/ds-skills");
    mk(wb.parent().unwrap());
    fs::copy(BIN, &wb).unwrap();
    mx(&wb);
    let e = t.senv(&ev, wb.s(), true);
    ok(sh(
        &sc("implement.sh"),
        &[MED, "--bootstrap", "none"],
        &wt,
        &e,
    ));
    assert!(!wb.exists() && !ev.join("impl.pid").exists());
}

fn chk_guard(f: &str, s: &str, ns: &[&str]) {
    let ls: Vec<&str> = s.lines().collect();
    for n in ns {
        let mut hit = false;
        for (i, _) in ls.iter().enumerate().filter(|(_, l)| l.contains(n)) {
            hit = true;
            let ok = ls[i.saturating_sub(4)..i]
                .iter()
                .any(|x| x.contains("#[cfg(unix)]"));
            assert!(ok, "{f}:{}: {n}", i + 1);
        }
        assert!(hit, "{f}: {n}");
    }
}

#[test]
fn ac10_unix_imports_and_calls_are_cfg_unix_guarded() {
    let sd = root().join("crates/ds-skills/src");
    let f = |n: &str| rd(&sd.join(n));
    let (rt, imp, cd) = (f("routing.rs"), f("implement.rs"), f("cooldown.rs"));
    chk_guard("routing.rs", &rt, &[OOE, ".mode(0o600)"]);
    chk_guard(
        "implement.rs",
        &imp,
        &[
            "use std::os::unix::process::ExitStatusExt;",
            "status.signal()",
            OOE,
            "opts.mode(bits);",
        ],
    );
    chk_guard(
        "cooldown.rs",
        &cd,
        &[
            "use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};",
            "builder.mode(0o700);",
            "Permissions::from_mode(0o700)",
            "open.mode(0o600);",
        ],
    );
    let aw = imp.find("fn atomic_write_no_symlink_mode(").unwrap();
    let awb = &imp[aw..aw + imp[aw..].find("\nfn ").unwrap_or(imp.len() - aw)];
    assert!(awb.contains("let _ = mode;") || awb.contains("unused_variables"));
    let sb = &cd[cd
        .find("fn refuses_symlink_ledger_and_reclaims_stale_pid_lock(")
        .unwrap()..];
    let af = &sb[sb.find("#[cfg(unix)]").unwrap()..];
    let b = &af[..af.find("fs::remove_file(&ledger)").unwrap() + 60];
    assert!(b.starts_with("#[cfg(unix)]\n        {"), "{b}");
    for n in [
        "std::os::unix::fs::symlink",
        "assert!(load_entries(&ledger, now_epoch()).is_err());",
        "fs::remove_file(&ledger).unwrap();",
    ] {
        assert!(b.contains(n), "{n}:\n{b}");
    }
}
