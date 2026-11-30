//! Repo-controlled config that would make a native read-only query execute code.
//!
//! The Python original uses two regular expressions with lookbehind; the
//! `regex` crate has no lookaround, so the pnpm hazard check is re-implemented
//! as an exact left-to-right scanner with the same matching rules.

use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::constants::CONFIG_READ_CAP;
use super::util::{get_str, is_space, is_word_char, py_repr_str, relpath, take_chars, truthy};
use crate::task_protocol::{PY_DOLLAR, py_icase_eq, py_word_class};

static PNPM_CONFIG_KEYS: &[&str] = &["configdependencies", "globalpnpmfile", "pnpmfile"];
static PNPM_VERSION_KEY: &str = "managepackagemanagerversions";
static COREPACK_ENV_FILE: &str = ".corepack.env";
static CARGO_CONFIG_FILES: &[&str] = &["config", "config.toml"];
static CARGO_CREDENTIAL_KEYS: &[&str] = &[
    "credential-provider",
    "global-credential-providers",
    "credential-alias",
];
static CARGO_PROGRAM_KEYS: &[&str] = &[
    "net.git-fetch-with-cli",
    "build.rustc",
    "build.rustc-wrapper",
    "build.rustc-workspace-wrapper",
];
static CARGO_LOADER_KEYS: &[&str] = &["include", "unstable"];
static RUST_TOOLCHAIN_FILES: &[&str] = &["rust-toolchain.toml", "rust-toolchain"];

static BARE_CHANNEL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^[A-Za-z0-9._-]+{PY_DOLLAR}")).expect("valid regex"));
static PACKAGE_MANAGER_RE: LazyLock<Regex> = LazyLock::new(|| {
    // `\w` is CPython's, and Python's `$` also matches before one final newline.
    Regex::new(&format!(
        r"^[a-z]+@\d+\.\d+\.\d+[{}.+-]*{PY_DOLLAR}",
        py_word_class()
    ))
    .expect("valid regex")
});

/// `(text, hazard reason)` for a config file; either the whole file or why it
/// must be treated as a hazard.
pub fn read_config(path: &Path) -> (Option<String>, Option<String>) {
    if !path.exists() {
        return (None, None);
    }
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            return (
                None,
                Some(format!("could not be read ({})", os_error_name(&error))),
            );
        }
    };
    let mut data: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => data.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return (
                    None,
                    Some(format!("could not be read ({})", os_error_name(&error))),
                );
            }
        }
        if data.len() > CONFIG_READ_CAP {
            break;
        }
    }
    if data.len() > CONFIG_READ_CAP {
        return (
            None,
            Some(format!(
                "is larger than the {CONFIG_READ_CAP}-byte read cap (not inspected)"
            )),
        );
    }
    (Some(String::from_utf8_lossy(&data).into_owned()), None)
}

fn os_error_name(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::IsADirectory => "IsADirectoryError",
        _ => "OSError",
    }
}

/// `depup._config_key`: lower-case and keep `[a-z0-9]` only.
pub fn config_key(key: &str) -> String {
    key.to_lowercase()
        .chars()
        .filter(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit())
        .collect()
}

fn pnpm_truthy(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            // `value.strip()`, Python's strip (`\x1c`-`\x1f` included).
            let lowered = crate::task_protocol::py_strip(text).to_lowercase();
            !matches!(lowered.as_str(), "" | "0" | "false" | "no" | "off")
        }
        other => truthy(other),
    }
}

/// `depup._pnpm_manifest_hazard`.
pub fn pnpm_manifest_hazard(text: &str) -> Option<String> {
    let data = match crate::pyjson::loads(text) {
        Ok(value) => value,
        Err(_) => {
            return Some("is not valid JSON (JSONDecodeError); not inspected".to_string());
        }
    };
    if !data.is_object() {
        return Some("is not a JSON object; not inspected".to_string());
    }
    walk_pnpm(&data)
}

fn walk_pnpm(node: &Value) -> Option<String> {
    let map = node.as_object()?;
    for (key, value) in map {
        let normalized = config_key(key);
        if PNPM_CONFIG_KEYS.contains(&normalized.as_str()) {
            return Some(
                "declares pnpm configDependencies/pnpmfile hooks (code loaded by pnpm)".to_string(),
            );
        }
        if normalized == PNPM_VERSION_KEY && pnpm_truthy(value) {
            return Some(
                "enables package-manager version downloads (pnpm may fetch and run it)".to_string(),
            );
        }
        if let Some(found) = walk_pnpm(value) {
            return Some(found);
        }
    }
    None
}

// ------------------------------------------------------------------ pnpm regex

/// Exact replacement for `PNPM_CONFIG_HAZARD_RE` (a lookbehind pattern).
pub fn pnpm_config_hazard_matches(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    for index in 0..chars.len() {
        if index > 0 && (is_word_char(chars[index - 1]) || chars[index - 1] == '-') {
            continue;
        }
        if starts_pnpmfile(&chars, index)
            || starts_config_dependencies(&chars, index)
            || starts_manage_versions(&chars, index)
        {
            return true;
        }
    }
    false
}

fn starts_with_ci(chars: &[char], start: usize, needle: &str) -> bool {
    let expected: Vec<char> = needle.chars().collect();
    if start + expected.len() > chars.len() {
        return false;
    }
    chars[start..start + expected.len()]
        .iter()
        .zip(expected.iter())
        .all(|(left, right)| py_icase_eq(*left, *right))
}

fn skip_optional_separator(chars: &[char], index: &mut usize) {
    if *index < chars.len()
        && (is_space(chars[*index]) || chars[*index] == '_' || chars[*index] == '-')
    {
        *index += 1;
    }
}

fn skip_spaces(chars: &[char], index: &mut usize) {
    while *index < chars.len() && is_space(chars[*index]) {
        *index += 1;
    }
}

fn is_quote(letter: char) -> bool {
    letter == '"' || letter == '\''
}

fn ends_at_word_boundary(chars: &[char], index: usize) -> bool {
    index >= chars.len() || !is_word_char(chars[index])
}

fn starts_pnpmfile(chars: &[char], start: usize) -> bool {
    let mut index = start;
    if index < chars.len() && is_quote(chars[index]) {
        index += 1;
    }
    if starts_with_ci(chars, index, "global") {
        index += 6;
        skip_optional_separator(chars, &mut index);
    }
    if !starts_with_ci(chars, index, "pnpmfile") {
        return false;
    }
    index += 8;
    if index < chars.len() && is_quote(chars[index]) {
        index += 1;
    }
    skip_spaces(chars, &mut index);
    index < chars.len() && (chars[index] == '=' || chars[index] == ':')
}

fn starts_config_dependencies(chars: &[char], start: usize) -> bool {
    let mut index = start;
    if !starts_with_ci(chars, index, "config") {
        return false;
    }
    index += 6;
    skip_optional_separator(chars, &mut index);
    if !starts_with_ci(chars, index, "dependencies") {
        return false;
    }
    index += 12;
    ends_at_word_boundary(chars, index)
}

fn starts_manage_versions(chars: &[char], start: usize) -> bool {
    let mut index = start;
    if index < chars.len() && is_quote(chars[index]) {
        index += 1;
    }
    for part in ["manage", "package", "manager", "versions"] {
        if !starts_with_ci(chars, index, part) {
            return false;
        }
        index += part.len();
        if part != "versions" {
            skip_optional_separator(chars, &mut index);
        }
    }
    if index < chars.len() && is_quote(chars[index]) {
        index += 1;
    }
    skip_spaces(chars, &mut index);
    if index >= chars.len() || (chars[index] != '=' && chars[index] != ':') {
        return false;
    }
    index += 1;
    skip_spaces(chars, &mut index);
    if index < chars.len() && is_quote(chars[index]) {
        index += 1;
    }
    if !starts_with_ci(chars, index, "true") {
        return false;
    }
    index += 4;
    ends_at_word_boundary(chars, index)
}

// ------------------------------------------------------------------ native queries

/// `depup.native_query_hazards`.
pub fn native_query_hazards(
    directory: &Path,
    root: &Path,
    manager: Option<&str>,
    pkg: &Value,
) -> Vec<String> {
    let mut hazards: Vec<String> = Vec::new();
    let mut probe = directory.to_path_buf();
    loop {
        if manager == Some("pnpm") {
            for name in [".pnpmfile.cjs", ".pnpmfile.mjs", "pnpmfile.js"] {
                let path = probe.join(name);
                if path.exists() {
                    hazards.push(format!(
                        "{} executes when pnpm loads config",
                        relpath(&path, root)
                    ));
                }
            }
        }
        let corepack = probe.join(COREPACK_ENV_FILE);
        if corepack.exists() {
            hazards.push(format!(
                "{} is Corepack configuration (the repo controls package-manager downloads)",
                relpath(&corepack, root)
            ));
        }
        if task_protocol_realpath_eq(&probe, root) || parent_eq(&probe) {
            break;
        }
        probe = probe.parent().unwrap_or(&probe).to_path_buf();
    }
    if manager == Some("pnpm") {
        let mut configs: Vec<std::path::PathBuf> = vec![directory.join("package.json")];
        let mut probe = directory.to_path_buf();
        loop {
            for name in [".npmrc", "pnpm-workspace.yaml"] {
                configs.push(probe.join(name));
            }
            if task_protocol_realpath_eq(&probe, root) || parent_eq(&probe) {
                break;
            }
            probe = probe.parent().unwrap_or(&probe).to_path_buf();
        }
        for path in configs {
            let (text, problem) = read_config(&path);
            let rel = relpath(&path, root);
            if let Some(problem) = problem {
                hazards.push(format!("{rel} {problem}"));
                continue;
            }
            let Some(text) = text else {
                continue;
            };
            if text.is_empty() {
                continue;
            }
            if path.file_name().is_some_and(|name| name == "package.json") {
                if let Some(hazard) = pnpm_manifest_hazard(&text) {
                    hazards.push(format!("{rel} {hazard}"));
                }
            } else if pnpm_config_hazard_matches(&text) {
                hazards.push(format!(
                    "{rel} declares pnpm configDependencies/pnpmfile or enables package-manager version downloads (code loaded by pnpm)"
                ));
            }
        }
    }
    let declared = get_str(pkg, "packageManager").unwrap_or("");
    if !declared.is_empty() && !PACKAGE_MANAGER_RE.is_match(declared) {
        hazards.push(format!(
            "packageManager {} is not name@version (Corepack may download and run it)",
            py_repr_str(&take_chars(declared, 120))
        ));
    }
    hazards
}

fn parent_eq(path: &Path) -> bool {
    path.parent().is_some_and(|parent| parent == path)
}

fn task_protocol_realpath_eq(left: &Path, right: &Path) -> bool {
    crate::task_protocol::realpath(left) == crate::task_protocol::realpath(right)
}

/// `depup._cargo_config_hazard`.
pub fn cargo_config_hazard(path: &Path) -> Option<String> {
    let (text, problem) = read_config(path);
    if problem.is_some() {
        return problem;
    }
    let text = text?;
    let data = match super::inventory::load_toml_checked(&text) {
        Ok(value) => value,
        Err(error) => {
            return Some(format!(
                "is not valid TOML ({}); not inspected",
                error.class_name()
            ));
        }
    };
    cargo_settings_hazard(&data)
}

/// `depup._cargo_settings_hazard`.
///
/// The walk recurses once per table level, exactly like Python's. The document
/// it sees parsed successfully through [`super::toml_py::load_checked`], which
/// proves a malformed document invalid before the recursive parser runs and
/// refuses anything deeper than `MAX_TOML_NESTING`, so this recursion is
/// bounded and cannot overflow the stack (REVIEW-4: the bound now measures the
/// value tree, not the bracket stack).
fn cargo_settings_hazard(data: &Value) -> Option<String> {
    fn walk(node: &Value, path: &[String]) -> Option<String> {
        let map = node.as_object()?;
        for (key, value) in map {
            let name = key.as_str();
            let mut dotted: Vec<String> = path.to_vec();
            dotted.push(name.to_string());
            let joined = dotted.join(".");
            if path.is_empty() && CARGO_LOADER_KEYS.contains(&name) {
                return Some(format!(
                    "sets top-level {name} (cargo loads extra config files or enables unstable features)"
                ));
            }
            if name == "registries" || name == "env" {
                return Some(format!(
                    "defines [{joined}] (registry credentials/sources or repository-controlled env load)"
                ));
            }
            if CARGO_CREDENTIAL_KEYS.contains(&name) {
                return Some(format!("sets {joined} (cargo may run a credential helper)"));
            }
            if dotted.first().is_some_and(|first| first == "source") && name == "replace-with" {
                return Some(format!("replaces a cargo source ({joined})"));
            }
            if CARGO_PROGRAM_KEYS.contains(&joined.as_str()) {
                return Some(format!(
                    "sets {joined} (cargo may run a repository-supplied program)"
                ));
            }
            if let Some(found) = walk(value, &dotted) {
                return Some(found);
            }
        }
        None
    }
    walk(data, &[])
}

/// `depup._rust_toolchain_hazard`.
pub fn rust_toolchain_file_hazard(path: &Path) -> Option<String> {
    let (text, problem) = read_config(path);
    if problem.is_some() {
        return problem;
    }
    let text = text?;
    // `str.splitlines()`, not `str.lines()`: CPython also splits on `\v`, `\f`,
    // `\x1c`-`\x1e`, `\x85`, `\u{2028}` and `\u{2029}`, and `strip()` is Unicode.
    let lines: Vec<String> = crate::task_protocol::py_splitlines(&text)
        .into_iter()
        .map(|line| crate::task_protocol::py_strip(&line).to_string())
        .filter(|line| !line.is_empty())
        .collect();
    if path
        .file_name()
        .is_some_and(|name| name == "rust-toolchain")
        && lines.len() == 1
        && BARE_CHANNEL_RE.is_match(&lines[0])
    {
        return None;
    }
    let data = match super::inventory::load_toml_checked(&text) {
        Ok(value) => value,
        Err(error) => {
            return Some(format!(
                "is not valid TOML ({}); not inspected",
                error.class_name()
            ));
        }
    };
    let toolchain = data.get("toolchain");
    if toolchain.is_some_and(|value| value.is_object() && value.get("path").is_some()) {
        return Some("sets toolchain.path (repo-supplied cargo would run)".to_string());
    }
    None
}

/// `depup.rust_toolchain_hazard`.
pub fn rust_toolchain_hazard(directory: &Path, root: &Path) -> Option<String> {
    let mut probe = directory.to_path_buf();
    loop {
        for name in RUST_TOOLCHAIN_FILES.iter().copied() {
            let path = probe.join(name);
            if let Some(hazard) = rust_toolchain_file_hazard(&path) {
                return Some(format!("{} {hazard}", relpath(&path, root)));
            }
        }
        for name in CARGO_CONFIG_FILES.iter().copied() {
            let path = probe.join(".cargo").join(name);
            if let Some(hazard) = cargo_config_hazard(&path) {
                return Some(format!("{} {hazard}", relpath(&path, root)));
            }
        }
        if task_protocol_realpath_eq(&probe, root) || parent_eq(&probe) {
            return None;
        }
        probe = probe.parent().unwrap_or(&probe).to_path_buf();
    }
}
