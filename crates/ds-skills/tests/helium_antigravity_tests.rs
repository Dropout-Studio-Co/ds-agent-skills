#![cfg(unix)]
//! End-to-end tests for the 3rd-tier `helium_antigravity` implementer fallback:
//! - `implement.sh` emits `FALLBACK_DELEGATE` when both `opencode` routes are unavailable
//! - `implement.sh --record-child` enforces exhaustion-only ordering, multi-account
//!   Antigravity provenance (any live `providerInstanceId`), `executedModel` suffix,
//!   `usage_limit` cross-account rotation + exhaustion, and `implement.sh --check` /
//!   `premerge-and-merge.sh` acceptance.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ds-skills"))
}

fn skill_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("skills/ds-dev-protocol")
}

fn tmpdir(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ds-helium-ag-{tag}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::canonicalize(&dir).unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

struct Env {
    root: PathBuf,
    home: PathBuf,
    wt: PathBuf,
    evid: PathBuf,
    acp: PathBuf,
    plan_sha: String,
    base_sha: String,
}

impl Env {
    fn new(tag: &str) -> Self {
        let root = tmpdir(tag);
        let home = root.join("home");
        let repo = root.join("repo");
        let wt = root.join("wt");
        let evid = home.join(".local/state/dev-evidence/task");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&evid).unwrap();

        git(&root, &["init", "-q", "-b", "main", repo.to_str().unwrap()]);
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/app.txt"), "v1\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@e",
                "commit",
                "-qm",
                "base",
            ],
        );
        git(
            &repo,
            &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
        );
        let base_sha = git(&wt, &["rev-parse", "HEAD"]);

        let plan_json = serde_json::json!({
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
        let plan_path = evid.join("plan-p1.json");
        let plan_bytes = serde_json::to_vec(&plan_json).unwrap();
        fs::write(&plan_path, &plan_bytes).unwrap();
        let plan_sha = ds_skills::task_protocol::sha256_hex(&plan_bytes);
        let gate_row = serde_json::json!({
            "ts": "2026-12-30T00:00:00Z",
            "gate": "plan",
            "status": "ok",
            "tier": "medium",
            "route": "neon",
            "model": "gemini-4-neon",
            "effort": "medium",
            "driver_kind": "antigravity",
            "provenance_mode": "t3-verified",
            "engine": "t3-delegate",
            "file": "plan-p1.json",
            "file_sha256": plan_sha,
            "key": plan_sha,
            "session_id": "plan-child-1",
            "parent_thread_id": "parent-1",
            "account": "ag-acct-1",
            "provider": "google-antigravity"
        });
        fs::write(evid.join("gates.log"), format!("{gate_row}\n")).unwrap();

        let acp = root.join("fake-acp.sh");
        write_exec(
            &acp,
            r#"#!/usr/bin/env bash
set -euo pipefail
a=("$@")
[ "${a[0]:-}" = "acp-mcp-call" ] && a=("${a[@]:1}")
tool="${a[0]:-}"
req="${a[1]:-}"
case "$tool" in
  orchestrator_capabilities)
    printf '{"structuredContent":{"providers":['
    printf '{"providerInstanceId":"ag-acct-1","driverKind":"antigravity","canRunChildTask":true,"models":[{"id":"gemini-4-neon"},{"id":"gemini-helium"}]},'
    printf '{"providerInstanceId":"ag-acct-2","driverKind":"antigravity","canRunChildTask":true,"models":[{"id":"gemini-helium"}]},'
    printf '{"providerInstanceId":"ag-custom-99","driverKind":"antigravity","canRunChildTask":true,"models":[{"id":"gemini-helium"}]}'
    printf ']}}\n'
    ;;
  t3_thread_configure)
    printf '{"structuredContent":{"modelSelection":{"instanceId":"%s","model":"%s","options":[{"id":"%s","value":"%s"}]}}}\n' \
      "${FAKE_INST:-ag-acct-1}" "${FAKE_MODEL:-gemini-helium}" "${FAKE_OPT:-thought_level}" "${FAKE_EFF:-high}"
    ;;
  t3_thread_read)
    if [ "${FAKE_USAGE_LIMIT:-0}" = "1" ]; then
      printf '{"structuredContent":{"thread":{"threadId":"%s","status":"failed","latestRunId":"r1","parentThreadId":"%s","providerInstanceId":"%s","model":"%s","errorCode":429,"errorMessage":"usage_limit exceeded"},"recentRuns":[{"runId":"r1","status":"failed","providerInstanceId":"%s","model":"%s","executedModel":"%s"}]}}\n' \
        "${FAKE_THREAD:-c1}" "${FAKE_PARENT:-parent-1}" "${FAKE_INST:-ag-acct-1}" "${FAKE_MODEL:-gemini-helium}" \
        "${FAKE_INST:-ag-acct-1}" "${FAKE_MODEL:-gemini-helium}" "${FAKE_EXEC:-gemini-helium-high}"
    else
      printf '{"structuredContent":{"thread":{"threadId":"%s","status":"completed","latestRunId":"r1","parentThreadId":"%s","providerInstanceId":"%s","model":"%s","usage":{"inputTokens":120,"outputTokens":45,"costUsd":0}},"recentRuns":[{"runId":"r1","status":"completed","providerInstanceId":"%s","model":"%s","executedModel":"%s","options":{"%s":"%s"}}]}}\n' \
        "${FAKE_THREAD:-c1}" "${FAKE_PARENT:-parent-1}" "${FAKE_INST:-ag-acct-1}" "${FAKE_MODEL:-gemini-helium}" \
        "${FAKE_INST:-ag-acct-1}" "${FAKE_MODEL:-gemini-helium}" "${FAKE_EXEC:-gemini-helium-high}" "${FAKE_OPT:-thought_level}" "${FAKE_EFF:-high}"
    fi
    ;;
  *)
    printf '{"structuredContent":{}}\n'
    ;;
esac
"#,
        );

        Self {
            root,
            home,
            wt,
            evid,
            acp,
            plan_sha,
            base_sha,
        }
    }

    fn run_impl(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new("bash");
        cmd.arg(skill_dir().join("scripts/implement.sh"))
            .args(args)
            .current_dir(&self.wt)
            .env("HOME", &self.home)
            .env("EVID", &self.evid)
            .env("DS_SKILLS_BIN", bin())
            .env("T3_ACP_MCP_NODE", &self.acp)
            .env("T3_ACP_MCP_ENTRYPOINT", "");
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }

    fn write_child_changes(&self) {
        fs::write(self.wt.join("src/app.txt"), "v2-from-helium-ag\n").unwrap();
        fs::create_dir_all(self.wt.join(".impl")).unwrap();
        fs::write(
            self.wt.join(".impl/result.json"),
            r#"{"status":"done","tests_run":["cargo test"],"not_checked":[]}"#,
        )
        .unwrap();
    }

    fn log_both_opencode_unavailable(&self) {
        let start = serde_json::json!({
            "ts": "2026-12-30T00:01:00Z", "step": "main", "round": 1,
            "plan_sha256": self.plan_sha, "tier": "medium", "route": "",
            "status": "start"
        });
        let u1 = serde_json::json!({
            "ts": "2026-12-30T00:01:01Z", "step": "main", "round": 1,
            "plan_sha256": self.plan_sha, "tier": "medium", "route": "deepseek",
            "model": "opencode-go/deepseek-v4.1-flash", "effort": "high",
            "status": "unavailable", "reason": "provider.go-limit", "cost_usd": 0
        });
        let u2 = serde_json::json!({
            "ts": "2026-12-30T00:01:02Z", "step": "main", "round": 1,
            "plan_sha256": self.plan_sha, "tier": "medium", "route": "helium_opencode",
            "model": "google-ai-plan/gemini-helium", "effort": "high",
            "status": "unavailable", "reason": "provider.go-limit", "cost_usd": 0
        });
        fs::write(self.evid.join("impl.log"), format!("{start}\n{u1}\n{u2}\n")).unwrap();
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn implement_sh_emits_fallback_delegate_when_opencode_routes_unavailable() {
    let env = Env::new("handoff");
    let fake_bin = env.root.join("fake-bin");
    fs::create_dir_all(&fake_bin).unwrap();
    write_exec(
        &fake_bin.join("opencode"),
        "#!/usr/bin/env bash\necho '{\"type\":\"error\",\"error\":{\"type\":\"provider.go-limit\",\"message\":\"quota exhausted\"}}'\nexit 1\n",
    );
    write_exec(
        &fake_bin.join("timeout"),
        "#!/bin/sh\nwhile [ $# -gt 0 ]; do case \"$1\" in -k|--kill-after) shift 2 ;; -*) shift ;; *) shift; break ;; esac; done\nexec \"$@\"\n",
    );
    let path_env = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH")
            .unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into())
    );
    let out = env.run_impl(&["medium", "--bootstrap", "none"], &[("PATH", &path_env)]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("FALLBACK_DELEGATE route=helium_antigravity driver_kind=antigravity model=gemini-helium option_key=thought_level effort=high"),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("implement.sh --record-child medium"));
    // Both opencode routes logged unavailable, worktree stays clean
    let log = fs::read_to_string(env.evid.join("impl.log")).unwrap();
    assert!(log.contains("\"route\": \"deepseek\""));
    assert!(log.contains("\"route\": \"helium_opencode\""));
    assert!(git(&env.wt, &["status", "--porcelain"]).is_empty());
}

#[test]
fn record_child_enforces_exhaustion_only_and_rejects_wrong_model_effort_or_executed_model() {
    let env = Env::new("rejections");
    env.write_child_changes();

    // 1) Exhaustion-only: no earlier unavailable rows -> exit 2
    let out = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-early",
            "--parent-thread",
            "parent-1",
        ],
        &[("FAKE_THREAD", "c-early")],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("exhaustion-only"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Log both earlier opencode routes unavailable
    env.log_both_opencode_unavailable();

    // 2) Wrong model -> exit 2
    let out = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-bad-model",
            "--parent-thread",
            "parent-1",
        ],
        &[
            ("FAKE_THREAD", "c-bad-model"),
            ("FAKE_MODEL", "gemini-4-neon"),
            ("FAKE_EXEC", "gemini-4-neon-high"),
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("child model is"));

    // 3) Wrong effort (medium instead of high) -> exit 2
    let out = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-bad-eff",
            "--parent-thread",
            "parent-1",
        ],
        &[
            ("FAKE_THREAD", "c-bad-eff"),
            ("FAKE_EFF", "medium"),
            ("FAKE_EXEC", "gemini-helium-medium"),
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("expected high"));

    // 4) Wrong executedModel suffix (downgraded to medium) -> exit 2
    let out = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-bad-exec",
            "--parent-thread",
            "parent-1",
        ],
        &[
            ("FAKE_THREAD", "c-bad-exec"),
            ("FAKE_EFF", "high"),
            ("FAKE_EXEC", "gemini-helium-medium"),
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("observed executed model"));

    // 5) Non-live account -> exit 2
    let out = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-bad-acct",
            "--parent-thread",
            "parent-1",
        ],
        &[
            ("FAKE_THREAD", "c-bad-acct"),
            ("FAKE_INST", "unknown-acct-404"),
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a live antigravity instance"));
}

#[test]
fn record_child_supports_multi_account_rotation_and_accepts_any_live_antigravity_account() {
    let env = Env::new("multi-acct");
    env.log_both_opencode_unavailable();

    // Account 1 hits usage_limit -> exit 2, advises retry on ag-acct-2
    let out1 = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-ul-1",
            "--parent-thread",
            "parent-1",
        ],
        &[
            ("FAKE_THREAD", "c-ul-1"),
            ("FAKE_INST", "ag-acct-1"),
            ("FAKE_USAGE_LIMIT", "1"),
        ],
    );
    assert_eq!(out1.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out1.stderr).contains("retry helium_antigravity on ag-acct-2"),
        "{}",
        String::from_utf8_lossy(&out1.stderr)
    );

    // Account 2 also hits usage_limit -> exit 2, advises retry on ag-custom-99
    let out2 = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-ul-2",
            "--parent-thread",
            "parent-1",
        ],
        &[
            ("FAKE_THREAD", "c-ul-2"),
            ("FAKE_INST", "ag-acct-2"),
            ("FAKE_USAGE_LIMIT", "1"),
        ],
    );
    assert_eq!(out2.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out2.stderr).contains("retry helium_antigravity on ag-custom-99"),
        "{}",
        String::from_utf8_lossy(&out2.stderr)
    );

    // Account 3 (`ag-custom-99`, arbitrary live Antigravity account) succeeds!
    env.write_child_changes();
    let out3 = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-ok-3",
            "--parent-thread",
            "parent-1",
            "--base",
            &env.base_sha,
        ],
        &[
            ("FAKE_THREAD", "c-ok-3"),
            ("FAKE_INST", "ag-custom-99"),
            ("FAKE_EXEC", "gemini-helium-high"),
        ],
    );
    assert_eq!(
        out3.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out3.stdout),
        String::from_utf8_lossy(&out3.stderr)
    );
    assert!(!env.wt.join(".impl").exists());
    assert_eq!(
        fs::read_to_string(env.wt.join("src/app.txt")).unwrap(),
        "v2-from-helium-ag\n"
    );
    let log = fs::read_to_string(env.evid.join("impl.log")).unwrap();
    assert!(log.contains("\"route\": \"helium_antigravity\""));
    assert!(log.contains("\"account\": \"ag-custom-99\""));
    assert!(log.contains("\"provenance_mode\": \"t3-verified\""));
    assert!(log.contains("\"status\": \"done\""));

    // `implement.sh --check` accepts the verified 3rd-tier log!
    let chk = env.run_impl(&["--check"], &[]);
    assert_eq!(
        chk.status.code(),
        Some(0),
        "check failed: {}",
        String::from_utf8_lossy(&chk.stdout)
    );
}

#[test]
fn record_child_exits_3_when_all_live_antigravity_accounts_exhausted() {
    let env = Env::new("exhausted");
    env.log_both_opencode_unavailable();

    for (tid, acct, want_rc) in [
        ("c-e1", "ag-acct-1", 2),
        ("c-e2", "ag-acct-2", 2),
        ("c-e3", "ag-custom-99", 3),
    ] {
        let out = env.run_impl(
            &[
                "--record-child",
                "medium",
                "--child-thread",
                tid,
                "--parent-thread",
                "parent-1",
            ],
            &[
                ("FAKE_THREAD", tid),
                ("FAKE_INST", acct),
                ("FAKE_USAGE_LIMIT", "1"),
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(want_rc),
            "acct={acct} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn record_child_and_check_accept_primary_antigravity_account_and_reject_non_live() {
    let env = Env::new("primary-acct");
    write_exec(
        &env.acp,
        r#"#!/usr/bin/env bash
set -euo pipefail
a=("$@")
[ "${a[0]:-}" = "acp-mcp-call" ] && a=("${a[@]:1}")
tool="${a[0]:-}"
case "$tool" in
  orchestrator_capabilities)
    printf '{"structuredContent":{"providers":['
    printf '{"providerInstanceId":"antigravity","driverKind":"antigravity","canRunChildTask":true,"models":[{"id":"gemini-helium"}]}'
    printf ']}}\n'
    ;;
  t3_thread_configure)
    printf '{"structuredContent":{"modelSelection":{"instanceId":"%s","model":"%s","options":[{"id":"%s","value":"%s"}]}}}\n' \
      "${FAKE_INST:-antigravity}" "${FAKE_MODEL:-gemini-helium}" "${FAKE_OPT:-thought_level}" "${FAKE_EFF:-high}"
    ;;
  t3_thread_read)
    printf '{"structuredContent":{"thread":{"threadId":"%s","status":"completed","latestRunId":"r1","parentThreadId":"%s","providerInstanceId":"%s","model":"%s","usage":{"inputTokens":120,"outputTokens":45,"costUsd":0}},"recentRuns":[{"runId":"r1","status":"completed","providerInstanceId":"%s","model":"%s","executedModel":"%s","options":{"%s":"%s"}}]}}\n' \
      "${FAKE_THREAD:-c-primary-1}" "${FAKE_PARENT:-parent-1}" "${FAKE_INST:-antigravity}" "${FAKE_MODEL:-gemini-helium}" \
      "${FAKE_INST:-antigravity}" "${FAKE_MODEL:-gemini-helium}" "${FAKE_EXEC:-gemini-helium-high}" "${FAKE_OPT:-thought_level}" "${FAKE_EFF:-high}"
    ;;
  *)
    printf '{"structuredContent":{}}\n'
    ;;
esac
"#,
    );
    env.log_both_opencode_unavailable();
    env.write_child_changes();

    // Non-live account is still rejected with exit 2.
    let bad = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-bad-live",
            "--parent-thread",
            "parent-1",
            "--base",
            &env.base_sha,
        ],
        &[
            ("FAKE_THREAD", "c-bad-live"),
            ("FAKE_INST", "unknown-acct-404"),
        ],
    );
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("not a live antigravity instance"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );

    // Primary account matching driver_kind ("antigravity") succeeds and passes --check.
    let ok = env.run_impl(
        &[
            "--record-child",
            "medium",
            "--child-thread",
            "c-primary-1",
            "--parent-thread",
            "parent-1",
            "--base",
            &env.base_sha,
        ],
        &[
            ("FAKE_THREAD", "c-primary-1"),
            ("FAKE_INST", "antigravity"),
            ("FAKE_EXEC", "gemini-helium-high"),
        ],
    );
    assert_eq!(
        ok.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    let log = fs::read_to_string(env.evid.join("impl.log")).unwrap();
    assert!(log.contains("\"route\": \"helium_antigravity\""));
    assert!(log.contains("\"account\": \"antigravity\""));
    assert!(log.contains("\"provenance_mode\": \"t3-verified\""));
    assert!(log.contains("\"status\": \"done\""));

    let chk = env.run_impl(&["--check"], &[]);
    assert_eq!(
        chk.status.code(),
        Some(0),
        "check failed: {}\n{}",
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr)
    );
}
