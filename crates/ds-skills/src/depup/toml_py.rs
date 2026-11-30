//! TOML loading that matches CPython 3.15's `tomllib`.
//!
//! `depup.py` parses TOML with `tomllib`, and TOML 1.1 is what Python 3.15
//! ships: inline tables may hold newlines and trailing commas, `\e` and `\xHH`
//! escapes exist, a time may omit seconds, and integers are unbounded. The
//! `toml` crate implements the same grammar, so it decides acceptance for
//! everything but a few Python-only shapes:
//!
//! * integers outside `i64` (Python is unbounded) and floats that overflow to
//!   an infinity (`1e400`),
//! * a leading byte-order mark, which Python rejects and the crate accepts,
//! * leap seconds and a year `0000`, which the crate accepts and the datetimes
//!   in `tomllib` reject,
//! * documents nested past a fixed bound, where this module refuses with
//!   `RecursionError` (see [`MAX_TOML_NESTING`]).
//!
//! A leading BOM is refused. When the crate rejects a document this module
//! retries with every out-of-range numeric *value* replaced by a marker string,
//! then restores the exact Python value; numbers in key position are never
//! rewritten because a bare key is text, not a value. Documents the crate
//! already accepts are never rewritten. The scanner also enforces the nesting
//! bound so an over-deep document fails closed here.
//!
//! The scanner is the first guard before the crate, but it is not the only one
//! (REVIEW-6 #1). It reports a document as invalid — with the exception class
//! `tomllib` would raise — as soon as one construct proves it is not TOML: a
//! basic or literal single-line string ends at a line break (an escaped line
//! break is legal only inside `"""`), a header ends at a line break, a quote is
//! glued to a bare token, a multi-line string closes with more than five
//! quotes, a stray `]`/`}` appears where no array or inline table is open, a `.`
//! has no key token since the last `.`, `{`, `,`, line start or header open (an
//! empty key part such as `.`x300, `a..b` or `{.a}` — REVIEW-8), a line break or
//! comment splits an inline table's key from its value (REVIEW-9 #1), or the
//! document ends inside a string, a header or an open bracket pair. Every
//! `[` and `{` outside strings and comments is also counted regardless of
//! header state, so no malformed header, string or comment can hide nesting
//! from the count.
//!
//! Three crashes in a row came from the scan and the crate disagreeing about
//! where a string begins, so crash safety no longer depends on the scan being
//! right: the parse thread's stack is sized from the raw number of `[`, `{` and
//! `.` bytes in the document, a bound no string model can hide nesting from,
//! and a document whose count needs more than `PARSE_STACK_CEILING` is refused
//! without the crate ever running. A bracket covers a nested array or table; a
//! dot covers a dotted-key or header part (REVIEW-7: keys nest with no bracket
//! at all). The scan's invalidity proofs stay for byte-identity: they make the
//! port name the exception class `tomllib` names.
//!
//! Python 3.9 and 3.10 have no `tomllib` at all, so their `load_toml` returns
//! `None` and the historic regex fallback runs; that path is not emulated.

use serde_json::{Map, Value};

use crate::pyjson;

/// Prefix of the decoded marker string standing in for an out-of-range
/// literal. The masked document spells the leading control character as the
/// TOML escape `\u0001`, because a raw control character is not legal TOML.
const MARKER: &str = "\u{1}depup-toml-number-";
/// The same prefix as written into the masked document.
const MARKER_ESCAPED: &str = "\\u0001depup-toml-number-";
/// A document that already contains this text is refused rather than masked,
/// so a marker can never be confused with document content.
const MARKER_HINT: &str = "depup-toml-number-";

/// One fixed nesting bound, a deliberate deviation from CPython.
///
/// `tomllib`'s effective recursion limit is not reproducible: it depends on the
/// interpreter frames already on the stack and on whether the lazy
/// `tomllib._re` import has resolved, so CPython 3.15.2 accepts from 322 nested
/// inline tables (cold import, `depup.py` call site) up to 494 nested arrays.
/// This port instead refuses one fixed depth, well below the shallowest measured
/// limit, so a document past it fails closed as `RecursionError` even where
/// CPython might still accept it. Documents within the bound parse exactly as
/// `tomllib` does.
///
/// The bound is the depth of the **parsed value tree**, not of the bracket
/// stack: the dotted parts of the header and of every key that leads to the
/// deepest value, plus one level per nested array. In other words it is the
/// number of nested tables and arrays the document contains, the root counting
/// as the first level. A `[h0.h1...]` header gives its table that many levels,
/// a dotted key adds one per part beyond the value itself, and each nested
/// inline table adds its own key's parts. This is the depth `depup.py`'s
/// recursive `walk` and the crate's recursive deserializer actually descend,
/// so a document at or under the bound cannot overflow either.
pub const MAX_TOML_NESTING: usize = 256;

/// Fixed part of the parse thread's stack: thread start-up, the crate's own
/// fixed frame and [`load_checked`]'s own calls on that thread.
///
/// The measured fixed cost is under 70 KiB in debug and release; 8 MiB leaves
/// room for the crate's non-recursive work on a large document and for the
/// standard library's start-up, and matches the smallest stack the port ever
/// used before this sizing.
const PARSE_STACK_BASE: usize = 8 * 1024 * 1024;
/// Worst measured stack cost of one nesting level, in bytes, over every shape
/// measured with `fix6/stackprobe` (`fix6/fix6-stack-sweep.txt`) and
/// `fix7/stackprobe` (`fix7/fix7-stack-sweep.txt`): nested arrays (`[`), nested
/// inline tables (`{k = `), dotted keys at statement level and inside an inline
/// table (`a.`), quoted dotted keys, headers (`[a.b.]`), the crate's
/// error-recovery path on all of them, alternating array/table cycles and
/// arrays of strings, at 1000 and 5000 levels in debug and release.
///
/// The maximum per level is a table level reached through a dot or a bracket:
/// 6,033 bytes in debug (`dotkv`, `hdr`) and 1,667 in release (`dot`), against
/// 6,029 for the nested inline table. The error-recovering parser costs only
/// 434 bytes per dotted level in debug and 57 in release, so the valid path is
/// the worst. The constant rounds the debug figure up to 6 KiB because one
/// binary has to be safe in both profiles. The +2x margin is applied on top of
/// it ([`PARSE_STACK_MARGIN`]); 6,144 * 2 = 12,288 bytes per counted byte, over
/// twice the measured 6,033.
const PARSE_STACK_PER_LEVEL: usize = 6 * 1024;
/// Margin over the measured per-level cost, covering a compiler or crate version
/// whose frames are up to half the size again (REVIEW-6: crash safety must not
/// rest on a measurement that happens to be exact).
const PARSE_STACK_MARGIN: usize = 2;
/// Largest stack the parse thread may ask for, on 64-bit. Never committed up
/// front: a thread stack is virtual address space, and only the pages the
/// recursion actually touches are committed.
///
/// A document that would need more is refused before the crate runs. With the
/// sizing above this covers 348,842 counted `[`, `{` and `.` bytes: the config
/// path reads at most 200,000 bytes (`CONFIG_READ_CAP`), so even a config made
/// of nothing but dots stays inside the ceiling and `outdated` never refuses on
/// the count. The 4,000,000-character `read_text` cap on a manifest can exceed
/// it (see [`load_checked`]).
#[cfg(target_pointer_width = "64")]
const PARSE_STACK_CEILING: usize = 4 * 1024 * 1024 * 1024;
/// The same ceiling on a 32-bit target, where 4 GiB of address space cannot be
/// reserved at all.
#[cfg(not(target_pointer_width = "64"))]
const PARSE_STACK_CEILING: usize = 512 * 1024 * 1024;
/// CPython frames `tomllib` spends before it raises past the default 1000-frame
/// recursion limit.
///
/// Measured on CPython 3.15.2 from a top-level call: a nested array costs two
/// frames and a nested inline table three, so a document with a syntax error
/// inside 497 nested arrays, 331 nested inline tables or 199 `[{b = ` pairs
/// raises `RecursionError` instead of `TOMLDecodeError` (`a = ` + the nesting +
/// `@`). The scanner reproduces that ordering for a document it has already
/// proved invalid, so the reported class matches `tomllib` in the band CPython
/// still reaches.
const PYTHON_RECURSION_FRAMES: usize = 993;
/// Frames one open array costs CPython's `tomllib`.
const ARRAY_FRAMES: usize = 2;
/// Frames one open inline table costs CPython's `tomllib`.
const TABLE_FRAMES: usize = 3;
/// `tomllib`'s `MAX_KEY_PARTS`, `sys.getrecursionlimit()` at import time.
///
/// CPython's `parse_key` raises `RecursionError` once a dotted key holds more
/// parts than this, before it can reject the document for a syntax error
/// further on (REVIEW-9 #1: a 30,000-part key followed by a comment inside an
/// inline table raises `RecursionError`, not `TOMLDecodeError`).
const PYTHON_MAX_KEY_PARTS: usize = 1000;

/// Why `tomllib.loads` would have raised.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TomlError {
    /// `tomllib.TOMLDecodeError` (a `ValueError`).
    Decode,
    /// `RecursionError`, raised past the fixed nesting bound.
    Recursion,
}

impl TomlError {
    /// The exception's class name, as `depup.py` prints it.
    pub fn class_name(self) -> &'static str {
        match self {
            TomlError::Decode => "TOMLDecodeError",
            TomlError::Recursion => "RecursionError",
        }
    }
}

/// `depup.load_toml`: the parsed document, or `None` when `tomllib` would raise.
pub fn load(text: &str) -> Option<Value> {
    load_checked(text).ok()
}

/// `tomllib.loads`, distinguishing a decode error from a recursion error.
pub fn load_checked(text: &str) -> Result<Value, TomlError> {
    if text.starts_with('\u{feff}') {
        return Err(TomlError::Decode);
    }
    let scan = scan(text);
    if let Some(frames) = scan.invalid {
        // A proven-invalid document never reaches the crate. CPython raises
        // `RecursionError` when it has already descended past its frame limit
        // by the point the syntax error would be reached, so the class follows
        // the nesting the scan saw before the proof of invalidity.
        return Err(if frames >= PYTHON_RECURSION_FRAMES {
            TomlError::Recursion
        } else {
            TomlError::Decode
        });
    }
    if scan.max_depth > MAX_TOML_NESTING || scan.bracket_peak > MAX_TOML_NESTING {
        return Err(TomlError::Recursion);
    }
    // The stack bound is measured from the document's own bracket and dot
    // bytes, not from what the scan believes about strings: REVIEW-6 showed the
    // scan and the crate's lexer can disagree about where a string starts, and
    // the crate's error-recovering parser then recursed into nesting the scan
    // had hidden. Every `[`, `{` and `.` in the text, inside a string or
    // comment or not, is an upper bound on the nesting the crate can reach:
    // every array or inline table needs a bracket, and every dotted-key,
    // quoted-key or header part beyond the first needs a dot, so a stack sized
    // from that count cannot be too small whatever the scan saw.
    let Some(stack) = parse_stack(count_nesting_bytes(text)) else {
        // The count alone needs more than the ceiling. No bounded stack can be
        // promised, so the crate is never called: fail closed, without ever
        // aborting the process.
        return Err(TomlError::Recursion);
    };
    match parse_document(text, stack) {
        Parsed::Value(value) => Ok(value),
        Parsed::Deep => Err(TomlError::Recursion),
        Parsed::BadDatetime => Err(TomlError::Decode),
        Parsed::Unavailable => Err(TomlError::Recursion),
        Parsed::Rejected => {
            if text.contains(MARKER_HINT) || scan.literals.is_empty() {
                return Err(TomlError::Decode);
            }
            let mut value = match parse_document(&scan.masked, stack) {
                Parsed::Value(value) => value,
                Parsed::Deep => return Err(TomlError::Recursion),
                Parsed::BadDatetime | Parsed::Unavailable | Parsed::Rejected => {
                    return Err(TomlError::Decode);
                }
            };
            if !restore(&mut value, &scan.literals, false) {
                return Err(TomlError::Decode);
            }
            Ok(value)
        }
    }
}

/// Every `[`, `{` and `.` byte of the document, strings and comments included.
///
/// This is the TOML-free nesting bound: whatever the scan's string model says,
/// no path of the parsed document can be deeper than the number of these bytes
/// the text holds. An array or an inline table needs one `[` or `{` per level;
/// a dotted key, quoted dotted key (`.`, with or without whitespace around it),
/// plain header or array-of-tables header needs one `.` per part beyond the
/// first. No other TOML construct nests a value, so `count * per_level` is
/// always enough stack for the crate's parser. A dot inside a quoted key or a
/// number is counted too, which only over-sizes the reservation.
fn count_nesting_bytes(text: &str) -> usize {
    text.as_bytes()
        .iter()
        .filter(|byte| matches!(**byte, b'[' | b'{' | b'.'))
        .count()
}

/// Stack for the parse thread, or `None` when the count needs more than
/// [`PARSE_STACK_CEILING`] and the document must be refused instead.
fn parse_stack(count: usize) -> Option<usize> {
    let needed = PARSE_STACK_BASE.saturating_add(
        count
            .saturating_mul(PARSE_STACK_PER_LEVEL)
            .saturating_mul(PARSE_STACK_MARGIN),
    );
    (needed <= PARSE_STACK_CEILING).then_some(needed)
}

/// Whether the parsed tree is deeper than [`MAX_TOML_NESTING`].
///
/// The scan's measure is exact for the shapes people write, but a header under
/// an array of tables (`[[a]]` then `[a.b0.b1]`) resolves through the array's
/// last element, one level the header's parts do not name. This walk is the
/// authority: it is iterative, so it is safe even when the scan undercounted,
/// and it measures exactly the value-tree depth the contract names.
fn too_deep(value: &toml::Value) -> bool {
    let mut stack: Vec<(&toml::Value, usize)> = vec![(value, 1)];
    while let Some((node, depth)) = stack.pop() {
        match node {
            toml::Value::Table(table) => {
                if depth > MAX_TOML_NESTING {
                    return true;
                }
                for child in table.values() {
                    if matches!(child, toml::Value::Table(_) | toml::Value::Array(_)) {
                        stack.push((child, depth + 1));
                    }
                }
            }
            toml::Value::Array(items) => {
                if depth > MAX_TOML_NESTING {
                    return true;
                }
                for child in items {
                    if matches!(child, toml::Value::Table(_) | toml::Value::Array(_)) {
                        stack.push((child, depth + 1));
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// What one crate parse on the sized thread produced.
///
/// The `toml::Value` never leaves that thread: its drop glue is recursive, so a
/// deeply nested tree dropped on the caller's 8 MiB main stack would overflow
/// exactly like the parse it was refused for.
enum Parsed {
    /// Parsed, inside [`MAX_TOML_NESTING`], converted to JSON.
    Value(Value),
    /// Parsed deeper than [`MAX_TOML_NESTING`].
    Deep,
    /// Parsed, but holding a leap second or a year `0000`.
    BadDatetime,
    /// The crate rejected the document.
    Rejected,
    /// The parse thread could not be started, so nothing was parsed.
    Unavailable,
}

/// `toml::from_str` plus the post-parse walks, all on a thread of `stack` bytes.
///
/// The stack is sized from [`count_nesting_bytes`], so it holds the crate's
/// recursive deserializer at any depth the document's bracket and dot bytes
/// allow up to [`PARSE_STACK_CEILING`]. Nothing else in the port recurses per
/// nesting level: [`too_deep`] is iterative and every other walk runs on this
/// thread, where the same bound applies.
fn parse_document(text: &str, stack: usize) -> Parsed {
    let work = || match toml::from_str::<toml::Value>(text) {
        Ok(parsed) => finish(parsed),
        Err(_) => Parsed::Rejected,
    };
    std::thread::scope(|scope| {
        match std::thread::Builder::new()
            .stack_size(stack)
            .spawn_scoped(scope, work)
        {
            Ok(handle) => handle.join().unwrap_or(Parsed::Rejected),
            // A stack this process cannot reserve is never silently replaced by
            // the main stack: fail closed and let the caller refuse the
            // document, which is the one outcome that cannot abort.
            Err(_) => Parsed::Unavailable,
        }
    })
}

/// The walks that run on the parse thread, so a deep `toml::Value` is dropped
/// there rather than on the caller's main stack.
fn finish(parsed: toml::Value) -> Parsed {
    if too_deep(&parsed) {
        return Parsed::Deep;
    }
    if has_invalid_datetime(&parsed) {
        return Parsed::BadDatetime;
    }
    Parsed::Value(convert(&parsed))
}

/// `toml::Value` to the JSON value `json.dumps(tomllib.loads(...))` would see.
pub fn convert(value: &toml::Value) -> Value {
    match value {
        toml::Value::String(item) => Value::String(item.clone()),
        toml::Value::Integer(number) => Value::from(*number),
        toml::Value::Float(number) => float_json(*number),
        toml::Value::Boolean(item) => Value::Bool(*item),
        // `tomllib` returns `datetime`/`date`/`time` objects here. `depup.py`
        // only ever hands them to `json.dumps`, which raises `TypeError`, so no
        // byte-identical output exists; the RFC 3339 text is the closest value.
        toml::Value::Datetime(item) => Value::String(item.to_string()),
        toml::Value::Array(items) => Value::Array(items.iter().map(convert).collect()),
        toml::Value::Table(table) => {
            let mut map = Map::new();
            for (key, item) in table {
                map.insert(key.clone(), convert(item));
            }
            Value::Object(map)
        }
    }
}

fn float_json(number: f64) -> Value {
    if number.is_nan() {
        return pyjson::non_finite_number("NaN");
    }
    if number.is_infinite() {
        return pyjson::non_finite_number(if number.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        });
    }
    serde_json::Number::from_f64(number)
        .map(Value::Number)
        .unwrap_or_else(|| pyjson::non_finite_number("NaN"))
}

/// `tomllib` rejects a leap second and a year `0000`; the crate accepts both.
fn has_invalid_datetime(value: &toml::Value) -> bool {
    match value {
        toml::Value::Datetime(datetime) => {
            if datetime.date.is_some_and(|date| date.year == 0) {
                return true;
            }
            datetime.time.is_some_and(|time| {
                time.hour > 23 || time.minute > 59 || time.second.is_some_and(|second| second >= 60)
            })
        }
        toml::Value::Array(items) => items.iter().any(has_invalid_datetime),
        toml::Value::Table(table) => table.values().any(has_invalid_datetime),
        _ => false,
    }
}

// ------------------------------------------------------------------ masking

/// The Python value of one numeric literal the crate cannot hold.
enum Number {
    Integer { negative: bool, digits: String },
    Infinity { negative: bool },
}

struct Literal {
    /// The literal exactly as written, so a bare key is never rewritten.
    token: String,
    number: Number,
}

/// One pass over the source: the masked document, the literals it replaced,
/// and the value-tree depth this module bounds.
struct Scan {
    masked: String,
    literals: Vec<Literal>,
    /// Depth of the deepest value-tree path: header and dotted-key parts plus
    /// array levels, the document root counting as the first level.
    max_depth: usize,
    /// Deepest run of `[` and `{` characters outside strings and comments,
    /// counted whatever the header state is, so no malformed construct can
    /// hide nesting from the bound.
    bracket_peak: usize,
    /// `Some(frames)` when the scan proved the document is not TOML, carrying
    /// the CPython frame estimate at that point. The crate is never called.
    invalid: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Root,
    Array,
    Table,
}

/// One open bracket of the scan, with the table depth its keys start from.
///
/// `key_base` is the depth of the container itself, so a value under a key
/// with `parts` dotted parts sits `key_base + parts` levels down. A dotted key
/// of `parts` adds `parts - 1` intermediate tables plus the value itself, which
/// is why a scalar leaf is at `key_base + parts - 1` and an inline table or
/// array value at `key_base + parts`.
#[derive(Clone, Copy)]
struct Ctx {
    kind: Kind,
    key_base: usize,
    /// Dotted parts of the key being read in this context.
    parts: usize,
}

/// Record the depth of a dotted key that ends without an `=`.
///
/// REVIEW-7 #2: a key inside an inline table may be ended by `,` or `}` with no
/// value, and it may also end the statement at the root. Every part past the
/// first is an intermediate table the crate recurses through while it parses —
/// and, on an invalid document, while it recovers — so a key of `parts` parts
/// reaches `key_base + parts - 1`, exactly like the scalar leaf an `=` would
/// record. Without this, a document nested only by dots measured depth 1.
fn record_key_depth(max_depth: &mut usize, context: &Ctx) {
    if context.parts > 1 {
        *max_depth = (*max_depth).max(
            context
                .key_base
                .saturating_add(context.parts.saturating_sub(1)),
        );
    }
}

/// Frames to report for a line break or a comment that splits an inline
/// table's key/value pair.
///
/// `tomllib` reads the whole dotted key before it reaches the break, so a key
/// that is already past [`PYTHON_MAX_KEY_PARTS`] raises `RecursionError` there;
/// otherwise the break itself is a `TOMLDecodeError`. The scan never counts key
/// parts as frames, so the ordering has to be reproduced here (REVIEW-9 #1).
fn key_break_frames(context: Ctx, frames_peak: usize) -> usize {
    if context.parts > PYTHON_MAX_KEY_PARTS {
        frames_peak.max(PYTHON_RECURSION_FRAMES)
    } else {
        frames_peak
    }
}

/// Walk the document, masking out-of-range numeric values and measuring the
/// depth of the value tree they build.
///
/// The measure is exact for TOML's own structure: a `[a.b]` header opens a
/// table `parts` levels down, a dotted key adds one level per part, an inline
/// table is the value of the last part (so its keys continue from there, no
/// extra level), and every array adds one. Sibling keys, repeated headers and
/// quoted keys containing dots never accumulate (REVIEW-4 #1: counting only
/// the bracket stack and one key's parts let a 993-deep table through). A
/// dotted key that a `,`, a `}` or the end of the document ends with no `=`
/// still nests, so it is recorded too (REVIEW-7 #2); the document is not TOML
/// there, but the crate's error-recovering parser still recurses per part.
///
/// `expect_key` is true while a bare key (statement key, inline-table key) is
/// being read; a number there is text and is copied untouched. Everything in
/// string and comment bodies is skipped.
///
/// This measure is a pre-parse guard so the recursive deserializer never sees a
/// document far past the bound; [`too_deep`] then confirms the exact depth on
/// the parsed tree, which also covers a header that resolves through an array
/// of tables.
///
/// A construct that proves the document is not TOML ends the scan with `Err`,
/// so the crate never sees the document at all (REVIEW-5 #1).
fn scan(text: &str) -> Scan {
    let letters: Vec<char> = text.chars().collect();
    match scan_document(&letters) {
        Ok(scan) => scan,
        Err(frames) => Scan {
            masked: String::new(),
            literals: Vec::new(),
            max_depth: 0,
            bracket_peak: 0,
            invalid: Some(frames),
        },
    }
}

/// The validated pass behind [`scan`]; `Err` carries the CPython frame count
/// reached before the construct that proved the document is not TOML.
fn scan_document(letters: &[char]) -> Result<Scan, usize> {
    let mut out = String::with_capacity(letters.len());
    let mut literals: Vec<Literal> = Vec::new();
    let mut stack: Vec<Ctx> = vec![Ctx {
        kind: Kind::Root,
        key_base: 1,
        parts: 1,
    }];
    let mut expect_key = true;
    // Whether a key token (a bare-key character or a quoted key, including an
    // empty quoted key) has been read since the last `.`, `{`, `,`, line start
    // or header open. A `.` with none before it is an empty key part, which
    // proves the document is not TOML (REVIEW-8): `tomllib` rejects it where it
    // appears and never recurses, so counting it as a part made a dot run past
    // 256 report `RecursionError` instead of `TOMLDecodeError`.
    let mut key_token = false;
    // Whether an inline-table entry has begun: a key part has been read since
    // the last `{`, `,` or `}`. `tomllib` skips line breaks and comments inside
    // an inline table only between entries; a line break mid-key proves the
    // document is not TOML, including `{a.\nb = 1}` where `key_token` is false
    // (REVIEW-9 #1).
    let mut in_pair = false;
    // Whether an `=` has been read and the value has not begun: `tomllib`
    // skips only spaces and tabs after `=`, so a line break or comment here
    // proves the document is not TOML too (REVIEW-9 #1).
    let mut expect_value = false;
    let mut in_header = false;
    let mut header_array = false;
    let mut header_close = 0usize;
    let mut max_depth = 1usize;
    let mut brackets = 0usize;
    let mut bracket_peak = 0usize;
    let mut frames = 0usize;
    let mut frames_peak = 0usize;
    let mut index = 0usize;
    while index < letters.len() {
        let letter = letters[index];
        if letter == '#' {
            // `tomllib` skips a comment inside an inline table only between
            // entries: a comment that splits a key from its `=` or its value
            // proves the document is not TOML (REVIEW-9 #1).
            let context = stack.last().copied().expect("root context");
            if context.kind == Kind::Table && (expect_value || (expect_key && in_pair)) {
                return Err(key_break_frames(context, frames_peak));
            }
            while index < letters.len() && !is_line_break(letters[index]) {
                if is_forbidden_control(letters[index]) {
                    return Err(frames_peak);
                }
                out.push(letters[index]);
                index += 1;
            }
            continue;
        }
        if letter == '"' || letter == '\'' {
            // A quote glued to a bare token (`x"""`, `a = 1"""`, `a-"""`,
            // `[a"""`) is never TOML: outside a string or comment a quote may
            // only follow whitespace, a line break, `=`, `,`, `{`, `}`, `[` or
            // a `.` that continues a dotted key. The crate's lexer reads the
            // quotes as part of the bad token while this scan opened a string
            // there, and the two then disagreed about where strings end
            // (REVIEW-6 #1a): the scan ended `Ok` with no nesting and the crate
            // recursed into everything the string had swallowed.
            if index > 0 {
                let previous = letters[index - 1];
                if previous.is_ascii_alphanumeric() || matches!(previous, '_' | '-' | '+' | ':') {
                    return Err(frames_peak);
                }
            }
            let (next, closed) = copy_string(letters, index, &mut out);
            if !closed {
                return Err(frames_peak);
            }
            // A quoted key, even `""` or `''`, is a key token: `"".a` is valid
            // TOML, so an empty quoted key must not make the next `.` look like
            // an empty part (REVIEW-8).
            if expect_key {
                key_token = true;
                in_pair = true;
            } else {
                // A quoted value has begun (REVIEW-9 #1).
                expect_value = false;
            }
            index = next;
            continue;
        }
        // Every ASCII character TOML allows outside a string, a quoted key
        // and a comment. Anything else — a control character, a non-ASCII
        // character in a bare position, punctuation no TOML grammar uses —
        // proves the document is not TOML, and `tomllib` rejects it where it
        // appears. Delaying that rejection let a deep, otherwise-invalid tail
        // be reported as `RecursionError` instead.
        if !is_unquoted_char(letter) {
            return Err(frames_peak);
        }
        // A `[` that starts a statement opens a table header.
        if letter == '[' && !in_header && expect_key && stack.len() == 1 {
            in_header = true;
            header_array = letters.get(index + 1) == Some(&'[');
            stack[0].parts = 1;
            key_token = false;
            let opened = if header_array { 2 } else { 1 };
            if header_array {
                out.push('[');
                out.push('[');
                index += 2;
            } else {
                out.push('[');
                index += 1;
            }
            header_close = opened;
            brackets = brackets.saturating_add(opened);
            bracket_peak = bracket_peak.max(brackets);
            continue;
        }
        if in_header {
            match letter {
                '.' => {
                    // An empty header part (`[.a]`, `[a..b]`) is not TOML, and
                    // `tomllib` never recurses on it (REVIEW-8).
                    if !key_token {
                        return Err(frames_peak);
                    }
                    key_token = false;
                    stack[0].parts = stack[0].parts.saturating_add(1);
                }
                ']' => {
                    brackets = brackets.saturating_sub(1);
                    header_close = header_close.saturating_sub(1);
                    if header_close == 0 {
                        in_header = false;
                        expect_key = true;
                        key_token = false;
                        in_pair = false;
                        expect_value = false;
                        // A plain header opens its table `parts` levels down; an
                        // array of tables adds the array above the element table.
                        let depth = 1usize
                            .saturating_add(stack[0].parts)
                            .saturating_add(usize::from(header_array));
                        max_depth = max_depth.max(depth);
                        stack[0].key_base = depth;
                        stack[0].parts = 1;
                    }
                }
                // A header ends at a line break: `tomllib` never carries one
                // across lines, and treating it as open was how an unterminated
                // header hid every bracket that followed (REVIEW-5 #1).
                '\n' | '\r' => return Err(frames_peak),
                // No bracket, brace, comma or key/value pair can appear inside
                // a header.
                '[' | '{' | '}' | ',' | '=' => return Err(frames_peak),
                _ => {
                    if is_key_char(letter) {
                        key_token = true;
                    }
                }
            }
            out.push(letter);
            index += 1;
            continue;
        }
        let starts_number = letter.is_ascii_digit()
            || ((letter == '+' || letter == '-')
                && letters
                    .get(index + 1)
                    .is_some_and(|next| next.is_ascii_digit()));
        // A number in value position the crate cannot hold is replaced by a
        // marker string; a number in key position is kept verbatim.
        if starts_number && !expect_key {
            // A number value has begun (REVIEW-9 #1).
            expect_value = false;
            let start = index;
            while index < letters.len() && is_scalar_char(letters[index]) {
                index += 1;
            }
            let token: String = letters[start..index].iter().collect();
            match out_of_range(&token) {
                Some(literal) => {
                    out.push('"');
                    out.push_str(MARKER_ESCAPED);
                    out.push_str(&literals.len().to_string());
                    out.push('"');
                    literals.push(literal);
                }
                None => out.push_str(&token),
            }
            continue;
        }
        let context = stack.last().copied().expect("root context");
        let value_depth = context.key_base.saturating_add(context.parts);
        match letter {
            '[' => {
                stack.push(Ctx {
                    kind: Kind::Array,
                    key_base: value_depth,
                    parts: 1,
                });
                expect_key = false;
                expect_value = false;
                max_depth = max_depth.max(value_depth);
                brackets = brackets.saturating_add(1);
                bracket_peak = bracket_peak.max(brackets);
                frames = frames.saturating_add(ARRAY_FRAMES);
                frames_peak = frames_peak.max(frames);
            }
            '{' => {
                stack.push(Ctx {
                    kind: Kind::Table,
                    key_base: value_depth,
                    parts: 1,
                });
                expect_key = true;
                key_token = false;
                in_pair = false;
                // The inline table itself is the value, so `=` no longer awaits
                // one (REVIEW-9 #1: `{a =\n{b = 1}}` is rejected at the break
                // before this brace, not here).
                expect_value = false;
                max_depth = max_depth.max(value_depth);
                brackets = brackets.saturating_add(1);
                bracket_peak = bracket_peak.max(brackets);
                frames = frames.saturating_add(TABLE_FRAMES);
                frames_peak = frames_peak.max(frames);
            }
            ']' => {
                // A closer with no matching array open proves invalid TOML;
                // leaving it for the crate was another way the scan lost sync.
                if context.kind != Kind::Array {
                    return Err(frames_peak);
                }
                stack.pop();
                expect_key = false;
                brackets = brackets.saturating_sub(1);
                frames = frames.saturating_sub(ARRAY_FRAMES);
            }
            '}' => {
                if context.kind != Kind::Table {
                    return Err(frames_peak);
                }
                // A dotted key the closing brace ends without an `=` (REVIEW-7
                // #2) still nests: record it before the context goes away.
                record_key_depth(&mut max_depth, &context);
                stack.pop();
                expect_key = false;
                key_token = false;
                in_pair = false;
                expect_value = false;
                brackets = brackets.saturating_sub(1);
                frames = frames.saturating_sub(TABLE_FRAMES);
            }
            ',' => match context.kind {
                Kind::Table => {
                    // Same for a dotted key the comma ends: the failing parse
                    // still recurses through every part.
                    record_key_depth(&mut max_depth, &context);
                    expect_key = true;
                    key_token = false;
                    in_pair = false;
                    expect_value = false;
                    if let Some(current) = stack.last_mut() {
                        current.parts = 1;
                    }
                }
                Kind::Array => expect_key = false,
                // A comma between statements is never TOML.
                Kind::Root => return Err(frames_peak),
            },
            '=' => {
                // A second `=` with no key being read is a syntax error: only
                // a key/value pair starts with an equals sign.
                if !expect_key {
                    return Err(frames_peak);
                }
                // A scalar keeps the last dotted part as its key; only the
                // intermediate parts are tables.
                max_depth = max_depth.max(value_depth.saturating_sub(1));
                expect_key = false;
                expect_value = true;
            }
            '.' => {
                if expect_key {
                    // A `.` with no key token since the last `.`, `{`, `,`, line
                    // start or header open is an empty key part: never TOML, and
                    // `tomllib` rejects it without recursing (REVIEW-8).
                    if !key_token {
                        return Err(frames_peak);
                    }
                    key_token = false;
                    in_pair = true;
                    if let Some(current) = stack.last_mut() {
                        current.parts = current.parts.saturating_add(1);
                    }
                } else {
                    // Not a number's decimal point (that token is copied
                    // whole) and not a dotted key: never TOML.
                    return Err(frames_peak);
                }
            }
            '\n' | '\r' if context.kind == Kind::Table => {
                // `tomllib` skips line breaks inside an inline table only
                // between entries (`skip_comments_and_array_ws`). Inside the
                // key/value pair — mid-key (after any part, even after a `.`
                // where `key_token` is false) or between `=` and the value, as
                // in `{a =\n1}` and `.cargo/config.toml`'s
                // `target = { a =\n1 }` — it proves the document is not TOML
                // (REVIEW-9 #1). Arrays are different: their parser skips line
                // breaks and comments freely, so a plain array is untouched.
                if expect_value || (expect_key && in_pair) {
                    return Err(key_break_frames(context, frames_peak));
                }
            }
            '\n' | '\r' if stack.len() == 1 => {
                // A dotted key with no `=` ends its statement here; it still
                // nests the crate during error recovery, so record it.
                record_key_depth(&mut max_depth, &stack[0]);
                expect_key = true;
                key_token = false;
                in_pair = false;
                expect_value = false;
                stack[0].parts = 1;
            }
            _ => {
                if expect_key {
                    if is_key_char(letter) {
                        key_token = true;
                        in_pair = true;
                    }
                } else if expect_value && !matches!(letter, ' ' | '\t') {
                    // The first character of a bare value (a boolean, a
                    // datetime, `inf`, `nan`) ends the post-`=` state
                    // (REVIEW-9 #1).
                    expect_value = false;
                }
            }
        }
        out.push(letter);
        index += 1;
    }
    // The document ended inside a header or an open bracket pair: both prove
    // it is not TOML, and both used to leave the scan measuring nothing.
    if in_header || stack.len() > 1 {
        return Err(frames_peak);
    }
    // A trailing dotted key with no `=` at the root nests the crate too.
    record_key_depth(&mut max_depth, &stack[0]);
    Ok(Scan {
        masked: out,
        literals,
        max_depth,
        bracket_peak,
        invalid: None,
    })
}

/// Whether `letter` ends a line. `read_text` folds CRLF and CR into LF, so a
/// `\r` here comes from a caller that handed the parser raw text; TOML treats
/// it as a line break for the scan's purposes all the same.
fn is_line_break(letter: char) -> bool {
    matches!(letter, '\n' | '\r')
}

/// Whether `letter` is a control character TOML forbids outside an escape,
/// except tab (and the line breaks [`is_line_break`] reports).
fn is_forbidden_control(letter: char) -> bool {
    matches!(letter, '\u{0}'..='\u{1f}' | '\u{7f}') && !matches!(letter, '\t' | '\n' | '\r')
}

/// Whether `letter` may appear outside every string, quoted key and comment.
///
/// TOML's grammar outside those is entirely ASCII: whitespace (space and tab),
/// line breaks, `#`, the structural characters, bare-key characters and the
/// characters numbers, datetimes and booleans are spelled with. A character
/// outside this set is not TOML wherever it appears, so the scan can report the
/// document as `TOMLDecodeError` at that point instead of scanning past it.
fn is_unquoted_char(letter: char) -> bool {
    letter.is_ascii_alphanumeric()
        || matches!(
            letter,
            ' ' | '\t'
                | '\n'
                | '\r'
                | '#'
                | '['
                | ']'
                | '{'
                | '}'
                | '='
                | ','
                | '.'
                | ':'
                | '+'
                | '-'
                | '_'
        )
}

fn is_scalar_char(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || matches!(letter, '_' | '+' | '-' | '.' | ':')
}

/// Whether `letter` can be part of a bare key. TOML's bare keys are ASCII
/// letters, digits, underscores and dashes; a quoted key is a token on its own.
fn is_key_char(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-')
}

/// Copy one string literal (basic, literal or multiline) to `out`.
///
/// Returns the index just past the literal and whether it is complete. A
/// single-line literal ends at its closing quote or at a line break: a
/// backslash never escapes a line break there, because `tomllib` allows that
/// only inside `"""`. Anything else is unterminated, which proves the document
/// is not TOML (REVIEW-5 #1: letting `\` swallow the newline hid the rest of
/// the document from the scan).
fn copy_string(letters: &[char], start: usize, out: &mut String) -> (usize, bool) {
    let quote = letters[start];
    let multiline =
        letters.len() > start + 2 && letters[start + 1] == quote && letters[start + 2] == quote;
    let escapes = quote == '"';
    let mut index = start + if multiline { 3 } else { 1 };
    let closed;
    if multiline {
        loop {
            if index >= letters.len() {
                closed = false;
                break;
            }
            if is_forbidden_control(letters[index]) {
                closed = false;
                break;
            }
            if escapes && letters[index] == '\\' {
                index += 2;
                continue;
            }
            if letters[index] != quote {
                index += 1;
                continue;
            }
            let mut run = 0;
            while index + run < letters.len() && letters[index + run] == quote {
                run += 1;
            }
            index += run;
            // The closing delimiter is the last three quotes; a run of four or
            // five carries the extra quotes as string content. A longer run is
            // never TOML — the crate closes after five and reads the rest as a
            // new string, so the two lexers swap their in-string and
            // out-of-string regions from there on (REVIEW-6 #1b).
            if run > 5 {
                closed = false;
                break;
            }
            if run >= 3 {
                closed = true;
                break;
            }
        }
    } else {
        loop {
            if index >= letters.len() {
                closed = false;
                break;
            }
            let letter = letters[index];
            if is_forbidden_control(letter) {
                closed = false;
                break;
            }
            if escapes && letter == '\\' {
                match letters.get(index + 1).copied() {
                    None => {
                        index = letters.len();
                        closed = false;
                        break;
                    }
                    Some('\n' | '\r') => {
                        index += 1;
                        closed = false;
                        break;
                    }
                    Some(_) => {
                        index += 2;
                        continue;
                    }
                }
            }
            if letter == quote {
                index += 1;
                closed = true;
                break;
            }
            if is_line_break(letter) {
                closed = false;
                break;
            }
            index += 1;
        }
    }
    let index = index.min(letters.len());
    out.extend(&letters[start..index]);
    (index, closed)
}

/// `Some(literal)` when the token is a valid TOML 1.1 number this crate cannot
/// hold. A token `tomllib`'s `RE_NUMBER` would not accept in full is `None`, so
/// a malformed number is left for the crate to reject.
fn out_of_range(token: &str) -> Option<Literal> {
    match parse_toml_number(token)? {
        NumberToken::Integer {
            negative,
            radix,
            digits,
        } => big_integer(&digits, radix, negative).map(|number| Literal {
            token: token.to_string(),
            number,
        }),
        NumberToken::Float(value) => {
            if value.is_infinite() {
                Some(Literal {
                    token: token.to_string(),
                    number: Number::Infinity {
                        negative: value < 0.0,
                    },
                })
            } else {
                None
            }
        }
    }
}

/// A number literal, validated against `tomllib._re.RE_NUMBER`.
enum NumberToken {
    Integer {
        negative: bool,
        radix: u32,
        digits: String,
    },
    Float(f64),
}

/// Match the whole token against `tomllib`'s number grammar.
fn parse_toml_number(token: &str) -> Option<NumberToken> {
    let chars: Vec<char> = token.chars().collect();
    if chars.is_empty() {
        return None;
    }
    // `0x`, `0o` and `0b` integers take no sign.
    if chars.len() > 1 && chars[0] == '0' {
        let radix = match chars[1] {
            'x' => 16,
            'o' => 8,
            'b' => 2,
            _ => 0,
        };
        if radix != 0 {
            let mut digits = String::new();
            let end = digit_run(&chars, 2, radix, &mut digits)?;
            if end != chars.len() {
                return None;
            }
            return Some(NumberToken::Integer {
                negative: false,
                radix,
                digits,
            });
        }
    }
    let (negative, mut index) = match chars[0] {
        '+' => (false, 1),
        '-' => (true, 1),
        _ => (false, 0),
    };
    // Integer part: a lone `0`, or `[1-9](_?[0-9])*`.
    let mut text = String::new();
    if chars.get(index) == Some(&'0') {
        text.push('0');
        index += 1;
    } else if chars
        .get(index)
        .is_some_and(|letter| matches!(letter, '1'..='9'))
    {
        index = digit_run(&chars, index, 10, &mut text)?;
    } else {
        return None;
    }
    let mut is_float = false;
    // Optional fraction: `\.` then `[0-9](_?[0-9])*`.
    if chars.get(index) == Some(&'.') {
        let mut fraction = String::new();
        index = digit_run(&chars, index + 1, 10, &mut fraction)?;
        text.push('.');
        text.push_str(&fraction);
        is_float = true;
    }
    // Optional exponent: `[eE][+-]?[0-9](_?[0-9])*`.
    if matches!(chars.get(index), Some('e' | 'E')) {
        index += 1;
        let mut sign = "";
        match chars.get(index) {
            Some('+') => {
                sign = "+";
                index += 1;
            }
            Some('-') => {
                sign = "-";
                index += 1;
            }
            _ => {}
        }
        let mut exponent = String::new();
        index = digit_run(&chars, index, 10, &mut exponent)?;
        text.push('e');
        text.push_str(sign);
        text.push_str(&exponent);
        is_float = true;
    }
    if index != chars.len() {
        return None;
    }
    if is_float {
        let value: f64 = text.parse().ok()?;
        Some(NumberToken::Float(if negative { -value } else { value }))
    } else {
        Some(NumberToken::Integer {
            negative,
            radix: 10,
            digits: text,
        })
    }
}

/// Match `digits(_?digits)*` at `start`, appending the digits without
/// underscores; returns the index just past the run.
fn digit_run(chars: &[char], start: usize, radix: u32, out: &mut String) -> Option<usize> {
    let first = chars.get(start)?.to_digit(radix)?;
    out.push(char::from_digit(first, radix)?);
    let mut index = start + 1;
    loop {
        match chars.get(index) {
            Some('_') => {
                let digit = chars.get(index + 1)?.to_digit(radix)?;
                out.push(char::from_digit(digit, radix)?);
                index += 2;
            }
            Some(letter) => match letter.to_digit(radix) {
                Some(digit) => {
                    out.push(char::from_digit(digit, radix)?);
                    index += 1;
                }
                None => break,
            },
            None => break,
        }
    }
    Some(index)
}

/// A decimal rendering of a base-N integer, when it is past `i64`.
fn big_integer(digits: &str, radix: u32, negative: bool) -> Option<Number> {
    if digits.is_empty() || !digits.chars().all(|letter| letter.is_digit(radix)) {
        return None;
    }
    // Python is unbounded; `i64` (and `u64` for the magnitude) is the limit.
    let limit: u64 = if negative {
        1u64 << 63
    } else {
        i64::MAX as u64
    };
    if u64::from_str_radix(digits, radix).is_ok_and(|value| value <= limit) {
        return None;
    }
    let mut magnitude: Vec<u8> = vec![0];
    for letter in digits.chars() {
        let mut carry = letter.to_digit(radix).unwrap_or(0);
        for slot in magnitude.iter_mut() {
            let scaled = u32::from(*slot) * radix + carry;
            *slot = (scaled % 10) as u8;
            carry = scaled / 10;
        }
        while carry > 0 {
            magnitude.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    while magnitude.len() > 1 && magnitude.last() == Some(&0) {
        magnitude.pop();
    }
    let digits: String = magnitude
        .iter()
        .rev()
        .map(|slot| char::from(b'0' + slot))
        .collect();
    Some(Number::Integer {
        negative: negative && digits != "0",
        digits,
    })
}

/// Replace the markers in a parsed document with their Python values.
///
/// Returns `false` when two keys restore to the same text, which a masked
/// document could otherwise hide.
fn restore(value: &mut Value, literals: &[Literal], in_key: bool) -> bool {
    match value {
        Value::String(item) => {
            if let Some(literal) = marker_index(item).and_then(|index| literals.get(index)) {
                if in_key {
                    *item = literal.token.clone();
                } else {
                    *value = literal_value(literal);
                }
            }
            true
        }
        Value::Array(items) => items.iter_mut().all(|item| restore(item, literals, false)),
        Value::Object(map) => {
            let mut rebuilt = Map::new();
            let mut ok = true;
            for (key, mut item) in std::mem::take(map) {
                let mut key_value = Value::String(key);
                ok &= restore(&mut key_value, literals, true);
                ok &= restore(&mut item, literals, false);
                if let Value::String(name) = key_value {
                    if rebuilt.contains_key(&name) {
                        ok = false;
                    }
                    rebuilt.insert(name, item);
                }
            }
            *map = rebuilt;
            ok
        }
        _ => true,
    }
}

fn marker_index(item: &str) -> Option<usize> {
    item.strip_prefix(MARKER)?.parse().ok()
}

fn literal_value(literal: &Literal) -> Value {
    match &literal.number {
        Number::Integer { negative, digits } => {
            Value::Number(serde_json::Number::from_string_unchecked(if *negative {
                format!("-{digits}")
            } else {
                digits.clone()
            }))
        }
        Number::Infinity { negative } => {
            pyjson::non_finite_number(if *negative { "-Infinity" } else { "Infinity" })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_valid_toml_1_1_documents() {
        let value = load("[package]\nname = \"demo\"\nversion = \"1.2.3\"\n").expect("valid");
        assert_eq!(value["package"]["name"], Value::String("demo".to_string()));
        assert_eq!(
            value["package"]["version"],
            Value::String("1.2.3".to_string())
        );

        let dotted = load("a.b.c = 7\nx = [1, 2, 3]\n").expect("valid");
        assert_eq!(dotted["a"]["b"]["c"].to_string(), "7");
        assert_eq!(dotted["x"].to_string(), "[1,2,3]");
    }

    #[test]
    fn rejects_a_leading_utf8_bom() {
        assert_eq!(load_checked("\u{feff}a = 1\n"), Err(TomlError::Decode));
        assert_eq!(load("\u{feff}a = 1\n"), None);
    }

    #[test]
    fn rejects_invalid_datetimes_and_leap_seconds() {
        assert_eq!(load_checked("t = 0000-01-01\n"), Err(TomlError::Decode));
        assert_eq!(
            load_checked("t = 1979-05-27T07:32:60Z\n"),
            Err(TomlError::Decode)
        );
    }

    #[test]
    fn rejects_a_line_break_around_the_inline_table_equals() {
        assert_eq!(load_checked("a = { b =\n1 }\n"), Err(TomlError::Decode));
        assert_eq!(
            load_checked("a = { b = # comment\n1 }\n"),
            Err(TomlError::Decode)
        );
    }

    #[test]
    fn keeps_big_integers_as_exact_numbers() {
        let value = load("n = 123456789012345678901234567890123\n").expect("valid");
        assert_eq!(value["n"].to_string(), "123456789012345678901234567890123");
    }

    #[test]
    fn converts_overflowing_and_non_finite_floats() {
        assert_eq!(
            load("f = 1e400\n").expect("valid")["f"].to_string(),
            "Infinity"
        );
        assert_eq!(
            load("f = -1e400\n").expect("valid")["f"].to_string(),
            "-Infinity"
        );
        assert_eq!(load("f = nan\n").expect("valid")["f"].to_string(), "NaN");
        assert_eq!(
            load("f = -inf\n").expect("valid")["f"].to_string(),
            "-Infinity"
        );
    }

    #[test]
    fn refuses_trees_past_max_toml_nesting() {
        let mut text = String::from("a = ");
        text.push_str(&"[".repeat(MAX_TOML_NESTING + 4));
        text.push('1');
        text.push_str(&"]".repeat(MAX_TOML_NESTING + 4));
        text.push('\n');
        assert_eq!(load_checked(&text), Err(TomlError::Recursion));
    }
}
