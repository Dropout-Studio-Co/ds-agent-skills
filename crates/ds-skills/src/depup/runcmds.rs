//! `run start|step|status|list|worktree|worker|finish`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value};

use crate::task_protocol::{self, Refusal};

use super::constants::{SCHEMA_VERSION, STEP_STATUSES};
use super::state::{
    JournalLock, SAFE_DOMAIN, SAFE_RUN_ID, acquire_repo_lock, journal_path, list_runs,
    load_journal, release_repo_lock, repo_state_dir, require_active_upgrade, run_dir_for,
    save_journal, summarize_journal,
};
use super::util::{
    array, boolean, get, get_array, get_str, int, object, opt_text, opt_value, path_string,
    random_hex, text, truthy,
};

// The upstream probe lives in `preflight`; re-export it so the historical
// `runcmds::Upstream` and `runcmds::upstream_default` paths keep working.
pub use super::preflight::{Upstream, upstream_default};

fn set_field(journal: &mut Value, key: &str, value: Value) {
    if let Some(map) = journal.as_object_mut() {
        map.insert(key.to_string(), value);
    }
}

fn set_nested(journal: &mut Value, outer: &str, inner: &str, value: Value) {
    if let Some(map) = journal.as_object_mut()
        && let Some(Value::Object(inner_map)) = map.get_mut(outer)
    {
        inner_map.insert(inner.to_string(), value);
    }
}

fn push_nested(journal: &mut Value, outer: &str, inner: &str, value: Value) {
    if let Some(map) = journal.as_object_mut()
        && let Some(Value::Object(inner_map)) = map.get_mut(outer)
        && let Some(Value::Array(items)) = inner_map.get_mut(inner)
    {
        items.push(value);
    }
}

fn utc_stamp() -> String {
    let now = task_protocol::now();
    let bytes = now.as_bytes();
    if bytes.len() >= 19 {
        return format!(
            "{}{}{}-{}{}{}",
            &now[0..4],
            &now[5..7],
            &now[8..10],
            &now[11..13],
            &now[14..16],
            &now[17..19]
        );
    }
    "00000000-000000".to_string()
}

/// `depup.cmd_run_start`.
pub fn run_start(repo: Option<&str>, mode: &str, run_id: Option<&str>) -> Result<Value, Refusal> {
    let (root, is_git) = task_protocol::resolve_repo(repo)?;
    if mode == "upgrade" && !is_git {
        return Err(Refusal::new(
            "upgrade mode needs a Git repository for isolation and rollback".to_string(),
        ));
    }
    let run_id = match run_id.filter(|value| !value.is_empty()) {
        Some(value) => value.to_string(),
        None => format!("{}-{}", utc_stamp(), random_hex(6)),
    };
    if !SAFE_RUN_ID.is_match(&run_id) {
        return Err(Refusal::new("invalid run id".to_string()));
    }
    let run_dir = repo_state_dir(&root).join(&run_id);
    if run_dir.exists() {
        return Err(Refusal::new(format!(
            "run already exists: {} (use \"run status\" to resume)",
            path_string(&run_dir)
        )));
    }
    let gs = if is_git {
        task_protocol::git_state(&root)
    } else {
        Value::Object(Map::new())
    };
    let (lock, reclaimed) = if mode == "upgrade" {
        let (lock_path, reclaimed) = acquire_repo_lock(&root, &run_id)?;
        (Some(lock_path), reclaimed)
    } else {
        (None, None)
    };
    let closed = close_stale_plan_runs(&root);

    let mut journal = Map::new();
    journal.insert("schema".to_string(), int(SCHEMA_VERSION));
    journal.insert("run_id".to_string(), text(&run_id));
    journal.insert("mode".to_string(), text(mode));
    journal.insert("repo_root".to_string(), text(path_string(&root)));
    journal.insert("repo_key".to_string(), text(task_protocol::repo_key(&root)));
    journal.insert("created".to_string(), text(task_protocol::now()));
    journal.insert("status".to_string(), text("active"));
    journal.insert("base_commit".to_string(), opt_value(get(&gs, "head")));
    journal.insert("base_branch".to_string(), opt_value(get(&gs, "branch")));
    let base_dirty: Vec<Value> = get_array(&gs, "dirty")
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| get_str(entry, "path"))
                .map(text)
                .collect()
        })
        .unwrap_or_default();
    journal.insert("base_dirty".to_string(), array(base_dirty));
    journal.insert(
        "base_untracked".to_string(),
        match get(&gs, "untracked") {
            Some(value) => value.clone(),
            None => array(Vec::new()),
        },
    );
    journal.insert("worktree".to_string(), Value::Null);
    journal.insert("branch".to_string(), Value::Null);
    journal.insert(
        "lock".to_string(),
        lock.map(|path| text(path_string(&path)))
            .unwrap_or(Value::Null),
    );
    journal.insert(
        "owned".to_string(),
        object(vec![
            ("worktrees", array(Vec::new())),
            ("branches", array(Vec::new())),
            ("paths", array(Vec::new())),
        ]),
    );
    journal.insert("steps".to_string(), array(Vec::new()));
    journal.insert("notes".to_string(), array(Vec::new()));
    journal.insert(
        "checkout_operation_in_progress".to_string(),
        match get(&gs, "operation_in_progress") {
            Some(value) => value.clone(),
            None => array(Vec::new()),
        },
    );
    if let Some(reclaimed) = &reclaimed
        && let Some(notes) = journal.get_mut("notes").and_then(Value::as_array_mut)
    {
        notes.push(object(vec![
            ("at", text(task_protocol::now())),
            ("reclaimed_stale_lock", reclaimed.clone()),
        ]));
    }
    let mut journal = Value::Object(journal);
    fs::create_dir_all(&run_dir).map_err(|error| Refusal::new(error.to_string()))?;
    save_journal(&run_dir, &mut journal)?;

    let base_dirty_paths: Vec<Value> = get_array(&journal, "base_dirty")
        .cloned()
        .unwrap_or_default();
    let base_untracked_paths: Vec<Value> = get_array(&journal, "base_untracked")
        .cloned()
        .unwrap_or_default();
    let mut preserved = base_dirty_paths.clone();
    preserved.extend(base_untracked_paths.iter().cloned());
    Ok(object(vec![
        ("run_dir", text(path_string(&run_dir))),
        (
            "run_ref",
            text(format!(
                "{}/{}",
                get_str(&journal, "repo_key").unwrap_or(""),
                run_id
            )),
        ),
        ("journal", text(path_string(&journal_path(&run_dir)))),
        ("mode", text(mode)),
        ("base_commit", opt_value(get(&journal, "base_commit"))),
        ("dirty_files_preserved", array(preserved)),
        ("reclaimed_stale_lock", reclaimed.unwrap_or(Value::Null)),
        (
            "closed_stale_plan_runs",
            array(closed.into_iter().map(text).collect()),
        ),
        (
            "warning",
            if base_dirty_paths.is_empty() && base_untracked_paths.is_empty() {
                Value::Null
            } else {
                text("the user checkout is dirty: never modify it; work only in the owned worktree")
            },
        ),
    ]))
}

/// `depup.close_stale_plan_runs`.
pub fn close_stale_plan_runs(root: &Path) -> Vec<String> {
    let mut closed: Vec<String> = Vec::new();
    for run in list_runs(root) {
        if get_str(&run, "mode") != Some("plan") || get_str(&run, "status") != Some("active") {
            continue;
        }
        let Some(run_dir) = get_str(&run, "run_dir").map(PathBuf::from) else {
            continue;
        };
        let lock = JournalLock::new(&run_dir, 20);
        let Ok(_guard) = lock.lock() else {
            continue;
        };
        let Ok(mut journal) = load_journal(&run_dir) else {
            continue;
        };
        if get_str(&journal, "mode") == Some("plan")
            && get_str(&journal, "status") == Some("active")
        {
            set_field(&mut journal, "status", text("abandoned"));
            if let Some(notes) = journal.get_mut("notes").and_then(Value::as_array_mut) {
                notes.push(object(vec![
                    ("at", text(task_protocol::now())),
                    ("closed", text("superseded by a newer run")),
                ]));
            }
            if save_journal(&run_dir, &mut journal).is_ok()
                && let Some(run_id) = get_str(&journal, "run_id")
            {
                closed.push(run_id.to_string());
            }
        }
    }
    closed
}

/// `depup.cmd_run_step`.
#[allow(clippy::too_many_arguments)]
pub fn run_step(
    run: &str,
    id: &str,
    status: &str,
    title: Option<&str>,
    dangerous: bool,
    evidence: &[String],
    note: Option<&str>,
    force: bool,
) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    if !STEP_STATUSES.contains(&status) {
        return Err(Refusal::new(format!(
            "status must be one of {}",
            STEP_STATUSES.join(", ")
        )));
    }
    let lock = JournalLock::new(&run_dir, 200);
    let _guard = lock.lock()?;
    let mut journal = load_journal(&run_dir)?;
    let existing = get_array(&journal, "steps")
        .and_then(|steps| steps.iter().find(|step| get_str(step, "id") == Some(id)))
        .cloned();
    if let Some(step) = &existing
        && get_str(step, "status") == Some("done")
        && get(step, "dangerous").is_some_and(truthy)
        && status != "done"
    {
        if !force {
            return Err(Refusal::new(format!(
                "step {id} is a completed dangerous step; do not repeat it without rechecking preconditions and recovery (a safe repeat requires --force, --note and run-local evidence)"
            )));
        }
        if task_protocol::py_strip(note.unwrap_or("")).is_empty() {
            return Err(Refusal::new(
                "--force requires --note with evidence that repeating this exact dangerous step is safe"
                    .to_string(),
            ));
        }
        if !super::report::safe_repeat_evidence(&run_dir, &journal, id, evidence) {
            return Err(Refusal::new(
                "--force requires structured --evidence inside this run, tied to the current clean worktree HEAD, with a safe-to-repeat decision, verified preconditions, reason and recovery path"
                    .to_string(),
            ));
        }
    }

    if journal.get("steps").is_none_or(|value| !value.is_array()) {
        set_field(&mut journal, "steps", array(Vec::new()));
    }
    let Some(steps) = journal.get_mut("steps").and_then(Value::as_array_mut) else {
        return Err(Refusal::new("journal steps is not an array".to_string()));
    };
    let position = steps
        .iter()
        .position(|step| get_str(step, "id") == Some(id));
    let step_index = match position {
        Some(index) => index,
        None => {
            steps.push(object(vec![
                ("id", text(id)),
                (
                    "title",
                    text(title.filter(|value| !value.is_empty()).unwrap_or(id)),
                ),
                ("status", text("pending")),
                ("dangerous", boolean(dangerous)),
                ("created", text(task_protocol::now())),
                ("evidence", array(Vec::new())),
                ("notes", array(Vec::new())),
            ]));
            steps.len() - 1
        }
    };
    {
        let step = &mut steps[step_index];
        if let Some(map) = step.as_object_mut() {
            if let Some(title) = title.filter(|value| !value.is_empty()) {
                map.insert("title".to_string(), text(title));
            }
            if dangerous {
                map.insert("dangerous".to_string(), boolean(true));
            }
            map.insert("status".to_string(), text(status));
            map.insert(format!("{status}_at"), text(task_protocol::now()));
            if !evidence.is_empty()
                && let Some(Value::Array(items)) = map.get_mut("evidence")
            {
                for item in evidence {
                    items.push(text(item));
                }
            }
            if let Some(note) = note.filter(|value| !value.is_empty())
                && let Some(Value::Array(items)) = map.get_mut("notes")
            {
                items.push(text(note));
            }
        }
    }
    let step = steps[step_index].clone();
    save_journal(&run_dir, &mut journal)?;
    Ok(object(vec![
        ("run_dir", text(path_string(&run_dir))),
        ("step", step),
    ]))
}

/// `depup.cmd_run_status`.
pub fn run_status(run: Option<&str>, repo: Option<&str>) -> Result<Value, Refusal> {
    if let Some(run) = run.filter(|value| !value.is_empty()) {
        let run_dir = run_dir_for(run)?;
        let journal = load_journal(&run_dir)?;
        return Ok(summarize_journal(&run_dir, &journal));
    }
    let (root, _) = task_protocol::resolve_repo(repo)?;
    let runs = list_runs(&root);
    if runs.is_empty() {
        return Ok(object(vec![
            ("repo_root", text(path_string(&root))),
            ("runs", array(Vec::new())),
            ("message", text("no runs recorded for this repository")),
        ]));
    }
    let latest = get_str(runs.last().expect("non-empty"), "run_dir").unwrap_or("");
    let run_dir = PathBuf::from(latest);
    let journal = load_journal(&run_dir)?;
    Ok(summarize_journal(&run_dir, &journal))
}

/// `run list`.
pub fn run_list(repo: Option<&str>) -> Result<Value, Refusal> {
    let (root, _) = task_protocol::resolve_repo(repo)?;
    Ok(object(vec![("runs", array(list_runs(&root)))]))
}

// ------------------------------------------------------------------ worktree

fn git_ok(repo: &Path, args: &[&str]) -> bool {
    task_protocol::git(repo, args).rc == Some(0)
}

/// `depup.fallback_base`.
fn fallback_base(
    root: &Path,
    journal: &Value,
    upstream: &Upstream,
    warnings: &mut Vec<String>,
) -> Result<(String, String), Refusal> {
    if let (Some(remote), Some(branch)) = (&upstream.remote, &upstream.branch) {
        let tip = task_protocol::git(
            root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/{remote}/{branch}"),
            ],
        );
        if tip.rc == Some(0) {
            warnings.push(format!(
                "using the last fetched {remote}/{branch}; it may be stale"
            ));
            return Ok((
                task_protocol::py_strip(&tip.stdout).to_string(),
                format!("stale {remote}/{branch}"),
            ));
        }
    }
    let operations: Vec<String> = get_array(journal, "checkout_operation_in_progress")
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !operations.is_empty() {
        return Err(Refusal::new(format!(
            "no upstream base available and the checkout has a Git operation in progress ({}); its HEAD is not a safe base",
            operations.join(", ")
        )));
    }
    warnings.push("no reachable upstream default branch; based on the checkout HEAD".to_string());
    Ok((
        get_str(journal, "base_commit").unwrap_or("").to_string(),
        "checkout HEAD (no upstream)".to_string(),
    ))
}

fn out_or_error<'a>(stderr: &'a str, error: Option<&'a String>) -> &'a str {
    if !stderr.is_empty() {
        stderr
    } else {
        error.map(String::as_str).unwrap_or("")
    }
}

/// `depup.cmd_run_worktree`.
pub fn run_worktree(
    run: &str,
    base_arg: Option<&str>,
    isolation: &str,
    base_source_arg: &str,
) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let lock = JournalLock::new(&run_dir, 200);
    let _guard = lock.lock()?;
    let mut journal = load_journal(&run_dir)?;
    require_active_upgrade(&journal)?;
    if let Some(worktree) = get_str(&journal, "worktree")
        && !worktree.is_empty()
    {
        return Ok(object(vec![
            ("worktree", text(worktree)),
            ("branch", opt_value(get(&journal, "branch"))),
            ("created", boolean(false)),
        ]));
    }
    let root = PathBuf::from(get_str(&journal, "repo_root").unwrap_or(""));
    let run_id = get_str(&journal, "run_id").unwrap_or("");
    let branch = format!("depup/{run_id}");
    if git_ok(
        &root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    ) {
        return Err(Refusal::new(format!(
            "branch {branch} already exists and is not owned by this run"
        )));
    }
    let path = run_dir.join("worktree");
    if path.exists() {
        return Err(Refusal::new(format!(
            "path already exists: {}",
            path_string(&path)
        )));
    }
    let upstream = upstream_default(&root);
    let mut base: Option<String> = None;
    let mut base_source: Option<String> = None;
    if let Some(value) = base_arg.filter(|value| !value.is_empty()) {
        base = Some(value.to_string());
        base_source = Some("explicit --base".to_string());
    } else if base_source_arg == "head" {
        base = get_str(&journal, "base_commit").map(ToString::to_string);
        base_source = Some("checkout HEAD (--base-source head)".to_string());
    }
    let mut warnings: Vec<String> = Vec::new();
    let mut deliver_with: Option<String> = None;
    let mut push_with: Option<String> = None;
    let root_text = path_string(&root);
    let path_text = path_string(&path);
    if isolation == "clone" {
        let clone = task_protocol::run_cmd(
            &[
                "git".to_string(),
                "clone".to_string(),
                "--quiet".to_string(),
                "--no-hardlinks".to_string(),
                root_text.clone(),
                path_text.clone(),
            ],
            None,
            Duration::from_secs(600),
            None,
            None,
        );
        if clone.rc == Some(0)
            && let Some(url) = upstream.url.clone().filter(|value| !value.is_empty())
        {
            task_protocol::git(&path, &["remote", "add", "upstream", &url]);
            if base.is_none()
                && let Some(upstream_branch) = upstream.branch.clone()
            {
                let fetched = task_protocol::git_timeout(
                    &path,
                    &["fetch", "--quiet", "upstream", &upstream_branch],
                    Duration::from_secs(300),
                );
                let tip = task_protocol::git(
                    &path,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        &format!("refs/remotes/upstream/{upstream_branch}"),
                    ],
                );
                if fetched.rc == Some(0) && tip.rc == Some(0) {
                    base = Some(task_protocol::py_strip(&tip.stdout).to_string());
                    base_source = Some(format!("fetched upstream/{upstream_branch}"));
                } else {
                    let text = out_or_error(&fetched.stderr, fetched.error.as_ref());
                    warnings.push(format!(
                        "upstream fetch failed: {}",
                        take200(task_protocol::py_strip(text))
                    ));
                }
            }
        }
        if clone.rc == Some(0) && base.is_none() {
            let (value, source) = fallback_base(&root, &journal, &upstream, &mut warnings)?;
            base = Some(value);
            base_source = Some(source);
        }
        let mut res = clone;
        if res.rc == Some(0) {
            res = task_protocol::git(
                &path,
                &[
                    "checkout",
                    "-q",
                    "-b",
                    &branch,
                    base.as_deref().unwrap_or(""),
                ],
            );
        }
        if res.rc != Some(0) {
            let text = out_or_error(&res.stderr, res.error.as_ref());
            return Err(Refusal::new(format!(
                "isolated clone failed: {}",
                task_protocol::py_strip(text)
            )));
        }
        set_field(&mut journal, "isolation", text("clone"));
        set_nested(
            &mut journal,
            "owned",
            "clones",
            array(vec![text(&path_text)]),
        );
        deliver_with = Some(format!(
            "git -C {root_text} fetch {path_text} {branch}:{branch}"
        ));
        if upstream
            .url
            .as_deref()
            .is_some_and(|value| !value.is_empty())
        {
            push_with = Some(format!("git -C {path_text} push upstream {branch}"));
        }
    } else {
        if base.is_none()
            && let (Some(remote), Some(upstream_branch)) =
                (upstream.remote.as_deref(), upstream.branch.as_deref())
        {
            let fetched = task_protocol::git_timeout(
                &root,
                &["fetch", "--quiet", remote, upstream_branch],
                Duration::from_secs(300),
            );
            let tip = task_protocol::git(
                &root,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/remotes/{remote}/{upstream_branch}"),
                ],
            );
            if fetched.rc == Some(0) && tip.rc == Some(0) {
                base = Some(task_protocol::py_strip(&tip.stdout).to_string());
                base_source = Some(format!("fetched {remote}/{upstream_branch}"));
            } else {
                let text = out_or_error(&fetched.stderr, fetched.error.as_ref());
                warnings.push(format!(
                    "upstream fetch failed: {}",
                    take200(task_protocol::py_strip(text))
                ));
            }
        }
        if base.is_none() {
            let (value, source) = fallback_base(&root, &journal, &upstream, &mut warnings)?;
            base = Some(value);
            base_source = Some(source);
        }
        if let Some(remote) = upstream.remote.as_deref()
            && !remote.is_empty()
        {
            push_with = Some(format!("git -C {root_text} push {remote} {branch}"));
        }
        let res = task_protocol::git_timeout(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                &path_text,
                base.as_deref().unwrap_or(""),
            ],
            Duration::from_secs(300),
        );
        if res.rc != Some(0) {
            let error =
                task_protocol::py_strip(out_or_error(&res.stderr, res.error.as_ref())).to_string();
            let hint = if Regex::new(
                r"Operation not permitted|Permission denied|Read-only file system",
            )
            .expect("valid regex")
            .is_match(&error)
            {
                " The repository .git looks read-only (sandbox); retry with \"--isolation clone\"."
            } else {
                ""
            };
            return Err(Refusal::new(format!(
                "git worktree add failed: {error}{hint}"
            )));
        }
        set_field(&mut journal, "isolation", text("worktree"));
        push_nested(&mut journal, "owned", "worktrees", text(&path_text));
        push_nested(&mut journal, "owned", "branches", text(&branch));
    }
    let mut submodules = Value::Null;
    if path.join(".gitmodules").is_file() {
        let sub = task_protocol::git_timeout(
            &path,
            &["submodule", "update", "--init", "--recursive"],
            Duration::from_secs(600),
        );
        submodules = if sub.rc == Some(0) {
            text("initialized")
        } else {
            let detail = task_protocol::py_strip(out_or_error(&sub.stderr, sub.error.as_ref()));
            text(format!("failed: {}", take200(detail)))
        };
    }
    let base = base.unwrap_or_default();
    let base_source = base_source.unwrap_or_default();
    let base_commit = get_str(&journal, "base_commit").unwrap_or("");
    let excluded = if !base_commit.is_empty() && base != base_commit {
        Some(task_protocol::git(
            &root,
            &["rev-list", "--count", &format!("{base}..{base_commit}")],
        ))
    } else {
        None
    };
    set_field(&mut journal, "worktree", text(&path_text));
    set_field(&mut journal, "branch", text(&branch));
    set_field(&mut journal, "worktree_base", text(&base));
    set_field(&mut journal, "base_source", text(&base_source));
    set_field(
        &mut journal,
        "upstream",
        object(vec![
            ("remote", opt_text(upstream.remote.as_deref())),
            ("branch", opt_text(upstream.branch.as_deref())),
        ]),
    );
    save_journal(&run_dir, &mut journal)?;
    let checkout_commits = excluded
        .as_ref()
        .filter(|result| result.rc == Some(0))
        .map(|result| {
            task_protocol::py_strip(&result.stdout)
                .parse::<i64>()
                .unwrap_or(0)
        });
    Ok(object(vec![
        ("worktree", text(&path_text)),
        ("branch", text(&branch)),
        ("base", text(&base)),
        ("base_source", text(&base_source)),
        ("created", boolean(true)),
        ("isolation", text(isolation)),
        ("deliver_with", opt_text(deliver_with.as_deref())),
        ("push_with", opt_text(push_with.as_deref())),
        (
            "upstream",
            object(vec![
                ("remote", opt_text(upstream.remote.as_deref())),
                ("branch", opt_text(upstream.branch.as_deref())),
            ]),
        ),
        ("submodules", submodules),
        ("warnings", array(warnings.into_iter().map(text).collect())),
        (
            "checkout_commits_not_in_base",
            checkout_commits.map(int).unwrap_or(Value::Null),
        ),
    ]))
}

fn take200(value: &str) -> String {
    value.chars().take(200).collect()
}

/// `depup.cmd_run_worker`.
pub fn run_worker(run: &str, domain: &str, base_arg: Option<&str>) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let lock = JournalLock::new(&run_dir, 200);
    let _guard = lock.lock()?;
    let mut journal = load_journal(&run_dir)?;
    require_active_upgrade(&journal)?;
    if !SAFE_DOMAIN.is_match(domain) {
        return Err(Refusal::new(
            "domain must match ^[a-z0-9][a-z0-9-]{0,40}$".to_string(),
        ));
    }
    if get_str(&journal, "worktree").is_none_or(|value| value.is_empty()) {
        return Err(Refusal::new(
            "create the integration worktree first (\"run worktree\")".to_string(),
        ));
    }
    if get_str(&journal, "isolation") == Some("clone") {
        return Err(Refusal::new(
            "parallel workers need worktree isolation; with --isolation clone work serially"
                .to_string(),
        ));
    }
    let root = PathBuf::from(get_str(&journal, "repo_root").unwrap_or(""));
    let run_id = get_str(&journal, "run_id").unwrap_or("");
    let branch = format!("depup/{run_id}-{domain}");
    let path = run_dir.join("workers").join(domain);
    let owned_branches: Vec<String> = get(&journal, "owned")
        .and_then(|owned| get_array(owned, "branches"))
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    if owned_branches.contains(&branch) {
        let existing = get_array(&journal, "workers")
            .and_then(|workers| {
                workers
                    .iter()
                    .find(|worker| get_str(worker, "branch") == Some(branch.as_str()))
                    .cloned()
            })
            .unwrap_or_else(|| Value::Object(Map::new()));
        return Ok(object(vec![
            ("worktree", text(path_string(&path))),
            ("branch", text(&branch)),
            ("base", opt_value(get(&existing, "base"))),
            ("created", boolean(false)),
        ]));
    }
    if git_ok(
        &root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    ) || path.exists()
    {
        return Err(Refusal::new(format!(
            "branch {branch} or path {} already exists and is not owned by this run",
            path_string(&path)
        )));
    }
    let base = if let Some(value) = base_arg.filter(|value| !value.is_empty()) {
        let resolved = task_protocol::git(
            &root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{value}^{{commit}}"),
            ],
        );
        if resolved.rc != Some(0) || task_protocol::py_strip(&resolved.stdout).is_empty() {
            return Err(Refusal::new(format!("invalid --base commit: {value}")));
        }
        task_protocol::py_strip(&resolved.stdout).to_string()
    } else {
        let integration =
            task_protocol::git_state(Path::new(get_str(&journal, "worktree").unwrap_or("")));
        if get_array(&integration, "operation_in_progress").is_some_and(|items| !items.is_empty()) {
            return Err(Refusal::new(
                "integration worktree has a git operation in progress; finish it before creating a worker"
                    .to_string(),
            ));
        }
        if !get(&integration, "clean").is_some_and(truthy) {
            return Err(Refusal::new(
                "integration worktree has uncommitted changes; commit the lockfile/manifest bump before creating a worker (or pass --base explicitly)"
                    .to_string(),
            ));
        }
        match get_str(&integration, "head") {
            Some(head) if !head.is_empty() => head.to_string(),
            _ => match get_str(&journal, "worktree_base") {
                Some(value) if !value.is_empty() => value.to_string(),
                _ => get_str(&journal, "base_commit").unwrap_or("").to_string(),
            },
        }
    };
    let res = task_protocol::git_timeout(
        &root,
        &["worktree", "add", "-b", &branch, &path_string(&path), &base],
        Duration::from_secs(300),
    );
    if res.rc != Some(0) {
        let error =
            task_protocol::py_strip(out_or_error(&res.stderr, res.error.as_ref())).to_string();
        return Err(Refusal::new(format!("git worktree add failed: {error}")));
    }
    push_nested(&mut journal, "owned", "worktrees", text(path_string(&path)));
    push_nested(&mut journal, "owned", "branches", text(&branch));
    if let Some(map) = journal.as_object_mut() {
        let workers = map.entry("workers").or_insert_with(|| array(Vec::new()));
        if let Value::Array(items) = workers {
            items.push(object(vec![
                ("domain", text(domain)),
                ("worktree", text(path_string(&path))),
                ("branch", text(&branch)),
                ("base", text(&base)),
                ("created", text(task_protocol::now())),
            ]));
        }
    }
    save_journal(&run_dir, &mut journal)?;
    Ok(object(vec![
        ("worktree", text(path_string(&path))),
        ("branch", text(&branch)),
        ("base", text(&base)),
        ("created", boolean(true)),
    ]))
}

/// `depup.cmd_run_finish`.
pub fn run_finish(run: &str, status: Option<&str>) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let lock = JournalLock::new(&run_dir, 200);
    let _guard = lock.lock()?;
    let mut journal = load_journal(&run_dir)?;
    let root = get_str(&journal, "repo_root").unwrap_or("");
    let run_id = get_str(&journal, "run_id").unwrap_or("");
    let released = release_repo_lock(Path::new(root), run_id);
    let status = status.unwrap_or("finished");
    set_field(&mut journal, "status", text(status));
    save_journal(&run_dir, &mut journal)?;
    Ok(object(vec![
        ("run_dir", text(path_string(&run_dir))),
        ("status", text(status)),
        ("lock_released", boolean(released)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depup::state::{repo_state_dir, state_root};

    struct Scratch {
        base: PathBuf,
        repo: PathBuf,
        run_dir: PathBuf,
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
            if let Some(parent) = self.run_dir.parent() {
                let _ = fs::remove_dir_all(parent);
            }
        }
    }

    fn scratch(name: &str) -> Scratch {
        let tag = format!("{}-{name}", std::process::id());
        let base = std::env::temp_dir().join(format!("depup-runcmds-{tag}"));
        let repo = base.join("repo");
        fs::create_dir_all(&repo).expect("scratch repo");
        let run_dir = repo_state_dir(&repo).join(format!("run-{tag}"));
        assert!(task_protocol::within(&state_root(), &run_dir));
        Scratch {
            base,
            repo,
            run_dir,
        }
    }

    #[test]
    fn run_lifecycle_records_steps_and_finishes() {
        let scratch = scratch("lifecycle");
        let repo = path_string(&scratch.repo);
        let run_id = format!("run-{}-lifecycle", std::process::id());
        let started = run_start(Some(&repo), "review", Some(&run_id)).expect("start");
        assert_eq!(get_str(&started, "mode"), Some("review"));
        let run = get_str(&started, "run_dir").expect("run dir").to_string();
        let stepped = run_step(
            &run,
            "inspect",
            "done",
            Some("Inspect"),
            false,
            &[],
            None,
            false,
        )
        .expect("step");
        let step = get(&stepped, "step").expect("step object");
        assert_eq!(get_str(step, "status"), Some("done"));
        assert_eq!(get_str(step, "title"), Some("Inspect"));

        let status = run_status(Some(&run), None).expect("status");
        assert_eq!(get_str(&status, "run_id"), Some(run_id.as_str()));
        assert_eq!(get_str(&status, "status"), Some("active"));

        let listed = run_list(Some(&repo)).expect("list");
        assert_eq!(get_array(&listed, "runs").map(Vec::len), Some(1));

        let finished = run_finish(&run, None).expect("finish");
        assert_eq!(get_str(&finished, "status"), Some("finished"));
        let status = run_status(Some(&run), None).expect("status after finish");
        assert_eq!(get_str(&status, "status"), Some("finished"));
    }

    #[test]
    fn upstream_default_is_re_exported_from_preflight() {
        let scratch = scratch("upstream");
        let upstream: super::Upstream = super::upstream_default(&scratch.repo);
        assert!(!upstream.present);
        assert!(upstream.remote.is_none());
    }

    #[test]
    fn run_start_refuses_an_unsafe_run_id() {
        let scratch = scratch("invalid");
        let repo = path_string(&scratch.repo);
        let error = run_start(Some(&repo), "review", Some("../escape")).expect_err("refused");
        assert_eq!(error.message(), "invalid run id");
    }
}
