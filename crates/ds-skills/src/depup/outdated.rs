//! Native read-only outdated queries with a registry fallback.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::task_protocol;

use super::classify::classify;
use super::constants::NPM_SAFE_ENV;
use super::hazard::{native_query_hazards, rust_toolchain_hazard};
use super::host::Host;
use super::inventory::{inventory, valid_npm_name};
use super::util::{
    self, array, boolean, get, get_array, get_str, object, opt_value, path_string, relpath,
    take_chars, text, truthy,
};

static UPDATING_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Python's `\s` includes `\x1c`-`\x1f`; Rust's does not.
    let space = crate::task_protocol::py_space_class();
    Regex::new(&format!(
        r"^[{space}]*(Updating|Downgrading)[{space}]+([^{space}]+)[{space}]+v([^{space}]+)[{space}]+->[{space}]+v([^{space}]+)"
    ))
    .expect("valid regex")
});
static UNCHANGED_RE: LazyLock<Regex> = LazyLock::new(|| {
    let space = crate::task_protocol::py_space_class();
    Regex::new(&format!(
        r"^[{space}]*Unchanged[{space}]+([^{space}]+)[{space}]+v([^{space}]+)[{space}]+\(available:[{space}]+v([^)]+)\)"
    ))
    .expect("valid regex")
});
static UV_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Python's `\S` (which also excludes `\x1c`-`\x1f`).
    let space = crate::task_protocol::py_space_class();
    Regex::new(&format!(
        r"([A-Za-z0-9_.\-]+) v([^{space}]+)(?: \[[^\]]*\])?.*\(latest: v([^)]+)\)"
    ))
    .expect("valid regex")
});

fn rc_text(rc: Option<i32>) -> String {
    rc.map(|code| code.to_string())
        .unwrap_or_else(|| "None".to_string())
}

fn last_chars(value: &str, count: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    let start = chars.len().saturating_sub(count);
    chars[start..].iter().collect()
}

/// `depup._npm_outdated`.
pub fn npm_outdated(
    host: &dyn Host,
    project_dir: &Path,
    manager: &str,
    root: &Path,
    timeout: i64,
    workspace_root: bool,
) -> Value {
    let mut argv: Vec<String> = vec![
        "npm".to_string(),
        "outdated".to_string(),
        "--json".to_string(),
        "--long".to_string(),
    ];
    if manager == "pnpm" {
        argv = vec![
            "pnpm".to_string(),
            "outdated".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ];
    }
    if workspace_root {
        if manager == "npm" {
            argv.push("--workspaces".to_string());
            argv.push("--include-workspace-root".to_string());
        } else {
            argv.push("--recursive".to_string());
        }
    }
    let res = util::run_seconds(
        host,
        &argv,
        Some(project_dir),
        timeout,
        Some(NPM_SAFE_ENV),
        None,
    );
    let mut out = Map::new();
    out.insert("command".to_string(), text(argv.join(" ")));
    out.insert("cwd".to_string(), text(relpath(project_dir, root)));
    out.insert("records".to_string(), array(Vec::new()));
    if let Some(error) = &res.error {
        out.insert("error".to_string(), text(error));
        return Value::Object(out);
    }
    let body = task_protocol::py_strip(&res.stdout);
    if body.is_empty() {
        let error = if matches!(res.rc, Some(0) | Some(1)) {
            Value::Null
        } else {
            let trimmed = task_protocol::py_strip(&res.stderr);
            if trimmed.is_empty() {
                text(format!("rc={}", rc_text(res.rc)))
            } else {
                text(take_chars(trimmed, 500))
            }
        };
        out.insert("error".to_string(), error);
        return Value::Object(out);
    }
    let mut data = match crate::pyjson::loads(body) {
        Ok(value) => value,
        Err(_) => {
            out.insert(
                "error".to_string(),
                text(format!("unparseable output: {}", take_chars(body, 300))),
            );
            return Value::Object(out);
        }
    };
    if let Value::Array(items) = &data {
        let mut mapping = Map::new();
        for item in items {
            if !item.is_object() {
                continue;
            }
            let key = get(item, "packageName")
                .filter(|value| truthy(value))
                .or_else(|| get(item, "name").filter(|value| truthy(value)));
            if let Some(Value::String(key)) = key {
                mapping.insert(key.clone(), item.clone());
            }
        }
        data = Value::Object(mapping);
    }
    let mut records: Vec<Value> = Vec::new();
    if let Value::Object(mapping) = &data {
        let mut entries: Vec<(&String, &Value)> = mapping.iter().collect();
        entries.sort_by(|left, right| left.0.cmp(right.0));
        for (name, item) in entries {
            let list: Vec<&Value> = match item {
                Value::Array(items) => items.iter().collect(),
                other => vec![other],
            };
            for entry in list {
                if !entry.is_object() {
                    continue;
                }
                let kind = match get(entry, "type") {
                    Some(value) if truthy(value) => value.clone(),
                    _ => opt_value(get(entry, "dependencyType")),
                };
                let workspace = workspace_value(entry);
                records.push(object(vec![
                    ("ecosystem", text("javascript")),
                    ("manager", text(manager)),
                    ("name", text(name)),
                    ("current", opt_value(get(entry, "current"))),
                    ("wanted", opt_value(get(entry, "wanted"))),
                    ("latest", opt_value(get(entry, "latest"))),
                    ("type", kind),
                    ("workspace", workspace),
                    (
                        "deprecated",
                        boolean(get(entry, "isDeprecated").is_some_and(truthy)),
                    ),
                ]));
            }
        }
    }
    out.insert("records".to_string(), array(records));
    Value::Object(out)
}

fn workspace_value(entry: &Value) -> Value {
    let dependent = get(entry, "dependent");
    if dependent.is_some_and(truthy) {
        return opt_value(dependent);
    }
    let location = get(entry, "location");
    if location.is_some_and(truthy) {
        return opt_value(location);
    }
    let packages = get(entry, "dependentPackages");
    let first = match packages {
        Some(Value::Array(items)) if !items.is_empty() => items.first(),
        _ => None,
    };
    match first.and_then(|item| get(item, "name")) {
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

/// `depup._registry_view`.
pub fn registry_view(host: &dyn Host, name: &str, timeout: i64, cwd: &Path) -> Value {
    if !valid_npm_name(name) {
        return object(vec![("error", text("invalid package name"))]);
    }
    let argv: Vec<String> = vec![
        "npm".to_string(),
        "view".to_string(),
        name.to_string(),
        "dist-tags".to_string(),
        "deprecated".to_string(),
        "--json".to_string(),
    ];
    let res = util::run_seconds(host, &argv, Some(cwd), timeout, Some(NPM_SAFE_ENV), None);
    if res.rc != Some(0) {
        let error = res
            .error
            .clone()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                let trimmed = task_protocol::py_strip(&res.stderr);
                (!trimmed.is_empty()).then(|| take_chars(trimmed, 200))
            })
            .unwrap_or_else(|| format!("rc={}", rc_text(res.rc)));
        return object(vec![("error", text(error))]);
    }
    let body = if res.stdout.is_empty() {
        "{}".to_string()
    } else {
        res.stdout.clone()
    };
    let data = match crate::pyjson::loads(&body) {
        Ok(value) => value,
        Err(_) => return object(vec![("error", text("unparseable npm view output"))]),
    };
    let tags = if data.is_object() && get(&data, "dist-tags").is_some() {
        get(&data, "dist-tags").cloned().unwrap_or(Value::Null)
    } else {
        data.clone()
    };
    let deprecated = if data.is_object() {
        get(&data, "deprecated").is_some_and(truthy)
    } else {
        false
    };
    let latest = if tags.is_object() {
        opt_value(get(&tags, "latest"))
    } else {
        Value::Null
    };
    object(vec![
        ("latest", latest),
        ("deprecated", boolean(deprecated)),
    ])
}

/// `depup._registry_outdated`.
pub fn registry_outdated(
    host: &dyn Host,
    pkg: &Value,
    project_dir: &Path,
    manager: &str,
    root: &Path,
    timeout: i64,
) -> Value {
    let mut out = Map::new();
    out.insert(
        "command".to_string(),
        text("npm view <name> dist-tags deprecated --json (registry fallback)"),
    );
    out.insert("cwd".to_string(), text(relpath(project_dir, root)));
    out.insert("records".to_string(), array(Vec::new()));
    if host.which("npm").is_none() {
        out.insert(
            "error".to_string(),
            text("npm not found; registry fallback unavailable"),
        );
        return Value::Object(out);
    }
    let mut deps: Vec<Value> = Vec::new();
    let mut records: Vec<Value> = Vec::new();
    for dep in get_array(pkg, "dependencies").into_iter().flatten() {
        let kind = get_str(dep, "kind").unwrap_or("");
        if !matches!(kind, "semver" | "prerelease" | "unbounded") {
            continue;
        }
        let name = get_str(dep, "name").unwrap_or("");
        if !valid_npm_name(name) || name.chars().count() > 214 {
            records.push(object(vec![
                ("ecosystem", text("javascript")),
                ("manager", text(manager)),
                ("name", text(name)),
                ("declared", opt_value(get(dep, "spec"))),
                ("current", Value::Null),
                ("latest", Value::Null),
                ("type", opt_value(get(dep, "type"))),
                (
                    "error",
                    text("invalid package name: not queried (possible injection)"),
                ),
            ]));
            continue;
        }
        deps.push(dep.clone());
    }
    for dep in &deps {
        let name = get_str(dep, "name").unwrap_or("");
        let (installed, _) = task_protocol::read_json(
            &project_dir
                .join("node_modules")
                .join(name)
                .join("package.json"),
        );
        let installed_version = installed
            .as_ref()
            .filter(|value| value.is_object())
            .and_then(|value| get(value, "version"))
            .cloned()
            .unwrap_or(Value::Null);
        let view = registry_view(host, name, timeout, project_dir);
        records.push(object(vec![
            ("ecosystem", text("javascript")),
            ("manager", text(manager)),
            ("name", text(name)),
            ("declared", opt_value(get(dep, "spec"))),
            ("current", installed_version),
            ("wanted", Value::Null),
            ("latest", opt_value(get(&view, "latest"))),
            ("type", opt_value(get(dep, "type"))),
            (
                "workspace",
                match get(pkg, "name") {
                    Some(value) if truthy(value) => value.clone(),
                    _ => opt_value(get(pkg, "path")),
                },
            ),
            (
                "deprecated",
                get(&view, "deprecated").cloned().unwrap_or(boolean(false)),
            ),
            ("error", opt_value(get(&view, "error"))),
        ]));
    }
    out.insert("records".to_string(), array(records));
    Value::Object(out)
}

/// `depup._cargo_outdated`.
pub fn cargo_outdated(host: &dyn Host, directory: &Path, root: &Path, timeout: i64) -> Value {
    let argv: Vec<String> = vec![
        "cargo".to_string(),
        "update".to_string(),
        "--dry-run".to_string(),
        "--verbose".to_string(),
    ];
    let res = util::run_seconds(host, &argv, Some(directory), timeout, None, None);
    let mut out = Map::new();
    out.insert("command".to_string(), text(argv.join(" ")));
    out.insert("cwd".to_string(), text(relpath(directory, root)));
    out.insert("records".to_string(), array(Vec::new()));
    out.insert(
        "note".to_string(),
        text("lists semver-compatible lockfile updates plus \"Unchanged ... (available: X)\" incompatible ones"),
    );
    if res.error.is_some() || res.rc != Some(0) {
        let error = res
            .error
            .clone()
            .unwrap_or_else(|| last_chars(task_protocol::py_strip(&res.stderr), 500));
        out.insert("error".to_string(), text(error));
        return Value::Object(out);
    }
    let mut records: Vec<Value> = Vec::new();
    for line in task_protocol::py_splitlines(&res.stderr) {
        if let Some(captures) = UPDATING_RE.captures(&line) {
            let get = |index: usize| {
                captures
                    .get(index)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default()
            };
            records.push(object(vec![
                ("ecosystem", text("rust")),
                ("name", text(get(2))),
                ("current", text(get(3))),
                ("wanted", text(get(4))),
                ("latest", text(get(4))),
                ("type", text("lock")),
            ]));
            continue;
        }
        if let Some(captures) = UNCHANGED_RE.captures(&line) {
            let get = |index: usize| {
                captures
                    .get(index)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default()
            };
            records.push(object(vec![
                ("ecosystem", text("rust")),
                ("name", text(get(1))),
                ("current", text(get(2))),
                ("wanted", text(get(2))),
                ("latest", text(get(3))),
                ("type", text("requires-manifest-change")),
            ]));
        }
    }
    out.insert("records".to_string(), array(records));
    Value::Object(out)
}

/// `depup._go_outdated`.
pub fn go_outdated(host: &dyn Host, directory: &Path, root: &Path, timeout: i64) -> Value {
    let argv: Vec<String> = vec![
        "go".to_string(),
        "list".to_string(),
        "-m".to_string(),
        "-u".to_string(),
        "-json".to_string(),
        "all".to_string(),
    ];
    let res = util::run_seconds(
        host,
        &argv,
        Some(directory),
        timeout,
        Some(&[
            ("GOFLAGS", "-mod=readonly"),
            ("GOTOOLCHAIN", "local"),
            ("GOWORK", "off"),
        ]),
        None,
    );
    let mut out = Map::new();
    out.insert(
        "command".to_string(),
        text(format!(
            "GOFLAGS=-mod=readonly GOTOOLCHAIN=local {}",
            argv.join(" ")
        )),
    );
    out.insert("cwd".to_string(), text(relpath(directory, root)));
    out.insert("records".to_string(), array(Vec::new()));
    out.insert(
        "note".to_string(),
        text("read-only module mode: may fill the Go module cache (outside the repo), never edits go.mod/go.sum"),
    );
    if res.error.is_some() || res.rc != Some(0) {
        let error = res
            .error
            .clone()
            .unwrap_or_else(|| last_chars(task_protocol::py_strip(&res.stderr), 500));
        out.insert("error".to_string(), text(error));
        return Value::Object(out);
    }
    let mut records: Vec<Value> = Vec::new();
    for value in raw_decode_values(&res.stdout) {
        if get(&value, "Main").is_some_and(truthy) {
            continue;
        }
        let Some(update) = get(&value, "Update") else {
            continue;
        };
        if !truthy(update) {
            continue;
        }
        let name = get_str(&value, "Path").unwrap_or("");
        records.push(object(vec![
            ("ecosystem", text("go")),
            ("name", text(name)),
            ("current", opt_value(get(&value, "Version"))),
            ("wanted", opt_value(get(update, "Version"))),
            ("latest", opt_value(get(update, "Version"))),
            (
                "type",
                text(if get(&value, "Indirect").is_some_and(truthy) {
                    "indirect"
                } else {
                    "direct"
                }),
            ),
            (
                "deprecated",
                boolean(get(&value, "Deprecated").is_some_and(truthy)),
            ),
        ]));
    }
    out.insert("records".to_string(), array(records));
    Value::Object(out)
}

/// Decode a stream of concatenated JSON values like `JSONDecoder.raw_decode`.
fn raw_decode_values(text: &str) -> Vec<Value> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0usize;
    let mut values: Vec<Value> = Vec::new();
    while index < chars.len() {
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index >= chars.len() {
            break;
        }
        let Some(end) = scan_json_value(&chars, index) else {
            break;
        };
        let slice: String = chars[index..end].iter().collect();
        if let Ok(value) = crate::pyjson::loads(&slice) {
            values.push(value);
        }
        index = end;
    }
    values
}

fn scan_json_value(chars: &[char], start: usize) -> Option<usize> {
    match chars.get(start)? {
        '{' | '[' => {
            let mut depth = 0i32;
            let mut index = start;
            let mut in_string = false;
            let mut escaped = false;
            while index < chars.len() {
                let letter = chars[index];
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if letter == '\\' {
                        escaped = true;
                    } else if letter == '"' {
                        in_string = false;
                    }
                } else {
                    match letter {
                        '"' => in_string = true,
                        '{' | '[' => depth += 1,
                        '}' | ']' => {
                            depth -= 1;
                            if depth == 0 {
                                return Some(index + 1);
                            }
                        }
                        _ => {}
                    }
                }
                index += 1;
            }
            None
        }
        '"' => {
            let mut index = start + 1;
            let mut escaped = false;
            while index < chars.len() {
                let letter = chars[index];
                if escaped {
                    escaped = false;
                } else if letter == '\\' {
                    escaped = true;
                } else if letter == '"' {
                    return Some(index + 1);
                }
                index += 1;
            }
            None
        }
        _ => {
            let mut index = start;
            while index < chars.len()
                && !chars[index].is_whitespace()
                && !matches!(chars[index], ',' | ']' | '}' | '[' | '{')
            {
                index += 1;
            }
            (index > start).then_some(index)
        }
    }
}

/// `depup._python_outdated`.
pub fn python_outdated(host: &dyn Host, directory: &Path, root: &Path, timeout: i64) -> Value {
    let mut out = Map::new();
    if directory.join("uv.lock").is_file() && host.which("uv").is_some() {
        let argv: Vec<String> = vec![
            "uv".to_string(),
            "tree".to_string(),
            "--outdated".to_string(),
            "--frozen".to_string(),
            "--depth".to_string(),
            "1".to_string(),
        ];
        let res = util::run_seconds(host, &argv, Some(directory), timeout, None, None);
        out.insert("command".to_string(), text(argv.join(" ")));
        out.insert("cwd".to_string(), text(relpath(directory, root)));
        out.insert("records".to_string(), array(Vec::new()));
        if res.error.is_some() || res.rc != Some(0) {
            let error = res
                .error
                .clone()
                .unwrap_or_else(|| last_chars(task_protocol::py_strip(&res.stderr), 500));
            out.insert("error".to_string(), text(error));
            return Value::Object(out);
        }
        let mut records: Vec<Value> = Vec::new();
        for line in task_protocol::py_splitlines(&res.stdout) {
            if let Some(captures) = UV_RE.captures(&line) {
                let get = |index: usize| {
                    captures
                        .get(index)
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default()
                };
                records.push(object(vec![
                    ("ecosystem", text("python")),
                    ("name", text(get(1))),
                    ("current", text(get(2))),
                    ("latest", text(get(3))),
                    ("wanted", Value::Null),
                    ("type", text("direct")),
                ]));
            }
        }
        out.insert("records".to_string(), array(records));
        return Value::Object(out);
    }
    out.insert("command".to_string(), Value::Null);
    out.insert("cwd".to_string(), text(relpath(directory, root)));
    out.insert("records".to_string(), array(Vec::new()));
    out.insert(
        "error".to_string(),
        text("no uv.lock (or uv missing): use the project's own tool (poetry show --outdated, pip list --outdated inside its venv); see references/ecosystems.md"),
    );
    Value::Object(out)
}

enum Query {
    Npm {
        directory: PathBuf,
        manager: String,
        workspace_root: bool,
    },
    Registry {
        pkg: Value,
        directory: PathBuf,
        manager: String,
    },
    Cargo {
        directory: PathBuf,
    },
    Go {
        directory: PathBuf,
    },
    Python {
        directory: PathBuf,
    },
    Fixed(Value),
}

fn run_query(host: &dyn Host, root: &Path, timeout: i64, query: &Query) -> Value {
    match query {
        Query::Npm {
            directory,
            manager,
            workspace_root,
        } => npm_outdated(host, directory, manager, root, timeout, *workspace_root),
        Query::Registry {
            pkg,
            directory,
            manager,
        } => registry_outdated(host, pkg, directory, manager, root, timeout),
        Query::Cargo { directory } => cargo_outdated(host, directory, root, timeout),
        Query::Go { directory } => go_outdated(host, directory, root, timeout),
        Query::Python { directory } => python_outdated(host, directory, root, timeout),
        Query::Fixed(value) => value.clone(),
    }
}

/// `depup.outdated`.
pub fn outdated(host: &dyn Host, root: &Path, timeout: i64) -> Value {
    let inv = inventory(root);
    let mut result = Map::new();
    result.insert("root".to_string(), text(path_string(root)));
    result.insert("queries".to_string(), array(Vec::new()));
    result.insert("records".to_string(), array(Vec::new()));
    result.insert("skipped".to_string(), array(Vec::new()));

    let projects: Vec<Value> = get_array(&inv, "js_projects").cloned().unwrap_or_default();
    let pnpm_workspaces: Vec<Value> = get_array(&inv, "pnpm_workspaces")
        .cloned()
        .unwrap_or_default();

    let mut workspace_roots: BTreeSet<PathBuf> = BTreeSet::new();
    for project in &projects {
        let workspaces = get(project, "workspaces");
        if workspaces.is_some_and(truthy)
            && let Some(path) = get_str(project, "path")
            && let Some(parent) = root.join(path).parent()
        {
            workspace_roots.insert(parent.to_path_buf());
        }
    }
    for workspace in &pnpm_workspaces {
        if let Some(path) = get_str(workspace, "path")
            && let Some(parent) = root.join(path).parent()
        {
            workspace_roots.insert(parent.to_path_buf());
        }
    }

    let mut by_dir: HashMap<PathBuf, Value> = HashMap::new();
    for project in &projects {
        if let Some(path) = get_str(project, "path") {
            let directory = root
                .join(path)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| root.to_path_buf());
            by_dir.insert(directory, project.clone());
        }
    }
    let mut hazards_of: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for (directory, project) in &by_dir {
        let manager = get_str(project, "manager");
        hazards_of.insert(
            directory.clone(),
            native_query_hazards(directory, root, manager, project),
        );
    }

    let native_root = |directory: &Path| -> bool {
        let Some(project) = by_dir.get(directory) else {
            return false;
        };
        let manager = get_str(project, "manager").unwrap_or("");
        matches!(manager, "npm" | "pnpm")
            && host.which(manager).is_some()
            && hazards_of.get(directory).is_none_or(Vec::is_empty)
    };

    let mut tasks: Vec<Query> = Vec::new();
    let mut hazards: Vec<String> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for project in &projects {
        let Some(path) = get_str(project, "path") else {
            continue;
        };
        let directory = root
            .join(path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.to_path_buf());
        let manager = get_str(project, "manager").map(ToString::to_string);
        let covered = workspace_roots.iter().any(|workspace| {
            workspace != &directory
                && task_protocol::within(workspace, &directory)
                && native_root(workspace)
        });
        if covered {
            continue;
        }
        let project_hazards = hazards_of.get(&directory).cloned().unwrap_or_default();
        if !project_hazards.is_empty() {
            skipped.push(text(format!(
                "{}: native {} query skipped: {}; used registry fallback",
                path,
                manager.as_deref().unwrap_or("None"),
                project_hazards.join("; ")
            )));
            hazards.extend(project_hazards.iter().cloned());
            tasks.push(Query::Registry {
                pkg: project.clone(),
                directory,
                manager: manager.unwrap_or_else(|| "unknown".to_string()),
            });
        } else if matches!(manager.as_deref(), Some("npm") | Some("pnpm"))
            && host.which(manager.as_deref().unwrap_or("")).is_some()
        {
            tasks.push(Query::Npm {
                workspace_root: workspace_roots.contains(&directory),
                directory,
                manager: manager.unwrap(),
            });
        } else {
            if matches!(manager.as_deref(), Some("npm") | Some("pnpm")) {
                skipped.push(text(format!(
                    "{}: {} not installed; using registry fallback",
                    path,
                    manager.as_deref().unwrap_or("")
                )));
            }
            tasks.push(Query::Registry {
                pkg: project.clone(),
                directory,
                manager: manager.unwrap_or_else(|| "unknown".to_string()),
            });
        }
    }

    let manifests: Vec<Value> = get_array(&inv, "other_manifests")
        .cloned()
        .unwrap_or_default();
    let mut covered: Vec<(String, PathBuf)> = Vec::new();
    for manifest in &manifests {
        let Some(path) = get_str(manifest, "path") else {
            continue;
        };
        let directory = root
            .join(path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.to_path_buf());
        let ecosystem = get_str(manifest, "ecosystem").unwrap_or("").to_string();
        let key = (ecosystem.clone(), directory.clone());
        if covered.contains(&key) {
            continue;
        }
        covered.push(key);
        match ecosystem.as_str() {
            "rust" => {
                let nested = covered.iter().any(|(kind, covered_dir)| {
                    kind == "rust"
                        && covered_dir != &directory
                        && task_protocol::within(covered_dir, &directory)
                });
                if nested {
                    continue;
                }
                if let Some(hazard) = rust_toolchain_hazard(&directory, root) {
                    hazards.push(hazard.clone());
                    tasks.push(Query::Fixed(object(vec![
                        ("cwd", text(path)),
                        ("records", array(Vec::new())),
                        ("error", text(format!("cargo query skipped: {hazard}"))),
                    ])));
                } else if host.which("cargo").is_some() {
                    tasks.push(Query::Cargo { directory });
                } else {
                    tasks.push(Query::Fixed(object(vec![
                        ("cwd", text(path)),
                        ("records", array(Vec::new())),
                        ("error", text("cargo not installed")),
                    ])));
                }
            }
            "go" => {
                if host.which("go").is_some() {
                    tasks.push(Query::Go { directory });
                } else {
                    tasks.push(Query::Fixed(object(vec![
                        ("cwd", text(path)),
                        ("records", array(Vec::new())),
                        ("error", text("go not installed")),
                    ])));
                }
            }
            "python" => {
                tasks.push(Query::Python { directory });
            }
            _ => continue,
        }
    }

    for ecosystem in get_array(&inv, "unsupported").into_iter().flatten() {
        skipped.push(text(format!(
            "{}: advisory support only (no automated outdated query)",
            ecosystem.as_str().unwrap_or("")
        )));
    }

    let queries: Vec<Value> = tasks
        .iter()
        .map(|task| run_query(host, root, timeout, task))
        .collect();
    let mut records: Vec<Value> = Vec::new();
    for query in &queries {
        if let Some(items) = get_array(query, "records") {
            records.extend(items.iter().cloned());
        }
    }
    let errors: Vec<Value> = queries
        .iter()
        .filter(|query| get(query, "error").is_some_and(truthy))
        .map(|query| {
            object(vec![
                ("cwd", opt_value(get(query, "cwd"))),
                ("error", opt_value(get(query, "error"))),
            ])
        })
        .collect();

    result.insert("queries".to_string(), array(queries));
    result.insert("records".to_string(), array(records));
    result.insert("skipped".to_string(), array(skipped));
    if !hazards.is_empty() {
        let unique: BTreeSet<String> = hazards.into_iter().collect();
        result.insert(
            "hazards".to_string(),
            array(unique.into_iter().map(text).collect()),
        );
    }
    result.insert("errors".to_string(), array(errors));
    Value::Object(result)
}

/// `outdated --classify`: append the classified view.
pub fn outdated_classified(host: &dyn Host, root: &Path, timeout: i64) -> Value {
    let mut result = outdated(host, root, timeout);
    let records = get_array(&result, "records").cloned().unwrap_or_default();
    if let Some(map) = result.as_object_mut() {
        map.insert("classified".to_string(), classify(&records));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    struct MockHost {
        output: String,
    }

    impl Host for MockHost {
        fn which(&self, name: &str) -> Option<PathBuf> {
            (name == "npm").then(|| PathBuf::from("/usr/bin/npm"))
        }

        fn run(
            &self,
            _argv: &[String],
            _cwd: Option<&Path>,
            _timeout: Duration,
            _env: Option<&[(&str, &str)]>,
            _input: Option<&str>,
        ) -> task_protocol::CmdResult {
            task_protocol::CmdResult {
                rc: Some(0),
                stdout: self.output.clone(),
                stderr: String::new(),
                error: None,
            }
        }

        fn network_ok(&self, _host: &str, _port: u16, _timeout: Duration) -> bool {
            false
        }
    }

    const NPM_JSON: &str = r#"{"left-pad":{"current":"1.0.0","wanted":"1.3.0","latest":"1.3.0","type":"dependencies"}}"#;

    #[test]
    fn npm_outdated_parses_records_from_the_native_query() {
        let host = MockHost {
            output: NPM_JSON.to_string(),
        };
        let root = Path::new("/tmp/depup-outdated-root");
        let out = npm_outdated(&host, root, "npm", root, 180, false);
        assert_eq!(get_str(&out, "command"), Some("npm outdated --json --long"));
        assert_eq!(get_str(&out, "cwd"), Some("."));
        let records = get_array(&out, "records").expect("records");
        assert_eq!(records.len(), 1);
        assert_eq!(get_str(&records[0], "name"), Some("left-pad"));
        assert_eq!(get_str(&records[0], "current"), Some("1.0.0"));
        assert_eq!(get_str(&records[0], "latest"), Some("1.3.0"));
    }

    #[test]
    fn outdated_classified_appends_the_classified_view() {
        let base = std::env::temp_dir().join(format!("depup-outdated-{}", std::process::id()));
        fs::create_dir_all(&base).expect("scratch root");
        fs::write(
            base.join("package.json"),
            r#"{"name":"demo","version":"1.0.0","dependencies":{"left-pad":"^1.0.0"}}"#,
        )
        .expect("package.json");
        fs::write(
            base.join("package-lock.json"),
            r#"{"name":"demo","version":"1.0.0","lockfileVersion":3,"packages":{}}"#,
        )
        .expect("package-lock.json");
        let host = MockHost {
            output: NPM_JSON.to_string(),
        };
        let out = outdated_classified(&host, &base, 180);
        let records = get_array(&out, "records").expect("records");
        assert_eq!(records.len(), 1);
        assert_eq!(get_str(&records[0], "name"), Some("left-pad"));
        assert!(get(&out, "classified").and_then(Value::as_object).is_some());
        let errors = get_array(&out, "errors");
        assert!(errors.is_some_and(Vec::is_empty));
        fs::remove_dir_all(&base).expect("cleanup");
    }
}
