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
///
/// CPython compiles that format to
/// `(?P<Y>\d\d\d\d)-(?P<m>1[0-2]|0[1-9]|[1-9])-(?P<d>3[0-1]|[1-2]\d|0[1-9]|[1-9]| [1-9])T`
/// `(?P<H>2[0-3]|[0-1]\d|\d| \d):(?P<M>[0-5]\d|\d):(?P<S>6[0-1]|[0-5]\d|\d)Z` and
/// matches it with `re.IGNORECASE`, so the year is four digits, the other fields
/// are one or two digits (the day and the hour also accept a space pad), seconds
/// go up to 61 for a leap second, `T`/`Z` accept lower case, and the date must
/// exist (`_strptime` builds a `datetime.date` from it, so `2026-02-30` is
/// rejected and `2024-02-29` is not).
pub fn parse_timestamp(text: &str) -> Option<i64> {
    let mut cursor = Cursor::new(text);
    let year = cursor.number(4, 4)?;
    cursor.literal('-')?;
    let month = cursor.number(1, 2)?;
    cursor.literal('-')?;
    let day = cursor.number(1, 2).or_else(|| cursor.padded(1))?;
    cursor.literal('T')?;
    let hour = cursor.number(1, 2).or_else(|| cursor.padded(1))?;
    cursor.literal(':')?;
    let minute = cursor.number(1, 2)?;
    cursor.literal(':')?;
    let second = cursor.number(1, 2)?;
    cursor.literal('Z')?;
    if !cursor.at_end() {
        return None;
    }
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 61
    {
        return None;
    }
    // Four digits matched, but `datetime.date` (which `_strptime` builds) has
    // MINYEAR 1, so 0000 is not a date.
    if !(1..=9999).contains(&year) {
        return None;
    }
    let month = u32::try_from(month).ok()?;
    let day = u32::try_from(day).ok()?;
    if day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some(civil_to_days(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// One field of a `strptime` format, read positionally.
struct Cursor<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, at: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn at_end(&self) -> bool {
        self.at >= self.text.len()
    }

    /// `\d{min,max}` as a number.
    fn number(&mut self, min: usize, max: usize) -> Option<i64> {
        let start = self.at;
        while self.at - start < max && self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        let width = self.at - start;
        if width < min {
            self.at = start;
            return None;
        }
        self.text.get(start..self.at)?.parse().ok()
    }

    /// `" d"`, the space-padded form `%d` and `%H` also accept.
    fn padded(&mut self, max: usize) -> Option<i64> {
        let start = self.at;
        if self.peek() != Some(b' ') {
            return None;
        }
        self.at += 1;
        match self.number(1, max) {
            Some(value) => Some(value),
            None => {
                self.at = start;
                None
            }
        }
    }

    /// One literal character of the format, case-insensitively (`re.IGNORECASE`).
    fn literal(&mut self, wanted: char) -> Option<()> {
        let byte = self.peek()?;
        let wanted = u8::try_from(u32::from(wanted)).ok()?;
        if !byte.eq_ignore_ascii_case(&wanted) {
            return None;
        }
        self.at += 1;
        Some(())
    }
}

/// Days in `month` of `year`: `calendar.monthrange(y, m)[1]`.
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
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
// Whitespace
// ---------------------------------------------------------------------------

/// Python's `str.isspace` for one character.
///
/// Rust's [`char::is_whitespace`] implements Unicode's `White_Space` property,
/// which is Python's set minus `\x1c`-`\x1f`: CPython counts those four as
/// whitespace (they are the file/group/record/unit separators) and Unicode does
/// not.
pub fn py_isspace(letter: char) -> bool {
    letter.is_whitespace() || ('\x1c'..='\x1f').contains(&letter)
}

/// Python's `str.strip()`.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(py_isspace)
}

/// Python's `str.rstrip()`.
pub fn py_rstrip(text: &str) -> &str {
    text.trim_end_matches(py_isspace)
}

/// Python's `str.lstrip()`.
pub fn py_lstrip(text: &str) -> &str {
    text.trim_start_matches(py_isspace)
}

/// Python's `str.split()` with no argument: runs of whitespace, no empty parts.
pub fn py_split(text: &str) -> Vec<&str> {
    text.split(py_isspace)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Python's `str.splitlines()`: every line boundary a `str` knows.
pub fn splitlines(text: &str) -> Vec<&str> {
    split_on(text, LineBreak::Any)
}

/// Reading a file object line by line: universal newlines only (`\n`, `\r`,
/// `\r\n`). `for line in open(path)` is this, not [`splitlines`].
pub fn universal_lines(text: &str) -> Vec<&str> {
    split_on(text, LineBreak::Universal)
}

#[derive(Clone, Copy)]
enum LineBreak {
    Any,
    Universal,
}

fn split_on(text: &str, which: LineBreak) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        let width = match bytes[index] {
            b'\r' => Some(if bytes.get(index + 1) == Some(&b'\n') {
                2
            } else {
                1
            }),
            b'\n' => Some(1),
            _ if matches!(which, LineBreak::Universal) => None,
            0x0b | 0x0c | 0x1c | 0x1d | 0x1e => Some(1),
            0xc2 if bytes.get(index + 1) == Some(&0x85) => Some(2),
            0xe2 if bytes.get(index + 1) == Some(&0x80)
                && matches!(bytes.get(index + 2), Some(0xa8) | Some(0xa9)) =>
            {
                Some(3)
            }
            _ => None,
        };
        match width {
            Some(width) => {
                out.push(&text[start..index]);
                index += width;
                start = index;
            }
            None => index += 1,
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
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
///
/// `posixpath.basename` is the text after the last `/`, so a path ending in `/`
/// has no name (`"x.json/"` → `""`) and a path with no `/` is its own name.
/// [`Path::file_name`] is not that function: it drops trailing slashes and
/// returns `None` for `/`, `.` and `..`.
pub fn basename(path: &Path) -> String {
    basename_bytes(os_bytes(path.as_os_str()))
}

/// `posixpath.dirname`: everything before the last `/`, with trailing slashes
/// dropped (`"/a/b"` → `"/a"`, `"/a"` → `"/"`, `"a"` → `""`).
pub fn dirname(path: &Path) -> String {
    String::from_utf8_lossy(&dirname_bytes(os_bytes(path.as_os_str()))).into_owned()
}

fn basename_bytes(bytes: &[u8]) -> String {
    let tail = match bytes.iter().rposition(|byte| *byte == b'/') {
        Some(index) => &bytes[index + 1..],
        None => bytes,
    };
    String::from_utf8_lossy(tail).into_owned()
}

fn dirname_bytes(bytes: &[u8]) -> Vec<u8> {
    let head_end = match bytes.iter().rposition(|byte| *byte == b'/') {
        Some(index) => index + 1,
        None => 0,
    };
    let head = &bytes[..head_end];
    if !head.is_empty() && head.iter().all(|byte| *byte == b'/') {
        return head.to_vec();
    }
    let mut end = head.len();
    while end > 0 && head[end - 1] == b'/' {
        end -= 1;
    }
    head[..end].to_vec()
}

#[cfg(unix)]
fn os_bytes(value: &std::ffi::OsStr) -> &[u8] {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes()
}

#[cfg(not(unix))]
fn os_bytes(value: &std::ffi::OsStr) -> &[u8] {
    // Windows paths are not the posixpath shape anyway; the lossy bytes keep the
    // helper total instead of adding a second code path.
    value.to_str().unwrap_or_default().as_bytes()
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
    fn timestamps_follow_strptime() {
        // `%m`, `%d`, `%H`, `%M` and `%S` are `\d\d?`; day and hour also take a
        // space pad. The separators are literals matched with `re.IGNORECASE`.
        assert_eq!(
            parse_timestamp("2026-11-5T0:0:0Z"),
            Some(1_793_836_800),
            "one-digit fields"
        );
        assert_eq!(
            parse_timestamp("2026-2-29T00:00:00Z"),
            None,
            "2026 is not a leap year"
        );
        assert!(parse_timestamp("2024-02-29T00:00:00Z").is_some());
        assert_eq!(parse_timestamp("2026-02-30T00:00:00Z"), None);
        assert_eq!(parse_timestamp("2026-04-31T00:00:00Z"), None);
        assert_eq!(
            parse_timestamp("2026-11- 5T 5:00:00Z"),
            Some(1_793_854_800),
            "a space-padded day and hour"
        );
        assert!(parse_timestamp("2026-11-05t00:00:00z").is_some());
        assert_eq!(
            parse_timestamp("2026-11-05T00:00:61Z"),
            Some(1_793_836_861),
            "a leap second"
        );
        assert_eq!(parse_timestamp("2026-11-05T00:00:62Z"), None);
        assert_eq!(parse_timestamp("2026-11-05T00:60:00Z"), None);
        assert_eq!(parse_timestamp("2026-11-05T24:00:00Z"), None);
        assert_eq!(parse_timestamp("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_timestamp("0000-01-01T00:00:00Z"), None);
        assert_eq!(parse_timestamp("026-11-05T00:00:00Z"), None);
        assert_eq!(parse_timestamp("12026-11-05T00:00:00Z"), None);
        assert_eq!(parse_timestamp("2026-11-05T00:00:00Z "), None);
    }

    #[test]
    fn basename_and_dirname_follow_posixpath() {
        let name = |text: &str| basename(Path::new(text));
        assert_eq!(name("x.json/"), "");
        assert_eq!(name("/a/b.json"), "b.json");
        assert_eq!(name("a"), "a");
        assert_eq!(name("/"), "");
        assert_eq!(name(""), "");
        let parent = |text: &str| dirname(Path::new(text));
        assert_eq!(parent("/a/b"), "/a");
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("a"), "");
        assert_eq!(parent("a/b/"), "a/b");
        assert_eq!(parent("/"), "/");
        assert_eq!(parent("//x"), "//");
    }

    #[test]
    fn whitespace_and_lines_follow_python() {
        // `str.isspace` also takes \x1c-\x1f, which Unicode does not.
        assert!(py_isspace('\x1c'));
        assert!(py_isspace('\u{85}'));
        assert!(!py_isspace('\u{200b}'));
        assert_eq!(py_strip("\x1c a b \x1d\n"), "a b");
        assert_eq!(py_rstrip("a \x1c"), "a");
        assert_eq!(py_split("\x1c a \u{a0}b  c \x1e"), vec!["a", "b", "c"]);
        assert_eq!(splitlines("a\r\nb\rc\nd"), vec!["a", "b", "c", "d"]);
        assert_eq!(splitlines("a\u{2028}b"), vec!["a", "b"]);
        assert_eq!(splitlines("a"), vec!["a"]);
        // File iteration splits on \n, \r and \r\n only.
        assert_eq!(universal_lines("a\r\nb\rc\nd"), vec!["a", "b", "c", "d"]);
        assert_eq!(universal_lines("a\x1cb"), vec!["a\x1cb"]);
        assert_eq!(universal_lines("a"), vec!["a"]);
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
