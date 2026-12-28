//! Integration tests for ds-dev-protocol mechanical upgrades (AC1–AC7).

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Temp {
    p: PathBuf,
}

impl Temp {
    fn new(tag: &str) -> Self {
        let p = env::temp_dir().join(format!(
            "ds-p12-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join("home")).unwrap();
        fs::create_dir_all(p.join("state")).unwrap();
        fs::create_dir_all(p.join("bin")).unwrap();
        Self { p }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.p.join(name)
    }

    fn base_env(&self) -> Vec<(String, String)> {
        vec![
            ("HOME".into(), self.p.join("home").s().to_string()),
            (
                "XDG_STATE_HOME".into(),
                self.p.join("state").s().to_string(),
            ),
        ]
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.p);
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

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
}

fn wr(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

#[cfg(unix)]
fn chmod_exec(path: &Path) {
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn run(program: &str, args: &[&str], cwd: &Path, envs: &[(String, String)]) -> Out {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let o = cmd
        .output()
        .unwrap_or_else(|e| panic!("failed to run {program} {args:?}: {e}"));
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

fn both(o: &Out) -> String {
    format!("stdout:\n{}\nstderr:\n{}", o.1, o.2)
}

fn sha_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn sha_file(path: &Path) -> String {
    sha_bytes(&fs::read(path).unwrap())
}

fn git(repo: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn git_bytes(repo: &Path, args: &[&str]) -> Vec<u8> {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?} failed");
    o.stdout
}

fn routing_gate(gate: &str, tier: &str) -> (String, String, String, String, String) {
    let o = run(
        bin(),
        &["routing", "--skill-dir", skill().s(), "gate-tsv", gate],
        &root(),
        &[],
    );
    assert_eq!(o.0, 0, "{}", both(&o));
    let line = o.1.lines().next().unwrap();
    let cols: Vec<&str> = line.split('\t').collect();
    let eff = run(
        bin(),
        &[
            "routing",
            "--skill-dir",
            skill().s(),
            "effort",
            gate,
            tier,
            "",
        ],
        &root(),
        &[],
    );
    assert_eq!(eff.0, 0, "{}", both(&eff));
    (
        cols[1].to_string(),
        cols[2].to_string(),
        cols[3].to_string(),
        cols[4].to_string(),
        eff.1.trim().to_string(),
    )
}

fn routing_impl(idx: usize) -> (String, String, String, String, String, String) {
    let o = run(
        bin(),
        &["routing", "--skill-dir", skill().s(), "impl-tsv"],
        &root(),
        &[],
    );
    assert_eq!(o.0, 0, "{}", both(&o));
    let line = o.1.lines().nth(idx).unwrap();
    let cols: Vec<&str> = line.split('\t').collect();
    (
        cols[0].to_string(), // route
        cols[1].to_string(), // provider
        cols[2].to_string(), // model
        cols[3].to_string(), // model_id
        cols[4].to_string(), // effort
        cols[5].to_string(), // pin
    )
}

fn init_repo_with_origin(t: &Temp, name: &str) -> (PathBuf, PathBuf) {
    let origin = t.path(&format!("{name}.git"));
    let repo = t.path(name);
    fs::create_dir_all(&origin).unwrap();
    fs::create_dir_all(&repo).unwrap();
    git(&origin, &["init", "--bare", "-q", "-b", "main"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["remote", "add", "origin", origin.s()]);
    wr(&repo.join("src/app.txt"), "base\n");
    wr(&repo.join("docs/updates.md"), "# Updates\n\n- base\n");
    wr(
        &repo.join("docs/architecture/rendering-route-inventory.json"),
        "{\"routes\":[\"base\"]}\n",
    );
    wr(
        &repo.join("docs/architecture/rendering-strategy.md"),
        "# Strategy\n\nbase\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);
    (repo, origin)
}

fn seed_passing_evid(
    repo: &Path,
    evid: &Path,
    tier: &str,
    gated_head: &str,
    plan_ts: &str,
    impl_ts: &str,
    gate_ts: &str,
) {
    fs::create_dir_all(evid).unwrap();
    let facts = evid.join("facts.md");
    wr(&facts, "facts\n");
    let facts_sha = sha_file(&facts);
    wr(&evid.join("PLAN.md"), format!("Tier: {tier}\n").as_str());

    let (pr, pm, _po, pdk, pe) = routing_gate("plan", tier);
    let plan_name = format!("plan-{facts_sha}.json");
    let plan_doc = json!({
        "structured_output": {
            "gate": "plan",
            "tier": tier,
            "acceptance_criteria": ["ac"],
            "design": "d",
            "files": ["src/app.txt", "docs/updates.md", "docs/architecture/rendering-route-inventory.json", "docs/architecture/rendering-strategy.md"],
            "tests": ["t"],
            "risks": [],
            "rollback": "r"
        }
    });
    wr(
        &evid.join(&plan_name),
        &serde_json::to_string(&plan_doc).unwrap(),
    );
    let plan_sha = sha_file(&evid.join(&plan_name));

    let plan_row = json!({
        "ts": plan_ts,
        "engine": "t3-delegate",
        "provenance_mode": "t3-verified",
        "gate": "plan",
        "tier": tier,
        "round": 1,
        "key": facts_sha,
        "facts_sha256": facts_sha,
        "base_ref": "",
        "base_sha": "",
        "diff_sha256": "",
        "head_sha": gated_head,
        "route": pr,
        "model": pm,
        "effort": pe,
        "session_id": "plan-s1",
        "parent_thread_id": "parent-1",
        "account": "neon-a",
        "driver_kind": pdk,
        "verdict": "pass",
        "status": "ok",
        "reason": "",
        "file": plan_name,
        "file_sha256": plan_sha
    });

    let (rr, rm, _ro, rdk, re) = routing_gate("review", tier);
    let mb = git(repo, &["merge-base", "origin/main", gated_head]);
    let diff_sha = sha_bytes(&git_bytes(
        repo,
        &["diff", "--no-color", "--full-index", &mb, gated_head],
    ));
    let rev_name = format!("review-{gated_head}.json");
    let rev_doc = json!({
        "structured_output": {
            "gate": "review",
            "head_sha": gated_head,
            "verdict": "pass",
            "summary": "ok",
            "findings": []
        }
    });
    wr(
        &evid.join(&rev_name),
        &serde_json::to_string(&rev_doc).unwrap(),
    );
    let rev_sha = sha_file(&evid.join(&rev_name));
    let rev_row = json!({
        "ts": gate_ts,
        "engine": "t3-delegate",
        "provenance_mode": "t3-verified",
        "gate": "review",
        "tier": tier,
        "round": 1,
        "key": gated_head,
        "facts_sha256": facts_sha,
        "base_ref": "origin/main",
        "base_sha": mb,
        "diff_sha256": diff_sha,
        "head_sha": gated_head,
        "route": rr,
        "model": rm,
        "effort": re,
        "session_id": "rev-s1",
        "parent_thread_id": "parent-1",
        "account": "neon-a",
        "driver_kind": rdk,
        "verdict": "pass",
        "status": "ok",
        "reason": "",
        "file": rev_name,
        "file_sha256": rev_sha
    });
    wr(
        &evid.join("gates.log"),
        &format!(
            "{}\n{}\n",
            serde_json::to_string(&plan_row).unwrap(),
            serde_json::to_string(&rev_row).unwrap()
        ),
    );
    let (ir, _ip, imodel, _imid, ie, _ipin) = routing_impl(0);
    let impl_row = json!({
        "ts": impl_ts,
        "step": "main",
        "round": 1,
        "plan_sha256": plan_sha,
        "tier": tier,
        "route": ir,
        "model": imodel,
        "effort": ie,
        "status": "done",
        "reason": "",
        "session_id": "ses-1",
        "files": ["src/app.txt"],
        "input_tokens": 10,
        "output_tokens": 10,
        "cost_usd": 0
    });
    wr(
        &evid.join("impl.log"),
        &format!("{}\n", serde_json::to_string(&impl_row).unwrap()),
    );
}

fn epoch_iso(offset_secs: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let secs = now + offset_secs;
    // Simple civil date conversion via date -u for test assertions only
    let o = Command::new("date")
        .args(["-u", "-r", &secs.to_string(), "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

// ---------------------------------------------------------------------------
// AC1: docs-only-merge carry
// ---------------------------------------------------------------------------

#[test]
fn ac1_docs_only_merge_carry_passes_and_is_idempotent() {
    let t = Temp::new("ac1-pass");
    let (repo, _origin) = init_repo_with_origin(&t, "repo");
    git(&repo, &["checkout", "-qb", "feat"]);
    wr(&repo.join("src/app.txt"), "feature\n");
    wr(&repo.join("docs/updates.md"), "# Updates\n\n- feat\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "feat"]);
    let g = git(&repo, &["rev-parse", "HEAD"]);

    let evid = t.path("evid");
    seed_passing_evid(
        &repo,
        &evid,
        "medium",
        &g,
        "2026-10-01T10:00:00Z",
        "2026-10-01T10:05:00Z",
        "2026-10-01T10:10:00Z",
    );

    // Advance origin/main touching docs/updates.md (conflicts with feat).
    git(&repo, &["checkout", "-q", "main"]);
    wr(&repo.join("docs/updates.md"), "# Updates\n\n- main\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "main docs"]);
    git(&repo, &["push", "-q", "origin", "main"]);

    // Merge origin/main into feat resolving docs/updates.md + updating inventory.
    git(&repo, &["checkout", "-q", "feat"]);
    let _ = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["merge", "--no-commit", "--no-ff", "origin/main"])
        .output();
    wr(
        &repo.join("docs/updates.md"),
        "# Updates\n\n- main\n- feat\n",
    );
    wr(
        &repo.join("docs/architecture/rendering-route-inventory.json"),
        "{\"routes\":[\"base\",\"feat\"]}\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "merge origin/main"]);
    let h = git(&repo, &["rev-parse", "HEAD"]);

    // Dry run with --no-log-carry writes zero carry rows.
    let before = fs::read_to_string(evid.join("gates.log")).unwrap();
    let dry = run(
        bin(),
        &[
            "premerge",
            "--skill-dir",
            skill().s(),
            "evidence",
            evid.s(),
            &h,
            "medium",
            "main",
            "repo",
            "--no-log-carry",
        ],
        &repo,
        &t.base_env(),
    );
    assert_eq!(dry.0, 0, "{}", both(&dry));
    assert!(
        dry.1
            .contains(&format!("CARRY review {g} -> {h} (docs-only-merge)")),
        "{}",
        both(&dry)
    );
    assert!(
        !dry.1.lines().any(|l| l.starts_with("FAIL ")),
        "{}",
        both(&dry)
    );
    assert_eq!(fs::read_to_string(evid.join("gates.log")).unwrap(), before);

    // Real run logs exactly one carry row, and a second run stays idempotent.
    let r1 = run(
        bin(),
        &[
            "premerge",
            "--skill-dir",
            skill().s(),
            "evidence",
            evid.s(),
            &h,
            "medium",
            "main",
            "repo",
        ],
        &repo,
        &t.base_env(),
    );
    assert_eq!(r1.0, 0, "{}", both(&r1));
    assert!(
        r1.1.contains(&format!("CARRY review {g} -> {h} (docs-only-merge)")),
        "{}",
        both(&r1)
    );
    let r2 = run(
        bin(),
        &[
            "premerge",
            "--skill-dir",
            skill().s(),
            "evidence",
            evid.s(),
            &h,
            "medium",
            "main",
            "repo",
        ],
        &repo,
        &t.base_env(),
    );
    assert_eq!(r2.0, 0, "{}", both(&r2));
    let log = fs::read_to_string(evid.join("gates.log")).unwrap();
    let carries: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("\"status\": \"carry\"") && l.contains("(docs-only-merge)"))
        .collect();
    assert_eq!(carries.len(), 1, "expected idempotent carry row:\n{log}");
}

#[test]
fn ac1_docs_only_merge_carry_fails_closed_on_code_symlink_exec_non_merge_and_post_g_impl() {
    for case in ["code", "symlink", "exec", "non_merge", "post_g_impl"] {
        let t = Temp::new(&format!("ac1-fail-{case}"));
        let (repo, _origin) = init_repo_with_origin(&t, "repo");
        git(&repo, &["checkout", "-qb", "feat"]);
        wr(&repo.join("src/app.txt"), "feature\n");
        wr(&repo.join("docs/updates.md"), "# Updates\n\n- feat\n");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "feat"]);
        let g = git(&repo, &["rev-parse", "HEAD"]);

        let evid = t.path("evid");
        seed_passing_evid(
            &repo,
            &evid,
            "medium",
            &g,
            "2026-10-01T10:00:00Z",
            "2026-10-01T10:05:00Z",
            "2026-10-01T10:10:00Z",
        );

        git(&repo, &["checkout", "-q", "main"]);
        wr(&repo.join("docs/updates.md"), "# Updates\n\n- main\n");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-qm", "main docs"]);
        git(&repo, &["push", "-q", "origin", "main"]);

        git(&repo, &["checkout", "-q", "feat"]);
        let h = if case == "non_merge" {
            wr(&repo.join("docs/updates.md"), "# Updates\n\n- linear\n");
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-qm", "linear docs"]);
            git(&repo, &["rev-parse", "HEAD"])
        } else {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["merge", "--no-commit", "--no-ff", "origin/main"])
                .output();
            wr(
                &repo.join("docs/updates.md"),
                "# Updates\n\n- main\n- feat\n",
            );
            match case {
                "code" => wr(&repo.join("src/evil.txt"), "boom\n"),
                "symlink" => {
                    fs::remove_file(repo.join("docs/updates.md")).unwrap();
                    #[cfg(unix)]
                    std::os::unix::fs::symlink("../src/app.txt", repo.join("docs/updates.md"))
                        .unwrap();
                }
                "exec" => {
                    #[cfg(unix)]
                    chmod_exec(&repo.join("docs/updates.md"));
                }
                "post_g_impl" => {
                    let mut log = fs::read_to_string(evid.join("impl.log")).unwrap();
                    let extra = json!({
                        "ts": "2026-10-01T10:15:00Z",
                        "step": "main",
                        "round": 2,
                        "status": "done"
                    });
                    log.push_str(&format!("{}\n", serde_json::to_string(&extra).unwrap()));
                    wr(&evid.join("impl.log"), &log);
                }
                _ => unreachable!(),
            }
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-qm", "merge"]);
            git(&repo, &["rev-parse", "HEAD"])
        };

        let o = run(
            bin(),
            &[
                "premerge",
                "--skill-dir",
                skill().s(),
                "evidence",
                evid.s(),
                &h,
                "medium",
                "main",
                "repo",
            ],
            &repo,
            &t.base_env(),
        );
        assert_eq!(o.0, 0, "{case}: {}", both(&o));
        assert!(
            o.1.lines().any(|l| l.starts_with("FAIL ")),
            "{case}: expected FAIL line:\n{}",
            both(&o)
        );
        assert!(
            !o.1.contains("(docs-only-merge)"),
            "{case}: must not carry:\n{}",
            both(&o)
        );
    }
}

// ---------------------------------------------------------------------------
// AC2: quota cooldown ledger + dispatch-args skip/exit 3 + --ignore-cooldowns
// ---------------------------------------------------------------------------

#[test]
fn ac2_dispatch_args_skips_active_cooldowns_and_honors_ignore_flag() {
    let t = Temp::new("ac2-dispatch");
    let evid = t.path("evid");
    fs::create_dir_all(&evid).unwrap();
    let (_r, m, _o, dk, _e) = routing_gate("plan", "medium");
    let (fr, fm, _fo, fdk, _fe) = routing_gate("plan", "medium");
    let _ = (fr, fm, fdk);
    let caps_path = t.path("caps.json");
    wr(
        &caps_path,
        &serde_json::to_string(&json!({
            "providers": [
                {"providerInstanceId": "inst-a", "driverKind": dk, "canRunChildTask": true, "models": [{"id": m}]},
                {"providerInstanceId": "inst-b", "driverKind": dk, "canRunChildTask": true, "models": [{"id": m}]}
            ]
        }))
        .unwrap(),
    );

    let key_a = format!("gate:{dk}:{m}:inst-a");
    let key_b = format!("gate:{dk}:{m}:inst-b");
    let set_a = run(
        bin(),
        &[
            "implement",
            "--skill-dir",
            skill().s(),
            "cooldown",
            "set",
            &key_a,
            "usage_limit",
            "--seconds",
            "600",
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(set_a.0, 0, "{}", both(&set_a));
    let reset_a = set_a.1.trim().to_string();

    // Verify 0600 permissions on ledger.
    let ledger = t.path("state/ds-skills/quota-cooldowns.json");
    assert!(ledger.is_file());
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&ledger).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // inst-a is skipped -> inst-b picked.
    let d1 = run(
        bin(),
        &[
            "gate",
            "--skill-dir",
            skill().s(),
            "dispatch-args",
            "--evid",
            evid.s(),
            "--gate",
            "plan",
            "--tier",
            "medium",
            "--key",
            "k1",
            "--caps-file",
            caps_path.s(),
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(d1.0, 0, "{}", both(&d1));
    let j1: Value = serde_json::from_str(d1.1.trim()).unwrap();
    assert_eq!(j1["target"]["providerInstanceId"], "inst-b");

    // Put inst-b in cooldown too -> exit 3 listing reset_at times.
    let set_b = run(
        bin(),
        &[
            "implement",
            "--skill-dir",
            skill().s(),
            "cooldown",
            "set",
            &key_b,
            "usage_limit",
            "--seconds",
            "900",
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(set_b.0, 0, "{}", both(&set_b));
    let reset_b = set_b.1.trim().to_string();

    let d2 = run(
        bin(),
        &[
            "gate",
            "--skill-dir",
            skill().s(),
            "dispatch-args",
            "--evid",
            evid.s(),
            "--gate",
            "plan",
            "--tier",
            "medium",
            "--key",
            "k1",
            "--caps-file",
            caps_path.s(),
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(d2.0, 3, "{}", both(&d2));
    assert!(d2.2.contains(&reset_a), "{}", both(&d2));
    assert!(d2.2.contains(&reset_b), "{}", both(&d2));

    // --ignore-cooldowns bypasses ledger.
    let d3 = run(
        bin(),
        &[
            "gate",
            "--skill-dir",
            skill().s(),
            "dispatch-args",
            "--evid",
            evid.s(),
            "--gate",
            "plan",
            "--tier",
            "medium",
            "--key",
            "k1",
            "--caps-file",
            caps_path.s(),
            "--ignore-cooldowns",
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(d3.0, 0, "{}", both(&d3));

    // DS_SKILLS_IGNORE_COOLDOWNS=1 bypasses ledger.
    let mut env_ig = t.base_env();
    env_ig.push(("DS_SKILLS_IGNORE_COOLDOWNS".into(), "1".into()));
    let d4 = run(
        bin(),
        &[
            "gate",
            "--skill-dir",
            skill().s(),
            "dispatch-args",
            "--evid",
            evid.s(),
            "--gate",
            "plan",
            "--tier",
            "medium",
            "--key",
            "k1",
            "--caps-file",
            caps_path.s(),
        ],
        &t.p,
        &env_ig,
    );
    assert_eq!(d4.0, 0, "{}", both(&d4));

    // Symlink ledger is refused fail-closed.
    let evil = t.path("evil.json");
    wr(&evil, "{\"schema_version\":1,\"entries\":{}}\n");
    fs::remove_file(&ledger).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&evil, &ledger).unwrap();
    let d5 = run(
        bin(),
        &[
            "implement",
            "--skill-dir",
            skill().s(),
            "cooldown",
            "check",
            &key_a,
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(d5.0, 2, "{}", both(&d5));
}

// ---------------------------------------------------------------------------
// AC3: dsclass surfaces real error events while preserving cost-cap precedence
// ---------------------------------------------------------------------------

#[test]
fn ac3_dsclass_surfaces_error_events_and_preserves_cost_precedence() {
    let t = Temp::new("ac3-dsclass");
    let export = t.path("export.json");
    let events = t.path("events.jsonl");

    // Case 1: session == "-", error event present -> surface provider.auth: invalid key.
    wr(&export, "{}");
    wr(
        &events,
        &format!(
            "{}\n",
            serde_json::to_string(&json!({
                "type": "error",
                "error": {
                    "type": "provider.auth",
                    "message": "invalid\tkey\nfrom upstream"
                }
            }))
            .unwrap()
        ),
    );
    let o1 = run(
        bin(),
        &[
            "implement",
            "--skill-dir",
            skill().s(),
            "dsclass",
            export.s(),
            events.s(),
            "-",
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(o1.0, 0, "{}", both(&o1));
    let cols1: Vec<&str> = o1.1.trim_end_matches('\n').split('\t').collect();
    assert_eq!(cols1.len(), 5, "TSV must stay 5 columns: {:?}", o1.1);
    assert_eq!(cols1[0], "unavailable");
    assert_eq!(cols1[1], "provider.auth: invalid key from upstream");

    // Case 2: cost cap takes precedence over error event.
    wr(
        &events,
        &format!(
            "{}\n{}\n",
            serde_json::to_string(&json!({
                "type": "step_finish",
                "part": {"cost": 0.5}
            }))
            .unwrap(),
            serde_json::to_string(&json!({
                "type": "error",
                "error": {"name": "provider.go-limit", "data": {"message": "limit hit"}}
            }))
            .unwrap()
        ),
    );
    let o2 = run(
        bin(),
        &[
            "implement",
            "--skill-dir",
            skill().s(),
            "dsclass",
            export.s(),
            events.s(),
            "-",
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(o2.0, 0, "{}", both(&o2));
    let cols2: Vec<&str> = o2.1.trim_end_matches('\n').split('\t').collect();
    assert_eq!(cols2[0], "unavailable");
    assert!(cols2[1].starts_with("cost: "), "{}", o2.1);

    // Case 3: overlong message truncated to <= 240 chars.
    let long_msg = "x".repeat(400);
    wr(
        &events,
        &format!(
            "{}\n",
            serde_json::to_string(&json!({
                "type": "error",
                "error": {"type": "provider.go-limit", "message": long_msg}
            }))
            .unwrap()
        ),
    );
    let o3 = run(
        bin(),
        &[
            "implement",
            "--skill-dir",
            skill().s(),
            "dsclass",
            export.s(),
            events.s(),
            "-",
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(o3.0, 0, "{}", both(&o3));
    let cols3: Vec<&str> = o3.1.trim_end_matches('\n').split('\t').collect();
    assert!(cols3[1].starts_with("provider.go-limit: "), "{}", o3.1);
    assert!(
        cols3[1].chars().count() <= 240,
        "len={}",
        cols3[1].chars().count()
    );
}

// ---------------------------------------------------------------------------
// AC4: fail-fast --diff guard in gate.sh and gate-prep
// ---------------------------------------------------------------------------

#[test]
fn ac4_gate_diff_guard_in_git_repo_and_outside_repo_opt_in() {
    let t = Temp::new("ac4-diff");
    let (repo, _origin) = init_repo_with_origin(&t, "repo");
    let evid = t.path("evid");
    fs::create_dir_all(&evid).unwrap();
    let diff = t.path("patch.diff");
    wr(&diff, "diff --git a/x b/x\n+hello\n");
    let caps = t.path("caps.json");
    let (_r, m, _o, dk, _e) = routing_gate("review", "medium");
    wr(
        &caps,
        &serde_json::to_string(&json!({
            "providers": [
                {"providerInstanceId": "neon-a", "driverKind": dk, "canRunChildTask": true, "models": [{"id": m}]}
            ]
        }))
        .unwrap(),
    );

    // gate.sh --preflight --diff inside git repo fails exit 2 with no gates.log row.
    let mut env = t.base_env();
    env.push(("EVID".into(), evid.s().to_string()));
    env.push(("DS_SKILLS_BIN".into(), bin().to_string()));
    let g1 = run(
        "bash",
        &[
            skill().join("scripts/gate.sh").s(),
            "review",
            "medium",
            "--preflight",
            "--diff",
            diff.s(),
        ],
        &repo,
        &env,
    );
    assert_eq!(g1.0, 2, "{}", both(&g1));
    assert!(g1.2.contains("outside-repo"), "{}", both(&g1));
    assert!(!evid.join("gates.log").exists());

    // gate-prep --diff inside git repo also fails exit 2.
    let gp1 = run(
        bin(),
        &[
            "gate-prep",
            "--skill-dir",
            skill().s(),
            "--evid",
            evid.s(),
            "review",
            "medium",
            "--diff",
            diff.s(),
            "--caps-file",
            caps.s(),
        ],
        &repo,
        &env,
    );
    assert_eq!(gp1.0, 2, "{}", both(&gp1));

    // gate-prep --diff --outside-repo succeeds.
    let gp2 = run(
        bin(),
        &[
            "gate-prep",
            "--skill-dir",
            skill().s(),
            "--evid",
            evid.s(),
            "review",
            "medium",
            "--diff",
            diff.s(),
            "--outside-repo",
            "--caps-file",
            caps.s(),
        ],
        &repo,
        &env,
    );
    assert_eq!(gp2.0, 0, "{}", both(&gp2));

    // --outside-repo rejected without --diff and on plan.
    let g_nodiff = run(
        "bash",
        &[
            skill().join("scripts/gate.sh").s(),
            "review",
            "medium",
            "--preflight",
            "--outside-repo",
        ],
        &repo,
        &env,
    );
    assert_eq!(g_nodiff.0, 2, "{}", both(&g_nodiff));

    let g_plan = run(
        "bash",
        &[
            skill().join("scripts/gate.sh").s(),
            "plan",
            "medium",
            "--preflight",
            "--outside-repo",
            "--diff",
            diff.s(),
        ],
        &repo,
        &env,
    );
    assert_eq!(g_plan.0, 2, "{}", both(&g_plan));
}

// ---------------------------------------------------------------------------
// AC5: premerge-and-merge.sh --preflight (read-only, zero gh, release reminder)
// ---------------------------------------------------------------------------

#[test]
fn ac5_premerge_preflight_is_read_only_and_checks_release_trailer() {
    let t = Temp::new("ac5-preflight");
    let (repo, _origin) = init_repo_with_origin(&t, "repo");
    let gh_log = t.path("gh.calls");
    let fake_gh = t.path("bin/gh");
    wr(
        &fake_gh,
        &format!("#!/bin/sh\necho \"$@\" >> '{}'\nexit 99\n", gh_log.s()),
    );
    #[cfg(unix)]
    chmod_exec(&fake_gh);

    git(&repo, &["checkout", "-qb", "feat"]);
    wr(&repo.join("src/app.txt"), "feature\n");
    wr(
        &repo.join("scripts/release/cli.mjs"),
        "throw new Error('must never run')\n",
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "feat"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);

    let evid = t.path("evid");
    seed_passing_evid(
        &repo,
        &evid,
        "medium",
        &head,
        "2026-10-01T10:00:00Z",
        "2026-10-01T10:05:00Z",
        "2026-10-01T10:10:00Z",
    );
    wr(
        &evid.join(format!("tier-recheck-{head}.md")),
        "Tier: medium\n",
    );

    let before_log = fs::read_to_string(evid.join("gates.log")).unwrap();
    let mut env = t.base_env();
    env.push(("EVID".into(), evid.s().to_string()));
    env.push(("DS_SKILLS_BIN".into(), bin().to_string()));
    env.push((
        "PATH".into(),
        format!(
            "{}:{}",
            t.path("bin").s(),
            env::var("PATH").unwrap_or_default()
        ),
    ));

    let pm = skill().join("scripts/premerge-and-merge.sh");
    let o = run(
        "bash",
        &[pm.s(), "--preflight", "--base", "main"],
        &repo,
        &env,
    );
    assert_eq!(o.0, 0, "{}", both(&o));
    assert!(o.1.contains("INFO release-trailer:"), "{}", both(&o));
    assert!(!gh_log.exists(), "preflight must never call gh");
    assert_eq!(
        fs::read_to_string(evid.join("gates.log")).unwrap(),
        before_log
    );

    // Dirty tree fails preflight with exit 1.
    wr(&repo.join("untracked.txt"), "dirty\n");
    let dirty = run("bash", &[pm.s(), "--preflight"], &repo, &env);
    assert_eq!(dirty.0, 1, "{}", both(&dirty));
    assert!(!gh_log.exists(), "preflight must never call gh");

    // Mutually exclusive usage error -> exit 2.
    let bad = run("bash", &[pm.s(), "--preflight", "123"], &repo, &env);
    assert_eq!(bad.0, 2, "{}", both(&bad));
}

// ---------------------------------------------------------------------------
// AC6: restart-resilient implement.sh (impl.pid, duplicate refusal, --detach, --status, --attach)
// ---------------------------------------------------------------------------

#[test]
fn ac6_implement_pidfile_detach_status_attach_and_duplicate_refusal() {
    let t = Temp::new("ac6-detach");
    let (repo, _origin) = init_repo_with_origin(&t, "repo");
    let wt = t.path("wt");
    git(&repo, &["worktree", "add", "-q", "--detach", wt.s()]);

    let evid = t.path("evid");
    fs::create_dir_all(&evid).unwrap();
    let facts = evid.join("facts.md");
    wr(&facts, "facts\n");
    let facts_sha = sha_file(&facts);
    let (pr, pm, _po, pdk, pe) = routing_gate("plan", "medium");
    let plan_name = format!("plan-{facts_sha}.json");
    let plan_doc = json!({
        "structured_output": {
            "gate": "plan",
            "tier": "medium",
            "acceptance_criteria": ["ac"],
            "design": "d",
            "files": ["src/app.txt"],
            "tests": ["t"],
            "risks": [],
            "rollback": "r"
        }
    });
    wr(
        &evid.join(&plan_name),
        &serde_json::to_string(&plan_doc).unwrap(),
    );
    let plan_sha = sha_file(&evid.join(&plan_name));
    let plan_row = json!({
        "ts": epoch_iso(-60),
        "engine": "t3-delegate",
        "provenance_mode": "t3-verified",
        "gate": "plan",
        "tier": "medium",
        "round": 1,
        "key": facts_sha,
        "facts_sha256": facts_sha,
        "route": pr,
        "model": pm,
        "effort": pe,
        "session_id": "plan-s1",
        "parent_thread_id": "parent-1",
        "account": "neon-a",
        "driver_kind": pdk,
        "verdict": "pass",
        "status": "ok",
        "file": plan_name,
        "file_sha256": plan_sha
    });
    wr(
        &evid.join("gates.log"),
        &format!("{}\n", serde_json::to_string(&plan_row).unwrap()),
    );

    // Fake opencode that sleeps briefly in main so --status sees `running`, then succeeds.
    let (_, _, _, _, _, ipin) = routing_impl(0);
    let fake_oc = t.path("bin/opencode");
    wr(
        &fake_oc,
        &format!(
            r#"#!/bin/bash
if [ "$1 $2" = "session export" ]; then
  id=${{!#}}
  pin="{ipin}"
  p=${{pin%%/*}}; r=${{pin#*/}}; m=${{r%%#*}}; v=${{r#*#}}
  printf '{{"info":{{"id":"%s","cost":0,"tokens":{{"input":5,"output":2}}}},"messages":[{{"type":"assistant","model":{{"providerID":"%s","id":"%s","variant":"%s"}},"error":null}}]}}\n' "$id" "$p" "$m" "$v"
  exit 0
fi
agent=""
while [ $# -gt 0 ]; do [ "$1" = --agent ] && agent=$2; shift; done
if [ "$agent" = implementer-probe ]; then
  printf '{{"type":"step_finish","sessionID":"ses_p","part":{{"cost":0}}}}\n'
  exit 0
fi
sleep 1
printf 'changed\n' > src/app.txt
printf '{{"status":"done","tests_run":["t"],"not_checked":[]}}\n' > .impl/result.json
printf '{{"type":"step_finish","sessionID":"ses_m","part":{{"cost":0}}}}\n'
"#
        ),
    );
    #[cfg(unix)]
    chmod_exec(&fake_oc);

    let mut env = t.base_env();
    env.push(("EVID".into(), evid.s().to_string()));
    env.push(("DS_SKILLS_BIN".into(), bin().to_string()));
    env.push((
        "PATH".into(),
        format!(
            "{}:{}",
            t.path("bin").s(),
            env::var("PATH").unwrap_or_default()
        ),
    ));
    let im = skill().join("scripts/implement.sh");

    // Idle status initially.
    let st0 = run("bash", &[im.s(), "--status"], &wt, &env);
    assert_eq!(st0.0, 0, "{}", both(&st0));
    assert!(st0.1.contains("idle"), "{}", both(&st0));

    // Launch detached.
    let det = run(
        "bash",
        &[im.s(), "medium", "--bootstrap", "none", "--detach"],
        &wt,
        &env,
    );
    assert_eq!(det.0, 0, "{}", both(&det));
    assert!(det.1.contains("pid="), "{}", both(&det));
    let pid_file = evid.join("impl.pid");
    assert!(pid_file.is_file(), "impl.pid missing");
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&pid_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // Extract PID and send SIGHUP; detached process must survive.
    let pid: u32 = det
        .1
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("pid="))
        .unwrap()
        .parse()
        .unwrap();
    let st1 = run("bash", &[im.s(), "--status"], &wt, &env);
    assert_eq!(st1.0, 0, "{}", both(&st1));
    assert!(st1.1.contains("running"), "{}", both(&st1));

    // Duplicate run refused with exit 2.
    let dup = run(
        "bash",
        &[im.s(), "medium", "--bootstrap", "none"],
        &wt,
        &env,
    );
    assert_eq!(dup.0, 2, "{}", both(&dup));
    assert!(dup.2.contains("active"), "{}", both(&dup));

    // Send SIGHUP to detached process.
    let _ = Command::new("kill")
        .args(["-HUP", &pid.to_string()])
        .status();

    // --attach waits read-only and replays exit 0.
    let att = run("bash", &[im.s(), "--attach"], &wt, &env);
    assert_eq!(att.0, 0, "{}", both(&att));
    assert!(evid.join("impl-detached.log").is_file());
    assert!(
        !pid_file.exists(),
        "impl.pid should be cleared after clean exit"
    );

    // Verify SIGHUP did not kill it (it completed `done`).
    let log = fs::read_to_string(evid.join("impl.log")).unwrap();
    assert!(log.contains("\"status\": \"done\""), "{log}");
    std::thread::sleep(Duration::from_millis(50));
}

// ---------------------------------------------------------------------------
// AC7: dispatch-args emits outputSchema and fails closed on missing/symlink schema
// ---------------------------------------------------------------------------

#[test]
fn ac7_dispatch_args_emits_output_schema_and_fails_closed() {
    let t = Temp::new("ac7-schema");
    let evid = t.path("evid");
    fs::create_dir_all(&evid).unwrap();
    let caps = t.path("caps.json");
    let (_r, m, _o, dk, _e) = routing_gate("plan", "medium");
    wr(
        &caps,
        &serde_json::to_string(&json!({
            "providers": [
                {"providerInstanceId": "neon-a", "driverKind": dk, "canRunChildTask": true, "models": [{"id": m}]}
            ]
        }))
        .unwrap(),
    );

    let plan_schema: Value =
        serde_json::from_str(&fs::read_to_string(skill().join("plan-schema.json")).unwrap())
            .unwrap();
    let review_schema: Value =
        serde_json::from_str(&fs::read_to_string(skill().join("review-schema.json")).unwrap())
            .unwrap();

    for (gate, tier, want) in [
        ("plan", "medium", &plan_schema),
        ("review", "medium", &review_schema),
        ("security", "high", &review_schema),
        ("epoch", "high", &review_schema),
    ] {
        let o = run(
            bin(),
            &[
                "gate",
                "--skill-dir",
                skill().s(),
                "dispatch-args",
                "--evid",
                evid.s(),
                "--gate",
                gate,
                "--tier",
                tier,
                "--key",
                "k1",
                "--caps-file",
                caps.s(),
            ],
            &t.p,
            &t.base_env(),
        );
        assert_eq!(o.0, 0, "{gate}: {}", both(&o));
        let j: Value = serde_json::from_str(o.1.trim()).unwrap();
        assert_eq!(&j["outputSchema"], want, "{gate}");
    }

    // Missing schema fails closed exit 2.
    let sk_bad = t.path("sk-bad");
    fs::create_dir_all(&sk_bad).unwrap();
    fs::copy(skill().join("routing.json"), sk_bad.join("routing.json")).unwrap();
    let o_miss = run(
        bin(),
        &[
            "gate",
            "--skill-dir",
            sk_bad.s(),
            "dispatch-args",
            "--evid",
            evid.s(),
            "--gate",
            "plan",
            "--tier",
            "medium",
            "--key",
            "k1",
            "--caps-file",
            caps.s(),
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(o_miss.0, 2, "{}", both(&o_miss));

    // Symlink schema fails closed exit 2.
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        skill().join("plan-schema.json"),
        sk_bad.join("plan-schema.json"),
    )
    .unwrap();
    let o_sym = run(
        bin(),
        &[
            "gate",
            "--skill-dir",
            sk_bad.s(),
            "dispatch-args",
            "--evid",
            evid.s(),
            "--gate",
            "plan",
            "--tier",
            "medium",
            "--key",
            "k1",
            "--caps-file",
            caps.s(),
        ],
        &t.p,
        &t.base_env(),
    );
    assert_eq!(o_sym.0, 2, "{}", both(&o_sym));
}

// ---------------------------------------------------------------------------
// AC10: Windows #[cfg(unix)] guards & implement.sh pidfile clear ordering
// ---------------------------------------------------------------------------

#[test]
fn ac10_implement_done_with_gitignored_ds_skills_bin_exits_zero() {
    let t = Temp::new("ac10-pidclear");
    let (repo, _origin) = init_repo_with_origin(&t, "repo");
    wr(&repo.join(".gitignore"), "local-bin/\n");
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-q", "-m", "ignore local-bin"]);
    let wt = t.path("wt");
    git(&repo, &["worktree", "add", "-q", "--detach", wt.s()]);

    let wt_bin_dir = wt.join("local-bin");
    fs::create_dir_all(&wt_bin_dir).unwrap();
    let wt_bin = wt_bin_dir.join("ds-skills");
    fs::copy(bin(), &wt_bin).unwrap();
    #[cfg(unix)]
    chmod_exec(&wt_bin);

    let evid = t.path("evid");
    fs::create_dir_all(&evid).unwrap();
    let facts = evid.join("facts.md");
    wr(&facts, "facts\n");
    let facts_sha = sha_file(&facts);
    let (pr, pm, _po, pdk, pe) = routing_gate("plan", "medium");
    let plan_name = format!("plan-{facts_sha}.json");
    let plan_doc = json!({
        "structured_output": {
            "gate": "plan",
            "tier": "medium",
            "acceptance_criteria": ["ac"],
            "design": "d",
            "files": ["src/app.txt"],
            "tests": ["t"],
            "risks": [],
            "rollback": "r"
        }
    });
    wr(
        &evid.join(&plan_name),
        &serde_json::to_string(&plan_doc).unwrap(),
    );
    let plan_sha = sha_file(&evid.join(&plan_name));
    let plan_row = json!({
        "ts": epoch_iso(-60),
        "engine": "t3-delegate",
        "provenance_mode": "t3-verified",
        "gate": "plan",
        "tier": "medium",
        "round": 1,
        "key": facts_sha,
        "facts_sha256": facts_sha,
        "route": pr,
        "model": pm,
        "effort": pe,
        "session_id": "plan-s1",
        "parent_thread_id": "parent-1",
        "account": "neon-a",
        "driver_kind": pdk,
        "verdict": "pass",
        "status": "ok",
        "file": plan_name,
        "file_sha256": plan_sha
    });
    wr(
        &evid.join("gates.log"),
        &format!("{}\n", serde_json::to_string(&plan_row).unwrap()),
    );

    let (_, _, _, _, _, ipin) = routing_impl(0);
    let fake_oc = t.path("bin/opencode");
    wr(
        &fake_oc,
        &format!(
            r#"#!/bin/bash
if [ "$1 $2" = "session export" ]; then
  id=${{!#}}
  pin="{ipin}"
  p=${{pin%%/*}}; r=${{pin#*/}}; m=${{r%%#*}}; v=${{r#*#}}
  printf '{{"info":{{"id":"%s","cost":0,"tokens":{{"input":5,"output":2}}}},"messages":[{{"type":"assistant","model":{{"providerID":"%s","id":"%s","variant":"%s"}},"error":null}}]}}\n' "$id" "$p" "$m" "$v"
  exit 0
fi
agent=""
while [ $# -gt 0 ]; do [ "$1" = --agent ] && agent=$2; shift; done
if [ "$agent" = implementer-probe ]; then
  printf '{{"type":"step_finish","sessionID":"ses_p","part":{{"cost":0}}}}\n'
  exit 0
fi
printf 'changed\n' > src/app.txt
printf '{{"status":"done","tests_run":["t"],"not_checked":[]}}\n' > .impl/result.json
printf '{{"type":"step_finish","sessionID":"ses_m","part":{{"cost":0}}}}\n'
"#
        ),
    );
    #[cfg(unix)]
    chmod_exec(&fake_oc);

    let mut env = t.base_env();
    env.push(("EVID".into(), evid.s().to_string()));
    env.push(("DS_SKILLS_BIN".into(), wt_bin.s().to_string()));
    env.push((
        "PATH".into(),
        format!(
            "{}:{}",
            t.path("bin").s(),
            env::var("PATH").unwrap_or_default()
        ),
    ));
    let im = skill().join("scripts/implement.sh");
    let out = run(
        "bash",
        &[im.s(), "medium", "--bootstrap", "none"],
        &wt,
        &env,
    );
    assert_eq!(out.0, 0, "expected exit 0, got {}: {}", out.0, both(&out));
    assert!(!wt_bin.exists(), "git clean -ffdXq should remove wt_bin");
    assert!(
        !evid.join("impl.pid").exists(),
        "impl.pid should be cleared before git clean"
    );
}

#[test]
fn ac10_unix_imports_and_calls_are_cfg_unix_guarded() {
    let assert_guarded = |rel: &str, needle: &str| {
        let src = fs::read_to_string(root().join(rel)).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let hits: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter_map(|(i, line)| line.contains(needle).then_some(i))
            .collect();
        assert!(!hits.is_empty(), "{rel}: missing {needle:?}");
        for idx in hits {
            let start = idx.saturating_sub(4);
            let ctx = lines[start..idx].join("\n");
            assert!(
                ctx.contains("#[cfg(unix)]"),
                "{rel}:{}: {needle:?} is not guarded by #[cfg(unix)]:\n{ctx}\n{}",
                idx + 1,
                lines[idx]
            );
        }
    };

    assert_guarded(
        "crates/ds-skills/src/routing.rs",
        "use std::os::unix::fs::OpenOptionsExt;",
    );
    assert_guarded("crates/ds-skills/src/routing.rs", ".mode(0o600)");

    assert_guarded(
        "crates/ds-skills/src/implement.rs",
        "use std::os::unix::process::ExitStatusExt;",
    );
    assert_guarded("crates/ds-skills/src/implement.rs", "status.signal()");
    assert_guarded(
        "crates/ds-skills/src/implement.rs",
        "use std::os::unix::fs::OpenOptionsExt;",
    );
    assert_guarded("crates/ds-skills/src/implement.rs", "opts.mode(bits);");
    let impl_src = fs::read_to_string(root().join("crates/ds-skills/src/implement.rs")).unwrap();
    let aw_pos = impl_src
        .find("fn atomic_write_no_symlink_mode(")
        .expect("atomic_write_no_symlink_mode");
    let aw_end = impl_src[aw_pos..]
        .find("\nfn ")
        .unwrap_or(impl_src.len() - aw_pos);
    let aw_body = &impl_src[aw_pos..aw_pos + aw_end];
    assert!(
        aw_body.contains("let _ = mode;") || aw_body.contains("unused_variables"),
        "atomic_write_no_symlink_mode should keep non-unix builds warning-free"
    );

    assert_guarded(
        "crates/ds-skills/src/cooldown.rs",
        "use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};",
    );
    assert_guarded("crates/ds-skills/src/cooldown.rs", "builder.mode(0o700);");
    assert_guarded(
        "crates/ds-skills/src/cooldown.rs",
        "Permissions::from_mode(0o700)",
    );
    assert_guarded("crates/ds-skills/src/cooldown.rs", "open.mode(0o600);");
    let cd_src = fs::read_to_string(root().join("crates/ds-skills/src/cooldown.rs")).unwrap();
    let sym_pos = cd_src
        .find("fn refuses_symlink_ledger_and_reclaims_stale_pid_lock(")
        .expect("symlink test");
    let sym_body = &cd_src[sym_pos..];
    let guard_pos = sym_body.find("#[cfg(unix)]").expect("cfg(unix) in test");
    let after_guard = &sym_body[guard_pos..];
    let rm_pos = after_guard
        .find("fs::remove_file(&ledger)")
        .expect("remove_file in test");
    let block = &after_guard[..rm_pos + 60];
    assert!(
        block.starts_with("#[cfg(unix)]\n        {")
            && block.contains("std::os::unix::fs::symlink")
            && block.contains("assert!(load_entries(&ledger, now_epoch()).is_err());")
            && block.contains("fs::remove_file(&ledger).unwrap();"),
        "symlink setup, error assertion, and cleanup must all be inside #[cfg(unix)] block:\n{block}"
    );
}
