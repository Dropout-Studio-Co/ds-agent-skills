use serde_json::{Value, json};
use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static N: AtomicU64 = AtomicU64::new(0);

struct Temp {
    p: PathBuf,
}
impl Temp {
    fn new(tag: &str) -> Self {
        let p = env::temp_dir().join(format!(
            "ds-cq-{tag}-{}-{}",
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
fn e(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}
fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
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
fn wr(p: &Path, d: impl AsRef<[u8]>) {
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, d).unwrap();
}
fn git_out(repo: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap()
}
fn git(repo: &Path, args: &[&str]) -> String {
    let o = git_out(repo, args);
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
fn commit(repo: &Path, files: &[(&str, &str)], msg: &str) -> String {
    for (path, content) in files {
        wr(&repo.join(path), content);
    }
    git(repo, &["add", "-A"]);
    git(
        repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            msg,
        ],
    );
    git(repo, &["rev-parse", "HEAD"])
}
fn init_repo(t: &Temp, name: &str) -> PathBuf {
    let origin = t.j(&format!("{name}.git"));
    let repo = t.j(name);
    Command::new("git")
        .args(["init", "-q", "--bare", origin.to_str().unwrap()])
        .current_dir(&t.p)
        .status()
        .unwrap();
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
fn base_env(t: &Temp) -> Vec<(String, String)> {
    vec![
        e("HOME", t.j("home").to_str().unwrap()),
        e("XDG_STATE_HOME", t.j("state").to_str().unwrap()),
    ]
}
fn cli(t: &Temp, args: &[&str], cwd: &Path) -> Out {
    let mut envs = base_env(t);
    envs.push(e("DS_SKILLS_BIN", bin()));
    run(bin(), args, cwd, &envs)
}
fn impl_cli(t: &Temp, args: &[&str], cwd: &Path) -> Out {
    let mut full = vec!["implement", "--skill-dir"];
    let sk = skill();
    let sks = sk.to_str().unwrap();
    full.push(sks);
    full.extend_from_slice(args);
    cli(t, &full, cwd)
}
fn routing_spec(route: &str) -> (String, String, String) {
    let cfg: Value =
        serde_json::from_str(&fs::read_to_string(skill().join("routing.json")).unwrap()).unwrap();
    let r = &cfg["routes"][route];
    (
        r["model"]
            .as_str()
            .or(r["model_id"].as_str())
            .unwrap()
            .to_string(),
        r["driver_kind"].as_str().unwrap().to_string(),
        r["option_key"].as_str().unwrap().to_string(),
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
fn plan_row(evid: &Path, file: &str) -> String {
    wr(
        &evid.join(file),
        "{\"structured_output\":{\"gate\":\"plan\",\"tier\":\"medium\",\"acceptance_criteria\":[\"ac\"],\"design\":\"d\",\"files\":[\"src/a.txt\"],\"tests\":[\"t\"]}}\n",
    );
    let bytes = fs::read(evid.join(file)).unwrap();
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(&bytes);
    let digest: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let (model, dk, _) = routing_spec("neon");
    let row = json!({
        "gate":"plan","status":"ok","route":"neon","model":model,"effort":"medium","driver_kind":dk,
        "provenance_mode":"t3-verified","engine":"t3-delegate","file":file,"file_sha256":digest,
        "key":digest,"session_id":"child-1","parent_thread_id":"parent-1","account":"acct-1"
    });
    format!("{}\n", serde_json::to_string(&row).unwrap())
}

#[test]
fn sanity_checks_hard_warnings_and_validation() {
    let t = Temp::new("sanity");
    let repo = init_repo(&t, "repo");
    let r = repo.to_str().unwrap();
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let san = |base: &str| impl_cli(&t, &["sanity", r, base], &repo);
    let clean = san(&head);
    ck(&clean, 0);
    assert!(!both(&clean).contains("HARD"), "{}", both(&clean));
    assert!(!both(&clean).contains("WARN"), "{}", both(&clean));
    #[cfg(unix)]
    {
        let outside = t.j("outside.txt");
        wr(&outside, "<<<<<<< HEAD\nconsole.log('x');\n");
        std::os::unix::fs::symlink(&outside, repo.join("src/link.ts")).unwrap();
        let o = san(&head);
        ck(&o, 0);
        assert!(!both(&o).contains("src/link.ts"), "{}", both(&o));
        fs::remove_file(repo.join("src/link.ts")).unwrap();
    }
    wr(&repo.join("src/conflict.txt"), "a\n<<<<<<< HEAD\nb\n");
    let o = san(&head);
    ck(&o, 1);
    assert!(o.1.contains("HARD"), "{}", both(&o));
    fs::remove_file(repo.join("src/conflict.txt")).unwrap();
    wr(&repo.join("swap.swp"), "x\n");
    let o = san(&head);
    ck(&o, 1);
    assert!(o.1.contains("HARD"), "{}", both(&o));
    fs::remove_file(repo.join("swap.swp")).unwrap();
    wr(&repo.join("src/markers.txt"), "keep\n=======\n");
    let o = san(&head);
    ck(&o, 0);
    assert!(!o.1.contains("HARD"), "{}", both(&o));
    fs::remove_file(repo.join("src/markers.txt")).unwrap();
    wr(&repo.join("README.md"), "Title\n=======\n");
    wr(&repo.join("src/app.ts"), "console.log('x');\n");
    wr(&repo.join("src/comment.rs"), "// dbg!(x);\n");
    wr(&repo.join("tests/test_app.ts"), "console.log('x');\n");
    wr(&repo.join("src/run.sh"), "#!/bin/sh\nmktemp -d\n");
    wr(
        &repo.join("src/comment.sh"),
        "#!/bin/sh\n# trap 'rm -rf \"$t\"' EXIT\nmktemp -d\n",
    );
    wr(
        &repo.join("src/good.sh"),
        "#!/bin/sh\nt=$(mktemp -d)\ntrap 'rm -rf \"$t\"' EXIT\n",
    );
    wr(&repo.join("src/bin.ts"), b"console.log('x');\0");
    let o = san(&head);
    ck(&o, 0);
    assert!(o.1.contains("WARN"), "{}", both(&o));
    assert!(!o.1.contains("HARD"), "{}", both(&o));
    assert!(o.1.contains("src/app.ts"), "{}", both(&o));
    assert!(o.1.contains("src/run.sh"), "{}", both(&o));
    assert!(o.1.contains("src/comment.sh"), "{}", both(&o));
    assert!(!o.1.contains("src/good.sh"), "{}", both(&o));
    assert!(!o.1.contains("src/comment.rs"), "{}", both(&o));
    assert!(!o.1.contains("tests/test_app.ts"), "{}", both(&o));
    assert!(!o.1.contains("src/bin.ts"), "{}", both(&o));
    wr(
        &repo.join("src/base.txt"),
        "base\nBinary files a and b differ\n<<<<<<< HEAD\n",
    );
    let o = san(&head);
    ck(&o, 1);
    assert!(o.1.contains("HARD"), "{}", both(&o));
    wr(&repo.join("src/base.txt"), "base\n");
    let o = impl_cli(&t, &["sanity"], &repo);
    ck(&o, 2);
    let o = impl_cli(&t, &["sanity", r, "--bad"], &repo);
    ck(&o, 2);
    let o = impl_cli(&t, &["sanity", t.p.to_str().unwrap(), &head], &t.p);
    ck(&o, 2);
    let repo2 = init_repo(&t, "repo2");
    let first = git(&repo2, &["rev-parse", "HEAD"]);
    commit(&repo2, &[("src/bad.txt", ">>>>>>> side\n")], "bad");
    let o = impl_cli(&t, &["sanity", repo2.to_str().unwrap(), &first], &repo2);
    ck(&o, 1);
    assert!(o.1.contains("HARD"), "{}", both(&o));
}

#[test]
fn sanity_does_not_follow_intermediate_symlink() {
    let t = Temp::new("sanity-sym");
    let repo = init_repo(&t, "repo");
    let base = git(&repo, &["rev-parse", "HEAD"]);
    commit(&repo, &[("d/target", "mktemp -d\n")], "add");
    let outside = t.j("outside");
    wr(&outside.join("target"), "#!/bin/sh\necho ok\n");
    fs::remove_dir_all(repo.join("d")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, repo.join("d")).unwrap();
    let o = impl_cli(&t, &["sanity", repo.to_str().unwrap(), &base], &repo);
    ck(&o, 0);
    assert!(!o.1.contains("d/target"), "{}", both(&o));
}

#[test]
fn sanity_final_records_warnings_and_fails_on_hard() {
    let t = Temp::new("final");
    let repo = t.j("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "T"]);
    git(&repo, &["config", "user.email", "t@e"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    let base = commit(&repo, &[("src/a.js", "// base\n")], "base");
    let evid = t.j("evid");
    fs::create_dir_all(&evid).unwrap();
    let plan = evid.join("plan.json");
    wr(
        &plan,
        "{\"structured_output\":{\"gate\":\"plan\",\"tier\":\"low\",\"acceptance_criteria\":[\"a\"],\"design\":\"d\",\"files\":[\"src/a.js\"],\"tests\":[\"t\"],\"risks\":[],\"rollback\":\"r\"}}\n",
    );
    let fin = |tag: &str, content: &str| {
        wr(&repo.join("src/a.js"), content);
        wr(
            &repo.join(".impl/result.json"),
            "{\"status\":\"done\",\"tests_run\":[],\"not_checked\":[],\"notes\":\"\"}\n",
        );
        impl_cli(
            &t,
            &[
                "final",
                evid.to_str().unwrap(),
                repo.to_str().unwrap(),
                plan.to_str().unwrap(),
                tag,
                "main",
                "1",
                "plan-sha",
                "low",
                "deepseek",
                "deepseek-v4.1-flash",
                "high",
                "sid",
                "0",
                "0",
                "0",
                "-",
                &base,
            ],
            &repo,
        )
    };
    let o = fin("warn", "// base\nconsole.log('x');\n");
    ck(&o, 0);
    let doc: Value =
        serde_json::from_str(&fs::read_to_string(evid.join("impl-warn.json")).unwrap()).unwrap();
    assert_eq!(doc["status"], "done");
    assert!(
        doc["sanity_warnings"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );
    let o = fin("hard", "// base\n<<<<<<< HEAD\n");
    ck(&o, 0);
    assert!(o.1.contains("failed"), "{}", both(&o));
    let doc: Value =
        serde_json::from_str(&fs::read_to_string(evid.join("impl-hard.json")).unwrap()).unwrap();
    assert_eq!(doc["status"], "failed");
    assert!(
        doc["reason"]
            .as_str()
            .unwrap()
            .contains("sanity check failed"),
        "{}",
        doc["reason"]
    );
    let log = fs::read_to_string(evid.join("impl.log")).unwrap();
    let last: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(last["status"], "failed");
}

#[test]
fn audit_notes_sections_bounds_and_fail_closed() {
    let t = Temp::new("audit");
    let repo = init_repo(&t, "repo");
    commit(
        &repo,
        &[
            ("src/a.txt", "feature\n"),
            ("REVIEW.md", "# Review notes\n"),
        ],
        "feature",
    );
    let evid = t.j("evid");
    fs::create_dir_all(&evid).unwrap();
    wr(&evid.join("PLAN.md"), "# Plan\n- criterion one\n");
    let notes = t.j("notes.md");
    wr(&notes, "extra auditor note\n");
    let trailbin = t.j("trailbin");
    fs::create_dir_all(&trailbin).unwrap();
    let trail = trailbin.join("trail");
    wr(
        &trail,
        "#!/bin/sh\n[ \"$1\" = \"blast\" ] || { echo \"trail: expected blast, got $1\" >&2; exit 2; }\nprintf 'blast-output\\n'\nprintf 'xxxxxxxxxx%.0s' $(seq 1 1000)\n",
    );
    #[cfg(unix)]
    fs::set_permissions(&trail, fs::Permissions::from_mode(0o755)).unwrap();
    let out = t.j("audit.md");
    let path = format!(
        "{}:{}",
        trailbin.to_str().unwrap(),
        env::var("PATH").unwrap()
    );
    let mut envs = base_env(&t);
    envs.push(e("PATH", &path));
    let skp = skill();
    let args = [
        "implement",
        "--skill-dir",
        skp.to_str().unwrap(),
        "audit-notes",
        "--evid",
        evid.to_str().unwrap(),
        "--worktree",
        repo.to_str().unwrap(),
        "--base",
        "origin/main",
        "--notes",
        notes.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ];
    let o = run(bin(), &args, &t.p, &envs);
    ck(&o, 0);
    let text = fs::read_to_string(&out).unwrap();
    assert!(text.len() <= 122880, "len {}", text.len());
    for needle in [
        "POL-34",
        "criterion one",
        "## Local sanity findings",
        "## REVIEW.md",
        "blast-output",
        "[truncated to 8192 bytes]",
        "extra auditor note",
        "## Git diff",
        "diff --git a/src/a.txt",
    ] {
        assert!(text.contains(needle), "missing {needle:?}: {text}");
    }
    let bad = impl_cli(
        &t,
        &[
            "audit-notes",
            "--evid",
            evid.to_str().unwrap(),
            "--worktree",
            repo.to_str().unwrap(),
            "--base",
            "refs/heads/main",
            "--out",
            out.to_str().unwrap(),
        ],
        &t.p,
    );
    ck(&bad, 2);
    let bad = impl_cli(
        &t,
        &[
            "audit-notes",
            "--evid",
            evid.to_str().unwrap(),
            "--worktree",
            repo.to_str().unwrap(),
            "--base",
            "origin/../x",
            "--out",
            out.to_str().unwrap(),
        ],
        &t.p,
    );
    ck(&bad, 2);
    let bad = impl_cli(
        &t,
        &[
            "audit-notes",
            "--evid",
            evid.to_str().unwrap(),
            "--worktree",
            repo.to_str().unwrap(),
            "--out",
            t.j("missingdir/out.md").to_str().unwrap(),
        ],
        &t.p,
    );
    ck(&bad, 2);
    let sym = t.j("out-link.md");
    let target = t.j("target.md");
    wr(&target, "keep\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &sym).unwrap();
    let bad = impl_cli(
        &t,
        &[
            "audit-notes",
            "--evid",
            evid.to_str().unwrap(),
            "--worktree",
            repo.to_str().unwrap(),
            "--out",
            sym.to_str().unwrap(),
        ],
        &t.p,
    );
    ck(&bad, 2);
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep\n");
    let empty = init_repo(&t, "empty");
    let ee = t.j("ee");
    fs::create_dir_all(&ee).unwrap();
    let bad = impl_cli(
        &t,
        &[
            "audit-notes",
            "--evid",
            ee.to_str().unwrap(),
            "--worktree",
            empty.to_str().unwrap(),
            "--out",
            t.j("e.md").to_str().unwrap(),
        ],
        &t.p,
    );
    ck(&bad, 2);
    let mut huge = String::new();
    for i in 0..8000 {
        huge.push_str(&format!("line {:04} {}\n", i, "y".repeat(30)));
    }
    commit(&repo, &[("huge.txt", &huge)], "huge");
    let evid2 = t.j("evid2");
    fs::create_dir_all(&evid2).unwrap();
    let planjson = evid2.join("plan-x.json");
    wr(
        &planjson,
        "{\"structured_output\":{\"gate\":\"plan\",\"tier\":\"medium\",\"acceptance_criteria\":[\"json criterion\"],\"design\":\"d\",\"files\":[\"src/a.txt\"],\"tests\":[\"t\"]}}\n",
    );
    let bytes = fs::read(&planjson).unwrap();
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(&bytes);
    let digest: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let row = json!({
        "gate":"plan","status":"ok","file":"plan-x.json","file_sha256":digest,"key":digest,
        "route":"neon","model":routing_spec("neon").0,"effort":"medium","account":"acct-1",
        "provenance_mode":"t3-verified","engine":"t3-delegate"
    });
    let log = format!("{}\n", serde_json::to_string(&row).unwrap());
    wr(&evid2.join("gates.log"), log);
    let out2 = t.j("audit2.md");
    let o = impl_cli(
        &t,
        &[
            "audit-notes",
            "--evid",
            evid2.to_str().unwrap(),
            "--worktree",
            repo.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap(),
        ],
        &t.p,
    );
    ck(&o, 0);
    let text = fs::read_to_string(&out2).unwrap();
    assert!(text.len() <= 122880, "len {}", text.len());
    assert!(
        text.contains("json criterion"),
        "{}",
        &text[..text.len().min(400)]
    );
    assert!(
        text.contains("[diff truncated to fit 122880-byte audit-notes budget]"),
        "len {}",
        text.len()
    );
    let audit = |ev: &Path, out: &Path, extra: &[&str]| {
        let mut args = vec![
            "audit-notes",
            "--evid",
            ev.to_str().unwrap(),
            "--worktree",
            repo.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        impl_cli(&t, &args, &t.p)
    };
    let evid3 = t.j("evid3");
    fs::create_dir_all(&evid3).unwrap();
    let target_json = t.j("target-plan.json");
    wr(
        &target_json,
        "{\"structured_output\":{\"acceptance_criteria\":[\"symlink-secret\"]}}\n",
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target_json, evid3.join("plan-link.json")).unwrap();
    let evid4 = t.j("evid4");
    fs::create_dir_all(&evid4).unwrap();
    let big = json!({"structured_output":{"acceptance_criteria":["big criterion"],"design":"z".repeat(22000)}});
    wr(
        &evid4.join("plan-big.json"),
        serde_json::to_string(&big).unwrap(),
    );
    let out4 = t.j("audit4.md");
    let o = audit(&evid4, &out4, &[]);
    ck(&o, 0);
    assert!(
        fs::read_to_string(&out4).unwrap().contains("big criterion"),
        "large plan criteria missing"
    );
    let out3 = t.j("audit3.md");
    let o = audit(&evid3, &out3, &[]);
    ck(&o, 0);
    assert!(
        !fs::read_to_string(&out3)
            .unwrap()
            .contains("symlink-secret"),
        "followed a symlink plan file"
    );
    #[cfg(unix)]
    {
        let secret = t.j("unreadable.md");
        wr(&secret, "x\n");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let o = audit(
            &evid,
            &t.j("nope.md"),
            &["--notes", secret.to_str().unwrap()],
        );
        ck(&o, 2);
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn implement_sh_audit_pre_gate_and_fail_closed() {
    let t = Temp::new("audit-sh");
    let repo = init_repo(&t, "repo");
    let wt = t.j("wt");
    git(
        &repo,
        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
    );
    let evid = t.j("evid");
    fs::create_dir_all(&evid).unwrap();
    let row = plan_row(&evid, "plan-p1.json");
    wr(&evid.join("gates.log"), row);
    let calls = t.j("calls.log");
    let ocbin = t.j("ocbin");
    fs::create_dir_all(&ocbin).unwrap();
    let oc = ocbin.join("opencode");
    wr(
        &oc,
        format!(
            "#!/bin/bash\nprintf '%s\\n' \"$*\" >> \"{}\"\nexit 1\n",
            calls.to_str().unwrap()
        ),
    );
    #[cfg(unix)]
    fs::set_permissions(&oc, fs::Permissions::from_mode(0o755)).unwrap();
    let tmo = ocbin.join("timeout");
    wr(
        &tmo,
        "#!/bin/sh\nwhile [ \"${1:-}\" = -k ]; do [ $# -ge 2 ] || exit 125; shift 2; done\n[ $# -ge 2 ] || exit 125\nshift\nexec \"$@\"\n",
    );
    #[cfg(unix)]
    fs::set_permissions(&tmo, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", ocbin.to_str().unwrap(), env::var("PATH").unwrap());
    let im = skill().join("scripts/implement.sh");
    let ims = im.to_str().unwrap();
    let imrun = |args: &[&str], cwd: &Path| {
        let mut envs = base_env(&t);
        envs.push(e("PATH", &path));
        envs.push(e("EVID", evid.to_str().unwrap()));
        envs.push(e("DS_SKILLS_BIN", bin()));
        let mut argv = vec![ims];
        argv.extend_from_slice(args);
        run("bash", &argv, cwd, &envs)
    };
    let o = imrun(&["--audit", "medium", "--bootstrap", "none"], &wt);
    ck(&o, 2);
    assert!(o.2.contains("cannot build audit notes"), "{}", both(&o));
    assert!(
        !evid.join("impl.log").exists()
            || !fs::read_to_string(evid.join("impl.log"))
                .unwrap()
                .contains("\"status\": \"start\""),
        "start row written: {}",
        both(&o)
    );
    assert!(
        !calls.exists() || fs::read_to_string(&calls).unwrap().trim().is_empty(),
        "model call on empty diff"
    );
    commit(&wt, &[("src/a.txt", "audited\n")], "audit change");
    let o = imrun(
        &[
            "--audit",
            "medium",
            "--bootstrap",
            "none",
            "--base",
            "refs/heads/main",
        ],
        &wt,
    );
    ck(&o, 2);
    assert!(o.2.contains("cannot build audit notes"), "{}", both(&o));
    assert!(
        !calls.exists() || fs::read_to_string(&calls).unwrap().trim().is_empty(),
        "model call on non-origin base"
    );
    let o = imrun(
        &["medium", "--bootstrap", "none", "--base", "origin/main"],
        &wt,
    );
    ck(&o, 2);
    let o = imrun(
        &["--audit", "medium", "--bootstrap", "none", "--step", "x"],
        &wt,
    );
    ck(&o, 2);
    let o = imrun(&["--audit", "medium", "--bootstrap", "none"], &wt);
    ck(&o, 3);
    let log = fs::read_to_string(evid.join("impl.log")).unwrap();
    let first: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(first["step"], "pre-gate-audit");
    assert_eq!(first["status"], "start");
    assert_eq!(first["cost_usd"].as_f64(), Some(0.0));
    let calls_txt = fs::read_to_string(&calls).unwrap();
    let skdir = skill();
    let tsv = run(
        bin(),
        &[
            "routing",
            "--skill-dir",
            skdir.to_str().unwrap(),
            "impl-tsv",
        ],
        &t.p,
        &[],
    );
    assert_eq!(tsv.0, 0, "{}", both(&tsv));
    let pin = tsv
        .1
        .lines()
        .next()
        .unwrap()
        .trim()
        .split('\t')
        .nth(5)
        .unwrap()
        .to_string();
    assert!(calls_txt.contains(&format!("--model {pin}")), "{calls_txt}");
    assert!(evid.join("audit-notes-pre-gate-audit.md").is_file());
    let o = imrun(
        &[
            "--audit",
            "medium",
            "--bootstrap",
            "none",
            "--base",
            "origin/main",
        ],
        &wt,
    );
    ck(&o, 3);
    assert!(!o.2.contains("unknown argument"), "{}", both(&o));
}

#[test]
fn verify_streams_logs_and_exit_codes() {
    let t = Temp::new("verify");
    let evid = t.j("evid");
    fs::create_dir_all(&evid).unwrap();
    let es = evid.to_str().unwrap();
    let v = |args: &[&str]| {
        let mut full = vec!["verify", "--evid", es];
        full.extend_from_slice(args);
        cli(&t, &full, &t.p)
    };
    let o = v(&[
        "--step",
        "ok",
        "--",
        "sh",
        "-c",
        "printf 'out\\n'; printf 'error: bad\\n' >&2; printf 'error: bad\\n' >&2; printf 'last\\n'",
    ]);
    ck(&o, 0);
    let log = fs::read_to_string(evid.join("verify-ok.log")).unwrap();
    assert!(log.contains("out\n") && log.contains("last\n"), "{log}");
    assert_eq!(log.matches("error: bad").count(), 2, "{log}");
    assert!(o.1.contains("verify ok: exit 0"), "{}", both(&o));
    assert!(o.1.contains("verify-ok.log"), "{}", both(&o));
    let o = v(&[
        "--step",
        "err",
        "--tail",
        "0",
        "--",
        "sh",
        "-c",
        "printf 'error: boom\\n' >&2; printf 'error: boom\\n' >&2; exit 7",
    ]);
    ck(&o, 7);
    assert!(o.1.contains("exit 7"), "{}", both(&o));
    assert_eq!(
        o.1.lines().filter(|l| l.contains("error: boom")).count(),
        1,
        "{}",
        o.1
    );
    let o = v(&[
        "--step",
        "dash",
        "--",
        "sh",
        "-c",
        "printf '%s\\n' \"$@\"",
        "sh",
        "--",
        "-x",
        "--flag",
    ]);
    ck(&o, 0);
    let log = fs::read_to_string(evid.join("verify-dash.log")).unwrap();
    assert!(log.contains("-x") && log.contains("--flag"), "{log}");
    let o = v(&[
        "--step",
        "lit",
        "--",
        "sh",
        "-c",
        "printf '%s\\n' \"$1\"",
        "sh",
        "$HOME;echo hi",
    ]);
    ck(&o, 0);
    assert!(
        fs::read_to_string(evid.join("verify-lit.log"))
            .unwrap()
            .contains("$HOME;echo hi")
    );
    let o = v(&["--step", "none", "--", "definitely-no-such-binary-xyz"]);
    ck(&o, 127);
    assert!(!evid.join("verify-none.log").exists());
    #[cfg(unix)]
    {
        let inexe = t.j("notexec");
        wr(&inexe, "#!/bin/sh\nexit 0\n");
        let o = v(&["--step", "perm", "--", inexe.to_str().unwrap()]);
        ck(&o, 126);
        let o = v(&["--step", "sig", "--", "sh", "-c", "kill -TERM $$"]);
        ck(&o, 143);
    }
    let o = v(&[
        "--step",
        "tail",
        "--tail",
        "1",
        "--",
        "sh",
        "-c",
        "printf 'one\\ntwo\\n'",
    ]);
    ck(&o, 0);
    assert!(o.1.contains("two"), "{}", o.1);
    assert!(!o.1.contains("one"), "{}", o.1);
    for bad in [
        vec!["--step", "../evil", "--", "true"],
        vec!["--step", ".", "--", "true"],
        vec!["--step", "..", "--", "true"],
        vec!["--step", "a/b", "--", "true"],
        vec!["--step", "x", "--tail", "501", "--", "true"],
        vec!["--step", "x", "--tail", "nope", "--", "true"],
        vec!["--step", "x", "--"],
        vec!["--step", "x", "--bogus", "1", "--", "true"],
        vec!["--step", "x", "--step", "y", "--", "true"],
    ] {
        let o = v(&bad);
        ck(&o, 2);
    }
    let o = cli(
        &t,
        &[
            "verify",
            "--evid",
            t.j("missing").to_str().unwrap(),
            "--step",
            "x",
            "--",
            "true",
        ],
        &t.p,
    );
    ck(&o, 2);
    let o = cli(&t, &["verify", "--evid", es, "--step", "x", "true"], &t.p);
    ck(&o, 2);
    let target = t.j("target");
    wr(&target, "keep\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, evid.join("verify-sym.log")).unwrap();
    let o = v(&["--step", "sym", "--", "true"]);
    ck(&o, 2);
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep\n");
    fs::create_dir_all(evid.join("verify-dir.log")).unwrap();
    let o = v(&["--step", "dir", "--", "true"]);
    ck(&o, 2);
    let o = cli(&t, &["verify", "--help"], &t.p);
    ck(&o, 0);
    assert!(o.1.contains("usage"), "{}", both(&o));
    let o = v(&["--step", "-h", "--", "true"]);
    ck(&o, 0);
    assert!(evid.join("verify--h.log").is_file());
}

#[test]
fn gate_prep_chains_preflight_and_dispatch() {
    let t = Temp::new("gprep");
    let repo = init_repo(&t, "repo");
    let evid = t.j("evid");
    fs::create_dir_all(&evid).unwrap();
    wr(&evid.join("facts.md"), "facts\n");
    let (model, dk, _) = routing_spec("neon");
    let cpath = t.j("caps.json");
    wr(&cpath, caps(&[(&model, &dk, "a")]));
    let sk = skill();
    let sks = sk.to_str().unwrap();
    let gp = |args: &[&str], cwd: &Path| {
        let mut full = vec![
            "gate-prep",
            "--skill-dir",
            sks,
            "--evid",
            evid.to_str().unwrap(),
        ];
        full.extend_from_slice(args);
        cli(&t, &full, cwd)
    };
    let ok = gp(
        &["plan", "medium", "--caps-file", cpath.to_str().unwrap()],
        &repo,
    );
    ck(&ok, 0);
    let j: Value = serde_json::from_str(ok.1.trim()).unwrap();
    assert_eq!(j["target"]["providerInstanceId"], "a");
    assert_eq!(j["route"], "neon");
    assert_eq!(j["effort"], "medium");
    assert!(evid.join("packet-plan.md").is_file());
    let again = gp(
        &["plan", "medium", "--caps-file", cpath.to_str().unwrap()],
        &repo,
    );
    ck(&again, 0);
    assert_eq!(again.1, ok.1);
    let multi = gp(
        &[
            "plan",
            "medium",
            "--high-effort",
            "arch-trust-state",
            "--high-effort",
            "scope-multi",
            "--caps-file",
            cpath.to_str().unwrap(),
        ],
        &repo,
    );
    ck(&multi, 0);
    let o = cli(&t, &["gate-prep", "--help"], &t.p);
    ck(&o, 0);
    assert!(o.1.contains("usage"), "{}", both(&o));
    let dirty = repo.join("dirty.txt");
    wr(&dirty, "x\n");
    let o = gp(
        &["plan", "medium", "--caps-file", cpath.to_str().unwrap()],
        &repo,
    );
    ck(&o, 2);
    fs::remove_file(&dirty).unwrap();
    for bad in [
        vec!["plan", "medium", "--bogus"],
        vec![
            "plan",
            "medium",
            "--base",
            "origin/main",
            "--base",
            "origin/main",
        ],
        vec!["plan", "medium", "--base="],
        vec!["bad", "medium"],
        vec!["plan", "max"],
        vec!["security", "low"],
        vec!["plan", "medium", "--delta"],
        vec!["review", "medium", "--delta", "--delta-from", "abc"],
        vec!["plan"],
    ] {
        let o = gp(&bad, &repo);
        ck(&o, 2);
    }
    let empty_caps = t.j("empty-caps.json");
    wr(&empty_caps, r#"{"providers":[]}"#);
    let o = gp(
        &[
            "plan",
            "medium",
            "--caps-file",
            empty_caps.to_str().unwrap(),
        ],
        &repo,
    );
    ck(&o, 3);
    let sk2 = t.j("skill2");
    fs::create_dir_all(sk2.join("scripts")).unwrap();
    fs::copy(skill().join("routing.json"), sk2.join("routing.json")).unwrap();
    wr(
        &sk2.join("scripts/gate.sh"),
        "#!/bin/sh\necho preflight-boom >&2\nexit 2\n",
    );
    let ev2 = t.j("evid2");
    fs::create_dir_all(&ev2).unwrap();
    wr(&ev2.join("facts.md"), "facts\n");
    let o = cli(
        &t,
        &[
            "gate-prep",
            "--skill-dir",
            sk2.to_str().unwrap(),
            "--evid",
            ev2.to_str().unwrap(),
            "plan",
            "medium",
            "--caps-file",
            cpath.to_str().unwrap(),
        ],
        &repo,
    );
    ck(&o, 2);
    assert!(o.2.contains("preflight-boom"), "{}", both(&o));
    assert!(!ev2.join("gates.log").exists());
}

#[test]
fn cleanup_safety_checks_and_idempotent_removal() {
    let t = Temp::new("cleanup");
    let repo = init_repo(&t, "repo");
    commit(
        &repo,
        &[(".gitignore", ".env\nnode_modules/\n*.bin\n")],
        "ignore",
    );
    git(&repo, &["push", "-q", "origin", "main"]);
    let main_sha = git(&repo, &["rev-parse", "HEAD"]);
    let cl = |cwd: &Path, args: &[&str], extra_env: &[(String, String)]| {
        let mut envs = base_env(&t);
        envs.extend(extra_env.iter().cloned());
        let mut full = vec!["cleanup"];
        full.extend_from_slice(args);
        run(bin(), &full, cwd, &envs)
    };
    let wt = t.j("wt");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            wt.to_str().unwrap(),
            &main_sha,
        ],
    );
    let wts = wt.to_str().unwrap();
    let o = cl(&repo, &["--help"], &[]);
    ck(&o, 0);
    assert!(o.1.contains("usage"), "{}", both(&o));
    let plain = t.j("plain");
    fs::create_dir_all(&plain).unwrap();
    let sub = repo.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let plains = plain.to_str().unwrap();
    let subs = sub.to_str().unwrap();
    let cases: Vec<(&Path, Vec<&str>)> = vec![
        (&wt, vec!["--worktree", wts, "--branch", "feature"]),
        (
            &repo,
            vec!["--worktree", repo.to_str().unwrap(), "--branch", "feature"],
        ),
        (&repo, vec!["--worktree", "/", "--branch", "feature"]),
        (&repo, vec!["--worktree", wts, "--branch", "main"]),
        (
            &repo,
            vec![
                "--worktree",
                wts,
                "--branch",
                "main",
                "--base",
                "origin/HEAD",
            ],
        ),
        (
            &repo,
            vec!["--worktree", wts, "--branch", "main", "--base", "release"],
        ),
        (&repo, vec!["--worktree", wts, "--branch", "-bad"]),
        (&repo, vec!["--worktree", plains, "--branch", "feature"]),
        (&repo, vec!["--worktree", subs, "--branch", "feature"]),
    ];
    for (cwd, args) in &cases {
        let o = cl(cwd, args, &[]);
        ck(&o, 2);
    }
    fs::remove_dir(&sub).unwrap();
    let home_wt = t.j("homewt");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "homebr",
            home_wt.to_str().unwrap(),
            &main_sha,
        ],
    );
    let o = cl(
        &repo,
        &[
            "--worktree",
            home_wt.to_str().unwrap(),
            "--branch",
            "homebr",
        ],
        &[e("HOME", &format!("{}/child", home_wt.to_str().unwrap()))],
    );
    ck(&o, 2);
    wr(&wt.join("dirty.txt"), "x\n");
    let o = cl(&repo, &["--worktree", wts, "--branch", "feature"], &[]);
    ck(&o, 1);
    assert!(wt.exists());
    fs::remove_file(wt.join("dirty.txt")).unwrap();
    wr(&wt.join(".env"), "SECRET=1\n");
    let o = cl(&repo, &["--worktree", wts, "--branch", "feature"], &[]);
    ck(&o, 1);
    fs::remove_file(wt.join(".env")).unwrap();
    wr(&wt.join("node_modules/.ENV"), "SECRET=1\n");
    let o = cl(&repo, &["--worktree", wts, "--branch", "feature"], &[]);
    ck(&o, 1);
    assert!(o.2.contains("node_modules/.ENV"), "{}", both(&o));
    fs::remove_file(wt.join("node_modules/.ENV")).unwrap();
    wr(&wt.join("node_modules/pkg/x.js"), "ok\n");
    let o = cl(&repo, &["--worktree", wts, "--branch", "feature"], &[]);
    ck(&o, 0);
    assert!(!wt.exists());
    assert!(!git(&repo, &["branch", "--list", "feature"]).contains("feature"));
    let o = cl(&repo, &["--worktree", wts, "--branch", "feature"], &[]);
    ck(&o, 0);
    assert!(
        o.1.contains("skip worktree (already removed)"),
        "{}",
        both(&o)
    );
    assert!(
        o.1.contains("skip branch (already deleted)"),
        "{}",
        both(&o)
    );
    let live = t.j("live");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "livebr",
            live.to_str().unwrap(),
            &main_sha,
        ],
    );
    let mut child = Command::new("sleep")
        .arg("60")
        .current_dir(&live)
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let o = cl(
        &repo,
        &["--worktree", live.to_str().unwrap(), "--branch", "livebr"],
        &[],
    );
    let _ = child.kill();
    let _ = child.wait();
    ck(&o, 1);
    assert!(live.exists());
    let o = cl(
        &repo,
        &["--worktree", live.to_str().unwrap(), "--branch", "livebr"],
        &[],
    );
    ck(&o, 0);
    let un = t.j("unmerged");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "unmergedbr",
            un.to_str().unwrap(),
            &main_sha,
        ],
    );
    commit(&un, &[("src/u.txt", "unmerged\n")], "unmerged");
    let o = cl(
        &repo,
        &["--worktree", un.to_str().unwrap(), "--branch", "unmergedbr"],
        &[],
    );
    ck(&o, 1);
    assert!(un.exists());
    assert!(git(&repo, &["branch", "--list", "unmergedbr"]).contains("unmergedbr"));
    let sq = t.j("squash");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sqbr",
            sq.to_str().unwrap(),
            &main_sha,
        ],
    );
    commit(&sq, &[("src/sq.txt", "squashed\n")], "squash");
    wr(&repo.join("src/sq.txt"), "squashed\n");
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "squash merge",
        ],
    );
    git(&repo, &["push", "-q", "origin", "main"]);
    let o = cl(
        &repo,
        &["--worktree", sq.to_str().unwrap(), "--branch", "sqbr"],
        &[],
    );
    ck(&o, 0);
    assert!(!sq.exists());
    assert!(!git(&repo, &["branch", "--list", "sqbr"]).contains("sqbr"));
}

#[test]
fn docs_contracts_and_size_limits() {
    let sk = skill();
    let skill_md = fs::read_to_string(sk.join("SKILL.md")).unwrap();
    assert!(
        skill_md.len() <= 25600,
        "SKILL.md is {} bytes",
        skill_md.len()
    );
    for needle in [
        "Gemini Helium",
        "Gemini 4 Hydrogen",
        "--from-child",
        "--audit",
        "gate-prep",
        "cleanup",
        "verify",
        "parallel",
        "prefix",
        "micro-change",
    ] {
        assert!(skill_md.contains(needle), "SKILL.md missing {needle:?}");
    }
    let ds_tokens: Vec<String> = skill_md
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|w| w.starts_with("ds-") && *w != "ds-dev-protocol" && *w != "ds-")
        .map(str::to_string)
        .collect();
    assert!(ds_tokens.is_empty(), "sibling ds-* tokens: {ds_tokens:?}");
    assert!(
        skill_md.contains("(--record EVID/raw-<gate>-<key>.json|--from-child)"),
        "SKILL.md must make --record and --from-child exclusive"
    );
    let reference = fs::read_to_string(sk.join("reference.md")).unwrap();
    assert!(
        reference.contains("contract 8"),
        "reference missing contract 8"
    );
    assert!(
        !reference.contains("contract 7"),
        "reference still has contract 7"
    );
    for needle in [
        "gate.sh --from-child",
        "ds-skills gate dispatch-args",
        "ds-skills gate build-packet",
        "--delta-from",
        "packet-security.md",
        "implement.sh --audit",
        "ds-skills implement audit-notes",
        "ds-skills implement sanity",
        "ds-skills verify",
        "ds-skills gate-prep",
        "ds-skills cleanup",
        "Gemini Helium",
        "Gemini 4 Hydrogen",
        "Shopify Hydrogen",
        "trail skeleton",
        "trail callers",
        "over 15 files, 400 changed lines, or 1 package",
        "attack-surface",
        "95%",
        "prefix cache",
        "micro-change",
    ] {
        assert!(
            reference.contains(needle),
            "reference.md missing {needle:?}"
        );
    }
    let brief = fs::read_to_string(sk.join("implementer-brief.md")).unwrap();
    for needle in [
        "Pre-completion nit checklist (POL-34)",
        "694",
        "doc/comment-sync",
        "20.5%",
        "shell-quoting/safety",
        "1.3%",
    ] {
        assert!(brief.contains(needle), "brief missing {needle:?}");
    }
    let numbered = brief
        .lines()
        .filter(|l| {
            let l = l.trim_start();
            l.chars().next().is_some_and(|c| c.is_ascii_digit()) && l.contains(". ")
        })
        .count();
    assert!(
        numbered >= 10,
        "expected 10 checklist items, got {numbered}"
    );
    let forbidden = [
        "cswap",
        "agy",
        "Sonnet",
        "xhigh",
        "provisional",
        "code-review",
        "sandboxed",
        "Claude",
        "write them first",
    ];
    for token in forbidden {
        for (name, text) in [
            ("SKILL.md", &skill_md),
            ("reference.md", &reference),
            ("implementer-brief.md", &brief),
        ] {
            assert!(!text.contains(token), "{name} has forbidden token {token}");
        }
    }
    let cfg: Value =
        serde_json::from_str(&fs::read_to_string(sk.join("routing.json")).unwrap()).unwrap();
    let mut tokens: Vec<String> = Vec::new();
    for route in cfg["routes"].as_object().unwrap().values() {
        for key in ["provider", "driver_kind", "model", "model_id"] {
            if let Some(v) = route[key].as_str()
                && v != "opencode"
            {
                tokens.push(v.to_string());
            }
        }
        if let (Some(p), Some(m)) = (route["provider"].as_str(), route["model_id"].as_str()) {
            tokens.push(format!("{p}/{m}"));
        }
    }
    let block_free = {
        let start = skill_md.find("<!-- routing:start -->").unwrap();
        let end = skill_md.find("<!-- routing:end -->").unwrap();
        format!("{}{}", &skill_md[..start], &skill_md[end..])
            .lines()
            .filter(|line| !line.starts_with("description: '"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for token in &tokens {
        assert!(
            !reference.contains(token),
            "reference has routing token {token}"
        );
        assert!(!brief.contains(token), "brief has routing token {token}");
        assert!(
            !block_free.contains(token),
            "SKILL.md has routing token {token} outside block"
        );
    }
    let agents = fs::read_to_string(root().join("AGENTS.md")).unwrap();
    for needle in [
        "conductor.rs",
        "neon_quota_levers_tests.rs",
        "neon_quota_levers_v2_gate_tests.rs",
        "neon_quota_levers_v2_conductor_tests.rs",
        "ds-skills verify|gate-prep|cleanup",
        "dispatch-args",
        "build-packet",
        "implement audit-notes",
        "implement sanity",
        "gate.sh --from-child",
        "implement.sh --audit",
        "Contract 8",
    ] {
        assert!(agents.contains(needle), "AGENTS.md missing {needle:?}");
    }
    let old_tests =
        fs::read_to_string(root().join("crates/ds-skills/tests/neon_quota_levers_tests.rs"))
            .unwrap();
    assert!(old_tests.contains("\"contract 8\""));
    assert!(!old_tests.contains("\"contract 7\""));
    let im = fs::read_to_string(sk.join("scripts/implement.sh")).unwrap();
    assert!(
        im.lines().count() <= 200,
        "implement.sh {}",
        im.lines().count()
    );
    assert!(im.contains("--audit") && im.contains("pre-gate-audit") && im.contains("audit-notes"));
    let self_size =
        fs::metadata(root().join("crates/ds-skills/tests/neon_quota_levers_v2_conductor_tests.rs"))
            .unwrap()
            .len();
    assert!(self_size <= 45000, "test file is {self_size} bytes");
    let self_text = fs::read_to_string(
        root().join("crates/ds-skills/tests/neon_quota_levers_v2_conductor_tests.rs"),
    )
    .unwrap();
    let skip_needle = format!("{}{}", ".sk", "ip(");
    let only_needle = format!("{}{}", ".on", "ly(");
    assert!(!self_text.contains(&skip_needle) && !self_text.contains(&only_needle));
}
