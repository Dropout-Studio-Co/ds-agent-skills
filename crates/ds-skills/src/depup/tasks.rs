//! Fresh-context review and planning prepare/record/unavailable commands.

use std::path::Path;

use serde_json::{Map, Value};

use crate::task_protocol::{self, DiffBundle, KINDS, PLAN_KINDS, Refusal};

use super::report::candidate_head;
use super::state::{SAFE_TASK_ID, load_journal, run_dir_for};
use super::util::{
    array, boolean, get, get_array, get_str, json_indent_newline, object, opt_text, opt_value,
    path_string, relpath, sha256_text, splitext_extension, text, truthy,
};

fn write_redacted(path: &Path, value: &Value) -> Result<(), Refusal> {
    task_protocol::atomic_write(
        path,
        &json_indent_newline(&task_protocol::redact_output(value)),
    )
    .map_err(|error| Refusal::new(error.to_string()))
}

fn write_inputs(
    worktree: &Path,
    base: &str,
    review_dir: &Path,
    candidate: &str,
) -> Result<DiffBundle, Refusal> {
    task_protocol::write_diff_bundle(worktree, base, review_dir, Some(candidate), false)
}

fn kinds_message(kinds: &[(&str, &str)]) -> String {
    kinds
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn kind_is_known(kinds: &[(&str, &str)], kind: &str) -> bool {
    kinds.iter().any(|(name, _)| *name == kind)
}

fn review_target(
    kind: &str,
    subject_arg: Option<&str>,
    journal: &Value,
) -> Result<(String, String, String), Refusal> {
    if !kind_is_known(KINDS, kind) {
        return Err(Refusal::new(format!(
            "--kind must be one of {}",
            kinds_message(KINDS)
        )));
    }
    let raw_subject = match subject_arg.filter(|value| !value.is_empty()) {
        Some(value) => Some(value.to_string()),
        None => {
            if kind == "critical" {
                Some("full-diff".to_string())
            } else {
                None
            }
        }
    };
    let Some(raw_subject) = raw_subject else {
        return Err(Refusal::new(
            "--subject <risk name> is required for independent and security reviews".to_string(),
        ));
    };
    let subject = task_protocol::clean_label(Some(&raw_subject), "--subject")?;
    let Some(candidate) = candidate_head(journal) else {
        return Err(Refusal::new(
            "a review needs the owned worktree clean at a committed candidate".to_string(),
        ));
    };
    let candidate_twelve: String = candidate.chars().take(12).collect();
    let review_id = format!(
        "{}-{}-{}",
        kind,
        task_protocol::review_slug(&subject),
        candidate_twelve
    );
    Ok((subject, candidate, review_id))
}

/// `depup.cmd_review_prepare`.
#[allow(clippy::too_many_arguments)]
pub fn review_prepare(
    run: &str,
    kind: &str,
    subject_arg: Option<&str>,
    required: bool,
    context_arg: Option<&str>,
    rerun: bool,
) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let journal = load_journal(&run_dir)?;
    let (subject, candidate, review_id) = review_target(kind, subject_arg, &journal)?;
    let reviews_dir = run_dir.join("reviews");
    let review_dir = reviews_dir.join(&review_id);
    let entry_path = review_dir.join("entry.json");
    let (existing, _) = task_protocol::read_json(&entry_path);
    let existing = existing.filter(Value::is_object);
    let context_text = context_arg.filter(|value| !value.is_empty()).map(|path| {
        task_protocol::redact_text(&task_protocol::read_text(Path::new(path)).unwrap_or_default())
    });
    let context_sha = context_text.as_deref().map(sha256_text);
    let same_context = existing.as_ref().is_some_and(|entry| {
        get(entry, "context_sha256").cloned().unwrap_or(Value::Null)
            == opt_text(context_sha.as_deref())
    });
    if let Some(mut entry) = existing.clone()
        && get_str(&entry, "status") == Some("completed")
        && same_context
        && !rerun
    {
        if required && !get(&entry, "required").is_some_and(truthy) {
            if let Some(map) = entry.as_object_mut() {
                map.insert("required".to_string(), boolean(true));
            }
            write_redacted(&entry_path, &entry)?;
        }
        let mut out = entry;
        if let Some(map) = out.as_object_mut() {
            map.insert("reused".to_string(), boolean(true));
            map.insert(
                "note".to_string(),
                text("completed review for this exact candidate reused"),
            );
        }
        return Ok(out);
    }
    task_protocol::remove_stale_files(&review_dir, &["receipt.json", "review.md"])
        .map_err(|error| Refusal::new(error.to_string()))?;
    let worktree = get_str(&journal, "worktree").unwrap_or("");
    let base_value = match get(&journal, "worktree_base") {
        Some(value) if truthy(value) => value.clone(),
        _ => opt_value(get(&journal, "base_commit")),
    };
    let base = base_value.as_str().unwrap_or("");
    let files = write_inputs(Path::new(worktree), base, &review_dir, &candidate)?;
    let mut context_path: Option<String> = None;
    if let Some(context_text) = &context_text {
        let extension = context_arg
            .map(splitext_extension)
            .filter(|extension| !extension.is_empty())
            .unwrap_or_else(|| ".txt".to_string());
        let path = review_dir.join(format!("context{extension}"));
        task_protocol::atomic_write(&path, context_text)
            .map_err(|error| Refusal::new(error.to_string()))?;
        context_path = Some(path_string(&path));
    }
    let prompt = task_protocol::build_prompt(
        kind,
        &subject,
        Path::new(worktree),
        base,
        &candidate,
        &files,
        context_path.as_deref(),
    )?;
    let prompt_path = review_dir.join("prompt.md");
    let output_path = review_dir.join("output.md");
    task_protocol::atomic_write(&prompt_path, &prompt)
        .map_err(|error| Refusal::new(error.to_string()))?;
    let prior_failed = existing.as_ref().is_some_and(|entry| {
        get_str(entry, "verdict") == Some("fail") || get(entry, "prior_failed").is_some_and(truthy)
    });
    let mut meta = object(vec![
        ("id", text(&review_id)),
        ("kind", text(kind)),
        ("subject", text(&subject)),
        (
            "required",
            boolean(
                required
                    || existing
                        .as_ref()
                        .is_some_and(|entry| get(entry, "required").is_some_and(truthy)),
            ),
        ),
        ("candidate_head", text(&candidate)),
        ("context_sha256", opt_text(context_sha.as_deref())),
        ("status", text("pending")),
        ("created", text(task_protocol::now())),
        ("prompt_path", text(path_string(&prompt_path))),
        ("output_path", text(path_string(&output_path))),
        (
            "next",
            text(format!(
                "Run {} in a fresh, read-only independent context using this session's current harness, model and effort (never self-review in the authoring conversation; follow ds-dev-protocol only if explicitly invoked alongside this skill). Save its full answer to {}, then run: ds-skills depup review record {} --review-id {} --output {} --reviewer \"<fresh-context-id>\". If no fresh independent context is available, run: ds-skills depup review unavailable {} --review-id {} --reason \"<why>\".",
                path_string(&prompt_path),
                path_string(&output_path),
                run,
                review_id,
                path_string(&output_path),
                run,
                review_id
            )),
        ),
    ]);
    if prior_failed && let Some(map) = meta.as_object_mut() {
        map.insert("prior_failed".to_string(), boolean(true));
    }
    write_redacted(&entry_path, &meta)?;
    if let Some(map) = meta.as_object_mut() {
        map.insert("entry".to_string(), text(path_string(&entry_path)));
    }
    Ok(meta)
}

/// `depup.complete_review`.
#[allow(clippy::too_many_arguments)]
fn complete_review(
    run_dir: &Path,
    journal: &Value,
    review_dir: &Path,
    mut meta: Value,
    output: &str,
    result: &Value,
    reviewer: &str,
    reviewer_id: &str,
) -> Result<Value, Refusal> {
    let review_md = review_dir.join("review.md");
    let body = task_protocol::redact_text(output);
    let header = task_protocol::redact_text(&format!(
        "<!-- depup review {} ({} {}) by {} on {} -->\n",
        get_str(&meta, "id").unwrap_or(""),
        get_str(&meta, "kind").unwrap_or(""),
        get_str(&meta, "subject").unwrap_or(""),
        reviewer,
        get_str(&meta, "candidate_head").unwrap_or("")
    ));
    task_protocol::atomic_write(&review_md, &format!("{header}{body}"))
        .map_err(|error| Refusal::new(error.to_string()))?;
    let mut receipt = Map::new();
    receipt.insert("run_id".to_string(), opt_value(get(journal, "run_id")));
    receipt.insert(
        "candidate_head".to_string(),
        opt_value(get(&meta, "candidate_head")),
    );
    receipt.insert(
        "kind".to_string(),
        text(format!("{}-review", get_str(&meta, "kind").unwrap_or(""))),
    );
    receipt.insert("subject".to_string(), opt_value(get(&meta, "subject")));
    receipt.insert("result".to_string(), opt_value(get(result, "verdict")));
    receipt.insert("reviewer".to_string(), text(reviewer));
    receipt.insert("reviewer_id".to_string(), text(reviewer_id));
    receipt.insert("body_sha256".to_string(), text(sha256_text(&body)));
    receipt.insert("artifact".to_string(), text(relpath(&review_md, run_dir)));
    receipt.insert(
        "artifact_sha256".to_string(),
        match task_protocol::file_sha256(&review_md) {
            Some(value) => text(value),
            None => Value::Null,
        },
    );
    let receipt = task_protocol::redact_output(&Value::Object(receipt));
    write_redacted_raw(&review_dir.join("receipt.json"), &receipt)?;

    let mut counts = Map::new();
    let findings = get_array(result, "findings").cloned().unwrap_or_default();
    for severity in ["Important", "Nit", "Pre-existing"] {
        let count = findings
            .iter()
            .filter(|finding| get_str(finding, "severity") == Some(severity))
            .count();
        counts.insert(severity.to_string(), Value::from(count));
    }
    if let Some(map) = meta.as_object_mut() {
        map.insert("status".to_string(), text("completed"));
        map.insert("verdict".to_string(), opt_value(get(result, "verdict")));
        map.insert("summary".to_string(), opt_value(get(result, "summary")));
        map.insert("finding_counts".to_string(), Value::Object(counts));
        map.insert("findings".to_string(), array(findings));
        map.insert(
            "result_corrections".to_string(),
            opt_value(get(result, "corrections")),
        );
        map.insert("reviewer".to_string(), text(reviewer));
        map.insert("reviewer_id".to_string(), text(reviewer_id));
        map.insert(
            "evidence".to_string(),
            text(relpath(&review_dir.join("receipt.json"), run_dir)),
        );
        map.insert("completed".to_string(), text(task_protocol::now()));
        if get_str(result, "verdict") == Some("pass") {
            map.shift_remove("prior_failed");
        }
    }
    Ok(meta)
}

fn write_redacted_raw(path: &Path, value: &Value) -> Result<(), Refusal> {
    task_protocol::atomic_write(path, &json_indent_newline(value))
        .map_err(|error| Refusal::new(error.to_string()))
}

/// `depup.cmd_review_record`.
pub fn review_record(
    run: &str,
    review_id: &str,
    output: &str,
    reviewer_id: &str,
) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let journal = load_journal(&run_dir)?;
    if !SAFE_TASK_ID.is_match(review_id) {
        return Err(Refusal::new("invalid review id".to_string()));
    }
    let review_dir = run_dir.join("reviews").join(review_id);
    let entry_path = review_dir.join("entry.json");
    let (meta, error) = task_protocol::read_json(&entry_path);
    let meta = meta.filter(Value::is_object);
    if error.is_some()
        || !meta
            .as_ref()
            .is_some_and(|value| get_str(value, "status") == Some("pending"))
    {
        return Err(Refusal::new(format!("review {review_id} is not pending")));
    }
    let mut meta = meta.expect("checked above");
    let reviewer_id = task_protocol::clean_label(Some(reviewer_id), "--reviewer")?;
    let prompt_path = review_dir.join("prompt.md");
    if task_protocol::realpath(Path::new(output)) == task_protocol::realpath(&prompt_path) {
        return Err(Refusal::new(
            "--output must be the fresh-context answer, not prompt.md".to_string(),
        ));
    }
    if candidate_head(&journal).as_deref() != get_str(&meta, "candidate_head") {
        if let Some(map) = meta.as_object_mut() {
            map.insert("status".to_string(), text("unavailable"));
            map.insert("tree_changed".to_string(), boolean(true));
            map.insert(
                "reason".to_string(),
                text("the owned worktree changed since the review was prepared; result discarded"),
            );
            map.shift_remove("next");
        }
        write_redacted(&entry_path, &meta)?;
        if let Some(map) = meta.as_object_mut() {
            map.insert("entry".to_string(), text(path_string(&entry_path)));
        }
        return Ok(meta);
    }
    let Some(output_text) = task_protocol::read_text(Path::new(output)) else {
        return Err(Refusal::new(format!(
            "--output file could not be read: {output}"
        )));
    };
    match task_protocol::parse_result(&output_text) {
        Err(problem) => {
            if let Some(map) = meta.as_object_mut() {
                map.insert("status".to_string(), text("unavailable"));
                map.insert(
                    "reason".to_string(),
                    text(format!("fresh-context review output invalid: {problem}")),
                );
                map.shift_remove("next");
            }
        }
        Ok(result) => {
            let reviewer = format!("{reviewer_id} ({review_id})");
            meta = complete_review(
                &run_dir,
                &journal,
                &review_dir,
                meta,
                &output_text,
                &result,
                &reviewer,
                &reviewer_id,
            )?;
            if let Some(map) = meta.as_object_mut() {
                map.shift_remove("next");
            }
        }
    }
    write_redacted(&entry_path, &meta)?;
    if let Some(map) = meta.as_object_mut() {
        map.insert("entry".to_string(), text(path_string(&entry_path)));
    }
    Ok(meta)
}

/// `depup.cmd_review_unavailable`.
pub fn review_unavailable(run: &str, review_id: &str, reason: &str) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    load_journal(&run_dir)?;
    if !SAFE_TASK_ID.is_match(review_id) {
        return Err(Refusal::new("invalid review id".to_string()));
    }
    let review_dir = run_dir.join("reviews").join(review_id);
    let entry_path = review_dir.join("entry.json");
    let (meta, error) = task_protocol::read_json(&entry_path);
    let meta = meta.filter(Value::is_object);
    if error.is_some()
        || !meta
            .as_ref()
            .is_some_and(|value| get_str(value, "status") == Some("pending"))
    {
        return Err(Refusal::new(format!("review {review_id} is not pending")));
    }
    let mut meta = meta.expect("checked above");
    let reason = task_protocol::py_strip(reason);
    if reason.is_empty() {
        return Err(Refusal::new(
            "--reason must explain why the fresh-context review could not run".to_string(),
        ));
    }
    if let Some(map) = meta.as_object_mut() {
        map.insert("status".to_string(), text("unavailable"));
        map.insert("reason".to_string(), text(reason));
        map.shift_remove("next");
    }
    write_redacted(&entry_path, &meta)?;
    if let Some(map) = meta.as_object_mut() {
        map.insert("entry".to_string(), text(path_string(&entry_path)));
    }
    Ok(meta)
}

// ------------------------------------------------------------------ planning

/// `depup.planning_target`.
pub fn planning_target(journal: &Value) -> String {
    match get_str(journal, "worktree") {
        Some(worktree) if !worktree.is_empty() && Path::new(worktree).is_dir() => {
            worktree.to_string()
        }
        _ => get_str(journal, "repo_root").unwrap_or("").to_string(),
    }
}

/// `depup.cmd_planning_prepare`.
pub fn planning_prepare(
    run: &str,
    kind: &str,
    subject_arg: Option<&str>,
    context_arg: &str,
    rerun: bool,
) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let journal = load_journal(&run_dir)?;
    if !kind_is_known(PLAN_KINDS, kind) {
        return Err(Refusal::new(format!(
            "--kind must be one of {}",
            kinds_message(PLAN_KINDS)
        )));
    }
    let raw_subject = match subject_arg.filter(|value| !value.is_empty()) {
        Some(value) => Some(value.to_string()),
        None => {
            if kind == "plan" {
                Some("upgrade".to_string())
            } else {
                None
            }
        }
    };
    let Some(raw_subject) = raw_subject else {
        return Err(Refusal::new(
            "--subject <risk name> is required for an architecture task".to_string(),
        ));
    };
    let subject = task_protocol::clean_label(Some(&raw_subject), "--subject")?;
    let handoff = task_protocol::read_text(Path::new(context_arg));
    if task_protocol::py_strip(handoff.as_deref().unwrap_or("")).is_empty() {
        return Err(Refusal::new(
            "--context must name a non-empty handoff file (requirements, scope, constraints, findings)"
                .to_string(),
        ));
    }
    let handoff = task_protocol::redact_text(handoff.as_deref().unwrap_or(""));
    let target = planning_target(&journal);
    let head = get_str(&task_protocol::git_state(Path::new(&target)), "head")
        .unwrap_or("none")
        .to_string();
    let context_sha = sha256_text(&handoff);
    let before = task_protocol::tree_fingerprint(Path::new(&target));
    let key = sha256_text(&format!(
        "{kind}\0{subject}\0{target}\0{before}\0{context_sha}"
    ));
    let key_twelve: String = key.chars().take(12).collect();
    let plan_id = format!(
        "{}-{}-{}",
        kind,
        task_protocol::review_slug(&subject),
        key_twelve
    );
    let plan_dir = run_dir.join("plans").join(&plan_id);
    let entry_path = plan_dir.join("entry.json");
    let (existing, _) = task_protocol::read_json(&entry_path);
    let existing = existing.filter(Value::is_object);
    if let Some(entry) = existing.clone()
        && get_str(&entry, "status") == Some("completed")
        && !rerun
    {
        let mut out = entry;
        if let Some(map) = out.as_object_mut() {
            map.insert("reused".to_string(), boolean(true));
            map.insert(
                "note".to_string(),
                text("completed plan for this exact head and handoff reused"),
            );
        }
        return Ok(out);
    }
    task_protocol::remove_stale_files(&plan_dir, &["receipt.json", "plan.md", "plan.json"])
        .map_err(|error| Refusal::new(error.to_string()))?;
    let extension = splitext_extension(context_arg);
    let extension = if extension.is_empty() {
        ".txt".to_string()
    } else {
        extension
    };
    let context_path = plan_dir.join(format!("context{extension}"));
    task_protocol::atomic_write(&context_path, &handoff)
        .map_err(|error| Refusal::new(error.to_string()))?;
    let note = if Some(target.as_str()) == get_str(&journal, "worktree") {
        ""
    } else {
        " (the user checkout; it may hold uncommitted work that the upgrade excludes, and the upgrade itself starts from the freshly fetched upstream default branch)"
    };
    let prompt = task_protocol::build_plan_prompt(
        kind,
        &subject,
        Path::new(&target),
        &head,
        Path::new(&path_string(&context_path)),
        note,
    )?;
    let prompt_path = plan_dir.join("prompt.md");
    let output_path = plan_dir.join("output.md");
    task_protocol::atomic_write(&prompt_path, &prompt)
        .map_err(|error| Refusal::new(error.to_string()))?;
    let mut meta = object(vec![
        ("id", text(&plan_id)),
        ("kind", text(kind)),
        ("subject", text(&subject)),
        ("head", text(&head)),
        ("target", text(&target)),
        ("fingerprint", text(&before)),
        ("context_sha256", text(&context_sha)),
        ("status", text("pending")),
        ("created", text(task_protocol::now())),
        ("prompt_path", text(path_string(&prompt_path))),
        ("output_path", text(path_string(&output_path))),
        (
            "next",
            text(format!(
                "Run {} in a fresh, read-only context using this session's current harness, model and effort (never the authoring conversation; follow ds-dev-protocol only if explicitly invoked alongside this skill). Save its full answer to {}, then run: ds-skills depup planning record {} --plan-id {} --output {} --planner \"<fresh-context-id>\". If no fresh context is available, run: ds-skills depup planning unavailable {} --plan-id {} --reason \"<why>\".",
                path_string(&prompt_path),
                path_string(&output_path),
                run,
                plan_id,
                path_string(&output_path),
                run,
                plan_id
            )),
        ),
    ]);
    write_redacted(&entry_path, &meta)?;
    if let Some(map) = meta.as_object_mut() {
        map.insert("entry".to_string(), text(path_string(&entry_path)));
    }
    Ok(meta)
}

/// `depup.complete_plan`.
fn complete_plan(
    run_dir: &Path,
    journal: &Value,
    plan_dir: &Path,
    mut meta: Value,
    output: &str,
    result: &Value,
    planner: &str,
) -> Result<Value, Refusal> {
    let plan_md = plan_dir.join("plan.md");
    let header = task_protocol::redact_text(&format!(
        "<!-- depup {} {} ({}) by {} on {} -->\n",
        get_str(&meta, "kind").unwrap_or(""),
        get_str(&meta, "id").unwrap_or(""),
        get_str(&meta, "subject").unwrap_or(""),
        planner,
        get_str(&meta, "head").unwrap_or("")
    ));
    task_protocol::atomic_write(
        &plan_md,
        &format!("{header}{}", task_protocol::redact_text(output)),
    )
    .map_err(|error| Refusal::new(error.to_string()))?;
    let result_path = plan_dir.join("plan.json");
    write_redacted_raw(&result_path, &task_protocol::redact_output(result))?;
    let mut receipt = Map::new();
    receipt.insert("run_id".to_string(), opt_value(get(journal, "run_id")));
    receipt.insert("head".to_string(), opt_value(get(&meta, "head")));
    receipt.insert(
        "kind".to_string(),
        text(format!("{}-plan", get_str(&meta, "kind").unwrap_or(""))),
    );
    receipt.insert("subject".to_string(), opt_value(get(&meta, "subject")));
    receipt.insert(
        "context_sha256".to_string(),
        opt_value(get(&meta, "context_sha256")),
    );
    receipt.insert("planner".to_string(), text(planner));
    receipt.insert("artifact".to_string(), text(relpath(&plan_md, run_dir)));
    receipt.insert(
        "artifact_sha256".to_string(),
        match task_protocol::file_sha256(&plan_md) {
            Some(value) => text(value),
            None => Value::Null,
        },
    );
    let receipt = task_protocol::redact_output(&Value::Object(receipt));
    write_redacted_raw(&plan_dir.join("receipt.json"), &receipt)?;

    let mut counts = Map::new();
    for key in ["decisions", "steps", "risks", "holds", "open_questions"] {
        let count = get_array(result, key).map(Vec::len).unwrap_or(0);
        counts.insert(key.to_string(), Value::from(count));
    }
    if let Some(map) = meta.as_object_mut() {
        map.insert("status".to_string(), text("completed"));
        map.insert("summary".to_string(), opt_value(get(result, "summary")));
        map.insert("planner".to_string(), text(planner));
        map.insert("counts".to_string(), Value::Object(counts));
        map.insert("result".to_string(), text(relpath(&result_path, run_dir)));
        map.insert("plan".to_string(), result.clone());
        map.insert(
            "evidence".to_string(),
            text(relpath(&plan_dir.join("receipt.json"), run_dir)),
        );
        map.insert("completed".to_string(), text(task_protocol::now()));
    }
    Ok(meta)
}

/// `depup.cmd_planning_record`.
pub fn planning_record(
    run: &str,
    plan_id: &str,
    output: &str,
    planner_id: &str,
) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    let journal = load_journal(&run_dir)?;
    if !SAFE_TASK_ID.is_match(plan_id) {
        return Err(Refusal::new("invalid plan id".to_string()));
    }
    let plan_dir = run_dir.join("plans").join(plan_id);
    let entry_path = plan_dir.join("entry.json");
    let (meta, error) = task_protocol::read_json(&entry_path);
    let meta = meta.filter(Value::is_object);
    if error.is_some()
        || !meta
            .as_ref()
            .is_some_and(|value| get_str(value, "status") == Some("pending"))
    {
        return Err(Refusal::new(format!("plan {plan_id} is not pending")));
    }
    let mut meta = meta.expect("checked above");
    let planner_id = task_protocol::clean_label(Some(planner_id), "--planner")?;
    let prompt_path = plan_dir.join("prompt.md");
    if task_protocol::realpath(Path::new(output)) == task_protocol::realpath(&prompt_path) {
        return Err(Refusal::new(
            "--output must be the fresh-context answer, not prompt.md".to_string(),
        ));
    }
    let target = get_str(&meta, "target")
        .map(ToString::to_string)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| planning_target(&journal));
    if task_protocol::tree_fingerprint(Path::new(&target))
        != get_str(&meta, "fingerprint").unwrap_or("")
    {
        if let Some(map) = meta.as_object_mut() {
            map.insert("status".to_string(), text("unavailable"));
            map.insert("tree_changed".to_string(), boolean(true));
            map.insert(
                "reason".to_string(),
                text(format!(
                    "the repository tree changed during planning (by the planner or another writer); result discarded. Inspect {target} before relying on it"
                )),
            );
            map.shift_remove("next");
        }
        write_redacted(&entry_path, &meta)?;
        if let Some(map) = meta.as_object_mut() {
            map.insert("entry".to_string(), text(path_string(&entry_path)));
        }
        return Ok(meta);
    }
    let Some(output_text) = task_protocol::read_text(Path::new(output)) else {
        return Err(Refusal::new(format!(
            "--output file could not be read: {output}"
        )));
    };
    match task_protocol::parse_plan_result(&output_text, get_str(&meta, "kind").unwrap_or("plan")) {
        Err(problem) => {
            if let Some(map) = meta.as_object_mut() {
                map.insert("status".to_string(), text("unavailable"));
                map.insert(
                    "reason".to_string(),
                    text(format!("fresh-context plan output invalid: {problem}")),
                );
                map.shift_remove("next");
            }
        }
        Ok(result) => {
            let planner = format!("{planner_id} ({plan_id})");
            meta = complete_plan(
                &run_dir,
                &journal,
                &plan_dir,
                meta,
                &output_text,
                &result,
                &planner,
            )?;
            if let Some(map) = meta.as_object_mut() {
                map.shift_remove("next");
            }
        }
    }
    write_redacted(&entry_path, &meta)?;
    if let Some(map) = meta.as_object_mut() {
        map.insert("entry".to_string(), text(path_string(&entry_path)));
    }
    Ok(meta)
}

/// `depup.cmd_planning_unavailable`.
pub fn planning_unavailable(run: &str, plan_id: &str, reason: &str) -> Result<Value, Refusal> {
    let run_dir = run_dir_for(run)?;
    load_journal(&run_dir)?;
    if !SAFE_TASK_ID.is_match(plan_id) {
        return Err(Refusal::new("invalid plan id".to_string()));
    }
    let plan_dir = run_dir.join("plans").join(plan_id);
    let entry_path = plan_dir.join("entry.json");
    let (meta, error) = task_protocol::read_json(&entry_path);
    let meta = meta.filter(Value::is_object);
    if error.is_some()
        || !meta
            .as_ref()
            .is_some_and(|value| get_str(value, "status") == Some("pending"))
    {
        return Err(Refusal::new(format!("plan {plan_id} is not pending")));
    }
    let mut meta = meta.expect("checked above");
    let reason = task_protocol::py_strip(reason);
    if reason.is_empty() {
        return Err(Refusal::new(
            "--reason must explain why the fresh-context plan could not run".to_string(),
        ));
    }
    if let Some(map) = meta.as_object_mut() {
        map.insert("status".to_string(), text("unavailable"));
        map.insert("reason".to_string(), text(reason));
        map.shift_remove("next");
    }
    write_redacted(&entry_path, &meta)?;
    if let Some(map) = meta.as_object_mut() {
        map.insert("entry".to_string(), text(path_string(&entry_path)));
    }
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depup::state::{repo_state_dir, state_root};
    use std::fs;

    fn scratch_run(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let repo = std::env::temp_dir().join(format!("depup-tasks-{}-{name}", std::process::id()));
        fs::create_dir_all(&repo).expect("scratch repo");
        let run_dir = repo_state_dir(&repo).join(format!("tasks-{}-{name}", std::process::id()));
        fs::create_dir_all(&run_dir).expect("scratch run");
        assert!(task_protocol::within(&state_root(), &run_dir));
        let journal = object(vec![
            (
                "run_id",
                text(format!("tasks-{}-{name}", std::process::id())),
            ),
            ("repo_root", text(path_string(&repo))),
        ]);
        fs::write(run_dir.join("journal.json"), json_indent_newline(&journal)).expect("journal");
        (repo, run_dir)
    }

    fn cleanup(repo: &Path, run_dir: &Path) {
        if let Some(parent) = run_dir.parent() {
            let _ = fs::remove_dir_all(parent);
        }
        let _ = fs::remove_dir_all(repo);
    }

    #[test]
    fn planning_target_prefers_an_existing_worktree() {
        let worktree = std::env::temp_dir().join(format!("depup-target-{}", std::process::id()));
        fs::create_dir_all(&worktree).expect("scratch worktree");
        let with_tree = object(vec![
            ("repo_root", text("/repo")),
            ("worktree", text(path_string(&worktree))),
        ]);
        assert_eq!(planning_target(&with_tree), path_string(&worktree));
        let without_tree = object(vec![
            ("repo_root", text("/repo")),
            ("worktree", text("/does/not/exist")),
        ]);
        assert_eq!(planning_target(&without_tree), "/repo");
        fs::remove_dir_all(&worktree).expect("cleanup");
    }

    #[test]
    fn empty_optional_flags_are_treated_as_unset() {
        let (repo, run_dir) = scratch_run("empty");
        let context = run_dir.join("journal.json");
        let out = planning_prepare(
            &path_string(&run_dir),
            "plan",
            Some(""),
            &path_string(&context),
            false,
        )
        .expect("planning");
        assert_eq!(get_str(&out, "subject"), Some("upgrade"));
        cleanup(&repo, &run_dir);
    }

    #[test]
    fn task_commands_refuse_unknown_runs_and_invalid_ids() {
        let error = planning_prepare("unknown/run", "plan", None, "", false).expect_err("refused");
        assert!(error.message().starts_with("unknown run:"));
        let error = planning_unavailable("unknown/run", "bad id", "x").expect_err("refused");
        assert!(error.message().starts_with("unknown run:"));

        let (repo, run_dir) = scratch_run("invalid");
        let run = path_string(&run_dir);
        let error = planning_unavailable(&run, "bad id", "x").expect_err("refused");
        assert_eq!(error.message(), "invalid plan id");
        cleanup(&repo, &run_dir);
    }
}
