//! `capabilities`, `preflight` and the ignored-local-config probe.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value};

use crate::task_protocol::{self, Refusal};

use super::constants::{CAPABILITY_TOOLS, LOCAL_CONFIG_NAMES, SKIP_DIRS};
use super::host::{self, Host};
use super::inventory::inventory;
use super::state::{holds_repo_lock, list_runs, state_root};
use super::util::{
    array, boolean, get, get_array, get_str, object, opt_text, opt_value, path_string, relpath,
    take_chars, text, truthy,
};

static UPSTREAM_SYMREF_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Python's `\s`/`\S`: Rust's leaves `\x1c`-`\x1f` out.
    let space = crate::task_protocol::py_space_class();
    Regex::new(&format!(
        r"(?m)^ref:[{space}]+refs/heads/([^{space}]+)[{space}]+HEAD"
    ))
    .expect("valid regex")
});
static URL_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*://|^[^/]+@[^/]+:").expect("valid regex")
});

// ------------------------------------------------------------------ upstream

/// The default branch of a repository's Git remote, when one is configured.
pub struct Upstream {
    pub present: bool,
    pub remote: Option<String>,
    pub branch: Option<String>,
    pub url: Option<String>,
}

fn git_ok(repo: &Path, args: &[&str]) -> bool {
    task_protocol::git(repo, args).rc == Some(0)
}

/// `depup.upstream_default`.
pub fn upstream_default(root: &Path) -> Upstream {
    // `run_cmd(...)['stdout'].split()`: Python's whitespace, not Rust's.
    let remotes: Vec<String> =
        super::util::split_whitespace(&task_protocol::git(root, &["remote"]).stdout);
    if remotes.is_empty() {
        return Upstream {
            present: false,
            remote: None,
            branch: None,
            url: None,
        };
    }
    let upstream = task_protocol::git(
        root,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    );
    let preferred = if upstream.rc == Some(0) {
        task_protocol::py_strip(&upstream.stdout)
            .split('/')
            .next()
            .map(ToString::to_string)
    } else {
        None
    };
    let remote = if remotes.iter().any(|value| value == "origin") {
        "origin".to_string()
    } else {
        match preferred {
            Some(preferred) if remotes.contains(&preferred) => preferred,
            _ => remotes[0].clone(),
        }
    };
    let mut branch: Option<String> = None;
    let head = task_protocol::git(
        root,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            &format!("refs/remotes/{remote}/HEAD"),
        ],
    );
    if head.rc == Some(0) {
        let trimmed = task_protocol::py_strip(&head.stdout);
        let prefix = format!("{remote}/");
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            branch = Some(rest.to_string());
        }
    }
    if branch.is_none() {
        let listed = task_protocol::git_timeout(
            root,
            &["ls-remote", "--symref", &remote, "HEAD"],
            Duration::from_secs(60),
        );
        if let Some(captures) = UPSTREAM_SYMREF_RE.captures(&listed.stdout) {
            branch = captures.get(1).map(|m| m.as_str().to_string());
        }
    }
    if branch.is_none() {
        for name in ["main", "master"] {
            if git_ok(
                root,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/remotes/{remote}/{name}"),
                ],
            ) {
                branch = Some(name.to_string());
                break;
            }
        }
    }
    let url_result = task_protocol::git(root, &["remote", "get-url", &remote]);
    let mut url = if url_result.rc == Some(0) {
        Some(task_protocol::py_strip(&url_result.stdout).to_string())
    } else {
        None
    };
    if let Some(value) = &url
        && !URL_SCHEME_RE.is_match(value)
        && !Path::new(value).is_absolute()
    {
        url = Some(path_string(&task_protocol::abspath(&root.join(value))));
    }
    if branch.is_some() {
        Upstream {
            present: true,
            remote: Some(remote),
            branch,
            url,
        }
    } else {
        Upstream {
            present: true,
            remote: Some(remote),
            branch: None,
            url: None,
        }
    }
}

/// `depup.tool_version`.
pub fn tool_version(host: &dyn Host, name: &str, args: &[&str]) -> Value {
    let Some(executable) = host.which(name) else {
        return Value::Null;
    };
    let mut argv: Vec<String> = vec![path_string(&executable)];
    argv.extend(args.iter().map(|value| (*value).to_string()));
    let result = host.run(&argv, None, Duration::from_secs(20), None, None);
    let combined = if !result.stdout.is_empty() {
        result.stdout.clone()
    } else if !result.stderr.is_empty() {
        result.stderr.clone()
    } else {
        String::new()
    };
    // `(... or '').strip().splitlines()`: Python's strip and splitlines, not
    // Rust's `trim` and `lines` (they disagree on `\v`, `\f`, `\x1c`-`\x1f`
    // and the Unicode separators).
    let version = task_protocol::py_splitlines(task_protocol::py_strip(&combined))
        .first()
        .map(|line| text(take_chars(line, 120)))
        .unwrap_or(Value::Null);
    object(vec![
        ("path", text(path_string(&executable))),
        ("version", version),
    ])
}

fn platform_name() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

/// `depup.capabilities`.
pub fn capabilities(host: &dyn Host) -> Value {
    let mut tools = Map::new();
    let mut python_version = String::new();
    for name in CAPABILITY_TOOLS {
        let args: &[&str] = if *name == "go" {
            &["version"]
        } else {
            &["--version"]
        };
        let value = tool_version(host, name, args);
        if *name == "python3"
            && let Some(version) = get_str(&value, "version")
        {
            python_version = super::util::split_whitespace(version)
                .last()
                .cloned()
                .unwrap_or_default();
        }
        tools.insert((*name).to_string(), value);
    }
    if python_version.is_empty() {
        let value = tool_version(host, "python", &["--version"]);
        if let Some(version) = get_str(&value, "version") {
            python_version = super::util::split_whitespace(version)
                .last()
                .cloned()
                .unwrap_or_default();
        }
    }
    object(vec![
        ("platform", text(platform_name())),
        ("python", text(python_version)),
        ("tools", Value::Object(tools)),
        ("state_root", text(path_string(&state_root()))),
        (
            "note",
            text(
                "Harness capabilities (subagents, browser, network policy, write access) are declared by the agent; this script only sees local executables.",
            ),
        ),
    ])
}

/// `depup.check_network`.
pub fn check_network(host: &dyn Host) -> bool {
    host.network_ok("registry.npmjs.org", 443, Duration::from_secs(3))
}

/// `os.access(path, os.W_OK)` approximation using the permission bits.
fn writable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o222 != 0
    }
    #[cfg(not(unix))]
    {
        !metadata.permissions().readonly()
    }
}

/// `depup.ignored_local_config`: names only, from one batched `git check-ignore`.
pub fn ignored_local_config(host: &dyn Host, root: &Path) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dirpath) = stack.pop() {
        let depth = relpath(&dirpath, root).matches('/').count();
        let Ok(entries) = fs::read_dir(&dirpath) else {
            continue;
        };
        let mut names: Vec<(String, bool)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let is_link = fs::symlink_metadata(&path)
                .map(|metadata| metadata.file_type().is_symlink())
                .unwrap_or(false);
            // os.walk(followlinks=False) never descends a symlinked directory.
            let is_dir = !is_link
                && fs::metadata(&path)
                    .map(|metadata| metadata.is_dir())
                    .unwrap_or(false);
            names.push((name, is_dir));
        }
        if depth <= 3 {
            for (name, is_dir) in &names {
                if *is_dir && !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    stack.push(dirpath.join(name));
                }
            }
        }
        for (name, is_dir) in &names {
            if !*is_dir && LOCAL_CONFIG_NAMES.contains(&name.as_str()) {
                candidates.push(relpath(&dirpath.join(name), root));
            }
        }
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    candidates.sort();
    let input = format!("{}\0", candidates.join("\0"));
    let argv: Vec<String> = vec![
        "git".to_string(),
        "-C".to_string(),
        path_string(root),
        "check-ignore".to_string(),
        "--stdin".to_string(),
        "-z".to_string(),
    ];
    let res = host.run(
        &argv,
        None,
        Duration::from_secs(60),
        Some(&[("GIT_TERMINAL_PROMPT", "0")]),
        Some(&input),
    );
    if res.rc != Some(0) {
        return Vec::new();
    }
    let mut found: Vec<String> = res
        .stdout
        .split('\0')
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .collect();
    found.sort();
    found
}

/// `depup.cmd_preflight`.
pub fn preflight(
    host: &dyn Host,
    repo: Option<&str>,
    check_network_flag: bool,
) -> Result<Value, Refusal> {
    let (root, is_git) = task_protocol::resolve_repo(repo)?;
    let (git_info, upstream, local_config, network) = if is_git {
        (
            Some(task_protocol::git_state(&root)),
            upstream_default(&root),
            ignored_local_config(host, &root),
            if check_network_flag {
                Some(check_network(host))
            } else {
                None
            },
        )
    } else {
        (
            None,
            Upstream {
                present: false,
                remote: None,
                branch: None,
                url: None,
            },
            Vec::new(),
            None,
        )
    };
    let inv = inventory(&root);
    let network = if check_network_flag && !is_git {
        Some(check_network(host))
    } else {
        network
    };

    let mut out = Map::new();
    out.insert("root".to_string(), text(path_string(&root)));
    out.insert("is_git".to_string(), boolean(is_git));
    out.insert("writable".to_string(), boolean(writable(&root)));
    out.insert("state_root".to_string(), text(path_string(&state_root())));
    out.insert("git".to_string(), git_info.clone().unwrap_or(Value::Null));
    out.insert(
        "inventory_summary".to_string(),
        opt_value(get(&inv, "summary")),
    );
    let mut warnings: Vec<Value> = get_array(&inv, "warnings")
        .map(|items| items.iter().take(50).cloned().collect())
        .unwrap_or_default();
    out.insert("warnings".to_string(), array(warnings.clone()));
    if check_network_flag {
        out.insert(
            "network".to_string(),
            object(vec![(
                "registry.npmjs.org:443",
                boolean(network.unwrap_or(false)),
            )]),
        );
    }

    let mut blockers: Vec<Value> = Vec::new();
    if let Some(git_info) = &git_info
        && let Some(operations) = get_array(git_info, "operation_in_progress").cloned()
        && !operations.is_empty()
    {
        if !(upstream.remote.is_some() && upstream.branch.is_some()) {
            blockers.push(text(format!(
                "git operation in progress: {}",
                operations
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        } else {
            warnings.push(text(format!(
                "git operation in progress in the checkout ({}); the owned worktree starts from the upstream default branch, so its HEAD is not the base",
                operations
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
            out.insert("warnings".to_string(), array(warnings.clone()));
        }
    }
    if !is_git {
        blockers.push(text(
            "not a Git repository: upgrade mode unavailable (plan only)",
        ));
    }
    out.insert("upgrade_blockers".to_string(), array(blockers));
    if let Some(git_info) = &git_info
        && !get(git_info, "clean").is_some_and(truthy)
    {
        out.insert(
            "dirty_policy".to_string(),
            text("user checkout is dirty: leave it untouched; upgrades run in an owned worktree from the freshly fetched upstream default branch (not the dirty checkout), so uncommitted changes are NOT included and must be reported"),
        );
    }
    let active: Vec<Value> = list_runs(&root)
        .into_iter()
        .filter(|run| get_str(run, "status") == Some("active"))
        .map(|run| {
            let run_id = get_str(&run, "run_id").unwrap_or("").to_string();
            let mut map = match run {
                Value::Object(map) => map,
                other => {
                    let mut map = Map::new();
                    map.insert("value".to_string(), other);
                    map
                }
            };
            map.insert(
                "holds_lock".to_string(),
                boolean(holds_repo_lock(&root, &run_id)),
            );
            Value::Object(map)
        })
        .collect();
    out.insert("active_runs".to_string(), array(active));
    if is_git {
        out.insert(
            "delivery_facts".to_string(),
            object(vec![
                ("remote", opt_text(upstream.remote.as_deref())),
                ("default_branch", opt_text(upstream.branch.as_deref())),
                (
                    "gh_available",
                    boolean(host::which("gh-axi").is_some() || host::which("gh").is_some()),
                ),
            ]),
        );
        out.insert(
            "local_only_config".to_string(),
            array(local_config.into_iter().map(text).collect()),
        );
    }
    Ok(Value::Object(out))
}
