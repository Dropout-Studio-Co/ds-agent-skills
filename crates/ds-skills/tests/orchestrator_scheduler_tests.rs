//! Integration tests for `skills/ds-orchestrator/scripts/priority-queue.mjs`
//! and `skills/ds-orchestrator/scripts/conflict-guard.mjs`.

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

fn script_path(name: &str) -> PathBuf {
    repo_root()
        .join("skills")
        .join("ds-orchestrator")
        .join("scripts")
        .join(name)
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

fn run_node(script: &str, args: &[&str]) -> Output {
    Command::new("node")
        .arg(script_path(script))
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run node {script}: {e}"))
}

fn parse_stdout_json(out: &Output, ctx: &str) -> Value {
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
    assert!(
        out.status.success(),
        "git {:?} failed in {}:\nstdout: {}\nstderr: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn priority_queue_validate_ranking_and_dynamic_signals() {
    let tmp = TempDir::new("ds-pq-rank");
    let state_file = tmp.path().join("state.json");
    let state = json!({
        "schema_version": 1,
        "config": {
            "max_slots": 2,
            "min_run_sec": 180,
            "grace_progress_pct": 90,
            "cooldown_sec": 300,
            "age_boost_sec": 3600
        },
        "tasks": [
            {
                "id": "t-polish",
                "project_id": "proj-a",
                "context_signals": { "polish_only": true },
                "status": "queued",
                "enqueued_at": "2026-01-01T00:00:00Z",
                "progress_pct": 0,
                "depends_on": [],
                "holds_locks": [],
                "needs_locks": [],
                "preempt_count": 0,
                "checkpoint": null
            },
            {
                "id": "t-std",
                "project_id": "proj-a",
                "priority": "P2",
                "status": "queued",
                "enqueued_at": "2026-01-01T00:01:00Z",
                "progress_pct": 0,
                "depends_on": [],
                "holds_locks": [],
                "needs_locks": [],
                "preempt_count": 0,
                "checkpoint": null
            },
            {
                "id": "t-feat",
                "project_id": "proj-a",
                "context_signals": { "feature_value": "high" },
                "status": "queued",
                "enqueued_at": "2026-01-01T00:02:00Z",
                "progress_pct": 0,
                "depends_on": [],
                "holds_locks": [],
                "needs_locks": [],
                "preempt_count": 0,
                "checkpoint": null
            },
            {
                "id": "t-incident",
                "project_id": "proj-a",
                "context_signals": { "production_incident": true },
                "status": "queued",
                "enqueued_at": "2026-01-01T00:03:00Z",
                "progress_pct": 0,
                "depends_on": [],
                "holds_locks": [],
                "needs_locks": [],
                "preempt_count": 0,
                "checkpoint": null
            }
        ],
        "history": []
    });
    write_json(&state_file, &state);

    let val_out = run_node(
        "priority-queue.mjs",
        &["validate", "--state", state_file.to_str().unwrap()],
    );
    assert_eq!(val_out.status.code(), Some(0));

    let plan_out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T00:05:00Z",
        ],
    );
    assert_eq!(plan_out.status.code(), Some(0));
    let plan = parse_stdout_json(&plan_out, "plan ranking");
    let dispatch: Vec<&str> = plan["dispatch"]
        .as_array()
        .expect("dispatch array")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(dispatch, vec!["t-incident", "t-feat"]);
    assert_eq!(plan["effective_priorities"]["t-incident"], "P0");
    assert_eq!(plan["effective_priorities"]["t-feat"], "P1");
    assert_eq!(plan["effective_priorities"]["t-std"], "P2");
    assert_eq!(plan["effective_priorities"]["t-polish"], "P3");

    // Cycle in depends_on must fail closed with exit 2.
    let cycle_file = tmp.path().join("cycle.json");
    write_json(
        &cycle_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 2 },
            "tasks": [
                { "id": "a", "project_id": "p", "priority": "P1", "status": "queued", "enqueued_at": "2026-01-01T00:00:00Z", "depends_on": ["b"] },
                { "id": "b", "project_id": "p", "priority": "P1", "status": "queued", "enqueued_at": "2026-01-01T00:00:00Z", "depends_on": ["a"] }
            ],
            "history": []
        }),
    );
    let cyc_out = run_node(
        "priority-queue.mjs",
        &["validate", "--state", cycle_file.to_str().unwrap()],
    );
    assert_eq!(cyc_out.status.code(), Some(2));
}

#[test]
fn priority_queue_preemption_and_hysteresis_guards() {
    let tmp = TempDir::new("ds-pq-preempt");
    let state_file = tmp.path().join("state.json");

    // Case 1: Active preemption picks worst eligible victim (P3 over P2).
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 2, "min_run_sec": 180, "grace_progress_pct": 90, "cooldown_sec": 300 },
            "tasks": [
                { "id": "r-p2", "project_id": "p", "priority": "P2", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:00:00Z", "progress_pct": 40, "preempt_count": 0 },
                { "id": "r-p3", "project_id": "p", "priority": "P3", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:00:00Z", "progress_pct": 25, "preempt_count": 0 },
                { "id": "q-p0", "project_id": "p", "priority": "P0", "status": "queued", "enqueued_at": "2026-01-01T00:05:00Z", "progress_pct": 0, "preempt_count": 0 }
            ],
            "history": []
        }),
    );
    let out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T00:10:00Z",
        ],
    );
    assert_eq!(out.status.code(), Some(0));
    let plan = parse_stdout_json(&out, "active preemption");
    let preemptions = plan["preemptions"].as_array().expect("preemptions");
    assert_eq!(preemptions.len(), 1);
    assert_eq!(preemptions[0]["victim_id"], "r-p3");
    assert_eq!(preemptions[0]["challenger_id"], "q-p0");
    assert_eq!(plan["dispatch_after_preempt"], json!(["q-p0"]));

    // Case 2: Hysteresis blocks preemption for near-completion (>=90%), min_run_sec, and post-resume cooldown.
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 3, "min_run_sec": 180, "grace_progress_pct": 90, "cooldown_sec": 300 },
            "tasks": [
                { "id": "near-done", "project_id": "p", "priority": "P3", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:00:00Z", "progress_pct": 92, "preempt_count": 0 },
                { "id": "too-fresh", "project_id": "p", "priority": "P3", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:09:00Z", "progress_pct": 10, "preempt_count": 0 },
                { "id": "in-cooldown", "project_id": "p", "priority": "P3", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:06:00Z", "progress_pct": 30, "preempt_count": 1, "last_preempted_at": "2026-01-01T00:05:00Z" },
                { "id": "q-p0", "project_id": "p", "priority": "P0", "status": "queued", "enqueued_at": "2026-01-01T00:09:30Z", "progress_pct": 0, "preempt_count": 0 }
            ],
            "history": []
        }),
    );
    let out2 = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T00:10:00Z",
        ],
    );
    assert_eq!(out2.status.code(), Some(0));
    let plan2 = parse_stdout_json(&out2, "hysteresis holds");
    assert_eq!(plan2["preemptions"].as_array().unwrap().len(), 0);
    let held = plan2["held_by_hysteresis"]
        .as_array()
        .expect("held_by_hysteresis");
    assert_eq!(held.len(), 3);
    let reasons: Vec<&str> = held.iter().map(|h| h["reason"].as_str().unwrap()).collect();
    assert!(reasons.contains(&"near_completion_grace"));
    assert!(reasons.contains(&"min_run_window"));
    assert!(reasons.contains(&"post_resume_cooldown"));
}

#[test]
fn priority_queue_priority_inheritance_prevents_inversion() {
    let tmp = TempDir::new("ds-pq-inherit");
    let state_file = tmp.path().join("state.json");
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 1, "min_run_sec": 60, "grace_progress_pct": 90, "cooldown_sec": 300 },
            "tasks": [
                {
                    "id": "low-holder",
                    "project_id": "p",
                    "priority": "P3",
                    "status": "running",
                    "enqueued_at": "2026-01-01T00:00:00Z",
                    "started_at": "2026-01-01T00:00:00Z",
                    "progress_pct": 20,
                    "holds_locks": ["lock:migrations"],
                    "needs_locks": [],
                    "depends_on": []
                },
                {
                    "id": "mid-waiter",
                    "project_id": "p",
                    "priority": "P2",
                    "status": "queued",
                    "enqueued_at": "2026-01-01T00:01:00Z",
                    "depends_on": ["low-holder"],
                    "holds_locks": [],
                    "needs_locks": ["lock:migrations"]
                },
                {
                    "id": "crit-p0",
                    "project_id": "p",
                    "priority": "P0",
                    "status": "queued",
                    "enqueued_at": "2026-01-01T00:02:00Z",
                    "depends_on": ["mid-waiter"],
                    "holds_locks": [],
                    "needs_locks": []
                },
                {
                    "id": "other-p1",
                    "project_id": "p",
                    "priority": "P1",
                    "status": "queued",
                    "enqueued_at": "2026-01-01T00:02:30Z",
                    "depends_on": [],
                    "holds_locks": [],
                    "needs_locks": []
                }
            ],
            "history": []
        }),
    );

    let out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T00:10:00Z",
        ],
    );
    assert_eq!(out.status.code(), Some(0));
    let plan = parse_stdout_json(&out, "priority inheritance");
    // Transitive inheritance: low-holder & mid-waiter inherit P0 from crit-p0.
    assert_eq!(plan["effective_priorities"]["low-holder"], "P0");
    assert_eq!(plan["effective_priorities"]["mid-waiter"], "P0");
    // Because low-holder is effectively P0, other-p1 must NOT preempt it.
    assert_eq!(plan["preemptions"].as_array().unwrap().len(), 0);
    let boosts = plan["inheritance_boosts"].as_array().expect("boosts");
    assert!(
        boosts
            .iter()
            .any(|b| b["task_id"] == "low-holder" && b["to"] == "P0")
    );
}

#[test]
fn priority_queue_checkpoint_and_resume_preserves_state() {
    let tmp = TempDir::new("ds-pq-ckpt");
    let state_file = tmp.path().join("state.json");
    let sha = "a".repeat(40);
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 1, "min_run_sec": 60, "grace_progress_pct": 90, "cooldown_sec": 300 },
            "tasks": [
                {
                    "id": "task-low",
                    "project_id": "p",
                    "priority": "P2",
                    "status": "running",
                    "enqueued_at": "2026-01-01T00:00:00Z",
                    "started_at": "2026-01-01T00:00:00Z",
                    "progress_pct": 45,
                    "preempt_count": 0,
                    "checkpoint": null
                },
                {
                    "id": "task-peer",
                    "project_id": "p",
                    "priority": "P2",
                    "status": "queued",
                    "enqueued_at": "2026-01-01T00:00:30Z",
                    "progress_pct": 0,
                    "preempt_count": 0,
                    "checkpoint": null
                }
            ],
            "history": []
        }),
    );

    let ckpt_out = run_node(
        "priority-queue.mjs",
        &[
            "checkpoint",
            "--state",
            state_file.to_str().unwrap(),
            "--id",
            "task-low",
            "--branch",
            "feat/low",
            "--worktree",
            "wt-low",
            "--sha",
            &sha,
            "--next-step",
            "finish unit tests",
            "--preempted-by",
            "task-p0",
            "--now",
            "2026-01-01T00:05:00Z",
        ],
    );
    assert_eq!(ckpt_out.status.code(), Some(0));

    // Plan must prefer paused_by_preemption over newly queued peer of same priority.
    let plan_out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T00:06:00Z",
        ],
    );
    assert_eq!(plan_out.status.code(), Some(0));
    let plan = parse_stdout_json(&plan_out, "resume preference");
    assert_eq!(plan["dispatch"], json!(["task-low"]));

    let res_out = run_node(
        "priority-queue.mjs",
        &[
            "resume",
            "--state",
            state_file.to_str().unwrap(),
            "--id",
            "task-low",
            "--now",
            "2026-01-01T00:07:00Z",
        ],
    );
    assert_eq!(res_out.status.code(), Some(0));
    let res = parse_stdout_json(&res_out, "resume payload");
    assert_eq!(res["status"], "running");
    assert_eq!(res["checkpoint"]["branch"], "feat/low");
    assert_eq!(res["checkpoint"]["head_sha"], sha);
    assert_eq!(res["checkpoint"]["next_step"], "finish unit tests");
    assert_eq!(res["checkpoint"]["preempted_by"], "task-p0");
}

#[test]
fn conflict_guard_check_dispatch_overlaps_hotspots_env_and_sync() {
    let tmp = TempDir::new("ds-cg-dispatch");
    let manifest_file = tmp.path().join("manifest.json");
    let base_sha = "1".repeat(40);
    let other_sha = "2".repeat(40);

    // Hazard manifest: directory prefix overlap, shared hotspot, duplicate port, unpushed remote.
    write_json(
        &manifest_file,
        &json!({
            "workstreams": [
                {
                    "id": "ws-a",
                    "project_id": "proj-1",
                    "device_id": "local",
                    "base_sha": base_sha,
                    "pushed_to_origin": true,
                    "write_paths": ["src/auth/", "pnpm-lock.yaml"],
                    "port": 3000,
                    "db": "app_dev",
                    "scratch_dir": "scratch/a"
                },
                {
                    "id": "ws-b",
                    "project_id": "proj-1",
                    "device_id": "local",
                    "base_sha": base_sha,
                    "pushed_to_origin": true,
                    "write_paths": ["src/auth/login.ts", "pnpm-lock.yaml"],
                    "port": 3000,
                    "db": "app_dev",
                    "scratch_dir": "scratch/a/sub"
                },
                {
                    "id": "ws-remote",
                    "project_id": "proj-1",
                    "device_id": "remote-1",
                    "base_sha": other_sha,
                    "pushed_to_origin": false,
                    "write_paths": ["src/docs/readme.md"],
                    "port": 3000,
                    "db": "app_dev",
                    "scratch_dir": "scratch/a"
                }
            ]
        }),
    );

    let out = run_node(
        "conflict-guard.mjs",
        &[
            "check-dispatch",
            "--manifest",
            manifest_file.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let res = parse_stdout_json(&out, "dispatch hazards");
    assert_eq!(res["ok"], false);
    assert!(!res["write_overlaps"].as_array().unwrap().is_empty());
    assert!(!res["hotspot_conflicts"].as_array().unwrap().is_empty());
    assert!(!res["serialize_recommended"].as_array().unwrap().is_empty());
    assert!(res["env_collisions"].as_array().unwrap().len() >= 3);
    assert!(!res["sync_hazards"].as_array().unwrap().is_empty());

    // Clean disjoint manifest with same port on different devices -> exit 0.
    write_json(
        &manifest_file,
        &json!({
            "workstreams": [
                {
                    "id": "ws-1",
                    "project_id": "proj-1",
                    "device_id": "local",
                    "base_sha": base_sha,
                    "pushed_to_origin": true,
                    "write_paths": ["src/alpha.ts"],
                    "port": 3001,
                    "db": "db_1",
                    "scratch_dir": "scratch/1"
                },
                {
                    "id": "ws-2",
                    "project_id": "proj-1",
                    "device_id": "remote-1",
                    "base_sha": base_sha,
                    "pushed_to_origin": true,
                    "write_paths": ["src/beta.ts"],
                    "port": 3001,
                    "db": "db_1",
                    "scratch_dir": "scratch/1"
                }
            ]
        }),
    );
    let clean = run_node(
        "conflict-guard.mjs",
        &[
            "check-dispatch",
            "--manifest",
            manifest_file.to_str().unwrap(),
        ],
    );
    assert_eq!(clean.status.code(), Some(0));

    // Path traversal must fail closed with exit 2.
    write_json(
        &manifest_file,
        &json!({
            "workstreams": [
                { "id": "ws-bad", "project_id": "proj-1", "write_paths": ["../escape.txt"] }
            ]
        }),
    );
    let bad = run_node(
        "conflict-guard.mjs",
        &[
            "check-dispatch",
            "--manifest",
            manifest_file.to_str().unwrap(),
        ],
    );
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn conflict_guard_check_resume_and_scan_markers_in_git_repo() {
    let tmp = TempDir::new("ds-cg-git");
    let bare = tmp.path().join("origin.git");
    let wt = tmp.path().join("wt");
    let other = tmp.path().join("other");

    fs::create_dir_all(&bare).unwrap();
    run_git(&bare, &["init", "--bare"]);
    run_git(
        tmp.path(),
        &["clone", bare.to_str().unwrap(), wt.to_str().unwrap()],
    );
    run_git(&wt, &["checkout", "-b", "main"]);
    fs::write(wt.join("app.txt"), "line1\n").unwrap();
    run_git(&wt, &["add", "app.txt"]);
    run_git(&wt, &["commit", "-m", "init"]);
    run_git(&wt, &["push", "-u", "origin", "main"]);
    let base_sha = run_git(&wt, &["rev-parse", "HEAD"]);

    // Feature branch clean -> check-resume exit 0.
    run_git(&wt, &["checkout", "-b", "feat/x"]);
    let clean_out = run_node(
        "conflict-guard.mjs",
        &[
            "check-resume",
            "--worktree",
            wt.to_str().unwrap(),
            "--base",
            "origin/main",
            "--expected-sha",
            &base_sha,
        ],
    );
    assert_eq!(clean_out.status.code(), Some(0));
    let clean_res = parse_stdout_json(&clean_out, "clean resume");
    assert_eq!(clean_res["cleanup_safe"], true);

    // Advance origin/main from another clone to induce base drift.
    run_git(
        tmp.path(),
        &["clone", bare.to_str().unwrap(), other.to_str().unwrap()],
    );
    run_git(&other, &["checkout", "main"]);
    fs::write(other.join("upstream.txt"), "new\n").unwrap();
    run_git(&other, &["add", "upstream.txt"]);
    run_git(&other, &["commit", "-m", "upstream"]);
    run_git(&other, &["push", "origin", "main"]);
    run_git(&wt, &["fetch", "origin"]);

    // Add dirty file, orphaned lockfile, and active sibling PID (current process PID).
    fs::write(wt.join("dirty.txt"), "uncommitted\n").unwrap();
    let orphan_lock = tmp.path().join("orphan.lock");
    fs::write(&orphan_lock, "99999999\n").unwrap();
    let my_pid = std::process::id().to_string();

    let hazard_out = run_node(
        "conflict-guard.mjs",
        &[
            "check-resume",
            "--worktree",
            wt.to_str().unwrap(),
            "--base",
            "origin/main",
            "--expected-sha",
            &base_sha,
            "--lock-file",
            orphan_lock.to_str().unwrap(),
            "--sibling-pids",
            &my_pid,
        ],
    );
    assert_eq!(hazard_out.status.code(), Some(1));
    let haz = parse_stdout_json(&hazard_out, "resume hazards");
    assert_eq!(haz["behind"], 1);
    assert_eq!(haz["cleanup_safe"], false);
    let issues: Vec<&str> = haz["hazards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["kind"].as_str().unwrap())
        .collect();
    assert!(issues.contains(&"stale_base_drift"));
    assert!(issues.contains(&"dirty_worktree"));
    assert!(issues.contains(&"orphaned_lock"));
    assert!(issues.contains(&"active_sibling_pids"));

    // scan-markers detects conflict markers and verified_sha mismatch.
    fs::remove_file(wt.join("dirty.txt")).unwrap();
    fs::write(
        wt.join("app.txt"),
        "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> main\n",
    )
    .unwrap();
    run_git(&wt, &["add", "app.txt"]);
    run_git(&wt, &["commit", "-m", "conflict markers"]);
    let head_sha = run_git(&wt, &["rev-parse", "HEAD"]);

    let marker_out = run_node(
        "conflict-guard.mjs",
        &[
            "scan-markers",
            "--worktree",
            wt.to_str().unwrap(),
            "--base",
            &base_sha,
            "--verified-sha",
            &head_sha,
        ],
    );
    assert_eq!(marker_out.status.code(), Some(1));
    let mres = parse_stdout_json(&marker_out, "conflict markers");
    assert!(!mres["conflict_markers"].as_array().unwrap().is_empty());
}

#[test]
fn conflict_guard_merge_order_topological_and_blast_radius() {
    let tmp = TempDir::new("ds-cg-merge");
    let manifest_file = tmp.path().join("merge.json");
    let sha1 = "a".repeat(40);
    let sha2 = "b".repeat(40);
    let sha3 = "c".repeat(40);

    write_json(
        &manifest_file,
        &json!({
            "workstreams": [
                {
                    "id": "ws-large-p1",
                    "priority": "P1",
                    "depends_on": [],
                    "write_paths": ["src/a.ts", "src/b.ts", "package.json"],
                    "head_sha": sha1,
                    "verified_sha": sha1
                },
                {
                    "id": "ws-small-p1",
                    "priority": "P1",
                    "depends_on": [],
                    "write_paths": ["src/c.ts"],
                    "head_sha": sha2,
                    "verified_sha": sha2
                },
                {
                    "id": "ws-dep-p0",
                    "priority": "P0",
                    "depends_on": ["ws-large-p1"],
                    "write_paths": ["src/d.ts"],
                    "head_sha": sha3,
                    "verified_sha": sha3
                }
            ]
        }),
    );

    let out = run_node(
        "conflict-guard.mjs",
        &["merge-order", "--manifest", manifest_file.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(0));
    let res = parse_stdout_json(&out, "merge order");
    // ws-small-p1 has fewer hotspots & files than ws-large-p1; ws-dep-p0 runs immediately after its dependency ws-large-p1.
    assert_eq!(
        res["order"],
        json!(["ws-small-p1", "ws-large-p1", "ws-dep-p0"])
    );

    // Unverified SHA blocks merge with exit 1.
    write_json(
        &manifest_file,
        &json!({
            "workstreams": [
                {
                    "id": "ws-unverified",
                    "priority": "P0",
                    "depends_on": [],
                    "write_paths": ["src/x.ts"],
                    "head_sha": sha1,
                    "verified_sha": sha2
                }
            ]
        }),
    );
    let block = run_node(
        "conflict-guard.mjs",
        &["merge-order", "--manifest", manifest_file.to_str().unwrap()],
    );
    assert_eq!(block.status.code(), Some(1));
    let bres = parse_stdout_json(&block, "unverified block");
    assert!(!bres["preflight_blocks"].as_array().unwrap().is_empty());

    // Cycle in depends_on exits 2.
    write_json(
        &manifest_file,
        &json!({
            "workstreams": [
                { "id": "x", "priority": "P1", "depends_on": ["y"], "write_paths": [], "head_sha": sha1, "verified_sha": sha1 },
                { "id": "y", "priority": "P1", "depends_on": ["x"], "write_paths": [], "head_sha": sha2, "verified_sha": sha2 }
            ]
        }),
    );
    let cyc = run_node(
        "conflict-guard.mjs",
        &["merge-order", "--manifest", manifest_file.to_str().unwrap()],
    );
    assert_eq!(cyc.status.code(), Some(2));
}

#[test]
fn priority_queue_security_validation_age_boost_and_lock_exclusivity() {
    let tmp = TempDir::new("ds-pq-sec");
    let state_file = tmp.path().join("state.json");

    // Prototype key priority ("toString") must fail closed with exit 2.
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 2 },
            "tasks": [
                { "id": "bad-prio", "project_id": "p", "priority": "toString", "status": "queued", "enqueued_at": "2026-01-01T00:00:00Z" }
            ],
            "history": []
        }),
    );
    assert_eq!(
        run_node(
            "priority-queue.mjs",
            &["validate", "--state", state_file.to_str().unwrap()]
        )
        .status
        .code(),
        Some(2)
    );

    // Oversized state (>512 KiB) must fail closed with exit 2.
    let big_file = tmp.path().join("big.json");
    fs::write(&big_file, " ".repeat(520 * 1024)).unwrap();
    assert_eq!(
        run_node(
            "priority-queue.mjs",
            &["validate", "--state", big_file.to_str().unwrap()]
        )
        .status
        .code(),
        Some(2)
    );

    // Exclusive lock held by paused_by_preemption blocks waiter; two challengers cannot share a lock;
    // invalid --min-run / --grace-pct fail closed with exit 2; age_boost_sec promotes aged P3 over fresh P3.
    let sha = "d".repeat(40);
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 2, "min_run_sec": 60, "grace_progress_pct": 90, "cooldown_sec": 300, "age_boost_sec": 3600 },
            "tasks": [
                {
                    "id": "paused-holder",
                    "project_id": "p",
                    "priority": "P2",
                    "status": "paused_by_preemption",
                    "enqueued_at": "2026-01-01T02:00:00Z",
                    "holds_locks": ["lock:db"],
                    "checkpoint": { "branch": "b", "worktree": "w", "head_sha": sha, "next_step": "n", "saved_at": "2026-01-01T02:00:00Z", "preempted_by": "p0" }
                },
                {
                    "id": "waiter-db",
                    "project_id": "p",
                    "priority": "P0",
                    "status": "queued",
                    "enqueued_at": "2026-01-01T02:01:00Z",
                    "needs_locks": ["lock:db"]
                },
                {
                    "id": "aged-p3",
                    "project_id": "p",
                    "priority": "P3",
                    "status": "queued",
                    "enqueued_at": "2026-01-01T00:00:00Z"
                }
            ],
            "history": []
        }),
    );
    assert_eq!(
        run_node(
            "priority-queue.mjs",
            &[
                "plan",
                "--state",
                state_file.to_str().unwrap(),
                "--grace-pct",
                "bad"
            ]
        )
        .status
        .code(),
        Some(2)
    );
    let plan_out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T02:05:00Z",
        ],
    );
    assert_eq!(plan_out.status.code(), Some(0));
    let plan = parse_stdout_json(&plan_out, "paused lock exclusivity");
    let dispatch: Vec<&str> = plan["dispatch"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    // waiter-db must NOT dispatch while paused-holder still owns lock:db; paused-holder & aged-p3 dispatch.
    assert!(dispatch.contains(&"paused-holder"));
    assert!(dispatch.contains(&"aged-p3"));
    assert!(!dispatch.contains(&"waiter-db"));
    // Empty CLI numeric/timestamp options must fail closed with exit 2.
    assert_eq!(
        run_node(
            "priority-queue.mjs",
            &[
                "plan",
                "--state",
                state_file.to_str().unwrap(),
                "--min-run",
                ""
            ]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_node(
            "priority-queue.mjs",
            &[
                "plan",
                "--state",
                state_file.to_str().unwrap(),
                "--grace-pct",
                ""
            ]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_node(
            "priority-queue.mjs",
            &["plan", "--state", state_file.to_str().unwrap(), "--now", ""]
        )
        .status
        .code(),
        Some(2)
    );

    // Excess-slot preemption: max_slots=1 with 2 eligible P3 runners and queued P0+P1 -> P0 wins, never P1.
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 1, "min_run_sec": 60, "grace_progress_pct": 90, "cooldown_sec": 300 },
            "tasks": [
                { "id": "r1", "project_id": "p", "priority": "P3", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:00:00Z", "progress_pct": 10 },
                { "id": "r2", "project_id": "p", "priority": "P3", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:00:00Z", "progress_pct": 10 },
                { "id": "c-p0", "project_id": "p", "priority": "P0", "status": "queued", "enqueued_at": "2026-01-01T00:05:00Z" },
                { "id": "c-p1", "project_id": "p", "priority": "P1", "status": "queued", "enqueued_at": "2026-01-01T00:05:01Z" }
            ],
            "history": []
        }),
    );
    let ex_out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T00:10:00Z",
        ],
    );
    assert_eq!(ex_out.status.code(), Some(0));
    let ex = parse_stdout_json(&ex_out, "excess slot preemption");
    assert_eq!(ex["dispatch_after_preempt"], json!(["c-p0"]));

    // age_boost_sec promotes aged P3 (rank 3 -> 2) ahead of later-enqueued fresh P2 when max_slots=1.
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 1, "age_boost_sec": 3600 },
            "tasks": [
                { "id": "fresh-p2", "project_id": "p", "priority": "P2", "status": "queued", "enqueued_at": "2026-01-01T02:00:00Z" },
                { "id": "aged-p3", "project_id": "p", "priority": "P3", "status": "queued", "enqueued_at": "2026-01-01T00:00:00Z" }
            ],
            "history": []
        }),
    );
    let age_out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T02:05:00Z",
        ],
    );
    assert_eq!(age_out.status.code(), Some(0));
    assert_eq!(
        parse_stdout_json(&age_out, "age boost")["dispatch"],
        json!(["aged-p3"])
    );

    // Lock-blocked challenger with free_slots > 0 must not emit false held_by_hysteresis.
    write_json(
        &state_file,
        &json!({
            "schema_version": 1,
            "config": { "max_slots": 3, "min_run_sec": 180 },
            "tasks": [
                { "id": "r1", "project_id": "p", "priority": "P3", "status": "running", "enqueued_at": "2026-01-01T00:00:00Z", "started_at": "2026-01-01T00:09:00Z" },
                { "id": "q1", "project_id": "p", "priority": "P0", "status": "queued", "enqueued_at": "2026-01-01T00:09:10Z", "needs_locks": ["lock:a"] },
                { "id": "q2", "project_id": "p", "priority": "P1", "status": "queued", "enqueued_at": "2026-01-01T00:09:20Z", "needs_locks": ["lock:a"] }
            ],
            "history": []
        }),
    );
    let lb_out = run_node(
        "priority-queue.mjs",
        &[
            "plan",
            "--state",
            state_file.to_str().unwrap(),
            "--now",
            "2026-01-01T00:10:00Z",
        ],
    );
    assert_eq!(lb_out.status.code(), Some(0));
    let lb = parse_stdout_json(&lb_out, "lock-blocked no false hysteresis");
    assert_eq!(lb["dispatch"], json!(["q1"]));
    assert!(lb["held_by_hysteresis"].as_array().unwrap().is_empty());
}

#[test]
fn conflict_guard_security_and_sibling_hotspot_guards() {
    let tmp = TempDir::new("ds-cg-sec");
    let manifest_file = tmp.path().join("manifest.json");
    let sha1 = "e".repeat(40);
    let sha2 = "f".repeat(40);

    // Sibling migration files & dot-segment overlap must be caught (exit 1); port:null must not collide.
    write_json(
        &manifest_file,
        &json!({
            "workstreams": [
                { "id": "m1", "project_id": "p", "write_paths": ["migrations/001.sql", "src/./a.ts"], "port": null },
                { "id": "m2", "project_id": "p", "write_paths": ["migrations/002.sql", "src/a.ts"], "port": null }
            ]
        }),
    );
    let out = run_node(
        "conflict-guard.mjs",
        &[
            "check-dispatch",
            "--manifest",
            manifest_file.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let res = parse_stdout_json(&out, "sibling hotspot & dot-segment");
    assert!(!res["hotspot_conflicts"].as_array().unwrap().is_empty());
    assert!(!res["write_overlaps"].as_array().unwrap().is_empty());
    assert!(res["env_collisions"].as_array().unwrap().is_empty());

    // Leading-space absolute path must fail closed with exit 2.
    write_json(
        &manifest_file,
        &json!({ "workstreams": [{ "id": "a", "project_id": "p", "write_paths": [" /etc/passwd"] }] }),
    );
    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &[
                "check-dispatch",
                "--manifest",
                manifest_file.to_str().unwrap()
            ]
        )
        .status
        .code(),
        Some(2)
    );

    // Prototype priority in merge-order must fail closed with exit 2.
    write_json(
        &manifest_file,
        &json!({ "workstreams": [{ "id": "a", "priority": "toString", "head_sha": sha1, "verified_sha": sha1 }] }),
    );
    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &["merge-order", "--manifest", manifest_file.to_str().unwrap()]
        )
        .status
        .code(),
        Some(2)
    );

    // Git repo tests: --base option injection (exit 2), dirty/interrupted cleanup_safe=false, scan-markers sha_mismatch.
    let wt = tmp.path().join("repo");
    fs::create_dir_all(&wt).unwrap();
    run_git(&wt, &["init"]);
    fs::write(wt.join("f.txt"), "ok\n").unwrap();
    run_git(&wt, &["add", "f.txt"]);
    run_git(&wt, &["commit", "-m", "init"]);
    let head = run_git(&wt, &["rev-parse", "HEAD"]);

    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &[
                "scan-markers",
                "--worktree",
                wt.to_str().unwrap(),
                "--base",
                "--output=NUL"
            ]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &[
                "check-resume",
                "--worktree",
                wt.to_str().unwrap(),
                "--base",
                "--max-count=0"
            ]
        )
        .status
        .code(),
        Some(2)
    );

    // scan-markers --verified-sha mismatch must return exit 1 with sha_mismatch.
    let mm = run_node(
        "conflict-guard.mjs",
        &[
            "scan-markers",
            "--worktree",
            wt.to_str().unwrap(),
            "--base",
            &head,
            "--verified-sha",
            &sha2,
        ],
    );
    assert_eq!(mm.status.code(), Some(1));
    let mres = parse_stdout_json(&mm, "scan-markers sha_mismatch");
    assert!(
        mres["hazards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "sha_mismatch")
    );

    // Non-string device_id must fail closed with exit 2.
    write_json(
        &manifest_file,
        &json!({ "workstreams": [{ "id": "a", "project_id": "p", "device_id": {}, "write_paths": ["src/a.ts"] }] }),
    );
    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &[
                "check-dispatch",
                "--manifest",
                manifest_file.to_str().unwrap()
            ]
        )
        .status
        .code(),
        Some(2)
    );

    // Dirty worktree alone must set cleanup_safe = false.
    fs::write(wt.join("dirty.txt"), "wip\n").unwrap();
    let dr = run_node(
        "conflict-guard.mjs",
        &[
            "check-resume",
            "--worktree",
            wt.to_str().unwrap(),
            "--base",
            &head,
        ],
    );
    assert_eq!(dr.status.code(), Some(1));
    let dres = parse_stdout_json(&dr, "dirty cleanup_safe");
    assert_eq!(dres["cleanup_safe"], false);

    // Interrupted git op (MERGE_HEAD) on a clean tree must set cleanup_safe = false.
    fs::remove_file(wt.join("dirty.txt")).unwrap();
    fs::write(wt.join(".git").join("MERGE_HEAD"), format!("{head}\n")).unwrap();
    let mh = run_node(
        "conflict-guard.mjs",
        &[
            "check-resume",
            "--worktree",
            wt.to_str().unwrap(),
            "--base",
            &head,
        ],
    );
    assert_eq!(mh.status.code(), Some(1));
    let mhres = parse_stdout_json(&mh, "interrupted MERGE_HEAD");
    assert_eq!(mhres["cleanup_safe"], false);
    assert!(
        mhres["hazards"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "interrupted_git_op")
    );

    // Empty --verified-sha / --expected-sha / --lock-file and untrimmed device_id/db fail closed (exit 2).
    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &[
                "scan-markers",
                "--worktree",
                wt.to_str().unwrap(),
                "--base",
                &head,
                "--verified-sha",
                ""
            ]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &[
                "check-resume",
                "--worktree",
                wt.to_str().unwrap(),
                "--base",
                &head,
                "--expected-sha",
                ""
            ]
        )
        .status
        .code(),
        Some(2)
    );
    write_json(
        &manifest_file,
        &json!({ "workstreams": [{ "id": "a", "project_id": "p", "device_id": " local ", "write_paths": ["src/a.ts"] }] }),
    );
    assert_eq!(
        run_node(
            "conflict-guard.mjs",
            &[
                "check-dispatch",
                "--manifest",
                manifest_file.to_str().unwrap()
            ]
        )
        .status
        .code(),
        Some(2)
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_state = tmp.path().join("sym-state.json");
        let sym_manifest = tmp.path().join("sym-manifest.json");
        let sym_lock = tmp.path().join("sym.lock");
        symlink(&manifest_file, &sym_state).unwrap();
        symlink(&manifest_file, &sym_manifest).unwrap();
        symlink(tmp.path().join("missing-target"), &sym_lock).unwrap();
        assert_eq!(
            run_node(
                "priority-queue.mjs",
                &["validate", "--state", sym_state.to_str().unwrap()]
            )
            .status
            .code(),
            Some(2)
        );
        assert_eq!(
            run_node(
                "conflict-guard.mjs",
                &[
                    "check-dispatch",
                    "--manifest",
                    sym_manifest.to_str().unwrap()
                ]
            )
            .status
            .code(),
            Some(2)
        );
        assert_eq!(
            run_node(
                "conflict-guard.mjs",
                &[
                    "check-resume",
                    "--worktree",
                    wt.to_str().unwrap(),
                    "--base",
                    &head,
                    "--lock-file",
                    sym_lock.to_str().unwrap()
                ]
            )
            .status
            .code(),
            Some(2)
        );
    }
}
