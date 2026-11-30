//! `ds-skills depup ...`: command line surface and dispatch.
//!
//! The arguments are parsed by [`crate::pyargparse`], which reproduces the
//! `argparse` parser `depup.py` builds, so every usage line, error message,
//! help body and exit code matches the Python helper byte for byte.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Map, Value};

use crate::pyargparse::{self, Matches, Outcome};
use crate::task_protocol::{self, Refusal};

use super::classify::classify;
use super::host::RealHost;
use super::inventory::inventory;
use super::outdated::{outdated, outdated_classified};
use super::preflight::{capabilities, preflight};
use super::report::{build_report, render_summary};
use super::rollback::cmd_rollback;
use super::runcmds::{
    run_finish, run_list, run_start, run_status, run_step, run_worker, run_worktree,
};
use super::state::{load_journal, run_dir_for};
use super::tasks::{
    planning_prepare, planning_record, planning_unavailable, review_prepare, review_record,
    review_unavailable,
};
use super::util::{abspath, expanduser, json_indent_newline, object, path_string, text};

/// Run `depup` with the arguments that follow the subcommand.
pub fn run_argv(argv: &[String]) -> ExitCode {
    match pyargparse::parse(argv) {
        Outcome::Parsed(matches) => run(&matches),
        outcome => ExitCode::from(pyargparse::emit_failure(&outcome) as u8),
    }
}

enum DispatchError {
    Refusal(Refusal),
    Usage,
}

impl From<Refusal> for DispatchError {
    fn from(value: Refusal) -> Self {
        DispatchError::Refusal(value)
    }
}

/// Run one `depup` command and print its JSON result.
fn run(matches: &Matches) -> ExitCode {
    let host = RealHost;
    match dispatch(&host, matches) {
        Ok(value) => match task_protocol::emit(&value) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Err(DispatchError::Refusal(refusal)) => {
            let payload = object(vec![
                ("error", text(refusal.message())),
                ("refused", Value::Bool(true)),
            ]);
            let _ = task_protocol::emit(&payload);
            ExitCode::FAILURE
        }
        Err(DispatchError::Usage) => ExitCode::from(2),
    }
}

/// `depup.dispatch`: the parser index already identifies the command.
fn dispatch(host: &dyn super::host::Host, matches: &Matches) -> Result<Value, DispatchError> {
    let repo = || matches.get("repo");
    match matches.parser {
        1 => Ok(preflight(host, repo(), matches.flag("check_network"))?),
        2 => {
            let (root, _) = task_protocol::resolve_repo(repo())?;
            Ok(inventory(&root))
        }
        3 => {
            let (root, _) = task_protocol::resolve_repo(repo())?;
            let timeout = timeout_seconds(matches.get("timeout"));
            Ok(if matches.flag("classify") {
                outdated_classified(host, &root, timeout)
            } else {
                outdated(host, &root, timeout)
            })
        }
        4 => classify_command(matches.get("input").unwrap_or("")).map_err(DispatchError::from),
        5 => Ok(capabilities(host)),
        7 => Ok(run_start(
            repo(),
            matches.get("mode").unwrap_or("plan"),
            matches.get("run_id"),
        )?),
        8 => Ok(run_step(
            matches.positional("run").unwrap_or(""),
            matches.get("id").unwrap_or(""),
            matches.get("status").unwrap_or(""),
            matches.get("title"),
            matches.flag("dangerous"),
            &matches.all("evidence"),
            matches.get("note"),
            matches.flag("force"),
        )?),
        9 => Ok(run_status(matches.positional("run"), repo())?),
        10 => Ok(run_list(repo())?),
        11 => Ok(run_worktree(
            matches.positional("run").unwrap_or(""),
            matches.get("base"),
            matches.get("isolation").unwrap_or("worktree"),
            matches.get("base_source").unwrap_or("upstream"),
        )?),
        12 => Ok(run_worker(
            matches.positional("run").unwrap_or(""),
            matches.get("domain").unwrap_or(""),
            matches.get("base"),
        )?),
        13 => Ok(run_finish(
            matches.positional("run").unwrap_or(""),
            matches.get("status"),
        )?),
        14 => Ok(review_prepare(
            matches.positional("run").unwrap_or(""),
            matches.get("kind").unwrap_or(""),
            matches.get("subject"),
            matches.flag("required"),
            matches.get("context"),
            matches.flag("rerun"),
        )?),
        15 => Ok(review_record(
            matches.positional("run").unwrap_or(""),
            matches.get("review_id").unwrap_or(""),
            matches.get("output").unwrap_or(""),
            matches.get("reviewer").unwrap_or(""),
        )?),
        16 => Ok(review_unavailable(
            matches.positional("run").unwrap_or(""),
            matches.get("review_id").unwrap_or(""),
            matches.get("reason").unwrap_or(""),
        )?),
        17 => Ok(planning_prepare(
            matches.positional("run").unwrap_or(""),
            matches.get("kind").unwrap_or("plan"),
            matches.get("subject"),
            matches.get("context").unwrap_or(""),
            matches.flag("rerun"),
        )?),
        18 => Ok(planning_record(
            matches.positional("run").unwrap_or(""),
            matches.get("plan_id").unwrap_or(""),
            matches.get("output").unwrap_or(""),
            matches.get("planner").unwrap_or(""),
        )?),
        19 => Ok(planning_unavailable(
            matches.positional("run").unwrap_or(""),
            matches.get("plan_id").unwrap_or(""),
            matches.get("reason").unwrap_or(""),
        )?),
        20 => Ok(cmd_rollback(
            matches.positional("run").unwrap_or(""),
            matches.flag("apply"),
        )?),
        21 => report_command(
            matches.positional("run").unwrap_or(""),
            matches.get("input"),
            matches.get("copy_to"),
        )
        .map_err(DispatchError::from),
        _ => Err(DispatchError::Usage),
    }
}

/// `--timeout` is Python `int()`; the parser already rejected anything else.
fn timeout_seconds(value: Option<&str>) -> i64 {
    value.and_then(super::util::py_int_i64).unwrap_or(180)
}

fn classify_command(input: &str) -> Result<Value, Refusal> {
    let text = if input == "-" {
        let mut buffer = String::new();
        io::stdin()
            .read_to_string(&mut buffer)
            .map_err(|error| Refusal::new(error.to_string()))?;
        Some(buffer)
    } else {
        task_protocol::read_text(Path::new(input))
    };
    let body = match text {
        Some(value) if !value.is_empty() => value,
        _ => "[]".to_string(),
    };
    let data = crate::pyjson::loads(&body).map_err(|serde_message| {
        Refusal::new(format!(
            "input is not JSON: {}",
            task_protocol::json_error_message(&body).unwrap_or(serde_message)
        ))
    })?;
    let records = match &data {
        Value::Object(map) => map
            .get("records")
            .cloned()
            .unwrap_or(Value::Array(Vec::new())),
        other => other.clone(),
    };
    let records: Vec<Value> = match records {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    Ok(classify(&records))
}

fn report_command(run: &str, input: Option<&str>, copy_to: Option<&str>) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let journal = load_journal(&run_dir)?;
    let mut supplied: Map<String, Value> = Map::new();
    if let Some(input) = input {
        let text = if input == "-" {
            let mut buffer = String::new();
            io::stdin()
                .read_to_string(&mut buffer)
                .map_err(|error| Refusal::new(error.to_string()))?;
            Some(buffer)
        } else {
            task_protocol::read_text(Path::new(input))
        };
        let body = match text {
            Some(value) if !value.is_empty() => value,
            _ => "{}".to_string(),
        };
        let parsed = crate::pyjson::loads(&body).map_err(|serde_message| {
            Refusal::new(format!(
                "report input is not JSON: {}",
                task_protocol::json_error_message(&body).unwrap_or(serde_message)
            ))
        })?;
        let Value::Object(map) = parsed else {
            return Err(Refusal::new(
                "report input must be a JSON object".to_string(),
            ));
        };
        supplied = map;
    }
    let report = task_protocol::redact_output(&build_report(&run_dir, &journal, &supplied));
    let report_path = run_dir.join("report.json");
    task_protocol::atomic_write(&report_path, &json_indent_newline(&report))
        .map_err(|error| Refusal::new(error.to_string()))?;
    let summary_path = run_dir.join("summary.md");
    task_protocol::atomic_write(&summary_path, &render_summary(&report))
        .map_err(|error| Refusal::new(error.to_string()))?;
    let status = report.get("status").cloned().unwrap_or(Value::Null);
    let corrections = report
        .get("status_corrections")
        .cloned()
        .unwrap_or(Value::Array(Vec::new()));
    let mut out = Map::new();
    out.insert("status".to_string(), status);
    out.insert("corrections".to_string(), corrections);
    out.insert("report".to_string(), text(path_string(&report_path)));
    out.insert("summary".to_string(), text(path_string(&summary_path)));
    if let Some(target) = copy_to.filter(|value| !value.is_empty()) {
        let repo_root = PathBuf::from(
            journal
                .get("repo_root")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        out.insert(
            "copied_to".to_string(),
            text(copy_evidence(&run_dir, target, &repo_root)?),
        );
    }
    Ok(Value::Object(out))
}

fn copy_evidence(run_dir: &Path, target: &str, repo_root: &Path) -> Result<String, Refusal> {
    let target = abspath(&expanduser(target));
    if task_protocol::within(repo_root, &target) || task_protocol::within(run_dir, &target) {
        return Err(Refusal::new(
            "evidence copy target must be outside the repository and the run directory".to_string(),
        ));
    }
    std::fs::create_dir_all(&target).map_err(|error| Refusal::new(error.to_string()))?;
    for name in ["report.json", "summary.md"] {
        std::fs::copy(run_dir.join(name), target.join(name))
            .map_err(|error| Refusal::new(error.to_string()))?;
    }
    let logs = run_dir.join("logs");
    if logs.is_dir() {
        copy_tree(&logs, &target.join("logs"))?;
    }
    Ok(path_string(&target))
}

fn copy_tree(source: &Path, target: &Path) -> Result<(), Refusal> {
    std::fs::create_dir_all(target).map_err(|error| Refusal::new(error.to_string()))?;
    let entries = std::fs::read_dir(source).map_err(|error| Refusal::new(error.to_string()))?;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = target.join(entry.file_name());
        let metadata =
            std::fs::symlink_metadata(&from).map_err(|error| Refusal::new(error.to_string()))?;
        if metadata.file_type().is_symlink() {
            let link =
                std::fs::read_link(&from).map_err(|error| Refusal::new(error.to_string()))?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&link, &to)
                .map_err(|error| Refusal::new(error.to_string()))?;
            #[cfg(not(unix))]
            {
                let _ = link;
                std::fs::copy(&from, &to).map_err(|error| Refusal::new(error.to_string()))?;
            }
        } else if metadata.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|error| Refusal::new(error.to_string()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    fn same_code(left: ExitCode, right: ExitCode) -> bool {
        format!("{left:?}") == format!("{right:?}")
    }

    #[test]
    fn run_argv_exits_two_for_usage_errors() {
        assert!(same_code(run_argv(&args(&["bogus"])), ExitCode::from(2)));
    }

    #[test]
    fn run_argv_exits_one_for_an_unknown_run() {
        assert!(same_code(
            run_argv(&args(&["report", "unknown/run"])),
            ExitCode::FAILURE
        ));
    }

    #[test]
    fn copy_evidence_refuses_the_repo_and_the_run_directory() {
        let base = std::env::temp_dir().join(format!("depup-cli-{}", std::process::id()));
        let repo = base.join("repo");
        let run = repo.join("run");
        fs::create_dir_all(&run).expect("scratch run");
        assert!(copy_evidence(&run, &path_string(&repo.join("evidence")), &repo).is_err());
        assert!(copy_evidence(&run, &path_string(&run.join("evidence")), &repo).is_err());
        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn empty_copy_to_flag_does_not_copy_evidence() {
        let repo = std::env::temp_dir().join(format!("depup-cli-{}", std::process::id()));
        let run = crate::depup::state::repo_state_dir(&repo).join("run");
        fs::create_dir_all(&run).expect("run");
        fs::write(run.join("journal.json"), "{}").expect("journal");
        let out = report_command(&path_string(&run), None, Some("")).expect("report");
        assert!(out.get("copied_to").is_none());
        let _ = fs::remove_dir_all(crate::depup::state::repo_state_dir(&repo));
    }
}
