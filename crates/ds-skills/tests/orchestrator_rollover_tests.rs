//! End-to-end integration tests for `skills/ds-orchestrator/scripts/rollover-manager.mjs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

fn script_path() -> PathBuf {
    repo_root()
        .join("skills")
        .join("ds-orchestrator")
        .join("scripts")
        .join("rollover-manager.mjs")
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run_rollover(args: &[&str]) -> Output {
    Command::new("node")
        .arg(script_path())
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run rollover-manager.mjs: {e}"))
}

fn parse_json(out: &Output, ctx: &str) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("{ctx}: invalid JSON stdout ({e})\nstdout: {stdout}\nstderr: {stderr}")
    })
}

fn write_json(path: &Path, val: &Value) {
    fs::write(path, serde_json::to_string_pretty(val).unwrap()).expect("write json");
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap_or_else(|e| panic!("git {args:?}: {e}"));
    assert!(out.status.success(), "git {args:?} failed");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn full_state_fixture(owner: &str, worktree_path: &str, base_sha: &str, head_sha: &str) -> Value {
    json!({
        "owner_thread_id": owner,
        "rollover_status": "active",
        "generation": 0,
        "active_decisions_and_constraints": [
            {
                "id": "D-1",
                "summary": "Keep /ds-orchestrator strictly repo-agnostic",
                "rationale": "Global skill shared across all repos",
                "scope": "global",
                "recorded_at": "2027-01-02T00:00:00Z"
            }
        ],
        "active_child_threads_local_and_multi_device": [
            {
                "thread_id": "child-local-1",
                "title": "Build rollover engine",
                "environment_id": "local",
                "project_id": "proj-1",
                "branch": "feat/rollover",
                "worktree_path": worktree_path,
                "status": "running",
                "priority": "P0",
                "client_request_id": "req-local-1",
                "base_sha": base_sha,
                "head_sha": head_sha
            },
            {
                "thread_id": "child-remote-2",
                "title": "Run multi-device review",
                "environment_id": "env-remote-win",
                "project_id": "proj-1-win",
                "branch": "feat/rollover-review",
                "worktree_path": "C:/worktrees/proj-1-review",
                "status": "running",
                "priority": "P1",
                "client_request_id": "req-remote-2",
                "base_sha": base_sha,
                "head_sha": head_sha
            }
        ],
        "pending_callbacks": [
            {
                "callback_id": "cb-remote-2",
                "source_thread_id": "child-remote-2",
                "environment_id": "env-remote-win",
                "kind": "notify_on_completion",
                "status": "pending",
                "registered_at": "2027-01-02T00:01:00Z",
                "payload_ref": "evidence/cb-remote-2.json"
            }
        ],
        "git_worktrees_and_diffs": [
            {
                "project_id": "proj-1",
                "environment_id": "local",
                "worktree_path": worktree_path,
                "branch": "feat/rollover",
                "base_sha": base_sha,
                "head_sha": head_sha,
                "dirty": true,
                "diff_ref": "evidence/local-dirty.patch",
                "verified_sha": null
            }
        ],
        "active_temp_artifact_leases": [
            {
                "lease_id": "lease-1",
                "owner_thread_id": "child-local-1",
                "environment_id": "local",
                "path": "scratch/child-local-1/evidence.log",
                "purpose": "in-flight verification log",
                "acquired_at": "2027-01-02T00:01:00Z",
                "expires_at": "2027-01-02T02:00:00Z"
            }
        ],
        "queued_prompts_and_priority_order": [
            {
                "prompt_id": "p-existing",
                "priority": "P2",
                "enqueued_at": "2027-01-02T00:02:00Z",
                "summary": "Polish docs after core tests pass",
                "target_project_id": "proj-1",
                "arrived_during_handoff": false,
                "routed_to_thread_id": null
            }
        ],
        "settle_gates": {
            "mode": "audit-and-finish",
            "pending_children": ["child-local-1", "child-remote-2"],
            "deferrals": [],
            "compounding_signals_count": 2,
            "parent_auto_settle": false
        }
    })
}

#[test]
fn rollover_trigger_rules_cache_preservation_and_loop_guard() {
    let tmp = TempDir::new("ds-ro-trigger");
    let state_file = tmp.path().join("state.json");

    // Below thresholds even with huge cumulative tokens and wall-clock time -> preserve warm cache.
    let out = run_rollover(&[
        "check-trigger",
        "--active-tokens",
        "180000",
        "--context-window",
        "1000000",
        "--compactions",
        "1",
        "--cumulative-tokens",
        "5000000",
        "--elapsed-sec",
        "86400",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let res = parse_json(&out, "below threshold");
    assert_eq!(res["should_rollover"], false);
    assert_eq!(res["preserve_warm_cache"], true);
    assert_eq!(res["timing"], "none");
    let ignored = res["ignored_signals"].as_array().unwrap();
    assert!(ignored.contains(&json!("cumulative_tokens")));
    assert!(ignored.contains(&json!("wall_clock_time")));

    // Active context 260K with in-flight children -> wait_wave_boundary.
    let out2 = run_rollover(&[
        "check-trigger",
        "--active-tokens",
        "260000",
        "--context-window",
        "1000000",
        "--compactions",
        "0",
        "--in-flight-children",
        "2",
    ]);
    assert_eq!(out2.status.code(), Some(0));
    let res2 = parse_json(&out2, "260k wave boundary");
    assert_eq!(res2["should_rollover"], true);
    assert_eq!(res2["timing"], "wait_wave_boundary");

    // Compactions >= 2 with in-flight children -> drain_old_thread immediately.
    let out3 = run_rollover(&[
        "check-trigger",
        "--active-tokens",
        "100000",
        "--context-window",
        "1000000",
        "--compactions",
        "2",
        "--in-flight-children",
        "1",
    ]);
    assert_eq!(out3.status.code(), Some(0));
    let res3 = parse_json(&out3, "compactions>=2");
    assert_eq!(res3["should_rollover"], true);
    assert_eq!(res3["timing"], "drain_old_thread");

    // 25% of smaller 200K window (50K active tokens) triggers rollover.
    let out4 = run_rollover(&[
        "check-trigger",
        "--active-tokens",
        "52000",
        "--context-window",
        "200000",
        "--compactions",
        "0",
    ]);
    assert_eq!(out4.status.code(), Some(0));
    assert_eq!(
        parse_json(&out4, "25% ratio")["should_rollover"],
        json!(true)
    );

    // Rollover loop prevention: cooldown blocks immediate re-rollover.
    let sha = "a".repeat(40);
    let mut st = full_state_fixture("orch-2", "wt", &sha, &sha);
    st["last_rollover_at"] = json!("2027-01-02T00:10:00Z");
    st["generation"] = json!(1);
    let inp = tmp.path().join("inp.json");
    write_json(&inp, &st);
    assert_eq!(
        run_rollover(&[
            "checkpoint",
            "--state",
            state_file.to_str().unwrap(),
            "--input",
            inp.to_str().unwrap(),
            "--now",
            "2027-01-02T00:10:00Z",
        ])
        .status
        .code(),
        Some(0)
    );
    let cd_out = run_rollover(&[
        "check-trigger",
        "--active-tokens",
        "300000",
        "--context-window",
        "1000000",
        "--compactions",
        "2",
        "--state",
        state_file.to_str().unwrap(),
        "--now",
        "2027-01-02T00:12:00Z",
    ]);
    let cd = parse_json(&cd_out, "cooldown block");
    assert_eq!(cd["should_rollover"], false);
    assert_eq!(cd["blocked_by"], "rollover_cooldown");
}

#[test]
fn rollover_e2e_parity_dirty_worktree_mid_handoff_prompts_and_leases() {
    let tmp = TempDir::new("ds-ro-e2e");
    let wt = tmp.path().join("repo-wt");
    fs::create_dir_all(&wt).unwrap();
    run_git(&wt, &["init"]);
    fs::write(wt.join("main.txt"), "v1\n").unwrap();
    run_git(&wt, &["add", "main.txt"]);
    run_git(&wt, &["commit", "-m", "init"]);
    let base_sha = run_git(&wt, &["rev-parse", "HEAD"]);
    fs::write(wt.join("dirty.txt"), "in-progress child edit\n").unwrap();

    let state_file = tmp.path().join("rollover-state.json");
    let new_state_file = tmp.path().join("new-state.json");
    let lock_file = tmp.path().join("rollover.lock");
    let inp_file = tmp.path().join("inp.json");

    // 1. Acquire atomic single-writer lock for old owner; second writer blocked.
    let live_pid = std::process::id().to_string();
    let lk1 = run_rollover(&[
        "lock-acquire",
        "--lock",
        lock_file.to_str().unwrap(),
        "--owner",
        "orch-old",
        "--pid",
        &live_pid,
        "--lease-sec",
        "120",
        "--now",
        "2027-01-02T01:00:00Z",
    ]);
    assert_eq!(lk1.status.code(), Some(0));

    let lk_clash = run_rollover(&[
        "lock-acquire",
        "--lock",
        lock_file.to_str().unwrap(),
        "--owner",
        "orch-rogue",
        "--pid",
        &live_pid,
        "--lease-sec",
        "120",
        "--now",
        "2027-01-02T01:00:10Z",
    ]);
    assert_eq!(lk_clash.status.code(), Some(1));
    assert_eq!(
        parse_json(&lk_clash, "lock clash")["reason"],
        json!("lock_held")
    );

    // 2. Continuous checkpoint with local + multi-device children, pending callbacks, dirty worktree, temp leases.
    let mut fixture = full_state_fixture("orch-old", wt.to_str().unwrap(), &base_sha, &base_sha);
    fixture["rollover_status"] = json!("handing_off");
    write_json(&inp_file, &fixture);
    let ck = run_rollover(&[
        "checkpoint",
        "--state",
        state_file.to_str().unwrap(),
        "--input",
        inp_file.to_str().unwrap(),
        "--lock",
        lock_file.to_str().unwrap(),
        "--owner",
        "orch-old",
        "--now",
        "2027-01-02T01:00:20Z",
    ]);
    assert_eq!(ck.status.code(), Some(0));

    // 3. Mid-handoff incoming P0 prompt is queued automatically.
    let qp = run_rollover(&[
        "queue-prompt",
        "--state",
        state_file.to_str().unwrap(),
        "--prompt-id",
        "p-mid-handoff-p0",
        "--priority",
        "P0",
        "--summary",
        "Urgent hotfix arrived mid-rollover",
        "--project",
        "proj-1",
        "--during-handoff",
        "true",
        "--now",
        "2027-01-02T01:00:25Z",
    ]);
    assert_eq!(qp.status.code(), Some(0));
    let qp_res = parse_json(&qp, "queue-prompt");
    assert_eq!(qp_res["queued_count"], json!(2));

    // 4. Build anti-bloat handoff (<= 15K tokens, temp leases preserved, settlement skipped).
    let ho = run_rollover(&[
        "build-handoff",
        "--state",
        state_file.to_str().unwrap(),
        "--cap-tokens",
        "15000",
        "--raw-log-refs",
        "evidence/run-1.log,evidence/local-dirty.patch",
    ]);
    assert_eq!(ho.status.code(), Some(0));
    let ho_res = parse_json(&ho, "build-handoff");
    assert!(ho_res["estimated_tokens"].as_u64().unwrap() <= 15000);
    assert_eq!(
        ho_res["handoff_payload"]["rollover_boundary"]["preserve_temp_artifact_leases"],
        json!(true)
    );
    assert_eq!(
        ho_res["handoff_payload"]["rollover_boundary"]["skip_full_settlement_cleanup"],
        json!(true)
    );
    assert_eq!(
        ho_res["handoff_payload"]["rollover_boundary"]["skip_full_compounding_pass"],
        json!(true)
    );

    // 5. Reconstruct new owner state from handoff and prove 1-to-1 SHA-256 parity.
    let mut new_inp = ho_res["handoff_payload"].clone();
    new_inp["owner_thread_id"] = json!("orch-new");
    new_inp["rollover_status"] = json!("active");
    let new_inp_file = tmp.path().join("new-inp.json");
    write_json(&new_inp_file, &new_inp);
    assert_eq!(
        run_rollover(&[
            "checkpoint",
            "--state",
            new_state_file.to_str().unwrap(),
            "--input",
            new_inp_file.to_str().unwrap(),
            "--now",
            "2027-01-02T01:00:30Z",
        ])
        .status
        .code(),
        Some(0)
    );

    let par = run_rollover(&[
        "verify-parity",
        "--old-state",
        state_file.to_str().unwrap(),
        "--new-state",
        new_state_file.to_str().unwrap(),
    ]);
    assert_eq!(par.status.code(), Some(0));
    let par_res = parse_json(&par, "exact parity");
    assert_eq!(par_res["parity"], json!("exact"));
    assert_eq!(par_res["old_checksum"], par_res["new_checksum"]);

    // Tampering with a single callback or lease must fail parity gate (exit 1).
    let mut bad_inp = new_inp.clone();
    bad_inp["pending_callbacks"] = json!([]);
    let bad_inp_file = tmp.path().join("bad-inp.json");
    let bad_state_file = tmp.path().join("bad-state.json");
    write_json(&bad_inp_file, &bad_inp);
    run_rollover(&[
        "checkpoint",
        "--state",
        bad_state_file.to_str().unwrap(),
        "--input",
        bad_inp_file.to_str().unwrap(),
    ]);
    let bad_par = run_rollover(&[
        "verify-parity",
        "--old-state",
        state_file.to_str().unwrap(),
        "--new-state",
        bad_state_file.to_str().unwrap(),
    ]);
    assert_eq!(bad_par.status.code(), Some(1));
    let bad_par_res = parse_json(&bad_par, "parity mismatch");
    assert_eq!(bad_par_res["parity"], json!("mismatch"));
    assert!(
        bad_par_res["diffs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["domain"] == "pending_callbacks")
    );

    // 6. Commit rollover: old archived/unpinned in silent drain, new pinned as ORCHESTRATOR, mid-handoff prompt routed.
    let com = run_rollover(&[
        "commit",
        "--state",
        state_file.to_str().unwrap(),
        "--lock",
        lock_file.to_str().unwrap(),
        "--old-owner",
        "orch-old",
        "--new-owner",
        "orch-new",
        "--now",
        "2027-01-02T01:00:40Z",
    ]);
    assert_eq!(com.status.code(), Some(0));
    let com_res = parse_json(&com, "commit");
    assert_eq!(com_res["generation"], json!(1));
    assert_eq!(com_res["new_owner"], json!("orch-new"));
    assert_eq!(com_res["lock_released"], json!(true));
    assert_eq!(com_res["routed_prompts"], json!(["p-mid-handoff-p0"]));
    assert_eq!(
        com_res["t3_actions"]["rename_old"]["title"],
        json!("ORCHESTRATOR [ARCHIVED 2027-01-02T01:00:40.000Z]")
    );
    assert_eq!(com_res["t3_actions"]["unpin_old"]["action"], json!("unpin"));
    assert_eq!(
        com_res["t3_actions"]["archive_old"]["action"],
        json!("archive")
    );
    assert_eq!(
        com_res["t3_actions"]["old_mode"],
        json!("silent_read_only_drain")
    );
    assert_eq!(
        com_res["t3_actions"]["rename_new"]["title"],
        json!("ORCHESTRATOR")
    );
    assert_eq!(com_res["t3_actions"]["pin_new"]["action"], json!("pin"));
    assert!(!lock_file.exists());
    // Dirty worktree file untouched across rollover.
    assert!(wt.join("dirty.txt").exists());
}

#[test]
fn rollover_circuit_breaker_rollback_zombie_cleanup_and_token_cap_fail_closed() {
    let tmp = TempDir::new("ds-ro-cb");
    let state_file = tmp.path().join("state.json");
    let lock_file = tmp.path().join("rollover.lock");
    let inp_file = tmp.path().join("inp.json");
    let sha = "b".repeat(40);

    let mut fixture = full_state_fixture("orch-old", "wt-1", &sha, &sha);
    fixture["rollover_status"] = json!("handing_off");
    write_json(&inp_file, &fixture);
    assert_eq!(
        run_rollover(&[
            "checkpoint",
            "--state",
            state_file.to_str().unwrap(),
            "--input",
            inp_file.to_str().unwrap(),
        ])
        .status
        .code(),
        Some(0)
    );
    assert_eq!(
        run_rollover(&[
            "lock-acquire",
            "--lock",
            lock_file.to_str().unwrap(),
            "--owner",
            "orch-old",
            "--lease-sec",
            "120",
        ])
        .status
        .code(),
        Some(0)
    );

    // Attempt 1 failure (API/quota error) -> retry + zombie cleanup; lock stays held.
    let a1 = run_rollover(&[
        "abort",
        "--state",
        state_file.to_str().unwrap(),
        "--lock",
        lock_file.to_str().unwrap(),
        "--old-owner",
        "orch-old",
        "--reason",
        "quota_exhausted",
        "--zombie-thread",
        "zombie-1",
    ]);
    assert_eq!(a1.status.code(), Some(0));
    let r1 = parse_json(&a1, "abort attempt 1");
    assert_eq!(r1["action"], json!("retry"));
    assert_eq!(r1["attempt_count"], json!(1));
    assert_eq!(r1["remaining_retries"], json!(1));
    assert_eq!(r1["cleanup_zombie_thread"], json!("zombie-1"));
    assert!(lock_file.exists());

    // Attempt 2 failure (parity mismatch) -> circuit_breaker_abort, old owner kept active, lock released.
    let a2 = run_rollover(&[
        "abort",
        "--state",
        state_file.to_str().unwrap(),
        "--lock",
        lock_file.to_str().unwrap(),
        "--old-owner",
        "orch-old",
        "--reason",
        "parity_mismatch",
        "--zombie-thread",
        "zombie-2",
    ]);
    assert_eq!(a2.status.code(), Some(0));
    let r2 = parse_json(&a2, "abort attempt 2");
    assert_eq!(r2["action"], json!("circuit_breaker_abort"));
    assert_eq!(r2["attempt_count"], json!(2));
    assert_eq!(r2["old_owner_kept_active"], json!(true));
    assert_eq!(r2["cleanup_zombie_thread"], json!("zombie-2"));
    assert_eq!(r2["lock_released"], json!(true));
    assert!(!lock_file.exists());

    // Handoff cap fail-closed when irreducible payload exceeds tiny cap.
    let over = run_rollover(&[
        "build-handoff",
        "--state",
        state_file.to_str().unwrap(),
        "--cap-tokens",
        "50",
    ]);
    assert_eq!(over.status.code(), Some(1));
    assert_eq!(
        parse_json(&over, "cap exceeded")["reason"],
        json!("handoff_cap_exceeded")
    );

    // Stale-PID lock recovery: dead PID lock is atomically recovered by new owner.
    write_json(
        &lock_file,
        &json!({
            "owner_thread_id": "dead-orch",
            "pid": 99999999,
            "generation": 0,
            "acquired_at": "2027-01-02T00:00:00Z",
            "lease_expires_at": "2027-01-02T05:00:00Z"
        }),
    );
    let rec = run_rollover(&[
        "lock-acquire",
        "--lock",
        lock_file.to_str().unwrap(),
        "--owner",
        "orch-recovered",
        "--lease-sec",
        "120",
    ]);
    assert_eq!(rec.status.code(), Some(0));
    assert_eq!(
        parse_json(&rec, "stale lock recovery")["lock"]["owner_thread_id"],
        json!("orch-recovered")
    );
}

#[test]
fn rollover_security_tamper_corrupt_lock_owner_and_bounds_regressions() {
    let tmp = TempDir::new("ds-ro-sec");
    let state_file = tmp.path().join("state.json");
    let lock_file = tmp.path().join("rollover.lock");
    let inp_file = tmp.path().join("inp.json");
    let sha = "c".repeat(40);
    let live_pid = std::process::id().to_string();

    // 1. Corrupt lock file is recovered without crashing.
    fs::write(&lock_file, "{corrupt-json").unwrap();
    let rec = run_rollover(&[
        "lock-acquire",
        "--lock",
        lock_file.to_str().unwrap(),
        "--owner",
        "orch-1",
        "--pid",
        &live_pid,
        "--lease-sec",
        "120",
        "--now",
        "2027-01-02T02:00:00Z",
    ]);
    assert_eq!(rec.status.code(), Some(0));

    // 2. Invalid --pid, --generation, and --cap-tokens > 15000 fail closed (exit 2).
    assert_eq!(
        run_rollover(&[
            "lock-acquire",
            "--lock",
            lock_file.to_str().unwrap(),
            "--owner",
            "orch-x",
            "--pid",
            "0",
        ])
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_rollover(&[
            "lock-acquire",
            "--lock",
            lock_file.to_str().unwrap(),
            "--owner",
            "orch-x",
            "--generation",
            "-1",
        ])
        .status
        .code(),
        Some(2)
    );

    let fixture = full_state_fixture("orch-1", "wt-1", &sha, &sha);
    write_json(&inp_file, &fixture);
    assert_eq!(
        run_rollover(&[
            "checkpoint",
            "--state",
            state_file.to_str().unwrap(),
            "--input",
            inp_file.to_str().unwrap(),
            "--lock",
            lock_file.to_str().unwrap(),
            "--owner",
            "orch-1",
            "--now",
            "2027-01-02T02:00:05Z",
        ])
        .status
        .code(),
        Some(0)
    );
    assert_eq!(
        run_rollover(&[
            "build-handoff",
            "--state",
            state_file.to_str().unwrap(),
            "--cap-tokens",
            "20000",
        ])
        .status
        .code(),
        Some(2)
    );

    // 3. Self-rollover and wrong old-owner fail closed.
    assert_eq!(
        run_rollover(&[
            "commit",
            "--state",
            state_file.to_str().unwrap(),
            "--lock",
            lock_file.to_str().unwrap(),
            "--old-owner",
            "orch-1",
            "--new-owner",
            "orch-1",
            "--now",
            "2027-01-02T02:00:10Z",
        ])
        .status
        .code(),
        Some(2)
    );
    let wrong_owner = run_rollover(&[
        "commit",
        "--state",
        state_file.to_str().unwrap(),
        "--lock",
        lock_file.to_str().unwrap(),
        "--old-owner",
        "orch-wrong",
        "--new-owner",
        "orch-2",
        "--now",
        "2027-01-02T02:00:10Z",
    ]);
    assert_eq!(wrong_owner.status.code(), Some(1));
    assert_eq!(
        parse_json(&wrong_owner, "wrong owner")["reason"],
        json!("owner_thread_mismatch")
    );

    // 4. Expired lock blocks commit even for matching owner.
    let expired_commit = run_rollover(&[
        "commit",
        "--state",
        state_file.to_str().unwrap(),
        "--lock",
        lock_file.to_str().unwrap(),
        "--old-owner",
        "orch-1",
        "--new-owner",
        "orch-2",
        "--now",
        "2027-01-02T02:10:00Z",
    ]);
    assert_eq!(expired_commit.status.code(), Some(1));
    assert_eq!(
        parse_json(&expired_commit, "expired lock")["reason"],
        json!("lock_owner_or_lease_invalid")
    );

    // 5. Tampered state fails closed in both queue-prompt and abort (never re-signed).
    let mut tampered: Value =
        serde_json::from_str(&fs::read_to_string(&state_file).unwrap()).unwrap();
    tampered["pending_callbacks"] = json!([]);
    write_json(&state_file, &tampered);

    let qp_bad = run_rollover(&[
        "queue-prompt",
        "--state",
        state_file.to_str().unwrap(),
        "--prompt-id",
        "p-x",
        "--priority",
        "P1",
        "--summary",
        "should fail",
    ]);
    assert_eq!(qp_bad.status.code(), Some(1));
    assert_eq!(
        parse_json(&qp_bad, "tampered queue-prompt")["reason"],
        json!("state_checksum_mismatch")
    );

    let ab_bad = run_rollover(&[
        "abort",
        "--state",
        state_file.to_str().unwrap(),
        "--old-owner",
        "orch-1",
        "--reason",
        "api_error",
    ]);
    assert_eq!(ab_bad.status.code(), Some(1));
    assert_eq!(
        parse_json(&ab_bad, "tampered abort")["reason"],
        json!("state_checksum_mismatch")
    );
}
