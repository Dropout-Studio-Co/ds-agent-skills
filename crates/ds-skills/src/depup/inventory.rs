//! Repository inventory: manifests, lockfiles, managers, runtime pins and CI.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::task_protocol::{self, PY_DOLLAR, py_icase_pattern, py_word_class};

use super::constants::{
    DEP_FIELDS, ECHO_SAFE_PINS, ECOSYSTEM_FILES, JS_LOCKFILES, LIFECYCLE, MAX_WALK_FILES,
    RUNTIME_PINS, SKIP_DIRS, SUPPORT,
};
use super::util::{
    array, boolean, get, get_str, int, json_compact, object, opt_text, opt_value, path_string,
    py_repr_value, relpath, take_chars, text, truthy, uint,
};

/// Python's `\s` as a `regex` class body.
///
/// Rust's `\s` is Unicode `White_Space`; CPython's `\s` (and `str.isspace()`)
/// also counts `\x1c`-`\x1f`. An invalid manifest can hold any of them, so every
/// regex here that mirrors a `depup.py` pattern uses this body, and every strip
/// uses [`task_protocol::py_strip`] (REVIEW-6, pre-existing).
fn py_space() -> &'static str {
    crate::task_protocol::py_space_class()
}

static NPM_NAME: LazyLock<Regex> = LazyLock::new(|| {
    // Python's `$` also matches before one final newline.
    Regex::new(&format!(
        r"^(@[a-z0-9~][a-z0-9._~-]*/)?[a-z0-9~][a-z0-9._~-]*{PY_DOLLAR}"
    ))
    .expect("valid regex")
});
static GIT_SHORT_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Python `\w`, not Rust's: `\w` there is `str.isalnum()` plus `_`.
    Regex::new(&format!(
        r"^[{}.-]+/[{}.-]+(#.*)?{PY_DOLLAR}",
        py_word_class(),
        py_word_class()
    ))
    .expect("valid regex")
});
static PRERELEASE_RE: LazyLock<Regex> = LazyLock::new(|| {
    // `re.I` in the original, so use Python's folding instead of a Rust flag.
    Regex::new(&format!(
        "-({})",
        py_icase_pattern("alpha|beta|rc|next|canary|pre|dev|nightly|insiders")
    ))
    .expect("valid regex")
});
static TOML_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\[([^\]]+)\]$").expect("valid regex"));
static TOML_KV_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Python's `\s`, not Rust's: CPython also counts `\x1c`-`\x1f`, which a
    // fallback line of an invalid `Cargo.toml` can hold (REVIEW-6, pre-existing).
    let space = py_space();
    Regex::new(&format!(
        r#"^([A-Za-z0-9_.\-"]+)[{space}]*=[{space}]*(.+)$"#
    ))
    .expect("valid regex")
});
static PY_NAME_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"[{}<>=!~;\[(]", py_space())).expect("valid regex"));
static PY_REQ_SPLIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"[{}<>=!~;\[(@]", py_space())).expect("valid regex"));
static GO_VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    let space = py_space();
    Regex::new(&format!(r"(?m)^go[{space}]+([^{space}]+)")).expect("valid regex")
});
static GO_TOOLCHAIN_RE: LazyLock<Regex> = LazyLock::new(|| {
    let space = py_space();
    Regex::new(&format!(r"(?m)^toolchain[{space}]+([^{space}]+)")).expect("valid regex")
});
static PNPM_CATALOG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^catalogs?:").expect("valid regex"));
static PNPM_PACKAGES_RE: LazyLock<Regex> = LazyLock::new(|| {
    let space = py_space();
    Regex::new(&format!(
        r#"(?m)^[{space}]*-[{space}]*["']?([^"'\n]+)["']?[{space}]*$"#
    ))
    .expect("valid regex")
});
static PYPROJECT_FALLBACK_RE: LazyLock<Regex> = LazyLock::new(|| {
    let space = py_space();
    Regex::new(&format!(
        r#"(?ms)^\[([^\]]+)\][{space}]*$|^([A-Za-z0-9_-]+)[{space}]*=[{space}]*\[(.*?)\][{space}]*(?:#.*)?$"#
    ))
    .expect("valid regex")
});
static PYPROJECT_REQUIRES_RE: LazyLock<Regex> = LazyLock::new(|| {
    let space = py_space();
    Regex::new(&format!(
        r#"(?m)^requires-python[{space}]*=[{space}]*["']([^"']+)"#
    ))
    .expect("valid regex")
});
static PYPROJECT_SPEC_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"["']([^"']+)["']"#).expect("valid regex"));

/// `depup.spec_kind`.
pub fn spec_kind(spec: &Value) -> &'static str {
    let Value::String(raw) = spec else {
        return "invalid";
    };
    let value = task_protocol::py_strip(raw);
    if value.starts_with("workspace:") {
        return "workspace";
    }
    if value.starts_with("catalog:") {
        return "catalog";
    }
    if ["file:", "link:", "portal:"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        || ["./", "../", "/", "~/"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
    {
        return "path";
    }
    if value.starts_with("npm:") {
        return "alias";
    }
    if ["git+", "git:", "github:", "gitlab:", "bitbucket:"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        || GIT_SHORT_RE.is_match(value)
    {
        return "git";
    }
    if value.starts_with("http://") || value.starts_with("https://") {
        return "tarball-url";
    }
    if value.is_empty()
        || value == "*"
        || value == "latest"
        || ((value.starts_with(">=") || value.starts_with('>')) && !value.contains('<'))
    {
        return "unbounded";
    }
    if PRERELEASE_RE.is_match(value) {
        return "prerelease";
    }
    "semver"
}

/// True when a package name matches the safe npm name pattern.
pub fn valid_npm_name(name: &str) -> bool {
    NPM_NAME.is_match(name)
}

fn sorted_entries(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut entries: Vec<(&String, &Value)> = map.iter().collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    entries
}

/// `depup.parse_package_json`.
pub fn parse_package_json(path: &Path, root: &Path) -> Value {
    let (data, error) = task_protocol::read_json(path);
    let mut record = Map::new();
    record.insert("path".to_string(), text(relpath(path, root)));
    record.insert("error".to_string(), opt_text(error.as_deref()));
    let Value::Object(data) = data.clone().unwrap_or(Value::Null) else {
        record.insert(
            "error".to_string(),
            match error {
                Some(error) if !error.is_empty() => text(error),
                _ => text("not an object"),
            },
        );
        return Value::Object(record);
    };
    let data_value = Value::Object(data.clone());
    let name = get(&data_value, "name")
        .filter(|value| value.is_string())
        .cloned()
        .unwrap_or(Value::Null);
    record.insert("name".to_string(), name);
    record.insert(
        "private".to_string(),
        boolean(get(&data_value, "private").is_some_and(truthy)),
    );
    record.insert(
        "packageManager".to_string(),
        get(&data_value, "packageManager")
            .filter(|value| value.is_string())
            .cloned()
            .unwrap_or(Value::Null),
    );
    record.insert(
        "engines".to_string(),
        get(&data_value, "engines")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new())),
    );
    record.insert(
        "type".to_string(),
        get(&data_value, "type").cloned().unwrap_or(Value::Null),
    );
    let workspaces = {
        let raw = get(&data_value, "workspaces").cloned();
        match raw {
            Some(Value::Object(map)) => map.get("packages").cloned(),
            other => other,
        }
    };
    record.insert(
        "workspaces".to_string(),
        workspaces
            .filter(|value| value.is_array())
            .unwrap_or_else(|| array(Vec::new())),
    );

    let mut deps: Vec<Value> = Vec::new();
    for field in DEP_FIELDS {
        if let Some(block) = get(&data_value, field).and_then(Value::as_object) {
            for (name, spec) in sorted_entries(block) {
                let spec_value = if spec.is_string() {
                    spec.clone()
                } else {
                    text(py_repr_value(spec))
                };
                deps.push(object(vec![
                    ("name", text(name)),
                    ("spec", spec_value),
                    ("type", text(*field)),
                    ("kind", text(spec_kind(spec))),
                ]));
            }
        }
    }
    let bundled = {
        if get(&data_value, "bundledDependencies").is_some() {
            get(&data_value, "bundledDependencies").cloned()
        } else {
            get(&data_value, "bundleDependencies").cloned()
        }
    };
    record.insert(
        "bundled".to_string(),
        bundled
            .filter(|value| value.is_array())
            .unwrap_or_else(|| array(Vec::new())),
    );
    record.insert("dependencies".to_string(), array(deps));

    let pnpm = get(&data_value, "pnpm")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let mut overrides = Map::new();
    for (key, candidate) in [
        ("overrides", get(&data_value, "overrides")),
        ("resolutions", get(&data_value, "resolutions")),
        ("pnpm.overrides", get(&pnpm, "overrides")),
        (
            "pnpm.peerDependencyRules",
            get(&pnpm, "peerDependencyRules"),
        ),
    ] {
        if let Some(value) = candidate
            && truthy(value)
        {
            overrides.insert(key.to_string(), value.clone());
        }
    }
    record.insert("overrides".to_string(), Value::Object(overrides));

    let patched = {
        let direct = get(&data_value, "patchedDependencies");
        match direct {
            Some(value) if truthy(value) => Some(value),
            _ => get(&pnpm, "patchedDependencies"),
        }
    };
    let patched_list = match patched.and_then(Value::as_object) {
        Some(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            keys.into_iter().map(text).collect()
        }
        None => Vec::new(),
    };
    record.insert("patched".to_string(), array(patched_list));

    let scripts = get(&data_value, "scripts")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let mut script_names: Vec<String> = scripts
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    script_names.sort();
    record.insert(
        "scripts".to_string(),
        array(
            script_names
                .iter()
                .map(|name| text(name.as_str()))
                .collect(),
        ),
    );
    let lifecycle: Vec<Value> = LIFECYCLE
        .iter()
        .filter(|name| {
            scripts
                .as_object()
                .is_some_and(|map| map.contains_key(**name))
        })
        .map(|name| text(*name))
        .collect();
    record.insert("lifecycle_scripts".to_string(), array(lifecycle));
    record.insert(
        "volta".to_string(),
        get(&data_value, "volta")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or(Value::Null),
    );
    Value::Object(record)
}

/// `depup.detect_js_manager`: `(manager, evidence, conflicts)`.
pub fn detect_js_manager(
    directory: &Path,
    pkg: &Value,
    root: &Path,
) -> (Option<String>, Vec<String>, Vec<String>) {
    let mut evidence: Vec<String> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    let mut declared: Option<String> = None;
    if let Some(value) = get_str(pkg, "packageManager")
        && !value.is_empty()
    {
        declared = Some(value.split('@').next().unwrap_or("").to_string());
        evidence.push(format!("packageManager={value}"));
    }
    let mut found: Vec<(String, String)> = Vec::new();
    let mut probe = directory.to_path_buf();
    loop {
        for (lock, manager) in JS_LOCKFILES {
            let candidate = probe.join(lock);
            if candidate.is_file() {
                found.push(((*manager).to_string(), relpath(&candidate, root)));
            }
        }
        if !found.is_empty() || task_protocol::realpath(&probe) == task_protocol::realpath(root) {
            break;
        }
        let parent = probe.parent().unwrap_or(&probe).to_path_buf();
        if parent == probe {
            break;
        }
        probe = parent;
    }
    let mut managers: Vec<String> = found.iter().map(|(manager, _)| manager.clone()).collect();
    managers.sort();
    managers.dedup();
    for (_, path) in &found {
        evidence.push(format!("lockfile={path}"));
    }
    if managers.len() > 1 {
        let paths: Vec<String> = found.iter().map(|(_, path)| path.clone()).collect();
        conflicts.push(format!("mixed lockfiles: {}", paths.join(", ")));
    }
    if let Some(declared) = &declared
        && !managers.is_empty()
        && !managers.contains(declared)
    {
        conflicts.push(format!(
            "packageManager says {} but lockfile is {}",
            declared,
            managers.join(",")
        ));
    }
    let manager = declared.or_else(|| {
        if managers.len() == 1 {
            Some(managers[0].clone())
        } else {
            None
        }
    });
    if manager.is_none() && managers.is_empty() {
        evidence.push(
            "no lockfile: manager undetermined (infer from repo docs/CI/scripts; otherwise hold mutation for this project and continue the rest)"
                .to_string(),
        );
    }
    (manager, evidence, conflicts)
}

/// `depup.parse_simple_toml_deps`: dependency names inside the given sections.
pub fn parse_simple_toml_deps(contents: &str, sections: &[&str]) -> Vec<Value> {
    let mut deps: Vec<Value> = Vec::new();
    let mut current: Option<String> = None;
    // `text.splitlines()`, not `str.lines()`: CPython also splits on `\v`, `\f`,
    // `\x1c`-`\x1e`, `\x85`, U+2028 and U+2029. An invalid document (this is
    // the fallback for one) can hold any of them.
    for line in task_protocol::py_splitlines(contents) {
        // `str.strip()`, not `trim()`: Python also strips `\x1c`-`\x1f`.
        let stripped = task_protocol::py_strip(&line);
        if let Some(captures) = TOML_HEADER_RE.captures(stripped) {
            current = Some(
                captures
                    .get(1)
                    .map(|m| task_protocol::py_strip(m.as_str()))
                    .unwrap_or("")
                    .to_string(),
            );
            continue;
        }
        let is_section = current
            .as_deref()
            .is_some_and(|section| sections.contains(&section));
        if is_section && let Some(captures) = TOML_KV_RE.captures(stripped) {
            let name = captures
                .get(1)
                .map(|m| m.as_str())
                .unwrap_or("")
                .trim_matches('"');
            let spec = captures.get(2).map(|m| m.as_str()).unwrap_or("");
            deps.push(object(vec![
                ("name", text(name)),
                ("spec", text(take_chars(spec, 120))),
                ("type", text(current.clone().unwrap_or_default())),
            ]));
        }
    }
    deps
}

/// Parse TOML into a JSON value, or `None` when it is invalid.
pub fn load_toml(value: &str) -> Option<Value> {
    super::toml_py::load(value)
}

/// `tomllib.loads` keeping the failure kind, for the fail-closed hazard text.
pub fn load_toml_checked(value: &str) -> Result<Value, super::toml_py::TomlError> {
    super::toml_py::load_checked(value)
}

pub fn toml_value_to_json(value: &toml::Value) -> Value {
    super::toml_py::convert(value)
}

/// `depup.parse_cargo`.
pub fn parse_cargo(path: &Path, root: &Path) -> Value {
    let text_value = task_protocol::read_text(path).unwrap_or_default();
    let data = load_toml(&text_value);
    let mut record = Map::new();
    record.insert("path".to_string(), text(relpath(path, root)));
    record.insert("ecosystem".to_string(), text("rust"));
    let deps: Vec<Value>;
    if let Some(data) = data {
        let mut collected: Vec<Value> = Vec::new();
        for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(table) = get(&data, section).and_then(Value::as_object) {
                for (name, spec) in sorted_entries(table) {
                    let spec_value = if spec.is_string() {
                        spec.clone()
                    } else {
                        text(super::util::json_dumps_120(spec))
                    };
                    collected.push(object(vec![
                        ("name", text(name)),
                        ("spec", spec_value),
                        ("type", text(section)),
                    ]));
                }
            }
        }
        let workspace = get(&data, "workspace")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        if let Some(table) = get(&workspace, "dependencies").and_then(Value::as_object) {
            for (name, spec) in sorted_entries(table) {
                let spec_value = if spec.is_string() {
                    spec.clone()
                } else {
                    text(super::util::json_dumps_120(spec))
                };
                collected.push(object(vec![
                    ("name", text(name)),
                    ("spec", spec_value),
                    ("type", text("workspace.dependencies")),
                ]));
            }
        }
        let members = get(&workspace, "members")
            .filter(|value| truthy(value))
            .cloned()
            .unwrap_or_else(|| array(Vec::new()));
        record.insert("workspace_members".to_string(), members);
        record.insert(
            "rust_version".to_string(),
            get(&data, "package")
                .and_then(|package| get(package, "rust-version"))
                .cloned()
                .unwrap_or(Value::Null),
        );
        let patch = get(&data, "patch")
            .and_then(Value::as_object)
            .map(|map| {
                let mut keys: Vec<String> = map.keys().cloned().collect();
                keys.sort();
                keys.into_iter().map(text).collect()
            })
            .unwrap_or_default();
        record.insert("patch".to_string(), array(patch));
        deps = collected;
    } else {
        deps = parse_simple_toml_deps(
            &text_value,
            &[
                "dependencies",
                "dev-dependencies",
                "build-dependencies",
                "workspace.dependencies",
            ],
        );
        record.insert("parser".to_string(), text("fallback"));
    }
    record.insert("dependencies".to_string(), array(deps));
    Value::Object(record)
}

fn dependency_name(spec: &str, pattern: &Regex) -> String {
    pattern.splitn(spec, 2).next().unwrap_or("").to_string()
}

/// `depup.parse_pyproject`.
pub fn parse_pyproject(path: &Path, root: &Path) -> Value {
    let text_value = task_protocol::read_text(path).unwrap_or_default();
    let data = load_toml(&text_value);
    let mut record = Map::new();
    record.insert("path".to_string(), text(relpath(path, root)));
    record.insert("ecosystem".to_string(), text("python"));
    let mut deps: Vec<Value> = Vec::new();
    if let Some(data) = data {
        let project = get(&data, "project")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        for spec in get_array_of(&project, "dependencies") {
            if let Some(spec) = spec.as_str() {
                deps.push(object(vec![
                    ("name", text(dependency_name(spec, &PY_NAME_SPLIT_RE))),
                    ("spec", text(spec)),
                    ("type", text("project")),
                ]));
            }
        }
        if let Some(groups) = get(&project, "optional-dependencies").and_then(Value::as_object) {
            for (group, items) in sorted_entries(groups) {
                for spec in items.as_array().into_iter().flatten() {
                    if let Some(spec) = spec.as_str() {
                        deps.push(object(vec![
                            ("name", text(dependency_name(spec, &PY_NAME_SPLIT_RE))),
                            ("spec", text(spec)),
                            ("type", text(format!("optional:{group}"))),
                        ]));
                    }
                }
            }
        }
        if let Some(groups) = get(&data, "dependency-groups").and_then(Value::as_object) {
            for (group, items) in sorted_entries(groups) {
                for spec in items.as_array().into_iter().flatten() {
                    if let Some(spec) = spec.as_str() {
                        deps.push(object(vec![
                            ("name", text(dependency_name(spec, &PY_NAME_SPLIT_RE))),
                            ("spec", text(spec)),
                            ("type", text(format!("group:{group}"))),
                        ]));
                    }
                }
            }
        }
        let poetry = get(&data, "tool")
            .and_then(|tool| get(tool, "poetry"))
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        if let Some(table) = get(&poetry, "dependencies").and_then(Value::as_object) {
            for (name, spec) in sorted_entries(table) {
                let spec_value = if spec.is_string() {
                    spec.clone()
                } else {
                    text(super::util::json_dumps_120(spec))
                };
                deps.push(object(vec![
                    ("name", text(name)),
                    ("spec", spec_value),
                    ("type", text("poetry")),
                ]));
            }
        }
        record.insert(
            "requires_python".to_string(),
            opt_value(get(&project, "requires-python")),
        );
        let tool = get(&data, "tool")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let mut tools: Vec<String> = ["uv", "poetry", "pdm", "hatch"]
            .iter()
            .filter(|name| tool.as_object().is_some_and(|map| map.contains_key(**name)))
            .map(|name| (*name).to_string())
            .collect();
        tools.sort();
        record.insert(
            "tools".to_string(),
            array(tools.iter().map(|tool| text(tool.as_str())).collect()),
        );
    } else {
        record.insert("parser".to_string(), text("fallback"));
        deps = parse_simple_toml_deps(&text_value, &["tool.poetry.dependencies"]);
        let mut section: Option<String> = None;
        for captures in PYPROJECT_FALLBACK_RE.captures_iter(&text_value) {
            if let Some(header) = captures.get(1) {
                section = Some(task_protocol::py_strip(header.as_str()).to_string());
                continue;
            }
            let key = captures.get(2).map(|m| m.as_str()).unwrap_or("");
            let section_name = section.as_deref();
            let relevant = matches!((section_name, key), (Some("project"), "dependencies"))
                || matches!(
                    section_name,
                    Some("project.optional-dependencies") | Some("dependency-groups")
                );
            if !relevant {
                continue;
            }
            let kind = if key == "dependencies" && section_name == Some("project") {
                "project".to_string()
            } else {
                format!("{}:{}", section_name.unwrap_or(""), key)
            };
            let body = captures.get(3).map(|m| m.as_str()).unwrap_or("");
            for spec in PYPROJECT_SPEC_RE
                .captures_iter(body)
                .filter_map(|capture| capture.get(1))
                .map(|m| m.as_str())
            {
                deps.push(object(vec![
                    ("name", text(dependency_name(spec, &PY_NAME_SPLIT_RE))),
                    ("spec", text(spec)),
                    ("type", text(kind.clone())),
                ]));
            }
        }
        record.insert(
            "requires_python".to_string(),
            PYPROJECT_REQUIRES_RE
                .captures(&text_value)
                .and_then(|captures| captures.get(1))
                .map(|m| text(m.as_str()))
                .unwrap_or(Value::Null),
        );
    }
    record.insert("dependencies".to_string(), array(deps));
    Value::Object(record)
}

fn get_array_of<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    get(value, key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `depup.parse_requirements`.
pub fn parse_requirements(path: &Path, root: &Path) -> Value {
    let mut deps: Vec<Value> = Vec::new();
    let text_value = task_protocol::read_text(path).unwrap_or_default();
    // `text.splitlines()`, not `str.lines()`: CPython also splits on `\v`,
    // `\f`, `\x1c`-`\x1e`, `\x85`, U+2028 and U+2029, and `strip()` is Unicode.
    for raw in task_protocol::py_splitlines(&text_value) {
        let line = task_protocol::py_strip(raw.split('#').next().unwrap_or(""));
        if line.is_empty() || line.starts_with('-') {
            continue;
        }
        deps.push(object(vec![
            ("name", text(dependency_name(line, &PY_REQ_SPLIT_RE))),
            ("spec", text(line)),
            ("type", text("requirements")),
        ]));
    }
    object(vec![
        ("path", text(relpath(path, root))),
        ("ecosystem", text("python")),
        ("dependencies", array(deps)),
    ])
}

/// `depup.parse_go_mod`.
pub fn parse_go_mod(path: &Path, root: &Path) -> Value {
    let text_value = task_protocol::read_text(path).unwrap_or_default();
    let mut deps: Vec<Value> = Vec::new();
    let mut replaces: Vec<Value> = Vec::new();
    let mut block: Option<String> = None;
    // `text.splitlines()`, not `str.lines()`: CPython also splits on `\v`,
    // `\f`, `\x1c`-`\x1e`, `\x85`, U+2028 and U+2029, and `strip()` is Unicode.
    for raw in task_protocol::py_splitlines(&text_value) {
        let line = task_protocol::py_strip(raw.split("//").next().unwrap_or(""));
        let indirect = raw.contains("// indirect");
        if line.is_empty() {
            continue;
        }
        if line.ends_with('(') {
            // `str.split()` (Python whitespace, which includes `\x1c`-`\x1f`).
            block = super::util::split_whitespace(line).into_iter().next();
            continue;
        }
        if line == ")" {
            block = None;
            continue;
        }
        if line.starts_with("require ") || block.as_deref() == Some("require") {
            let without_prefix = line.replacen("require ", "", 1);
            let parts: Vec<String> = super::util::split_whitespace(&without_prefix);
            if parts.len() >= 2 {
                deps.push(object(vec![
                    ("name", text(parts[0].as_str())),
                    ("spec", text(parts[1].as_str())),
                    ("type", text(if indirect { "indirect" } else { "direct" })),
                ]));
            }
        } else if line.starts_with("replace ") || block.as_deref() == Some("replace") {
            replaces.push(text(line.replacen("replace ", "", 1)));
        }
    }
    object(vec![
        ("path", text(relpath(path, root))),
        ("ecosystem", text("go")),
        ("dependencies", array(deps)),
        ("replace", array(replaces)),
        (
            "go",
            GO_VERSION_RE
                .captures(&text_value)
                .and_then(|captures| captures.get(1))
                .map(|m| text(m.as_str()))
                .unwrap_or(Value::Null),
        ),
        (
            "toolchain",
            GO_TOOLCHAIN_RE
                .captures(&text_value)
                .and_then(|captures| captures.get(1))
                .map(|m| text(m.as_str()))
                .unwrap_or(Value::Null),
        ),
    ])
}

// ------------------------------------------------------------------ walk

fn push_array(map: &mut Map<String, Value>, key: &str, value: Value) {
    if let Some(Value::Array(items)) = map.get_mut(key) {
        items.push(value);
    }
}

fn support_for(ecosystem: &str) -> &'static str {
    SUPPORT
        .iter()
        .find(|(name, _)| *name == ecosystem)
        .map(|(_, support)| *support)
        .unwrap_or("advisory")
}

/// `depup.inventory(root)`.
pub fn inventory(root: &Path) -> Value {
    let mut result = Map::new();
    result.insert("root".to_string(), text(path_string(root)));
    for key in [
        "js_projects",
        "other_manifests",
        "lockfiles",
        "runtime_pins",
        "ci",
        "symlinks",
        "warnings",
        "unsupported",
    ] {
        result.insert(key.to_string(), array(Vec::new()));
    }
    result.insert("ecosystems".to_string(), Value::Object(Map::new()));
    // `depup.py:524-525`: these two follow `ecosystems`, and the JSON key order
    // is byte-compared against Python.
    for key in ["pnpm_workspaces", "vendored"] {
        result.insert(key.to_string(), array(Vec::new()));
    }

    let mut count = 0usize;
    let mut package_jsons: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dirpath) = stack.pop() {
        let rel_dir = relpath(&dirpath, root);
        let Ok(entries) = fs::read_dir(&dirpath) else {
            continue;
        };
        let mut dirnames: Vec<(String, bool)> = Vec::new();
        let mut filenames: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = fs::metadata(entry.path())
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false);
            if is_dir {
                dirnames.push((name, is_symlink(&entry.path())));
            } else {
                filenames.push(name);
            }
        }
        filenames.sort();

        let mut kept: Vec<String> = Vec::new();
        for (name, is_link) in dirnames {
            let full = dirpath.join(&name);
            if is_link {
                let target = task_protocol::realpath(&full);
                push_array(
                    &mut result,
                    "symlinks",
                    object(vec![
                        ("path", text(relpath(&full, root))),
                        ("kind", text("dir")),
                        (
                            "escapes_root",
                            boolean(!task_protocol::within(root, &target)),
                        ),
                    ]),
                );
                continue;
            }
            if SKIP_DIRS.contains(&name.as_str()) {
                if (name == "vendor" || name == "third_party") && rel_dir == "." {
                    push_array(&mut result, "vendored", text(relpath(&full, root)));
                }
                continue;
            }
            if name.starts_with('.')
                && !matches!(
                    name.as_str(),
                    ".github" | ".gitlab" | ".circleci" | ".buildkite"
                )
            {
                continue;
            }
            kept.push(name);
        }
        kept.sort();

        let mut stop = false;
        for name in &filenames {
            count += 1;
            if count > MAX_WALK_FILES {
                push_array(
                    &mut result,
                    "warnings",
                    text(format!("walk stopped after {MAX_WALK_FILES} files")),
                );
                stop = true;
                break;
            }
            let full = dirpath.join(name);
            let rel = relpath(&full, root);
            if is_symlink(&full) {
                let target = task_protocol::realpath(&full);
                let escapes = !task_protocol::within(root, &target);
                push_array(
                    &mut result,
                    "symlinks",
                    object(vec![
                        ("path", text(&rel)),
                        ("kind", text("file")),
                        ("escapes_root", boolean(escapes)),
                    ]),
                );
                if escapes {
                    push_array(
                        &mut result,
                        "warnings",
                        text(format!("symlink escapes repository, not read: {rel}")),
                    );
                    continue;
                }
            }
            if name == "package.json" {
                package_jsons.push(full.clone());
            } else if let Some((_, manager)) = JS_LOCKFILES.iter().find(|(lock, _)| lock == name) {
                push_array(
                    &mut result,
                    "lockfiles",
                    object(vec![("path", text(&rel)), ("manager", text(*manager))]),
                );
            } else if name == "pnpm-workspace.yaml" {
                let contents = task_protocol::read_text(&full).unwrap_or_default();
                let prefix = PNPM_CATALOG_RE
                    .split(&contents)
                    .next()
                    .unwrap_or("")
                    .to_string();
                let packages: Vec<Value> = PNPM_PACKAGES_RE
                    .captures_iter(&prefix)
                    .filter_map(|capture| capture.get(1))
                    .map(|m| text(m.as_str()))
                    .collect();
                push_array(
                    &mut result,
                    "pnpm_workspaces",
                    object(vec![
                        ("path", text(&rel)),
                        ("packages", array(packages)),
                        ("has_catalog", boolean(PNPM_CATALOG_RE.is_match(&contents))),
                    ]),
                );
            } else {
                let is_proj = name.ends_with(".csproj")
                    || name.ends_with(".fsproj")
                    || name.ends_with(".vbproj");
                let is_requirements = name.starts_with("requirements") && name.ends_with(".txt");
                let ecosystem = ECOSYSTEM_FILES
                    .iter()
                    .find(|(file, _, _)| file == name)
                    .map(|(_, ecosystem, role)| ((*ecosystem).to_string(), (*role).to_string()))
                    .or_else(|| {
                        if is_proj {
                            Some(("dotnet".to_string(), "manifest".to_string()))
                        } else if is_requirements {
                            Some(("python".to_string(), "manifest".to_string()))
                        } else {
                            None
                        }
                    });
                if let Some((ecosystem, role)) = ecosystem {
                    let ecosystems = result
                        .get_mut("ecosystems")
                        .and_then(Value::as_object_mut)
                        .expect("ecosystems object");
                    if !ecosystems.contains_key(&ecosystem) {
                        ecosystems.insert(
                            ecosystem.clone(),
                            object(vec![
                                ("support", text(support_for(&ecosystem))),
                                ("files", array(Vec::new())),
                            ]),
                        );
                    }
                    if let Some(Value::Array(files)) = ecosystems
                        .get_mut(&ecosystem)
                        .and_then(|entry| entry.get_mut("files"))
                    {
                        files.push(object(vec![("path", text(&rel)), ("role", text(&role))]));
                    }
                    if role == "lockfile" {
                        push_array(
                            &mut result,
                            "lockfiles",
                            object(vec![
                                ("path", text(&rel)),
                                ("manager", text(ecosystem.clone())),
                            ]),
                        );
                    }
                    let parsed = if name == "Cargo.toml" {
                        Some(parse_cargo(&full, root))
                    } else if name == "pyproject.toml" {
                        Some(parse_pyproject(&full, root))
                    } else if is_requirements {
                        Some(parse_requirements(&full, root))
                    } else if name == "go.mod" {
                        Some(parse_go_mod(&full, root))
                    } else {
                        None
                    };
                    if let Some(parsed) = parsed {
                        push_array(&mut result, "other_manifests", parsed);
                    }
                }
            }
            if RUNTIME_PINS.contains(&name.as_str()) {
                let content = if ECHO_SAFE_PINS.contains(&name.as_str()) {
                    let raw = task_protocol::read_text_limit(&full, 2000).unwrap_or_default();
                    // `(read_text(full, 2000) or '').strip()`, Python's strip.
                    text(take_chars(task_protocol::py_strip(&raw), 300))
                } else {
                    text("(not echoed: config may hold tokens)")
                };
                push_array(
                    &mut result,
                    "runtime_pins",
                    object(vec![("path", text(&rel)), ("content", content)]),
                );
            }
            let ci = rel.starts_with(".github/workflows")
                || rel.starts_with(".gitlab-ci")
                || rel.starts_with(".circleci")
                || rel.starts_with(".buildkite")
                || matches!(
                    name.as_str(),
                    ".gitlab-ci.yml"
                        | "azure-pipelines.yml"
                        | "Jenkinsfile"
                        | ".travis.yml"
                        | "bitbucket-pipelines.yml"
                );
            if ci {
                push_array(&mut result, "ci", text(&rel));
            }
        }
        if stop {
            continue;
        }
        for name in kept.iter().rev() {
            stack.push(dirpath.join(name));
        }
    }

    let mut projects: Vec<Value> = Vec::new();
    for full in package_jsons {
        let mut pkg = parse_package_json(&full, root);
        let directory = full.parent().unwrap_or(root).to_path_buf();
        let (manager, evidence, conflicts) = detect_js_manager(&directory, &pkg, root);
        if let Some(map) = pkg.as_object_mut() {
            map.insert("manager".to_string(), opt_text(manager.as_deref()));
            map.insert(
                "manager_evidence".to_string(),
                array(evidence.into_iter().map(text).collect()),
            );
            map.insert(
                "conflicts".to_string(),
                array(
                    conflicts
                        .iter()
                        .map(|conflict| text(conflict.as_str()))
                        .collect(),
                ),
            );
        }
        for conflict in &conflicts {
            let path = get_str(&pkg, "path").unwrap_or("").to_string();
            push_array(&mut result, "warnings", text(format!("{path}: {conflict}")));
        }
        let lifecycle: Vec<String> = get(&pkg, "lifecycle_scripts")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !lifecycle.is_empty() {
            let note = format!(
                "own lifecycle scripts run on install: {}",
                lifecycle.join(", ")
            );
            if let Some(map) = pkg.as_object_mut() {
                map.insert("note".to_string(), text(note));
            }
        }
        projects.push(pkg);
    }
    result.insert("js_projects".to_string(), array(projects.clone()));

    if !projects.is_empty() {
        let files: Vec<Value> = projects
            .iter()
            .map(|project| {
                object(vec![
                    ("path", opt_value(get(project, "path"))),
                    ("role", text("manifest")),
                ])
            })
            .collect();
        let ecosystems = result
            .get_mut("ecosystems")
            .and_then(Value::as_object_mut)
            .expect("ecosystems object");
        ecosystems.insert(
            "javascript".to_string(),
            object(vec![("support", text("full")), ("files", array(files))]),
        );
    }

    {
        let ecosystems = result
            .get("ecosystems")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (name, info) in ecosystems {
            if get_str(&info, "support") == Some("advisory") {
                push_array(&mut result, "unsupported", text(name));
            }
        }
    }

    let mut managers: Vec<String> = projects
        .iter()
        .map(|project| {
            get_str(project, "manager")
                .filter(|value| !value.is_empty())
                .unwrap_or("unknown")
                .to_string()
        })
        .collect();
    managers.sort();
    managers.dedup();
    let ecosystems = result
        .get("ecosystems")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut ecosystem_summary = Map::new();
    let mut ecosystem_names: Vec<String> = ecosystems.keys().cloned().collect();
    ecosystem_names.sort();
    for name in ecosystem_names {
        if let Some(info) = ecosystems.get(&name) {
            ecosystem_summary.insert(name, opt_value(get(info, "support")));
        }
    }
    let warnings = result
        .get("warnings")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let lockfiles = result
        .get("lockfiles")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    result.insert(
        "summary".to_string(),
        object(vec![
            ("js_projects", uint(projects.len())),
            (
                "js_managers",
                array(managers.into_iter().map(text).collect()),
            ),
            ("ecosystems", Value::Object(ecosystem_summary)),
            ("lockfiles", uint(lockfiles)),
            ("warnings", uint(warnings)),
        ]),
    );
    let _ = int(0);
    let _ = json_compact;
    let _ = BTreeSet::<String>::new();
    Value::Object(result)
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(false)
}
