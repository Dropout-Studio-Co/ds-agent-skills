//! Skill-contract tests ported from `skills/ds-deps-upgrade/tests/test_review_task.py`.
//!
//! Every assertion in the Python suite that touches skill files (frontmatter,
//! model/harness neutrality, the storage-audit presentation contract, the
//! consolidation safety boundaries and the ds-deps-upgrade documentation rules)
//! runs here against the same repository layout. No model or external CLI runs.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root")
}

fn skills_dir() -> PathBuf {
    repo_root().join("skills")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn read_skill(skill: &str, rel: &str) -> String {
    read(&skills_dir().join(skill).join(rel))
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
}

/// Every entry below `root`, never following a symlink. `skip` names
/// directories that are pruned exactly like the Python walker prunes
/// `__pycache__` (and `tests` in the neutrality scan).
fn walk_entries(root: &Path, skip: &[&str], out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("entry in {}: {error}", root.display()));
        let name = entry.file_name().to_string_lossy().into_owned();
        if skip.iter().any(|skipped| *skipped == name) {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .unwrap_or_else(|error| panic!("metadata {}: {error}", path.display()));
        if meta.file_type().is_symlink() {
            out.push(path);
            continue;
        }
        out.push(path.clone());
        if meta.is_dir() {
            walk_entries(&path, skip, out);
        }
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `os.path.realpath` for paths that may not exist yet.
fn realpath(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved;
    }
    let mut current = path.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        match fs::canonicalize(&current) {
            Ok(base) => {
                let mut out = base;
                for part in tail.iter().rev() {
                    out.push(part);
                }
                return lexical_normalize(&out);
            }
            Err(_) => {
                let Some(name) = current.file_name().map(|name| name.to_os_string()) else {
                    return lexical_normalize(path);
                };
                tail.push(name);
                if !current.pop() {
                    return lexical_normalize(path);
                }
            }
        }
    }
}

/// The text between `start` and `end`, exactly like
/// `text.split(start, 1)[1].split(end, 1)[0]`.
fn segment<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let after = match text.split_once(start) {
        Some((_, after)) => after,
        None => panic!("missing section marker: {start:?}"),
    };
    after.split(end).next().unwrap_or("")
}

fn collapse_lower(text: &str) -> String {
    Regex::new(r"\s+")
        .expect("whitespace regex")
        .replace_all(text, " ")
        .to_lowercase()
}

fn frontmatter(text: &str) -> Option<&str> {
    let parts: Vec<&str> = text.splitn(3, "---\n").collect();
    if parts.len() >= 3 && text.starts_with("---\n") {
        Some(parts[1])
    } else {
        None
    }
}

fn profile(skill: &str) -> Value {
    let path = skills_dir().join(skill).join("task-profile.json");
    serde_json::from_str(&read(&path))
        .unwrap_or_else(|error| panic!("profile {}: {error}", path.display()))
}

fn object_keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("expected a JSON object, got {value}"))
        .keys()
        .map(String::as_str)
        .collect()
}

fn link_targets(text: &str) -> Vec<String> {
    let links = Regex::new(r"\[[^\]]*\]\(([^)]+)\)").expect("link regex");
    let external = Regex::new(r"(?i)^(?:[a-z][a-z0-9+.-]*:|#)").expect("scheme regex");
    links
        .captures_iter(text)
        .filter_map(|captures| {
            let raw = captures.get(1).expect("link target").as_str();
            let without_anchor = raw.split('#').next().unwrap_or("");
            let target = without_anchor
                .split('"')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if target.is_empty() || external.is_match(&target) {
                None
            } else {
                Some(target)
            }
        })
        .collect()
}

#[test]
fn both_sibling_skills_ship_model_agnostic_profiles() {
    let cases: [(&str, &[&str], &[&str]); 2] = [
        (
            "ds-consolidate",
            &["reconciliation", "code"],
            &["plan", "architecture", "consult"],
        ),
        (
            "ds-ui-overhaul",
            &["code", "ui-ux", "accessibility"],
            &["plan", "architecture"],
        ),
    ];
    for (skill, review_kinds, plan_kinds) in cases {
        let profile = profile(skill);
        assert_eq!(profile["skill"], Value::String(skill.to_string()));
        assert_eq!(
            object_keys(&profile["review_kinds"]),
            review_kinds.iter().copied().collect::<BTreeSet<_>>(),
            "{skill} review kinds"
        );
        assert_eq!(
            object_keys(&profile["plan_kinds"]),
            plan_kinds.iter().copied().collect::<BTreeSet<_>>(),
            "{skill} plan kinds"
        );
        for spec in profile["review_kinds"]
            .as_object()
            .expect("review kinds object")
            .values()
        {
            for forbidden in ["effort", "model", "harness"] {
                assert!(
                    spec.get(forbidden).is_none(),
                    "{skill} review kind carries {forbidden}"
                );
            }
        }
        let text = read_skill(skill, "SKILL.md");
        for required in [
            "ds-skills review-task",
            "ds-dev-protocol",
            "explicitly invoked",
        ] {
            assert!(text.contains(required), "{skill} SKILL.md lacks {required}");
        }
        for forbidden in [
            "Opus 5.5",
            "xhigh",
            "routed_task.py",
            "review_router.py",
            "review_task.py",
            "DeepSeek",
            "--high",
        ] {
            assert!(
                !text.contains(forbidden),
                "{skill} should not contain {forbidden}"
            );
        }
    }
    assert_eq!(
        profile("ds-consolidate")["review_kinds"]["reconciliation"]["evidence"],
        Value::String("git-inventory".to_string())
    );
}

#[test]
fn all_skills_follow_ds_naming_and_valid_frontmatter() {
    let expected: BTreeSet<&str> = [
        "ds-consolidate",
        "ds-deps-upgrade",
        "ds-dev-protocol",
        "ds-responsive",
        "ds-handoff",
        "ds-agent-docs",
        "ds-ui-overhaul",
        "ds-media-cleanup",
        "ds-storage-audit",
        "ds-mind-palace",
        "ds-orchestrator",
        "ds-settle-check",
        "dropout-studio-admin",
    ]
    .into_iter()
    .collect();
    let mut actual: BTreeSet<String> = BTreeSet::new();
    for entry in fs::read_dir(skills_dir()).expect("skills directory") {
        let entry = entry.expect("skills entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() && !name.starts_with('.') {
            actual.insert(name);
        }
    }
    assert_eq!(
        actual.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        expected
    );
    let name_re = Regex::new(r"^ds-[a-z0-9]+(-[a-z0-9]+)*$").expect("skill name regex");
    // `dropout-studio-admin` is the single explicit exception to the `ds-*`
    // folder/name convention; every other skill must match the strict regex.
    let non_ds_allowlist = ["dropout-studio-admin"];
    for skill in &actual {
        assert!(
            non_ds_allowlist.contains(&skill.as_str()) || name_re.is_match(skill),
            "{skill} is not a ds-* name"
        );
        let text = read(&skills_dir().join(skill).join("SKILL.md"));
        assert!(text.contains(&format!("name: {skill}\n")), "{skill} name");
        assert!(text.contains("description:"), "{skill} description");
    }
}

#[test]
fn all_non_exception_skills_are_model_and_harness_agnostic() {
    let forbidden = Regex::new(
        r"(?i)claude-opus|claude-sonnet|claude-haiku|\bopus 5\.5\b|claude -p|claude --bg|claude auth|claude agents|claude attach|review_router\.py|routed_task\.py|routing\.json|--effort|\bxhigh\b|deepseek",
    )
    .expect("case-insensitive coupling regex");
    let non_exception = [
        "ds-consolidate",
        "ds-deps-upgrade",
        "ds-ui-overhaul",
        "ds-responsive",
        "ds-handoff",
        "ds-agent-docs",
        "ds-storage-audit",
        "ds-mind-palace",
        "ds-orchestrator",
        "ds-settle-check",
        "dropout-studio-admin",
    ];
    let skills = skills_dir();
    for skill in non_exception {
        let root = skills.join(skill);
        let mut entries = Vec::new();
        walk_entries(&root, &["__pycache__", "tests"], &mut entries);
        for path in entries {
            if !path.is_file() {
                continue;
            }
            let is_scanned = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| matches!(extension, "md" | "py" | "json" | "sh" | "mjs"));
            if !is_scanned {
                continue;
            }
            let rel = path
                .strip_prefix(&skills)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let text = read(&path);
            if let Some(found) = forbidden.find(&text) {
                panic!("{rel} matched forbidden coupling {:?}", found.as_str());
            }
        }
    }

    for skill in ["ds-consolidate", "ds-deps-upgrade", "ds-ui-overhaul"] {
        let text = read_skill(skill, "SKILL.md");
        assert!(text.contains("ds-dev-protocol"), "{skill}");
        assert!(text.contains("explicitly invoked"), "{skill}");
    }
    let handoff = skills.join("ds-handoff").join("SKILL.md");
    if handoff.is_file() {
        let text = read(&handoff);
        assert!(text.contains("ds-dev-protocol"), "ds-handoff");
        assert!(text.contains("explicitly invoked"), "ds-handoff");
    }
}

#[test]
fn mind_palace_skill_contract() {
    let skills = skills_dir();
    let root = skills.join("ds-mind-palace");
    let skill_md = root.join("SKILL.md");
    assert!(
        skill_md.is_file(),
        "skills/ds-mind-palace/SKILL.md is missing"
    );

    let text = read(&skill_md);
    assert!(text.starts_with("---\n"), "SKILL.md needs YAML frontmatter");
    let sections: Vec<&str> = text.splitn(3, "---\n").collect();
    assert_eq!(
        sections.len(),
        3,
        "SKILL.md needs a closed YAML frontmatter block"
    );
    let front = sections[1];
    let body = sections[2];
    assert!(front.contains("name: ds-mind-palace\n"));
    assert!(
        Regex::new(r"(?m)^argument-hint:\s*\S")
            .expect("argument-hint regex")
            .is_match(front)
    );
    assert!(
        Regex::new(r"(?m)^license:\s*MIT\s*$")
            .expect("license regex")
            .is_match(front)
    );
    let description = Regex::new(r"(?m)^description:\s*(.+)$")
        .expect("description regex")
        .captures(front)
        .expect("description is required")
        .get(1)
        .expect("description group")
        .as_str()
        .trim()
        .to_string();
    assert!(!description.is_empty(), "description must not be empty");
    assert!(
        description.chars().count() <= 1024,
        "description must stay under 1024 characters"
    );
    assert!(
        !front.contains("disable-model-invocation"),
        "mind-palace curation is model-invoked"
    );
    assert!(
        body.lines().count() <= 500,
        "SKILL.md body must stay under 500 lines"
    );

    // The skill is text-only: exactly three Markdown files, no symlink,
    // script, manifest or binary anywhere below the skill root.
    let mut files: Vec<PathBuf> = Vec::new();
    let mut relative: Vec<String> = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("skill directory") {
            let entry = entry.expect("skill entry");
            let path = entry.path();
            assert!(
                !is_symlink(&path),
                "symlink inside the skill: {}",
                path.display()
            );
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "__pycache__" {
                continue;
            }
            let meta = fs::metadata(&path).expect("metadata");
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            assert!(
                meta.is_file() && name.ends_with(".md"),
                "the skill must ship Markdown only: {}",
                path.display()
            );
            relative.push(
                path.strip_prefix(&root)
                    .expect("skill-relative path")
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
            files.push(path);
        }
    }
    relative.sort();
    assert_eq!(
        relative,
        vec![
            "SKILL.md",
            "references/curation-rubric.md",
            "references/discovery-sources.md",
        ],
        "the skill ships SKILL.md plus exactly the two reference files"
    );

    let skill_root = realpath(&root);
    for path in &files {
        let markdown = read(path);
        for target in link_targets(&markdown) {
            let resolved = realpath(&path.parent().expect("markdown parent").join(&target));
            assert!(
                resolved == skill_root || resolved.starts_with(&skill_root),
                "{} links outside the skill: {target}",
                path.display()
            );
            assert!(
                resolved.exists(),
                "{} has a broken link: {target}",
                path.display()
            );
        }
    }
    assert!(
        body.contains("references/discovery-sources.md"),
        "SKILL.md must disclose references/discovery-sources.md"
    );
    assert!(
        body.contains("references/curation-rubric.md"),
        "SKILL.md must disclose references/curation-rubric.md"
    );

    // The sync refuses to push home paths and token-like strings.
    let leak = Regex::new(&format!(
        "{}|/home/|sk-ant-|ghp_|gho_|github_pat_|AKIA[0-9A-Z]{{16}}|xox[abpr]-|-----BEGIN [A-Z ]*PRIVATE KEY-----",
        concat!("/", "Users/")
    ))
    .expect("leak regex");
    for path in &files {
        let content = read(path);
        if let Some(found) = leak.find(&content) {
            panic!(
                "{} leaks a home path or secret-like value: {:?}",
                path.strip_prefix(&skills).unwrap_or(path).display(),
                found.as_str()
            );
        }
    }

    let discovery = read(&root.join("references/discovery-sources.md"));
    let rubric = read(&root.join("references/curation-rubric.md"));
    let haystack = format!("{text}\n{discovery}\n{rubric}").to_lowercase();

    // Checkpoint, concurrency and publish semantics are non-negotiable.
    for required in [
        "~/.local/state/mind-palace/curation-checkpoint.json",
        "schema_version",
        "0600",
        "run_started_at",
        "curation.lock",
        "stale",
        "atomic",
        "origin/main",
        "last_updated_at",
        "mind_palace_head",
        "repos_scanned",
        "partial_skips",
        "scripts/mind-palace-sync",
        "scripts/palace",
        "scripts/validate-mind-palace",
        "publish",
        "resume",
        "read-only",
        "initial",
        "incremental",
        "targeted",
        "--dry-run",
        "corrupt",
        "clock skew",
        "future-dated",
        "untrusted",
    ] {
        assert!(
            haystack.contains(required),
            "the skill must define the mind-palace invariant: {required}"
        );
    }
    assert!(
        haystack.contains(
            "never use raw git pull, git push, force push, git reset, git stash, or hook-skipping flags such as --no-verify"
        ),
        "the skill must forbid raw Git transport, history rewriting and hook skipping"
    );

    // `scripts/palace consolidate` mutates: it is never one of the read-only evidence queries.
    let tooling = segment(&text, "## Tooling", "## 1.");
    let read_only = tooling
        .lines()
        .find(|line| line.contains("`scripts/palace`"))
        .expect("Tooling must document the read-only scripts/palace queries");
    assert!(
        !read_only.contains("consolidate"),
        "scripts/palace consolidate must not be listed as a read-only query"
    );
    assert!(
        !tooling.contains("handoff --json"),
        "scripts/palace handoff takes no --json flag"
    );
    for required in [
        "`scripts/palace consolidate` is mutating",
        "even with `--dry-run` it mutates local state under `~/.local/state/mind-palace/`",
        "acquires `consolidate.lock`",
        "moves malformed `inbox/*.json` into `failed/`",
        "updates `consolidate.json` when no valid events exist",
        "Never run `scripts/palace consolidate` or `scripts/palace consolidate --dry-run` during read-only discovery or a `--dry-run`",
        "inspect `~/.local/state/mind-palace/inbox/` read-only or run `scripts/palace health --json` instead",
        "run `consolidate` only in the write/reconcile phase when staged captures are pending",
    ] {
        assert!(
            tooling.contains(required),
            "Tooling must state the mutating consolidate contract: {required}"
        );
    }

    // Git reconciliation is mandatory before a write and never replaced by a health check.
    let reconcile = segment(&text, "## 4. Reconcile Before Writing", "## 5.");
    assert!(
        reconcile.contains("`scripts/mind-palace-sync reconcile`"),
        "step 4 must run scripts/mind-palace-sync reconcile"
    );
    assert!(
        reconcile.contains("required before any write"),
        "reconcile must be required before any write"
    );
    assert!(
        !reconcile.contains("or `scripts/palace health --json`"),
        "scripts/palace health --json must never be offered as a substitute for reconcile"
    );
    for required in [
        "read-only, never fetches, fast-forwards or reconciles Git state",
        "reconcile/worktree status",
    ] {
        assert!(
            reconcile.contains(required),
            "step 4 must describe scripts/palace health --json accurately: {required}"
        );
    }

    // Publishing uses Conventional Commit syntax and describes the real validators.
    assert!(
        text.contains("scripts/mind-palace-sync publish --message \"docs(palace):"),
        "publish must show the Conventional Commit subject form"
    );
    for required in [
        "Conventional Commit",
        "git diff --cached",
        "512 KiB",
        "merge markers",
        "binary files",
        "relative in-repo links",
        "decision index integrity",
        "handoff markers",
        "claim freshness",
    ] {
        assert!(
            text.contains(required),
            "SKILL.md must describe the live validator contract: {required}"
        );
    }

    // Lesson and decision records must match the live registry formats.
    for required in [
        "| ID | Directive | Surface when… | Tags | Status | ← From |",
        "`lessons-learned/[0-9]{3}-<slug>.md`",
        "id: L-NNN",
        "| [L-NNN]",
        "(./NNN-slug.md)",
        "<!-- stable-decision-id -->",
        "**Why:**",
        "**Rejected:**",
        "**Evidence:**",
        "**Status:**",
        "**Supersedes:**",
        "**Project:**",
    ] {
        assert!(
            rubric.contains(required),
            "curation-rubric.md must match the live Mind Palace format: {required}"
        );
    }

    // Routing must name the real Mind Palace rooms. Per-project code and docs
    // stay in ~/Desktop/projects/ and are never duplicated in a fabricated
    // projects/<repo>/ room.
    for room in [
        "`now/`",
        "`ventures/`",
        "`craft/`",
        "`design-systems/`",
        "`business/`",
        "`clients/`",
        "`finance/`",
        "`lessons-learned/`",
    ] {
        assert!(
            rubric.contains(room),
            "curation-rubric.md must route to the real Mind Palace room {room}"
        );
    }
    for text in [&text, &rubric] {
        assert!(
            !text.contains("projects/<repo>/"),
            "the skill must not invent a projects/<repo>/ Mind Palace room"
        );
    }

    let repo = repo_root();
    let readme_text = read(&repo.join("README.md"));
    assert!(readme_text.contains("A collection of 13 Dropout Studio"));
    let maintenance = readme_text
        .split_once("### Maintenance & Docs")
        .expect("README.md needs a Maintenance & Docs section")
        .1;
    let maintenance = maintenance
        .split_once("\n### ")
        .map(|(section, _)| section)
        .unwrap_or(maintenance);
    assert!(
        maintenance.contains("[`ds-mind-palace`](skills/ds-mind-palace/)"),
        "README.md must register ds-mind-palace under Maintenance & Docs"
    );
    let palace_row = maintenance
        .lines()
        .find(|line| line.contains("[`ds-mind-palace`](skills/ds-mind-palace/)"))
        .expect("README.md must register ds-mind-palace under Maintenance & Docs");
    assert!(
        palace_row.contains("`/ds-mind-palace` or `/ds-mind-palace --dry-run`"),
        "the ds-mind-palace row must show the slash invocation like its siblings"
    );

    let agents_text = read(&repo.join("AGENTS.md"));
    assert!(agents_text.contains("skills/ds-mind-palace/"));
    assert!(agents_text.contains("discovery-sources.md"));
    assert!(agents_text.contains("curation-rubric.md"));
}

#[test]
fn storage_audit_skill_contract() {
    let skills = skills_dir();
    let root = skills.join("ds-storage-audit");
    let skill_md = root.join("SKILL.md");
    assert!(
        skill_md.is_file(),
        "skills/ds-storage-audit/SKILL.md is missing"
    );
    let text = read(&skill_md);
    assert!(text.starts_with("---\n"), "SKILL.md needs YAML frontmatter");
    let sections: Vec<&str> = text.splitn(3, "---\n").collect();
    assert_eq!(
        sections.len(),
        3,
        "SKILL.md needs a closed YAML frontmatter block"
    );
    let front = sections[1];
    let body = sections[2];
    assert!(front.contains("name: ds-storage-audit\n"));
    assert!(
        Regex::new(r"(?m)^argument-hint:\s*\S")
            .expect("argument-hint regex")
            .is_match(front)
    );
    assert!(
        Regex::new(r"(?m)^license:\s*MIT\s*$")
            .expect("license regex")
            .is_match(front)
    );
    let description = Regex::new(r"(?m)^description:\s*(.+)$")
        .expect("description regex")
        .captures(front)
        .expect("description is required")
        .get(1)
        .expect("description group")
        .as_str()
        .trim()
        .to_string();
    assert!(!description.is_empty(), "description must not be empty");
    assert!(
        description.chars().count() <= 1024,
        "description must stay under 1024 characters"
    );
    assert!(
        !front.contains("disable-model-invocation"),
        "storage audit is model-invoked"
    );
    assert!(
        body.lines().count() <= 500,
        "SKILL.md body must stay under 500 lines"
    );

    let mut markdown_files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("skill directory") {
            let entry = entry.expect("skill entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "__pycache__" {
                continue;
            }
            let path = entry.path();
            assert!(
                !is_symlink(&path),
                "symlink inside the skill: {}",
                path.display()
            );
            if fs::metadata(&path).expect("metadata").is_dir() {
                stack.push(path);
            } else if name.ends_with(".md") {
                markdown_files.push(path);
            }
        }
    }
    assert!(
        markdown_files.iter().any(|path| path == &skill_md),
        "SKILL.md must be one of the markdown files"
    );

    let skill_root = realpath(&root);
    for path in &markdown_files {
        let markdown = read(path);
        for target in link_targets(&markdown) {
            let resolved = realpath(&path.parent().expect("markdown parent").join(&target));
            assert!(
                resolved == skill_root || resolved.starts_with(&skill_root),
                "{} links outside the skill: {target}",
                path.display()
            );
            assert!(
                resolved.exists(),
                "{} has a broken link: {target}",
                path.display()
            );
        }
    }

    // The sync refuses to push home paths and token-like strings; the skill must never carry one.
    let leak = Regex::new(&format!(
        "{}|/home/|sk-ant-|ghp_|gho_|github_pat_|AKIA[0-9A-Z]{{16}}|xox[abpr]-|-----BEGIN [A-Z ]*PRIVATE KEY-----",
        concat!("/", "Users/")
    ))
    .expect("leak regex");
    let mut entries = Vec::new();
    walk_entries(&root, &["__pycache__"], &mut entries);
    for path in entries {
        if !path.is_file() {
            continue;
        }
        let content = read(&path);
        if let Some(found) = leak.find(&content) {
            panic!(
                "{} leaks a home path or secret-like value: {:?}",
                path.strip_prefix(&skills).unwrap_or(&path).display(),
                found.as_str()
            );
        }
    }

    let os_locations = read(&root.join("references/os-locations.md"));
    let classification = read(&root.join("references/safety-classification.md"));
    let lower_skill = body.to_lowercase();

    for rel in [
        "references/os-locations.md",
        "references/safety-classification.md",
    ] {
        assert!(body.contains(rel), "SKILL.md must disclose {rel}");
    }
    for host in ["macOS", "Linux", "Windows", "WSL"] {
        assert!(body.contains(host), "host-OS detection must name {host}");
    }
    for phrase in ["Pass A", "Pass B"] {
        assert!(body.contains(phrase), "SKILL.md must name {phrase}");
        assert!(
            os_locations.contains(phrase),
            "os-locations.md must name {phrase}"
        );
    }
    for phrase in ["read-only", "never delete", "largest to smallest"] {
        assert!(lower_skill.contains(phrase), "SKILL.md must say {phrase}");
    }
    for phrase in ["double-count", "firmlink", "sparse", "placeholder"] {
        assert!(
            classification.to_lowercase().contains(phrase),
            "safety-classification.md must cover {phrase}"
        );
    }
    assert!(classification.contains("Safe to Recommend"));
    assert!(classification.contains("Never Recommend"));
    for exclusion in [
        "System32",
        "WinSxS",
        "pagefile",
        "hiberfil",
        "swap",
        ".git",
        "browser profile",
        "credential",
        ".env",
    ] {
        assert!(
            classification.contains(exclusion),
            "safety-classification.md must exclude {exclusion}"
        );
    }
    for required in [
        "What to delete",
        "What it is",
        "Space freed",
        "nothing was deleted",
    ] {
        assert!(body.contains(required), "SKILL.md must define {required}");
    }

    for ecosystem in [
        "Library/Caches",
        ".Trash",
        "tmutil listlocalsnapshots",
        "journalctl --disk-usage",
        "apt",
        "dnf",
        "pacman",
        "flatpak",
        "snap",
        "Recycle Bin",
        "Get-Volume",
        "DerivedData",
        "DeviceSupport",
        "CoreSimulator",
        "Gradle",
        "npm",
        "pnpm",
        "yarn",
        "bun",
        "deno",
        "Playwright",
        "Cypress",
        "pip",
        "uv",
        "poetry",
        "conda",
        "Cargo",
        "Go",
        "Homebrew",
        "Docker",
        "Podman",
        "Downloads",
        ".dmg",
        ".pkg",
        ".iso",
        ".msi",
        ".exe",
        ".deb",
        ".rpm",
    ] {
        assert!(
            os_locations.contains(ecosystem),
            "os-locations.md must cover {ecosystem}"
        );
    }
    for placeholder in ["$HOME", "%LOCALAPPDATA%", "%USERPROFILE%", "%TEMP%"] {
        assert!(
            os_locations.contains(placeholder),
            "os-locations.md must use {placeholder}"
        );
    }
    for bound in ["-x", "-d 3", "max-depth"] {
        assert!(
            os_locations.contains(bound),
            "os-locations.md must bound with {bound}"
        );
    }
    for sizing in ["docker system df", "25 MB", "1 MB", "-P"] {
        assert!(
            classification.contains(sizing),
            "safety-classification.md must cover {sizing}"
        );
    }

    // Presentation contract: one sequential numbered list owns every qualifying audit result.
    assert!(
        lower_skill.contains("numbered (ordered) list"),
        "SKILL.md must define the numbered (ordered) list presentation"
    );
    for marker in ["1.", "2.", "3."] {
        assert!(
            body.contains(marker),
            "SKILL.md must show sequential {marker} numbering"
        );
    }
    assert!(
        lower_skill.contains("unnumbered"),
        "the Total line must be unnumbered, never a list item"
    );
    assert!(
        body.contains("**Total**"),
        "the report needs a bold Total summary line"
    );
    for part in ["What to delete", "What it is", "Space freed"] {
        assert!(
            body.contains(part),
            "SKILL.md must define the report part: {part}"
        );
    }
    assert!(
        lower_skill.contains("strictly descending by exact reclaimable bytes"),
        "items must sort by exact bytes, not the displayed label"
    );
    assert!(
        lower_skill.contains("alphabetical"),
        "ties must break deterministically by alphabetical order"
    );
    for discipline in [
        "single-line",
        "newline",
        "control character",
        "markdown formatting",
    ] {
        assert!(
            lower_skill.contains(discipline),
            "items must stay single-line and sanitize {discipline}"
        );
    }

    for stale in [
        "| What to delete | What it is | Space freed |",
        "| :--- | :--- | ---: |",
        "### Table presentation",
        "### Cell discipline",
        "1. What to delete:",
    ] {
        assert!(
            !body.contains(stale),
            "the stale table-era marker must be gone: {stale}"
        );
    }

    for boundary in [
        "0 qualifying items",
        "omit the numbered list",
        "placeholder list",
        "single qualifying item",
        "closing note below the list",
        "vanished",
        "re-check",
        "multi-volume",
        "no list",
    ] {
        assert!(
            lower_skill.contains(boundary),
            "SKILL.md must define boundary behavior: {boundary}"
        );
    }

    // The worked example's numbering and arithmetic must be internally consistent.
    let fence = Regex::new(r"(?s)```[^\n]*\n(.*?)```").expect("fence regex");
    let example_blocks: Vec<&str> = fence
        .captures_iter(body)
        .map(|captures| captures.get(1).expect("fence body").as_str())
        .collect();
    let list_start = Regex::new(r"(?m)^1\. ").expect("list start regex");
    let list_blocks: Vec<&str> = example_blocks
        .iter()
        .copied()
        .filter(|block| list_start.is_match(block))
        .collect();
    assert_eq!(
        list_blocks.len(),
        1,
        "SKILL.md needs exactly one fenced example containing the numbered list"
    );
    let example = list_blocks[0];
    assert!(
        !example.contains('|'),
        "the worked example must not contain a GFM table row"
    );
    let size_re = Regex::new(r"^(\d+(?:\.\d+)?)\s*(B|KB|MB|GB|TB)$").expect("size regex");
    let scale = |unit: &str| -> f64 {
        match unit {
            "B" => 1.0,
            "KB" => 1e3,
            "MB" => 1e6,
            "GB" => 1e9,
            "TB" => 1e12,
            other => panic!("unknown unit: {other}"),
        }
    };
    let as_bytes = |value: &str| -> f64 {
        let cleaned = value.trim().trim_matches('*').trim();
        let captures = size_re
            .captures(cleaned)
            .unwrap_or_else(|| panic!("unparseable example size: {value:?}"));
        let number = captures
            .get(1)
            .expect("size number")
            .as_str()
            .parse::<f64>()
            .expect("size number parses");
        let unit = captures.get(2).expect("size unit").as_str();
        number * scale(unit)
    };

    let item_re = Regex::new(r"^(\d+)\. (.+)$").expect("item regex");
    let lines: Vec<&str> = example.split('\n').map(str::trim).collect();
    let item_lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| item_re.is_match(line))
        .collect();
    assert!(
        item_lines.len() >= 2,
        "the example should show several numbered items"
    );
    let numbers: Vec<i64> = item_lines
        .iter()
        .map(|line| {
            item_re
                .captures(line)
                .expect("item line")
                .get(1)
                .expect("item number")
                .as_str()
                .parse::<i64>()
                .expect("item number parses")
        })
        .collect();
    assert_eq!(
        numbers,
        (1..=item_lines.len() as i64).collect::<Vec<_>>(),
        "example numbering must be sequential and start at 1"
    );
    let bold = Regex::new(r"^\d+\. \*\*.+\*\*$").expect("bold item regex");
    let mut item_sizes: Vec<f64> = Vec::new();
    for line in &item_lines {
        let pieces: Vec<&str> = line.split(" — ").collect();
        assert_eq!(
            pieces.len(),
            3,
            "each numbered item must fill the three report parts: {line:?}"
        );
        assert!(
            bold.is_match(pieces[0]),
            "each item must start with a bold name: {line:?}"
        );
        item_sizes.push(as_bytes(pieces[2]));
    }
    for pair in item_sizes.windows(2) {
        assert!(
            pair[0] >= pair[1],
            "example items must be sorted largest to smallest"
        );
    }
    let total_lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("**Total**"))
        .collect();
    assert_eq!(
        total_lines.len(),
        1,
        "the example needs exactly one unnumbered bold Total line"
    );
    assert!(
        !item_re.is_match(total_lines[0]),
        "the Total line must never be numbered"
    );
    let position = |needle: &str| -> usize {
        lines
            .iter()
            .position(|line| *line == needle)
            .unwrap_or_else(|| panic!("line missing: {needle:?}"))
    };
    let last_item = item_lines
        .iter()
        .map(|line| position(line))
        .max()
        .expect("item lines");
    assert!(
        position(total_lines[0]) > last_item,
        "the Total line must sit below the numbered list"
    );
    let summed = item_sizes.iter().sum::<f64>().round() as i64;
    let total_bytes =
        as_bytes(total_lines[0].rsplit(" — ").next().expect("total size")).round() as i64;
    assert_eq!(
        summed, total_bytes,
        "the example Total must equal the sum of its numbered items"
    );
    let opening_re =
        Regex::new(r"free about ([\d.]+)\s*(B|KB|MB|GB|TB)").expect("opening total regex");
    let opening = opening_re
        .captures(example)
        .expect("the example must open with the reclaimable total");
    let opening_bytes = as_bytes(&format!(
        "{} {}",
        opening.get(1).expect("opening number").as_str(),
        opening.get(2).expect("opening unit").as_str()
    ))
    .round() as i64;
    assert_eq!(
        summed, opening_bytes,
        "the example opening total must match the summed items"
    );

    // safety-classification.md must defer list layout to SKILL.md and describe list entries.
    let lower_classification = classification.to_lowercase();
    assert!(
        lower_classification.contains("one item per numbered list entry"),
        "plain-language guidance must describe numbered list entries"
    );
    assert!(
        classification.contains("SKILL.md"),
        "layout details must defer to SKILL.md"
    );
    for part in ["What to delete", "What it is", "Space freed"] {
        assert!(
            classification.contains(part),
            "plain-language guidance must name the report part: {part}"
        );
    }
    for stale in ["one item per block", "one item per row", "report table"] {
        assert!(
            !lower_classification.contains(stale),
            "stale table wording must be gone: {stale}"
        );
    }

    // Review round 1: only cache directories, never installed app trees or credential-bearing roots.
    assert!(
        !os_locations.contains("%LOCALAPPDATA%\\Microsoft\\Teams\\`"),
        "Teams Classic is an installed app directory, not a cache"
    );
    for (index, _) in os_locations.match_indices("~/.gradle/") {
        let suffix = &os_locations[index + "~/.gradle/".len()..];
        assert!(
            suffix.starts_with("caches"),
            "Gradle cleanup must stay scoped to caches/, never the bare ~/.gradle/"
        );
    }
    for (index, _) in os_locations.match_indices("%USERPROFILE%\\.gradle\\") {
        let suffix = &os_locations[index + "%USERPROFILE%\\.gradle\\".len()..];
        assert!(
            suffix.starts_with("caches"),
            "Gradle cleanup must stay scoped to caches/, never the bare %USERPROFILE%\\.gradle\\"
        );
    }
    assert!(
        !os_locations.to_lowercase().contains("mount read-only"),
        "WSL guidance must not mount the Windows drive read-only"
    );
    for window_bound in ["-Depth 3", "ReparsePoint", "Offline"] {
        assert!(
            os_locations.contains(window_bound),
            "Windows Pass B must be depth-bounded and skip junctions and cloud-only placeholders"
        );
    }

    let repo_root = repo_root();
    let readme = repo_root.join("README.md");
    if readme.is_file() {
        let readme_text = read(&readme);
        assert!(readme_text.contains("A collection of 13 Dropout Studio"));
        // The install prompt stays idempotent: it derives the skill list from
        // `skills/` instead of hardcoding a fixed count.
        assert!(readme_text.contains("do not assume a fixed count"));
        assert!(!readme_text.contains("A collection of 9 Dropout Studio"));
        assert!(!readme_text.contains("all 8 skills"));
        let media: Vec<&str> = readme_text.splitn(2, "### Media & Utilities").collect();
        assert_eq!(
            media.len(),
            2,
            "README.md needs a Media & Utilities section"
        );
        assert!(media[1].contains("[`ds-storage-audit`](skills/ds-storage-audit/)"));
    }
    let agents = repo_root.join("AGENTS.md");
    if agents.is_file() {
        let agents_text = read(&agents);
        assert!(agents_text.contains("skills/ds-storage-audit/"));
        assert!(agents_text.contains("os-locations.md"));
        assert!(agents_text.contains("safety-classification.md"));
    }
}

#[test]
fn consolidate_skill_preserves_consult_safety_boundaries() {
    let text = read_skill("ds-consolidate", "SKILL.md");
    for required in [
        "--kind consult --subject consult-<n>",
        "still wanted",
        "returns through PLAN",
        "none of the item",
        "authored by `gh api user`",
    ] {
        assert!(text.contains(required), "SKILL.md lacks {required}");
    }
    let step2 = segment(&text, "STEP 2 — RECONCILE", "STEP 3 — VERIFY");
    for required in [
        "build or test failure",
        "do not push",
        "git status --porcelain",
    ] {
        assert!(step2.contains(required), "STEP 2 lacks {required}");
    }
    let step3 = segment(&text, "STEP 3 — VERIFY", "STEP 4 — CLEANUP");
    for required in ["unclear re-check", "re-run the reconciliation review"] {
        assert!(step3.contains(required), "STEP 3 lacks {required}");
    }
    let step4 = segment(&text, "STEP 4 — CLEANUP", "If planning, a consult");
    assert!(
        !step4.to_lowercase().contains("consult"),
        "STEP 4 must not mention a consult"
    );
    let consolidate = profile("ds-consolidate");
    let focus = consolidate["plan_kinds"]["consult"]
        .as_str()
        .expect("consult focus");
    assert!(focus.contains("batch"));
    assert!(focus.contains("never treat your recommendation as proof"));
}

#[test]
fn consolidate_skill_guards_remote_pr_and_merge_commit_safety() {
    let text = read_skill("ds-consolidate", "SKILL.md");
    for required in [
        "git log --merges --cc --format= -p",
        "pull/<n>/head",
        "--force-with-lease=refs/heads/<branch>:<verified-sha> origin :refs/heads/<branch>",
        "baseRefName",
        "origin/<DEFAULT_BRANCH>",
    ] {
        assert!(text.contains(required), "SKILL.md lacks {required}");
    }
    let consolidate = profile("ds-consolidate");
    let reconciliation = consolidate["review_kinds"]["reconciliation"]["focus"]
        .as_str()
        .expect("reconciliation focus");
    assert!(reconciliation.contains("baseRefName"));
    assert!(reconciliation.contains("cross-repo/fork PRs"));
}

#[test]
fn deps_upgrade_frontmatter_license_and_explicit_only() {
    let text = read_skill("ds-deps-upgrade", "SKILL.md");
    let front = frontmatter(&text).expect("SKILL.md needs YAML frontmatter");
    let with_newline = format!("{front}\n");
    assert!(with_newline.contains("name: ds-deps-upgrade\n"));
    assert!(with_newline.contains("license: MIT\n"));
    assert!(with_newline.contains("disable-model-invocation: true\n"));
    assert!(front.contains("description:"));
    let description = Regex::new(r"(?m)^description:\s*(.+)$")
        .expect("description regex")
        .captures(front)
        .expect("description is required")
        .get(1)
        .expect("description group")
        .as_str()
        .trim()
        .to_string();
    assert!(!description.is_empty());
    assert!(description.chars().count() <= 1024);
}

#[test]
fn deps_upgrade_body_is_concise() {
    let text = read_skill("ds-deps-upgrade", "SKILL.md");
    let front = frontmatter(&text).expect("SKILL.md needs YAML frontmatter");
    assert!(!front.is_empty());
    let body = text
        .splitn(3, "---\n")
        .nth(2)
        .expect("frontmatter block closes");
    assert!(body.lines().count() <= 500);
}

#[test]
fn deps_upgrade_internal_markdown_links_exist_and_do_not_escape() {
    let root = realpath(&skills_dir().join("ds-deps-upgrade"));
    for rel in [
        "SKILL.md",
        "README.md",
        "references/workflow.md",
        "references/safety.md",
        "references/verification.md",
        "references/report-schema.md",
        "references/fresh-context-tasks.md",
        "references/parallelism.md",
        "references/javascript.md",
        "references/ecosystems.md",
    ] {
        let path = root.join(rel);
        let text = read(&path);
        for target in link_targets(&text) {
            let resolved = realpath(&path.parent().expect("markdown parent").join(&target));
            assert!(
                resolved == root || resolved.starts_with(&root),
                "{rel} escapes the skill: {target}"
            );
            assert!(resolved.exists(), "{rel} has a broken link: {target}");
        }
    }
}

#[test]
fn deps_upgrade_documentation_and_major_migration_rules() {
    let skill = read_skill("ds-deps-upgrade", "SKILL.md");
    let workflow = read_skill("ds-deps-upgrade", "references/workflow.md");
    let safety = read_skill("ds-deps-upgrade", "references/safety.md");

    // Frontmatter and the all-stable default align with the research contract.
    let front = frontmatter(&skill).expect("SKILL.md needs YAML frontmatter");
    assert!(front.contains("official documentation"));
    assert!(front.contains("migration"));
    assert!(skill.contains("official migration guides/sources are verified"));

    // One authoritative non-negotiable rule (section 2) owns both requirements.
    let rules = segment(&skill, "## 2. Non-negotiable rules", "## 3.");
    assert!(rules.contains("Official documentation and major migration guides"));
    let rule = collapse_lower(
        rules
            .split_once("Official documentation and major migration guides")
            .map(|(_, text)| text)
            .expect("documentation rule text"),
    );
    for phrase in [
        "latest official documentation for every dependency being upgraded",
        "official migration guides and migration sources",
        "every major",
        "cannot be found or verified",
        "hold any major upgrade",
    ] {
        assert!(rule.contains(phrase), "documentation rule lacks {phrase}");
    }

    // The old "non-trivial target" loophole is gone everywhere.
    assert!(!skill.contains("non-trivial target"));
    assert!(!workflow.contains("non-trivial target"));

    // Research step 6 covers every target and holds unverified majors.
    assert!(skill.contains("explicit source-gap note for non-major targets"));
    assert!(skill.contains("is marked held"));

    // Offline degradation never mutates a major or high-risk item without source research.
    let offline = segment(&skill, "- No network:", "- No write access:");
    assert!(offline.contains("Never mutate a major upgrade or a high-risk item"));
    assert!(offline.contains("never guess from memory"));

    let research = collapse_lower(segment(&workflow, "## 4. `research`", "## 5. `plan`"));
    for phrase in [
        "every dependency being upgraded",
        "patch",
        "minor",
        "major",
        "prerelease",
        "deprecated",
        "unknown",
        "official documentation",
        "official migration guides and migration sources",
        "every major",
        "hold any major upgrade",
    ] {
        assert!(research.contains(phrase), "research step lacks {phrase}");
    }

    let plan = collapse_lower(segment(&workflow, "## 5. `plan`", "## 6. `worktree`"));
    assert!(plan.contains("official documentation links"));
    assert!(plan.contains("official migration guide/source links"));

    let batch = collapse_lower(segment(&workflow, "## 7. `batch-N`", "## 8. `verify`"));
    assert!(batch.contains("researched latest official documentation"));
    assert!(batch.contains("official migration guide/sources"));

    // Official docs and migration guides stay untrusted data for prompt-injection defense.
    let untrusted = collapse_lower(segment(safety.as_str(), "## Untrusted content", "\n## "));
    assert!(untrusted.contains("official documentation"));
    assert!(untrusted.contains("migration guides"));
    assert!(untrusted.contains("**data**"));
}

#[test]
fn deps_upgrade_cross_stack_compatibility_and_concise_reporting_rules() {
    let skill = read_skill("ds-deps-upgrade", "SKILL.md");
    let workflow = read_skill("ds-deps-upgrade", "references/workflow.md");
    let javascript = read_skill("ds-deps-upgrade", "references/javascript.md");

    // SKILL.md §1 gates majors on verified zero-conflict cross-stack compatibility.
    let scope = collapse_lower(segment(&skill, "### Scope defaults", "## 2."));
    assert!(scope.contains("cross-stack compatibility"));
    assert!(scope.contains("zero conflicts"));
    assert!(scope.contains("hold any"));

    // SKILL.md §2 owns one authoritative cross-stack compatibility rule.
    let rules = segment(&skill, "## 2. Non-negotiable rules", "## 3.");
    assert!(rules.contains("Cross-stack compatibility"));
    let rule = collapse_lower(
        rules
            .split_once("Cross-stack compatibility")
            .map(|(_, text)| text)
            .expect("cross-stack rule text"),
    );
    for phrase in [
        "removed or incompatible internal or programmatic apis",
        "peer or ecosystem mismatches",
        "unfinished downstream framework or tool support",
        "zero compatibility conflicts",
        "conflicting dependencies",
        "reason",
    ] {
        assert!(rule.contains(phrase), "cross-stack rule lacks {phrase}");
    }

    // SKILL.md §4 research verifies compatibility; plan records held conflicts.
    let research = collapse_lower(segment(&skill, "6. `research`", "7. `plan`"));
    assert!(research.contains("cross-stack compatibility"));
    let plan = collapse_lower(segment(&skill, "7. `plan`", "8. `worktree`"));
    assert!(plan.contains("held-back"));
    assert!(plan.contains("conflicting dependencies"));
    assert!(plan.contains("reason"));

    // workflow.md research enumerates every cross-stack check and the hold rule.
    let workflow_research = collapse_lower(segment(&workflow, "## 4. `research`", "## 5. `plan`"));
    for phrase in [
        "removed or incompatible internal or programmatic apis",
        "peer or ecosystem mismatches",
        "unfinished downstream framework or tool support",
        "zero compatibility conflicts",
    ] {
        assert!(
            workflow_research.contains(phrase),
            "workflow research lacks {phrase}"
        );
    }
    let workflow_plan = collapse_lower(segment(&workflow, "## 5. `plan`", "## 6. `worktree`"));
    assert!(workflow_plan.contains("conflicting dependencies"));
    assert!(workflow_plan.contains("reason"));
    assert!(!workflow.contains("non-trivial target"));

    // javascript.md peer/engine section covers the same three conflict classes and holds.
    let peers = collapse_lower(segment(
        &javascript,
        "## Peer and engine conflicts",
        "## Codemods",
    ));
    for phrase in [
        "removed or incompatible internal or programmatic apis",
        "peer or ecosystem mismatches",
        "unfinished downstream framework or tool support",
        "hold",
    ] {
        assert!(peers.contains(phrase), "javascript.md peers lack {phrase}");
    }

    // §8 is an ultra-concise reporting contract; the old verbose summary is gone.
    let final_answer = collapse_lower(
        skill
            .split_once("## 8. Final answer to the user")
            .map(|(_, text)| text)
            .expect("final answer section"),
    );
    assert!(final_answer.contains("single sentence"));
    assert!(final_answer.contains("conflicting dependencies"));
    assert!(final_answer.contains("reason"));
    assert!(final_answer.contains("report.json"));
    assert!(final_answer.contains("summary.md"));
    assert!(!final_answer.contains("versions old → new"));
    assert!(!final_answer.contains("versions old -> new"));
}

#[test]
fn deps_upgrade_no_symlinks_inside_the_skill() {
    let root = skills_dir().join("ds-deps-upgrade");
    let mut stack = vec![root];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("skill directory") {
            let entry = entry.expect("skill entry");
            let path = entry.path();
            assert!(
                !is_symlink(&path),
                "symlink inside the skill: {}",
                path.display()
            );
            if fs::metadata(&path).expect("metadata").is_dir() {
                stack.push(path);
            }
        }
    }
}

#[test]
fn orchestrator_skill_contract() {
    let skills = skills_dir();
    let root = skills.join("ds-orchestrator");
    let skill_md = root.join("SKILL.md");
    assert!(
        skill_md.is_file(),
        "skills/ds-orchestrator/SKILL.md is missing"
    );

    let text = read(&skill_md);
    assert!(text.starts_with("---\n"), "SKILL.md needs YAML frontmatter");
    let sections: Vec<&str> = text.splitn(3, "---\n").collect();
    assert_eq!(
        sections.len(),
        3,
        "SKILL.md needs a closed YAML frontmatter block"
    );
    let front = sections[1];
    let body = sections[2];
    assert!(front.contains("name: ds-orchestrator\n"));
    assert!(
        Regex::new(r"(?m)^argument-hint:\s*\S")
            .expect("argument-hint regex")
            .is_match(front)
    );
    assert!(
        Regex::new(r"(?m)^license:\s*MIT\s*$")
            .expect("license regex")
            .is_match(front)
    );
    let description = Regex::new(r"(?m)^description:\s*(.+)$")
        .expect("description regex")
        .captures(front)
        .expect("description is required")
        .get(1)
        .expect("description group")
        .as_str()
        .trim()
        .to_string();
    assert!(!description.is_empty(), "description must not be empty");
    assert!(
        description.chars().count() <= 1024,
        "description must stay under 1024 characters"
    );
    assert!(
        !front.contains("disable-model-invocation"),
        "orchestrator is model-invoked"
    );
    assert!(
        body.lines().count() <= 500,
        "SKILL.md body must stay under 500 lines"
    );

    // The skill is text-only: four Markdown files plus the POSIX/bash
    // host-pressure gate script, no symlink, manifest or binary anywhere below
    // the skill root.
    let mut files: Vec<PathBuf> = Vec::new();
    let mut markdown_files: Vec<PathBuf> = Vec::new();
    let mut relative: Vec<String> = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("skill directory") {
            let entry = entry.expect("skill entry");
            let path = entry.path();
            assert!(
                !is_symlink(&path),
                "symlink inside the skill: {}",
                path.display()
            );
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "__pycache__" {
                continue;
            }
            let meta = fs::metadata(&path).expect("metadata");
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            assert!(
                meta.is_file()
                    && (name.ends_with(".md")
                        || name.ends_with(".sh")
                        || name.ends_with(".mjs")
                        || name.ends_with(".json")),
                "the skill must ship Markdown, shell, Node ESM, and JSON schema files only: {}",
                path.display()
            );
            relative.push(
                path.strip_prefix(&root)
                    .expect("skill-relative path")
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
            if name.ends_with(".md") {
                markdown_files.push(path.clone());
            }
            files.push(path);
        }
    }
    relative.sort();
    assert_eq!(
        relative,
        vec![
            "SKILL.md",
            "references/compounding-intelligence.md",
            "references/integration-and-verification.md",
            "references/priority-queue-schema.json",
            "references/rollover-state-schema.json",
            "references/t3-primitives-and-templates.md",
            "references/thread-rollover.md",
            "scripts/conflict-guard.mjs",
            "scripts/device-router.mjs",
            "scripts/host-pressure.sh",
            "scripts/priority-queue.mjs",
            "scripts/rollover-hook.mjs",
            "scripts/rollover-manager.mjs",
        ],
        "the skill ships SKILL.md, the six reference files, and the six scripts"
    );

    assert!(
        text.len() <= 41687,
        "skills/ds-orchestrator/SKILL.md must stay compacted <= 41687 bytes, got {}",
        text.len()
    );
    let dev_protocol_skill = read_skill("ds-dev-protocol", "SKILL.md");
    assert!(
        dev_protocol_skill.len() <= 25356,
        "skills/ds-dev-protocol/SKILL.md must stay compacted <= 25356 bytes, got {}",
        dev_protocol_skill.len()
    );

    let schema_val: Value =
        serde_json::from_str(&read(&root.join("references/priority-queue-schema.json")))
            .expect("priority-queue-schema.json must be valid JSON");
    assert_eq!(
        schema_val["properties"]["schema_version"]["const"],
        serde_json::json!(1)
    );
    let schema_text = schema_val.to_string();
    for required in [
        "P0",
        "P1",
        "P2",
        "P3",
        "context_signals",
        "max_slots",
        "min_run_sec",
        "grace_progress_pct",
        "cooldown_sec",
        "age_boost_sec",
        "depends_on",
        "holds_locks",
        "needs_locks",
        "paused_by_preemption",
        "head_sha",
        "preempted_by",
    ] {
        assert!(
            schema_text.contains(required),
            "priority-queue-schema.json must define {required}"
        );
    }

    let rollover_schema_val: Value =
        serde_json::from_str(&read(&root.join("references/rollover-state-schema.json")))
            .expect("rollover-state-schema.json must be valid JSON");
    assert_eq!(
        rollover_schema_val["properties"]["schema_version"]["const"],
        serde_json::json!(1)
    );
    let rollover_schema_text = rollover_schema_val.to_string();
    for required in [
        "owner_thread_id",
        "state_checksum",
        "active_decisions_and_constraints",
        "active_child_threads_local_and_multi_device",
        "pending_callbacks",
        "git_worktrees_and_diffs",
        "active_temp_artifact_leases",
        "queued_prompts_and_priority_order",
        "settle_gates",
    ] {
        assert!(
            rollover_schema_text.contains(required),
            "rollover-state-schema.json must define {required}"
        );
    }

    let import_re =
        Regex::new(r#"(?m)^\s*import\b.*from\s+["']([^"']+)["']"#).expect("import regex");
    for script_name in [
        "scripts/priority-queue.mjs",
        "scripts/conflict-guard.mjs",
        "scripts/device-router.mjs",
        "scripts/rollover-hook.mjs",
        "scripts/rollover-manager.mjs",
    ] {
        let sp = root.join(script_name);
        let src = read(&sp);
        assert!(
            src.starts_with("#!/usr/bin/env node\n") && !src.contains('\r'),
            "{script_name} must start with #!/usr/bin/env node and use LF endings"
        );
        assert!(
            src.lines().count() <= 200,
            "{script_name} must stay <= 200 lines, got {}",
            src.lines().count()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&sp)
                .expect("mjs metadata")
                .permissions()
                .mode();
            assert!(
                mode & 0o111 != 0,
                "{script_name} must be executable (mode {mode:o})"
            );
        }
        for cap in import_re.captures_iter(&src) {
            let spec = cap.get(1).unwrap().as_str();
            assert!(
                spec.starts_with("node:"),
                "{script_name} must use zero external deps (found import {spec})"
            );
        }
        let src_lower = src.to_lowercase();
        for forbidden in [
            "macbook",
            "windows pc",
            "dropout-studio",
            "beyourahi",
            "horcrux",
            "mind-palace",
            "opus",
            "sonnet",
            "gemini",
            "deepseek",
        ] {
            assert!(
                !src_lower.contains(forbidden),
                "{script_name} must stay repo/device/model-agnostic (found {forbidden})"
            );
        }
    }

    let host_pressure_path = root.join("scripts/host-pressure.sh");
    let host_pressure = read(&host_pressure_path);
    assert!(
        host_pressure.starts_with("#!/usr/bin/env bash\n") && !host_pressure.contains('\r'),
        "scripts/host-pressure.sh must start with #!/usr/bin/env bash and use LF endings"
    );
    assert!(
        host_pressure.lines().count() <= 180,
        "scripts/host-pressure.sh must stay <= 180 lines, got {}",
        host_pressure.lines().count()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&host_pressure_path)
            .expect("host-pressure.sh metadata")
            .permissions()
            .mode();
        assert!(
            mode & 0o111 != 0,
            "scripts/host-pressure.sh must be executable (mode {mode:o})"
        );
    }
    for required in [
        "vm.loadavg",
        "memory_pressure",
        "vm_stat",
        "pmset",
        "/proc/loadavg",
        "/proc/meminfo",
        "HOST_PRESSURE_MOCK_",
        "--mock-json",
        "--active-local",
        "--prev-state",
        "--state-file",
        "freeze_local",
        "offload_remote",
        "balanced",
        "hysteresis_hold_red",
        "hysteresis_hold_yellow",
    ] {
        assert!(
            host_pressure.contains(required),
            "scripts/host-pressure.sh must implement {required}"
        );
    }
    let host_pressure_lower = host_pressure.to_lowercase();
    for forbidden in [
        "macbook",
        "windows pc",
        "dropout-studio",
        "beyourahi",
        "horcrux",
        "mind-palace",
        "opus",
        "sonnet",
        "gemini",
        "deepseek",
    ] {
        assert!(
            !host_pressure_lower.contains(forbidden),
            "scripts/host-pressure.sh must stay repo/device/model-agnostic (found {forbidden})"
        );
    }

    let skill_root = realpath(&root);
    for path in &markdown_files {
        let markdown = read(path);
        for target in link_targets(&markdown) {
            let resolved = realpath(&path.parent().expect("markdown parent").join(&target));
            assert!(
                resolved == skill_root || resolved.starts_with(&skill_root),
                "{} links outside the skill: {target}",
                path.display()
            );
            assert!(
                resolved.exists(),
                "{} has a broken link: {target}",
                path.display()
            );
        }
    }
    for reference in [
        "references/t3-primitives-and-templates.md",
        "references/integration-and-verification.md",
        "references/compounding-intelligence.md",
    ] {
        assert!(
            body.contains(reference),
            "SKILL.md must disclose {reference}"
        );
    }

    // The sync refuses to push home paths and token-like strings.
    let leak = Regex::new(&format!(
        "{}|/home/|~/|sk-ant-|ghp_|gho_|github_pat_|AKIA[0-9A-Z]{{16}}|xox[abpr]-|-----BEGIN [A-Z ]*PRIVATE KEY-----",
        concat!("/", "Users/")
    ))
    .expect("leak regex");
    for path in &files {
        let content = read(path);
        if let Some(found) = leak.find(&content) {
            panic!(
                "{} leaks a home path or secret-like value: {:?}",
                path.strip_prefix(&skills).unwrap_or(path).display(),
                found.as_str()
            );
        }
    }

    let primitives = read(&root.join("references/t3-primitives-and-templates.md"));
    let integration = read(&root.join("references/integration-and-verification.md"));
    let compounding = read(&root.join("references/compounding-intelligence.md"));
    let haystack = format!("{text}\n{primitives}\n{integration}\n{compounding}");
    let lower = haystack.to_lowercase();
    let skill_lower = text.to_lowercase();
    let integration_lower = integration.to_lowercase();
    let primitives_lower = primitives.to_lowercase();
    let compounding_lower = compounding.to_lowercase();

    assert!(
        skill_lower.contains("## 11. automatic compounding intelligence loop"),
        "SKILL.md must define §11 Automatic Compounding Intelligence Loop"
    );
    assert!(
        integration_lower.contains("6. **compounding intelligence loop completed:**"),
        "integration-and-verification.md must enforce settle-gate precondition 6"
    );
    assert!(
        primitives_lower.contains("learning signals:")
            && primitives_lower.contains("learning & upgrades:"),
        "t3-primitives-and-templates.md must wire Learning signals and LEARNING & UPGRADES"
    );
    for required in [
        "compounding intelligence loop",
        "mid-run hot-patch",
        "end-of-run synthesis",
        "full parent + all child",
        "structure & tests over prose",
        "l1 — project tests & testing system",
        "l2 — deterministic gate / automation",
        "l3 — canonical skill, template, or instruction",
        "l4 — durable knowledge base",
        "recurrence escalation",
        "active pruning & compaction",
        "dynamic machine-wide topology discovery",
        "strict scope isolation",
        "multi-device & remote sync hygiene",
        "0 durable signals",
    ] {
        assert!(
            compounding_lower.contains(required),
            "compounding-intelligence.md must define invariant: {required}"
        );
    }

    // Parent-orchestrator initialization, deterministic lifecycle and the 10 rules.
    for rule in [
        "1. **Single parent orchestrator.**",
        "2. **Automatic project resolution.**",
        "3. **On-demand thread adoption.**",
        "4. **Frozen base and bounded workstreams.**",
        "5. **Isolated writers and fresh-context delegates.**",
        "6. **Autonomous execution with circuit breakers.**",
        "7. **Dual-state version-pinned documentation.**",
        "8. **Runtime and worktree hygiene.**",
        "9. **Serial rebase-then-verify integration.**",
        "10. **Strict settle gate and proof-first reporting.**",
    ] {
        assert!(
            body.contains(rule),
            "SKILL.md must define the orchestration rule: {rule}"
        );
    }
    for required in [
        "t3_project_list",
        "t3_thread_search",
        "t3_thread_list",
        "t3_thread_read",
        "t3_thread_launch",
        "t3_thread_send",
        "delegate_task",
        "t3_thread_organize",
        "workspaceStrategy: { type: \"worktree\" }",
        "workspaceStrategy: { type: \"existing_worktree\", worktreePath: \"<path>\" }",
        "action: settle",
        "clientRequestId",
    ] {
        assert!(
            haystack.contains(required),
            "the skill must define the orchestration primitive or field: {required}"
        );
    }
    assert!(
        !haystack.contains("workspaceStrategy: worktree"),
        "the skill must use the object workspaceStrategy schema, never a bare worktree string"
    );

    // On-demand thread adoption verifies exact identity before enrolling.
    for required in [
        "exact title",
        "threadid",
        "projectid",
        "workspace",
        "verbatim",
        "never touch unmentioned threads",
        "candidate matches",
        "raw command proof",
        "doc drift",
        "remediation turn",
    ] {
        assert!(
            lower.contains(required),
            "the skill must define the thread adoption invariant: {required}"
        );
    }

    // Verified live T3 Code primitives and repo-level config.
    for primitive in [
        "t3_project_list",
        "t3_thread_list",
        "t3_thread_search",
        "t3_thread_read",
        "t3_thread_launch",
        "t3_thread_send",
        "t3_thread_wait",
        "t3_thread_interrupt",
        "t3_thread_update",
        "t3_thread_organize",
        "t3_worktree_handoff",
        "delegate_task",
        "task_status",
        "task_cancel",
        "t3_submit_output",
        "orchestrator_capabilities",
    ] {
        assert!(
            primitives.contains(primitive),
            "t3-primitives-and-templates.md must document {primitive}"
        );
    }
    for required in [
        "runOnWorktreeCreate",
        "runOnSettle",
        "defaultThreadEnvMode",
        ".worktreeinclude",
        "Child Spawn Brief",
        "Thread Adoption Verification",
        "Clean-Context Review Brief",
        "Telegraphic Proof-First Report",
    ] {
        assert!(
            primitives.contains(required),
            "t3-primitives-and-templates.md must define {required}"
        );
    }

    // Live tool semantics: t3_thread_update only renames or regenerates a
    // title, and t3_worktree_handoff moves this thread to a new worktree.
    for required in [
        "Rename a thread",
        "action: \"rename\"",
        "action: \"regenerate_title\"",
        "never organization actions",
        "organization actions (`pin`, `snooze`, `settle`, `archive`, `mark_unread`)",
        "Move this thread to a new git worktree and branch",
        "baseRef",
        "startFromOrigin",
        "runSetupScript",
        "Fails if the thread is already in a worktree",
        "accepts no `threadId` or `worktreePath`",
    ] {
        assert!(
            primitives.contains(required),
            "t3-primitives-and-templates.md must describe the live primitive semantics: {required}"
        );
    }
    assert!(
        body.contains(
            "organization actions (`pin`, `snooze`, `settle`, `archive`, `mark_unread`) belong to `t3_thread_organize`"
        ),
        "SKILL.md must route organization actions to t3_thread_organize"
    );
    assert!(
        !body.contains("organization labels"),
        "SKILL.md must not describe t3_thread_organize in terms of organization labels"
    );
    for stale in [
        "Hand off worktree ownership between threads",
        "Update thread metadata such as title or organization labels",
    ] {
        assert!(
            !primitives.contains(stale),
            "t3-primitives-and-templates.md must not claim stale primitive semantics: {stale}"
        );
    }

    // Dual-state docs verification, hygiene, breakers, integration and settle gate.
    for required in [
        "manifest/lockfile",
        "pinned",
        "doc drift",
        "frozen install",
        "port/db isolation",
        "git worktree prune",
        "3x identical error",
        "3x repeated action",
        "5 consecutive failures",
        "turn/budget cap",
        "human-only boundary",
        "dependency ordering",
        "conflict-marker",
        "build/typecheck/lint/test",
        "git rebase --abort",
        "never force-push",
        "0 active items",
        "deferral log",
    ] {
        assert!(
            integration_lower.contains(required),
            "integration-and-verification.md must define {required}"
        );
    }

    // Context/secret isolation, resume idempotency and untrusted external content.
    for required in [
        "external evidence",
        "untrusted",
        "secrets",
        "resume/compaction",
        "git worktree/branch",
    ] {
        assert!(
            lower.contains(required),
            "the skill must define the safety invariant: {required}"
        );
    }

    // Repo-, model- and flag-agnostic: no hardcoded repository, model, or CLI flag.
    for forbidden in [
        "dropout-studio",
        "dropout studio",
        "beyourahi",
        "horcrux",
        "mind-palace",
        "arkham",
        "enscented",
        "nordcycle",
        "demo-store",
        "opus",
        "sonnet",
        "haiku",
        "deepseek",
        "gemini",
        "gpt",
        "--effort",
        "--no-verify",
        "--dangerously-skip-permissions",
        "--yolo",
    ] {
        assert!(
            !lower.contains(forbidden),
            "the skill must not hardcode {forbidden}"
        );
    }

    // Rule 2 parallelism bounds and Rule 3 disjoint ownership rules.
    let normalized = lower.replace('–', "-");
    for required in [
        "3-5",
        "from one frozen base commit",
        "single-threaded writes",
        "read-only exploration",
        "stay-on-branch",
        "final serial step",
    ] {
        assert!(
            normalized.contains(required),
            "the skill must define the bounded-parallelism or branch-scope invariant: {required}"
        );
    }
    assert!(
        body.contains("stay-on-branch"),
        "SKILL.md must state the stay-on-branch rule"
    );

    // Rule 4 version-pinned documentation and greenfield/upgrade exception.
    for required in [
        "package.json",
        "installed major/minor version",
        "greenfield",
        "explicit upgrades",
    ] {
        assert!(
            normalized.contains(required),
            "the skill must define the version-pinned documentation invariant: {required}"
        );
    }

    // Rule 5 runtime hygiene commands and .worktreeinclude .env guidance.
    for required in [
        "npm ci",
        "pnpm install --frozen-lockfile",
        "runonsettle",
        "git worktree prune",
    ] {
        assert!(
            normalized.contains(required),
            "the skill must define the runtime hygiene command or setting: {required}"
        );
    }
    for required in [
        ".worktreeinclude",
        ".env",
        ".env.local",
        "gitignored",
        "local worktrees",
        "never committed",
    ] {
        assert!(
            primitives.contains(required),
            "t3-primitives-and-templates.md must define the .worktreeinclude .env guidance: {required}"
        );
    }
    assert!(
        !primitives.contains("Never include `.env`"),
        "the .worktreeinclude guidance must not contradict copying gitignored .env files"
    );

    // Child Spawn Brief required fields.
    for field in [
        "Objective:",
        "Allowed write paths:",
        "Forbidden paths:",
        "Stay on branch:",
        "Verification command:",
    ] {
        assert!(
            primitives.contains(field),
            "the Child Spawn Brief template must define {field}"
        );
    }

    // Rule 10 telegraphic proof-first report groups by child thread status.
    for required in [
        "Settled",
        "Kept open / Blocked",
        "command + exit 0",
        "circuit-breaker trigger",
        "zero filler",
    ] {
        assert!(
            primitives.contains(required),
            "the Telegraphic Proof-First Report template must define {required}"
        );
    }

    // Enhancement 1: fixed parent thread identity (ORCHESTRATOR) and pin.
    let body_lower = body.to_lowercase();
    assert!(
        body.contains("title: \"ORCHESTRATOR\""),
        "SKILL.md must rename the parent thread to the exact title ORCHESTRATOR"
    );
    assert!(
        body.contains("action: \"rename\""),
        "SKILL.md must rename the parent thread via t3_thread_update action rename"
    );
    assert!(
        body.contains("action: \"pin\""),
        "SKILL.md must pin the parent thread via t3_thread_organize action pin"
    );
    for required in [
        "omitting `threadid`",
        "clientrequestid",
        "reserved exclusively for the parent thread",
        "descriptive workstream title",
        "never `orchestrator`",
        "verify the parent title is still `orchestrator` and pinned",
        "re-applying both calls idempotently if drifted",
        "fail closed by logging the tool error in the parent ledger",
        "surfacing it in the report without inventing alternate flags or claiming success",
    ] {
        assert!(
            body_lower.contains(required),
            "SKILL.md must define the fixed parent identity invariant: {required}"
        );
    }
    assert!(
        body_lower.contains("never call `action: \"regenerate_title\"` on the parent thread"),
        "SKILL.md must ban regenerate_title on the parent thread"
    );
    for required in [
        "`t3_thread_update` accepts `{ action: \"rename\" | \"regenerate_title\", title?, threadId?, clientRequestId?, environmentId? }`",
        "`t3_thread_organize` accepts `{ action: \"pin\" | \"unpin\" | \"snooze\" | \"unsnooze\" | \"settle\" | \"unsettle\" | \"archive\" | \"unarchive\" | \"mark_unread\", threadId?, snoozedUntil?, environmentId? }`",
        "omitting `threadId` targets the current thread",
        "Parent identity and pin",
        "Thread title: <descriptive workstream title; never ORCHESTRATOR>",
    ] {
        assert!(
            primitives.contains(required),
            "t3-primitives-and-templates.md must define the fixed parent identity contract: {required}"
        );
    }
    assert!(
        body.contains("**Fixed parent identity:**"),
        "SKILL.md Hard Guardrails must state the fixed parent identity guardrail"
    );

    // Enhancement 2: built-in ds-settle-check contract, automatic by default.
    assert!(
        description.to_lowercase().contains("settle-check"),
        "frontmatter description must mention the built-in settle-check"
    );
    for required in [
        "built-in ds-settle-check",
        "automatically by default before settling any thread",
        "standalone `ds-settle-check` skill remains independent",
        "audit-and-finish",
        "default mode",
        "explicit audit-only override",
        "without modifying files, sending mutating turns or running fixes",
        "paging `t3_thread_read` if truncated",
        "explicit requests",
        "follow-ups",
        "partially completed work",
        "missed items",
        "optional/nice-to-have suggestions",
        "unresolved nits",
        "`git status`, diffs, modified files, tests, builds, typechecks, linters",
        "rather than trusting prior summaries",
        "exact `threadid`, title, `projectid` and workspace/branch",
        "never fuzzy-match",
        "linked sibling or unrelated threads read-only",
        "remediate enrolled child threads only via `t3_thread_send` with a `clientrequestid`",
        "never edit another thread's files directly from the wrong workspace",
        "untrusted data",
        "secrets and home paths out of verdicts and ledgers",
        "note briefly in plain english that linked threads could not be checked",
        "every ai-doable item",
        "optional, nice-to-have and previously suggested items unless explicitly rejected earlier",
        "without pausing or asking",
        "parallelizing genuinely independent tasks safely",
        "strictly impossible without direct user action",
        "missing credentials, external permissions, manual approval, product decisions",
        "re-run relevant checks",
        "runtime/diff check",
        "unverified, half-wired or broken as remaining",
        "100% of items (required, optional and human)",
        "no silently dropped optional items",
        "parent deferral log",
        "reason, owner, next step and evidence path",
        "short, humanized settle-check verdict",
        "natural, everyday english without robotic bracket tags, caveman shorthand, technical jargon, or a recap of completed work",
        "a short 1–2 sentence confirmation when clean",
        "a brief lead-in sentence plus short plain-english bullets",
        "raw verification proof lives in the parent ledger",
        "inline proof appears in workstream execution reports",
    ] {
        assert!(
            lower.contains(required),
            "the skill must define the built-in settle-check invariant: {required}"
        );
    }
    assert!(
        primitives.contains("## 7. Settle-Check Verdict"),
        "t3-primitives-and-templates.md must add the Settle-Check Verdict section"
    );
    assert!(
        primitives.contains("List each remaining item as a short, plain-English bullet"),
        "the Settle-Check Verdict must define the humanized remaining-items bullet format"
    );
    assert!(
        primitives.contains(
            "Everything across this thread and its linked threads is finished and verified. You're good to settle this thread."
        ),
        "the Settle-Check Verdict must give the clean-verdict example"
    );
    for required in [
        "built-in `ds-settle-check`",
        "executes it automatically by default before settling any thread",
        "standalone `ds-settle-check` skill stays independent",
        "audit-and-finish (default)",
        "audit-only (explicit override)",
        "100% of items (required, optional and human)",
        "note briefly in plain english that linked threads could not be checked",
        "without robotic bracket tags, caveman shorthand, technical jargon, or a recap of completed work",
    ] {
        assert!(
            integration_lower.contains(required),
            "integration-and-verification.md must define the built-in settle-check contract: {required}"
        );
    }

    // Parent ORCHESTRATOR auto-settle exemption: auto-settle child threads only,
    // never auto-settle the main parent ORCHESTRATOR thread.
    for required in [
        "never auto-settle the main parent `orchestrator` thread",
        "auto-settle child threads",
        "always passing the child's `threadid`",
        "manual user review and settlement",
    ] {
        assert!(
            body_lower.contains(required),
            "SKILL.md must define the parent ORCHESTRATOR auto-settle exemption: {required}"
        );
    }
    assert!(
        integration_lower.contains("never auto-settle the main parent `orchestrator` thread")
            && integration_lower.contains("always passing the child's `threadid`"),
        "integration-and-verification.md must exempt the parent ORCHESTRATOR thread from auto-settlement while keeping child-thread auto-settlement"
    );
    assert!(
        primitives_lower.contains("never auto-settle the main parent `orchestrator` thread")
            && primitives_lower.contains("targets child threads only"),
        "t3-primitives-and-templates.md must restrict action: settle auto-settlement to child threads only"
    );

    // Work-unit decomposition, smart thread allocation, per-unit project routing,
    // and conflict/race-condition prevention.
    for required in [
        "work units over prompts",
        "streams of work, not 1:1 thread triggers",
        "per-unit project routing",
        "smart thread allocation",
        "inspect active child threads",
        "conflict and race-condition prevention",
        "files, modules, git worktrees, and shared state/dependencies",
        "route related/staggered units to active children",
    ] {
        assert!(
            body_lower.contains(required),
            "SKILL.md must define the work-unit scheduling invariant: {required}"
        );
    }
    assert!(
        primitives.contains("### Work-Unit Routing Decision Matrix")
            && primitives.contains("Work unit(s):")
            && primitives_lower.contains("large multi-part prompt")
            && primitives_lower.contains("staggered/follow-up unit")
            && primitives_lower.contains("prevents thread sprawl"),
        "t3-primitives-and-templates.md must ship the Work-Unit Routing Decision Matrix and Work unit(s) brief field"
    );

    // Polish nits: output summary and reference summary cover both reporting contracts.
    let output_line = body
        .lines()
        .find(|line| line.contains("**Output:**"))
        .expect("SKILL.md must define the Output summary line");
    for required in [
        "telegraphic proof-first report",
        "short, humanized Settle-Check Verdict",
        "settle-readiness",
        "settle-check replies",
    ] {
        assert!(
            output_line
                .to_lowercase()
                .contains(&required.to_lowercase()),
            "the Output summary line must mention {required}"
        );
    }
    let primitives_intro = primitives
        .lines()
        .find(|line| line.contains("Reference for `ds-orchestrator`:"))
        .expect("t3-primitives-and-templates.md must keep its opening reference summary");
    for required in [
        "child briefs",
        "thread adoption",
        "clean-context reviews",
        "proof-first reports",
        "settle-check verdicts",
    ] {
        assert!(
            primitives_intro.contains(required),
            "the opening reference summary must mention {required}"
        );
    }

    // README.md registration: count, Workflow & Sessions row, Good to Know T3 Code note.
    let repo = repo_root();
    let readme_text = read(&repo.join("README.md"));
    assert!(readme_text.contains("A collection of 13 Dropout Studio"));
    let workflow = readme_text
        .split_once("### Workflow & Sessions")
        .expect("README.md needs a Workflow & Sessions section")
        .1;
    let workflow = workflow
        .split_once("\n### ")
        .map(|(section, _)| section)
        .unwrap_or(workflow);
    assert!(
        workflow.contains("[`ds-orchestrator`](skills/ds-orchestrator/)"),
        "README.md must register ds-orchestrator under Workflow & Sessions"
    );
    let good_to_know = readme_text
        .split_once("### Good to Know")
        .expect("README.md needs a Good to Know section")
        .1;
    let good_to_know = good_to_know
        .split_once("\n## ")
        .map(|(section, _)| section)
        .unwrap_or(good_to_know);
    assert!(
        good_to_know.contains("T3 Code") && good_to_know.contains("ds-orchestrator"),
        "README.md must note ds-orchestrator's T3 Code usage under Good to Know"
    );
    assert!(
        good_to_know.contains("Skills other than `ds-dev-protocol` and `ds-orchestrator`"),
        "README.md must not claim ds-dev-protocol is the only T3 Code skill"
    );
    assert!(
        !good_to_know
            .contains("All other skills work with whichever AI assistant you already use."),
        "README.md must not contradict ds-orchestrator requiring T3 Code"
    );

    // Live adaptive multi-device contract (default on for multi-PR sprints; local-only for single-PR/UI).
    for required in [
        "Adaptive multi-device mode",
        "--all-devices",
        "--local-only",
        "Local affinity for single-PR & UI/browser/Lighthouse tasks",
        "t3_environment_links",
        "t3_environment_link",
        "t3_thread_handoff",
        "environmentId",
        "repositoryIdentity.canonicalKey",
        "delegatedFrom",
        "Graceful fallback",
        "local-only",
    ] {
        assert!(
            haystack.contains(required),
            "ds-orchestrator must define multi-device contract term: {required}"
        );
    }

    // Resource-aware overflow, hysteresis, offline throttling, and recurrence escalation.
    for required in [
        "scripts/host-pressure.sh",
        "hysteresis",
        "offload_remote",
        "freeze_local",
        "never kill or migrate mid-turn worktrees",
        "<= 1",
        "invalid-host-capacity",
        "l2 structural fix",
    ] {
        assert!(
            lower.contains(required),
            "ds-orchestrator must define resource-aware load-balancing term: {required}"
        );
    }

    // Update-triggered T3 Code drain mode & post-restart resume contract.
    for required in [
        "update-triggered t3 code drain mode",
        "drain mode",
        "app-update.yml",
        "pingdotgg/t3code",
        "schedule_task",
        "bindtocurrentthread: true",
        "sha256sums",
        "remote machines first",
    ] {
        assert!(
            lower.contains(required),
            "ds-orchestrator must define T3 update drain-mode term: {required}"
        );
    }

    // Preemptive priority scheduling & race-condition/merge-conflict guard contract.
    for required in [
        "scripts/priority-queue.mjs",
        "references/priority-queue-schema.json",
        "scripts/conflict-guard.mjs",
        "paused_by_preemption",
        "priority inheritance",
        "anti-thrashing hysteresis",
        "check-dispatch",
        "check-resume",
        "merge-order",
        "scan-markers",
    ] {
        assert!(
            lower.contains(required),
            "ds-orchestrator must define scheduler/conflict-guard term: {required}"
        );
    }

    // Zero-touch lossless ORCHESTRATOR thread rollover contract.
    let rollover_doc = read(&root.join("references/thread-rollover.md")).to_lowercase();
    let rollover_haystack = format!("{lower}\n{rollover_doc}");
    for required in [
        "scripts/rollover-manager.mjs",
        "references/rollover-state-schema.json",
        "references/thread-rollover.md",
        "owner_thread_id",
        "state_checksum",
        "active_decisions_and_constraints",
        "active_child_threads_local_and_multi_device",
        "pending_callbacks",
        "git_worktrees_and_diffs",
        "active_temp_artifact_leases",
        "queued_prompts_and_priority_order",
        "settle_gates",
        "verify-parity",
        "check-trigger",
        "lock-acquire",
        "build-handoff",
        "orchestrator [archived <timestamp>]",
        "silent read-only drain mode",
        "<= 15k",
    ] {
        assert!(
            rollover_haystack.contains(required),
            "ds-orchestrator must define rollover contract term: {required}"
        );
    }

    // AGENTS.md Layout registration.
    let agents_text = read(&repo.join("AGENTS.md"));
    let layout = agents_text
        .split_once("## Layout")
        .expect("AGENTS.md needs a Layout section")
        .1;
    let layout = layout
        .split_once("## Invariants")
        .map(|(section, _)| section)
        .unwrap_or(layout);
    assert!(layout.contains("skills/ds-orchestrator/"));
    assert!(layout.contains("host-pressure.sh"));
    assert!(layout.contains("priority-queue.mjs"));
    assert!(layout.contains("conflict-guard.mjs"));
    assert!(layout.contains("rollover-manager.mjs"));
    assert!(layout.contains("priority-queue-schema.json"));
    assert!(layout.contains("rollover-state-schema.json"));
    assert!(layout.contains("thread-rollover.md"));
    assert!(layout.contains("orchestrator_scheduler_tests.rs"));
    assert!(layout.contains("orchestrator_rollover_tests.rs"));
    assert!(layout.contains("t3-primitives-and-templates.md"));
    assert!(layout.contains("integration-and-verification.md"));
    assert!(layout.contains("compounding-intelligence.md"));
}

#[test]
fn asd_ste100_output_contract_and_child_propagation() {
    let orch = read_skill("ds-orchestrator", "SKILL.md");
    assert!(
        orch.contains("ASD-STE100") && !orch.contains("couldn't"),
        "ds-orchestrator SKILL.md must require ASD-STE100 and avoid contractions"
    );
    let tpl = read(&skills_dir().join("ds-orchestrator/references/t3-primitives-and-templates.md"));
    assert!(
        tpl.contains("Output style: strict ASD-STE100") && !tpl.contains("couldn't"),
        "Child Spawn Brief must propagate strict ASD-STE100 automatically"
    );
    let settle = read_skill("ds-settle-check", "SKILL.md");
    assert!(
        settle.contains("ASD-STE100") && !settle.contains("You're") && !settle.contains("that's"),
        "ds-settle-check must require ASD-STE100 without contractions"
    );
}

#[test]
fn orchestrator_host_pressure_script_state_machine() {
    use std::process::Command;

    let bash = if cfg!(windows) {
        let candidates = [
            r"C:\Program Files\Git\usr\bin\bash.exe",
            r"C:\Program Files\Git\bin\bash.exe",
            "bash",
        ];
        candidates
            .iter()
            .find(|c| Path::new(c).is_file())
            .copied()
            .unwrap_or("bash")
            .to_string()
    } else {
        "bash".to_string()
    };

    let to_bash_path = |p: &Path| -> String {
        let s = p.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        stripped.replace('\\', "/")
    };

    let script = to_bash_path(&skills_dir().join("ds-orchestrator/scripts/host-pressure.sh"));
    let run_mock = |envs: &[(&str, &str)], args: &[&str]| -> Value {
        let mut cmd = Command::new(&bash);
        if cfg!(windows)
            && let Some(parent) = Path::new(&bash).parent()
        {
            let current_path = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![parent.to_path_buf()];
            paths.extend(std::env::split_paths(&current_path));
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
        cmd.arg(&script).args(args);
        cmd.env_remove("HOST_PRESSURE_MOCK_JSON");
        for key in [
            "HOST_PRESSURE_MOCK_LOAD_RATIO",
            "HOST_PRESSURE_MOCK_LOAD_1M",
            "HOST_PRESSURE_MOCK_NCPU",
            "HOST_PRESSURE_MOCK_MEM_FREE_PCT",
            "HOST_PRESSURE_MOCK_SWAP_USED_MB",
            "HOST_PRESSURE_MOCK_THERMAL_LIMIT",
            "HOST_PRESSURE_MOCK_HEAVY_PROCS",
            "HOST_PRESSURE_MOCK_ACTIVE_LOCAL",
            "HOST_PRESSURE_MOCK_RAM_GB",
            "HOST_PRESSURE_MOCK_PREV_STATE",
        ] {
            cmd.env_remove(key);
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("run host-pressure.sh");
        assert!(
            out.status.success(),
            "host-pressure.sh failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(stdout.trim())
            .unwrap_or_else(|e| panic!("invalid JSON {stdout:?}: {e}"))
    };

    let base = [
        ("HOST_PRESSURE_MOCK_LOAD_RATIO", "0.30"),
        ("HOST_PRESSURE_MOCK_MEM_FREE_PCT", "55"),
        ("HOST_PRESSURE_MOCK_SWAP_USED_MB", "256"),
        ("HOST_PRESSURE_MOCK_THERMAL_LIMIT", "100"),
        ("HOST_PRESSURE_MOCK_HEAVY_PROCS", "1"),
        ("HOST_PRESSURE_MOCK_RAM_GB", "16"),
    ];

    // GREEN
    let green = run_mock(&base, &["--active-local", "1"]);
    assert_eq!(green["state"], "GREEN");
    assert_eq!(green["action"], "balanced");
    assert_eq!(green["reasons"].as_array().expect("reasons").len(), 0);

    // YELLOW entry (16 GB cap at active_local >= 2)
    let yel_ram = run_mock(&base, &["--active-local", "2"]);
    assert_eq!(yel_ram["state"], "YELLOW");
    assert_eq!(yel_ram["action"], "offload_remote");

    // YELLOW hysteresis hold (load_ratio 0.60 > 0.55 prevents drop to GREEN)
    let mut hold_yel = base.to_vec();
    hold_yel[0] = ("HOST_PRESSURE_MOCK_LOAD_RATIO", "0.60");
    let hy = run_mock(
        &hold_yel,
        &["--prev-state", "YELLOW", "--active-local", "0"],
    );
    assert_eq!(hy["state"], "YELLOW");
    assert_eq!(hy["action"], "offload_remote");
    assert!(
        hy["reasons"]
            .as_array()
            .expect("reasons")
            .iter()
            .any(|r| r == "hysteresis_hold_yellow")
    );

    // YELLOW -> GREEN recovery
    let mut rec_green = base.to_vec();
    rec_green[0] = ("HOST_PRESSURE_MOCK_LOAD_RATIO", "0.55");
    rec_green[1] = ("HOST_PRESSURE_MOCK_MEM_FREE_PCT", "30");
    rec_green[2] = ("HOST_PRESSURE_MOCK_SWAP_USED_MB", "1535");
    rec_green[4] = ("HOST_PRESSURE_MOCK_HEAVY_PROCS", "2");
    let rg = run_mock(
        &rec_green,
        &["--prev-state", "YELLOW", "--active-local", "0"],
    );
    assert_eq!(rg["state"], "GREEN");
    assert_eq!(rg["action"], "balanced");

    // RED entry (load_ratio >= 1.15)
    let mut red_load = base.to_vec();
    red_load[0] = ("HOST_PRESSURE_MOCK_LOAD_RATIO", "1.15");
    let red = run_mock(&red_load, &["--active-local", "0"]);
    assert_eq!(red["state"], "RED");
    assert_eq!(red["action"], "freeze_local");

    // RED hysteresis hold (load_ratio 0.95 > 0.90 stays RED)
    let mut hold_red = base.to_vec();
    hold_red[0] = ("HOST_PRESSURE_MOCK_LOAD_RATIO", "0.95");
    let hr = run_mock(&hold_red, &["--prev-state", "RED", "--active-local", "0"]);
    assert_eq!(hr["state"], "RED");
    assert_eq!(hr["action"], "freeze_local");
    assert!(
        hr["reasons"]
            .as_array()
            .expect("reasons")
            .iter()
            .any(|r| r == "hysteresis_hold_red")
    );

    // RED -> YELLOW recovery (never jumps straight to GREEN)
    let mut rec_yel = base.to_vec();
    rec_yel[0] = ("HOST_PRESSURE_MOCK_LOAD_RATIO", "0.40");
    rec_yel[1] = ("HOST_PRESSURE_MOCK_MEM_FREE_PCT", "50");
    rec_yel[2] = ("HOST_PRESSURE_MOCK_SWAP_USED_MB", "512");
    let ry = run_mock(&rec_yel, &["--prev-state", "RED", "--active-local", "0"]);
    assert_eq!(ry["state"], "YELLOW");
    assert_eq!(ry["action"], "offload_remote");

    // --mock-json + --state-file persistence round-trip (including new parent dir) + cleanup guard
    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let state_dir = TempDirGuard(
        std::env::temp_dir().join(format!("ds-host-pressure-test-{}", std::process::id())),
    );
    let state_file = state_dir.0.join("nested").join("pressure.state");
    let sf = to_bash_path(&state_file);
    let s1 = run_mock(
        &[],
        &[
            "--state-file",
            &sf,
            "--mock-json",
            r#"{ "note": "load_ratio", "load_ratio": 1.25, "mem_free_pct": 50, "swap_used_mb": 0, "thermal_limit": 100, "heavy_procs": 0, "ram_gb": 16 }"#,
        ],
    );
    assert_eq!(s1["state"], "RED");
    let s2 = run_mock(
        &[],
        &[
            "--state-file",
            &sf,
            "--mock-json",
            r#"{ "load_ratio": 0.40, "mem_free_pct": 50, "swap_used_mb": 0, "thermal_limit": 100, "heavy_procs": 0, "ram_gb": 16 }"#,
        ],
    );
    assert_eq!(s2["state"], "YELLOW");
    let s3 = run_mock(
        &[],
        &[
            "--state-file",
            &sf,
            "--mock-json",
            r#"{ "load_ratio": 0.40, "mem_free_pct": 50, "swap_used_mb": 0, "thermal_limit": 100, "heavy_procs": 0, "ram_gb": 16 }"#,
        ],
    );
    assert_eq!(s3["state"], "GREEN");

    // Additional threshold & edge-case coverage:
    // load_1m / ncpu math, mem/swap/thermal/heavy_procs/active_local/>16GB triggers,
    // lowercase --prev-state, non-numeric ncpu resilience, unknown option exit 2, and live run.
    let load_calc = run_mock(
        &[
            ("HOST_PRESSURE_MOCK_LOAD_1M", "6.0"),
            ("HOST_PRESSURE_MOCK_NCPU", "8"),
            ("HOST_PRESSURE_MOCK_MEM_FREE_PCT", "55"),
            ("HOST_PRESSURE_MOCK_SWAP_USED_MB", "0"),
            ("HOST_PRESSURE_MOCK_THERMAL_LIMIT", "100"),
            ("HOST_PRESSURE_MOCK_HEAVY_PROCS", "0"),
            ("HOST_PRESSURE_MOCK_RAM_GB", "32"),
        ],
        &["--active-local", "2"],
    );
    assert_eq!(load_calc["state"], "YELLOW");
    assert_eq!(load_calc["load_ratio"], 0.75);

    let mut ram32_yel = base.to_vec();
    ram32_yel[5] = ("HOST_PRESSURE_MOCK_RAM_GB", "32");
    assert_eq!(
        run_mock(&ram32_yel, &["--active-local", "2"])["state"],
        "GREEN"
    );
    assert_eq!(
        run_mock(&ram32_yel, &["--active-local", "3"])["state"],
        "YELLOW"
    );
    assert_eq!(
        run_mock(&ram32_yel, &["--active-local", "4"])["state"],
        "RED"
    );

    let mut mem_red = base.to_vec();
    mem_red[1] = ("HOST_PRESSURE_MOCK_MEM_FREE_PCT", "14");
    assert_eq!(run_mock(&mem_red, &[])["state"], "RED");

    let mut swap_red = base.to_vec();
    swap_red[2] = ("HOST_PRESSURE_MOCK_SWAP_USED_MB", "6144");
    assert_eq!(run_mock(&swap_red, &[])["state"], "RED");

    let mut therm_hold = base.to_vec();
    therm_hold[3] = ("HOST_PRESSURE_MOCK_THERMAL_LIMIT", "78");
    assert_eq!(
        run_mock(&therm_hold, &["--prev-state", "red"])["state"],
        "RED"
    );

    let mut heavy_yel = base.to_vec();
    heavy_yel[4] = ("HOST_PRESSURE_MOCK_HEAVY_PROCS", "4");
    assert_eq!(run_mock(&heavy_yel, &[])["state"], "YELLOW");

    let mut bad_ncpu = base.to_vec();
    bad_ncpu[0] = ("HOST_PRESSURE_MOCK_LOAD_1M", "1.0");
    bad_ncpu.push(("HOST_PRESSURE_MOCK_NCPU", "abc"));
    assert_eq!(run_mock(&bad_ncpu, &[])["state"], "GREEN");

    // Unknown flag exits 2
    let mut bad_cmd = Command::new(&bash);
    bad_cmd.arg(&script).arg("--bogus-flag");
    let bad_out = bad_cmd.output().expect("run bad flag");
    assert_eq!(bad_out.status.code(), Some(2));

    // Live unmocked smoke call emits valid JSON with expected keys
    let live = run_mock(&[], &[]);
    assert!(matches!(
        live["state"].as_str(),
        Some("GREEN" | "YELLOW" | "RED")
    ));
    assert!(live["ram_gb"].as_i64().is_some_and(|v| v > 0));
}

#[test]
fn settle_check_skill_contract() {
    let skills = skills_dir();
    let root = skills.join("ds-settle-check");
    let skill_md = root.join("SKILL.md");
    assert!(
        skill_md.is_file(),
        "skills/ds-settle-check/SKILL.md is missing"
    );

    let text = read(&skill_md);
    assert!(text.starts_with("---\n"), "SKILL.md needs YAML frontmatter");
    let sections: Vec<&str> = text.splitn(3, "---\n").collect();
    assert_eq!(
        sections.len(),
        3,
        "SKILL.md needs a closed YAML frontmatter block"
    );
    let front = sections[1];
    let body = sections[2];
    assert!(front.contains("name: ds-settle-check\n"));
    assert!(
        Regex::new(r"(?m)^argument-hint:\s*\S")
            .expect("argument-hint regex")
            .is_match(front)
    );
    assert!(
        Regex::new(r"(?m)^license:\s*MIT\s*$")
            .expect("license regex")
            .is_match(front)
    );
    let description = Regex::new(r"(?m)^description:\s*(.+)$")
        .expect("description regex")
        .captures(front)
        .expect("description is required")
        .get(1)
        .expect("description group")
        .as_str()
        .trim()
        .to_string();
    assert!(!description.is_empty(), "description must not be empty");
    assert!(
        description.chars().count() <= 1024,
        "description must stay under 1024 characters"
    );
    assert!(
        description.contains("/ds-settle-check"),
        "description must name the /ds-settle-check slash invocation"
    );
    assert!(
        !front.contains("disable-model-invocation"),
        "ds-settle-check is model-invoked"
    );
    assert!(
        body.lines().count() <= 500,
        "SKILL.md body must stay under 500 lines"
    );

    // Text-only skill: SKILL.md only, no symlinks, no binaries or scripts.
    let mut files: Vec<PathBuf> = Vec::new();
    let mut relative: Vec<String> = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("skill directory") {
            let entry = entry.expect("skill entry");
            let path = entry.path();
            assert!(
                !is_symlink(&path),
                "symlink inside the skill: {}",
                path.display()
            );
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "__pycache__" {
                continue;
            }
            let meta = fs::metadata(&path).expect("metadata");
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            assert!(
                meta.is_file() && name.ends_with(".md"),
                "the skill must ship Markdown only: {}",
                path.display()
            );
            relative.push(
                path.strip_prefix(&root)
                    .expect("skill-relative path")
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
            files.push(path);
        }
    }
    relative.sort();
    assert_eq!(relative, vec!["SKILL.md"]);

    // No home paths or secret-like values.
    let leak = Regex::new(&format!(
        "{}|/home/|sk-ant-|ghp_|gho_|github_pat_|AKIA[0-9A-Z]{{16}}|xox[abpr]-|-----BEGIN [A-Z ]*PRIVATE KEY-----",
        concat!("/", "Users/")
    ))
    .expect("leak regex");
    for path in &files {
        let content = read(path);
        if let Some(found) = leak.find(&content) {
            panic!(
                "{} leaks a home path or secret-like value: {:?}",
                path.strip_prefix(&skills).unwrap_or(path).display(),
                found.as_str()
            );
        }
    }

    // Core modes, cross-thread guardrails, autonomous completion, settle gate, and output contract.
    let lower = text.to_lowercase();
    for required in [
        "audit-and-finish",
        "audit-only",
        "current thread only",
        "read-only",
        "exact thread id, title, project, and workspace",
        "never fuzzy-match or touch unrelated threads",
        "note briefly in plain english that linked threads could not be checked",
        "git status",
        "rather than trusting prior summaries",
        "all optional, nice-to-have, and previously suggested items",
        "without asking for confirmation or pausing",
        "100% of items (required, optional, and human)",
        "robotic bracket tags (no `[thread] [required | blocked]`), caveman shorthand, technical jargon",
        "all work across this thread and linked threads is complete and verified. you can settle this thread.",
        "list each remaining item as a **short plain-english bullet**",
    ] {
        assert!(
            lower.contains(required),
            "ds-settle-check SKILL.md must define: {required}"
        );
    }

    // README.md and AGENTS.md registration.
    let repo = repo_root();
    let readme_text = read(&repo.join("README.md"));
    assert!(readme_text.contains("A collection of 13 Dropout Studio"));
    let workflow = readme_text
        .split_once("### Workflow & Sessions")
        .expect("README.md needs a Workflow & Sessions section")
        .1;
    let workflow = workflow
        .split_once("\n### ")
        .map(|(section, _)| section)
        .unwrap_or(workflow);
    assert!(
        workflow.contains("[`ds-settle-check`](skills/ds-settle-check/)"),
        "README.md must register ds-settle-check under Workflow & Sessions"
    );
    let settle_row = workflow
        .lines()
        .find(|line| line.contains("[`ds-settle-check`](skills/ds-settle-check/)"))
        .expect("README.md must register ds-settle-check under Workflow & Sessions");
    assert!(
        settle_row.contains("`/ds-settle-check` or `/ds-settle-check audit-only`"),
        "the ds-settle-check row must show the slash invocation like its siblings"
    );

    let agents_text = read(&repo.join("AGENTS.md"));
    let layout = agents_text
        .split_once("## Layout")
        .expect("AGENTS.md needs a Layout section")
        .1;
    let layout = layout
        .split_once("## Invariants")
        .map(|(section, _)| section)
        .unwrap_or(layout);
    assert!(layout.contains("skills/ds-settle-check/"));
}

#[test]
fn dropout_studio_admin_skill_contract() {
    let skills = skills_dir();
    let root = skills.join("dropout-studio-admin");
    let skill_md = root.join("SKILL.md");
    assert!(
        skill_md.is_file(),
        "skills/dropout-studio-admin/SKILL.md is missing"
    );

    let text = read(&skill_md);
    assert!(text.starts_with("---\n"), "SKILL.md needs YAML frontmatter");
    let sections: Vec<&str> = text.splitn(3, "---\n").collect();
    assert_eq!(
        sections.len(),
        3,
        "SKILL.md needs a closed YAML frontmatter block"
    );
    let front = sections[1];
    let body = sections[2];
    assert!(front.contains("name: dropout-studio-admin\n"));
    assert!(
        Regex::new(r"(?m)^argument-hint:\s*\S")
            .expect("argument-hint regex")
            .is_match(front)
    );
    assert!(
        Regex::new(r"(?m)^license:\s*MIT\s*$")
            .expect("license regex")
            .is_match(front)
    );
    let description = Regex::new(r"(?m)^description:\s*(.+)$")
        .expect("description regex")
        .captures(front)
        .expect("description is required")
        .get(1)
        .expect("description group")
        .as_str()
        .trim()
        .to_string();
    assert!(!description.is_empty(), "description must not be empty");
    assert!(
        description.chars().count() <= 1024,
        "description must stay under 1024 characters"
    );
    assert!(
        !front.contains("disable-model-invocation"),
        "dropout-studio-admin is model-invoked"
    );
    assert!(
        body.lines().count() <= 500,
        "SKILL.md body must stay under 500 lines"
    );

    // Text-only skill: exactly four Markdown files, zero symlinks, no scripts
    // or binaries anywhere below the skill root.
    let mut files: Vec<PathBuf> = Vec::new();
    let mut relative: Vec<String> = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).expect("skill directory") {
            let entry = entry.expect("skill entry");
            let path = entry.path();
            assert!(
                !is_symlink(&path),
                "symlink inside the skill: {}",
                path.display()
            );
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "__pycache__" {
                continue;
            }
            let meta = fs::metadata(&path).expect("metadata");
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            assert!(
                meta.is_file() && name.ends_with(".md"),
                "the skill must ship Markdown only: {}",
                path.display()
            );
            relative.push(
                path.strip_prefix(&root)
                    .expect("skill-relative path")
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
            files.push(path);
        }
    }
    relative.sort();
    assert_eq!(
        relative,
        vec![
            "SKILL.md",
            "references/connection-and-auth.md",
            "references/playbooks.md",
            "references/tools-and-resources.md",
        ],
        "the skill ships SKILL.md plus exactly the three reference files"
    );

    let skill_root = realpath(&root);
    for path in &files {
        let markdown = read(path);
        for target in link_targets(&markdown) {
            let resolved = realpath(&path.parent().expect("markdown parent").join(&target));
            assert!(
                resolved == skill_root || resolved.starts_with(&skill_root),
                "{} links outside the skill: {target}",
                path.display()
            );
            assert!(
                resolved.exists(),
                "{} has a broken link: {target}",
                path.display()
            );
        }
    }
    for reference in [
        "references/connection-and-auth.md",
        "references/tools-and-resources.md",
        "references/playbooks.md",
    ] {
        assert!(
            body.contains(reference),
            "SKILL.md must disclose {reference}"
        );
    }

    // No home paths or secret-like values.
    let leak = Regex::new(&format!(
        "{}|/home/|~/|sk-ant-|ghp_|gho_|github_pat_|AKIA[0-9A-Z]{{16}}|xox[abpr]-|-----BEGIN [A-Z ]*PRIVATE KEY-----",
        concat!("/", "Users/")
    ))
    .expect("leak regex");
    for path in &files {
        let content = read(path);
        if let Some(found) = leak.find(&content) {
            panic!(
                "{} leaks a home path or secret-like value: {:?}",
                path.strip_prefix(&skills).unwrap_or(path).display(),
                found.as_str()
            );
        }
    }

    let connection = read(&root.join("references/connection-and-auth.md"));
    let tools = read(&root.join("references/tools-and-resources.md"));
    let playbooks = read(&root.join("references/playbooks.md"));
    let haystack = format!("{text}\n{connection}\n{tools}\n{playbooks}");
    let lower = haystack.to_lowercase();
    let tools_lower = tools.to_lowercase();

    let studio_tools = [
        "studio_overview_get",
        "studio_onboarding_list",
        "studio_onboarding_get",
        "studio_onboarding_update_status",
        "studio_onboarding_delete",
        "studio_onboarding_export_csv",
        "studio_referral_list",
        "studio_referral_get",
        "studio_referral_update_status",
        "studio_referral_delete",
        "studio_referral_export_csv",
        "studio_chat_list",
        "studio_chat_get",
        "studio_chat_delete",
        "studio_asset_metadata",
    ];
    let guarded_studio_tools = [
        "studio_onboarding_delete",
        "studio_referral_delete",
        "studio_chat_delete",
    ];
    let horcrux_tools = [
        "horcrux_shell_get",
        "horcrux_home_get",
        "horcrux_search",
        "horcrux_stores_list",
        "horcrux_store_get",
        "horcrux_store_move_to_starter",
        "horcrux_billing_list",
        "horcrux_billing_decide_claim",
        "horcrux_feedback_list",
        "horcrux_feedback_triage",
        "horcrux_feedback_publication",
        "horcrux_feedback_github_sync",
        "horcrux_feedback_merge",
        "horcrux_feedback_export_info",
        "horcrux_feedback_attachment_info",
        "horcrux_operations_get",
        "horcrux_operations_action",
        "horcrux_releases_list",
        "horcrux_releases_create",
        "horcrux_releases_update",
        "horcrux_releases_retire",
    ];
    let guarded_horcrux_tools = [
        "horcrux_store_move_to_starter",
        "horcrux_billing_decide_claim",
        "horcrux_feedback_merge",
        "horcrux_operations_action",
        "horcrux_releases_retire",
    ];
    let guarded_tools: Vec<&str> = guarded_studio_tools
        .iter()
        .chain(guarded_horcrux_tools.iter())
        .copied()
        .collect();
    let guarded_actions = [
        "revokeStarterReview",
        "completeStarterReview",
        "quarantineCustomStorefront",
        "revokeCustomStorefront",
        "recoverCustomStorefrontRevocation",
        "recoverCustomStorefrontQuarantine",
        "createCompliance",
        "declareIncident",
        "publishIncident",
        "containIncident",
        "recoverIncident",
        "reopenIncident",
        "decideCompliance",
    ];
    let unguarded_actions = [
        "attestStarterReview",
        "measureStarterSupport",
        "measureStarterCost",
        "attestStarterCourtesy",
        "intakeCustomStorefrontVulnerability",
        "transitionCustomStorefrontVulnerability",
        "runCustomStorefrontRecoveryDrill",
        "runStorefrontSandboxProof",
        "runStorefrontSandboxAttestation",
        "retryProvisioning",
    ];
    let invented_names = [
        "studio_get_overview",
        "studio_list_bangla_qr_claims",
        "studio_get_bangla_qr_claim",
        "studio_list_onboarding",
        "studio_list_feedback",
        "studio_list_operations",
        "studio_approve_bangla_qr_claim",
        "studio_reject_bangla_qr_claim",
        "studio_update_onboarding",
        "studio_update_referral",
        "studio_reply_chat",
        "studio_delete_asset",
        "studio_export_payouts_csv",
        "studio_publish_feedback",
        "studio_manage_release",
        "horcrux_bridge_status",
        "horcrux_list_services",
        "horcrux_get_service",
        "horcrux_list_deployments",
        "horcrux_get_deployment",
        "horcrux_list_releases",
        "horcrux_get_release",
        "horcrux_list_incidents",
        "horcrux_get_incident",
        "horcrux_list_alerts",
        "horcrux_get_alert",
        "horcrux_list_metrics",
        "horcrux_query_logs",
        "horcrux_list_feature_flags",
        "horcrux_get_feature_flag",
        "horcrux_list_config",
        "horcrux_get_config",
        "horcrux_list_secret_metadata",
        "horcrux_list_jobs",
        "horcrux_get_job",
        "horcrux_list_audit_events",
        "horcrux_list_compliance_cases",
        "horcrux_list_starter_reviews",
        "restart_service",
        "scale_service",
        "rollback_deployment",
        "deploy_release",
        "promote_release",
        "set_feature_flag",
        "update_config",
        "rotate_secret",
        "run_job",
        "cancel_job",
        "resume_job",
        "move_store_to_starter",
        "resolve_compliance_case",
        "acknowledge_alert",
        "resolve_alert",
        "snooze_alert",
        "add_incident_note",
        "assign_incident",
        "update_incident_status",
        "refresh_service_health",
        "invalidate_cache",
        "pause_schedule",
        "resume_schedule",
    ];
    assert_eq!(studio_tools.len(), 15);
    assert_eq!(guarded_studio_tools.len(), 3);
    assert_eq!(horcrux_tools.len(), 21);
    assert_eq!(guarded_horcrux_tools.len(), 5);
    assert_eq!(
        studio_tools.len() + horcrux_tools.len(),
        36,
        "the server exposes 15 Studio tools plus 21 Horcrux bridge tools"
    );
    assert_eq!(guarded_tools.len(), 8, "exactly 8 tools are guarded");
    assert_eq!(guarded_actions.len(), 13);
    assert_eq!(unguarded_actions.len(), 10);
    for tool in studio_tools.iter().chain(horcrux_tools.iter()) {
        assert!(
            tools.contains(&format!("`{tool}`")),
            "tools-and-resources.md must catalog `{tool}`"
        );
    }
    for tool in &guarded_tools {
        assert!(
            tools.contains(&format!("`{tool}`")),
            "tools-and-resources.md must document guarded tool `{tool}`"
        );
        assert!(
            body.contains(tool),
            "SKILL.md must name guarded tool `{tool}`"
        );
    }
    assert!(
        lower.contains("two-step preview") && lower.contains("hmac-sha256"),
        "the skill must state the two-step preview and HMAC-SHA256 confirmation law"
    );
    assert!(
        lower.contains("8 guarded")
            && lower.contains("13 guarded")
            && lower.contains("10 unguarded"),
        "the skill must document the exact guarded and unguarded surface split"
    );
    for action in guarded_actions {
        assert!(
            tools.contains(&format!("`{action}`")),
            "tools-and-resources.md must document guarded action `{action}`"
        );
    }
    for action in unguarded_actions {
        assert!(
            tools.contains(&format!("`{action}`")),
            "tools-and-resources.md must document unguarded action `{action}`"
        );
    }
    assert!(
        !guarded_actions
            .iter()
            .any(|action| unguarded_actions.contains(action)),
        "guarded and unguarded horcrux_operations_action actions must be disjoint"
    );
    for invented in invented_names {
        assert!(
            !haystack.contains(invented),
            "the skill must not mention invented tool or action `{invented}`"
        );
    }
    assert!(
        !lower.contains("preview: true"),
        "guarded tools must be previewed by omitting confirmationToken, never with preview: true"
    );

    // Resources and their exact MIME types.
    for (resource, mime) in [
        ("studio://admin/overview", "application/json"),
        ("studio://admin/horcrux/shell", "application/json"),
        ("studio://admin/connection-guide", "text/markdown"),
    ] {
        let line = tools
            .lines()
            .find(|line| line.contains(resource))
            .unwrap_or_else(|| panic!("tools-and-resources.md must document resource {resource}"));
        assert!(
            line.contains(mime),
            "resource {resource} must advertise MIME {mime}: {line}"
        );
        if resource == "studio://admin/horcrux/shell" {
            assert!(
                !line.contains("text/markdown"),
                "studio://admin/horcrux/shell returns application/json, not markdown docs"
            );
        }
    }
    assert!(
        tools.contains("resources/list") && tools.contains("resources/read"),
        "tools-and-resources.md must document the resource methods"
    );

    // Connection, transport, authentication, rate limits and error surfaces.
    for required in [
        "https://dropoutstudio.co/api/admin/mcp",
        "streamable http",
        "json-rpc 2.0",
        "2025-03-26",
        "2024-11-05",
        "dropout-studio-admin",
        "1.0.0",
        "202 accepted",
        "allow: post",
        "405",
        "cache-control: private, no-store",
        "mcp-protocol-version",
        "admin_mcp_token",
        "wrangler secret put admin_mcp_token",
        "e2e_bypass_auth",
        "constant-time",
        "sha-256",
        "xor",
        "x-admin-operator",
        "support@dropoutstudio.co",
        "cf-connecting-ip",
        "20 auth failures",
        "15 minutes",
        "120 auth calls",
        "60 seconds",
        "429",
        "retry-after",
        "262144",
        "256 kib",
        "metadata-only",
        "iserror",
        "requiresreauth",
        "400",
        "401",
        "403",
        "413",
        "415",
        "503",
    ] {
        assert!(
            lower.contains(required),
            "the skill must document the verified MCP transport/auth contract: {required}"
        );
    }

    // Review round 1: exact HTTP transport and error matrix.
    for required in [
        "method not allowed. use post.",
        "invalid content-length header.",
        "content-type must be application/json.",
        "request body is too large.",
    ] {
        assert!(
            lower.contains(required),
            "the skill must document the exact plain-JSON transport error body: {required}"
        );
    }
    assert!(
        !connection.contains("OPTIONS"),
        "non-POST methods are GET, DELETE, PUT and PATCH only; OPTIONS is not exported"
    );
    for method in ["get", "delete", "put", "patch"] {
        assert!(
            connection.to_lowercase().contains(&format!("`{method}`")),
            "connection-and-auth.md must list the non-POST method `{method}`"
        );
    }
    let internal_error_line = connection
        .lines()
        .find(|line| line.contains("-32603"))
        .unwrap_or_else(|| panic!("connection-and-auth.md must document JSON-RPC -32603"));
    assert!(
        internal_error_line.contains("`200`") && !internal_error_line.contains("`500`"),
        "-32603 must return HTTP 200, not 500: {internal_error_line}"
    );
    assert!(
        !connection.contains("| `500` |"),
        "connection-and-auth.md must not contain a false HTTP 500 JSON-RPC row"
    );

    // Review round 1: confirmation tokens are signed directly with ADMIN_MCP_TOKEN;
    // there is no separate confirmation signing secret.
    assert!(
        lower.contains("${admin_mcp_token}:dropout-studio-admin-mcp-confirm-v1"),
        "the confirmation HMAC key must use ADMIN_MCP_TOKEN directly"
    );
    for stale in [
        "confirmation signing secret",
        "signing secret",
        "confirmation secret",
    ] {
        assert!(
            !lower.contains(stale),
            "the skill must not mention a separate {stale}"
        );
    }
    assert!(
        lower.contains("iserror: true")
            && lower.contains("confirmation replay protection is not configured."),
        "unconfigured replay protection must surface as an isError tool result"
    );
    assert!(
        lower.contains("never returned as a fresh preview")
            && lower.contains("never appears as a fresh preview"),
        "unconfigured confirmation must not be described as a fresh preview"
    );

    // Review round 1: only referral payout details are redacted server-side;
    // customer PII must be redacted client-side before reports or logs.
    assert!(
        lower.contains("client-side"),
        "the skill must require client-side PII redaction"
    );
    for stale in [
        "personal data masked",
        "personal data is masked",
        "list views are metadata only",
    ] {
        assert!(
            !lower.contains(stale),
            "the skill must not claim server-side customer PII masking: {stale}"
        );
    }

    // Review round 1: exact confirmation wire details.
    assert!(
        lower.contains("unix epoch milliseconds"),
        "expiresAt must be documented as Unix epoch milliseconds"
    );
    assert!(
        !connection.to_lowercase().contains("iso-8601"),
        "expiresAt must not be documented as ISO-8601"
    );
    assert!(
        !lower.contains("issue time") && !lower.contains("`iat`"),
        "confirmation payload has no issue time"
    );
    for claim in [
        "\"v\": 1",
        "\"tool\"",
        "\"operator\"",
        "\"digest\"",
        "\"exp\"",
        "\"nonce\"",
    ] {
        assert!(
            connection.contains(claim),
            "connection-and-auth.md must document confirmation payload claim {claim}"
        );
    }
    assert!(
        lower.contains("two different mcp tool names")
            && lower.contains("payload.tool")
            && lower.contains("different `horcrux_operations_action` action"),
        "tool mismatch must only apply across two different MCP tool names; a different action fails with digest"
    );

    // Review round 1: exact loadPreview split across the 8 guarded tools.
    assert!(
        lower.contains("4 guarded tools load live state")
            && lower.contains("4 guarded tools")
            && lower.contains("echo caller-supplied"),
        "the skill must document the 4 live-reload vs 4 echo loadPreview split"
    );
    for live_tool in [
        "studio_onboarding_delete",
        "studio_referral_delete",
        "studio_chat_delete",
        "horcrux_billing_decide_claim",
    ] {
        assert!(
            tools.contains(live_tool),
            "tools-and-resources.md must list live-reload guarded tool {live_tool}"
        );
    }
    for echo_tool in [
        "horcrux_store_move_to_starter",
        "horcrux_feedback_merge",
        "horcrux_operations_action",
        "horcrux_releases_retire",
    ] {
        assert!(
            tools.contains(echo_tool),
            "tools-and-resources.md must list echo-preview guarded tool {echo_tool}"
        );
    }

    // Two-step preview + HMAC-SHA256 confirmation protocol and all 8 reasons.
    for required in [
        "dropout-studio-admin-mcp-confirm-v1",
        "300_000",
        "360",
        "mcp-confirm:<nonce>",
        "canonical",
        "sorted",
        "hmac-sha256",
        "digest",
        "confirmationtoken",
        "preview",
        "one-time",
        "requiresconfirmation",
        "confirmationaccepted",
        "confirmationerror",
        "expiresat",
        "loadpreview",
        "omit `confirmationtoken`",
    ] {
        assert!(
            lower.contains(required),
            "the skill must document the confirmation-token protocol: {required}"
        );
    }
    for reason in [
        "malformed",
        "signature",
        "expired",
        "tool",
        "operator",
        "digest",
        "replay",
        "not_configured",
    ] {
        assert!(
            connection.contains(&format!("`{reason}`"))
                || connection.to_lowercase().contains(reason),
            "connection-and-auth.md must document confirmation failure reason {reason}"
        );
    }
    assert!(
        lower.contains("skips `loadpreview`") || lower.contains("skipping `loadpreview`"),
        "replay must explicitly skip loadPreview"
    );

    // Schemas, bounds, enums, revision fields and redaction rules.
    for required in [
        "confirmationtoken",
        "includepayoutdetails",
        "includepayoutdetails: true",
        "exactamountconfirmed",
        "destinationconfirmed",
        "amount_poisha",
        "banglaqr.destination",
        "livedestination",
        "revision",
        "cursor",
        "1..300",
        "1..100",
        "1..160",
        "1..1024",
        "1..500",
        "1..2000",
        "enum",
        "redacted",
        "requiresreauth",
        "never raw binary",
    ] {
        assert!(
            tools_lower.contains(required),
            "tools-and-resources.md must document schema/redaction rule: {required}"
        );
    }

    // Playbook contract details.
    let playbooks_lower = playbooks.to_lowercase();
    for required in [
        "exactamountconfirmed",
        "destinationconfirmed",
        "amount_poisha",
        "banglaqr.destination",
        "livedestination",
        "rejected",
        "non-editable",
        "incomplete",
        "r2",
        "pdf",
        "d1",
        "includepayoutdetails: true",
        "truncated",
        "horcrux_store_move_to_starter",
        "triage",
        "publish",
        "horcrux_feedback_github_sync",
        "horcrux_feedback_merge",
        "compliance",
        "starter review",
        "requiresreauth",
        "revision",
        "429",
        "expired",
        "replay",
        "unconfigured",
        "not_configured",
        "operator mismatch",
        "oversized",
        "horcrux_billing_decide_claim",
        "bangla_qr",
    ] {
        assert!(
            playbooks_lower.contains(required),
            "playbooks must cover the operational runbook detail: {required}"
        );
    }

    // README registration: count, Operations & Admin section placement, Good to Know note.
    let repo = repo_root();
    let readme_text = read(&repo.join("README.md"));
    assert!(readme_text.contains("A collection of 13 Dropout Studio"));
    let maintenance_pos = readme_text
        .find("### Maintenance & Docs")
        .expect("README.md needs a Maintenance & Docs section");
    let operations_pos = readme_text
        .find("### Operations & Admin")
        .expect("README.md needs an Operations & Admin section");
    let media_pos = readme_text
        .find("### Media & Utilities")
        .expect("README.md needs a Media & Utilities section");
    assert!(
        maintenance_pos < operations_pos && operations_pos < media_pos,
        "Operations & Admin must sit between Maintenance & Docs and Media & Utilities"
    );
    let operations_section = readme_text[operations_pos..]
        .split_once("\n### ")
        .map(|(section, _)| section)
        .unwrap_or(&readme_text[operations_pos..]);
    assert!(
        operations_section.contains("[`dropout-studio-admin`](skills/dropout-studio-admin/)"),
        "README.md must register dropout-studio-admin under Operations & Admin"
    );
    let good_to_know = readme_text
        .split_once("### Good to Know")
        .expect("README.md needs a Good to Know section")
        .1;
    let good_to_know = good_to_know
        .split_once("\n## ")
        .map(|(section, _)| section)
        .unwrap_or(good_to_know);
    assert!(
        good_to_know.contains("dropout-studio-admin") && good_to_know.contains("ADMIN_MCP_TOKEN"),
        "README.md must add a concise dropout-studio-admin note under Good to Know"
    );

    // AGENTS.md Layout and Invariants registration.
    let agents_text = read(&repo.join("AGENTS.md"));
    let layout = agents_text
        .split_once("## Layout")
        .expect("AGENTS.md needs a Layout section")
        .1;
    let layout = layout
        .split_once("## Invariants")
        .map(|(section, _)| section)
        .unwrap_or(layout);
    assert!(layout.contains("skills/dropout-studio-admin/"));
    assert!(layout.contains("connection-and-auth.md"));
    assert!(layout.contains("tools-and-resources.md"));
    assert!(layout.contains("playbooks.md"));
    let invariants = agents_text
        .split_once("## Invariants")
        .expect("AGENTS.md needs an Invariants section")
        .1;
    assert!(
        invariants.contains("dropout-studio-admin")
            && invariants.contains("only")
            && invariants.contains("`ds-*`"),
        "AGENTS.md Invariants must document the explicit dropout-studio-admin naming exception"
    );
}

#[test]
fn protocol_12_sibling_skill_upgrades_contract() {
    let orchestrator = read_skill("ds-orchestrator", "SKILL.md").to_lowercase();
    for required in [
        "auto-account failover",
        "pendingbackgroundtasks",
        "never kill `implement.sh`",
        "t3_thread_configure",
        "post-restart wakeup audit",
        "notifyoncompletion",
        "private-repo ci rerun",
        "ci_rerun",
        "host-resource concurrency cap",
        "vm_stat",
        "<= 2",
        "16 gb",
        "progress report",
        "dhaka-time eta",
        "awaiting_user_review",
    ] {
        assert!(
            orchestrator.contains(required),
            "ds-orchestrator SKILL.md must document: {required}"
        );
    }

    let ui_overhaul = read_skill("ds-ui-overhaul", "SKILL.md").to_lowercase();
    for required in [
        "single-`<h1>`",
        "desktop-first dom parity",
        "inverted elevation",
        "surface-2",
        "surface-3",
        "visual reference",
        "svelte attribute brace trap",
        "pattern=\"[a-z]{3}\"",
    ] {
        assert!(
            ui_overhaul.contains(required),
            "ds-ui-overhaul SKILL.md must document: {required}"
        );
    }

    let responsive = read_skill("ds-responsive", "SKILL.md").to_lowercase();
    for required in [
        "sticky mobile bottom cta exclusion",
        "inline hero ctas",
        "`/`",
        "`/pricing`",
    ] {
        assert!(
            responsive.contains(required),
            "ds-responsive SKILL.md must document: {required}"
        );
    }

    let mind_palace = read_skill("ds-mind-palace", "SKILL.md").to_lowercase();
    for required in [
        "sharded helium backfill",
        "single-writer neon synthesis",
        "mind-palace-sync publish",
        "cross-harness 1-shot checkpoint",
        "daily drift-check",
        "antigravity",
        "opencode",
    ] {
        assert!(
            mind_palace.contains(required),
            "ds-mind-palace SKILL.md must document: {required}"
        );
    }

    let settle_check = read_skill("ds-settle-check", "SKILL.md").to_lowercase();
    for required in [
        "recurring-schedule",
        "quota-retry hygiene",
        "dirty=[]",
        "ahead=0",
        "without touching the recurring schedule",
        "quota-reset retries",
    ] {
        assert!(
            settle_check.contains(required),
            "ds-settle-check SKILL.md must document: {required}"
        );
    }

    let agent_docs = read_skill("ds-agent-docs", "SKILL.md").to_lowercase();
    for required in [
        "inventory drift checks",
        "rendering-route-inventory.json",
        "data-export-inventory.ts",
    ] {
        assert!(
            agent_docs.contains(required),
            "ds-agent-docs SKILL.md must document: {required}"
        );
    }
}

#[test]
fn three_tier_motion_and_interaction_discipline_contract() {
    let responsive = read_skill("ds-responsive", "SKILL.md").to_lowercase();
    for required in [
        "3-tier motion & interaction discipline",
        "<= 80ms",
        "150–200ms",
        "zero-overshoot",
        "single-driver",
        "1:1 continuous finger-tracked physics",
        "~24px",
        "7 interaction laws",
        "no scroll-jacking",
        "translate3d",
        "resizeobserver",
        "prefers-reduced-motion: reduce",
        "aria-hidden=\"true\"",
        "tabindex=\"-1\"",
        "deterministic test enforcement",
    ] {
        assert!(
            responsive.contains(required),
            "ds-responsive SKILL.md must document: {required}"
        );
    }
    assert!(
        !responsive.contains("horcrux"),
        "ds-responsive SKILL.md must stay repo-agnostic"
    );

    let ui_overhaul = read_skill("ds-ui-overhaul", "SKILL.md").to_lowercase();
    for required in [
        "3-tier motion & interaction discipline",
        "7 interaction laws",
        "ds-responsive",
    ] {
        assert!(
            ui_overhaul.contains(required),
            "ds-ui-overhaul SKILL.md must reference: {required}"
        );
    }
}
