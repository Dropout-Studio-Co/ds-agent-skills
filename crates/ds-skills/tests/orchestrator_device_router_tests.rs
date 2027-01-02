use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

fn skill_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("skills/ds-orchestrator")
}

fn run_router(args: &[&str]) -> Value {
    let script = skill_root().join("scripts/device-router.mjs");
    let out = Command::new("node")
        .arg(&script)
        .args(args)
        .output()
        .expect("run device-router.mjs");
    assert!(
        out.status.success(),
        "device-router.mjs failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON from device-router.mjs")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ds-device-router-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn remote_bulk_first_and_ui_local_split() {
    let dir = temp_dir("split");
    let metrics = dir.join("metrics.json");

    let bulk = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_hints": ["backend API tests migration"],
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{ "id": "remote-win", "os": "win32", "reachable": true, "disk_free_gb": 45, "disk_io_state": "GREEN", "active_writers": 0 }]
        })
        .to_string(),
    ]);
    assert_eq!(bulk["selected_host"], "remote-win");
    assert_eq!(bulk["task_class"], "bulk_backend");
    assert_eq!(bulk["effective_max_writers"], 2);
    assert_eq!(bulk["prune_required"], false);
    assert_eq!(bulk["action"], "dispatch");

    let ui = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_hints": ["playwright visual lighthouse ui"],
            "local_host": { "id": "local-a", "active_writers": 1, "pressure_state": "GREEN" },
            "remote_hosts": [{ "id": "remote-win", "os": "win32", "reachable": true, "disk_free_gb": 45, "disk_io_state": "GREEN", "active_writers": 0 }]
        })
        .to_string(),
    ]);
    assert_eq!(ui["selected_host"], "local-a");
    assert_eq!(ui["task_class"], "ui_browser");
    assert_eq!(ui["effective_max_writers"], 2);
    assert_eq!(ui["action"], "dispatch");

    let ui_capped = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "ui_browser",
            "local_host": { "id": "local-a", "active_writers": 2, "pressure_state": "GREEN" },
            "remote_hosts": [{ "id": "remote-win", "os": "win32", "reachable": true, "disk_free_gb": 45, "disk_io_state": "GREEN", "active_writers": 0 }]
        })
        .to_string(),
    ]);
    assert!(ui_capped["selected_host"].is_null());
    assert_eq!(ui_capped["action"], "queue");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_buffer_pre_prune_hard_floor_and_unreachable_fallback() {
    let dir = temp_dir("disk");
    let metrics = dir.join("metrics.json");

    let pre_prune = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{ "id": "remote-win", "os": "win32", "reachable": true, "disk_free_gb": 22.5, "disk_io_state": "GREEN", "active_writers": 0 }]
        })
        .to_string(),
    ]);
    assert_eq!(pre_prune["selected_host"], "remote-win");
    assert_eq!(pre_prune["prune_required"], true);
    assert_eq!(pre_prune["action"], "prune_then_dispatch");

    let floor_fallback = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{ "id": "remote-win", "os": "win32", "reachable": true, "disk_free_gb": 14.9, "disk_io_state": "GREEN", "active_writers": 0 }]
        })
        .to_string(),
    ]);
    assert_eq!(floor_fallback["selected_host"], "local-a");
    assert_eq!(floor_fallback["fallback_used"], true);
    assert_eq!(floor_fallback["prune_required"], true);
    assert_eq!(floor_fallback["skipped"][0]["reason"], "disk_floor_blocked");

    let unreachable = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{ "id": "remote-win", "os": "win32", "reachable": false, "disk_free_gb": 50, "disk_io_state": "GREEN", "active_writers": 0 }]
        })
        .to_string(),
    ]);
    assert_eq!(unreachable["selected_host"], "local-a");
    assert_eq!(unreachable["fallback_used"], true);
    assert_eq!(unreachable["skipped"][0]["reason"], "unreachable");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn writer_cap_promotion_gate_and_regression_demotion() {
    let dir = temp_dir("cap");
    let metrics = dir.join("metrics.json");
    let mpath = metrics.to_str().unwrap();

    run_router(&[
        "record-run",
        "--metrics-file",
        mpath,
        "--json",
        &json!({
            "host_id": "remote-win", "os": "win32", "task_class": "bulk_backend",
            "duration_sec": 120, "passed_first_pass": true, "retries": 0,
            "pre_push_test_sec": 40, "disk_busy_pct": 25, "disk_queue_len": 0,
            "concurrent_writers": 1, "io_failure": false
        })
        .to_string(),
    ]);

    for _ in 0..2 {
        let res = run_router(&[
            "record-run",
            "--metrics-file",
            mpath,
            "--json",
            &json!({
                "host_id": "remote-win", "os": "win32", "task_class": "bulk_backend",
                "duration_sec": 130, "passed_first_pass": true, "retries": 0,
                "pre_push_test_sec": 45, "disk_busy_pct": 42, "disk_queue_len": 1,
                "concurrent_writers": 2, "io_failure": false
            })
            .to_string(),
        ]);
        assert_eq!(res["effective_max_writers"], 2);
    }

    let promoted = run_router(&[
        "record-run",
        "--metrics-file",
        mpath,
        "--json",
        &json!({
            "host_id": "remote-win", "os": "win32", "task_class": "bulk_backend",
            "duration_sec": 125, "passed_first_pass": true, "retries": 0,
            "pre_push_test_sec": 46, "disk_busy_pct": 48, "disk_queue_len": 1,
            "concurrent_writers": 2, "io_failure": false
        })
        .to_string(),
    ]);
    assert_eq!(promoted["effective_max_writers"], 3);
    assert_eq!(promoted["promotion_eligible"], true);
    assert_eq!(
        promoted["segmented_stats"]["remote-win:bulk_backend"]["count"],
        4
    );

    let demoted = run_router(&[
        "record-run",
        "--metrics-file",
        mpath,
        "--json",
        &json!({
            "host_id": "remote-win", "os": "win32", "task_class": "bulk_backend",
            "duration_sec": 260, "passed_first_pass": false, "retries": 1,
            "pre_push_test_sec": 90, "disk_busy_pct": 92, "disk_queue_len": 6,
            "concurrent_writers": 3, "io_failure": true
        })
        .to_string(),
    ]);
    assert_eq!(demoted["effective_max_writers"], 2);
    assert_eq!(demoted["reason"], "io_or_prepush_regression_hold_2");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn atomic_prune_lock_stale_cleanup_and_shell_guard() {
    let dir = temp_dir("lock");
    let lock = dir.join("prune.lock");
    let payload = json!({
        "protected_worktrees": ["/tmp/wt-active"],
        "worktrees": [
            { "path": "/tmp/wt-active", "active": true, "dirty": false, "merged": true },
            { "path": "/tmp/wt-dirty", "active": false, "dirty": true, "merged": true },
            { "path": "/tmp/wt-unmerged", "active": false, "dirty": false, "merged": false },
            { "path": "/tmp/wt-stale", "active": false, "dirty": false, "merged": true }
        ]
    })
    .to_string();

    let first = run_router(&[
        "prune-plan",
        "--lock-file",
        lock.to_str().unwrap(),
        "--input",
        &payload,
    ]);
    assert_eq!(first["lock_acquired"], true);
    assert_eq!(first["pruned_candidates"], json!(["/tmp/wt-stale"]));
    assert_eq!(first["skipped_protected"].as_array().unwrap().len(), 3);

    let busy = run_router(&[
        "prune-plan",
        "--lock-file",
        lock.to_str().unwrap(),
        "--input",
        &payload,
    ]);
    assert_eq!(busy["lock_acquired"], false);
    assert_eq!(busy["reason"], "prune_lock_busy");

    let stale_reclaimed = run_router(&[
        "prune-plan",
        "--lock-file",
        lock.to_str().unwrap(),
        "--stale-lock-sec",
        "0",
        "--input",
        &payload,
    ]);
    assert_eq!(stale_reclaimed["lock_acquired"], true);

    run_router(&["prune-unlock", "--lock-file", lock.to_str().unwrap()]);
    assert!(!lock.exists());

    let bad_ps = run_router(&[
        "check-shell",
        "--os",
        "win32",
        "--cmd",
        "export FOO=1 && rm -rf tmp",
    ]);
    assert_eq!(bad_ps["safe"], false);
    assert!(bad_ps["hazards"].as_array().unwrap().len() >= 3);

    let ok_ps = run_router(&[
        "check-shell",
        "--os",
        "win32",
        "--cmd",
        "git status --short",
    ]);
    assert_eq!(ok_ps["safe"], true);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn host_pressure_disk_floor_and_io_telemetry() {
    let script = skill_root().join("scripts/host-pressure.sh");
    let out = Command::new("bash")
        .arg(&script)
        .args(["--mock-json", r#"{"load_ratio":0.2,"mem_free_pct":60,"swap_used_mb":0,"thermal_limit":100,"heavy_procs":0,"ram_gb":32,"disk_free_gb":12.4,"disk_busy_pct":90,"disk_queue_len":6}"#])
        .output()
        .expect("run host-pressure.sh");
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(v["state"], "RED");
    assert_eq!(v["disk_io_state"], "RED");
    assert_eq!(v["disk_prune_required"], true);
    assert_eq!(v["disk_floor_blocked"], true);
}
