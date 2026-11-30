//! Rust equivalents for `capabilities` and the batched local-config probe.

mod depup_support;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use depup_support::{TempDir, git_init, ok, write};
use ds_skills::depup::constants::CAPABILITY_TOOLS;
use ds_skills::depup::host::{Host, which};
use ds_skills::depup::preflight::{capabilities, ignored_local_config, preflight};
use ds_skills::task_protocol::{CmdResult, run_cmd};

struct RecordingHost {
    calls: Mutex<Vec<Vec<String>>>,
}

impl Host for RecordingHost {
    fn which(&self, name: &str) -> Option<PathBuf> {
        which(name)
    }

    fn run(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
        env: Option<&[(&str, &str)]>,
        input: Option<&str>,
    ) -> CmdResult {
        self.calls.lock().expect("calls").push(argv.to_vec());
        run_cmd(argv, cwd, timeout, env, input)
    }

    fn network_ok(&self, _host: &str, _port: u16, _timeout: Duration) -> bool {
        false
    }
}

#[test]
fn capabilities_returns_all_tools_in_order() {
    let host = depup_support::FakeHost::new(CAPABILITY_TOOLS, Vec::new(), |argv, _cwd| {
        let name = argv
            .first()
            .and_then(|value| value.rsplit('/').next())
            .unwrap_or("");
        ok(&format!("{name} 1.2.3\n"))
    });
    let caps = capabilities(&host);
    let tools = caps["tools"].as_object().expect("tools");
    let names: Vec<&str> = tools.keys().map(String::as_str).collect();
    assert_eq!(names, CAPABILITY_TOOLS);
    assert_eq!(
        caps["tools"]["go"]["version"],
        serde_json::json!("go 1.2.3")
    );
    assert_eq!(
        caps["platform"],
        serde_json::json!(if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        })
    );
    let calls = host.recorded();
    let go = calls
        .iter()
        .find(|call| call.argv[0].ends_with("/go"))
        .expect("go probe");
    assert_eq!(go.argv.get(1).map(String::as_str), Some("version"));
    let git_call = calls
        .iter()
        .find(|call| call.argv[0].ends_with("/git"))
        .expect("git probe");
    assert_eq!(git_call.argv.get(1).map(String::as_str), Some("--version"));
}

#[test]
fn ignored_local_config_uses_one_batch() {
    let temp = TempDir::new("local-config");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"batchcfg\"}");
    write(&root.join(".gitignore"), ".env\n.env.local\n.dev.vars\n");
    git_init(&root);
    write(&root.join(".env"), "A=1\n");
    write(&root.join("apps/web/.env.local"), "B=2\n");
    write(&root.join("apps/api/.dev.vars"), "C=3\n");
    write(&root.join("apps/api/notes.txt"), "not local config\n");

    let host = RecordingHost {
        calls: Mutex::new(Vec::new()),
    };
    let found = ignored_local_config(&host, &root);
    assert_eq!(
        found,
        vec![
            ".env".to_string(),
            "apps/api/.dev.vars".to_string(),
            "apps/web/.env.local".to_string()
        ]
    );
    let calls = host.calls.lock().expect("calls");
    let batch: Vec<&Vec<String>> = calls
        .iter()
        .filter(|argv| argv.iter().any(|arg| arg == "check-ignore"))
        .collect();
    assert_eq!(batch.len(), 1, "one batched git process");
    assert!(batch[0].iter().any(|arg| arg == "--stdin"));
    assert!(batch[0].iter().any(|arg| arg == "-z"));
}

#[test]
fn preflight_marks_non_git_plan_only() {
    let temp = TempDir::new("preflight-plain");
    let root = temp.join("plain");
    write(&root.join("package.json"), "{\"name\":\"x\"}");
    let host = depup_support::FakeHost::new(&[], Vec::new(), |_argv, _cwd| ok(""));
    let out = preflight(&host, Some(root.to_str().expect("utf8")), false).expect("preflight");
    assert_eq!(out["is_git"], serde_json::Value::Bool(false));
    assert!(
        out["upgrade_blockers"]
            .as_array()
            .expect("blockers")
            .iter()
            .any(|blocker| blocker
                .as_str()
                .unwrap_or("")
                .contains("not a Git repository"))
    );
}

#[test]
fn delivery_facts_probe_gh_through_the_injected_host() {
    let temp = TempDir::new("preflight-gh");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"ghfacts\"}");
    git_init(&root);

    let unavailable = depup_support::FakeHost::new(&[], Vec::new(), |_argv, _cwd| ok(""));
    let out =
        preflight(&unavailable, Some(root.to_str().expect("utf8")), false).expect("preflight");
    assert_eq!(
        out["delivery_facts"]["gh_available"],
        serde_json::Value::Bool(false)
    );

    for tools in [&["gh"][..], &["gh-axi"][..]] {
        let available = depup_support::FakeHost::new(tools, Vec::new(), |_argv, _cwd| ok(""));
        let out =
            preflight(&available, Some(root.to_str().expect("utf8")), false).expect("preflight");
        assert_eq!(
            out["delivery_facts"]["gh_available"],
            serde_json::Value::Bool(true),
            "{tools:?}"
        );
    }
}

#[test]
fn preflight_reports_dirty_policy_for_a_dirty_checkout() {
    let temp = TempDir::new("preflight-dirty");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"dirtypolicy\"}");
    git_init(&root);
    write(
        &root.join("package.json"),
        "{\"name\":\"dirtypolicy\",\"userEdit\":true}",
    );
    let host = depup_support::FakeHost::new(&[], Vec::new(), |_argv, _cwd| ok(""));
    let out = preflight(&host, Some(root.to_str().expect("utf8")), false).expect("preflight");
    assert!(
        out["dirty_policy"]
            .as_str()
            .unwrap_or("")
            .contains("freshly fetched upstream default branch")
    );
    assert!(
        !out["dirty_policy"]
            .as_str()
            .unwrap_or("")
            .contains("from HEAD")
    );
}
