//! Report assembly and summary rendering.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use serde_json::{Map, Value};

use crate::task_protocol::{self, Refusal};

use super::constants::{REPORT_STATUSES, REQUIRED_PASS_STEPS, SCHEMA_VERSION};
use super::util::{
    array, boolean, get, get_array, get_str, json_compact, object, opt_value, path_string,
    py_display, py_repr_value, text, truthy,
};

/// Clean owned worktree HEAD.
pub fn candidate_head(journal: &Value) -> Option<String> {
    let worktree = get_str(journal, "worktree").filter(|value| !value.is_empty())?;
    if !Path::new(worktree).is_dir() {
        return None;
    }
    let state = task_protocol::git_state(Path::new(worktree));
    let clean = get(&state, "clean").is_some_and(truthy);
    let operations = get_array(&state, "operation_in_progress")
        .map(Vec::len)
        .unwrap_or(0);
    if clean && operations == 0 {
        get_str(&state, "head").map(ToString::to_string)
    } else {
        None
    }
}

/// A run-local receipt bound to this exact candidate.
#[allow(clippy::too_many_arguments)]
pub fn bound_evidence(
    run_dir: &Path,
    reference: Option<&str>,
    run_id: &str,
    candidate: &str,
    kind: &str,
    subject: &str,
    result: Option<&str>,
    expected_artifact: Option<&str>,
) -> bool {
    if !task_protocol::evidence_artifact(run_dir, reference) {
        return false;
    }
    let reference = reference.expect("checked above");
    let path = resolve_run_path(run_dir, reference);
    let (data, error) = task_protocol::read_json(&path);
    if error.is_some() {
        return false;
    }
    let Some(data) = data.filter(Value::is_object) else {
        return false;
    };
    let artifact = get_str(&data, "artifact");
    if !task_protocol::evidence_artifact(run_dir, artifact) {
        return false;
    }
    let artifact_path = resolve_run_path(run_dir, artifact.expect("checked above"));
    if let Some(expected) = expected_artifact {
        let expected_path = resolve_run_path(run_dir, expected);
        if task_protocol::realpath(&artifact_path) != task_protocol::realpath(&expected_path) {
            return false;
        }
    }
    let candidate_matches = get_str(&data, "candidate_head") == Some(candidate);
    let reviewer =
        get_str(&data, "reviewer").is_some_and(|value| !task_protocol::py_strip(value).is_empty());
    let result_matches = result.is_none_or(|expected| get_str(&data, "result") == Some(expected));
    let artifact_sha = get(&data, "artifact_sha256")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    get_str(&data, "run_id") == Some(run_id)
        && candidate_matches
        && get_str(&data, "kind") == Some(kind)
        && get_str(&data, "subject") == Some(subject)
        && result_matches
        && reviewer
        && artifact_sha == task_protocol::file_sha256(&artifact_path)
}

fn resolve_run_path(run_dir: &Path, reference: &str) -> std::path::PathBuf {
    let expanded = task_protocol::expanduser(reference);
    if expanded.is_absolute() {
        expanded
    } else {
        run_dir.join(expanded)
    }
}

/// A structured safe-to-repeat analysis.
pub fn safe_repeat_evidence(
    run_dir: &Path,
    journal: &Value,
    step_id: &str,
    references: &[String],
) -> bool {
    let Some(worktree) = get_str(journal, "worktree").filter(|value| !value.is_empty()) else {
        return false;
    };
    if !Path::new(worktree).is_dir() {
        return false;
    }
    let state = task_protocol::git_state(Path::new(worktree));
    let head = get_str(&state, "head").unwrap_or("");
    if !get(&state, "clean").is_some_and(truthy)
        || get_array(&state, "operation_in_progress").is_some_and(|items| !items.is_empty())
        || head.is_empty()
    {
        return false;
    }
    for reference in references {
        if !task_protocol::evidence_artifact(run_dir, Some(reference)) {
            continue;
        }
        let path = resolve_run_path(run_dir, reference);
        let (data, error) = task_protocol::read_json(&path);
        if error.is_some() {
            continue;
        }
        let Some(data) = data.filter(Value::is_object) else {
            continue;
        };
        let preconditions = get_array(&data, "preconditions")
            .map(|items| {
                items.iter().any(|item| {
                    item.as_str()
                        .is_some_and(|value| !task_protocol::py_strip(value).is_empty())
                })
            })
            .unwrap_or(false);
        if get_str(&data, "step_id") == Some(step_id)
            && get_str(&data, "decision") == Some("safe-to-repeat")
            && get_str(&data, "candidate_head") == Some(head)
            && get_str(&data, "reason")
                .is_some_and(|value| !task_protocol::py_strip(value).is_empty())
            && preconditions
            && get_str(&data, "recovery")
                .is_some_and(|value| !task_protocol::py_strip(value).is_empty())
        {
            return true;
        }
    }
    false
}

/// `depup.run_review_entries`.
pub fn run_review_entries(run_dir: &Path) -> Vec<Value> {
    entries_under(&run_dir.join("reviews"))
}

pub fn planning_entries(run_dir: &Path) -> Vec<Value> {
    entries_under(&run_dir.join("plans"))
}

fn entries_under(base: &Path) -> Vec<Value> {
    let mut entries: Vec<Value> = Vec::new();
    if !base.is_dir() {
        return entries;
    }
    let mut names: Vec<String> = fs::read_dir(base)
        .map(|read| {
            read.flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    for name in names {
        let (entry, error) = task_protocol::read_json(&base.join(name).join("entry.json"));
        if error.is_none()
            && let Some(entry) = entry.filter(Value::is_object)
        {
            entries.push(entry);
        }
    }
    entries
}

fn report_items(report: &Map<String, Value>, key: &str) -> Vec<Value> {
    report
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn upsert(list: &mut Vec<(String, Value)>, key: String, value: Value) {
    if let Some(slot) = list.iter_mut().find(|(existing, _)| *existing == key) {
        slot.1 = value;
    } else {
        list.push((key, value));
    }
}

fn review_key(review: &Value, index: usize) -> String {
    match get_str(review, "id") {
        Some(id) if !id.is_empty() => format!("id:{id}"),
        _ => format!("obj:{index}"),
    }
}

pub fn build_report(run_dir: &Path, journal: &Value, supplied: &Map<String, Value>) -> Value {
    let run_id = get_str(journal, "run_id").unwrap_or("");
    let mode = get_str(journal, "mode").unwrap_or("");
    let repo_root = get_str(journal, "repo_root").unwrap_or("");
    let planning: Vec<Value> = planning_entries(run_dir)
        .into_iter()
        .map(|entry| {
            let mut filtered = Map::new();
            for key in [
                "id",
                "kind",
                "subject",
                "status",
                "head",
                "target",
                "tree_changed",
                "planner",
                "reason",
                "summary",
                "counts",
                "result",
                "evidence",
            ] {
                if let Some(value) = entry.get(key)
                    && !value.is_null()
                {
                    filtered.insert(key.to_string(), value.clone());
                }
            }
            Value::Object(filtered)
        })
        .collect();

    let mut report = Map::new();
    report.insert("schema".to_string(), Value::from(SCHEMA_VERSION));
    report.insert("generated".to_string(), text(task_protocol::now()));
    report.insert("run_id".to_string(), text(run_id));
    report.insert("mode".to_string(), text(mode));
    report.insert("repo_root".to_string(), text(repo_root));
    report.insert(
        "base_commit".to_string(),
        opt_value(get(journal, "base_commit")),
    );
    report.insert(
        "worktree_base".to_string(),
        opt_value(get(journal, "worktree_base")),
    );
    report.insert(
        "base_source".to_string(),
        opt_value(get(journal, "base_source")),
    );
    report.insert("branch".to_string(), opt_value(get(journal, "branch")));
    report.insert(
        "candidate_commit".to_string(),
        opt_text_option(candidate_head(journal)),
    );
    report.insert("worktree".to_string(), opt_value(get(journal, "worktree")));
    report.insert(
        "status".to_string(),
        text(if mode == "plan" { "PLAN" } else { "PARTIAL" }),
    );
    for key in [
        "upgrades",
        "migrations",
        "files_changed",
        "scripts_executed",
        "risks",
        "security",
        "verification",
        "skipped_checks",
        "links",
        "reviews",
        "remaining_actions",
    ] {
        report.insert(key.to_string(), array(Vec::new()));
    }
    report.insert("capabilities".to_string(), Value::Object(Map::new()));
    report.insert(
        "rollback".to_string(),
        object(vec![
            (
                "run_ref",
                text(format!(
                    "{}/{}",
                    get_str(journal, "repo_key").unwrap_or(""),
                    run_id
                )),
            ),
            ("user_checkout_untouched", boolean(true)),
        ]),
    );
    report.insert(
        "steps".to_string(),
        match get(journal, "steps") {
            Some(value) => value.clone(),
            None => array(Vec::new()),
        },
    );
    report.insert("planning".to_string(), array(planning.clone()));

    let protected = [
        "schema",
        "generated",
        "steps",
        "run_id",
        "repo_root",
        "mode",
        "base_commit",
        "worktree_base",
        "base_source",
        "branch",
        "worktree",
        "candidate_commit",
        "rollback",
        "status_corrections",
        "planning",
    ];
    for (key, value) in supplied {
        if !protected.contains(&key.as_str()) {
            report.insert(key.clone(), value.clone());
        }
    }

    let candidate = report
        .get("candidate_commit")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let mut all_reviews: Vec<(String, Value)> = Vec::new();
    for (index, review) in report_items(&report, "reviews").iter().enumerate() {
        upsert(&mut all_reviews, review_key(review, index), review.clone());
    }
    let disk_reviews = run_review_entries(run_dir);
    for entry in &disk_reviews {
        let matches = candidate
            .as_deref()
            .is_some_and(|candidate| get_str(entry, "candidate_head") == Some(candidate));
        if matches {
            let key = match get_str(entry, "id") {
                Some(id) if !id.is_empty() => format!("id:{id}"),
                _ => "obj:None".to_string(),
            };
            upsert(&mut all_reviews, key, entry.clone());
        }
    }
    report.insert(
        "reviews".to_string(),
        array(all_reviews.iter().map(|(_, value)| value.clone()).collect()),
    );

    let mut corrections: Vec<Value> = Vec::new();
    let planning_changed = planning.iter().any(|entry| {
        get(entry, "tree_changed").is_some_and(truthy)
            && get_str(entry, "target") == Some(repo_root)
    });
    if planning_changed {
        if let Some(Value::Object(map)) = report.get_mut("rollback")
            && let Some(untouched) = map.get_mut("user_checkout_untouched")
        {
            *untouched = boolean(false);
        }
        corrections.push(text(
            "the user checkout changed during a planning task; inspect it (not attributed to the upgrade)",
        ));
    }

    let status_value = report.get("status").cloned().unwrap_or(Value::Null);
    let mut status_text = status_value.as_str().unwrap_or("").to_string();
    if !REPORT_STATUSES.contains(&status_text.as_str()) {
        corrections.push(text(format!(
            "status {} invalid; set to PARTIAL",
            py_repr_value(&status_value)
        )));
        status_text = "PARTIAL".to_string();
    }
    if mode == "plan" && !matches!(status_text.as_str(), "PLAN" | "BLOCKED") {
        corrections.push(text(format!(
            "plan runs cannot report {status_text}; set to PLAN"
        )));
        status_text = "PLAN".to_string();
    }
    if status_text == "PASS" {
        let checks = report
            .get("verification")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let failing: Vec<&Value> = checks
            .iter()
            .filter(|check| !check.is_object() || get_str(check, "result") != Some("pass"))
            .collect();
        let missing_evidence: Vec<&Value> = checks
            .iter()
            .filter(|check| {
                if !check.is_object() {
                    return true;
                }
                let command = get_str(check, "command");
                let log = get_str(check, "log");
                !command.is_some_and(|value| !task_protocol::py_strip(value).is_empty())
                    || !task_protocol::evidence_artifact(run_dir, log)
                    || candidate.is_none()
                    || candidate.as_deref().is_none_or(|candidate| {
                        !bound_evidence(
                            run_dir,
                            get_str(check, "evidence"),
                            run_id,
                            candidate,
                            "verification",
                            command.unwrap_or(""),
                            get_str(check, "result"),
                            log,
                        )
                    })
            })
            .collect();
        let steps = get_array(journal, "steps").cloned().unwrap_or_default();
        let open_steps: Vec<String> = steps
            .iter()
            .filter(|step| {
                matches!(
                    get_str(step, "status"),
                    Some("pending") | Some("running") | Some("failed") | Some("blocked")
                )
            })
            .filter_map(|step| get_str(step, "id").map(ToString::to_string))
            .collect();
        let done_steps: HashSet<String> = steps
            .iter()
            .filter(|step| get_str(step, "status") == Some("done"))
            .filter_map(|step| get_str(step, "id").map(ToString::to_string))
            .collect();
        let missing_steps: Vec<&str> = REQUIRED_PASS_STEPS
            .iter()
            .copied()
            .filter(|step| !done_steps.contains(*step))
            .collect();

        if checks.is_empty() {
            corrections.push(text(
                "PASS requires recorded verification results; downgraded to PARTIAL",
            ));
            status_text = "PARTIAL".to_string();
        }
        if !failing.is_empty() {
            corrections.push(text(format!(
                "PASS requires every verification result == \"pass\" ({} not); downgraded to PARTIAL",
                failing.len()
            )));
            status_text = "PARTIAL".to_string();
        }
        if !missing_evidence.is_empty() {
            corrections.push(text(format!(
                "PASS requires each verification to name its command and a nonempty log inside the run directory ({} missing); downgraded to PARTIAL",
                missing_evidence.len()
            )));
            status_text = "PARTIAL".to_string();
        }
        if !open_steps.is_empty() {
            corrections.push(text(format!(
                "PASS requires no open steps ({}); downgraded to PARTIAL",
                open_steps.join(", ")
            )));
            status_text = "PARTIAL".to_string();
        }
        if !missing_steps.is_empty() {
            corrections.push(text(format!(
                "PASS requires completed journal steps {}; downgraded to PARTIAL",
                missing_steps.join(", ")
            )));
            status_text = "PARTIAL".to_string();
        }

        let risks = report_items(&report, "risks");
        let high_risks: Vec<&Value> = risks
            .iter()
            .filter(|risk| matches!(get_str(risk, "severity"), Some("high") | Some("critical")))
            .collect();
        let blocked_risks: Vec<&&Value> = high_risks
            .iter()
            .filter(|risk| get_str(risk, "disposition") == Some("blocked"))
            .collect();
        let incomplete_dossiers: Vec<&&Value> = high_risks
            .iter()
            .filter(|risk| {
                get_str(risk, "disposition") != Some("blocked")
                    && !complete_dossier(run_dir, run_id, candidate.as_deref(), risk)
            })
            .collect();
        let known_risk_names: HashSet<&str> = high_risks
            .iter()
            .filter_map(|risk| get_str(risk, "name"))
            .collect();
        let missing_dossiers: Vec<Value> = report_items(&report, "upgrades")
            .into_iter()
            .filter(|upgrade| {
                get_str(upgrade, "impact_tier") == Some("high")
                    && !known_risk_names.contains(get_str(upgrade, "name").unwrap_or(""))
            })
            .collect();
        let required_skips: Vec<Value> = report_items(&report, "skipped_checks")
            .into_iter()
            .filter(|check| get(check, "required").is_some_and(truthy))
            .collect();
        let held: Vec<Value> = report_items(&report, "upgrades")
            .into_iter()
            .filter(|upgrade| {
                matches!(
                    get_str(upgrade, "status"),
                    Some("held") | Some("blocked") | Some("failed")
                )
            })
            .collect();

        let mut required_pairs: BTreeSet<(String, String)> = BTreeSet::new();
        for review in all_reviews
            .iter()
            .map(|(_, value)| value)
            .chain(disk_reviews.iter())
        {
            if get(review, "required").is_some_and(truthy)
                && let (Some(kind), Some(subject)) =
                    (get_str(review, "kind"), get_str(review, "subject"))
            {
                required_pairs.insert((kind.to_string(), subject.to_string()));
            }
        }
        let passed_pairs: HashSet<(String, String)> = all_reviews
            .iter()
            .filter(|(_, review)| review_passed(run_dir, run_id, candidate.as_deref(), review))
            .filter_map(|(_, review)| {
                Some((
                    get_str(review, "kind")?.to_string(),
                    get_str(review, "subject")?.to_string(),
                ))
            })
            .collect();
        let unmet_reviews: Vec<&(String, String)> = required_pairs
            .iter()
            .filter(|pair| !passed_pairs.contains(*pair))
            .collect();
        let failed_reviews: Vec<&Value> = all_reviews
            .iter()
            .map(|(_, value)| value)
            .filter(|review| {
                candidate
                    .as_deref()
                    .is_some_and(|candidate| get_str(review, "candidate_head") == Some(candidate))
                    && (get_str(review, "verdict") == Some("fail")
                        || (get(review, "prior_failed").is_some_and(truthy)
                            && !review_passed(run_dir, run_id, candidate.as_deref(), review)))
            })
            .collect();

        let mut found: Vec<(usize, String)> = Vec::new();
        if !unmet_reviews.is_empty() {
            found.push((
                unmet_reviews.len(),
                "required review(s) not completed and passed for this candidate".to_string(),
            ));
        }
        if !failed_reviews.is_empty() {
            found.push((
                failed_reviews.len(),
                "review(s) of this candidate with unresolved Important findings".to_string(),
            ));
        }
        if !blocked_risks.is_empty() {
            found.push((blocked_risks.len(), "blocked high-risk item(s)".to_string()));
        }
        if !incomplete_dossiers.is_empty() {
            found.push((
                incomplete_dossiers.len(),
                "high-risk item(s) without complete research, controls and reviews".to_string(),
            ));
        }
        if !missing_dossiers.is_empty() {
            found.push((
                missing_dossiers.len(),
                "high-impact upgrade(s) without a matching complete risk dossier".to_string(),
            ));
        }
        if !required_skips.is_empty() {
            found.push((
                required_skips.len(),
                "skipped required check(s)".to_string(),
            ));
        }
        if !held.is_empty() {
            found.push((held.len(), "held/blocked/failed upgrade(s)".to_string()));
        }
        for (count, label) in found {
            corrections.push(text(format!(
                "PASS not allowed with {count} {label}; downgraded to PARTIAL"
            )));
            status_text = "PARTIAL".to_string();
        }
    }
    report.insert("status".to_string(), text(status_text));
    report.insert("status_corrections".to_string(), array(corrections));
    Value::Object(report)
}

fn opt_text_option(value: Option<String>) -> Value {
    match value {
        Some(value) => Value::String(value),
        None => Value::Null,
    }
}

fn complete_dossier(run_dir: &Path, run_id: &str, candidate: Option<&str>, risk: &Value) -> bool {
    let nonempty = |value: Option<&Value>| -> bool {
        value
            .and_then(Value::as_str)
            .is_some_and(|text| !task_protocol::py_strip(text).is_empty())
    };
    let mut receipts: Map<String, Value> = Map::new();
    if let (Some(Value::Array(reviews)), Some(candidate)) = (get(risk, "reviews"), candidate) {
        for review in reviews {
            if !review.is_object() || get_str(review, "status") != Some("pass") {
                continue;
            }
            let Some(review_type) = get_str(review, "type") else {
                continue;
            };
            if !matches!(review_type, "independent" | "security") {
                continue;
            }
            let kind = format!("{review_type}-review");
            if bound_evidence(
                run_dir,
                get_str(review, "evidence"),
                run_id,
                candidate,
                &kind,
                get_str(risk, "name").unwrap_or(""),
                Some("pass"),
                None,
            ) && let Some(evidence) = get_str(review, "evidence")
            {
                let path = resolve_run_path(run_dir, evidence);
                let (receipt, _) = task_protocol::read_json(&path);
                if let Some(receipt) = receipt.filter(Value::is_object) {
                    receipts.insert(review_type.to_string(), receipt);
                }
            }
        }
    }
    let independent = receipts.get("independent").cloned().unwrap_or(Value::Null);
    let security = receipts.get("security").cloned().unwrap_or(Value::Null);
    let distinct_ids = match (
        get_str(&independent, "reviewer_id"),
        get_str(&security, "reviewer_id"),
    ) {
        (Some(left), Some(right)) => {
            task_protocol::py_strip(left).to_lowercase()
                != task_protocol::py_strip(right).to_lowercase()
        }
        _ => true,
    };
    let distinct_bodies = match (
        get(&independent, "body_sha256"),
        get(&security, "body_sha256"),
    ) {
        (Some(left), Some(right)) if truthy(left) && truthy(right) => left != right,
        _ => true,
    };
    let distinct_reviews = get(&independent, "reviewer") != get(&security, "reviewer")
        && get(&independent, "artifact_sha256") != get(&security, "artifact_sha256")
        && distinct_ids
        && distinct_bodies;
    let has_source = get_array(risk, "sources").is_some_and(|sources| {
        sources.iter().any(|source| {
            source.is_object()
                && nonempty(get(source, "name"))
                && get_str(source, "url").is_some_and(|url| url.starts_with("https://"))
                && nonempty(get(source, "retrieved"))
        })
    });
    let alternatives = get_array(risk, "alternatives")
        .is_some_and(|items| items.iter().any(|option| nonempty(Some(option))));
    let controls = get_array(risk, "controls")
        .is_some_and(|items| items.iter().any(|control| nonempty(Some(control))));
    nonempty(get(risk, "name"))
        && get_str(risk, "disposition") == Some("proceed")
        && nonempty(get(risk, "analysis"))
        && nonempty(get(risk, "recovery"))
        && has_source
        && alternatives
        && controls
        && receipts.contains_key("independent")
        && receipts.contains_key("security")
        && distinct_reviews
}

fn review_passed(run_dir: &Path, run_id: &str, candidate: Option<&str>, entry: &Value) -> bool {
    let Some(candidate) = candidate else {
        return false;
    };
    get_str(entry, "status") == Some("completed")
        && get_str(entry, "verdict") == Some("pass")
        && get_str(entry, "candidate_head") == Some(candidate)
        && bound_evidence(
            run_dir,
            get_str(entry, "evidence"),
            run_id,
            candidate,
            &format!("{}-review", get_str(entry, "kind").unwrap_or("")),
            get_str(entry, "subject").unwrap_or(""),
            Some("pass"),
            None,
        )
}

/// `depup.render_summary`.
pub fn render_summary(report: &Value) -> String {
    let status = get_str(report, "status").unwrap_or("");
    let mut lines: Vec<String> = vec![
        format!("# Dependency upgrade: {status}"),
        String::new(),
        format!(
            "- Run: `{}` ({})",
            get(report, "rollback")
                .and_then(|rollback| get_str(rollback, "run_ref"))
                .unwrap_or(""),
            get_str(report, "mode").unwrap_or("")
        ),
        format!(
            "- Repo: `{}` @ `{}`",
            get_str(report, "repo_root").unwrap_or(""),
            take12(get_str(report, "base_commit").unwrap_or(""))
        ),
    ];
    let worktree_base = get_str(report, "worktree_base").unwrap_or("");
    if !worktree_base.is_empty() && Some(worktree_base) != get_str(report, "base_commit") {
        let source = get_str(report, "base_source")
            .filter(|value| !value.is_empty())
            .map(|value| format!(" ({value})"))
            .unwrap_or_default();
        lines.push(format!(
            "- Worktree base: `{}`{source}",
            take12(worktree_base)
        ));
    }
    if let Some(branch) = get_str(report, "branch")
        && !branch.is_empty()
    {
        lines.push(format!(
            "- Branch: `{branch}` (worktree `{}`)",
            display(get(report, "worktree"))
        ));
    }
    for note in get_array(report, "status_corrections")
        .into_iter()
        .flatten()
    {
        lines.push(format!("- Status corrected: {}", py_display(note)));
    }
    let upgrades = get_array(report, "upgrades").cloned().unwrap_or_default();
    if !upgrades.is_empty() {
        lines.push(String::new());
        lines.push("## Upgrades".to_string());
        lines.push(String::new());
        lines.push("| Package | From | To | Risk |".to_string());
        lines.push("| --- | --- | --- | --- |".to_string());
        for upgrade in upgrades {
            if upgrade.is_object() {
                lines.push(format!(
                    "| {} | {} | {} | {} |",
                    display(get(&upgrade, "name")),
                    display(get(&upgrade, "from")),
                    display(get(&upgrade, "to")),
                    get(&upgrade, "risk").map(py_display).unwrap_or_default(),
                ));
            }
        }
    }
    for (title, key) in [
        ("Migrations", "migrations"),
        ("Verification", "verification"),
        ("Security", "security"),
        ("Risks", "risks"),
        ("Skipped checks", "skipped_checks"),
        ("Remaining actions", "remaining_actions"),
        ("Sources", "links"),
    ] {
        let items = get_array(report, key).cloned().unwrap_or_default();
        if items.is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push(format!("## {title}"));
        lines.push(String::new());
        for item in items {
            if item.is_object() {
                let body = get(&item, "summary")
                    .filter(|value| truthy(value))
                    .or_else(|| get(&item, "name").filter(|value| truthy(value)))
                    .or_else(|| get(&item, "check").filter(|value| truthy(value)))
                    .map(py_display)
                    .unwrap_or_else(|| json_compact(&item));
                let extra = ["result", "severity", "url"]
                    .iter()
                    .filter_map(|key| get(&item, key))
                    .find(|value| truthy(value))
                    .map(py_display)
                    .unwrap_or_default();
                lines.push(format!(
                    "- {body}{}",
                    if extra.is_empty() {
                        String::new()
                    } else {
                        format!(" — {extra}")
                    }
                ));
            } else {
                lines.push(format!("- {}", py_display(&item)));
            }
        }
    }
    let plans: Vec<Value> = get_array(report, "planning")
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.is_object())
        .collect();
    if !plans.is_empty() {
        lines.push(String::new());
        lines.push("## Architecture and planning".to_string());
        lines.push(String::new());
        for plan in plans {
            let how = get(&plan, "planner")
                .filter(|value| truthy(value))
                .or_else(|| get(&plan, "reason").filter(|value| truthy(value)))
                .or_else(|| get(&plan, "status").filter(|value| truthy(value)))
                .map(py_display)
                .unwrap_or_default();
            lines.push(format!(
                "- {} {}: {} — {how}",
                display(get(&plan, "kind")),
                display(get(&plan, "subject")),
                display(get(&plan, "status")),
            ));
        }
    }
    let reviews: Vec<Value> = get_array(report, "reviews")
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry.is_object())
        .collect();
    if !reviews.is_empty() {
        lines.push(String::new());
        lines.push("## Reviews".to_string());
        lines.push(String::new());
        for review in reviews {
            let how = get(&review, "reviewer")
                .filter(|value| truthy(value))
                .or_else(|| get(&review, "reason").filter(|value| truthy(value)))
                .or_else(|| get(&review, "status").filter(|value| truthy(value)))
                .map(py_display)
                .unwrap_or_default();
            lines.push(format!(
                "- {} {}{}: {} {} — {how}",
                display(get(&review, "kind")),
                display(get(&review, "subject")),
                if get(&review, "required").is_some_and(truthy) {
                    " (required)"
                } else {
                    ""
                },
                display(get(&review, "status")),
                get(&review, "verdict")
                    .filter(|value| truthy(value))
                    .map(py_display)
                    .unwrap_or_default(),
            ));
        }
    }
    if let Some(delivery) = get(report, "delivery").filter(|value| value.is_object())
        && !delivery.as_object().is_some_and(Map::is_empty)
    {
        lines.push(String::new());
        lines.push("## Delivery".to_string());
        lines.push(String::new());
        for key in ["mode", "pushed", "pr", "checks", "merged", "reason"] {
            if let Some(value) = get(delivery, key)
                && !matches!(value, Value::Null)
                && value.as_str() != Some("")
            {
                lines.push(format!("- {key}: {}", py_display(value)));
            }
        }
    }
    lines.push(String::new());
    lines.push(format!(
        "Rollback: `ds-skills depup rollback {}` (dry run first). The original checkout was not modified.",
        get(report, "rollback")
            .and_then(|rollback| get_str(rollback, "run_ref"))
            .unwrap_or("")
    ));
    lines.push(String::new());
    lines.join("\n")
}

fn take12(value: &str) -> String {
    value.chars().take(12).collect()
}

fn display(value: Option<&Value>) -> String {
    match value {
        Some(value) => py_display(value),
        None => "None".to_string(),
    }
}

pub fn report_text(report: &Value) -> String {
    super::util::json_indent_newline(report)
}

/// Refusal helper for report callers.
pub fn report_refusal(message: impl Into<String>) -> Refusal {
    Refusal::new(message)
}

/// `path_string` for the run directory.
pub fn run_dir_text(run_dir: &Path) -> String {
    path_string(run_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn build_report_and_summary_keep_the_run_identity() {
        let base = std::env::temp_dir().join(format!("depup-report-{}", std::process::id()));
        fs::create_dir_all(&base).expect("scratch run");
        let journal = object(vec![
            ("schema", Value::from(1)),
            ("run_id", text("RUN1")),
            ("mode", text("plan")),
            ("repo_root", text("/repo")),
            ("repo_key", text("demo")),
        ]);
        let report = build_report(&base, &journal, &Map::new());
        assert_eq!(get_str(&report, "status"), Some("PLAN"));
        assert_eq!(get_str(&report, "run_id"), Some("RUN1"));
        assert_eq!(get_str(&report, "candidate_commit"), None);
        assert!(get_array(&report, "steps").is_some_and(Vec::is_empty));

        let summary = render_summary(&report);
        assert!(summary.starts_with("# Dependency upgrade: PLAN"));
        assert!(summary.contains("`demo/RUN1`"));
        fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn render_summary_skips_null_and_empty_optional_fields() {
        let item = object(vec![
            ("summary", Value::Null),
            ("name", text("")),
            ("kind", text("review")),
            ("subject", text("deps")),
            ("status", text("done")),
            ("reviewer", text("")),
            ("verdict", Value::Null),
        ]);
        let report = object(vec![
            ("risks", array(vec![item.clone()])),
            ("reviews", array(vec![item])),
        ]);
        let summary = render_summary(&report);
        assert!(summary.contains("\"summary\": null"));
        assert!(!summary.contains("None"));
    }
}
