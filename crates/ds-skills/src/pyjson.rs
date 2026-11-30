//! CPython-compatible `json.dumps` and `json.loads` for [`serde_json::Value`].
//!
//! The ports call this module instead of `serde_json::to_string` so their
//! output stays byte-identical to the Python helpers they replace: same
//! separators, indentation, key sorting, ASCII escaping and float `repr`.

use std::cmp::Ordering;

use serde_json::Value;

/// Options mirroring the `json.dumps` keyword arguments the helpers use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpOpts {
    /// Spaces per nesting level; `None` keeps everything on one line.
    pub indent: Option<usize>,
    /// Sort object keys by Unicode code point.
    pub sort_keys: bool,
    /// Escape every non-ASCII character as `\uXXXX`.
    pub ensure_ascii: bool,
    /// Explicit `(item_separator, key_separator)` pair.
    pub separators: Option<(String, String)>,
    /// Escape the [`loads_cpython`] placeholder characters in
    /// `U+F0000..=U+F07FF` as the lone surrogate they stand for.
    ///
    /// Only set this for a value [`loads_cpython`] produced: it is the only
    /// source of those placeholders, and a real Plane 15/16 character must stay
    /// a real character (which is what CPython writes).
    pub escape_lone_surrogates: bool,
}

impl Default for DumpOpts {
    /// Python's defaults: no indent, insertion order, ASCII escapes.
    fn default() -> Self {
        Self {
            indent: None,
            sort_keys: false,
            ensure_ascii: true,
            separators: None,
            escape_lone_surrogates: false,
        }
    }
}

/// Render `value` exactly like CPython's `json.dumps` with these options.
pub fn dumps(value: &Value, opts: &DumpOpts) -> String {
    let mut out = String::new();
    let (item_sep, key_sep) = separators(opts);
    write_value(&mut out, value, opts, item_sep, key_sep, 0);
    out
}

/// Parse one JSON document, keeping object keys in insertion order.
///
/// Duplicate keys resolve like a Python dict: the first position is kept and
/// the last value wins.
///
/// `serde_json` runs with `arbitrary_precision` so a number keeps its source
/// text: its own fast float parser is up to one ulp off, which would break the
/// byte-identical guarantee, while the text path uses Rust's correctly rounded
/// `f64` parser.
///
/// Bare `NaN`, `Infinity` and `-Infinity` are accepted wherever a value may
/// begin, as CPython's `json.loads` does, and [`dumps`] writes them back in the
/// same spelling, so `dumps(&loads("[1e999]")?)` is `[Infinity]` in both
/// directions. The tokens are only recognised outside strings, and the other
/// spellings CPython rejects stay rejected here too: `nan`, `inf`,
/// `+Infinity`, `-NaN`, `1NaN`, and a token glued to number characters such as
/// `NaN1` or `[NaN.5]`.
///
/// # Deviations from CPython
///
/// Both are rejected loudly instead of being accepted:
///
/// - a lone UTF-16 surrogate escape such as `"\ud800"`, because a Rust
///   `String` cannot hold an unpaired surrogate (CPython keeps it in its
///   `str`);
/// - nesting deeper than 127 levels, `serde_json`'s recursion limit (CPython
///   accepts deeper documents).
pub fn loads(text: &str) -> Result<Value, String> {
    match encode_non_finite(text) {
        None => serde_json::from_str(text).map_err(|error| error.to_string()),
        Some((rewritten, markers)) => {
            // The sentinels are integers, so the whole document is strict JSON
            // for `serde_json`; the markers are decoded back afterwards.
            let mut value: Value =
                serde_json::from_str(&rewritten).map_err(|error| error.to_string())?;
            decode_non_finite(&mut value, &markers);
            Ok(value)
        }
    }
}

// ---------------------------------------------------------------------------
// CPython-compatible reader
// ---------------------------------------------------------------------------

/// First code point that stands in for a lone UTF-16 surrogate.
const SURROGATE_FIRST: u32 = 0xf_0000;
/// How many UTF-16 surrogate code units exist.
const SURROGATE_COUNT: u32 = 0x800;

/// CPython's `sys.get_int_max_str_digits()` default: longer integer literals
/// are rejected by its JSON scanner.
const MAX_INT_DIGITS: usize = 4300;

/// The placeholder that stands in for the lone surrogate `unit`.
fn surrogate_marker(unit: u32) -> char {
    char::from_u32(SURROGATE_FIRST + (unit - 0xd800)).unwrap_or('\u{fffd}')
}

/// The surrogate code unit behind a placeholder char, if `letter` is one.
///
/// Routing's `repr` uses it too: CPython prints a lone surrogate as `\ud800`.
pub fn lone_surrogate(letter: char) -> Option<u32> {
    let code = letter as u32;
    (SURROGATE_FIRST..SURROGATE_FIRST + SURROGATE_COUNT)
        .contains(&code)
        .then(|| 0xd800 + (code - SURROGATE_FIRST))
}

/// CPython's `text.encode("utf-8")` for the text [`loads_cpython`] produced.
///
/// Success returns the text unchanged. A text that still holds a lone
/// surrogate fails with CPython's `UnicodeEncodeError` message, which its
/// `routing_lib.py` reports as `routing_lib: <message>` with exit 2:
/// positions are counted in characters, like CPython's `str` index.
pub fn encode_utf8(text: &str) -> Result<String, String> {
    for (position, letter) in text.chars().enumerate() {
        if let Some(unit) = lone_surrogate(letter) {
            return Err(format!(
                "'utf-8' codec can't encode character '\\u{unit:04x}' in position {position}: surrogates not allowed"
            ));
        }
    }
    Ok(text.to_string())
}

/// Parse one JSON document exactly like CPython's `json.loads`.
///
/// Object keys keep insertion order, a duplicate key keeps its first position
/// and takes the last value, `NaN`/`Infinity`/`-Infinity` are accepted, and
/// every failure carries CPython's decoder message (a UTF-8 BOM and an integer
/// longer than [`MAX_INT_DIGITS`] included).
///
/// A lone `\uD800`-style surrogate is kept as a placeholder character (a Rust
/// `String` cannot hold an unpaired surrogate); [`encode_utf8`] and [`dumps`]
/// put it back into CPython's form, so an escape CPython keeps but cannot
/// encode fails the same way, at the same place; a literal character in
/// `U+F0000..=U+F07FF` is indistinguishable from one, which routing data never
/// holds.
pub fn loads_cpython(text: &str) -> Result<Value, String> {
    if text.starts_with('\u{feff}') {
        return Err(
            "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)".to_string(),
        );
    }
    let chars: Vec<char> = text.chars().collect();
    let reader = CpythonReader { chars: &chars };
    let start = reader.skip_whitespace(0);
    let (value, end) = reader.value(start)?;
    let end = reader.skip_whitespace(end);
    if end != chars.len() {
        return Err(reader.error("Extra data", end));
    }
    Ok(value)
}

/// Build a number that keeps its source text, the way `arbitrary_precision`
/// (and CPython) do; [`dumps`] then renders it exactly like Python.
fn number_from(text: &str) -> Value {
    Value::Number(serde_json::Number::from_string_unchecked(text.to_string()))
}

/// One recursive-descent JSON scanner that reports CPython's messages.
struct CpythonReader<'a> {
    chars: &'a [char],
}

impl CpythonReader<'_> {
    /// `message: line L column C (char N)`, with CPython's 1-based line/column.
    fn error(&self, message: &str, position: usize) -> String {
        let mut line = 1usize;
        let mut column = 1usize;
        for letter in self.chars.iter().take(position) {
            if *letter == '\n' {
                line += 1;
                column = 0;
            }
            column += 1;
        }
        format!("{message}: line {line} column {column} (char {position})")
    }

    fn skip_whitespace(&self, mut index: usize) -> usize {
        while matches!(self.chars.get(index), Some(' ' | '\t' | '\n' | '\r')) {
            index += 1;
        }
        index
    }

    fn starts_with(&self, index: usize, text: &str) -> bool {
        let letters: Vec<char> = text.chars().collect();
        self.chars.len() >= index + letters.len()
            && self.chars[index..index + letters.len()] == letters[..]
    }

    fn value(&self, index: usize) -> Result<(Value, usize), String> {
        let index = self.skip_whitespace(index);
        let Some(&letter) = self.chars.get(index) else {
            return Err(self.error("Expecting value", index));
        };
        match letter {
            '"' => self.string(index),
            '{' => self.object(index),
            '[' => self.array(index),
            _ => self.scalar(index),
        }
    }

    fn scalar(&self, index: usize) -> Result<(Value, usize), String> {
        for (text, value) in [
            ("null", Value::Null),
            ("true", Value::Bool(true)),
            ("false", Value::Bool(false)),
        ] {
            if self.starts_with(index, text) {
                return Ok((value, index + text.len()));
            }
        }
        // CPython accepts these three constants by default; keep them numeric.
        if self.starts_with(index, "-Infinity") {
            return Ok((number_from("-1e999"), index + 9));
        }
        if self.starts_with(index, "Infinity") {
            return Ok((number_from("1e999"), index + 8));
        }
        if self.starts_with(index, "NaN") {
            return Ok((number_from("NaN"), index + 3));
        }
        match self.number_end(index) {
            Some(end) => Ok((self.number(index, end)?, end)),
            None => Err(self.error("Expecting value", index)),
        }
    }

    /// `-?(?:0|[1-9]\d*)(\.\d+)?([eE][-+]?\d+)?`, returning the end offset.
    fn number_end(&self, index: usize) -> Option<usize> {
        let mut cursor = index;
        if self.chars.get(cursor) == Some(&'-') {
            cursor += 1;
        }
        match self.chars.get(cursor) {
            Some('0') => cursor += 1,
            Some('1'..='9') => {
                cursor += 1;
                while matches!(self.chars.get(cursor), Some('0'..='9')) {
                    cursor += 1;
                }
            }
            _ => return None,
        }
        if self.chars.get(cursor) == Some(&'.') {
            let digits = cursor + 1;
            if !matches!(self.chars.get(digits), Some('0'..='9')) {
                return Some(cursor);
            }
            cursor = digits + 1;
            while matches!(self.chars.get(cursor), Some('0'..='9')) {
                cursor += 1;
            }
        }
        if matches!(self.chars.get(cursor), Some('e' | 'E')) {
            let mut exponent = cursor + 1;
            if matches!(self.chars.get(exponent), Some('+' | '-')) {
                exponent += 1;
            }
            if matches!(self.chars.get(exponent), Some('0'..='9')) {
                cursor = exponent + 1;
                while matches!(self.chars.get(cursor), Some('0'..='9')) {
                    cursor += 1;
                }
            }
        }
        Some(cursor)
    }

    fn number(&self, index: usize, end: usize) -> Result<Value, String> {
        let text: String = self.chars[index..end].iter().collect();
        let integral = !text.contains(['.', 'e', 'E']);
        if integral {
            let digits = text.strip_prefix('-').unwrap_or(&text).len();
            if digits > MAX_INT_DIGITS {
                return Err(format!(
                    "Exceeds the limit ({MAX_INT_DIGITS} digits) for integer string conversion: value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit"
                ));
            }
            if text == "-0" {
                return Ok(number_from("0"));
            }
        }
        Ok(number_from(&text))
    }

    fn string(&self, index: usize) -> Result<(Value, usize), String> {
        let start = index;
        let mut out = String::new();
        let mut position = index + 1;
        loop {
            let Some(&letter) = self.chars.get(position) else {
                return Err(self.error("Unterminated string starting at", start));
            };
            match letter {
                '"' => return Ok((Value::String(out), position + 1)),
                '\\' => {
                    let escape = position;
                    position += 1;
                    let Some(&code) = self.chars.get(position) else {
                        return Err(self.error("Unterminated string starting at", start));
                    };
                    match code {
                        '"' => {
                            out.push('"');
                            position += 1;
                        }
                        '\\' => {
                            out.push('\\');
                            position += 1;
                        }
                        '/' => {
                            out.push('/');
                            position += 1;
                        }
                        'b' => {
                            out.push('\u{08}');
                            position += 1;
                        }
                        'f' => {
                            out.push('\u{0c}');
                            position += 1;
                        }
                        'n' => {
                            out.push('\n');
                            position += 1;
                        }
                        'r' => {
                            out.push('\r');
                            position += 1;
                        }
                        't' => {
                            out.push('\t');
                            position += 1;
                        }
                        'u' => match self.hex4(position + 1) {
                            None => {
                                // CPython keeps a malformed `\u` escape literally.
                                out.push('\\');
                                out.push('u');
                                position += 1;
                            }
                            Some((first, next)) => {
                                let (letter, next) = self.combine_surrogates(first, next);
                                out.push(letter);
                                position = next;
                            }
                        },
                        _ => return Err(self.error("Invalid \\escape", escape)),
                    }
                }
                control if (control as u32) < 0x20 => {
                    return Err(self.error("Invalid control character at", position));
                }
                other => {
                    out.push(other);
                    position += 1;
                }
            }
        }
    }

    fn hex4(&self, index: usize) -> Option<(u32, usize)> {
        let mut value = 0u32;
        for offset in 0..4 {
            let digit = self.chars.get(index + offset)?.to_digit(16)?;
            value = value * 16 + digit;
        }
        Some((value, index + 4))
    }

    /// Join a `\uXXXX` pair into one letter; a lone surrogate becomes the
    /// placeholder [`encode_utf8`] reports, like CPython's unpaired `str` unit.
    fn combine_surrogates(&self, first: u32, next: usize) -> (char, usize) {
        if (0xd800..0xdc00).contains(&first)
            && self.chars.get(next) == Some(&'\\')
            && self.chars.get(next + 1) == Some(&'u')
            && let Some((second, after)) = self.hex4(next + 2)
            && (0xdc00..0xe000).contains(&second)
        {
            let code = 0x1_0000 + ((first - 0xd800) << 10) + (second - 0xdc00);
            return (char::from_u32(code).unwrap_or('\u{fffd}'), after);
        }
        if (0xd800..0xe000).contains(&first) {
            return (surrogate_marker(first), next);
        }
        (char::from_u32(first).unwrap_or('\u{fffd}'), next)
    }

    fn object(&self, index: usize) -> Result<(Value, usize), String> {
        let mut map = serde_json::Map::new();
        let mut position = self.skip_whitespace(index + 1);
        if self.chars.get(position) == Some(&'}') {
            return Ok((Value::Object(map), position + 1));
        }
        loop {
            if self.chars.get(position) != Some(&'"') {
                return Err(self.error(
                    "Expecting property name enclosed in double quotes",
                    position,
                ));
            }
            let (key, next) = self.string(position)?;
            let Value::String(key) = key else {
                unreachable!("string() returns a string");
            };
            position = self.skip_whitespace(next);
            if self.chars.get(position) != Some(&':') {
                return Err(self.error("Expecting ':' delimiter", position));
            }
            let (value, next) = self.value(position + 1)?;
            map.insert(key, value);
            position = self.skip_whitespace(next);
            match self.chars.get(position) {
                Some('}') => return Ok((Value::Object(map), position + 1)),
                Some(',') => {
                    let comma = position;
                    position = self.skip_whitespace(position + 1);
                    if self.chars.get(position) == Some(&'}') {
                        return Err(
                            self.error("Illegal trailing comma before end of object", comma)
                        );
                    }
                }
                _ => return Err(self.error("Expecting ',' delimiter", position)),
            }
        }
    }

    fn array(&self, index: usize) -> Result<(Value, usize), String> {
        let mut items = Vec::new();
        let mut position = self.skip_whitespace(index + 1);
        if self.chars.get(position) == Some(&']') {
            return Ok((Value::Array(items), position + 1));
        }
        loop {
            let (value, next) = self.value(position)?;
            items.push(value);
            position = self.skip_whitespace(next);
            match self.chars.get(position) {
                Some(']') => return Ok((Value::Array(items), position + 1)),
                Some(',') => {
                    let comma = position;
                    position = self.skip_whitespace(position + 1);
                    if self.chars.get(position) == Some(&']') {
                        return Err(self.error("Illegal trailing comma before end of array", comma));
                    }
                }
                _ => return Err(self.error("Expecting ',' delimiter", position)),
            }
        }
    }
}

/// Spellings CPython accepts for non-finite floats.
const NON_FINITE_SPELLINGS: [&str; 3] = ["NaN", "Infinity", "-Infinity"];

/// Digit strings that stand in for those tokens while `serde_json` parses.
///
/// A marker has to be a valid JSON integer that no real input can be confused
/// with, so a root is only used once the source text provably does not contain
/// it (see [`encode_non_finite`]). Three roots, all of the same length and
/// distinct in their first digit, keep the markers from being prefixes of each
/// other.
const NON_FINITE_MARKER_ROOTS: [&str; 3] = [
    "31415926535897932384626433832795028841971693993751",
    "27182818284590452353602874713526624977572470936999",
    "14142135623730950488016887242096980785696718753769",
];

/// Rewrite the bare non-finite tokens into sentinel integers.
///
/// `None` means the document holds none of them and goes to `serde_json`
/// unchanged. A token is only rewritten where a value may start — the start of
/// the document or just after `[`, `,` or `:` — and only when it is not
/// followed by a number character, so what CPython rejects still fails:
/// `1NaN`, `[NaNInfinity]`, `[NaN1]`, `[NaN.5]`, `-NaN`, `[Infinityx]` and a
/// token in key position are never rewritten.
fn encode_non_finite(text: &str) -> Option<(String, [String; 3])> {
    if !NON_FINITE_SPELLINGS
        .iter()
        .any(|spelling| text.contains(spelling))
    {
        return None;
    }
    let markers = std::array::from_fn(|index| marker(NON_FINITE_MARKER_ROOTS[index], text));
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(text.len() + 64);
    // Last byte outside a string that was not whitespace.
    let mut previous: Option<u8> = None;
    let mut in_string = false;
    let mut rewritten = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            out.push(byte);
            match byte {
                // Copy the escaped byte too, so an escaped quote cannot close
                // the string and its payload can never match a token.
                b'\\' => {
                    index += 1;
                    if let Some(next) = bytes.get(index) {
                        out.push(*next);
                    }
                }
                b'"' => in_string = false,
                _ => {}
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            previous = Some(b'"');
            out.push(byte);
            index += 1;
            continue;
        }
        let spelling = if byte.is_ascii() {
            NON_FINITE_SPELLINGS
                .iter()
                .position(|spelling| starts_value(previous) && text[index..].starts_with(spelling))
        } else {
            None
        };
        if let Some(found) = spelling {
            let end = index + NON_FINITE_SPELLINGS[found].len();
            // A token that runs straight into number characters is not a value
            // on its own: CPython reads `NaN1`, `NaN.5` and `Infinitye5` as one
            // malformed number. Rewriting those would glue a digit onto the
            // sentinel and parse a different, valid number, so the token is
            // left alone and `serde_json` rejects the document.
            let glued = bytes.get(end).is_some_and(|byte| continues_number(*byte));
            if !glued {
                out.extend_from_slice(markers[found].as_bytes());
                // A number now sits here, so a token glued to its end is not at
                // a value boundary any more.
                previous = Some(b'0');
                rewritten = true;
                index = end;
                continue;
            }
        }
        if !byte.is_ascii_whitespace() {
            previous = Some(byte);
        }
        out.push(byte);
        index += 1;
    }
    if !rewritten {
        return None;
    }
    // Only ASCII integers were inserted, so the result is still valid UTF-8.
    let rewritten = String::from_utf8(out).expect("inserting ASCII keeps UTF-8 valid");
    Some((rewritten, markers))
}

/// Whether a value may begin right after `previous`, outside a string.
fn starts_value(previous: Option<u8>) -> bool {
    matches!(previous, None | Some(b'[' | b',' | b':'))
}

/// Whether `byte` would extend the number a non-finite token starts.
///
/// The token spellings plus these characters are exactly what CPython's number
/// scanner consumes, so `NaN1` or `-Infinitye5` stay one rejected token.
fn continues_number(byte: u8) -> bool {
    byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-')
}

/// Sentinel digits for one spelling: its root, extended until the source text
/// cannot contain it.
fn marker(root: &str, text: &str) -> String {
    let mut marker = String::from(root);
    while text.contains(marker.as_str()) {
        marker.push('0');
    }
    marker
}

/// Turn the sentinel integers back into the non-finite numbers they stand for.
fn decode_non_finite(value: &mut Value, markers: &[String; 3]) {
    match value {
        Value::Number(number) => {
            if let Some(index) = markers
                .iter()
                .position(|marker| number.as_str() == marker.as_str())
            {
                *value = non_finite(NON_FINITE_SPELLINGS[index]);
            }
        }
        Value::Array(items) => {
            for item in items {
                decode_non_finite(item, markers);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                decode_non_finite(item, markers);
            }
        }
        _ => {}
    }
}

/// A number carrying Python's spelling of a non-finite float.
///
/// `arbitrary_precision` numbers are text backed and `Number::from_f64` refuses
/// non-finite values, so the text is set directly. [`write_number`] reaches it
/// through the retained-text fallback, which prints the same spelling.
fn non_finite(spelling: &str) -> Value {
    Value::Number(serde_json::Number::from_string_unchecked(
        spelling.to_owned(),
    ))
}

/// A number carrying CPython's spelling of a non-finite float (`Infinity`,
/// `-Infinity` or `NaN`), for callers outside this module that need the same
/// `arbitrary_precision` representation [`loads_cpython`] produces.
pub fn non_finite_number(spelling: &str) -> Value {
    non_finite(spelling)
}

/// Python's default separators depend on whether output is indented.
fn separators(opts: &DumpOpts) -> (&str, &str) {
    match &opts.separators {
        Some((item, key)) => (item.as_str(), key.as_str()),
        None if opts.indent.is_some() => (",", ": "),
        None => (", ", ": "),
    }
}

fn write_value(
    out: &mut String,
    value: &Value,
    opts: &DumpOpts,
    item_sep: &str,
    key_sep: &str,
    level: usize,
) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => write_number(out, number),
        Value::String(text) => {
            write_string(out, text, opts.ensure_ascii, opts.escape_lone_surrogates)
        }
        Value::Array(items) => write_array(out, items, opts, item_sep, key_sep, level),
        Value::Object(map) => write_object(out, map, opts, item_sep, key_sep, level),
    }
}

fn write_array(
    out: &mut String,
    items: &[Value],
    opts: &DumpOpts,
    item_sep: &str,
    key_sep: &str,
    level: usize,
) {
    if items.is_empty() {
        out.push_str("[]");
        return;
    }
    out.push('[');
    if let Some(indent) = opts.indent {
        let newline_indent = newline_indent(indent, level + 1);
        out.push_str(&newline_indent);
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                out.push_str(item_sep);
                out.push_str(&newline_indent);
            }
            write_value(out, item, opts, item_sep, key_sep, level + 1);
        }
        out.push('\n');
        out.push_str(&" ".repeat(indent * level));
        out.push(']');
    } else {
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                out.push_str(item_sep);
            }
            write_value(out, item, opts, item_sep, key_sep, level);
        }
        out.push(']');
    }
}

fn write_object(
    out: &mut String,
    map: &serde_json::Map<String, Value>,
    opts: &DumpOpts,
    item_sep: &str,
    key_sep: &str,
    level: usize,
) {
    if map.is_empty() {
        out.push_str("{}");
        return;
    }
    let mut keys: Vec<&String> = map.keys().collect();
    if opts.sort_keys {
        // `str` orders by UTF-8 bytes, which is Unicode code point order.
        keys.sort();
    }
    out.push('{');
    if let Some(indent) = opts.indent {
        let newline_indent = newline_indent(indent, level + 1);
        out.push_str(&newline_indent);
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                out.push_str(item_sep);
                out.push_str(&newline_indent);
            }
            write_string(out, key, opts.ensure_ascii, opts.escape_lone_surrogates);
            out.push_str(key_sep);
            let value = map.get(key.as_str()).expect("key from the same map");
            write_value(out, value, opts, item_sep, key_sep, level + 1);
        }
        out.push('\n');
        out.push_str(&" ".repeat(indent * level));
        out.push('}');
    } else {
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                out.push_str(item_sep);
            }
            write_string(out, key, opts.ensure_ascii, opts.escape_lone_surrogates);
            out.push_str(key_sep);
            let value = map.get(key.as_str()).expect("key from the same map");
            write_value(out, value, opts, item_sep, key_sep, level);
        }
        out.push('}');
    }
}

fn newline_indent(indent: usize, level: usize) -> String {
    let mut text = String::with_capacity(indent * level + 1);
    text.push('\n');
    text.push_str(&" ".repeat(indent * level));
    text
}

fn write_number(out: &mut String, number: &serde_json::Number) {
    if let Some(integer) = exact_integer(number.as_str()) {
        out.push_str(&integer);
    } else if let Some(int) = number.as_i64() {
        out.push_str(&int.to_string());
    } else if let Some(uint) = number.as_u64() {
        out.push_str(&uint.to_string());
    } else if let Some(float) = number.as_f64() {
        out.push_str(&format_float(float));
    } else {
        // `arbitrary_precision` keeps out-of-range literals (`1e999`) verbatim
        // and hides them from `as_f64`, so parse the text Python-style.
        let text = number.to_string();
        match text.parse::<f64>() {
            Ok(float) => out.push_str(&format_float(float)),
            Err(_) => out.push_str(&text),
        }
    }
}

/// Exact rendering of a JSON integer literal, or `None` for float literals.
///
/// Python parses integers of any size into `int` and prints them verbatim, so
/// `123456789012345678901234567890` stays exact. Without this, such a number
/// only reaches [`format_float`], which would print `1.2345678901234568e+29`.
///
/// `arbitrary_precision` keeps the source text, so the check is on the text
/// itself: optional `-` then digits, with no `.`, `e` or `E`. Python's `int`
/// normalises the sign of zero and drops leading zeros, so `-0` becomes `0`.
fn exact_integer(text: &str) -> Option<String> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Some(String::from("0"));
    }
    let mut out = String::with_capacity(text.len());
    if text.starts_with('-') {
        out.push('-');
    }
    out.push_str(trimmed);
    Some(out)
}

const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

fn write_string(out: &mut String, text: &str, ensure_ascii: bool, escape_lone_surrogates: bool) {
    out.push('"');
    for letter in text.chars() {
        if escape_lone_surrogates && let Some(unit) = lone_surrogate(letter) {
            // A placeholder from `loads_cpython` keeps CPython's escape in
            // both modes: Python returns the raw unit only with
            // `ensure_ascii=False`, and cannot encode it when it writes.
            push_unicode_escape(out, unit);
            continue;
        }
        match letter {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            control if (control as u32) < 0x20 => push_unicode_escape(out, control as u32),
            wide if ensure_ascii && (wide as u32) > 0x7e => {
                let code = wide as u32;
                if code < 0x1_0000 {
                    push_unicode_escape(out, code);
                } else {
                    let offset = code - 0x1_0000;
                    push_unicode_escape(out, 0xd800 + (offset >> 10));
                    push_unicode_escape(out, 0xdc00 + (offset & 0x3ff));
                }
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

fn push_unicode_escape(out: &mut String, code: u32) {
    out.push_str("\\u");
    for shift in [12, 8, 4, 0] {
        out.push(HEX_DIGITS[((code >> shift) & 0xf) as usize] as char);
    }
}

/// Python's `float.__repr__`: shortest round-trip digits, scientific notation
/// outside decimal exponents `-4..16`, integral values keep a `.0`.
pub fn format_float(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number.is_sign_negative() {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        };
    }
    let negative = number.is_sign_negative();
    let magnitude = number.abs();
    if magnitude == 0.0 {
        return if negative { "-0.0" } else { "0.0" }.to_string();
    }
    let (digits, exponent) = shortest_digits(magnitude);
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if !(-4..16).contains(&exponent) {
        out.push(char::from(digits[0] + b'0'));
        if digits.len() > 1 {
            out.push('.');
            push_digits(&mut out, &digits[1..]);
        }
        push_exponent(&mut out, exponent);
    } else if exponent >= 0 {
        let int_len = exponent as usize + 1;
        if digits.len() <= int_len {
            push_digits(&mut out, &digits);
            for _ in digits.len()..int_len {
                out.push('0');
            }
            out.push_str(".0");
        } else {
            push_digits(&mut out, &digits[..int_len]);
            out.push('.');
            push_digits(&mut out, &digits[int_len..]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exponent - 1) {
            out.push('0');
        }
        push_digits(&mut out, &digits);
    }
    out
}

fn push_digits(out: &mut String, digits: &[u8]) {
    for digit in digits {
        out.push(char::from(*digit + b'0'));
    }
}

/// Shortest round-trip decimal digits of a finite, positive float, plus the
/// decimal exponent `E` of the leading digit (`value = d.ddd * 10^E`).
///
/// This is CPython's `dtoa` mode 0, which is *not* the same as Rust's shortest
/// form: when several decimal strings of the same length round-trip, `dtoa`
/// keeps the truncated one whenever it already sits inside the rounding
/// interval, so `{:e}` disagrees on the last digit for some floats. Precision
/// `p` is the first whose truncation, or its upper neighbour, lies inside the
/// half-ulp interval of the float.
fn shortest_digits(value: f64) -> (Vec<u8>, i32) {
    let bits = value.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074)
    } else {
        ((1u64 << 52) | fraction, biased - 1075)
    };
    // A decimal exactly halfway between two floats rounds to the even one.
    let inclusive = mantissa % 2 == 0;
    // At a power of two the gap below is half the gap above.
    let power_of_two = mantissa == (1u64 << 52) && biased != 0;

    // value = mantissa * 2^exponent = digits * 10^decimal_exponent, exactly.
    let mut integer = Big::from_u64(mantissa);
    let decimal_exponent = if exponent >= 0 {
        integer.mul_pow(2, exponent as u32);
        0
    } else {
        integer.mul_pow(5, exponent.unsigned_abs());
        exponent
    };
    let digits = integer.digits();
    let leading = digits.len() as i32 - 1 + decimal_exponent;

    // Half an ulp in the units used by the stopping tests, where the tail is
    // the digits after the current precision: 2^(exponent-1) * 10^(-decimal_exponent).
    // That is a half-integer when `exponent <= 0`, so the tests scale by 10.
    let (bound, half_unit) = if exponent >= 1 {
        let mut bound = Big::from_u64(1);
        bound.mul_pow(2, (exponent - 1) as u32);
        (bound, 1u32)
    } else {
        // 5^(1-exponent) / 10
        let mut bound = Big::from_u64(5);
        bound.mul_pow(5, exponent.unsigned_abs());
        (bound, 10u32)
    };

    let length = digits.len();
    for precision in 1..=17usize {
        let taken = precision.min(length);
        let mut value = parse_digits(&digits[..taken]);
        if precision > length {
            value *= 10u128.pow((precision - length) as u32);
        }
        let tail = &digits[taken..];
        let tail_digits = Big::from_digits(tail);
        let tail_scale = powers_of_ten(tail.len());

        // `tail` is the fraction after the truncation, in units of 10^-len(tail);
        // both comparisons below are against the same bound.
        let low_multiplier = half_unit * if power_of_two { 2 } else { 1 };
        let low = match compare_scaled(&tail_digits, low_multiplier, &bound) {
            Ordering::Less => true,
            Ordering::Equal => inclusive,
            Ordering::Greater => false,
        };
        let mut complement = tail_scale.clone();
        complement.sub(&tail_digits);
        let high = match compare_scaled(&complement, half_unit, &bound) {
            Ordering::Less => true,
            Ordering::Equal => inclusive,
            Ordering::Greater => false,
        };
        if !low && !high {
            continue;
        }
        let round_up = if low && high {
            let mut twice = tail_digits.clone();
            twice.mul_small(2);
            match twice.cmp(&tail_scale) {
                Ordering::Less => false,
                Ordering::Greater => true,
                Ordering::Equal => value % 2 == 1,
            }
        } else {
            high
        };
        if round_up {
            value += 1;
        }
        let mut rendered = value.to_string();
        let mut exponent_out = leading;
        if rendered.len() > precision {
            // 999 -> 1000: one more digit, so the leading exponent moves up.
            rendered.truncate(1);
            exponent_out += 1;
        }
        let digit_values = rendered.bytes().map(|byte| byte - b'0').collect();
        return (digit_values, exponent_out);
    }
    (digits, leading)
}

fn parse_digits(digits: &[u8]) -> u128 {
    digits
        .iter()
        .fold(0u128, |value, digit| value * 10 + u128::from(*digit))
}

fn powers_of_ten(power: usize) -> Big {
    let mut value = Big::from_u64(1);
    value.mul_pow(10, power as u32);
    value
}

/// Compare `value * factor` with `bound`.
fn compare_scaled(value: &Big, factor: u32, bound: &Big) -> Ordering {
    let mut value = value.clone();
    value.mul_small(factor);
    value.cmp(bound)
}

/// Base-10^9 unsigned integer: exact decimal arithmetic for [`shortest_digits`].
///
/// Floats need at most 767 significant digits, so a handful of limbs is enough;
/// only multiplication by small factors, subtraction and comparison are needed.
#[derive(Clone, PartialEq, Eq)]
struct Big {
    /// Little-endian base-10^9 limbs, with no trailing zero limb.
    limbs: Vec<u32>,
}

const BIG_BASE: u64 = 1_000_000_000;

impl Big {
    fn from_u64(value: u64) -> Self {
        let mut limbs = Vec::new();
        let mut rest = value;
        while rest > 0 {
            limbs.push((rest % BIG_BASE) as u32);
            rest /= BIG_BASE;
        }
        Self { limbs }
    }

    fn from_digits(digits: &[u8]) -> Self {
        let mut limbs = Vec::new();
        let mut chunk = 0u64;
        let mut width = 0u32;
        for digit in digits.iter().rev() {
            chunk += u64::from(*digit) * 10u64.pow(width);
            width += 1;
            if width == 9 {
                limbs.push(chunk as u32);
                chunk = 0;
                width = 0;
            }
        }
        if width > 0 {
            limbs.push(chunk as u32);
        }
        let mut value = Self { limbs };
        value.normalize();
        value
    }

    fn digits(&self) -> Vec<u8> {
        let mut digits = Vec::new();
        if let Some((last, rest)) = self.limbs.split_last() {
            digits.extend(last.to_string().bytes().map(|byte| byte - b'0'));
            for limb in rest.iter().rev() {
                digits.extend(format!("{limb:09}").bytes().map(|byte| byte - b'0'));
            }
        }
        digits
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    fn mul_small(&mut self, factor: u32) {
        if self.limbs.is_empty() || factor == 1 {
            return;
        }
        let mut carry = 0u64;
        for limb in &mut self.limbs {
            let product = u64::from(*limb) * u64::from(factor) + carry;
            *limb = (product % BIG_BASE) as u32;
            carry = product / BIG_BASE;
        }
        while carry > 0 {
            self.limbs.push((carry % BIG_BASE) as u32);
            carry /= BIG_BASE;
        }
    }

    fn mul_pow(&mut self, base: u32, times: u32) {
        for _ in 0..times {
            self.mul_small(base);
        }
    }

    fn cmp(&self, other: &Self) -> Ordering {
        if self.limbs.len() != other.limbs.len() {
            return self.limbs.len().cmp(&other.limbs.len());
        }
        for (left, right) in self.limbs.iter().rev().zip(other.limbs.iter().rev()) {
            match left.cmp(right) {
                Ordering::Equal => {}
                other => return other,
            }
        }
        Ordering::Equal
    }

    /// `self -= other`; `other` must not be larger than `self`.
    fn sub(&mut self, other: &Self) {
        let mut borrow = 0i64;
        for (index, limb) in self.limbs.iter_mut().enumerate() {
            let subtrahend = other.limbs.get(index).copied().unwrap_or(0) as i64;
            let mut difference = i64::from(*limb) - subtrahend - borrow;
            if difference < 0 {
                difference += BIG_BASE as i64;
                borrow = 1;
            } else {
                borrow = 0;
            }
            *limb = difference as u32;
        }
        self.normalize();
    }
}

fn push_exponent(out: &mut String, exponent: i32) {
    out.push('e');
    out.push(if exponent < 0 { '-' } else { '+' });
    let magnitude = exponent.unsigned_abs();
    if magnitude < 10 {
        out.push('0');
    }
    out.push_str(&magnitude.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float(value: f64) -> String {
        format_float(value)
    }

    fn string(text: &str, ensure_ascii: bool) -> String {
        let mut out = String::new();
        write_string(&mut out, text, ensure_ascii, false);
        out
    }

    #[test]
    fn floats_match_python_repr() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (100.0, "100.0"),
            (-2.5, "-2.5"),
            (0.1, "0.1"),
            (1e-4, "0.0001"),
            (1e-5, "1e-05"),
            (std::f64::consts::PI, "3.141592653589793"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (123456789012345678.0, "1.2345678901234568e+17"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (2.2250738585072014e-308, "2.2250738585072014e-308"),
            (1e100, "1e+100"),
            (1.2345678901234e-7, "1.2345678901234e-07"),
        ];
        for (value, expected) in cases {
            assert_eq!(&float(*value), expected, "float {value:?}");
        }
    }

    #[test]
    fn strings_escape_like_python() {
        assert_eq!(string("plain", true), "\"plain\"");
        assert_eq!(string("a\"b\\c", true), "\"a\\\"b\\\\c\"");
        assert_eq!(string("\n\r\t\u{08}\u{0c}", true), "\"\\n\\r\\t\\b\\f\"");
        assert_eq!(string("a\u{1}b", true), "\"a\\u0001b\"");
        assert_eq!(string("\u{7f}", true), "\"\\u007f\"");
        assert_eq!(string("\u{7f}", false), "\"\u{7f}\"");
        assert_eq!(string("é", true), "\"\\u00e9\"");
        assert_eq!(string("é", false), "\"é\"");
        assert_eq!(string("中", true), "\"\\u4e2d\"");
        assert_eq!(string("😀", true), "\"\\ud83d\\ude00\"");
        assert_eq!(string("😀", false), "\"😀\"");
        assert_eq!(string("~ <>&", true), "\"~ <>&\"");
        assert_eq!(string("\u{2028}\u{2029}", true), "\"\\u2028\\u2029\"");
    }

    #[test]
    fn integral_floats_keep_a_dot() {
        let value = loads("[1.0, 1e15, -0.0]").expect("valid JSON");
        assert_eq!(
            dumps(&value, &DumpOpts::default()),
            "[1.0, 1000000000000000.0, -0.0]"
        );
    }

    #[test]
    fn out_of_range_integers_print_exactly() {
        // Python ints are unbounded, so `json.dumps` repeats the digits as-is.
        let text = "[123456789012345678901234567890, 18446744073709551616, \
                    -123456789012345678901234567890, -0]";
        assert_eq!(
            dumps(&loads(text).expect("valid JSON"), &DumpOpts::default()),
            "[123456789012345678901234567890, 18446744073709551616, \
             -123456789012345678901234567890, 0]"
        );
        assert_eq!(exact_integer("-0").as_deref(), Some("0"));
        assert_eq!(exact_integer("007").as_deref(), Some("7"));
        assert_eq!(exact_integer("1.0"), None);
        assert_eq!(exact_integer("1e999"), None);
        assert_eq!(exact_integer("-1E+2"), None);
    }

    #[test]
    fn nan_and_infinity_fall_back_to_python_spelling() {
        assert_eq!(float(f64::NAN), "NaN");
        assert_eq!(float(f64::INFINITY), "Infinity");
        assert_eq!(float(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn non_finite_tokens_round_trip_like_cpython() {
        let cases: &[(&str, &str)] = &[
            ("[NaN, Infinity, -Infinity]", "[NaN, Infinity, -Infinity]"),
            (
                r#"{"a": NaN, "s": "NaN Infinity"}"#,
                r#"{"a": NaN, "s": "NaN Infinity"}"#,
            ),
            ("[1e999, -1e999]", "[Infinity, -Infinity]"),
            ("NaN", "NaN"),
            (
                r#"[{"k": -Infinity}, [NaN]]"#,
                r#"[{"k": -Infinity}, [NaN]]"#,
            ),
        ];
        for (text, expected) in cases {
            let value = loads(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(dumps(&value, &DumpOpts::default()), *expected, "{text}");
        }
        // A dumped infinity parses back to the same infinity.
        let rendered = dumps(
            &loads("[1e999, -1e999]").expect("valid JSON"),
            &DumpOpts::default(),
        );
        assert_eq!(rendered, "[Infinity, -Infinity]");
        assert_eq!(
            dumps(
                &loads(&rendered).expect("infinities reload"),
                &DumpOpts::default()
            ),
            rendered
        );
    }

    #[test]
    fn loads_keeps_the_spellings_cpython_rejects() {
        for text in [
            "[nan]",
            "[inf]",
            "[+Infinity]",
            "[-NaN]",
            "[1NaN]",
            "[InfinityInfinity]",
            "[Infinityx]",
            "NaN NaN",
            "[NaN",
            "{NaN: 1}",
            // A token glued to number characters is one malformed number to
            // CPython, never a value followed by another number.
            "[Infinity1]",
            "[NaN0]",
            "[-Infinity2]",
            "NaN1",
            "[NaN.5]",
            "[NaNe5]",
            "[Infinity.0e3]",
            "[NaN-1]",
            "[Infinity+1]",
            "[NaN 1]",
        ] {
            assert!(loads(text).is_err(), "{text} must be rejected");
        }
        // Quotes keep the tokens inert: they stay strings.
        let value = loads(r#"["NaN", "Infinity", "-Infinity"]"#).expect("valid JSON");
        assert_eq!(
            dumps(&value, &DumpOpts::default()),
            r#"["NaN", "Infinity", "-Infinity"]"#
        );
    }

    #[test]
    fn plane_15_and_16_characters_are_not_surrogate_escapes() {
        // U+F0000 is the first `loads_cpython` placeholder, but a real
        // character must stay a character: CPython dumps it as the surrogate
        // pair with `ensure_ascii`, and writes it raw otherwise.
        let text = "\u{f0000}\u{f07ff}";
        let value = Value::String(text.to_string());
        assert_eq!(
            dumps(&value, &DumpOpts::default()),
            r#""\udb80\udc00\udb81\udfff""#
        );
        assert_eq!(
            dumps(
                &value,
                &DumpOpts {
                    ensure_ascii: false,
                    ..DumpOpts::default()
                }
            ),
            format!("\"{text}\"")
        );
    }

    #[test]
    fn lone_surrogate_escapes_are_rejected() {
        // CPython keeps an unpaired surrogate in its `str`; a Rust `String`
        // cannot, so `loads` fails loudly instead of dropping it.
        assert!(loads(r#"["\ud800"]"#).is_err());
        assert!(loads(r#"["\udc00"]"#).is_err());
        assert!(loads(r#"["\ud800x"]"#).is_err());
        // A real pair still decodes.
        assert_eq!(
            dumps(
                &loads(r#"["\ud83d\ude00"]"#).expect("valid JSON"),
                &DumpOpts::default()
            ),
            r#"["\ud83d\ude00"]"#
        );
    }

    #[test]
    fn lone_surrogates_round_trip_and_refuse_to_encode() {
        // The CPython reader keeps what CPython keeps; only `encode_utf8`
        // fails, exactly where CPython's own write fails.
        let value = loads_cpython(r#""ab\ud800cd""#).expect("CPython accepts it");
        assert_eq!(
            dumps(
                &value,
                &DumpOpts {
                    escape_lone_surrogates: true,
                    ..DumpOpts::default()
                }
            ),
            r#""ab\ud800cd""#,
            "dumps writes the escape back"
        );
        let Value::String(text) = value else {
            panic!("a string");
        };
        assert_eq!(
            encode_utf8(&text),
            Err(
                "'utf-8' codec can't encode character '\\ud800' in position 2: surrogates not allowed"
                    .to_string()
            )
        );
        assert_eq!(encode_utf8("ab😀cd"), Ok("ab😀cd".to_string()));
        // A real pair decodes to one character and encodes fine.
        let pair = loads_cpython(r#""\ud83d\ude00""#).expect("valid JSON");
        let Value::String(emoji) = pair else {
            panic!("a string");
        };
        assert_eq!(emoji, "😀");
        assert_eq!(encode_utf8(&emoji), Ok(emoji));
    }

    #[test]
    fn the_cpython_reader_reports_a_bom_and_an_over_long_integer() {
        assert_eq!(
            loads_cpython("\u{feff}{}"),
            Err(
                "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)"
                    .to_string()
            )
        );
        let huge = format!("[1{}]", "0".repeat(4300));
        assert_eq!(
            loads_cpython(&huge),
            Err(
                "Exceeds the limit (4300 digits) for integer string conversion: value has 4301 digits; use sys.set_int_max_str_digits() to increase the limit"
                    .to_string()
            )
        );
        assert!(loads_cpython(&format!("[1{}]", "0".repeat(4299))).is_ok());
        // Floats are not integers and carry no digit limit.
        assert!(loads_cpython(&format!("[1.{}]", "0".repeat(5000))).is_ok());
    }

    #[test]
    fn deep_nesting_is_rejected() {
        // CPython parses deeper documents; `serde_json` stops at 128 levels.
        let ok = format!("{}{}", "[".repeat(127), "]".repeat(127));
        assert!(loads(&ok).is_ok());
        let too_deep = format!("{}{}", "[".repeat(128), "]".repeat(128));
        assert!(loads(&too_deep).is_err());
        let objects = format!("{}{}{}", r#"{"a":"#.repeat(129), "1", "}".repeat(129));
        assert!(loads(&objects).is_err());
    }
}
