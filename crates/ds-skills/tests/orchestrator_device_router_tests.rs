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
fn dynamic_scale_up_1_to_4_and_ui_local_split() {
    let dir = temp_dir("scale");
    let metrics = dir.join("metrics.json");

    for active in 0..4 {
        let bulk = run_router(&[
            "select-host",
            "--metrics-file",
            metrics.to_str().unwrap(),
            "--input",
            &json!({
                "task_hints": ["backend API tests migration"],
                "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
                "remote_hosts": [{
                    "id": "remote-win", "os": "win32", "reachable": true,
                    "cpu_pct": 40, "free_ram_gb": 16.5, "disk_free_gb": 42.0,
                    "disk_io_state": "GREEN", "active_writers": active,
                    "seconds_since_last_launch": 30
                }]
            })
            .to_string(),
        ]);
        assert_eq!(bulk["selected_host"], "remote-win");
        assert_eq!(bulk["task_class"], "bulk_backend");
        assert_eq!(bulk["effective_max_writers"], 4);
        assert_eq!(bulk["scale_reason"], "dynamic_pressure_green_scale_up");
        assert_eq!(bulk["action"], "dispatch");
    }

    let at_4 = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "cpu_pct": 45, "free_ram_gb": 14.0, "disk_free_gb": 42.0,
                "disk_io_state": "GREEN", "active_writers": 4,
                "seconds_since_last_launch": 30
            }]
        })
        .to_string(),
    ]);
    assert_eq!(at_4["selected_host"], "local-a");
    assert_eq!(at_4["fallback_used"], true);

    let ui = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_hints": ["playwright visual lighthouse ui"],
            "local_host": { "id": "local-a", "active_writers": 1, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "cpu_pct": 10, "free_ram_gb": 18.0, "disk_free_gb": 45.0,
                "disk_io_state": "GREEN", "active_writers": 0
            }]
        })
        .to_string(),
    ]);
    assert_eq!(ui["selected_host"], "local-a");
    assert_eq!(ui["task_class"], "ui_browser");
    assert_eq!(ui["effective_max_writers"], 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ceiling_backpressure_overflow_and_unknown_telemetry_failsafe() {
    let dir = temp_dir("backpressure");
    let metrics = dir.join("metrics.json");

    let cpu_high = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "cpu_pct": 88, "free_ram_gb": 14.0, "disk_free_gb": 40.0,
                "disk_io_state": "GREEN", "active_writers": 1
            }]
        })
        .to_string(),
    ]);
    assert_eq!(cpu_high["selected_host"], "local-a");
    assert_eq!(cpu_high["fallback_used"], true);
    assert_eq!(cpu_high["skipped"][0]["reason"], "cpu_ceiling_breached");

    let ram_low = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "cpu_pct": 40, "free_ram_gb": 3.5, "disk_free_gb": 40.0,
                "disk_io_state": "GREEN", "active_writers": 1
            }]
        })
        .to_string(),
    ]);
    assert_eq!(ram_low["selected_host"], "local-a");
    assert_eq!(ram_low["skipped"][0]["reason"], "free_ram_floor_breached");

    let unknown_ok_2 = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "disk_free_gb": 35.0, "disk_io_state": "UNKNOWN", "active_writers": 1
            }]
        })
        .to_string(),
    ]);
    assert_eq!(unknown_ok_2["selected_host"], "remote-win");
    assert_eq!(unknown_ok_2["effective_max_writers"], 2);
    assert_eq!(unknown_ok_2["scale_reason"], "unknown_telemetry_failsafe_2");

    let unknown_blocks_3 = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "disk_free_gb": 35.0, "disk_io_state": "UNKNOWN", "active_writers": 2
            }]
        })
        .to_string(),
    ]);
    assert_eq!(unknown_blocks_3["selected_host"], "local-a");
    assert_eq!(unknown_blocks_3["fallback_used"], true);
    assert_eq!(
        unknown_blocks_3["skipped"][0]["reason"],
        "unknown_telemetry_failsafe_2"
    );

    let hysteresis = run_router(&[
        "select-host",
        "--metrics-file",
        metrics.to_str().unwrap(),
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "cpu_pct": 30, "free_ram_gb": 16.0, "disk_free_gb": 40.0,
                "disk_io_state": "GREEN", "active_writers": 2,
                "seconds_since_last_launch": 4
            }]
        })
        .to_string(),
    ]);
    assert_eq!(hysteresis["selected_host"], "local-a");
    assert_eq!(
        hysteresis["skipped"][0]["reason"],
        "admission_hysteresis_hold"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_buffer_pre_prune_hard_floor_and_segmented_metrics() {
    let dir = temp_dir("disk");
    let metrics = dir.join("metrics.json");
    let mpath = metrics.to_str().unwrap();

    let pre_prune = run_router(&[
        "select-host",
        "--metrics-file",
        mpath,
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "cpu_pct": 20, "free_ram_gb": 17.0, "disk_free_gb": 27.5,
                "disk_io_state": "GREEN", "active_writers": 0
            }]
        })
        .to_string(),
    ]);
    assert_eq!(pre_prune["selected_host"], "remote-win");
    assert_eq!(pre_prune["prune_required"], true);
    assert_eq!(pre_prune["action"], "prune_then_dispatch");

    let floor_fallback = run_router(&[
        "select-host",
        "--metrics-file",
        mpath,
        "--input",
        &json!({
            "task_class": "bulk_backend",
            "local_host": { "id": "local-a", "active_writers": 0, "pressure_state": "GREEN" },
            "remote_hosts": [{
                "id": "remote-win", "os": "win32", "reachable": true,
                "cpu_pct": 20, "free_ram_gb": 17.0, "disk_free_gb": 14.9,
                "disk_io_state": "GREEN", "active_writers": 0
            }]
        })
        .to_string(),
    ]);
    assert_eq!(floor_fallback["selected_host"], "local-a");
    assert_eq!(floor_fallback["fallback_used"], true);
    assert_eq!(floor_fallback["skipped"][0]["reason"], "disk_floor_blocked");

    let rec = run_router(&[
        "record-run",
        "--metrics-file",
        mpath,
        "--json",
        &json!({
            "host_id": "remote-win", "os": "win32", "task_class": "bulk_backend",
            "duration_sec": 120, "passed_first_pass": true, "retries": 0,
            "io_failure": false
        })
        .to_string(),
    ]);
    assert_eq!(
        rec["segmented_stats"]["remote-win:bulk_backend"]["count"],
        1
    );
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
fn host_pressure_disk_cpu_ram_and_io_telemetry() {
    let script = skill_root().join("scripts/host-pressure.sh");
    let out = Command::new("bash")
        .arg(&script)
        .args(["--mock-json", r#"{"load_ratio":0.2,"cpu_pct":88,"mem_free_pct":60,"free_ram_gb":3.2,"swap_used_mb":0,"thermal_limit":100,"heavy_procs":0,"ram_gb":32,"disk_free_gb":12.4,"disk_busy_pct":90,"disk_queue_len":6}"#])
        .output()
        .expect("run host-pressure.sh");
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(v["state"], "RED");
    assert_eq!(v["cpu_pct"], 88);
    assert_eq!(v["free_ram_gb"], 3.2);
    assert_eq!(v["disk_io_state"], "RED");
    assert_eq!(v["disk_prune_required"], true);
    assert_eq!(v["disk_floor_blocked"], true);
}
