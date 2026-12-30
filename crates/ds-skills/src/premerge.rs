//! Port of `skills/ds-dev-protocol/scripts/premerge_lib.py`.
//!
//! The pre-merge evidence audit: tier floor, `gates.log` provenance, the
//! 4-stage chronology, round caps, epoch integrity, carry-forward across a
//! byte-identical PR diff and stray gate files. Every finding is one `PASS ...`
//! or `FAIL ...` line, and a `CARRY` line is printed when an earlier gate on the
//! same diff is carried forward.
//!
//! The module also holds the two small helpers the shell runner used to inline:
//! `premerge pr-fields` / `premerge pr-body` decode `gh pr view --json` output,
//! and `premerge body-block` / `premerge body-has-key` write and verify the
//! `<!-- premerge:start -->` block of the PR body.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value};

use crate::implement;
use crate::pyjson::{self, DumpOpts};
use crate::pytext;
use crate::routing;

const RANK: [(&str, u8); 3] = [("low", 0), ("medium", 1), ("high", 2)];

const AGENT_CONFIG_LOW_REFUSAL_REASON: &str = "agent config changed: tier must be at least medium";

const FIELDS: [&str; 27] = [
    "ts",
    "engine",
    "provenance_mode",
    "gate",
    "tier",
    "round",
    "key",
    "base_ref",
    "base_sha",
    "diff_sha256",
    "head_sha",
    "facts_sha256",
    "route",
    "model",
    "effort",
    "session_id",
    "parent_thread_id",
    "account",
    "driver_kind",
    "input_tokens",
    "output_tokens",
    "cost_usd",
    "verdict",
    "status",
    "reason",
    "file",
    "file_sha256",
];

fn rank(value: &str) -> Option<u8> {
    RANK.iter()
        .find(|(name, _)| *name == value)
        .map(|(_, order)| *order)
}

fn rank_or(value: Option<&Value>) -> i64 {
    value
        .and_then(Value::as_str)
        .and_then(rank)
        .map(i64::from)
        .unwrap_or(-1)
}

/// Python truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `str(value or "")`.
fn or_str(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(value) => pytext::py_str(value),
        _ => String::new(),
    }
}

/// `str(d.get("gate"))`-style rendering: Python's `str()`, so a missing key or a
/// null renders as `None` and a number as its `repr`.
fn field_text(value: Option<&Value>) -> String {
    pytext::py_str(value.unwrap_or(&Value::Null))
}

/// `os.path.basename(str(row.get("file") or "-"))`.
fn file_name_of(row: &Value) -> String {
    let raw = or_str(row.get("file"));
    let name = if raw.is_empty() { "-".to_string() } else { raw };
    pytext::basename(Path::new(&name))
}

fn rows(path: &Path) -> Result<Vec<Option<Value>>, String> {
    let Some(text) = pytext::read_existing(path)? else {
        return Ok(Vec::new());
    };
    Ok(pytext::universal_lines(&text)
        .into_iter()
        .filter(|line| !pytext::py_strip(line).is_empty())
        .map(pytext::loads)
        .collect())
}

fn dict_rows(path: &Path) -> Result<Vec<Value>, String> {
    Ok(rows(path)?
        .into_iter()
        .flatten()
        .filter(Value::is_object)
        .collect())
}

/// One run's routing state: `None` when `routing.json` itself is invalid.
struct Setup {
    cfg: Option<Value>,
    problem: String,
}

impl Setup {
    fn load(skill_dir: &Path) -> Self {
        match routing::load(skill_dir) {
            Ok(cfg) => Self {
                cfg: Some(cfg),
                problem: String::new(),
            },
            Err(problem) => Self { cfg: None, problem },
        }
    }
}

/// `[^.]+` inside a gate file name: a stem with no dot.
fn gate_file_name(gate: &str, name: &str) -> bool {
    let Some(rest) = name.strip_prefix(&format!("{gate}-")) else {
        return false;
    };
    let Some(stem) = rest.strip_suffix(".json") else {
        return false;
    };
    !stem.is_empty() && !stem.contains('.')
}

/// `(plan|review|security|epoch)-[^.]+\.json` full match.
fn is_gate_file(name: &str) -> bool {
    ["plan", "review", "security", "epoch"]
        .iter()
        .any(|gate| gate_file_name(gate, name))
}

/// One `PASS` line.
fn pass(out: &mut Vec<String>, text: impl Into<String>) {
    out.push(format!("PASS {}", text.into()));
}

/// One `FAIL` line.
fn fail(out: &mut Vec<String>, text: impl Into<String>) {
    out.push(format!("FAIL {}", text.into()));
}

/// Parse a `review` finding's `location` into a repository-relative path:
/// strip trailing `:<digit>...` or `:L<digit>...` pieces and leading `./`,
/// rejecting empty, absolute or `..` paths.
fn parse_nit_location(location: &str) -> Option<String> {
    let mut path = location;
    while let Some(index) = path.rfind(':') {
        let suffix = &path[index + 1..];
        let after_l = suffix.strip_prefix('L');
        let digits = match after_l {
            Some(rest) => rest.starts_with(|letter: char| letter.is_ascii_digit()),
            None => suffix.starts_with(|letter: char| letter.is_ascii_digit()),
        };
        if !digits {
            break;
        }
        path = &path[..index];
    }
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    if path.is_empty() || path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return None;
    }
    Some(path.to_string())
}

/// A 40-character lowercase hex commit id.
fn is_hex_commit(value: &str) -> bool {
    value.len() == 40 && is_lower_hex(value)
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_valid_base_name(base: &str) -> bool {
    if base.is_empty()
        || base.starts_with('/')
        || base.ends_with('/')
        || base.contains("//")
        || base.contains("..")
        || base.contains(".lock")
        || base.contains("@{")
        || base.bytes().any(|byte| byte <= 0x20 || byte == 0x7f)
        || base
            .bytes()
            .any(|byte| matches!(byte, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\'))
    {
        return false;
    }
    base.split('/').all(|component| {
        !component.is_empty() && !component.starts_with('.') && !component.ends_with('.')
    })
}

fn is_octal_mode(value: &str) -> bool {
    value.len() == 6 && value.bytes().all(|byte| (b'0'..=b'7').contains(&byte))
}

fn is_lower_hex_oid(value: &str) -> bool {
    value.len() >= 40 && is_lower_hex(value)
}

/// Resolve `spec` to a pinned 40-character commit SHA with `git rev-parse`.
fn git_resolve_commit(spec: &str) -> Result<String, String> {
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", spec])
        .output()
        .map_err(|error| format!("cannot run git rev-parse: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot resolve commit {spec}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| format!("git rev-parse {spec} returned non-UTF-8 output"))?;
    let commit = stdout.trim().to_string();
    if !is_hex_commit(&commit) {
        return Err(format!(
            "git rev-parse {spec} did not return a 40-character hex commit"
        ));
    }
    Ok(commit)
}

/// `true`/`false` from `git merge-base --is-ancestor`; any other exit fails closed.
fn git_is_ancestor(ancestor: &str, descendant: &str) -> Result<bool, String> {
    let output = Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .output()
        .map_err(|error| format!("cannot run git merge-base --is-ancestor: {error}"))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!(
            "git merge-base --is-ancestor {ancestor} {descendant} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

/// Require exactly one merge base between `left` and `right`.
fn git_unique_merge_base(left: &str, right: &str) -> Result<String, String> {
    let output = Command::new("git")
        .args(["merge-base", "--all", left, right])
        .output()
        .map_err(|error| format!("cannot run git merge-base --all: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git merge-base --all {left} {right} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| format!("git merge-base --all {left} {right} returned non-UTF-8 output"))?;
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Err(format!("no merge base between {left} and {right}"));
    }
    if lines.len() > 1 {
        return Err(format!("multiple merge bases between {left} and {right}"));
    }
    if !is_hex_commit(lines[0]) {
        return Err(format!(
            "git merge-base --all {left} {right} returned an invalid commit"
        ));
    }
    Ok(lines[0].to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TreeDiffEntry {
    old_mode: String,
    new_mode: String,
    old_oid: String,
    new_oid: String,
    status: String,
}

/// `git diff-tree -r --no-renames --no-abbrev --raw -z from to --` keyed by path.
fn git_diff_tree_raw(from: &str, to: &str) -> Result<BTreeMap<String, TreeDiffEntry>, String> {
    let output = Command::new("git")
        .args([
            "-c",
            "core.quotePath=false",
            "-c",
            "diff.renames=false",
            "diff-tree",
            "-r",
            "--no-renames",
            "--no-abbrev",
            "--raw",
            "-z",
            from,
            to,
            "--",
        ])
        .output()
        .map_err(|error| format!("cannot run git diff-tree: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git diff-tree {from} {to} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = output.stdout;
    if stdout.is_empty() {
        return Ok(BTreeMap::new());
    }
    if stdout.last() != Some(&0) {
        return Err(format!(
            "git diff-tree {from} {to} output is not NUL-terminated"
        ));
    }
    let body = &stdout[..stdout.len() - 1];
    let fields: Vec<&[u8]> = body.split(|byte| *byte == 0).collect();
    if !fields.len().is_multiple_of(2) {
        return Err(format!(
            "git diff-tree {from} {to} returned an odd number of NUL-delimited fields"
        ));
    }
    let mut entries: BTreeMap<String, TreeDiffEntry> = BTreeMap::new();
    for pair in fields.chunks(2) {
        let meta = std::str::from_utf8(pair[0])
            .map_err(|_| format!("git diff-tree {from} {to} returned non-UTF-8 metadata"))?;
        let Some(rest) = meta.strip_prefix(':') else {
            return Err(format!(
                "git diff-tree {from} {to} metadata does not start with ':'"
            ));
        };
        let parts: Vec<&str> = rest.split(' ').collect();
        if parts.len() != 5 {
            return Err(format!(
                "git diff-tree {from} {to} metadata has {} fields",
                parts.len()
            ));
        }
        let (old_mode, new_mode, old_oid, new_oid, status) =
            (parts[0], parts[1], parts[2], parts[3], parts[4]);
        if !is_octal_mode(old_mode) || !is_octal_mode(new_mode) {
            return Err(format!(
                "git diff-tree {from} {to} returned an invalid file mode"
            ));
        }
        if !is_lower_hex_oid(old_oid) || !is_lower_hex_oid(new_oid) {
            return Err(format!(
                "git diff-tree {from} {to} returned an invalid object id"
            ));
        }
        if !matches!(status, "A" | "D" | "M" | "T") {
            return Err(format!(
                "git diff-tree {from} {to} returned unsupported status {status:?}"
            ));
        }
        let path = std::str::from_utf8(pair[1])
            .map_err(|_| format!("git diff-tree {from} {to} path is not valid UTF-8"))?;
        if path.is_empty() {
            return Err(format!("git diff-tree {from} {to} returned an empty path"));
        }
        let entry = TreeDiffEntry {
            old_mode: old_mode.to_string(),
            new_mode: new_mode.to_string(),
            old_oid: old_oid.to_string(),
            new_oid: new_oid.to_string(),
            status: status.to_string(),
        };
        if entries.insert(path.to_string(), entry).is_some() {
            return Err(format!(
                "git diff-tree {from} {to} returned duplicate path {path:?}"
            ));
        }
    }
    Ok(entries)
}

/// Verify the post-`G` first-parent polish spine ending at `key`: linear or a
/// sequence of clean merges whose second parent lies on `base_tip`.
fn verify_polish_history(
    g: &str,
    key: &str,
    base_tip: &str,
    base_name: &str,
) -> Result<(), String> {
    let output = Command::new("git")
        .args(["rev-list", "--parents", key, "--not", g, base_tip])
        .output()
        .map_err(|error| format!("cannot run git rev-list: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git rev-list {key} --not {g} {base_tip} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| "git rev-list returned non-UTF-8 output".to_string())?;
    let mut commits: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in stdout.lines() {
        let mut tokens = line.split_whitespace();
        let Some(commit) = tokens.next() else {
            return Err("git rev-list returned an empty line".to_string());
        };
        if !is_hex_commit(commit) {
            return Err(format!(
                "git rev-list returned an invalid commit {commit:?}"
            ));
        }
        let mut parents = Vec::new();
        for parent in tokens {
            if !is_hex_commit(parent) {
                return Err(format!(
                    "git rev-list returned an invalid parent {parent:?}"
                ));
            }
            parents.push(parent.to_string());
        }
        if commits.insert(commit.to_string(), parents).is_some() {
            return Err(format!("git rev-list returned duplicate commit {commit}"));
        }
    }
    if commits.is_empty() {
        return Err(format!("no commits between {g} and {key}"));
    }
    if !commits.contains_key(key) {
        return Err(format!("git rev-list did not include {key}"));
    }
    let mut cur = key.to_string();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    while cur != g {
        if !visited.insert(cur.clone()) {
            return Err(format!("polish history has a cycle at {cur}"));
        }
        let Some(parents) = commits.get(&cur) else {
            return Err(format!(
                "commit {cur} is not on the polish history from {g} to {key}"
            ));
        };
        match parents.as_slice() {
            [] => {
                return Err(format!(
                    "commit {cur} is a root commit on the polish history"
                ));
            }
            [p1] => {
                if p1 != g && !commits.contains_key(p1) {
                    return Err(format!(
                        "commit {cur} first parent {p1} is not on the polish spine from {g} to {key}"
                    ));
                }
                cur = p1.clone();
            }
            [p1, p2] => {
                if p1 != g && !commits.contains_key(p1) {
                    return Err(format!(
                        "merge {cur} first parent {p1} is not on the polish spine from {g} to {key}"
                    ));
                }
                if !git_is_ancestor(p2, base_tip)? {
                    return Err(format!(
                        "merge {cur} second parent {p2} is not an ancestor of origin/{base_name}"
                    ));
                }
                let merge_base = git_unique_merge_base(p1, p2)?;
                if git_diff_tree_raw(p1, &cur)? != git_diff_tree_raw(&merge_base, p2)? {
                    return Err(format!(
                        "merge {cur} does not cleanly apply its second parent's diff"
                    ));
                }
                cur = p1.clone();
            }
            _ => {
                return Err(format!(
                    "merge {cur} is an octopus merge with {} parents",
                    parents.len()
                ));
            }
        }
    }
    if visited.len() != commits.len() {
        return Err(format!(
            "polish history from {g} to {key} contains side-branch commits"
        ));
    }
    Ok(())
}

/// Parse `EVID/polish-nits-<key>.md` and return its `Base-Gate-Head` `G`.
fn parse_polish_nits(path: &Path, key: &str) -> Result<String, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > 65536 {
        return Err(format!("{} is larger than 65536 bytes", path.display()));
    }
    let bytes =
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let text =
        String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8", path.display()))?;
    let mut base: Option<String> = None;
    let mut heads: Vec<String> = Vec::new();
    let mut checks = false;
    let mut nits_verified = false;
    for raw in pytext::universal_lines(&text) {
        let line = pytext::py_strip(raw);
        if let Some(rest) = line.strip_prefix("Base-Gate-Head:") {
            if base.is_some() {
                return Err("duplicate Base-Gate-Head line".to_string());
            }
            let value = pytext::py_strip(rest).to_string();
            if !is_hex_commit(&value) {
                return Err("Base-Gate-Head is not a 40-character hex commit".to_string());
            }
            base = Some(value);
        } else if let Some(rest) = line.strip_prefix("Head:") {
            heads.push(pytext::py_strip(rest).to_string());
        } else if let Some(rest) = line.strip_prefix("Checks:")
            && !pytext::py_strip(rest).is_empty()
        {
            checks = true;
        } else if let Some(rest) = line.strip_prefix("Nits-Verified:")
            && !pytext::py_strip(rest).is_empty()
        {
            nits_verified = true;
        }
    }
    let Some(base) = base else {
        return Err("missing Base-Gate-Head line".to_string());
    };
    if base == key {
        return Err("Base-Gate-Head equals Head".to_string());
    }
    if heads.len() != 1 {
        return Err("polish-nits file needs exactly one Head line".to_string());
    }
    if heads[0] != key {
        return Err("Head does not match the reviewed head".to_string());
    }
    if !checks {
        return Err("missing non-empty Checks line".to_string());
    }
    if !nits_verified {
        return Err("missing non-empty Nits-Verified line".to_string());
    }
    Ok(base)
}

const DOCS_ONLY_ALLOWLIST: [&str; 3] = [
    "docs/updates.md",
    "docs/architecture/rendering-route-inventory.json",
    "docs/architecture/rendering-strategy.md",
];

const DOCS_ONLY_UPDATES_FRAGMENTS_PREFIX: &str = "docs/updates/fragments/";

fn is_docs_only_mode(mode: &str) -> bool {
    matches!(mode, "100644" | "000000")
}

/// Allow only direct, non-hidden `.md` files under `docs/updates/fragments/`,
/// rejecting nested paths, path traversal, blank stems and control characters.
fn is_updates_fragment_path(path: &str) -> bool {
    let Some(filename) = path.strip_prefix(DOCS_ONLY_UPDATES_FRAGMENTS_PREFIX) else {
        return false;
    };
    let Some(stem) = filename.strip_suffix(".md") else {
        return false;
    };
    !stem.is_empty()
        && !stem.trim().is_empty()
        && !filename.starts_with('.')
        && !filename.contains('/')
        && !filename.contains('\\')
        && !filename.contains("..")
        && !filename.bytes().any(|byte| byte <= 0x1f || byte == 0x7f)
}

fn is_docs_only_path(path: &str) -> bool {
    (DOCS_ONLY_ALLOWLIST.contains(&path) || is_updates_fragment_path(path))
        && !implement::is_lockfile(path)
        && !implement::is_package_manifest(path)
        && !implement::is_agent_config(path)
        && !path.to_ascii_lowercase().starts_with(".github/")
}

fn entry_modes_regular(entry: Option<&TreeDiffEntry>) -> bool {
    entry.is_none_or(|item| is_docs_only_mode(&item.old_mode) && is_docs_only_mode(&item.new_mode))
}

/// Verify the post-`G` first-parent spine ending at `key` consists strictly of
/// 2-parent merges of `origin/<base>`, with every merge-resolution delta staying
/// inside [`is_docs_only_path`] and regular file modes.
fn verify_docs_only_merge_history(
    g: &str,
    key: &str,
    base_tip: &str,
    base_name: &str,
) -> Result<(), String> {
    let output = Command::new("git")
        .args(["rev-list", "--parents", key, "--not", g, base_tip])
        .output()
        .map_err(|error| format!("cannot run git rev-list: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git rev-list {key} --not {g} {base_tip} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|_| "git rev-list returned non-UTF-8 output".to_string())?;
    let mut commits: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in stdout.lines() {
        let mut tokens = line.split_whitespace();
        let Some(commit) = tokens.next() else {
            return Err("git rev-list returned an empty line".to_string());
        };
        if !is_hex_commit(commit) {
            return Err(format!(
                "git rev-list returned an invalid commit {commit:?}"
            ));
        }
        let mut parents = Vec::new();
        for parent in tokens {
            if !is_hex_commit(parent) {
                return Err(format!(
                    "git rev-list returned an invalid parent {parent:?}"
                ));
            }
            parents.push(parent.to_string());
        }
        if commits.insert(commit.to_string(), parents).is_some() {
            return Err(format!("git rev-list returned duplicate commit {commit}"));
        }
    }
    if commits.is_empty() {
        return Err(format!("no commits between {g} and {key}"));
    }
    if !commits.contains_key(key) {
        return Err(format!("git rev-list did not include {key}"));
    }
    let mut cur = key.to_string();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    while cur != g {
        if !visited.insert(cur.clone()) {
            return Err(format!("docs-only-merge history has a cycle at {cur}"));
        }
        let Some(parents) = commits.get(&cur) else {
            return Err(format!(
                "commit {cur} is not on the docs-only-merge spine from {g} to {key}"
            ));
        };
        match parents.as_slice() {
            [p1, p2] => {
                if p1 != g && !commits.contains_key(p1) {
                    return Err(format!(
                        "merge {cur} first parent {p1} is not on the spine from {g} to {key}"
                    ));
                }
                if git_is_ancestor(p2, p1)? {
                    return Err(format!(
                        "merge {cur} second parent {p2} is already an ancestor of {p1}"
                    ));
                }
                if !git_is_ancestor(p2, base_tip)? {
                    return Err(format!(
                        "merge {cur} second parent {p2} is not an ancestor of origin/{base_name}"
                    ));
                }
                let merge_base = git_unique_merge_base(p1, p2)?;
                let merge_diff = git_diff_tree_raw(p1, &cur)?;
                let incoming_diff = git_diff_tree_raw(&merge_base, p2)?;
                for path in merge_diff.keys().chain(incoming_diff.keys()) {
                    let left = merge_diff.get(path);
                    let right = incoming_diff.get(path);
                    if left != right {
                        if !is_docs_only_path(path) {
                            return Err(format!(
                                "merge {cur} delta touches non-allowlisted path {path}"
                            ));
                        }
                        if !entry_modes_regular(left) || !entry_modes_regular(right) {
                            return Err(format!(
                                "merge {cur} delta has non-regular file mode on {path}"
                            ));
                        }
                    }
                }
                cur = p1.clone();
            }
            other => {
                return Err(format!(
                    "commit {cur} is not a 2-parent merge (has {} parents)",
                    other.len()
                ));
            }
        }
    }
    if visited.len() != commits.len() {
        return Err(format!(
            "docs-only-merge history from {g} to {key} contains side-branch commits"
        ));
    }
    Ok(())
}

struct DocsOnlyCarry {
    base_head: String,
    gates: BTreeMap<String, (i64, Value)>,
}

struct PolishCarry {
    base_head: String,
    gates: BTreeMap<String, (i64, Value)>,
}

// ---------------------------------------------------------------------------
// Tier floor
// ---------------------------------------------------------------------------

/// `re.findall(r"\bTier:\s*\**\s*(low|medium|high)\b", text, re.I)`, lowercased.
///
/// CPython's `\s` is `str.isspace`, its `\b` is `str.isalnum()`, and its `re.I`
/// folds U+0130/U+0131 onto `i`, U+017F onto `s` and U+212A onto `k`; all three
/// are applied per character here. The helper then lowercases the *matched text*
/// with `str.lower()` and looks it up in `RANK`, so a tier spelled with a dotted
/// or dotless `i` is a `KeyError` there — a hard failure, mirrored here.
fn tier_lines(path: &str) -> Result<Vec<String>, String> {
    let Some(text) = pytext::read_text(Path::new(path)) else {
        return Ok(Vec::new());
    };
    let letters: Vec<char> = text.chars().collect();
    let mut found: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index + 5 <= letters.len() {
        let keyword_folds = letters[index..index + 5]
            .iter()
            .map(|letter| pytext::ignore_case(*letter))
            .eq("tier:".chars());
        let at_boundary = index == 0 || !pytext::is_word_char(letters[index - 1]);
        if keyword_folds && at_boundary {
            let mut cursor = index + 5;
            while cursor < letters.len() && pytext::py_isspace(letters[cursor]) {
                cursor += 1;
            }
            while cursor < letters.len() && letters[cursor] == '*' {
                cursor += 1;
            }
            while cursor < letters.len() && pytext::py_isspace(letters[cursor]) {
                cursor += 1;
            }
            for word in ["low", "medium", "high"] {
                let end = cursor + word.len();
                let word_folds = end <= letters.len()
                    && letters[cursor..end]
                        .iter()
                        .map(|letter| pytext::ignore_case(*letter))
                        .eq(word.chars());
                let ends_at_boundary = end == letters.len()
                    || (end < letters.len() && !pytext::is_word_char(letters[end]));
                if word_folds && ends_at_boundary {
                    if letters[cursor..end]
                        .iter()
                        .any(|letter| matches!(*letter, '\u{130}' | '\u{131}'))
                    {
                        let spelled: String = letters[cursor..end].iter().collect();
                        return Err(format!(
                            "the tier {spelled} in {path} does not lowercase to a ranked tier"
                        ));
                    }
                    found.push(word.to_string());
                    break;
                }
            }
        }
        index += 1;
    }
    Ok(found)
}

fn tiers_command(plan: &str, recheck: &str) -> u8 {
    let (plans, checks) = match (tier_lines(plan), tier_lines(recheck)) {
        (Ok(plans), Ok(checks)) => (plans, checks),
        (Err(problem), _) | (_, Err(problem)) => {
            eprintln!("premerge_lib.py: tiers: {problem}");
            return 1;
        }
    };
    let highest = |values: &[String]| -> Option<String> {
        let mut best: Option<(u8, String)> = None;
        for value in values {
            let Some(order) = rank(value) else { continue };
            if best.as_ref().is_none_or(|(known, _)| order > *known) {
                best = Some((order, value.clone()));
            }
        }
        best.map(|(_, value)| value)
    };
    let plan_tier = highest(&plans);
    let check_tier = checks.last().cloned();
    let final_tier = match (&plan_tier, &check_tier) {
        (Some(plan), Some(check)) => {
            if rank(check) >= rank(plan) {
                Some(check.clone())
            } else {
                Some(plan.clone())
            }
        }
        _ => None,
    };
    let lower = match (&plan_tier, &check_tier) {
        (Some(plan), Some(check)) if rank(check) < rank(plan) => 1,
        _ => 0,
    };
    println!(
        "{} {} {} {lower}",
        final_tier.as_deref().unwrap_or("none"),
        check_tier.as_deref().unwrap_or("none"),
        plan_tier.as_deref().unwrap_or("none")
    );
    0
}

// ---------------------------------------------------------------------------
// Evidence audit
// ---------------------------------------------------------------------------

struct Evidence {
    cfg: Value,
    evid: PathBuf,
    key: String,
    tier: String,
    base: String,
    mode: String,
    rows: Vec<(usize, Value)>,
    plans: Vec<(usize, Value)>,
    epoch: i64,
    first_plan_after: Option<usize>,
    plan_ts: Option<i64>,
    plan_row: Option<Value>,
    task_rank: i64,
    /// A routing lookup that CPython would have raised on: the audit cannot be
    /// trusted, so nothing is printed and the command exits 1.
    fatal: std::cell::RefCell<Option<String>>,
    /// When true (preflight), emit `CARRY` lines without mutating `gates.log`.
    no_log_carry: bool,
}

impl Evidence {
    fn new(
        setup: &Setup,
        evid: &str,
        key: &str,
        tier: &str,
        base: &str,
        mode: &str,
        no_log_carry: bool,
    ) -> Self {
        let cfg = setup.cfg.clone().unwrap_or(Value::Object(Map::new()));
        Self {
            cfg,
            evid: PathBuf::from(evid),
            key: key.to_string(),
            tier: tier.to_string(),
            base: base.to_string(),
            mode: mode.to_string(),
            rows: Vec::new(),
            plans: Vec::new(),
            epoch: -1,
            first_plan_after: None,
            plan_ts: None,
            plan_row: None,
            task_rank: rank(tier).map(i64::from).unwrap_or(-1),
            fatal: std::cell::RefCell::new(None),
            no_log_carry,
        }
    }

    /// Record a routing failure: [`routing::allowed_efforts_for`] and
    /// [`routing::effort_for`] raise `ValueError` in Python for a tier the gate
    /// does not have, which ends the audit before it prints anything.
    fn record_fatal(&self, problem: String) {
        let mut slot = self.fatal.borrow_mut();
        if slot.is_none() {
            *slot = Some(problem);
        }
    }

    /// `routing.allowed_efforts_for(...)`, with a failure recorded as fatal.
    fn allowed_efforts(&self, gate: &str, tier: &str, ui: bool, route: &str) -> BTreeSet<String> {
        match routing::allowed_efforts_for(&self.cfg, gate, tier, ui, Some(route)) {
            Ok(efforts) => efforts,
            Err(problem) => {
                self.record_fatal(problem);
                BTreeSet::new()
            }
        }
    }

    /// `routing.effort_for(...)`, with a failure recorded as fatal.
    fn routed_effort(
        &self,
        gate: &str,
        tier: &str,
        triggered: bool,
        ui: bool,
        route: Option<&str>,
    ) -> Option<String> {
        match routing::effort_for(&self.cfg, gate, tier, triggered, ui, route) {
            Ok(effort) => Some(effort),
            Err(problem) => {
                self.record_fatal(problem);
                None
            }
        }
    }

    /// `calendar.timegm(time.strptime(ts))`, `None` when the row has no usable
    /// timestamp.
    fn ep(&self, row: &Value) -> Option<i64> {
        pytext::parse_timestamp(&or_str(row.get("ts")))
    }

    fn live(&self, index: usize) -> bool {
        self.epoch < 0
            || self
                .first_plan_after
                .is_some_and(|after| index as i64 > after as i64)
    }

    /// The refusal `gate.sh` logs when an agent-config change forces the tier up
    /// from Low. It replaces the Low review in the raised-from-Low chronology,
    /// so every identity field is checked exactly and any missing one fails
    /// closed.
    fn is_agent_config_low_review_refusal(&self, index: usize, row: &Value) -> bool {
        let text = |field: &str| row.get(field).and_then(Value::as_str);
        let session = text("session_id").unwrap_or("");
        let parent = text("parent_thread_id").unwrap_or("");
        self.live(index)
            && text("gate") == Some("review")
            && text("tier") == Some("low")
            && text("status") == Some("invalid")
            && text("reason") == Some(AGENT_CONFIG_LOW_REFUSAL_REASON)
            && text("engine") == Some("t3-delegate")
            && text("key").is_some_and(|key| !key.is_empty())
            && !session.is_empty()
            && !parent.is_empty()
            && session != parent
    }

    fn fileof(&self, row: &Value, gate: &str) -> Option<PathBuf> {
        let path = self.evid.join(file_name_of(row));
        if !path.is_file() {
            return None;
        }
        let digest = pytext::sha256_file(&path);
        if row.get("file_sha256").and_then(Value::as_str) != Some(digest.as_str()) {
            return None;
        }
        if !gate_file_name(gate, &pytext::basename(&path)) {
            return None;
        }
        Some(path)
    }

    /// `sop(f)`: the gate file's `structured_output` object.
    fn sop(&self, path: &Path) -> Value {
        let Some(document) = pytext::read_text(path).and_then(|text| pytext::loads(&text)) else {
            return Value::Object(Map::new());
        };
        if !document.is_object() {
            return Value::Object(Map::new());
        }
        let inner = document
            .get("structured_output")
            .cloned()
            .unwrap_or(document);
        if inner.is_object() {
            inner
        } else {
            Value::Object(Map::new())
        }
    }

    /// `gmerge(base, sha)`: the merge-base and the sha256 of the full diff.
    fn gmerge(&self, base: &str, sha: &str) -> Option<(String, String)> {
        let output = Command::new("git")
            .args(["merge-base", &format!("origin/{base}"), sha])
            .output()
            .ok()?;
        let merge_base = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if merge_base.is_empty() {
            return None;
        }
        let diff = Command::new("git")
            .args(["diff", "--no-color", "--full-index", &merge_base, sha])
            .output()
            .ok()?;
        Some((merge_base, crate::task_protocol::sha256_hex(&diff.stdout)))
    }

    fn bound(&self, row: &Value, key: &str) -> bool {
        let head_ok = match row.get("head_sha") {
            None | Some(Value::Null) => true,
            Some(Value::String(text)) => text.is_empty() || text == key,
            _ => false,
        };
        if !head_ok
            || (!self.base.is_empty() && row.get("head_sha").and_then(Value::as_str) != Some(key))
        {
            return false;
        }
        if self.base.is_empty() {
            return true;
        }
        let Some((merge_base, diff)) = self.gmerge(&self.base, key) else {
            return false;
        };
        row.get("base_ref").and_then(Value::as_str) == Some(&format!("origin/{}", self.base))
            && row.get("base_sha").and_then(Value::as_str) == Some(merge_base.as_str())
            && row.get("diff_sha256").and_then(Value::as_str) == Some(diff.as_str())
    }

    fn jsonok(&self, row: &Value, gate: &str, key: &str) -> Option<PathBuf> {
        let file = self.fileof(row, gate)?;
        let document = self.sop(&file);
        let findings = match document.get("findings") {
            Some(value) if truthy(value) => value.clone(),
            _ => Value::Array(Vec::new()),
        };
        if document.get("gate").and_then(Value::as_str) != Some(gate)
            || document.get("verdict").and_then(Value::as_str) != Some("pass")
        {
            return None;
        }
        let head = pytext::py_str(
            document
                .get("head_sha")
                .unwrap_or(&Value::String(String::new())),
        );
        if head != key {
            return None;
        }
        let items = findings.as_array()?;
        if items.iter().any(|item| {
            !item.is_object() || item.get("severity").and_then(Value::as_str) == Some("important")
        }) {
            return None;
        }
        Some(file)
    }

    /// `gdiff(sha)`: the diff with every hunk header collapsed to `@@`.
    ///
    /// Python decodes the bytes with `surrogateescape`, which is injective, so
    /// comparing the rendered text is comparing the raw bytes. Keeping the bytes
    /// keeps a path or a hunk body that is not UTF-8 comparable instead of
    /// folding it to U+FFFD.
    fn gdiff(&self, sha: &str) -> Option<Vec<u8>> {
        let (merge_base, _) = self.gmerge(&self.base, sha)?;
        let output = Command::new("git")
            .args([
                "diff",
                "--no-color",
                "--full-index",
                "--binary",
                &merge_base,
                sha,
            ])
            .output()
            .ok()?;
        let mut rendered: Vec<Vec<u8>> = Vec::new();
        for line in output.stdout.split(|byte| *byte == b'\n') {
            if line.starts_with(b"@@ ") && line[3..].windows(3).any(|part| part == b" @@") {
                rendered.push(b"@@".to_vec());
            } else {
                rendered.push(line.to_vec());
            }
        }
        Some(rendered.join(&b'\n'))
    }

    fn is_reactive(&self, index: usize, gate: &str) -> bool {
        if gate != "review" && gate != "security" {
            return false;
        }
        if self.epoch >= 0 && index as i64 > self.epoch {
            return true;
        }
        let after_epoch = self
            .plans
            .iter()
            .filter(|(position, _)| {
                (*position as i64) > self.epoch && (*position as i64) < index as i64
            })
            .map(|(position, _)| *position as i64)
            .max()
            .map_or(-1, |value| value + 1);
        let start = std::cmp::max(self.epoch + 1, after_epoch);
        let mut prior_ok = 0usize;
        let mut prior_fail = false;
        for (position, row) in &self.rows {
            let position = *position as i64;
            if position < start || position >= index as i64 {
                continue;
            }
            if row.get("gate").and_then(Value::as_str) != Some(gate)
                || row.get("status").and_then(Value::as_str) != Some("ok")
            {
                continue;
            }
            prior_ok += 1;
            if row.get("verdict").and_then(Value::as_str) == Some("fail") {
                prior_fail = true;
            }
        }
        prior_ok >= 2 && prior_fail
    }

    /// Validate a Conductor-verified, merge-aware `polish-nits` carry from `G` to `key`.
    fn polish_carry(
        &self,
        key: &str,
        gates: &[&str],
        implementation: &[Value],
        active_plan_sha: &str,
    ) -> Result<PolishCarry, String> {
        if !is_hex_commit(key) {
            return Err("Head is not a 40-character lowercase hex commit".to_string());
        }
        let polish_file = self.evid.join(format!("polish-nits-{key}.md"));
        let g = parse_polish_nits(&polish_file, key)?;
        if !is_valid_base_name(&self.base) {
            return Err(format!("invalid base name {:?}", self.base));
        }
        let base_tip =
            git_resolve_commit(&format!("refs/remotes/origin/{}^{{commit}}", self.base))?;
        if !git_is_ancestor(&g, key)? {
            return Err(format!("{g} is not an ancestor of {key}"));
        }
        if git_is_ancestor(key, &base_tip)? {
            return Err(format!(
                "{key} is already an ancestor of origin/{}",
                self.base
            ));
        }
        let g_merge = git_unique_merge_base(&base_tip, &g)?;
        let h_merge = git_unique_merge_base(&base_tip, key)?;
        if !git_is_ancestor(&g_merge, &h_merge)? {
            return Err(format!(
                "merge-base {g_merge} is not an ancestor of {h_merge}"
            ));
        }
        verify_polish_history(&g, key, &base_tip, &self.base)?;
        let mut passing: BTreeMap<String, (i64, Value)> = BTreeMap::new();
        let mut nit_finding_files: BTreeSet<String> = BTreeSet::new();
        let mut gate_ts_min = i64::MAX;
        let mut gate_ts_max = i64::MIN;
        for &gate in gates {
            let mut found: Option<(usize, Value)> = None;
            for (index, row) in &self.rows {
                if row.get("gate").and_then(Value::as_str) == Some(gate)
                    && row.get("key").and_then(Value::as_str) == Some(g.as_str())
                    && matches!(
                        row.get("status").and_then(Value::as_str),
                        Some("ok" | "fail")
                    )
                    && self.live(*index)
                {
                    found = Some((*index, row.clone()));
                }
            }
            let Some((idx, row)) = found else {
                return Err(format!("no {gate} row at {g}"));
            };
            if self.rows.iter().any(|(index, other)| {
                *index > idx
                    && self.live(*index)
                    && other.get("gate").and_then(Value::as_str) == Some(gate)
                    && matches!(
                        other.get("status").and_then(Value::as_str),
                        Some("ok" | "fail")
                    )
            }) {
                return Err(format!("{gate} has a later live run after {g}"));
            }
            if row.get("status").and_then(Value::as_str) != Some("ok") {
                return Err(format!("the {gate} run at {g} did not pass"));
            }
            if row.get("verdict").and_then(Value::as_str) != Some("pass") {
                return Err(format!("the {gate} run at {g} did not pass"));
            }
            let Some(file) = self.jsonok(&row, gate, &g) else {
                return Err(format!(
                    "{gate}-{g}.json is missing, failing, or has an important finding"
                ));
            };
            if let Some(problem) = self.prov(&row, gate, None, self.is_reactive(idx, gate)) {
                return Err(format!("{gate} provenance: {problem}"));
            }
            if rank_or(row.get("tier")) < self.task_rank {
                return Err(format!("the {gate} row tier at {g} is below {}", self.tier));
            }
            if !self.bound(&row, &g) {
                return Err(format!("{gate} at {g} is not bound to its diff"));
            }
            let Some(ts) = self.ep(&row) else {
                return Err(format!("the {gate} row at {g} has no parseable ts"));
            };
            let document = self.sop(&file);
            let nit_items: Vec<&Value> = document
                .get("findings")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| item.get("severity").and_then(Value::as_str) == Some("nit"))
                        .collect()
                })
                .unwrap_or_default();
            if gate == "review" {
                if nit_items.is_empty() {
                    return Err(format!("review at {g} reported no nit finding"));
                }
                for finding in &nit_items {
                    let Some(location) = finding.get("location").and_then(Value::as_str) else {
                        return Err("a review nit finding has no location".to_string());
                    };
                    let Some(path) = parse_nit_location(location) else {
                        return Err(format!("invalid review nit location {location:?}"));
                    };
                    nit_finding_files.insert(path);
                }
            }
            if self.tier == "high" && gate == "security" && !nit_items.is_empty() {
                return Err(format!(
                    "security at {g} reported {} nit finding(s)",
                    nit_items.len()
                ));
            }
            gate_ts_min = gate_ts_min.min(ts);
            gate_ts_max = gate_ts_max.max(ts);
            passing.insert(gate.to_string(), (ts, row));
        }
        if active_plan_sha.is_empty() {
            return Err("no active plan sha256 for the polish-nits row".to_string());
        }
        let done_entries: Vec<(usize, &Value)> = implementation
            .iter()
            .enumerate()
            .filter(|(_, row)| row.get("status").and_then(Value::as_str) == Some("done"))
            .collect();
        if done_entries.iter().any(|(_, row)| self.ep(row).is_none()) {
            return Err("a done implementation row has no parseable ts".to_string());
        }
        let post_g_polish: Vec<(usize, &Value)> = done_entries
            .iter()
            .filter(|(_, row)| {
                row.get("step").and_then(Value::as_str) == Some("polish-nits")
                    && self.ep(row).is_some_and(|ts| ts >= gate_ts_max)
            })
            .map(|(index, row)| (*index, *row))
            .collect();
        if post_g_polish.is_empty() {
            return Err(
                "no polish-nits done row at or after the gate matches the active plan".to_string(),
            );
        }
        if post_g_polish
            .iter()
            .any(|(_, row)| row.get("plan_sha256").and_then(Value::as_str) != Some(active_plan_sha))
        {
            return Err("a polish-nits done row does not match the active plan".to_string());
        }
        let first_polish = post_g_polish
            .iter()
            .map(|(index, _)| *index)
            .min()
            .unwrap_or(usize::MAX);
        if done_entries.iter().any(|(index, row)| {
            row.get("step").and_then(Value::as_str) != Some("polish-nits")
                && (self.ep(row).is_none_or(|ts| ts > gate_ts_min) || *index > first_polish)
        }) {
            return Err(
                "a non-polish-nits done row ran after the gate or after polish-nits".to_string(),
            );
        }
        let mut impl_polish_files: BTreeSet<String> = BTreeSet::new();
        for (_, row) in &post_g_polish {
            let Some(Value::Array(items)) = row.get("files") else {
                return Err("a polish-nits done row has no files array".to_string());
            };
            for item in items {
                let Some(path) = item.as_str() else {
                    return Err("a polish-nits row files entry is not a string".to_string());
                };
                impl_polish_files.insert(path.to_string());
            }
        }
        let gated_entries = git_diff_tree_raw(&g_merge, &g)?;
        let head_entries = git_diff_tree_raw(&h_merge, key)?;
        let base_entries = if g_merge == h_merge {
            BTreeMap::new()
        } else {
            git_diff_tree_raw(&g_merge, &h_merge)?
        };
        let mut polish_diff_files: BTreeSet<String> = BTreeSet::new();
        for path in gated_entries.keys().chain(head_entries.keys()) {
            if gated_entries.get(path) != head_entries.get(path) {
                polish_diff_files.insert(path.clone());
            }
        }
        if polish_diff_files.is_empty() {
            return Err(format!("polish diff between {g} and {key} is empty"));
        }
        for path in &polish_diff_files {
            if base_entries.contains_key(path) {
                return Err(format!(
                    "{path} was also modified on origin/{} between {g_merge} and {h_merge}",
                    self.base
                ));
            }
            if !impl_polish_files.contains(path) {
                return Err(format!("{path} was not changed by a polish-nits row"));
            }
            if !gated_entries.contains_key(path) && !nit_finding_files.contains(path) {
                return Err(format!(
                    "{path} is outside the gated diff and nit finding files"
                ));
            }
            if implement::is_lockfile(path) {
                return Err(format!("{path} is a lockfile"));
            }
            if implement::is_package_manifest(path) {
                return Err(format!("{path} is a package manifest"));
            }
            if self.tier == "low" && implement::is_agent_config(path) {
                return Err(format!(
                    "{path} is agent config or .github/ on the {} tier",
                    self.tier
                ));
            }
            if (self.tier == "low" || self.tier == "medium")
                && path.to_ascii_lowercase().starts_with(".github/")
            {
                return Err(format!(
                    "{path} is agent config or .github/ on the {} tier",
                    self.tier
                ));
            }
        }
        Ok(PolishCarry {
            base_head: g,
            gates: passing,
        })
    }

    /// Validate a `docs-only-merge` carry from the newest passing ancestor `G` to `key`.
    fn docs_only_merge_carry(
        &self,
        key: &str,
        gates: &[&str],
        implementation: &[Value],
    ) -> Result<Option<DocsOnlyCarry>, String> {
        if !is_hex_commit(key) || !is_valid_base_name(&self.base) {
            return Ok(None);
        }
        let base_tip =
            git_resolve_commit(&format!("refs/remotes/origin/{}^{{commit}}", self.base))?;
        if git_is_ancestor(key, &base_tip)? {
            return Ok(None);
        }
        let done_rows: Vec<&Value> = implementation
            .iter()
            .filter(|row| row.get("status").and_then(Value::as_str) == Some("done"))
            .collect();
        if done_rows.iter().any(|row| self.ep(row).is_none()) {
            return Ok(None);
        }
        // Collect unique candidate commit keys in newest-first order.
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut candidates: Vec<String> = Vec::new();
        for (index, row) in self.rows.iter().rev() {
            if !self.live(*index)
                || row.get("status").and_then(Value::as_str) != Some("ok")
                || row.get("verdict").and_then(Value::as_str) != Some("pass")
            {
                continue;
            }
            let Some(gate) = row.get("gate").and_then(Value::as_str) else {
                continue;
            };
            if !gates.contains(&gate) {
                continue;
            }
            let Some(other) = row.get("key").and_then(Value::as_str) else {
                continue;
            };
            if other == key || !is_hex_commit(other) || !seen.insert(other.to_string()) {
                continue;
            }
            candidates.push(other.to_string());
        }
        for g in candidates {
            if !git_is_ancestor(&g, key)? {
                continue;
            }
            let mut passing: BTreeMap<String, (i64, Value)> = BTreeMap::new();
            let mut gate_ts_min = i64::MAX;
            let mut all_ok = true;
            for &gate in gates {
                let mut found: Option<(usize, Value)> = None;
                for (index, row) in &self.rows {
                    if row.get("gate").and_then(Value::as_str) == Some(gate)
                        && row.get("key").and_then(Value::as_str) == Some(g.as_str())
                        && matches!(
                            row.get("status").and_then(Value::as_str),
                            Some("ok" | "fail")
                        )
                        && self.live(*index)
                    {
                        found = Some((*index, row.clone()));
                    }
                }
                let Some((idx, row)) = found else {
                    all_ok = false;
                    break;
                };
                if self.rows.iter().any(|(index, other)| {
                    *index > idx
                        && self.live(*index)
                        && other.get("gate").and_then(Value::as_str) == Some(gate)
                        && matches!(
                            other.get("status").and_then(Value::as_str),
                            Some("ok" | "fail")
                        )
                }) {
                    all_ok = false;
                    break;
                }
                if row.get("status").and_then(Value::as_str) != Some("ok")
                    || row.get("verdict").and_then(Value::as_str) != Some("pass")
                    || self.jsonok(&row, gate, &g).is_none()
                    || self
                        .prov(&row, gate, None, self.is_reactive(idx, gate))
                        .is_some()
                    || rank_or(row.get("tier")) < self.task_rank
                    || !self.bound(&row, &g)
                {
                    all_ok = false;
                    break;
                }
                let Some(ts) = self.ep(&row) else {
                    all_ok = false;
                    break;
                };
                gate_ts_min = gate_ts_min.min(ts);
                passing.insert(gate.to_string(), (ts, row));
            }
            if !all_ok {
                continue;
            }
            if done_rows
                .iter()
                .any(|row| self.ep(row).is_none_or(|ts| ts > gate_ts_min))
            {
                continue;
            }
            let g_merge = git_unique_merge_base(&base_tip, &g)?;
            let h_merge = git_unique_merge_base(&base_tip, key)?;
            if g_merge == h_merge || !git_is_ancestor(&g_merge, &h_merge)? {
                continue;
            }
            if verify_docs_only_merge_history(&g, key, &base_tip, &self.base).is_err() {
                continue;
            }
            let gated_entries = git_diff_tree_raw(&g_merge, &g)?;
            let head_entries = git_diff_tree_raw(&h_merge, key)?;
            let mut effective_delta: BTreeSet<String> = BTreeSet::new();
            for path in gated_entries.keys().chain(head_entries.keys()) {
                if gated_entries.get(path) != head_entries.get(path) {
                    effective_delta.insert(path.clone());
                }
            }
            if effective_delta.is_empty() {
                continue;
            }
            let delta_ok = effective_delta.iter().all(|path| {
                is_docs_only_path(path)
                    && entry_modes_regular(gated_entries.get(path))
                    && entry_modes_regular(head_entries.get(path))
            });
            if !delta_ok {
                continue;
            }
            return Ok(Some(DocsOnlyCarry {
                base_head: g,
                gates: passing,
            }));
        }
        Ok(None)
    }

    /// `prov(d, g, tr, reactive)`: `Some(reason)` when the row's provenance does
    /// not satisfy the gate contract.
    ///
    /// `tr = tr or tier`: a missing, null or empty row tier is falsy in Python, so
    /// it falls back to the task tier instead of reaching the routing lookup as
    /// `""`.
    fn prov(&self, row: &Value, gate: &str, tier: Option<&str>, reactive: bool) -> Option<String> {
        let tier = tier.filter(|value| !value.is_empty()).unwrap_or(&self.tier);
        let ui = row.get("ui").cloned().unwrap_or(Value::Bool(false));
        if !ui.is_boolean() || (ui == Value::Bool(true) && !matches!(gate, "plan" | "review")) {
            return Some(format!("{gate} ui flag is not valid for this gate"));
        }
        let ui_flag = ui.as_bool().unwrap_or(false);
        if row.get("engine").and_then(Value::as_str) != Some("t3-delegate")
            || row.get("provenance_mode").and_then(Value::as_str) != Some("t3-verified")
        {
            return Some(format!("{gate} is not T3-verified"));
        }
        let session = or_str(row.get("session_id"));
        let parent = or_str(row.get("parent_thread_id"));
        if session.is_empty() || parent.is_empty() || session == parent {
            return Some(format!(
                "{gate} child session is missing or equals the parent"
            ));
        }
        let contracts = routing::gate_contracts(&self.cfg, gate, ui_flag).unwrap_or_default();
        let hit = contracts.iter().find(|contract| {
            row.get("route").and_then(Value::as_str) == Some(contract.route.as_str())
                && row.get("model").and_then(Value::as_str) == Some(contract.model.as_str())
        });
        let Some(hit) = hit else {
            let names: Vec<&str> = contracts
                .iter()
                .map(|contract| contract.route.as_str())
                .collect();
            return Some(format!(
                "{gate} route {} is not one of {}",
                pytext::py_repr(row.get("route").unwrap_or(&Value::Null)),
                names.join("/")
            ));
        };
        let account_ok = match row.get("account") {
            Some(Value::String(text)) => {
                !pytext::py_strip(text).is_empty()
                    && !text
                        .chars()
                        .any(|letter| pytext::py_isspace(letter) || (letter as u32) < 32)
            }
            _ => false,
        };
        if !account_ok {
            return Some(format!("{gate} account is missing or invalid"));
        }
        if row.get("driver_kind").is_some()
            && row.get("driver_kind").and_then(Value::as_str) != Some(hit.driver_kind.as_str())
        {
            return Some(format!("{gate} driver_kind is not {}", hit.driver_kind));
        }
        if let Some(triggers) = row.get("effort_triggers") {
            let malformed = match triggers.as_array() {
                None => true,
                Some(items) => items.iter().any(|item| match item.as_str() {
                    Some(tag) => !trigger_tag_ok(gate, tag),
                    None => true,
                }),
            };
            if malformed {
                return Some(format!("{gate} effort_triggers is malformed"));
            }
            let recorded = triggers.as_array().map(Vec::as_slice).unwrap_or_default();
            if !recorded.is_empty() && gate != "epoch" {
                let wanted = self.routed_effort(gate, tier, true, ui_flag, Some(&hit.route));
                if row.get("effort").and_then(Value::as_str) != wanted.as_deref() {
                    return Some(format!("{gate} effort_triggers require the trigger effort"));
                }
            }
        }
        if gate == "epoch" {
            let epoch_tier = row.get("tier").and_then(Value::as_str).unwrap_or("");
            if !matches!(epoch_tier, "medium" | "high")
                || rank(epoch_tier).unwrap_or(0) < rank(tier).unwrap_or(0)
            {
                return Some("epoch tier is below the task tier".to_string());
            }
            let wanted = self.routed_effort(gate, epoch_tier, false, false, Some(&hit.route));
            return if row.get("effort").and_then(Value::as_str) == wanted.as_deref() {
                None
            } else {
                Some("epoch effort does not match its tier".to_string())
            };
        }
        if reactive {
            let wanted = self.routed_effort(gate, tier, true, ui_flag, Some(&hit.route));
            return if row.get("effort").and_then(Value::as_str) == wanted.as_deref() {
                None
            } else {
                Some(format!(
                    "{gate} reactive effort {} is not {}",
                    pytext::py_repr(row.get("effort").unwrap_or(&Value::Null)),
                    wanted.unwrap_or_default()
                ))
            };
        }
        let allowed = self.allowed_efforts(gate, tier, ui_flag, &hit.route);
        if row
            .get("effort")
            .and_then(Value::as_str)
            .is_some_and(|effort| allowed.contains(effort))
        {
            return None;
        }
        Some(format!(
            "{gate} effort {} is not allowed at {tier}",
            pytext::py_repr(row.get("effort").unwrap_or(&Value::Null))
        ))
    }

    /// `pf(i, d)`: a plan row that names a real, matching plan file.
    fn plan_ok(&self, index: usize, row: &Value) -> bool {
        let name = format!("plan-{}.json", or_str(row.get("key")));
        let digest = or_str(row.get("file_sha256"));
        if or_str(row.get("file")) != name
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return false;
        }
        if self.fileof(row, "plan").is_some() {
            return true;
        }
        self.plans.iter().any(|(later, other)| {
            *later > index
                && other.get("key") == row.get("key")
                && or_str(other.get("file")) == name
                && self.fileof(other, "plan").is_some()
                && self
                    .prov(
                        other,
                        "plan",
                        other.get("tier").and_then(Value::as_str),
                        false,
                    )
                    .is_none()
        })
    }

    /// The whole audit: one `PASS`/`FAIL`/`CARRY` line per check.
    fn run(mut self) -> (Vec<String>, Option<String>) {
        let mut out: Vec<String> = Vec::new();
        let key = self.key.clone();
        let tier = self.tier.clone();
        let base = self.base.clone();
        let tid = pytext::basename(&pytext::abspath(&self.evid));

        let mut ids: BTreeMap<String, usize> = BTreeMap::new();
        let gate_rows = match rows(&self.evid.join("gates.log")) {
            Ok(rows) => rows,
            Err(problem) => {
                // CPython's `open(gates.log)` raises out of the audit.
                self.record_fatal(problem);
                return (out, self.fatal.into_inner());
            }
        };
        for (index, row) in gate_rows.iter().enumerate() {
            let number = index + 1;
            let Some(row) = row.as_ref().filter(|row| row.is_object()) else {
                fail(&mut out, format!("gates.log row {number} is not JSON"));
                continue;
            };
            self.rows.push((index, row.clone()));
            if row.get("status").and_then(Value::as_str) != Some("ok") {
                continue;
            }
            if !matches!(
                row.get("gate").and_then(Value::as_str),
                Some("plan" | "review" | "security" | "epoch")
            ) {
                continue;
            }
            let session = or_str(row.get("session_id"));
            let parent = or_str(row.get("parent_thread_id"));
            if session.is_empty() || parent.is_empty() || session == parent {
                fail(
                    &mut out,
                    format!(
                        "gates.log row {number} ({}) is not a child thread run",
                        field_text(row.get("gate"))
                    ),
                );
            } else if let Some(first) = ids.get(&session) {
                fail(
                    &mut out,
                    format!("gates.log row {number} reuses the child session of row {first}"),
                );
            } else {
                ids.insert(session, number);
            }
        }

        let mut auth: Vec<(usize, Value)> = Vec::new();
        let epoch_rows: Vec<(usize, Value)> = self
            .rows
            .iter()
            .filter(|(_, row)| {
                row.get("gate").and_then(Value::as_str) == Some("epoch")
                    && row.get("status").and_then(Value::as_str) == Some("ok")
                    && row.get("verdict").and_then(Value::as_str) == Some("pass")
            })
            .cloned()
            .collect();
        for (index, row) in &epoch_rows {
            match self.prov(row, "epoch", None, false) {
                Some(problem) => fail(&mut out, format!("epoch authorization row: {problem}")),
                None => {
                    if self
                        .jsonok(row, "epoch", &field_text(row.get("key")))
                        .is_none()
                    {
                        fail(
                            &mut out,
                            "epoch record is missing, failing, or has an important finding",
                        );
                    } else {
                        auth.push((*index, row.clone()));
                    }
                }
            }
        }
        self.epoch = auth.last().map_or(-1, |(index, _)| *index as i64);

        self.plans = self
            .rows
            .iter()
            .filter(|(_, row)| {
                row.get("gate").and_then(Value::as_str) == Some("plan")
                    && row.get("status").and_then(Value::as_str) == Some("ok")
            })
            .cloned()
            .collect();
        self.first_plan_after = self
            .plans
            .iter()
            .find(|(index, _)| (*index as i64) > self.epoch)
            .map(|(index, _)| *index);
        self.plan_row = self.plans.last().map(|(_, row)| row.clone());
        self.plan_ts = self.plan_row.as_ref().and_then(|row| self.ep(row));
        let implementation = match dict_rows(&self.evid.join("impl.log")) {
            Ok(rows) => rows,
            Err(problem) => {
                self.record_fatal(problem);
                return (out, self.fatal.into_inner());
            }
        };
        let mut low_brief: Option<implement::LowBrief> = None;

        if self.epoch >= 0 && self.first_plan_after.is_none() {
            fail(
                &mut out,
                format!(
                    "epoch reset at row {} has no fresh plan after it",
                    self.epoch + 1
                ),
            );
        }
        match self.plan_row.clone() {
            None => {
                if tier == "low" && self.epoch < 0 {
                    match implement::validate_low_brief(&self.evid, true) {
                        Ok(brief) => {
                            pass(&mut out, "low-tier conductor brief ok (brief-low.json)");
                            pass(&mut out, "facts.md matches brief-low.json facts_sha256");
                            self.plan_ts = Some(brief.ts);
                            let done_rows: Vec<&Value> = implementation
                                .iter()
                                .filter(|row| {
                                    row.get("status").and_then(Value::as_str) == Some("done")
                                })
                                .collect();
                            if let Some(last) = done_rows.last()
                                && last.get("plan_sha256").and_then(Value::as_str)
                                    != Some(brief.sha256.as_str())
                            {
                                fail(
                                    &mut out,
                                    "the latest done implementation row does not match brief-low.json",
                                );
                            }
                            low_brief = Some(brief);
                        }
                        Err(problem) => {
                            fail(&mut out, format!("low-tier brief invalid: {problem}"));
                        }
                    }
                } else {
                    fail(&mut out, "no logged plan row");
                }
            }
            Some(plan) => {
                match self.prov(
                    &plan,
                    "plan",
                    plan.get("tier").and_then(Value::as_str),
                    false,
                ) {
                    Some(problem) => fail(&mut out, format!("plan provenance: {problem}")),
                    None => pass(
                        &mut out,
                        format!(
                            "plan provenance ok ({} {}, {})",
                            field_text(plan.get("route")),
                            field_text(plan.get("effort")),
                            field_text(plan.get("account"))
                        ),
                    ),
                }
                if plan.get("tier").and_then(Value::as_str) != Some(tier.as_str()) {
                    fail(
                        &mut out,
                        format!(
                            "plan tier {} is not {tier}",
                            pytext::py_repr(plan.get("tier").unwrap_or(&Value::Null))
                        ),
                    );
                }
                if self.fileof(&plan, "plan").is_none() {
                    fail(
                        &mut out,
                        "plan file is missing or its sha256 does not match",
                    );
                } else if self.plan_ts.is_none() {
                    fail(&mut out, "plan row has no parseable ts");
                }
                let facts = self.evid.join("facts.md");
                if !facts.is_file() {
                    fail(&mut out, "missing facts.md");
                } else if plan.get("facts_sha256").and_then(Value::as_str)
                    != Some(pytext::sha256_file(&facts).as_str())
                {
                    fail(&mut out, "facts.md does not match plan.facts_sha256");
                } else {
                    pass(&mut out, "facts.md matches plan.facts_sha256");
                }
            }
        }

        let gates: &[&str] = if tier == "high" {
            &["review", "security"]
        } else {
            &["review"]
        };
        let hd = if self.mode == "repo" && !base.is_empty() {
            self.gdiff(&key)
        } else {
            None
        };
        let active_plan_sha = if let Some(plan) = &self.plan_row {
            or_str(plan.get("file_sha256"))
        } else if let Some(brief) = &low_brief {
            brief.sha256.clone()
        } else {
            String::new()
        };
        let mut res: BTreeMap<String, (Option<i64>, Value)> = BTreeMap::new();
        let mut polish_carried: BTreeSet<String> = BTreeSet::new();
        let polish_exists = !key.contains('/')
            && !key.contains('\\')
            && match fs::symlink_metadata(self.evid.join(format!("polish-nits-{key}.md"))) {
                Ok(_) => true,
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            };
        let prior_gdiff_fail = if self.mode == "repo"
            && !base.is_empty()
            && hd.as_deref().is_some_and(|diff| !diff.is_empty())
        {
            let hedge = hd.clone().unwrap_or_default();
            let mut failed = false;
            'fails: for gate in gates {
                for (_, row) in &self.rows {
                    let other = row.get("key").and_then(Value::as_str).unwrap_or("");
                    if row.get("gate").and_then(Value::as_str) == Some(*gate)
                        && row.get("status").and_then(Value::as_str) == Some("ok")
                        && !other.is_empty()
                        && other != key
                        && row.get("verdict").and_then(Value::as_str) != Some("pass")
                        && self.gdiff(other) == Some(hedge.clone())
                    {
                        failed = true;
                        break 'fails;
                    }
                }
            }
            failed
        } else {
            false
        };
        let (polish, polish_problem) = if polish_exists {
            let result = if prior_gdiff_fail {
                Err("a prior fail on this exact diff blocks the carry".to_string())
            } else if self.mode != "repo" || base.is_empty() {
                Err("polish-nits carry requires repo mode and a base".to_string())
            } else {
                self.polish_carry(&key, gates, &implementation, &active_plan_sha)
            };
            match result {
                Ok(carry) => (Some(carry), None),
                Err(problem) => (None, Some(format!("polish-nits carry refused: {problem}"))),
            }
        } else {
            (None, None)
        };
        let docs_only =
            if !polish_exists && !prior_gdiff_fail && self.mode == "repo" && !base.is_empty() {
                self.docs_only_merge_carry(&key, gates, &implementation)
                    .ok()
                    .flatten()
            } else {
                None
            };
        for gate in gates {
            let matching: Vec<(usize, Value)> = self
                .rows
                .iter()
                .filter(|(_, row)| {
                    row.get("gate").and_then(Value::as_str) == Some(*gate)
                        && row.get("key").and_then(Value::as_str) == Some(key.as_str())
                })
                .cloned()
                .collect();
            let candidates: Vec<(usize, Value)> = matching
                .iter()
                .filter(|(index, row)| {
                    row.get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|status| status == "ok" || status == "fail")
                        && self.live(*index)
                })
                .cloned()
                .collect();
            let mut pick: Option<Value> = None;
            let mut reason: Option<String> = None;
            let mut fails: BTreeSet<String> = BTreeSet::new();
            let mut source: Option<Value> = None;
            if let Some((index, row)) = candidates.last() {
                let delivered = self.prov(row, gate, None, self.is_reactive(*index, gate));
                if row.get("status").and_then(Value::as_str) != Some("ok") {
                    reason = Some(format!("the last {gate} run at {key} did not pass"));
                } else if row.get("verdict").and_then(Value::as_str) != Some("pass")
                    || self.jsonok(row, gate, &key).is_none()
                {
                    reason = Some(format!(
                        "{gate}-{key}.json is missing, failing, or has an important finding"
                    ));
                } else if let Some(problem) = delivered {
                    reason = Some(format!("{gate} provenance: {problem}"));
                } else if rank_or(row.get("tier")) < self.task_rank {
                    reason = Some(format!(
                        "{gate} row tier {} is below {tier}",
                        pytext::py_repr(row.get("tier").unwrap_or(&Value::Null))
                    ));
                } else if !self.bound(row, &key) {
                    reason = Some(format!(
                        "gate bound to a partial or different diff: {gate}-{key}.json"
                    ));
                } else {
                    pick = Some(row.clone());
                }
            } else if matching
                .iter()
                .any(|(_, row)| row.get("status").and_then(Value::as_str) == Some("ok"))
            {
                reason = Some(format!(
                    "the {gate} on {key} predates the epoch reset; a fresh plan must precede it"
                ));
            }
            if let Some(picked) = pick {
                pass(&mut out, format!("gate {gate} passes at {key}"));
                res.insert(gate.to_string(), (self.ep(&picked), picked));
                continue;
            }
            if !candidates.is_empty() {
                reason =
                    Some(reason.unwrap_or_else(|| format!("missing passing {gate}-{key}.json")));
            } else if self.mode == "repo"
                && !base.is_empty()
                && hd.as_deref().is_some_and(|diff| !diff.is_empty())
            {
                // `hd` is falsy for an empty diff, and Python never carries then.
                let hedge = hd.clone().unwrap_or_default();
                for (_, row) in &self.rows {
                    let other = row.get("key").and_then(Value::as_str).unwrap_or("");
                    if row.get("gate").and_then(Value::as_str) == Some(*gate)
                        && row.get("status").and_then(Value::as_str) == Some("ok")
                        && !other.is_empty()
                        && other != key
                        && row.get("verdict").and_then(Value::as_str) != Some("pass")
                        && self.gdiff(other) == Some(hedge.clone())
                    {
                        fails.insert(other.to_string());
                    }
                }
                for (index, row) in &self.rows {
                    let other = row.get("key").and_then(Value::as_str).unwrap_or("");
                    if row.get("gate").and_then(Value::as_str) != Some(*gate)
                        || row.get("status").and_then(Value::as_str) != Some("ok")
                        || row.get("verdict").and_then(Value::as_str) != Some("pass")
                        || other.is_empty()
                        || other == key
                        || !self.live(*index)
                    {
                        continue;
                    }
                    if rank_or(row.get("tier")) < self.task_rank
                        || self
                            .prov(row, gate, None, self.is_reactive(*index, gate))
                            .is_some()
                        || self.jsonok(row, gate, other).is_none()
                        || !self.bound(row, other)
                        || fails.contains(other)
                        || self.gdiff(other) != Some(hedge.clone())
                    {
                        continue;
                    }
                    source = Some(row.clone());
                    break;
                }
                if !fails.is_empty() {
                    source = None;
                    reason = Some(format!(
                        "{gate} failed on this exact diff at an earlier head; never carried"
                    ));
                }
            }
            let no_candidates = candidates.is_empty();
            match source {
                Some(source) => {
                    out.push(format!(
                        "CARRY {gate} {} -> {key}",
                        field_text(source.get("key"))
                    ));
                    if !self.no_log_carry
                        && let Err(problem) = log_carry(
                            &self.evid,
                            gate,
                            &tier,
                            &key,
                            &tid,
                            &field_text(source.get("key")),
                            "",
                        )
                    {
                        // CPython raises out of the audit here, so nothing is
                        // printed and the command exits 1.
                        self.record_fatal(problem);
                    }
                    res.insert(gate.to_string(), (self.ep(&source), source));
                }
                None => {
                    if no_candidates
                        && let Some(carry) = &polish
                        && let Some((stamp, row)) = carry.gates.get(*gate).cloned()
                    {
                        out.push(format!(
                            "CARRY {gate} {} -> {key} (polish-nits)",
                            carry.base_head
                        ));
                        let reason_text = format!("carried from {} (polish-nits)", carry.base_head);
                        let already = self.rows.iter().any(|(_, existing)| {
                            existing.get("gate").and_then(Value::as_str) == Some(*gate)
                                && existing.get("key").and_then(Value::as_str) == Some(key.as_str())
                                && existing.get("status").and_then(Value::as_str) == Some("carry")
                                && existing.get("reason").and_then(Value::as_str)
                                    == Some(reason_text.as_str())
                        });
                        if !self.no_log_carry
                            && !already
                            && let Err(problem) = log_carry(
                                &self.evid,
                                gate,
                                &tier,
                                &key,
                                &tid,
                                &carry.base_head,
                                " (polish-nits)",
                            )
                        {
                            self.record_fatal(problem);
                        }
                        res.insert(gate.to_string(), (Some(stamp), row));
                        polish_carried.insert(gate.to_string());
                    } else if no_candidates
                        && !prior_gdiff_fail
                        && let Some(carry) = &docs_only
                        && let Some((stamp, row)) = carry.gates.get(*gate).cloned()
                    {
                        out.push(format!(
                            "CARRY {gate} {} -> {key} (docs-only-merge)",
                            carry.base_head
                        ));
                        let reason_text =
                            format!("carried from {} (docs-only-merge)", carry.base_head);
                        let already = self.rows.iter().any(|(_, existing)| {
                            existing.get("gate").and_then(Value::as_str) == Some(*gate)
                                && existing.get("key").and_then(Value::as_str) == Some(key.as_str())
                                && existing.get("status").and_then(Value::as_str) == Some("carry")
                                && existing.get("reason").and_then(Value::as_str)
                                    == Some(reason_text.as_str())
                        });
                        if !self.no_log_carry
                            && !already
                            && let Err(problem) = log_carry(
                                &self.evid,
                                gate,
                                &tier,
                                &key,
                                &tid,
                                &carry.base_head,
                                " (docs-only-merge)",
                            )
                        {
                            self.record_fatal(problem);
                        }
                        res.insert(gate.to_string(), (Some(stamp), row));
                    } else {
                        let text = if no_candidates && let Some(problem) = &polish_problem {
                            problem.clone()
                        } else {
                            reason.unwrap_or_else(|| format!("missing passing {gate}-{key}.json"))
                        };
                        fail(&mut out, text);
                    }
                }
            }
        }

        let mut first_plan = self
            .plans
            .iter()
            .filter(|(index, row)| {
                self.prov(row, "plan", row.get("tier").and_then(Value::as_str), false)
                    .is_none()
                    && self.plan_ok(*index, row)
            })
            .filter_map(|(_, row)| self.ep(row))
            .min();
        if let Some(brief) = &low_brief {
            first_plan = Some(first_plan.map_or(brief.ts, |stamp| stamp.min(brief.ts)));
        }
        let ran: Vec<&Value> = implementation
            .iter()
            .filter(|row| row.get("status").and_then(Value::as_str) != Some("start"))
            .collect();
        let first_commit = if self.mode == "repo" && !base.is_empty() {
            Command::new("git")
                .args(["log", "--format=%at", &format!("origin/{base}..{key}")])
                .output()
                .ok()
                .and_then(|output| {
                    String::from_utf8_lossy(&output.stdout)
                        .split_whitespace()
                        .filter_map(|token| token.parse::<i64>().ok())
                        .min()
                })
        } else {
            None
        };
        let first_row = ran.first().and_then(|row| self.ep(row));
        let mut bad: Vec<(&'static str, i64)> = Vec::new();
        if !ran.is_empty() && first_row.is_none() {
            fail(&mut out, "the first implementation row has no parseable ts");
        } else if let (Some(first), Some(plan_ts)) = (first_row, first_plan)
            && plan_ts > first
        {
            bad.push(("the first implementation row", first));
        }
        if let (Some(commit), Some(plan_ts)) = (first_commit, first_plan)
            && plan_ts > commit
        {
            bad.push(("the branch's first commit", commit));
        }
        let done_rows: Vec<&Value> = implementation
            .iter()
            .filter(|row| row.get("status").and_then(Value::as_str) == Some("done"))
            .collect();
        if done_rows.iter().any(|row| self.ep(row).is_none()) {
            fail(&mut out, "a done implementation row has no parseable ts");
        }
        let low = |gate: &str| -> Vec<(Option<i64>, Value)> {
            self.rows
                .iter()
                .filter(|(index, row)| {
                    row.get("gate").and_then(Value::as_str) == Some(gate)
                        && row.get("status").and_then(Value::as_str) == Some("ok")
                        && row.get("tier").and_then(Value::as_str) == Some("low")
                        && self.ep(row).is_some()
                        && self.live(*index)
                })
                .map(|(_, row)| (self.ep(row), row.clone()))
                .collect()
        };
        let earliest = [first_row, first_commit]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(0);
        let plan_ts = self.plan_ts;
        let plan_is_raised = self
            .plan_row
            .as_ref()
            .is_some_and(|row| row.get("tier").and_then(Value::as_str) == Some(tier.as_str()));
        let low_start_brief = if tier != "low" {
            match implement::validate_low_brief(&self.evid, false) {
                Ok(brief) => {
                    let no_low_plan = !self.rows.iter().any(|(_, row)| {
                        row.get("gate").and_then(Value::as_str) == Some("plan")
                            && row.get("tier").and_then(Value::as_str) == Some("low")
                    });
                    let pre_raise_ok = plan_ts.is_some_and(|raised| {
                        let has_pre_raise = done_rows
                            .iter()
                            .any(|row| self.ep(row).is_some_and(|stamp| stamp <= raised));
                        has_pre_raise
                            && done_rows.iter().all(|row| {
                                self.ep(row).is_some_and(|stamp| stamp > raised)
                                    || row.get("plan_sha256").and_then(Value::as_str)
                                        == Some(brief.sha256.as_str())
                            })
                    });
                    if brief.ts <= earliest && no_low_plan && pre_raise_ok {
                        Some(brief)
                    } else {
                        None
                    }
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let low_plan_pre_code = low("plan")
            .iter()
            .any(|(stamp, _)| stamp.is_some_and(|stamp| stamp <= earliest));
        let laid = tier != "low"
            && plan_ts.is_some()
            && plan_ts.unwrap() > earliest
            && plan_is_raised
            && (low_plan_pre_code || low_start_brief.is_some());
        let low_plan_ok = low("plan").iter().any(|(stamp, row)| {
            stamp.is_some_and(|stamp| stamp <= earliest)
                && self.prov(row, "plan", Some("low"), false).is_none()
        }) || low_start_brief.is_some();
        let excused = laid
            && low_plan_ok
            && (low("review").iter().any(|(stamp, row)| {
                stamp.is_some_and(|stamp| {
                    earliest <= stamp && plan_ts.is_some_and(|plan| stamp <= plan)
                }) && self.prov(row, "review", Some("low"), false).is_none()
            }) || self.rows.iter().any(|(index, row)| {
                self.is_agent_config_low_review_refusal(*index, row)
                    && self.ep(row).is_some_and(|stamp| {
                        earliest <= stamp && plan_ts.is_some_and(|plan| stamp <= plan)
                    })
            }))
            && res.values().all(|(stamp, _)| {
                stamp.is_some_and(|stamp| plan_ts.is_some_and(|plan| plan <= stamp))
            });
        if excused {
            pass(
                &mut out,
                format!("code predates the plan: raised from Low, fresh {tier} plan before review"),
            );
        } else if !bad.is_empty() || laid {
            let names: Vec<String> = if bad.is_empty() {
                vec!["the first code".to_string()]
            } else {
                bad.iter().map(|(name, _)| (*name).to_string()).collect()
            };
            fail(
                &mut out,
                format!(
                    "code before plan: {} predates the plan row",
                    names.join(", ")
                ),
            );
        } else {
            pass(&mut out, "plan precedes code");
        }
        let done: Vec<i64> = done_rows.iter().filter_map(|row| self.ep(row)).collect();
        let latest = done.iter().copied().max();
        let latest_non_polish = done_rows
            .iter()
            .filter(|row| row.get("step").and_then(Value::as_str) != Some("polish-nits"))
            .filter_map(|row| self.ep(row))
            .max();
        let late: Vec<String> = res
            .iter()
            .filter(|(gate, (stamp, _))| {
                let baseline = if polish_carried.contains(*gate) {
                    latest_non_polish
                } else {
                    latest
                };
                stamp.is_none() || baseline.is_some_and(|base| Some(base) > *stamp)
            })
            .map(|(gate, _)| gate.clone())
            .collect();
        let early: Vec<String> = res
            .iter()
            .filter(|(_, (stamp, _))| {
                stamp.is_some_and(|stamp| plan_ts.is_some_and(|plan| stamp < plan))
            })
            .map(|(gate, _)| gate.clone())
            .collect();
        if !late.is_empty() {
            fail(
                &mut out,
                format!(
                    "code after the gate: the last completed implementation row is later than {}",
                    late.join(",")
                ),
            );
        } else if !early.is_empty() {
            fail(
                &mut out,
                format!(
                    "plan after the gate: the plan row is later than {}",
                    early.join(",")
                ),
            );
        } else if !done.is_empty() {
            pass(
                &mut out,
                format!(
                    "code precedes {}",
                    res.keys().cloned().collect::<Vec<_>>().join(" and ")
                ),
            );
        }

        let plan_start = self.plans.last().map_or(0, |(index, _)| index + 1);
        let epoch_start = auth.last().map_or(0, |(index, _)| index + 1);
        for gate in gates {
            let count = |from: usize| -> usize {
                self.rows
                    .iter()
                    .filter(|(index, row)| {
                        *index >= from
                            && self.live(*index)
                            && row.get("gate").and_then(Value::as_str) == Some(*gate)
                            && row.get("status").and_then(Value::as_str) == Some("ok")
                    })
                    .count()
            };
            let rounds = count(plan_start);
            let total = count(epoch_start);
            if rounds > 3 || total > 6 {
                fail(
                    &mut out,
                    format!(
                        "{gate} has too many ok rounds (since plan/total: {rounds}/{total}; max 3/6)"
                    ),
                );
            } else {
                pass(&mut out, format!("{gate} rounds ok ({rounds}/{total})"));
            }
        }
        let mut last: BTreeMap<String, String> = BTreeMap::new();
        for (index, row) in &self.rows {
            if *index < plan_start {
                continue;
            }
            let Some(status) = row.get("status").and_then(Value::as_str) else {
                continue;
            };
            if status != "ok" && status != "blocked" {
                continue;
            }
            // Python keys this map on the raw gate value, so a null or numeric
            // gate still records its status; only the value is ever inspected.
            last.insert(field_text(row.get("gate")), status.to_string());
        }
        if last.values().any(|status| status == "blocked") {
            fail(&mut out, "a blocked gate is logged");
        } else {
            pass(&mut out, "no blocked gate logged");
        }
        let denied = self.rows.iter().any(|(index, row)| {
            *index >= epoch_start
                && row.get("gate").and_then(Value::as_str) == Some("epoch")
                && matches!(
                    row.get("status").and_then(Value::as_str),
                    Some("ok" | "blocked")
                )
                && row.get("verdict").and_then(Value::as_str) != Some("pass")
        });
        if auth.len() > 2 {
            fail(
                &mut out,
                format!("epoch authorizations: max 2 per task ({})", auth.len()),
            );
        } else if denied {
            fail(
                &mut out,
                "epoch authorizations: a denied epoch follows the active reset",
            );
        } else {
            pass(
                &mut out,
                format!("epoch authorizations ok ({})", auth.len()),
            );
        }

        let written: BTreeSet<(String, Option<String>)> = self
            .rows
            .iter()
            .filter(|(_, row)| row.get("status").and_then(Value::as_str) == Some("ok"))
            .map(|(_, row)| {
                (
                    file_name_of(row),
                    row.get("file_sha256")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                )
            })
            .collect();
        let mut stray: Vec<String> = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.evid) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !is_gate_file(&name) {
                    continue;
                }
                let digest = pytext::sha256_file(&entry.path());
                if !written.contains(&(name.clone(), Some(digest))) {
                    stray.push(name);
                }
            }
        }
        stray.sort();
        if stray.is_empty() {
            pass(&mut out, "every gate file was written by gate.sh");
        } else {
            fail(
                &mut out,
                format!("gate files not written by gate.sh: {}", stray.join(",")),
            );
        }
        (out, self.fatal.into_inner())
    }
}

/// `isinstance(x, str) and x in routing.TRIGGERS[g]`: every entry of a logged
/// `effort_triggers` list names a trigger this gate accepts (`epoch` accepts
/// none).
fn trigger_tag_ok(gate: &str, tag: &str) -> bool {
    if gate == "epoch" {
        return false;
    }
    if tag.is_empty() || tag.contains(',') {
        return false;
    }
    routing::parse_triggers(gate, tag).is_ok()
}

/// One `carry` row: the Python helper's key order, with `effort_triggers`
/// before the extra `provider` and `task_id`.
fn log_carry(
    evid: &Path,
    gate: &str,
    tier: &str,
    key: &str,
    tid: &str,
    from: &str,
    suffix: &str,
) -> Result<(), String> {
    let mut row = Map::new();
    row.insert("ts".into(), Value::String(pytext::now()));
    for field in FIELDS.iter().skip(1) {
        let value = if matches!(*field, "round" | "input_tokens" | "output_tokens") {
            Value::from(0)
        } else {
            Value::String(String::new())
        };
        row.insert((*field).to_string(), value);
    }
    row.insert("effort_triggers".into(), Value::Array(Vec::new()));
    row.insert("gate".into(), Value::String(gate.to_string()));
    row.insert("tier".into(), Value::String(tier.to_string()));
    row.insert("key".into(), Value::String(key.to_string()));
    row.insert("status".into(), Value::String("carry".to_string()));
    row.insert("provider".into(), Value::String(String::new()));
    row.insert("task_id".into(), Value::String(tid.to_string()));
    row.insert(
        "reason".into(),
        Value::String(format!("carried from {from}{suffix}")),
    );
    let rendered = pyjson::dumps(&Value::Object(row), &DumpOpts::default());
    let log = evid.join("gates.log");
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .map_err(|error| format!("cannot append to {}: {error}", log.display()))?;
    use std::io::Write;
    file.write_all(format!("{rendered}\n").as_bytes())
        .map_err(|error| format!("cannot append to {}: {error}", log.display()))?;
    Ok(())
}

fn evidence_command(setup: &Setup, argv: &[String]) -> u8 {
    let Some([evid, key, tier, base, mode]) = argv.get(..5) else {
        eprintln!("premerge_lib.py: evidence needs EVID KEY TIER BASE MODE [--no-log-carry]");
        return 2;
    };
    let mut no_log_carry = false;
    for flag in &argv[5..] {
        if flag == "--no-log-carry" {
            no_log_carry = true;
        } else {
            eprintln!("premerge_lib.py: unknown flag {flag}");
            return 2;
        }
    }
    if setup.cfg.is_none() {
        println!("FAIL invalid routing.json: {}", setup.problem);
        return 0;
    }
    let audit = Evidence::new(setup, evid, key, tier, base, mode, no_log_carry);
    let (lines, fatal) = audit.run();
    if let Some(problem) = fatal {
        // CPython raises out of the audit here, so nothing is printed.
        eprintln!("premerge_lib.py: {problem}");
        return 1;
    }
    println!("{}", lines.join("\n"));
    0
}

// ---------------------------------------------------------------------------
// Hidden helpers for premerge-and-merge.sh
// ---------------------------------------------------------------------------

fn read_stdin() -> String {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    input
}

/// `gh pr view --json headRefOid,baseRefName,state` → `HEAD BASE STATE`.
fn pr_fields() -> u8 {
    let input = read_stdin();
    let fields = match pytext::loads(&input) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let text = |key: &str| fields.get(key).map(pytext::py_str).unwrap_or_default();
    println!(
        "{} {} {}",
        text("headRefOid"),
        text("baseRefName"),
        text("state")
    );
    0
}

/// `gh pr view --json body` → the body text.
fn pr_body() -> u8 {
    let input = read_stdin();
    let body = match pytext::loads(&input) {
        Some(Value::Object(map)) => map.get("body").map(pytext::py_str).unwrap_or_default(),
        _ => String::new(),
    };
    println!("{body}");
    0
}

const BLOCK_START: &str = "<!-- premerge:start -->";
const BLOCK_END: &str = "<!-- premerge:end -->";

/// Write `SRC` with the checks block replaced by (or appended to) this round's
/// block, into `DST`.
fn body_block(argv: &[String]) -> u8 {
    let Some([source, checks, head, destination]) = argv.get(..4) else {
        eprintln!("premerge body-block SRC CHECKS HEAD DST");
        return 2;
    };
    let Some(body) = pytext::read_text(Path::new(source)) else {
        // An unreadable PR body must not be replaced by a block-only body.
        eprintln!("premerge_lib.py: cannot read {source}");
        return 1;
    };
    let Some(checks) = pytext::read_text(Path::new(checks)) else {
        eprintln!("premerge_lib.py: cannot read {checks}");
        return 1;
    };
    let block = format!(
        "{BLOCK_START}\n```\n{}\n```\nhead: {head}\n{BLOCK_END}",
        pytext::py_strip(&checks)
    );
    // `body[:body.index(a)] + block + body[body.index(b) + len(b):]`: the two
    // markers are located independently, so a body whose end marker comes first
    // is spliced around both of them rather than appended to.
    let merged = match (body.find(BLOCK_START), body.find(BLOCK_END)) {
        (Some(start), Some(end)) => {
            format!(
                "{}{block}{}",
                &body[..start],
                &body[end + BLOCK_END.len()..]
            )
        }
        _ => {
            if pytext::py_strip(&body).is_empty() {
                format!("{block}\n")
            } else {
                format!("{}\n\n{block}\n", pytext::py_rstrip(&body))
            }
        }
    };
    if fs::write(destination, merged).is_err() {
        eprintln!("premerge: cannot write {destination}");
        return 1;
    }
    0
}

/// Exit 0 when the PR body's block names `KEY`.
///
/// `re.search(r"<!-- premerge:start -->(.*?)<!-- premerge:end -->", body, re.S)`:
/// the match starts at the first start marker that has an end marker after it, so
/// a stray end marker before the block does not hide the block.
fn body_has_key(argv: &[String]) -> u8 {
    let Some(key) = argv.first() else {
        return 2;
    };
    let body = read_stdin();
    let found = body
        .match_indices(BLOCK_START)
        .find_map(|(start, marker)| {
            let inner = start + marker.len();
            body[inner..]
                .find(BLOCK_END)
                .map(|end| body[inner..inner + end].contains(key.as_str()))
        })
        .unwrap_or(false);
    if found { 0 } else { 1 }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/// Run one `ds-skills premerge --skill-dir DIR <command>` invocation.
pub fn cli(skill_dir: &Path, args: &[String]) -> u8 {
    let setup = Setup::load(skill_dir);
    let command = args.first().map(String::as_str).unwrap_or("");
    let rest = args.get(1..).unwrap_or_default();
    match command {
        "pr-fields" => pr_fields(),
        "pr-body" => pr_body(),
        "body-block" => body_block(rest),
        "body-has-key" => body_has_key(rest),
        "tiers" => match rest.get(..2) {
            Some([plan, recheck]) => tiers_command(plan, recheck),
            _ => 2,
        },
        "evidence" => evidence_command(&setup, rest),
        other => {
            eprintln!("premerge_lib.py: unknown command {other}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(epoch: i64, first_plan_after: Option<usize>) -> Evidence {
        Evidence {
            cfg: Value::Object(Map::new()),
            evid: PathBuf::new(),
            key: "head".to_string(),
            tier: "medium".to_string(),
            base: String::new(),
            mode: "repo".to_string(),
            rows: Vec::new(),
            plans: Vec::new(),
            epoch,
            first_plan_after,
            plan_ts: None,
            plan_row: None,
            task_rank: 1,
            fatal: std::cell::RefCell::new(None),
            no_log_carry: false,
        }
    }

    /// The exact row `gate.sh` leaves behind when an agent-config change forces
    /// the tier up from Low: identity fields only, no gate file or provenance.
    fn refusal() -> Value {
        serde_json::json!({
            "ts": "2026-11-03T00:00:00Z",
            "engine": "t3-delegate",
            "provenance_mode": "",
            "gate": "review",
            "tier": "low",
            "round": 1,
            "key": "head",
            "base_ref": "",
            "base_sha": "",
            "diff_sha256": "",
            "head_sha": "head",
            "facts_sha256": "",
            "route": "",
            "model": "",
            "effort": "",
            "session_id": "child-1",
            "parent_thread_id": "parent-1",
            "account": "",
            "driver_kind": "",
            "verdict": "",
            "status": "invalid",
            "reason": AGENT_CONFIG_LOW_REFUSAL_REASON,
            "file": "",
            "file_sha256": ""
        })
    }

    fn with(field: &str, value: Value) -> Value {
        let mut row = refusal();
        row[field] = value;
        row
    }

    #[test]
    fn accepts_gateshaped_agent_config_low_review_refusal() {
        assert!(evidence(-1, None).is_agent_config_low_review_refusal(0, &refusal()));
    }

    #[test]
    fn rejects_a_refusal_from_another_gate() {
        assert!(
            !evidence(-1, None)
                .is_agent_config_low_review_refusal(0, &with("gate", Value::from("security")))
        );
    }

    #[test]
    fn rejects_a_refusal_from_another_tier() {
        assert!(
            !evidence(-1, None)
                .is_agent_config_low_review_refusal(0, &with("tier", Value::from("medium")))
        );
    }

    #[test]
    fn rejects_a_refusal_with_another_status() {
        assert!(
            !evidence(-1, None)
                .is_agent_config_low_review_refusal(0, &with("status", Value::from("ok")))
        );
    }

    #[test]
    fn rejects_a_refusal_with_an_unrelated_reason() {
        assert!(!evidence(-1, None).is_agent_config_low_review_refusal(
            0,
            &with("reason", Value::from("some other refusal")),
        ));
    }

    #[test]
    fn rejects_a_refusal_without_an_engine() {
        assert!(
            !evidence(-1, None)
                .is_agent_config_low_review_refusal(0, &with("engine", Value::from("")))
        );
    }

    #[test]
    fn rejects_a_refusal_without_a_key() {
        assert!(
            !evidence(-1, None)
                .is_agent_config_low_review_refusal(0, &with("key", Value::from("")))
        );
    }

    #[test]
    fn rejects_a_refusal_whose_key_is_not_a_string() {
        for key in [serde_json::json!(true), serde_json::json!(1)] {
            assert!(!evidence(-1, None).is_agent_config_low_review_refusal(0, &with("key", key)));
        }
    }

    #[test]
    fn rejects_a_refusal_without_a_session_id() {
        assert!(
            !evidence(-1, None)
                .is_agent_config_low_review_refusal(0, &with("session_id", Value::from("")),)
        );
    }

    #[test]
    fn rejects_a_refusal_without_a_parent_thread_id() {
        assert!(
            !evidence(-1, None)
                .is_agent_config_low_review_refusal(0, &with("parent_thread_id", Value::from("")),)
        );
    }

    #[test]
    fn rejects_a_refusal_whose_session_equals_its_parent() {
        let mut row = refusal();
        row["parent_thread_id"] = row["session_id"].clone();
        assert!(!evidence(-1, None).is_agent_config_low_review_refusal(0, &row));
    }

    #[test]
    fn rejects_a_refusal_before_an_active_epoch_reset() {
        assert!(!evidence(4, Some(4)).is_agent_config_low_review_refusal(4, &refusal()));
    }

    #[test]
    fn accepts_a_refusal_after_an_active_epoch_reset() {
        assert!(evidence(4, Some(4)).is_agent_config_low_review_refusal(5, &refusal()));
    }
    fn production_cfg() -> Value {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/ds-dev-protocol");
        routing::load(&p).unwrap()
    }

    fn production_evidence() -> Evidence {
        let mut ev = evidence(-1, None);
        ev.cfg = production_cfg();
        ev.tier = "high".to_string();
        ev.task_rank = 2;
        ev
    }

    fn opencode_row(gate: &str, tier: &str, effort: &str, ui: Option<bool>) -> Value {
        let mut row = serde_json::json!({"ts":"2026-11-11T00:00:00Z","engine":"t3-delegate","provenance_mode":"t3-verified","gate":gate,"tier":tier,"route":"neon_opencode","model":"google-ai-plan/gemini-4-neon","effort":effort,"session_id":"child-1","parent_thread_id":"parent-1","account":"opencode-a","driver_kind":"opencode","status":"ok","verdict":"pass"});
        if let Some(ui) = ui {
            row["ui"] = Value::Bool(ui);
        }
        row
    }

    #[test]
    fn prov_accepts_t3_verified_neon_opencode_rows_on_every_gate() {
        let ev = production_evidence();
        for (gate, tier, effort, ui) in [
            ("plan", "medium", "medium", None),
            ("plan", "medium", "high", Some(true)),
            ("review", "high", "medium", None),
            ("review", "medium", "medium", Some(true)),
            ("security", "high", "medium", None),
            ("epoch", "high", "high", None),
            ("epoch", "medium", "high", None),
        ] {
            let row = opencode_row(gate, tier, effort, ui);
            assert_eq!(ev.prov(&row, gate, Some(tier), false), None);
        }
    }

    #[test]
    fn prov_rejects_neon_opencode_with_wrong_driver_model_or_effort() {
        let ev = production_evidence();
        for gate in ["plan", "review", "security", "epoch"] {
            let tier = if gate == "plan" { "medium" } else { "high" };
            let effort = if gate == "epoch" { "high" } else { "medium" };
            let good = opencode_row(gate, tier, effort, None);
            assert_eq!(ev.prov(&good, gate, Some(tier), false), None);

            let mut row = good.clone();
            row["driver_kind"] = "antigravity".into();
            let reason = ev.prov(&row, gate, Some(tier), false).unwrap();
            assert!(reason.contains("driver_kind"));

            let mut row = good.clone();
            row["model"] = "gemini-4-neon".into();
            let reason = ev.prov(&row, gate, Some(tier), false).unwrap();
            assert!(reason.contains("not one of"));

            for bad in ["low", "xhigh", "t3:default"] {
                let mut row = good.clone();
                row["effort"] = bad.into();
                assert!(ev.prov(&row, gate, Some(tier), false).is_some());
            }
        }
    }

    #[test]
    fn prov_epoch_resolves_the_hit_route_effort() {
        let mut ev = production_evidence();
        let primary_efforts = r#"{"medium":"medium","high":"medium"}"#;
        let fallback_efforts = r#"{"medium":"high","high":"high"}"#;
        ev.cfg["gates"]["epoch"][0]["efforts"] = serde_json::from_str(primary_efforts).unwrap();
        ev.cfg["gates"]["epoch"][1]["efforts"] = serde_json::from_str(fallback_efforts).unwrap();
        ev.tier = "medium".to_string();
        ev.task_rank = 1;
        let primary = opencode_row("epoch", "medium", "medium", None);
        assert_eq!(ev.prov(&primary, "epoch", Some("medium"), false), None);
        let mut fallback = primary.clone();
        fallback["route"] = "neon".into();
        fallback["model"] = "gemini-4-neon".into();
        fallback["driver_kind"] = "antigravity".into();
        fallback["effort"] = "high".into();
        assert_eq!(ev.prov(&fallback, "epoch", Some("medium"), false), None);
    }

    #[test]
    fn is_reactive_starts_at_round_three_or_after_epoch() {
        let plan = serde_json::json!({"gate": "plan", "status": "ok", "verdict": "pass"});
        let fail = serde_json::json!({"gate": "review", "status": "ok", "verdict": "fail"});
        let pass = serde_json::json!({"gate": "review", "status": "ok", "verdict": "pass"});
        let mut ev = evidence(-1, None);
        ev.plans = vec![(0, plan.clone())];
        ev.rows = vec![(0, plan.clone()), (1, fail.clone())];
        assert!(
            !ev.is_reactive(2, "review"),
            "round 2 after one fail stays medium"
        );
        ev.rows.push((2, pass.clone()));
        assert!(
            ev.is_reactive(3, "review"),
            "round 3 after a prior fail is reactive"
        );
        let mut clean = evidence(-1, None);
        clean.plans = vec![(0, plan.clone())];
        clean.rows = vec![(0, plan), (1, pass.clone()), (2, pass)];
        assert!(
            !clean.is_reactive(3, "review"),
            "no prior fail is not reactive"
        );
        let mut epoch = evidence(1, Some(1));
        epoch.rows = vec![(
            2,
            serde_json::json!({"gate": "review", "status": "ok", "verdict": "pass"}),
        )];
        assert!(
            epoch.is_reactive(3, "review"),
            "after an authorized epoch stays reactive"
        );
    }

    #[test]
    fn base_name_validation_rejects_git_revision_metacharacters() {
        for bad in [
            "main~1",
            "main^",
            "main:ref",
            "@{",
            "main?",
            "main*",
            "main[1",
            "main\\x",
            "/main",
            "main/",
            "a//b",
            "main.lock",
            "a/.hidden",
            ".hidden",
            "main.",
            "a.b/c.",
            "",
            "main\x7f",
            "main\tbranch",
            "main branch",
            "..",
            "a/b..c",
        ] {
            assert!(!is_valid_base_name(bad), "{bad:?} must be rejected");
        }
        for good in ["main", "release/v1.0"] {
            assert!(is_valid_base_name(good), "{good:?} must be accepted");
        }
    }

    #[test]
    fn nit_locations_parse_repo_relative_paths() {
        assert_eq!(
            parse_nit_location("src/a.rs:12").as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            parse_nit_location("./src/a.ts:L42").as_deref(),
            Some("src/a.ts")
        );
        assert_eq!(parse_nit_location("a.rs:10:5").as_deref(), Some("a.rs"));
        assert_eq!(
            parse_nit_location("docs/README.md").as_deref(),
            Some("docs/README.md")
        );
        assert_eq!(parse_nit_location(":12"), None);
        assert_eq!(parse_nit_location("/abs/a.rs:1"), None);
        assert_eq!(parse_nit_location("../a.rs:1"), None);
    }

    #[test]
    fn docs_only_allowlist_and_mode_checks_fail_closed() {
        for allowed in [
            "docs/updates.md",
            "docs/updates/fragments/2026-12-30-feat-allowlist.md",
            "docs/updates/fragments/pr-144.md",
            "docs/updates/fragments/v1.2-notes.md",
            "docs/architecture/rendering-route-inventory.json",
            "docs/architecture/rendering-strategy.md",
        ] {
            assert!(is_docs_only_path(allowed), "{allowed}");
        }
        for rejected in [
            "docs/other.md",
            "src/app.ts",
            "package.json",
            "bun.lock",
            "AGENTS.md",
            ".github/workflows/ci.yml",
            "docs/updates.md/../src/app.ts",
            "docs/updates/fragments/",
            "docs/updates/fragments/.md",
            "docs/updates/fragments/   .md",
            "docs/updates/fragments/.hidden.md",
            "docs/updates/fragments/..md",
            "docs/updates/fragments/a..b.md",
            "docs/updates/fragments/slug.txt",
            "docs/updates/fragments/slug.MD",
            "docs/updates/fragments/slug.md.bak",
            "docs/updates/fragments/slug.md/",
            "docs/updates/fragments/nested/slug.md",
            "docs/updates/fragments/../updates.md",
            "docs/updates/fragments/a/../b.md",
            "docs/updates/fragments/..\\updates.md",
            "docs/updates/fragments/AGENTS.md",
            "docs/updates/fragments/CLAUDE.md",
            "docs/updates/fragments/bad\nname.md",
            "./docs/updates/fragments/slug.md",
            "/docs/updates/fragments/slug.md",
        ] {
            assert!(!is_docs_only_path(rejected), "{rejected}");
        }
        assert!(is_docs_only_mode("100644"));
        assert!(is_docs_only_mode("000000"));
        assert!(!is_docs_only_mode("100755"));
        assert!(!is_docs_only_mode("120000"));
        assert!(!is_docs_only_mode("160000"));
    }
}
