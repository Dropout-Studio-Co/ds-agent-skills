//! Small helpers that reproduce the Python idioms `depup.py` relies on.
//!
//! Everything here is deliberately boring: JSON object builders that keep
//! insertion order, Python truthiness/`or`/`%r`/`repr` behaviour, relative
//! paths, `os.path.splitext`, and the shared `json.dumps`/`sha256` helpers.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::pyjson::{self, DumpOpts};
use crate::task_protocol::{self, Sha256};

// Shared primitives are reused from their owning modules, never duplicated.
pub use crate::pyargparse::py_repr_str;
pub use crate::task_protocol::py_int_i64;

// ------------------------------------------------------------------ json

/// A new ordered JSON object.
pub fn map() -> Map<String, Value> {
    Map::new()
}

/// Build an object from `(key, value)` pairs, in that order.
pub fn object(pairs: Vec<(&str, Value)>) -> Value {
    let mut out = Map::new();
    for (key, value) in pairs {
        out.insert(key.to_string(), value);
    }
    Value::Object(out)
}

/// A JSON array.
pub fn array(items: Vec<Value>) -> Value {
    Value::Array(items)
}

/// A JSON string.
pub fn text(value: impl Into<String>) -> Value {
    Value::String(value.into())
}

/// Python's `None`.
pub fn null() -> Value {
    Value::Null
}

/// An integer.
pub fn int(value: i64) -> Value {
    Value::from(value)
}

/// An unsigned integer (counts).
pub fn uint(value: usize) -> Value {
    Value::from(value as u64)
}

/// A boolean.
pub fn boolean(value: bool) -> Value {
    Value::Bool(value)
}

/// `Some(&str)` to a JSON string, `None` to null.
pub fn opt_text(value: Option<&str>) -> Value {
    match value {
        Some(text) => Value::String(text.to_string()),
        None => Value::Null,
    }
}

/// Clone an optional value, `None` to null.
pub fn opt_value(value: Option<&Value>) -> Value {
    match value {
        Some(value) => value.clone(),
        None => Value::Null,
    }
}

/// `value.get(key)` when `value` is an object.
pub fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(key))
}

/// `value.get(key)` when it is a string.
pub fn get_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    get(value, key).and_then(Value::as_str)
}

/// `value.get(key)` when it is an object.
pub fn get_object<'a>(value: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    get(value, key).and_then(Value::as_object)
}

/// `value.get(key)` when it is an array.
pub fn get_array<'a>(value: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    get(value, key).and_then(Value::as_array)
}

/// Python `bool(value)`.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python `a or b`, returning a reference to whichever wins.
pub fn py_or<'a>(a: Option<&'a Value>, b: &'a Value) -> &'a Value {
    match a {
        Some(value) if truthy(value) => value,
        _ => b,
    }
}

/// Python `%s` of an optional value: `None` prints as `None`.
pub fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(value)) => {
            if *value {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

/// Python `%s` of a required value (strings print bare, containers via `repr`).
pub fn py_display(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::String(text) => text.clone(),
        Value::Bool(value) => {
            if *value {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(number) => number.to_string(),
        other => py_repr_value(other),
    }
}

// ------------------------------------------------------------------ python repr

/// Python `repr()` of a parsed JSON value, used for non-string dependency specs.
pub fn py_repr_value(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => py_repr_str(text),
        Value::Array(items) => {
            let joined: Vec<String> = items.iter().map(py_repr_value).collect();
            format!("[{}]", joined.join(", "))
        }
        Value::Object(map) => {
            let joined: Vec<String> = map
                .iter()
                .map(|(key, item)| format!("{}: {}", py_repr_str(key), py_repr_value(item)))
                .collect();
            format!("{{{}}}", joined.join(", "))
        }
    }
}

// ------------------------------------------------------------------ json text

/// `json.dumps(value)` with Python's defaults.
pub fn json_compact(value: &Value) -> String {
    pyjson::dumps(value, &DumpOpts::default())
}

/// `json.dumps(value, indent=2)` without the trailing newline.
pub fn json_indent(value: &Value) -> String {
    pyjson::dumps(
        value,
        &DumpOpts {
            indent: Some(2),
            ..DumpOpts::default()
        },
    )
}

/// `json.dumps(value, indent=2) + '\n'`, the shape every state file uses.
pub fn json_indent_newline(value: &Value) -> String {
    let mut text = json_indent(value);
    text.push('\n');
    text
}

/// Truncate to `count` characters like Python string slicing.
pub fn take_chars(value: &str, count: usize) -> String {
    value.chars().take(count).collect()
}

/// The first `count` characters of `json.dumps(value)`, or of a str directly.
pub fn json_dumps_120(value: &Value) -> String {
    take_chars(&json_compact(value), 120)
}

// ------------------------------------------------------------------ paths

/// Convert a path to the string Python would print.
pub fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `os.path.relpath(path, base)`, POSIX form.
pub fn relpath(path: &Path, base: &Path) -> String {
    let path_parts = normal_parts(path);
    let base_parts = normal_parts(base);
    let mut common = 0usize;
    while common < path_parts.len()
        && common < base_parts.len()
        && path_parts[common] == base_parts[common]
    {
        common += 1;
    }
    let mut pieces: Vec<String> = Vec::new();
    for _ in common..base_parts.len() {
        pieces.push("..".to_string());
    }
    for part in &path_parts[common..] {
        pieces.push(part.clone());
    }
    if pieces.is_empty() {
        ".".to_string()
    } else {
        pieces.join("/")
    }
}

fn normal_parts(path: &Path) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => {}
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
        }
    }
    parts
}

/// `os.path.splitext(path)[1]`, e.g. `.txt` or an empty string.
pub fn splitext_extension(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or(path);
    match base.rfind('.') {
        Some(index) if index > 0 => base[index..].to_string(),
        _ => String::new(),
    }
}

/// Absolute normalized path; a thin wrapper over `task_protocol::abspath`.
pub fn abspath(path: &Path) -> PathBuf {
    task_protocol::abspath(path)
}

/// `os.path.expanduser`.
pub fn expanduser(value: &str) -> PathBuf {
    task_protocol::expanduser(value)
}

/// `subprocess` with a signed timeout, which `--timeout` can carry.
///
/// Python's deadline for a negative timeout is already in the past, so the call
/// reports `timeout after -5s` with no captured output; that message keeps the
/// original number, which a `Duration` cannot hold.
pub fn run_seconds(
    host: &dyn super::host::Host,
    argv: &[String],
    cwd: Option<&Path>,
    timeout: i64,
    env: Option<&[(&str, &str)]>,
    input: Option<&str>,
) -> task_protocol::CmdResult {
    if timeout < 0 {
        return task_protocol::CmdResult {
            rc: None,
            stdout: String::new(),
            stderr: String::new(),
            error: Some(format!("timeout after {timeout}s")),
        };
    }
    host.run(
        argv,
        cwd,
        std::time::Duration::from_secs(timeout as u64),
        env,
        input,
    )
}

// ------------------------------------------------------------------ misc

/// SHA-256 of a UTF-8 string, lower-case hex.
pub fn sha256_text(value: &str) -> String {
    task_protocol::sha256_hex(value.as_bytes())
}

static RANDOM_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Hex token with the same role as `uuid.uuid4().hex` (unique per lock attempt).
pub fn random_hex(characters: usize) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0);
    let counter = RANDOM_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());
    // Mix in every available source of per-process entropy without `unsafe`.
    let extra = std::env::var_os("HOSTNAME")
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(&stamp.to_le_bytes());
    hasher.update(&pid.to_le_bytes());
    hasher.update(&counter.to_le_bytes());
    hasher.update(extra.as_bytes());
    let digest = hasher.finish_hex();
    digest[..characters.min(digest.len())].to_string()
}

/// Python `str.split()` (runs of whitespace, no empties).
///
/// Rust's `split_whitespace` breaks on Unicode `White_Space` only; Python also
/// splits on `\x1c`-`\x1f`, so the split goes through
/// [`crate::task_protocol::py_is_space`].
pub fn split_whitespace(value: &str) -> Vec<String> {
    value
        .split(crate::task_protocol::py_is_space)
        .filter(|part| !part.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Python `str.splitlines()` for already newline-translated text.
pub fn split_lines(value: &str) -> Vec<String> {
    task_protocol::py_splitlines(value)
}

/// Python `\w` (Unicode alphanumeric plus underscore).
pub fn is_word_char(letter: char) -> bool {
    task_protocol::py_is_word(letter)
}

/// Python `\s`.
pub fn is_space(letter: char) -> bool {
    crate::task_protocol::py_is_space(letter)
}

/// `", ".join(...)`.
pub fn join(items: impl IntoIterator<Item = String>, separator: &str) -> String {
    items.into_iter().collect::<Vec<_>>().join(separator)
}

/// Read one JSON file exactly like `task_protocol.read_json`.
pub fn read_json(path: &Path) -> (Option<Value>, Option<String>) {
    task_protocol::read_json(path)
}
