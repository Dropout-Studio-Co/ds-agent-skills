//! Python-compatible text, time and hashing helpers for the helper ports.
//!
//! The ports in [`crate::gate`], [`crate::implement`] and [`crate::premerge`]
//! mirror Python helpers that lean on `os.path`, `repr()`, `strftime` and
//! `hashlib`. Those few primitives live here once, so each port only carries its
//! own logic and every port keeps the Python spelling of paths, timestamps and
//! values.
//!
//! Primitives another module already implements for its own port are re-used
//! instead of copied: `os.path.abspath` and `repr()`/`str()` come from
//! [`crate::routing`] (its `repr` is the stricter one, printing a lone surrogate
//! as `\ud800`), `sha256`/`isoformat` from [`crate::task_protocol`], and the
//! float spelling from [`crate::pyjson`]. This module keeps the primitives no
//! other module has, and forwards the rest, so every primitive exists once.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::pyjson;

/// `os.path.abspath`, shared with the routing port.
pub use crate::routing::abspath;
/// Python's `OSError` text, shared with the routing port.
pub use crate::routing::os_error;
/// Python's `repr()`/`str()` for a JSON value, shared with the routing port.
pub use crate::routing::{py_repr, py_repr_str, py_str};

/// Nesting cap for [`loads`].
///
/// The hand-written scanner in [`crate::pyjson::loads_cpython`] is recursive, so
/// a hostile document is rejected here instead of overflowing the stack. Every
/// real gate payload, log row and T3 envelope is far shallower.
///
/// CPython's own `json.loads` happens to survive far deeper documents (it raises
/// `RecursionError` only past roughly 200 000 levels), so this cap is stricter
/// than the reference. That is only safe where a refusal is a refusal: callers
/// must never read a refused document as "nothing found" (use [`too_deep`] to
/// tell the cap apart from a syntax error).
const MAX_DEPTH: usize = 500;

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// `time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())`.
///
/// The instant and the civil-date rendering come from
/// [`crate::task_protocol::now`], which is Python's `datetime.isoformat()`; only
/// the offset spelling differs (`+00:00` there, `Z` here).
pub fn now() -> String {
    let stamp = crate::task_protocol::now();
    match stamp.strip_suffix("+00:00") {
        Some(prefix) => format!("{prefix}Z"),
        None => stamp,
    }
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

/// Python's `\w` as the `\b` assertion uses it: `str.isalnum()` or `_`.
///
/// CPython's `_sre` tests `Py_UNICODE_ISALNUM(ch) || ch == '_'`. [`char::is_alphanumeric`]
/// is *not* that predicate: Rust's derived `Alphabetic` property also holds
/// `Other_Alphabetic` (combining marks such as U+0345 and U+093E, circled letters
/// such as U+24B6), and 1510 code points that Python does not count as word
/// characters would be skipped here. A tier line or skip marker next to one of
/// them would then be missed, so the set comes from CPython itself
/// ([`crate::wordtable`]) rather than from Rust's Unicode tables.
pub fn is_word_char(letter: char) -> bool {
    crate::wordtable::is_alnum(letter) || letter == '_'
}

/// CPython's `re.IGNORECASE` fold for one character.
///
/// `_sre` compares a literal case-insensitively by folding both sides through
/// `Py_UNICODE_TOLOWER` plus a small extra-cases table. Probing every code point
/// with `re.fullmatch(letter, char, re.I)` under CPython 3.15.2 shows exactly
/// four non-ASCII characters folding onto an ASCII letter: U+0130 and U+0131
/// onto `i`, U+017F onto `s`, and U+212A onto `k`. This is neither `str.lower()`
/// (which expands U+0130 to `i` plus a combining dot) nor `str.casefold()`, so
/// the four cases are spelled out.
pub fn ignore_case(letter: char) -> char {
    match letter {
        'A'..='Z' => letter.to_ascii_lowercase(),
        '\u{130}' | '\u{131}' => 'i',
        '\u{17f}' => 's',
        '\u{212a}' => 'k',
        other => other,
    }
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

/// Python's `str()` for a computed `float`.
///
/// `repr()` of a non-finite float is `nan`/`inf`/`-inf` (not the JSON
/// `NaN`/`Infinity` spelling), and every finite float is Python's
/// `float.__repr__`, which [`crate::pyjson`] already renders for `json.dumps`.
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
    pyjson::format_float(value)
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Hashing and file reads
// ---------------------------------------------------------------------------

/// `hashlib.sha256(open(path, "rb").read()).hexdigest()`, `""` on `OSError`.
pub fn sha256_file(path: &Path) -> String {
    crate::task_protocol::file_sha256(path).unwrap_or_default()
}

/// `open(path, encoding="utf-8", errors="replace").read()`, `None` on `OSError`.
///
/// Unlike [`crate::task_protocol::read_text`] this has no character cap: the
/// helpers read a whole `impl.log`, `gates.log` or gate file, and Python's
/// `open(...).read()` has no limit either.
pub fn read_text(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// [`read_text`], but only a *missing* path is `Ok(None)`.
///
/// Python's `open(p) if os.path.exists(p) else ...` raises `PermissionError` or
/// `IsADirectoryError` for a path that exists but cannot be read, so a caller
/// that treats that case as empty reads a helper failure as "nothing found".
/// `Err` carries the OS error for the caller's exit-1 message.
pub fn read_existing(path: &Path) -> Result<Option<String>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

/// One JSON document parsed with CPython's rules, rejecting deep nesting.
///
/// `None` mirrors the helpers' `except (TypeError, ValueError, RecursionError)`:
/// a document they would treat as unparsable is unparsable here too.
pub fn loads(text: &str) -> Option<Value> {
    loads_message(text).ok()
}

/// [`loads`], keeping CPython's decoder message for the refusal text.
///
/// The reader is [`crate::pyjson::loads_cpython`], so a malformed document
/// reports exactly what `json.loads` reports.
pub fn loads_message(text: &str) -> Result<Value, String> {
    if too_deep(text) {
        // CPython's parser is recursive too and raises `RecursionError` here.
        return Err("maximum recursion depth exceeded".to_string());
    }
    crate::pyjson::loads_cpython(text)
}

/// True when the nesting cap, not the JSON syntax, is what [`loads`] refused.
///
/// A caller that treats an unparsable document as "nothing found" must check
/// this first and fail closed: CPython would have read the document.
pub fn too_deep(text: &str) -> bool {
    max_depth(text) > MAX_DEPTH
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
        // A refusal by depth is distinguishable from a syntax error, so a guard
        // that cannot read a document can fail closed instead of finding nothing.
        assert!(too_deep(&deep));
        assert!(!too_deep("[1, 2]"));
        assert!(!too_deep("{not json"));
    }

    #[test]
    fn ignore_case_folds_like_re_ignorecase() {
        // Every non-ASCII case `re.I` folds onto an ASCII letter, probed over
        // the whole code-point range under CPython 3.15.2.
        assert_eq!(ignore_case('A'), 'a');
        assert_eq!(ignore_case('Z'), 'z');
        assert_eq!(ignore_case('\u{130}'), 'i');
        assert_eq!(ignore_case('\u{131}'), 'i');
        assert_eq!(ignore_case('\u{17f}'), 's');
        assert_eq!(ignore_case('\u{212a}'), 'k');
        assert_eq!(ignore_case('i'), 'i');
        assert_eq!(ignore_case('\u{130}'.to_lowercase().next().unwrap()), 'i');
        // `str.lower()` is not the fold: U+0130 keeps its combining dot.
        assert_eq!('\u{130}'.to_lowercase().collect::<String>(), "i\u{307}");
        assert_eq!(ignore_case('é'), 'é');
        // `\b` word characters are `str.isalnum()` plus `_`.
        assert!(is_word_char('é'));
        assert!(is_word_char('_'));
        assert!(is_word_char('7'));
        assert!(!is_word_char('-'));
        assert!(!is_word_char('\u{a0}'));
        // The code points Rust's derived `Alphabetic` adds and Python does not
        // count as word characters: a combining mark (Mn), a spacing mark (Mc)
        // and a circled letter (So). Python sees a `\b` before them.
        assert!(!is_word_char('\u{345}'));
        assert!(!is_word_char('\u{903}'));
        assert!(!is_word_char('\u{24b6}'));
        assert!(!is_word_char('\u{301}'));
        // ... while Python's own non-ASCII alnum set stays a word character.
        assert!(is_word_char('\u{2160}')); // ROMAN NUMERAL ONE (Nl)
        assert!(is_word_char('\u{b2}')); // SUPERSCRIPT TWO (No)
        assert!(is_word_char('\u{1d7ce}')); // MATHEMATICAL BOLD DIGIT ZERO (Nd)
    }

    #[test]
    fn word_table_covers_every_code_point() {
        // The table is a sorted, non-overlapping list of inclusive ranges, and
        // `is_word_char` is exactly a membership test plus `_` over the whole
        // character range. This is the wiring guard; the table's *contents* are
        // checked against CPython by `word_table_matches_cpython`.
        let mut previous: Option<u32> = None;
        for &(low, high) in crate::wordtable::ALNUM {
            assert!(low <= high, "range {low:04X}..{high:04X} is empty");
            if let Some(last) = previous {
                assert!(last < low, "range {low:04X}..{high:04X} overlaps");
            }
            previous = Some(high);
            assert!(char::from_u32(high).is_some(), "{high:04X} is not a char");
        }
        assert_eq!(crate::wordtable::ALNUM.first(), Some(&(0x30, 0x39)));
        let mut rust_only = 0usize;
        for letter in (0..=0x10FFFF).filter_map(char::from_u32) {
            let expected = crate::wordtable::is_alnum(letter) || letter == '_';
            assert_eq!(is_word_char(letter), expected, "U+{:04X}", letter as u32);
            if letter.is_alphanumeric() && !crate::wordtable::is_alnum(letter) {
                rust_only += 1;
            }
        }
        // The whole point of the table: Rust's derived `Alphabetic` counts
        // `Other_Alphabetic` (combining marks, circled letters) as alphanumeric
        // and CPython does not. A port that goes back to `is_alphanumeric` fails
        // here, and `word_table_matches_cpython` pins what the table must hold.
        assert!(rust_only > 1000, "only {rust_only} code points differ");
        assert!(!crate::wordtable::is_alnum('\u{345}'));
        assert!(!crate::wordtable::is_alnum('\u{24b6}'));
    }

    #[test]
    fn word_table_matches_cpython() {
        // Regenerate the committed table with the running CPython and compare it
        // byte for byte. A different Unicode version would rewrite every range,
        // so the comparison is only meaningful when the interpreter carries the
        // version the table was generated from; the all-code-point wiring test
        // above covers the rest.
        if std::env::var("DS_SKILLS_SKIP_PYTHON_DIFF").as_deref() == Ok("1") {
            eprintln!("pytext: DS_SKILLS_SKIP_PYTHON_DIFF=1, skipping the word-table regeneration");
            return;
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let generator = root.join("tools/gen_word_table.py");
        let run = |flags: &[&str]| -> Option<String> {
            let output = std::process::Command::new("python3")
                .arg("-B")
                .arg(&generator)
                .args(flags)
                .output()
                .ok()?;
            assert!(output.status.success(), "gen_word_table.py failed");
            Some(String::from_utf8(output.stdout).expect("utf-8 generator output"))
        };
        let Some(version) = run(&["--version"]) else {
            eprintln!("pytext: no python3 on PATH, skipping the word-table regeneration");
            return;
        };
        let version = version.trim();
        if version != crate::wordtable::UNIDATA {
            eprintln!(
                "pytext: python3 carries Unicode {version}, the table {}; skipping",
                crate::wordtable::UNIDATA
            );
            return;
        }
        let generated = run(&[]).expect("the generator ran for the version probe");
        let committed = include_str!("wordtable.rs");
        assert_eq!(
            generated, committed,
            "src/wordtable.rs is stale: regenerate it with python3 -B crates/ds-skills/tools/gen_word_table.py"
        );
    }
}
