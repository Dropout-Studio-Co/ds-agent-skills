//! `rollback` planning and application: remove only provably safe owned state.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::task_protocol::{self, CmdResult, Refusal};

use super::state::{JournalLock, load_journal, release_repo_lock, run_dir_for, save_journal};
use super::util::{array, boolean, get, get_array, get_str, object, text, truthy};

struct Outcome {
    rc: Option<i32>,
    stderr: String,
    error: Option<String>,
}

impl Outcome {
    fn from_cmd(result: CmdResult) -> Self {
        Self {
            rc: result.rc,
            stderr: result.stderr,
            error: result.error,
        }
    }
}

fn branch_base(root: &Path, journal: &Value, branch: &str) -> Option<String> {
    let run_base = get_str(journal, "worktree_base")
        .filter(|value| !value.is_empty())
        .or_else(|| get_str(journal, "base_commit"))
        .map(ToString::to_string);
    let Some(integration) = get_str(journal, "branch").filter(|value| !value.is_empty()) else {
        return run_base;
    };
    let workers = get_array(journal, "workers").cloned().unwrap_or_default();
    for worker in workers {
        let worker_base = get_str(&worker, "base").unwrap_or("");
        if get_str(&worker, "branch") != Some(branch)
            || worker_base.is_empty()
            || Some(worker_base) == run_base.as_deref()
        {
            continue;
        }
        let result = task_protocol::git(
            root,
            &[
                "merge-base",
                "--is-ancestor",
                worker_base,
                &format!("refs/heads/{integration}"),
            ],
        );
        return if result.rc == Some(0) {
            Some(worker_base.to_string())
        } else {
            run_base
        };
    }
    run_base
}

fn rollback_plan(run_dir: &Path, journal: &Value) -> Result<(Vec<Value>, Vec<Value>), Refusal> {
    let root = PathBuf::from(get_str(journal, "repo_root").unwrap_or(""));
    let mut actions: Vec<Value> = Vec::new();
    let mut preserved: Vec<Value> = Vec::new();
    let base = get_str(journal, "worktree_base")
        .filter(|value| !value.is_empty())
        .or_else(|| get_str(journal, "base_commit"))
        .map(ToString::to_string);
    let owned_branches: Vec<Value> = get(journal, "owned")
        .and_then(|owned| get_array(owned, "branches"))
        .cloned()
        .unwrap_or_default();
    let mut branch_of: HashMap<String, String> = HashMap::new();
    if let (Some(worktree), Some(branch)) =
        (get_str(journal, "worktree"), get_str(journal, "branch"))
    {
        branch_of.insert(worktree.to_string(), branch.to_string());
    }
    for worker in get_array(journal, "workers").into_iter().flatten() {
        if let (Some(worktree), Some(branch)) =
            (get_str(worker, "worktree"), get_str(worker, "branch"))
        {
            branch_of.insert(worktree.to_string(), branch.to_string());
        }
    }
    let mut blocked_branches: HashSet<String> = HashSet::new();
    for path in get(journal, "owned")
        .and_then(|owned| get_array(owned, "worktrees"))
        .cloned()
        .unwrap_or_default()
    {
        let Some(path) = path.as_str() else {
            continue;
        };
        if !Path::new(path).is_dir() {
            continue;
        }
        let expected = branch_of.get(path).cloned();
        if !task_protocol::within(run_dir, Path::new(path)) {
            preserved.push(object(vec![
                ("path", text(path)),
                ("reason", text("worktree outside run dir; not touched")),
            ]));
            if let Some(expected) = expected {
                blocked_branches.insert(expected);
            }
            continue;
        }
        let state = task_protocol::git_state(Path::new(path));
        let operations: Vec<String> = get_array(&state, "operation_in_progress")
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mut reason: Option<String> = None;
        if !operations.is_empty() {
            reason = Some(format!(
                "git operation in progress: {}",
                operations.join(", ")
            ));
        } else {
            let branch = get_str(&state, "branch");
            if branch != expected.as_deref() {
                let head = get_str(&state, "head")
                    .filter(|value| !value.is_empty())
                    .unwrap_or("?");
                let head_twelve: String = head.chars().take(12).collect();
                let current = match branch {
                    Some(branch) if !branch.is_empty() => branch.to_string(),
                    _ => format!("detached at {head_twelve}"),
                };
                reason = Some(format!(
                    "worktree HEAD is {current}, not the owned branch {} (detached commits would be lost)",
                    expected.as_deref().unwrap_or("None")
                ));
            } else if !get(&state, "clean").is_some_and(truthy) {
                reason = Some("worktree has uncommitted changes".to_string());
            }
        }
        if let Some(reason) = reason {
            let mut dirty: Vec<Value> = get_array(&state, "dirty")
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(|entry| get_str(entry, "path").map(text))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(untracked) = get_array(&state, "untracked") {
                dirty.extend(untracked.iter().cloned());
            }
            preserved.push(object(vec![
                ("path", text(path)),
                ("reason", text(reason)),
                ("dirty", array(dirty)),
            ]));
            if let Some(expected) = expected {
                blocked_branches.insert(expected);
            }
        } else {
            actions.push(object(vec![
                ("action", text("git worktree remove")),
                ("path", text(path)),
            ]));
        }
    }
    for branch in &owned_branches {
        let Some(branch) = branch.as_str() else {
            continue;
        };
        if blocked_branches.contains(branch) {
            preserved.push(object(vec![
                ("branch", text(branch)),
                ("reason", text("its worktree is preserved")),
            ]));
            continue;
        }
        let branch_base = branch_base(&root, journal, branch);
        let ahead = task_protocol::git(
            &root,
            &[
                "rev-list",
                "--count",
                &format!("{}..{branch}", branch_base.as_deref().unwrap_or("None")),
            ],
        );
        // Python's `int(ahead['stdout'].strip() or 0)`: anything `int()` cannot
        // read is an error, never "no commits beyond base" (which would delete
        // a branch that may hold work).
        let count = if ahead.rc == Some(0) {
            let text = task_protocol::py_strip(&ahead.stdout);
            let text = if text.is_empty() { "0" } else { text };
            match super::util::py_int_i64(text) {
                Some(value) => Some(value),
                None => {
                    return Err(Refusal::new(format!(
                        "git rev-list --count returned a non-numeric count for {branch}: {}",
                        task_protocol::py_strip(&ahead.stdout)
                    )));
                }
            }
        } else {
            None
        };
        if count == Some(0) {
            actions.push(object(vec![
                ("action", text("git branch -d")),
                ("branch", text(branch)),
            ]));
        } else {
            let base_twelve: String = branch_base
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(12)
                .collect();
            preserved.push(object(vec![
                ("branch", text(branch)),
                (
                    "reason",
                    text(format!(
                        "{} commit(s) beyond base {base_twelve} are preserved",
                        count
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unknown".to_string())
                    )),
                ),
            ]));
        }
    }
    for clone in get(journal, "owned")
        .and_then(|owned| get_array(owned, "clones"))
        .cloned()
        .unwrap_or_default()
    {
        let Some(clone) = clone.as_str() else {
            continue;
        };
        if !Path::new(clone).is_dir() {
            continue;
        }
        let state = task_protocol::git_state(Path::new(clone));
        let branch = get_str(journal, "branch").unwrap_or("");
        let ahead = task_protocol::git(
            Path::new(clone),
            &[
                "rev-list",
                "--count",
                &format!("{}..{branch}", base.as_deref().unwrap_or("None")),
            ],
        );
        let count = if ahead.rc == Some(0) {
            Some(task_protocol::py_strip(&ahead.stdout).to_string())
        } else {
            None
        };
        if !task_protocol::within(run_dir, Path::new(clone)) {
            preserved.push(object(vec![
                ("path", text(clone)),
                ("reason", text("clone outside run dir; not touched")),
            ]));
            continue;
        }
        let extra = task_protocol::git(
            Path::new(clone),
            &[
                "rev-list",
                "--count",
                "--reflog",
                "--branches",
                "--tags",
                "--not",
                base.as_deref().unwrap_or("None"),
                "--remotes",
            ],
        );
        let unique = if extra.rc == Some(0) {
            Some(task_protocol::py_strip(&extra.stdout).to_string())
        } else {
            None
        };
        let has_stash = task_protocol::git(
            Path::new(clone),
            &["rev-parse", "--verify", "--quiet", "refs/stash"],
        )
        .rc == Some(0);
        let operations =
            get_array(&state, "operation_in_progress").is_some_and(|items| !items.is_empty());
        let detached = get_str(&state, "branch") != Some(branch);
        let dirty = !get(&state, "clean").is_some_and(truthy);
        if operations
            || detached
            || dirty
            || count.as_deref() != Some("0")
            || unique.as_deref() != Some("0")
            || has_stash
        {
            preserved.push(object(vec![
                ("path", text(clone)),
                (
                    "reason",
                    text("isolated clone holds work (commits, stash, reflog-only commits, changes or detached HEAD)"),
                ),
                (
                    "deliver_with",
                    text(format!(
                        "git -C {} fetch {clone} {branch}:{branch}",
                        get_str(journal, "repo_root").unwrap_or("")
                    )),
                ),
            ]));
        } else {
            actions.push(object(vec![
                ("action", text("remove clone")),
                ("path", text(clone)),
            ]));
        }
    }
    Ok((actions, preserved))
}

/// `depup.cmd_rollback`.
pub fn cmd_rollback(run: &str, apply: bool) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let lock = JournalLock::new(&run_dir, 200);
    let _guard = lock.lock()?;
    let mut journal = load_journal(&run_dir)?;
    let root = PathBuf::from(get_str(&journal, "repo_root").unwrap_or(""));
    let (actions, preserved) = rollback_plan(&run_dir, &journal)?;
    let user_state = if root.is_dir() {
        task_protocol::git_state(&root)
    } else {
        Value::Object(Map::new())
    };
    if !apply {
        let dirty: Vec<Value> = get_array(&user_state, "dirty")
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| get_str(entry, "path").map(text))
                    .collect()
            })
            .unwrap_or_default();
        return Ok(object(vec![
            ("dry_run", boolean(true)),
            ("would_do", array(actions)),
            ("preserved", array(preserved)),
            ("user_checkout_untouched", boolean(true)),
            ("user_checkout_dirty", array(dirty)),
        ]));
    }

    let mut done: Vec<Value> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();
    let mut failed_worktree_branches: HashSet<String> = HashSet::new();
    let mut branch_of: HashMap<String, String> = HashMap::new();
    if let (Some(worktree), Some(branch)) =
        (get_str(&journal, "worktree"), get_str(&journal, "branch"))
    {
        branch_of.insert(worktree.to_string(), branch.to_string());
    }
    for worker in get_array(&journal, "workers").into_iter().flatten() {
        if let (Some(worktree), Some(branch)) =
            (get_str(worker, "worktree"), get_str(worker, "branch"))
        {
            branch_of.insert(worktree.to_string(), branch.to_string());
        }
    }
    let run_id = get_str(&journal, "run_id").unwrap_or("").to_string();

    for mut action in actions {
        let action_name = get_str(&action, "action").unwrap_or("").to_string();
        if action_name == "git branch -d" {
            let branch = get_str(&action, "branch").unwrap_or("").to_string();
            if failed_worktree_branches.contains(&branch) {
                if let Some(map) = action.as_object_mut() {
                    map.insert("rc".to_string(), Value::from(1));
                    map.insert(
                        "stderr".to_string(),
                        text("kept: its worktree could not be removed"),
                    );
                }
                failed.push(action);
                continue;
            }
        }
        let outcome = if action_name == "git worktree remove" {
            let path = get_str(&action, "path").unwrap_or("");
            Outcome::from_cmd(task_protocol::git(&root, &["worktree", "remove", path]))
        } else if action_name == "remove clone" {
            let path = get_str(&action, "path").unwrap_or("");
            match fs::remove_dir_all(path) {
                Ok(()) => {
                    if let Some(clones) = get(&journal, "owned")
                        .and_then(|owned| get_array(owned, "clones"))
                        .cloned()
                    {
                        let remaining: Vec<Value> = clones
                            .into_iter()
                            .filter(|clone| clone.as_str() != Some(path))
                            .collect();
                        if let Some(map) = journal.as_object_mut()
                            && let Some(Value::Object(owned)) = map.get_mut("owned")
                        {
                            owned.insert("clones".to_string(), array(remaining));
                        }
                    }
                    Outcome {
                        rc: Some(0),
                        stderr: String::new(),
                        error: None,
                    }
                }
                Err(error) => Outcome {
                    rc: Some(1),
                    stderr: error.to_string(),
                    error: None,
                },
            }
        } else {
            let branch = get_str(&action, "branch").unwrap_or("");
            let tip = task_protocol::git(
                &root,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ],
            );
            let tip_text = task_protocol::py_strip(&tip.stdout).to_string();
            let target = if tip_text.is_empty() {
                branch.to_string()
            } else {
                tip_text.clone()
            };
            let branch_base = branch_base(&root, &journal, branch);
            let ahead = task_protocol::git(
                &root,
                &[
                    "rev-list",
                    "--count",
                    &format!("{}..{target}", branch_base.as_deref().unwrap_or("None")),
                ],
            );
            if ahead.rc == Some(0)
                && task_protocol::py_strip(&ahead.stdout) == "0"
                && tip.rc == Some(0)
            {
                Outcome::from_cmd(task_protocol::git(
                    &root,
                    &[
                        "update-ref",
                        "-d",
                        &format!("refs/heads/{branch}"),
                        &tip_text,
                    ],
                ))
            } else {
                Outcome {
                    rc: Some(1),
                    stderr: "branch gained commits; kept".to_string(),
                    error: None,
                }
            }
        };
        if let Some(map) = action.as_object_mut() {
            map.insert("rc".to_string(), opt_i32(outcome.rc));
            map.insert(
                "stderr".to_string(),
                text(take300(if !outcome.stderr.is_empty() {
                    task_protocol::py_strip(&outcome.stderr)
                } else {
                    task_protocol::py_strip(outcome.error.as_deref().unwrap_or(""))
                })),
            );
        }
        let success = outcome.rc == Some(0);
        if success {
            done.push(action.clone());
        } else {
            failed.push(action.clone());
        }
        if action_name == "git worktree remove" {
            let path = get_str(&action, "path").unwrap_or("");
            if !success {
                if let Some(branch) = branch_of.get(path) {
                    failed_worktree_branches.insert(branch.clone());
                }
            } else if let Some(map) = journal.as_object_mut()
                && let Some(Value::Object(owned)) = map.get_mut("owned")
                && let Some(Value::Array(worktrees)) = owned.get_mut("worktrees")
            {
                worktrees.retain(|worktree| worktree.as_str() != Some(path));
            }
        }
        if action_name == "git branch -d" && success {
            let branch = get_str(&action, "branch").unwrap_or("");
            if let Some(map) = journal.as_object_mut()
                && let Some(Value::Object(owned)) = map.get_mut("owned")
                && let Some(Value::Array(branches)) = owned.get_mut("branches")
            {
                branches.retain(|item| item.as_str() != Some(branch));
            }
        }
    }

    let complete = preserved.is_empty() && failed.is_empty();
    let released = if complete || failed.is_empty() {
        release_repo_lock(&root, &run_id)
    } else {
        false
    };
    let status = if complete {
        "rolled-back"
    } else if failed.is_empty() {
        "rolled-back-partial"
    } else {
        "rollback-failed"
    };
    if let Some(map) = journal.as_object_mut() {
        map.insert("status".to_string(), text(status));
        if let Some(Value::Array(notes)) = map.get_mut("notes") {
            notes.push(object(vec![
                ("at", text(task_protocol::now())),
                ("rollback", array(done.clone())),
                ("failed", array(failed.clone())),
                ("preserved", array(preserved.clone())),
            ]));
        }
    }
    save_journal(&run_dir, &mut journal)?;
    Ok(object(vec![
        ("dry_run", boolean(false)),
        ("done", array(done)),
        ("failed", array(failed)),
        ("preserved", array(preserved)),
        ("status", text(status)),
        ("lock_released", boolean(released)),
        ("user_checkout_untouched", boolean(true)),
    ]))
}

fn opt_i32(value: Option<i32>) -> Value {
    match value {
        Some(value) => Value::from(value),
        None => Value::Null,
    }
}

fn take300(value: &str) -> String {
    value.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_rollback_refuses_an_unknown_run() {
        let error = cmd_rollback("unknown/run", false).expect_err("refused");
        assert!(error.message().starts_with("unknown run:"));
        assert!(error.message().contains("run start"));
    }
}
