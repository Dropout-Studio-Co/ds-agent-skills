//! Python-compatible text, time and hashing helpers for the helper ports.
//!
//! The ports in [`crate::gate`], [`crate::implement`] and [`crate::premerge`]
//! mirror Python helpers that lean on `os.path`, `repr()`, `strftime` and
//! `hashlib`. Those few primitives live here once, so each port only carries its
//! own logic and every port keeps the Python spelling of paths, timestamps and
//! values.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{Number, Value};

use crate::pyjson::{self, DumpOpts};

/// Nesting cap for [`loads`].
///
/// CPython's `json.loads` raises `RecursionError` past roughly 1000 frames; the
/// hand-written parser in [`crate::routing`] is recursive too, so a hostile
/// document is rejected here instead of overflowing the stack. Every real gate
/// payload, log row and T3 envelope is far shallower.
const MAX_DEPTH: usize = 500;

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// `time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())`.
pub fn now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = days_to_civil(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// `time.strptime(text, "%Y-%m-%dT%H:%M:%SZ")` then `calendar.timegm`: the same
/// instant in epoch seconds, or `None` when the text does not fit the format.
pub fn parse_timestamp(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let digits = |start: usize, end: usize| -> Option<i64> {
        let chunk = text.get(start..end)?;
        if !chunk.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        chunk.parse().ok()
    };
    let year = digits(0, 4)?;
    let month = digits(5, 7)?;
    let day = digits(8, 10)?;
    let hour = digits(11, 13)?;
    let minute = digits(14, 16)?;
    let second = digits(17, 19)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    Some(
        civil_to_days(year, month as u32, day as u32) * 86_400 + hour * 3600 + minute * 60 + second,
    )
}

/// Civil date from a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn days_to_civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// Day count since 1970-01-01 for a civil date.
fn civil_to_days(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = if month > 2 {
        (month - 3) as i64
    } else {
        (month + 9) as i64
    };
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ---------------------------------------------------------------------------
// repr / str
// ---------------------------------------------------------------------------

/// Python's `repr()` for the values these helpers handle.
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => py_number(number),
        Value::String(text) => py_repr_str(text),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(key, item)| format!("{}: {}", py_repr_str(key), py_repr(item)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
    }
}

/// Python's `repr()` for a string: single quotes unless that needs escaping.
pub fn py_repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for letter in text.chars() {
        match letter {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if control == quote => {
                out.push('\\');
                out.push(control);
            }
            control if (control as u32) < 0x20 || control as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push(quote);
    out
}

/// Python's `str()` for one JSON value.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => py_repr(other),
    }
}

/// Python's `str()` for a number: integers verbatim, floats as `float.__repr__`.
fn py_number(number: &Number) -> String {
    if let Some(int) = number.as_i64() {
        return int.to_string();
    }
    if let Some(uint) = number.as_u64() {
        return uint.to_string();
    }
    let text = pyjson::dumps(&Value::Number(number.clone()), &DumpOpts::default());
    match text.as_str() {
        "Infinity" => "inf".to_string(),
        "-Infinity" => "-inf".to_string(),
        "NaN" => "nan".to_string(),
        _ => text,
    }
}

/// Python's `str()` for a computed `float`.
pub fn py_float(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    match Number::from_f64(value) {
        Some(number) => pyjson::dumps(&Value::Number(number), &DumpOpts::default()),
        None => value.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Paths and OS errors
// ---------------------------------------------------------------------------

/// `os.path.abspath`: make absolute against the working directory, then drop
/// `.`/`..` segments without touching the filesystem.
pub fn abspath(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let rooted = joined.is_absolute();
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for component in joined.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => {}
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|part| part.as_os_str() != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push(std::ffi::OsString::from(".."));
                }
            }
            Component::Normal(name) => parts.push(name.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    if rooted {
        out.push("/");
    }
    for part in parts {
        out.push(part);
    }
    out
}

/// `os.path.basename` for a path built by these helpers.
pub fn basename(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Python's `OSError` text: `[Errno 2] No such file or directory: '<path>'`.
pub fn os_error(error: &std::io::Error, path: &Path) -> String {
    match error.raw_os_error() {
        Some(code) => format!("[Errno {code}] {}: '{}'", strerror(code), path.display()),
        None => error.to_string(),
    }
}

fn strerror(code: i32) -> String {
    let text = std::io::Error::from_raw_os_error(code).to_string();
    let suffix = format!(" (os error {code})");
    text.strip_suffix(suffix.as_str())
        .unwrap_or(&text)
        .to_string()
}

// ---------------------------------------------------------------------------
// Hashing and file reads
// ---------------------------------------------------------------------------

/// `hashlib.sha256(open(path, "rb").read()).hexdigest()`, `""` on `OSError`.
pub fn sha256_file(path: &Path) -> String {
    match fs::read(path) {
        Ok(bytes) => sha256_bytes(&bytes),
        Err(_) => String::new(),
    }
}

/// `hashlib.sha256(bytes).hexdigest()`.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// `open(path, encoding="utf-8", errors="replace").read()`, `None` on `OSError`.
pub fn read_text(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

/// One JSON document parsed with CPython's rules, rejecting deep nesting.
///
/// `None` mirrors the helpers' `except (TypeError, ValueError, RecursionError)`:
/// a document they would treat as unparsable is unparsable here too.
pub fn loads(text: &str) -> Option<Value> {
    if max_depth(text) > MAX_DEPTH {
        return None;
    }
    crate::routing::py_loads(text).ok()
}

/// Deepest `[`/`{` nesting outside strings.
fn max_depth(text: &str) -> usize {
    let mut depth = 0usize;
    let mut deepest = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// One JSON value at the very start of `text`, plus the offset just past it.
///
/// This is `json.JSONDecoder().raw_decode(text, 0)` for the object records the
/// gate decodes: no leading whitespace is skipped and the offset is the end of
/// the value itself.
pub fn raw_decode(text: &str) -> Option<(Value, usize)> {
    let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let value = stream.next()?.ok()?;
    Some((value, stream.byte_offset()))
}

/// `text` with one leading YAML frontmatter block removed.
///
/// Equivalent to `re.sub(r"\A---\n.*?\n---\n", "", text, count=1, flags=re.S)`.
pub fn strip_frontmatter(text: &str) -> String {
    let rest = match text.strip_prefix("---\n") {
        Some(rest) => rest,
        None => return text.to_string(),
    };
    match rest.find("\n---\n") {
        Some(index) => rest[index + 5..].to_string(),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_round_trip() {
        assert_eq!(parse_timestamp("2026-11-11T00:00:00Z"), Some(1_794_355_200));
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_timestamp("not-a-date"), None);
        assert_eq!(parse_timestamp("2026-11-11T00:00:00"), None);
        assert_eq!(parse_timestamp(""), None);
        let stamp = now();
        assert_eq!(stamp.len(), 20);
        assert!(parse_timestamp(&stamp).is_some(), "{stamp}");
    }

    #[test]
    fn repr_matches_python() {
        assert_eq!(py_repr_str("plain"), "'plain'");
        assert_eq!(py_repr_str("it's"), "\"it's\"");
        assert_eq!(py_repr_str("a\nb"), "'a\\nb'");
        assert_eq!(py_str(&serde_json::json!(null)), "None");
        assert_eq!(py_str(&serde_json::json!(5)), "5");
        assert_eq!(py_str(&serde_json::json!(6.0)), "6.0");
        assert_eq!(py_str(&serde_json::json!("x")), "x");
    }

    #[test]
    fn frontmatter_is_stripped_once() {
        assert_eq!(
            strip_frontmatter("---\nname: x\n---\nbody\n"),
            "body\n".to_string()
        );
        assert_eq!(strip_frontmatter("body\n"), "body\n");
        assert_eq!(strip_frontmatter("---\nname: x\n"), "---\nname: x\n");
    }

    #[test]
    fn deep_nesting_is_rejected() {
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(loads(&deep).is_none());
        assert!(loads("[1, 2]").is_some());
    }
}
