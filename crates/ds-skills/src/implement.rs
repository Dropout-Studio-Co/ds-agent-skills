//! Port of `skills/ds-dev-protocol/scripts/implement_lib.py`.
//!
//! Helpers for `scripts/implement.sh`: the plan lookup, the brief builder, the
//! OpenCode export classifier, the delimiter-leak scan, the process reaper and
//! the outcome checks of one implementer round. Every row goes to
//! `EVID/impl.log` in the Python helper's key order, and the ordered implementer
//! routes, model, effort and cost cap come only from `routing.json` through
//! [`crate::routing`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Map, Number, Value};

use crate::pyjson::{self, DumpOpts};
use crate::pytext;
use crate::routing;

/// Log field order, exactly as `FIELDS` in the Python helper.
const FIELDS: [&str; 14] = [
    "step",
    "round",
    "plan_sha256",
    "tier",
    "route",
    "model",
    "effort",
    "status",
    "reason",
    "session_id",
    "files",
    "input_tokens",
    "output_tokens",
    "cost_usd",
];

/// Lockfiles a round may never touch.
const LOCKS: [&str; 9] = [
    "bun.lock",
    "bun.lockb",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "Cargo.lock",
    "poetry.lock",
    "uv.lock",
    "go.sum",
];

/// Dependency sections whose new entries fail the round.
const DEP_SECTIONS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];

/// Python's `float(text)`, `None` where it would raise.
///
/// `float()` strips Unicode `White_Space` (which is [`char::is_whitespace`], not
/// `str.isspace`: `\x1c`-`\x1f` are rejected), takes a sign, reads
/// `inf`/`infinity`/`nan` in any case, and allows an underscore between two
/// digits. A value it cannot read must stay a parse failure at the call site:
/// folding it to `0.0` here would let a cost of `"7_0"` pass the cap.
fn num_text(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let mut cleaned = String::with_capacity(trimmed.len());
    let mut previous_digit = false;
    let mut letters = trimmed.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == '_' {
            if !previous_digit || !letters.peek().is_some_and(char::is_ascii_digit) {
                return None;
            }
            previous_digit = false;
            continue;
        }
        previous_digit = letter.is_ascii_digit();
        cleaned.push(letter);
    }
    cleaned.parse::<f64>().ok()
}

/// Python's `float(x or 0)`: [`num_text`] with `0.0` for anything it rejects,
/// which is what the Python `num()` wrapper does.
fn num_value(value: Option<&Value>) -> f64 {
    match value {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(number)) => number
            .as_f64()
            .unwrap_or_else(|| number.as_str().parse().unwrap_or(0.0)),
        Some(Value::String(text)) => num_text(text).unwrap_or(0.0),
        Some(_) => 0.0,
    }
}

/// Python's `int()` for a computed float: truncation toward zero, `None` where
/// CPython raises (`ValueError` for NaN, `OverflowError` for an infinity).
fn integer(value: f64) -> Option<i64> {
    if !value.is_finite() || value.abs() > 9.2e18 {
        return None;
    }
    Some(value.trunc() as i64)
}

/// A JSON number that dumps exactly like a Python float, including `NaN` and
/// `Infinity`.
fn number_value(value: f64) -> Value {
    if let Some(number) = Number::from_f64(value) {
        return Value::Number(number);
    }
    let text = if value.is_nan() {
        "NaN"
    } else if value.is_sign_negative() {
        "-1e999"
    } else {
        "1e999"
    };
    Value::Number(Number::from_string_unchecked(text.to_string()))
}

/// `" ".join(str(value).split())[:300]`.
fn one(value: &str) -> String {
    let collapsed = pytext::py_split(value).join(" ");
    collapsed.chars().take(300).collect()
}

/// Sanitize an error summary for TSV output: collapse whitespace (removing tabs/newlines)
/// and cap at 240 characters.
fn sanitize_error(value: &str) -> String {
    let collapsed = pytext::py_split(value).join(" ");
    collapsed.chars().take(240).collect()
}

/// Extract `<type>: <message>` from a structured error object (and optional event message).
fn format_error_parts(
    err: Option<&Map<String, Value>>,
    fallback_msg: Option<&str>,
) -> Option<String> {
    let kind = err
        .and_then(|map| {
            map.get("type")
                .or_else(|| map.get("name"))
                .and_then(Value::as_str)
        })
        .filter(|text| !pytext::py_strip(text).is_empty());
    let msg = err
        .and_then(|map| {
            map.get("message").and_then(Value::as_str).or_else(|| {
                map.get("data")
                    .and_then(Value::as_object)
                    .and_then(|data| data.get("message"))
                    .and_then(Value::as_str)
            })
        })
        .or(fallback_msg)
        .filter(|text| !pytext::py_strip(text).is_empty());
    let raw = match (kind, msg) {
        (Some(k), Some(m)) => format!("{k}: {m}"),
        (Some(k), None) => k.to_string(),
        (None, Some(m)) => m.to_string(),
        (None, None) => return None,
    };
    let clean = sanitize_error(&raw);
    (!clean.is_empty()).then_some(clean)
}

/// Extract a sanitized error string from an OpenCode `type == "error"` event.
fn extract_event_error(event: &Value) -> Option<String> {
    let err = event.get("error").and_then(Value::as_object);
    let fallback_msg = event.get("message").and_then(Value::as_str);
    format_error_parts(err, fallback_msg)
}

/// `[json.loads(line) for line in ...]`, blank lines skipped, `None` per bad
/// line.
///
/// `Err` is a log that exists but cannot be read: Python's `open(...)` raises
/// there, so the caller exits 1 instead of reading an empty log.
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

fn sha(path: &Path) -> String {
    pytext::sha256_file(path)
}

/// `basename(str(row.get("file") or "-"))`.
fn file_name_of(row: &Value) -> String {
    let name = match row.get("file") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(value) if value.is_truthy() => pytext::py_str(value),
        _ => "-".to_string(),
    };
    pytext::basename(Path::new(&name))
}

trait Truthy {
    fn is_truthy(&self) -> bool;
}

impl Truthy for Value {
    fn is_truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(flag) => *flag,
            Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
            Value::String(text) => !text.is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Object(map) => !map.is_empty(),
        }
    }
}

/// `plan(path)`: the plan's `structured_output` object, `{}` on a shape
/// mismatch.
///
/// `o.get("structured_output", o)` in Python replaces the whole document with
/// whatever that key holds, so a `null` (or list, or string) `structured_output`
/// is `{}` and never falls back to the outer object.
fn plan_document(path: &Path) -> Option<Value> {
    let document = pytext::loads(&pytext::read_text(path)?)?;
    Some(plan_shape(document))
}

/// `plan(path)`'s shape rule: `structured_output` when the key is present,
/// `{}` when that value (or the document) is not an object.
fn plan_shape(document: Value) -> Value {
    let inner = match document.get("structured_output") {
        Some(value) => value.clone(),
        None => document,
    };
    if inner.is_object() {
        inner
    } else {
        Value::Object(Map::new())
    }
}

/// `plan(path)` where Python's `open()`/`json.load()` raise: a plan file that
/// cannot be read or parsed is exit 1, never an empty plan the brief or the
/// scope check would then trust.
fn plan_required(path: &Path) -> Result<Value, String> {
    let text = match pytext::read_existing(path)? {
        Some(text) => text,
        None => return Err(format!("cannot read {}: no such file", path.display())),
    };
    let Some(document) = pytext::loads(&text) else {
        return Err(format!("cannot parse {} as JSON", path.display()));
    };
    Ok(plan_shape(document))
}

/// A validated Low-tier conductor brief: `EVID/brief-low.json` standing in for
/// the Planner plan row only on Low tier.
pub(crate) struct LowBrief {
    pub path: PathBuf,
    pub sha256: String,
    pub ts: i64,
}

const LOW_BRIEF_KEYS: [&str; 3] = ["structured_output", "facts_sha256", "ts"];
const PLAN_REQUIRED_KEYS: [&str; 8] = [
    "gate",
    "tier",
    "acceptance_criteria",
    "design",
    "files",
    "tests",
    "risks",
    "rollback",
];
const PLAN_OPTIONAL_KEYS: [&str; 1] = ["open_questions"];

fn non_empty_text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !pytext::py_strip(text).is_empty())
}

/// Validate `EVID/brief-low.json` fail-closed. `require_facts_match` also binds
/// `EVID/facts.md` to `facts_sha256` (the premerge low-tier path); the
/// raised-from-Low path checks the brief before the raise without requiring
/// today's facts digest to still match.
pub(crate) fn validate_low_brief(
    evid: &Path,
    require_facts_match: bool,
) -> Result<LowBrief, String> {
    let path = evid.join("brief-low.json");
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > 65536 {
        return Err(format!("{} is larger than 65536 bytes", path.display()));
    }
    let bytes =
        fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let text = String::from_utf8(bytes.clone())
        .map_err(|_| format!("{} is not valid UTF-8", path.display()))?;
    let Some(Value::Object(document)) = pytext::loads(&text) else {
        return Err(format!("{} is not a JSON object", path.display()));
    };
    if document.len() != LOW_BRIEF_KEYS.len()
        || !LOW_BRIEF_KEYS.iter().all(|key| document.contains_key(*key))
    {
        return Err(format!(
            "{} must have exactly the keys structured_output, facts_sha256 and ts",
            path.display()
        ));
    }
    let facts_sha256 = document
        .get("facts_sha256")
        .and_then(Value::as_str)
        .filter(|text| {
            text.len() == 64
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(|| {
            "brief-low.json facts_sha256 is not 64 lowercase hex characters".to_string()
        })?
        .to_string();
    let ts = document
        .get("ts")
        .and_then(Value::as_str)
        .and_then(pytext::parse_timestamp)
        .ok_or_else(|| "brief-low.json ts is not a valid timestamp".to_string())?;
    let Some(Value::Object(plan)) = document.get("structured_output") else {
        return Err("brief-low.json structured_output is not a JSON object".to_string());
    };
    if plan.keys().any(|key| {
        !PLAN_REQUIRED_KEYS.contains(&key.as_str()) && !PLAN_OPTIONAL_KEYS.contains(&key.as_str())
    }) {
        return Err("brief-low.json structured_output has an unknown key".to_string());
    }
    if PLAN_REQUIRED_KEYS
        .iter()
        .any(|key| !plan.contains_key(*key))
    {
        return Err("brief-low.json structured_output is missing a required key".to_string());
    }
    if plan.get("gate").and_then(Value::as_str) != Some("plan") {
        return Err("brief-low.json gate is not plan".to_string());
    }
    if plan.get("tier").and_then(Value::as_str) != Some("low") {
        return Err("brief-low.json tier is not low".to_string());
    }
    if non_empty_text(plan.get("design")).is_none()
        || non_empty_text(plan.get("rollback")).is_none()
    {
        return Err("brief-low.json design and rollback must be non-empty strings".to_string());
    }
    let string_list =
        |field: &str, allow_empty: bool, non_empty_items: bool| -> Result<Vec<String>, String> {
            let Some(Value::Array(items)) = plan.get(field) else {
                return Err(format!("brief-low.json {field} is not an array"));
            };
            if !allow_empty && items.is_empty() {
                return Err(format!("brief-low.json {field} must not be empty"));
            }
            let mut out = Vec::new();
            for item in items {
                let text = if non_empty_items {
                    non_empty_text(Some(item))
                } else {
                    item.as_str()
                };
                let Some(text) = text else {
                    return Err(if non_empty_items {
                        format!("brief-low.json {field} must contain non-empty strings")
                    } else {
                        format!("brief-low.json {field} must contain strings")
                    });
                };
                out.push(text.to_string());
            }
            Ok(out)
        };
    string_list("acceptance_criteria", false, true)?;
    string_list("tests", true, false)?;
    string_list("risks", true, false)?;
    let files = string_list("files", false, true)?;
    if let Some(open_questions) = plan.get("open_questions") {
        let Some(items) = open_questions.as_array() else {
            return Err("brief-low.json open_questions is not an array".to_string());
        };
        if !items.is_empty() {
            return Err("brief-low.json open_questions must be empty".to_string());
        }
    }
    for raw in &files {
        let mut path = raw.as_str();
        while let Some(rest) = path.strip_prefix("./") {
            path = rest;
        }
        if path.is_empty() {
            return Err("brief-low.json has an empty file path".to_string());
        }
        if is_agent_config(path) {
            return Err(format!(
                "brief-low.json files entry {raw:?} is agent config"
            ));
        }
        if is_lockfile(path) {
            return Err(format!("brief-low.json files entry {raw:?} is a lockfile"));
        }
        if path.to_ascii_lowercase().starts_with(".github/") {
            return Err(format!(
                "brief-low.json files entry {raw:?} is under .github/"
            ));
        }
    }
    if require_facts_match {
        let facts = evid.join("facts.md");
        let facts_meta = match fs::symlink_metadata(&facts) {
            Ok(meta) => meta,
            Err(error) => return Err(format!("cannot read {}: {error}", facts.display())),
        };
        if facts_meta.file_type().is_symlink() || !facts_meta.file_type().is_file() {
            return Err(format!("{} is not a regular file", facts.display()));
        }
        if facts_meta.len() == 0 {
            return Err(format!("{} is empty", facts.display()));
        }
        if pytext::sha256_file(&facts) != facts_sha256 {
            return Err("facts.md does not match brief-low.json facts_sha256".to_string());
        }
    }
    let brief = LowBrief {
        path,
        sha256: crate::task_protocol::sha256_hex(&bytes),
        ts,
    };
    Ok(brief)
}

// ---------------------------------------------------------------------------
// impl.log row
// ---------------------------------------------------------------------------

/// One `impl.log` row, before the Python conversions.
#[derive(Debug, Default)]
struct RowFields {
    step: String,
    round: String,
    plan_sha256: String,
    tier: String,
    route: String,
    model: String,
    effort: String,
    status: String,
    reason: String,
    session_id: String,
    files: Vec<Value>,
    input_tokens: String,
    output_tokens: String,
    cost_usd: String,
    account: Option<String>,
    provenance_mode: Option<String>,
    parent_thread_id: Option<String>,
}

impl RowFields {
    fn set(&mut self, key: &str, value: String) {
        match key {
            "step" => self.step = value,
            "round" => self.round = value,
            "plan_sha256" => self.plan_sha256 = value,
            "tier" => self.tier = value,
            "route" => self.route = value,
            "model" => self.model = value,
            "effort" => self.effort = value,
            "status" => self.status = value,
            "reason" => self.reason = value,
            "session_id" => self.session_id = value,
            "input_tokens" => self.input_tokens = value,
            "output_tokens" => self.output_tokens = value,
            "cost_usd" => self.cost_usd = value,
            _ => {}
        }
    }
}

/// Write one `impl.log` row with the Python helper's key order.
///
/// `round`, `input_tokens` and `output_tokens` go through `int(num(...))` like
/// the Python helper, so a value `int()` cannot take (`inf`, `nan`) fails the
/// command instead of being logged as a number it never was. A row that cannot
/// be appended fails the command too: Python's `open(...).write(...)` raises, and
/// a round whose audit row was silently dropped must not report `done`.
fn log_row(
    evid: &Path,
    fields: &RowFields,
    implementer: &routing::Implementer,
) -> Result<(), String> {
    let round = integer(num_value(Some(&Value::String(fields.round.clone()))))
        .ok_or("round is not a whole number")?;
    let input = integer(num_value(Some(&Value::String(fields.input_tokens.clone()))))
        .ok_or("input_tokens is not a whole number")?;
    let output = integer(num_value(Some(&Value::String(
        fields.output_tokens.clone(),
    ))))
    .ok_or("output_tokens is not a whole number")?;
    let cost = num_value(Some(&Value::String(fields.cost_usd.clone())));
    let mut row = Map::new();
    row.insert("ts".into(), Value::String(pytext::now()));
    row.insert("step".into(), Value::String(fields.step.clone()));
    row.insert("round".into(), Value::from(round));
    row.insert(
        "plan_sha256".into(),
        Value::String(fields.plan_sha256.clone()),
    );
    row.insert("tier".into(), Value::String(fields.tier.clone()));
    row.insert("route".into(), Value::String(fields.route.clone()));
    row.insert("model".into(), Value::String(fields.model.clone()));
    row.insert("effort".into(), Value::String(fields.effort.clone()));
    row.insert("status".into(), Value::String(fields.status.clone()));
    row.insert("reason".into(), Value::String(fields.reason.clone()));
    row.insert(
        "session_id".into(),
        Value::String(fields.session_id.clone()),
    );
    row.insert("files".into(), Value::Array(fields.files.clone()));
    row.insert("input_tokens".into(), Value::from(input));
    row.insert("output_tokens".into(), Value::from(output));
    row.insert("cost_usd".into(), number_value(cost));
    row.insert(
        "provider".into(),
        Value::String(implementer.provider.clone()),
    );
    row.insert(
        "driver_kind".into(),
        Value::String(implementer.driver_kind.clone()),
    );
    row.insert(
        "account".into(),
        Value::String(
            fields
                .account
                .clone()
                .unwrap_or_else(|| implementer.driver_kind.clone()),
        ),
    );
    if let Some(mode) = &fields.provenance_mode {
        row.insert("provenance_mode".into(), Value::String(mode.clone()));
    }
    if let Some(parent) = &fields.parent_thread_id {
        row.insert("parent_thread_id".into(), Value::String(parent.clone()));
    }
    let rendered = pyjson::dumps(&Value::Object(row), &DumpOpts::default());
    let log = evid.join("impl.log");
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

fn setup_row(fields: &mut RowFields, values: &[String]) {
    for (index, key) in FIELDS.iter().filter(|key| **key != "files").enumerate() {
        fields.set(key, values.get(index).cloned().unwrap_or_default());
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn check(implementers: &[routing::Implementer], evid: &Path) -> u8 {
    let mut bad: Vec<String> = Vec::new();
    if implementers.is_empty() {
        println!("no implementer routes are configured");
        return 1;
    }
    // Python raises out of `rows()` here, so an unreadable log is exit 1, never
    // an empty log that reports "routes ok".
    let rows = match rows(&evid.join("impl.log")) {
        Ok(rows) => rows,
        Err(problem) => {
            eprintln!("implement_lib.py: {problem}");
            return 1;
        }
    };
    let round_of = |row: &Value| -> i64 {
        match row.get("round") {
            Some(Value::Number(number)) => number
                .as_i64()
                .or_else(|| {
                    number
                        .as_f64()
                        .filter(|value| value.fract() == 0.0)
                        .map(|value| value as i64)
                })
                .unwrap_or(0),
            _ => 0,
        }
    };
    let mut unavailable: BTreeMap<(String, i64, String), BTreeSet<usize>> = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let number = index + 1;
        let Some(row) = row.as_ref().filter(|row| row.is_object()) else {
            bad.push(format!("impl.log line {number}: not JSON"));
            continue;
        };
        let route = row.get("route");
        let status = row.get("status");
        let empty_start = match route {
            None | Some(Value::Null) => true,
            Some(Value::String(text)) => text.is_empty(),
            _ => false,
        };
        if status
            .and_then(Value::as_str)
            .is_some_and(|text| text == "start" || text == "discarded")
            && empty_start
        {
            unavailable.clear();
            continue;
        }
        let route_name = route.and_then(Value::as_str);
        let Some((tier_idx, implementer)) = implementers
            .iter()
            .enumerate()
            .find(|(_, candidate)| route_name == Some(candidate.route.as_str()))
        else {
            bad.push(format!(
                "impl.log line {number}: route {} is not a configured implementer route",
                pytext::py_repr(route.unwrap_or(&Value::Null))
            ));
            continue;
        };
        let mut valid = true;
        if row.get("model").and_then(Value::as_str) != Some(implementer.model.as_str())
            || row.get("effort").and_then(Value::as_str) != Some(implementer.effort.as_str())
        {
            bad.push(format!(
                "impl.log line {number}: {} row is not {} {}",
                implementer.route, implementer.model, implementer.effort
            ));
            valid = false;
        }
        let maximum = implementer.max_cost_usd.as_f64().unwrap_or(0.0);
        let cost = num_value(row.get("cost_usd"));
        if !cost.is_finite() || cost > maximum || cost < 0.0 {
            bad.push(format!(
                "impl.log line {number}: cost_usd {} is outside 0..{}",
                pytext::py_str(row.get("cost_usd").unwrap_or(&Value::Null)),
                pytext::py_str(&implementer.max_cost_usd)
            ));
            valid = false;
        }
        if !implementer.option_key.is_empty() {
            if let Some(dk) = row.get("driver_kind")
                && dk.as_str() != Some(implementer.driver_kind.as_str())
            {
                bad.push(format!(
                    "impl.log line {number}: {} driver_kind mismatch",
                    implementer.route
                ));
                valid = false;
            }
            if row.get("provenance_mode").and_then(Value::as_str) != Some("t3-verified") {
                bad.push(format!(
                    "impl.log line {number}: {} row requires provenance_mode t3-verified",
                    implementer.route
                ));
                valid = false;
            }
            let acct = row.get("account").and_then(Value::as_str).unwrap_or("");
            if acct.is_empty()
                || acct == "-"
                || acct
                    .chars()
                    .any(|letter| pytext::py_isspace(letter) || (letter as u32) < 32)
            {
                bad.push(format!(
                    "impl.log line {number}: {} row needs a live account providerInstanceId",
                    implementer.route
                ));
                valid = false;
            }
            let sid = row.get("session_id").and_then(Value::as_str).unwrap_or("");
            let parent = row
                .get("parent_thread_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if sid.is_empty() || sid == "-" || parent.is_empty() || sid == parent {
                bad.push(format!(
                    "impl.log line {number}: {} row needs distinct non-empty session_id and parent_thread_id",
                    implementer.route
                ));
                valid = false;
            }
        }
        let key = (
            row.get("step")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            round_of(row),
            row.get("plan_sha256")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
        let justified = tier_idx == 0
            || (0..tier_idx).all(|earlier| {
                unavailable
                    .get(&key)
                    .is_some_and(|tiers| tiers.contains(&earlier))
            });
        if !justified {
            bad.push(format!(
                "impl.log line {number}: {} fallback row needs every earlier tier to have logged a valid unavailable row in the same (step, round, plan_sha256)",
                implementer.route
            ));
        }
        if valid && justified && status.and_then(Value::as_str) == Some("unavailable") {
            unavailable.entry(key).or_default().insert(tier_idx);
        }
    }
    if bad.is_empty() {
        println!("impl.log routes ok");
        0
    } else {
        println!("{}", bad.join("\n"));
        1
    }
}

fn laststart(evid: &Path) -> u8 {
    // 0 = a trailing start, 1 = no trailing start, 2 = the log cannot be read.
    // `implement.sh` only accepts 1, so a failed read never reads as "safe to
    // start".
    let rows = match rows(&evid.join("impl.log")) {
        Ok(rows) => rows,
        Err(problem) => {
            eprintln!("implement_lib.py: {problem}");
            return 2;
        }
    };
    match rows.last() {
        Some(Some(row)) if row.get("status").and_then(Value::as_str) == Some("start") => 0,
        _ => 1,
    }
}

fn active_authorized_epoch(evid: &Path, log: &[Value]) -> bool {
    log.iter().any(|row| {
        row.get("gate").and_then(Value::as_str) == Some("epoch")
            && row.get("status").and_then(Value::as_str) == Some("ok")
            && row.get("verdict").and_then(Value::as_str) == Some("pass")
            && row.get("file").and_then(Value::as_str).is_some_and(|raw| {
                let name = pytext::basename(Path::new(raw));
                name.strip_prefix("epoch-")
                    .and_then(|rest| rest.strip_suffix(".json"))
                    .is_some_and(|stem| !stem.is_empty() && !stem.contains('.'))
            })
            && row
                .get("file_sha256")
                .and_then(Value::as_str)
                .is_some_and(|digest| {
                    let path = evid.join(file_name_of(row));
                    path.is_file() && sha(&path) == digest
                })
    })
}

fn plan_resolve(
    setup: &Setup,
    evid: &Path,
    step: &str,
    tier: Option<&str>,
) -> Result<(PathBuf, String, usize, usize), String> {
    let log = dict_rows(&evid.join("gates.log"))?;
    let plans: Vec<&Value> = log
        .iter()
        .filter(|row| {
            row.get("gate").and_then(Value::as_str) == Some("plan")
                && row.get("status").and_then(Value::as_str) == Some("ok")
        })
        .collect();
    let Some(plan) = plans.last() else {
        if plans.is_empty() && tier == Some("low") && !active_authorized_epoch(evid, &log) {
            let brief = validate_low_brief(evid, true)?;
            let counted = dict_rows(&evid.join("impl.log"))?
                .iter()
                .filter(|row| {
                    row.get("step").and_then(Value::as_str) == Some(step)
                        && row.get("plan_sha256").and_then(Value::as_str)
                            == Some(brief.sha256.as_str())
                        && row
                            .get("status")
                            .and_then(Value::as_str)
                            .is_some_and(|status| matches!(status, "done" | "failed" | "escalate"))
                })
                .count();
            return Ok((brief.path, brief.sha256, counted + 1, counted));
        }
        return Err("no logged planner plan in gates.log".to_string());
    };
    let ui = match plan.get("ui") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err("plan row has invalid ui flag".to_string()),
    };
    let Some(account) = plan.get("account").and_then(Value::as_str) else {
        return Err("plan row has no account".to_string());
    };
    if pytext::py_strip(account).is_empty()
        || account
            .chars()
            .any(|letter| pytext::py_isspace(letter) || (letter as u32) < 32)
    {
        return Err("plan row has invalid account".to_string());
    }
    let contracts = routing::gate_contracts(&setup.cfg, "plan", ui).unwrap_or_default();
    let hit = contracts.iter().find(|contract| {
        plan.get("route").and_then(Value::as_str) == Some(contract.route.as_str())
            && plan.get("model").and_then(Value::as_str) == Some(contract.model.as_str())
    });
    let mut allowed: BTreeSet<String> = BTreeSet::new();
    if let Some(contract) = hit {
        for tier in ["low", "medium", "high"] {
            if let Ok(efforts) =
                routing::allowed_efforts_for(&setup.cfg, "plan", tier, ui, Some(&contract.route))
            {
                allowed.extend(efforts);
            }
        }
    }
    let effort_allowed = plan
        .get("effort")
        .and_then(Value::as_str)
        .is_some_and(|effort| allowed.contains(effort));
    let driver_ok = match plan.get("driver_kind") {
        None => true,
        Some(value) => hit.is_some_and(|contract| value.as_str() == Some(&contract.driver_kind)),
    };
    let verified = plan.get("provenance_mode").and_then(Value::as_str) == Some("t3-verified")
        && plan.get("engine").and_then(Value::as_str) == Some("t3-delegate");
    if hit.is_none() || !effort_allowed || !verified || !driver_ok {
        return Err("plan row failed provenance verification".to_string());
    }
    let file = evid.join(file_name_of(plan));
    let digest = sha(&file);
    if !file.is_file()
        || plan.get("file_sha256").and_then(Value::as_str) != Some(digest.as_str())
        || plan_document(&file).is_none()
    {
        return Err("plan file missing or digest mismatch".to_string());
    }
    let counted = dict_rows(&evid.join("impl.log"))?
        .iter()
        .filter(|row| {
            row.get("step").and_then(Value::as_str) == Some(step)
                && row.get("plan_sha256").and_then(Value::as_str) == Some(digest.as_str())
                && row
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|status| matches!(status, "done" | "failed" | "escalate"))
        })
        .count();
    Ok((file, digest, counted + 1, counted))
}

fn plan_command(setup: &Setup, evid: &Path, step: &str, tier: Option<&str>) -> u8 {
    match plan_resolve(setup, evid, step, tier) {
        Ok((file, digest, round, counted)) => {
            println!("{}\t{digest}\t{round}\t{counted}", file.display());
            0
        }
        Err(problem) => {
            eprintln!("implement_lib.py: {problem}");
            1
        }
    }
}

fn bullet_list(value: Option<&Value>) -> String {
    let mut lines: Vec<String> = Vec::new();
    match value {
        Some(Value::Array(items)) => {
            for item in items {
                lines.push(format!("- {}", pytext::py_str(item)));
            }
        }
        Some(Value::String(text)) => {
            for letter in text.chars() {
                lines.push(format!("- {letter}"));
            }
        }
        _ => {}
    }
    lines.join("\n")
}

fn brief(argv: &[String]) -> u8 {
    let Some([template, plan_path, worktree, notes, out]) = argv.get(..5) else {
        eprintln!("implement_lib.py: brief needs TEMPLATE PLAN WORKTREE NOTES OUT");
        return 2;
    };
    let plan = match plan_required(Path::new(plan_path)) {
        Ok(plan) => plan,
        Err(problem) => {
            eprintln!("implement_lib.py: {problem}");
            return 1;
        }
    };
    let Some(template_text) = pytext::read_text(Path::new(template)) else {
        eprintln!("implement_lib.py: cannot read {template}");
        return 1;
    };
    let result = format!("{worktree}/.impl/result.json");
    let escalation = format!("{worktree}/.impl/escalation.md");
    let mut text = template_text
        .replace("{WORKTREE}", worktree)
        .replace("{RESULT}", &result)
        .replace("{ESCALATION}", &escalation);
    let design = plan.get("design").map(pytext::py_str).unwrap_or_default();
    text.push_str(&format!(
        "\n## Worktree\n{worktree} (follow its AGENTS.md/CLAUDE.md)\n\n## Acceptance criteria\n{}\n\n## Design\n{design}\n\n## Files (the only paths you may change)\n{}\n\n## Tests (one at a time: write it, see it fail, make it pass)\n{}\n",
        bullet_list(plan.get("acceptance_criteria")),
        bullet_list(plan.get("files")),
        bullet_list(plan.get("tests"))
    ));
    let absolute = pytext::abspath(Path::new(template));
    let parent = pytext::dirname(&absolute);
    let tdd = PathBuf::from(pytext::dirname(Path::new(&parent))).join("tdd");
    if tdd.join("SKILL.md").is_file() {
        text.push_str("\n## tdd skill (reference for writing the Tests; the rules above, the plan and the notes win; the plan's Tests are the agreed seams: never ask, use no other skill)\n");
        for name in ["SKILL.md", "tests.md", "mocking.md"] {
            let file = tdd.join(name);
            if file.is_file() {
                let Some(body) = pytext::read_text(&file) else {
                    // Python's `open(f).read()` raises for an unreadable tdd file.
                    eprintln!("implement_lib.py: cannot read {}", file.display());
                    return 1;
                };
                text.push_str(&format!(
                    "\n### {name}\n{}\n",
                    pytext::strip_frontmatter(&body)
                ));
            }
        }
    }
    if notes != "-" {
        let Some(body) = pytext::read_text(Path::new(notes)) else {
            // Python's `open(notes).read()` raises here.
            eprintln!("implement_lib.py: cannot read {notes}");
            return 1;
        };
        text.push_str("\n## Notes from the conductor\n");
        text.push_str(&body);
        text.push('\n');
    }
    if fs::write(out, text).is_err() {
        eprintln!("implement_lib.py: cannot write {out}");
        return 1;
    }
    0
}

fn sid(argv: &[String]) -> u8 {
    let Some(events) = argv.first() else {
        return 2;
    };
    let Some(text) = (match pytext::read_existing(Path::new(events)) {
        Ok(text) => text,
        Err(problem) => {
            // Python's `open(events)` raises for an unreadable events file.
            eprintln!("implement_lib.py: {problem}");
            return 1;
        }
    }) else {
        return 0;
    };
    for line in pytext::universal_lines(&text) {
        let Some(Value::Object(map)) = pytext::loads(line) else {
            continue;
        };
        let Some(Value::String(session)) = map.get("sessionID") else {
            continue;
        };
        if !session.is_empty()
            && session
                .chars()
                .all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-'))
        {
            println!("{session}");
            break;
        }
    }
    0
}

fn dsclass_result(setup: &Setup, argv: &[String]) -> Result<String, (u8, String)> {
    let Some([export_path, events_path, session]) = argv.get(..3) else {
        return Err((
            2,
            "implement_lib.py: dsclass needs EXPORT EVENTS SID [ROUTE]".to_string(),
        ));
    };
    if argv.len() > 4 {
        return Err((
            2,
            "implement_lib.py: dsclass needs EXPORT EVENTS SID [ROUTE]".to_string(),
        ));
    }
    let implementer = setup
        .route(argv.get(3).map(String::as_str))
        .map_err(|problem| (2, format!("implement_lib.py: dsclass: {problem}")))?;
    let document = pytext::read_text(Path::new(export_path))
        .and_then(|text| pytext::loads(&text))
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Map::new()));
    let info = document
        .get("info")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let messages: Vec<&Value> = document
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| {
            message.is_object() && message.get("type").and_then(Value::as_str) == Some("assistant")
        })
        .collect();
    let model_of = |message: &Value| -> Value {
        message
            .get("model")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()))
    };
    let mut observed: BTreeSet<String> = BTreeSet::new();
    for message in &messages {
        let model = model_of(message);
        observed.insert(format!(
            "{}/{}#{}",
            pytext::py_str(model.get("providerID").unwrap_or(&Value::Null)),
            pytext::py_str(model.get("id").unwrap_or(&Value::Null)),
            pytext::py_str(model.get("variant").unwrap_or(&Value::Null)),
        ));
    }
    let expected = format!(
        "{}/{}#{}",
        implementer.provider, implementer.model_id, implementer.effort
    );
    let mut errors: Vec<String> = Vec::new();
    for message in &messages {
        if let Some(Value::Object(error)) = message.get("error") {
            let kind = pytext::py_str(error.get("type").unwrap_or(&Value::Null));
            let detail = error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| {
                    error
                        .get("data")
                        .and_then(Value::as_object)
                        .and_then(|data| data.get("message"))
                        .and_then(Value::as_str)
                })
                .filter(|text| !pytext::py_strip(text).is_empty());
            match detail {
                Some(msg) => errors.push(sanitize_error(&format!("{kind}: {msg}"))),
                None => errors.push(kind),
            }
        }
    }
    let events = match pytext::read_existing(Path::new(events_path)) {
        Ok(Some(text)) => text,
        Ok(None) => String::new(),
        Err(problem) => {
            // Python's `open(evf)` raises for an unreadable events file, so the
            // classification is a failure, not "no provider error, cost 0".
            return Err((1, format!("implement_lib.py: dsclass: {problem}")));
        }
    };
    let mut steps: Vec<f64> = Vec::new();
    let mut event_errors: Vec<String> = Vec::new();
    for line in pytext::universal_lines(&events) {
        let event = match parsed_event(line, "dsclass") {
            Ok(Some(event)) => event,
            Ok(None) => continue,
            Err(problem) => {
                return Err((1, format!("implement_lib.py: dsclass: {problem}")));
            }
        };
        if event.get("type").and_then(Value::as_str) == Some("step_finish")
            && let Some(Value::Object(part)) = event.get("part")
        {
            steps.push(num_value(part.get("cost")));
        } else if event.get("type").and_then(Value::as_str) == Some("error")
            && let Some(err_text) = extract_event_error(&event)
            && !event_errors.contains(&err_text)
        {
            event_errors.push(err_text);
        }
    }
    let tokens = info
        .get("tokens")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    let mut costs = vec![num_value(info.get("cost"))];
    costs.extend(steps);
    let cost = if costs.iter().any(|value| value.is_nan()) {
        f64::NAN
    } else if costs.iter().any(|value| *value < 0.0) {
        costs.into_iter().fold(f64::INFINITY, f64::min)
    } else {
        costs.into_iter().fold(f64::NEG_INFINITY, f64::max)
    };
    let maximum = implementer.max_cost_usd.as_f64().unwrap_or(0.0);
    let observed_list: Vec<String> = observed.iter().cloned().collect();
    let provider_errors: Vec<&String> = errors
        .iter()
        .filter(|error| error.starts_with("provider."))
        .collect();
    let event_err_summary = sanitize_error(&event_errors.join("; "));
    let why: String = if !cost.is_finite() || cost > maximum || cost < 0.0 {
        format!("cost: {}", pytext::py_float(cost))
    } else if session == "-" {
        if !event_err_summary.is_empty() {
            event_err_summary
        } else {
            "no session".to_string()
        }
    } else if info.get("id").and_then(Value::as_str) != Some(session.as_str()) {
        if !event_err_summary.is_empty() {
            event_err_summary
        } else {
            "export is not this session".to_string()
        }
    } else if messages.is_empty() {
        if !event_err_summary.is_empty() {
            event_err_summary
        } else {
            "no assistant message".to_string()
        }
    } else if observed_list.len() != 1 || observed_list[0] != expected {
        format!("model {}", observed_list.join(","))
    } else if !provider_errors.is_empty() {
        format!(
            "provider error: {}",
            provider_errors
                .iter()
                .map(|error| error.as_str())
                .collect::<Vec<_>>()
                .join(",")
        )
    } else if !event_err_summary.is_empty() {
        event_err_summary
    } else {
        String::new()
    };
    let status = if why.is_empty() { "ok" } else { "unavailable" };
    let summary = one(&why);
    let summary = if summary.is_empty() {
        "-".to_string()
    } else {
        summary
    };
    let (Some(input), Some(output)) = (
        integer(num_value(tokens.get("input"))),
        integer(num_value(tokens.get("output"))),
    ) else {
        return Err((
            1,
            "implement_lib.py: dsclass: tokens are not whole numbers".to_string(),
        ));
    };
    Ok(format!(
        "{status}\t{summary}\t{input}\t{output}\t{}",
        pytext::py_float(cost)
    ))
}

fn dsclass(setup: &Setup, argv: &[String]) -> u8 {
    match dsclass_result(setup, argv) {
        Ok(line) => {
            println!("{line}");
            0
        }
        Err((code, problem)) => {
            eprintln!("{problem}");
            code
        }
    }
}

/// One events-file line: `Ok(None)` for a line the helper skips, `Err` when the
/// port's nesting cap is what refused it.
///
/// Python's `except Exception: continue` means "this line is not JSON", and a
/// document past CPython's own `RecursionError` limit raises out of the helper
/// (exit 1). Here the cap is a port limit, so a refused line that the cap caused
/// must stop the command: silently skipping it would hide a `step_finish` cost
/// from [`dsclass`] or a delimiter from [`leak`].
fn parsed_event(line: &str, command: &str) -> Result<Option<Value>, String> {
    match pytext::loads(line) {
        Some(value) => Ok(Some(value)),
        None if pytext::too_deep(line) => Err(format!(
            "an events line nests deeper than the helper reads, so {command} cannot trust the rest of the file"
        )),
        None => Ok(None),
    }
}

fn leak(argv: &[String]) -> u8 {
    let Some(events) = argv.first() else {
        return 2;
    };
    let text = match pytext::read_existing(Path::new(events)) {
        Ok(Some(text)) => text,
        Ok(None) => String::new(),
        Err(problem) => {
            // Python raises here; `implement.sh` reads any non-zero `leak` as a
            // leak, so an unreadable events file must not print `-`.
            eprintln!("implement_lib.py: leak: {problem}");
            return 1;
        }
    };
    let mut hit = false;
    for line in pytext::universal_lines(&text) {
        let event = match parsed_event(line, "leak") {
            Ok(Some(event)) => event,
            Ok(None) => continue,
            Err(problem) => {
                eprintln!("implement_lib.py: leak: {problem}");
                return 1;
            }
        };
        if event.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let part = event
            .get("part")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let text = part
            .get("text")
            .filter(|value| value.is_truthy())
            .or_else(|| event.get("text").filter(|value| value.is_truthy()))
            .map(pytext::py_str)
            .unwrap_or_default();
        if text.contains("<|tool_calls_cbegin|>") {
            hit = true;
        }
    }
    println!("{}", if hit { "leak" } else { "-" });
    0
}

// ---------------------------------------------------------------------------
// Worktree processes
// ---------------------------------------------------------------------------

/// Numeric uid of this user, from `id -u`.
///
/// A missing or failing `id` is a hard error: the reaper cannot decide which
/// processes are its own without it, and an empty uid would look like "nothing
/// to reap" while leftover processes survive.
fn uid() -> Result<String, String> {
    let output = Command::new("id")
        .arg("-u")
        .output()
        .map_err(|error| format!("cannot run id -u: {error}"))?;
    let value = pytext::py_strip(&String::from_utf8_lossy(&output.stdout)).to_string();
    if !output.status.success() || value.is_empty() {
        return Err(format!("id -u failed ({})", output.status));
    }
    Ok(value)
}

/// The parent chain of `me`, so the reaper never signals its own ancestors.
///
/// A `ps` that cannot run or reports a failure is a hard error: Python's
/// `subprocess.run(["ps", ...])` raises `FileNotFoundError` there, and an empty
/// or truncated chain would let the reaper signal the shells that called it.
fn ancestors(me: &str) -> Result<BTreeSet<String>, String> {
    let mut keep: BTreeSet<String> = BTreeSet::new();
    let mut current = me.to_string();
    while !current.is_empty() && current != "0" && !keep.contains(&current) {
        keep.insert(current.clone());
        let output = Command::new("ps")
            .args(["-o", "ppid=", "-p", &current])
            .output()
            .map_err(|error| {
                format!(
                    "cannot run ps ({}): the worktree cannot be confirmed clear",
                    pytext::os_error(&error, Path::new("ps"))
                )
            })?;
        if !output.status.success() {
            return Err(format!(
                "ps cannot report the parent chain (exit {}): the worktree cannot be confirmed clear",
                return_code(&output.status)
            ));
        }
        current = pytext::py_strip(&String::from_utf8_lossy(&output.stdout)).to_string();
    }
    Ok(keep)
}

/// PIDs whose working directory is `wt` or under it, minus the excluded set.
///
/// A failed `lsof` is a hard error rather than an empty set: the caller treats a
/// non-zero exit as a tainted worktree, and an empty (or truncated) set would
/// report a clean worktree while a leftover process keeps running. A non-zero
/// `lsof` means its list may be incomplete, so only a clean exit is trusted; a
/// clean run that matched nothing is an empty set. In practice the filter always
/// matches at least the calling process, whose `cwd` is open, so the refusal
/// fires only when the process list is genuinely unavailable.
fn cwd_targets(wt: &str, keep: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let account = uid()?;
    let output = Command::new("lsof")
        .args(["-a", "-u", &account, "-d", "cwd", "-Fpn"])
        .output()
        .map_err(|error| {
            format!(
                "cannot run lsof ({}): the worktree cannot be confirmed clear",
                pytext::os_error(&error, Path::new("lsof"))
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "lsof cannot list processes (exit {}): the worktree cannot be confirmed clear",
            return_code(&output.status)
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut found: BTreeSet<String> = BTreeSet::new();
    let mut pid: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            pid = Some(rest.to_string());
        } else if let Some(path) = line.strip_prefix('n')
            && let Some(current) = &pid
            && !keep.contains(current)
            && (path == wt || path.starts_with(&format!("{wt}/")))
        {
            found.insert(current.clone());
        }
    }
    Ok(found)
}

/// PIDs in the child process group `pgid`, minus the excluded set and zombies.
///
/// POSIX `ps -u <uid> -o pid=,pgid=,stat=` prints the same columns on macOS BSD
/// `ps` and Linux procps-ng `ps`. A `ps` that cannot run or exits non-zero is a
/// hard error, and a `pgid` that names the caller's own group is refused:
/// reaping it would signal the shell and the reaper itself. A zombie (`Z`) row
/// is never returned: it cannot run again, and counting it would keep the loop
/// non-empty until it fired the pass cap.
fn pgid_targets(pgid: &str, keep: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let account = uid()?;
    let output = Command::new("ps")
        .args(["-u", &account, "-o", "pid=,pgid=,stat="])
        .output()
        .map_err(|error| {
            format!(
                "cannot run ps ({}): the worktree cannot be confirmed clear",
                pytext::os_error(&error, Path::new("ps"))
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "ps cannot list process groups (exit {}): the worktree cannot be confirmed clear",
            return_code(&output.status)
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut groups: BTreeMap<String, (String, String)> = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(pid), Some(group), Some(stat)) = (parts.next(), parts.next(), parts.next()) {
            groups.insert(pid.to_string(), (group.to_string(), stat.to_string()));
        }
    }
    if keep
        .iter()
        .any(|pid| groups.get(pid).is_some_and(|(group, _)| group == pgid))
    {
        return Err(format!(
            "refusing to signal the caller's process group {pgid}: the reaper protects its own ancestors"
        ));
    }
    Ok(groups
        .into_iter()
        .filter(|(pid, (group, stat))| group == pgid && !keep.contains(pid) && !stat.contains('Z'))
        .map(|(pid, _)| pid)
        .collect())
}

/// PIDs that hold the round sentinel file open, minus the excluded set.
///
/// The sentinel must be a regular file: a missing path or a symlink makes the
/// scan fail closed instead of silently finding nothing. The reaper opens the
/// sentinel itself for the duration of the scan, so a healthy `lsof` always
/// sees at least one holder (in `keep`) and exits 0; a non-zero `lsof` is
/// therefore a real failure. `File::open` sets `O_CLOEXEC`, so the child `lsof`
/// never sees its own inherited descriptor.
fn sentinel_targets(sentinel: &str, keep: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let meta = fs::symlink_metadata(sentinel)
        .map_err(|error| format!("cannot stat sentinel {sentinel}: {error}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("sentinel is not a regular file: {sentinel}"));
    }
    let real = realpath(sentinel);
    let _guard = fs::File::open(Path::new(&real))
        .map_err(|error| format!("cannot open sentinel {real}: {error}"))?;
    let account = uid()?;
    let output = Command::new("lsof")
        .args(["-a", "-u", &account, "-Fpn", "--", &real])
        .output()
        .map_err(|error| {
            format!(
                "cannot run lsof ({}): the worktree cannot be confirmed clear",
                pytext::os_error(&error, Path::new("lsof"))
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "lsof cannot list sentinel holders (exit {}): the worktree cannot be confirmed clear",
            return_code(&output.status)
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut found: BTreeSet<String> = BTreeSet::new();
    let mut pid: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('p') {
            pid = Some(rest.to_string());
        } else if let Some(name) = line.strip_prefix('n')
            && let Some(current) = &pid
            && !keep.contains(current)
            && name == real.as_str()
        {
            found.insert(current.clone());
        }
    }
    Ok(found)
}

/// Every reaper signal source, unioned: worktree cwd, child process group and
/// the round sentinel FD. Any scan failure fails closed.
fn targets(
    wt: &str,
    keep: &BTreeSet<String>,
    pgid: Option<&str>,
    sentinel: Option<&str>,
) -> Result<BTreeSet<String>, String> {
    let mut found = cwd_targets(wt, keep)?;
    if let Some(pgid) = pgid {
        found.extend(pgid_targets(pgid, keep)?);
    }
    if let Some(sentinel) = sentinel {
        found.extend(sentinel_targets(sentinel, keep)?);
    }
    Ok(found)
}

/// `subprocess.run`'s `returncode`: the exit code, or `-N` for signal `N`.
fn return_code(status: &std::process::ExitStatus) -> i64 {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    match status.code() {
        Some(code) => i64::from(code),
        #[cfg(unix)]
        None => -i64::from(status.signal().unwrap_or_default()),
        #[cfg(not(unix))]
        None => 0,
    }
}

fn signal(pids: &BTreeSet<String>, name: &str) {
    for pid in pids {
        let _ = Command::new("kill").args(["-s", name, pid]).output();
    }
}

/// `ps -o pid=,stat= -p <pids>` for the reap loop: the raw text, `""` when the
/// process list was already empty.
///
/// A `ps` that cannot run is a hard error (Python raises `FileNotFoundError`). A
/// non-zero exit is not: on this platform it only means every listed pid had
/// already exited, which the next `lsof` listing settles — the same empty text
/// Python reads, and the loop then treats them as unstopped until they vanish.
fn stopped_stats(pids: &BTreeSet<String>) -> Result<String, String> {
    if pids.is_empty() {
        return Ok(String::new());
    }
    let output = Command::new("ps")
        .args(["-o", "pid=,stat=", "-p"])
        .arg(pids.iter().cloned().collect::<Vec<_>>().join(","))
        .output()
        .map_err(|error| {
            format!(
                "cannot run ps ({}): the worktree cannot be confirmed clear",
                pytext::os_error(&error, Path::new("ps"))
            )
        })?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `os.path.realpath` of the worktree, as the text the `lsof` cwd paths use.
///
/// Python's `os.path.realpath` never fails: a path that does not exist is
/// normalised lexically instead of raising like `fs::canonicalize`.
fn realpath(path: &str) -> String {
    crate::task_protocol::realpath(Path::new(path))
        .display()
        .to_string()
}

/// The optional reaper flags parsed off `pids`/`reap`.
struct ReapFlags {
    pgid: Option<String>,
    sentinel: Option<String>,
}

/// `WORKTREE PID [--pgid N] [--sentinel PATH]`: `None` is a usage error.
///
/// Unknown flags, duplicates and missing values are refused here, before any
/// process list is read, so a contract-4 caller that passes a flag it cannot
/// understand never reaches a scan.
fn reap_flags(argv: &[String]) -> Option<(String, String, ReapFlags)> {
    let mut positional: Vec<&String> = Vec::new();
    let mut flags = ReapFlags {
        pgid: None,
        sentinel: None,
    };
    let mut index = 0;
    while index < argv.len() {
        match argv[index].as_str() {
            "--pgid" | "--sentinel" => {
                let value = argv.get(index + 1)?;
                if argv[index] == "--pgid" {
                    if flags.pgid.is_some() {
                        return None;
                    }
                    flags.pgid = Some(value.clone());
                } else {
                    if flags.sentinel.is_some() {
                        return None;
                    }
                    flags.sentinel = Some(value.clone());
                }
                index += 2;
            }
            other if other.starts_with("--") => return None,
            _ => {
                positional.push(&argv[index]);
                index += 1;
            }
        }
    }
    let [worktree, me] = positional.as_slice() else {
        return None;
    };
    Some(((*worktree).clone(), (*me).clone(), flags))
}

/// PIDs whose working directory is `wt` or under it, minus our own ancestry.
///
/// Shared by `cleanup` and the round reaper: the exact `lsof` cwd scan, so a
/// process the reaper would kill can never be ignored by cleanup.
pub(crate) fn live_worktree_pids(wt: &Path) -> Result<BTreeSet<String>, String> {
    let resolved = realpath(&wt.to_string_lossy());
    let keep = ancestors(&std::process::id().to_string())?;
    cwd_targets(&resolved, &keep)
}

fn pids_or_reap(command: &str, argv: &[String]) -> u8 {
    let Some((worktree, me, flags)) = reap_flags(argv) else {
        eprintln!("implement_lib.py: {command} needs WORKTREE PID [--pgid N] [--sentinel PATH]");
        return 2;
    };
    let pgid = match flags.pgid {
        None => None,
        Some(text) => {
            if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
                eprintln!(
                    "implement_lib.py: {command}: --pgid must be a positive decimal process group"
                );
                return 2;
            }
            match text.parse::<u64>() {
                Ok(value) if value > 0 => Some(value.to_string()),
                _ => {
                    eprintln!(
                        "implement_lib.py: {command}: --pgid must be a positive decimal process group"
                    );
                    return 2;
                }
            }
        }
    };
    let sentinel = match flags.sentinel {
        None => None,
        Some(text) if text.is_empty() => {
            eprintln!("implement_lib.py: {command}: --sentinel needs a path");
            return 2;
        }
        Some(text) => Some(text),
    };
    let wt = realpath(&worktree);
    let mut keep = match ancestors(&me) {
        Ok(keep) => keep,
        Err(problem) => {
            eprintln!("implement_lib.py: {command}: {problem}");
            return 1;
        }
    };
    let own = std::process::id().to_string();
    match ancestors(&own) {
        Ok(more) => keep.extend(more),
        Err(problem) => {
            eprintln!("implement_lib.py: {command}: {problem}");
            return 1;
        }
    }
    let found = match targets(&wt, &keep, pgid.as_deref(), sentinel.as_deref()) {
        Ok(found) => found,
        Err(problem) => {
            eprintln!("implement_lib.py: {command}: {problem}");
            return 1;
        }
    };
    if command == "pids" {
        println!("{}", found.iter().cloned().collect::<Vec<_>>().join(" "));
        return 0;
    }
    if found.is_empty() {
        return 0;
    }
    signal(&found, "TERM");
    std::thread::sleep(Duration::from_secs(3));
    let mut capped = true;
    for _ in 0..20 {
        let remaining = match targets(&wt, &keep, pgid.as_deref(), sentinel.as_deref()) {
            Ok(found) => found,
            Err(problem) => {
                eprintln!("implement_lib.py: {command}: {problem}");
                return 1;
            }
        };
        let stats = match stopped_stats(&remaining) {
            Ok(stats) => stats,
            Err(problem) => {
                eprintln!("implement_lib.py: {command}: {problem}");
                return 1;
            }
        };
        let stopped: Vec<&str> = stats
            .lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                let pid = parts.next()?;
                let stat = parts.next()?;
                Some((pid, stat))
            })
            .filter(|(_, stat)| stat.contains('T'))
            .map(|(pid, _)| pid)
            .collect();
        let unstopped: BTreeSet<String> = remaining
            .iter()
            .filter(|pid| !stopped.iter().any(|stopped| stopped == &pid.as_str()))
            .cloned()
            .collect();
        if unstopped.is_empty() {
            capped = false;
            break;
        }
        signal(&unstopped, "STOP");
    }
    let before_kill = match targets(&wt, &keep, pgid.as_deref(), sentinel.as_deref()) {
        Ok(found) => found,
        Err(problem) => {
            eprintln!("implement_lib.py: {command}: {problem}");
            return 1;
        }
    };
    signal(&before_kill, "KILL");
    std::thread::sleep(Duration::from_millis(500));
    let left = match targets(&wt, &keep, pgid.as_deref(), sentinel.as_deref()) {
        Ok(found) => found,
        Err(problem) => {
            eprintln!("implement_lib.py: {command}: {problem}");
            return 1;
        }
    };
    if !left.is_empty() || capped {
        let printed = if left.is_empty() {
            "pass cap".to_string()
        } else {
            left.iter().cloned().collect::<Vec<_>>().join(" ")
        };
        println!("{printed}");
        return 1;
    }
    0
}

// ---------------------------------------------------------------------------
// Outcome checks
// ---------------------------------------------------------------------------

/// `\b` before `index`, in Python's Unicode sense (`str.isalnum()` or `_`).
fn boundary_before(text: &str, index: usize) -> bool {
    text[..index]
        .chars()
        .next_back()
        .is_none_or(|letter| !pytext::is_word_char(letter))
}

/// `\b` at `index`, in Python's Unicode sense (`str.isalnum()` or `_`).
fn boundary_after(text: &str, index: usize) -> bool {
    text[index..]
        .chars()
        .next()
        .is_none_or(|letter| !pytext::is_word_char(letter))
}

/// `(^|/)(opencode\.jsonc?$|\.opencode/|\.claude/|\.agents/|AGENTS\.md$|CLAUDE\.md$)`, case-insensitive.
///
/// The case folding is CPython's `re.IGNORECASE` fold ([`pytext::ignore_case`]),
/// not `str::to_lowercase`: on a case-insensitive filesystem `docs/AGENTſ.md`
/// opens as `docs/AGENTS.md`, so it must be treated as agent config. Python's `$`
/// also matches just before one trailing newline, so a name ending in `\n` is
/// agent config there too.
pub(crate) fn is_agent_config(path: &str) -> bool {
    let lower: String = path.chars().map(pytext::ignore_case).collect();
    let bytes = lower.as_bytes();
    for index in 0..bytes.len() {
        if index > 0 && bytes[index - 1] != b'/' {
            continue;
        }
        let rest = &bytes[index..];
        if rest.starts_with(b".opencode/")
            || rest.starts_with(b".claude/")
            || rest.starts_with(b".agents/")
            || ["opencode.json", "opencode.jsonc", "agents.md", "claude.md"]
                .iter()
                .any(|name| rest == name.as_bytes() || rest == [name.as_bytes(), b"\n"].concat())
        {
            return true;
        }
    }
    false
}

/// `(^|/)(tests?|__tests__|spec)/|\.(test|spec)\.[^/]+$|(^|/)test_[^/]+\.py$|_test\.[^/]+$`.
fn is_test_path(path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        if index + 1 < segments.len() && matches!(*segment, "test" | "tests" | "__tests__" | "spec")
        {
            return true;
        }
    }
    let tail = segments.last().copied().unwrap_or("");
    let after = |marker: &str| -> Option<&str> {
        tail.find(marker).map(|index| &tail[index + marker.len()..])
    };
    if after(".test.").is_some_and(|rest| !rest.is_empty())
        || after(".spec.").is_some_and(|rest| !rest.is_empty())
    {
        return true;
    }
    if tail.starts_with("test_") && tail.ends_with(".py") && tail.len() > 5 {
        return true;
    }
    after("_test.").is_some_and(|rest| !rest.is_empty())
}

/// True when `rest[prefix_len..]` (after Python whitespace) opens a call.
fn follows_open_paren(rest: &str, prefix_len: usize) -> bool {
    rest.get(prefix_len..)
        .is_some_and(|tail| tail.trim_start_matches(pytext::py_isspace).starts_with('('))
}

/// `.skip(`/`.only(`, `xit(`, `xdescribe(`, `fdescribe(`, `t.Skip(`, `t.Skipf(`,
/// `t.SkipNow(`, `it.todo`, `test.todo`, `@pytest.mark.skip` and `@Disabled`.
///
/// A skip marker is only a marker when the call opens after optional Python
/// whitespace (`test.skip (`, `test.skip\n(`). `.skip`/`.only` must be joined
/// to their dot, so prose like `// done. skip (optional)` never matches.
/// `fit(` is deliberately absent: `model.fit(x)` is a common non-test call.
fn has_skip_marker(text: &str) -> bool {
    for (index, _) in text.char_indices() {
        let rest = &text[index..];
        if rest.starts_with("@pytest.mark.skip") {
            return true;
        }
        for marker in [".skip", ".only"] {
            if rest.starts_with(marker) && follows_open_paren(rest, marker.len()) {
                return true;
            }
        }
        for marker in [
            "xit",
            "xdescribe",
            "fdescribe",
            "t.SkipNow",
            "t.Skipf",
            "t.Skip",
        ] {
            if rest.starts_with(marker)
                && boundary_before(text, index)
                && follows_open_paren(rest, marker.len())
            {
                return true;
            }
        }
        for marker in ["it.todo", "test.todo"] {
            if rest.starts_with(marker)
                && boundary_before(text, index)
                && boundary_after(text, index + marker.len())
            {
                return true;
            }
        }
        if rest.starts_with("@Disabled") && boundary_after(text, index + "@Disabled".len()) {
            return true;
        }
    }
    false
}

/// `fnmatch.fnmatchcase(name, pattern)`: `*`, `?` and `[...]` classes.
///
/// Public so the differential fuzz test (`tests/fnmatch_fuzz.rs`) can compare it
/// with CPython's `fnmatch.fnmatchcase` over bracket-heavy patterns.
pub fn fnmatch_case(name: &str, pattern: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let mut n = 0usize;
    let mut p = 0usize;
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() {
            match pattern[p] {
                '*' => {
                    star = Some((p, n));
                    p += 1;
                    continue;
                }
                '?' => {
                    n += 1;
                    p += 1;
                    continue;
                }
                '[' => match match_class(&name[n], &pattern, p) {
                    Some((true, next)) => {
                        n += 1;
                        p = next;
                        continue;
                    }
                    // A closed class that does not match this character is final
                    // for it; only an unclosed `[` is a literal bracket.
                    Some((false, _)) => {}
                    None => {
                        if name[n] == '[' {
                            n += 1;
                            p += 1;
                            continue;
                        }
                    }
                },
                literal => {
                    if literal == name[n] {
                        n += 1;
                        p += 1;
                        continue;
                    }
                }
            }
        }
        match star {
            Some((star_p, star_n)) => {
                p = star_p + 1;
                n = star_n + 1;
                star = Some((star_p, star_n + 1));
            }
            None => return false,
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// Match one `[...]` class at `pattern[start]` against `letter`.
///
/// This mirrors `fnmatch._translate`'s bracket branch: only `!` negates (`^` is a
/// literal), a `]` straight after `[` or `[!` is a literal member, an unclosed
/// class is a literal `[`, and ranges come from the same chunk splitting, so an
/// empty range (`[z-a]`) never matches. `None` means "not a class": the caller
/// then treats `[` as a literal.
fn match_class(letter: &char, pattern: &[char], start: usize) -> Option<(bool, usize)> {
    let length = pattern.len();
    let mut close = start + 1;
    if close < length && pattern[close] == '!' {
        close += 1;
    }
    if close < length && pattern[close] == ']' {
        close += 1;
    }
    while close < length && pattern[close] != ']' {
        close += 1;
    }
    if close >= length {
        return None;
    }
    let matched = class_match(letter, &pattern[start + 1..close]);
    Some((matched, close + 1))
}

/// Membership of one translated class body (`stuff` in `fnmatch._translate`).
fn class_match(letter: &char, stuff: &[char]) -> bool {
    let atoms = class_atoms(stuff);
    if atoms.is_empty() {
        // `(?!)`: an empty class body never matches.
        return false;
    }
    let (first, escaped) = atoms[0];
    if !escaped && first == '!' {
        if atoms.len() == 1 {
            // `stuff == '!'`: `.`, a negated empty class, matches any character.
            return true;
        }
        return !class_contains(letter, &atoms[1..]);
    }
    class_contains(letter, &atoms)
}

/// The body of a translated class as `(character, escaped)` atoms.
///
/// Python splits the body at `-` (never before the second character, never at the
/// closing bracket), escapes `\` and then `-` inside each chunk, drops empty
/// ranges, and joins the chunks with a raw `-`. The regex class reads an
/// unescaped `-` between two atoms as a range and an escaped one as a member,
/// and a leading `^` or `[` as an escaped member.
fn class_atoms(stuff: &[char]) -> Vec<(char, bool)> {
    let escape = |letter: char| (letter, letter == '\\' || letter == '-');
    if !stuff.contains(&'-') {
        return stuff.iter().copied().map(escape).collect();
    }
    let length = stuff.len();
    let mut chunks: Vec<Vec<char>> = Vec::new();
    let mut start = 0usize;
    let mut search = if stuff[0] == '!' { 2 } else { 1 };
    while search < length {
        match (search..length).find(|index| stuff[*index] == '-') {
            Some(at) => {
                chunks.push(stuff[start..at].to_vec());
                start = at + 1;
                search = at + 3;
            }
            None => break,
        }
    }
    let tail = &stuff[start.min(length)..];
    if !tail.is_empty() {
        chunks.push(tail.to_vec());
    } else if let Some(last) = chunks.last_mut() {
        // A trailing dash is a member, not a range separator.
        last.push('-');
    }
    // Remove empty ranges: `[z-a]` never matches, and `[a--z]` collapses to `z`.
    let mut index = chunks.len();
    while index > 1 {
        index -= 1;
        let (left, right) = (chunks[index - 1].clone(), chunks[index].clone());
        let (Some(low), Some(high)) = (left.last(), right.first()) else {
            continue;
        };
        if low > high {
            let mut merged: Vec<char> = left[..left.len() - 1].to_vec();
            merged.extend(right.iter().skip(1));
            chunks[index - 1] = merged;
            chunks.remove(index);
        }
    }
    let mut atoms: Vec<(char, bool)> = Vec::new();
    for (position, chunk) in chunks.iter().enumerate() {
        if position > 0 {
            atoms.push(('-', false));
        }
        atoms.extend(chunk.iter().copied().map(escape));
    }
    // A leading `^` or `[` is escaped by Python, so it is a member and never a
    // regex negation or a nested class.
    if let Some((first, false)) = atoms.first().copied()
        && (first == '^' || first == '[')
    {
        atoms[0] = (first, true);
    }
    atoms
}

/// One regex class body against `letter`: ranges and literal members.
///
/// A range is `atom, ('-', false), atom` exactly as the translated regex reads
/// it. The *start* atom may be escaped: `fnmatch._translate` escapes `\` and a
/// leading `[`/`^`, and a range can still start at one (`[!--z]` is
/// `[^\--z]`, `[[-_]` is `[\[-_]`, `[_\-_]` is `[_\\-_]`). Refusing to start a
/// range there read those classes as single members and made a negated class
/// match characters Python rejects.
fn class_contains(letter: &char, atoms: &[(char, bool)]) -> bool {
    let mut matched = false;
    let mut index = 0usize;
    while index < atoms.len() {
        let (start, _) = atoms[index];
        index += 1;
        if index + 1 < atoms.len() && atoms[index] == ('-', false) {
            let (end, _) = atoms[index + 1];
            // A reversed range is a regex error in Python, which fails the round
            // there; here it matches nothing, which fails the same round with
            // "outside the plan's files".
            if *letter >= start && *letter <= end {
                matched = true;
            }
            index += 2;
            continue;
        }
        if start == *letter {
            matched = true;
        }
    }
    matched
}

/// `[f[2:] if f.startswith("./") else f for f in (str(x) for x in plan["files"] or [])]`.
fn plan_allow(plan: &Value) -> Vec<String> {
    plan.get("files")
        .filter(|value| value.is_truthy())
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|item| {
            let text = pytext::py_str(item);
            match text.strip_prefix("./") {
                Some(rest) => rest.to_string(),
                None => text,
            }
        })
        .collect()
}

/// `okp(p)`: the plan's files, with `.github/` and agent config restricted to
/// exact matches.
fn allowed_path(path: &str, allow: &[String]) -> bool {
    if path.starts_with(".github/") || is_agent_config(path) {
        return allow.iter().any(|entry| entry == path);
    }
    allow.iter().any(|entry| {
        path == entry
            || (entry.ends_with('/') && path.starts_with(entry.as_str()))
            || fnmatch_case(path, entry)
    })
}

/// `git -C worktree …`: the raw stdout bytes.
///
/// Paths are bytes, not text: a lossy decode turns a path the checkout really
/// has into a `git` argument that matches nothing, and the caller then reads the
/// miss as "no change". Only [`utf8_text`] may turn these bytes into a string.
fn git_in(worktree: &Path, argv: &[&std::ffi::OsStr]) -> Vec<u8> {
    Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(argv)
        .output()
        .map(|output| output.stdout)
        .unwrap_or_default()
}

/// The UTF-8 text of a `git` answer (`rev-parse` and `diff` of a path that was
/// already checked to be UTF-8).
fn utf8_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// CPython's `re.IGNORECASE` fold for a whole name ([`pytext::ignore_case`]).
fn fold_name(text: &str) -> String {
    text.chars().map(pytext::ignore_case).collect()
}

/// Lockfiles changed by the implementer that were not explicitly named by exact
/// path in `plan.files`. Directory prefixes and globs never unlock a lockfile.
fn unexpected_lockfiles<'a>(changes: &'a [(String, String)], allow: &[String]) -> Vec<&'a String> {
    changes
        .iter()
        .filter(|(_, path)| is_lockfile(path) && !allow.iter().any(|entry| entry == path))
        .map(|(_, path)| path)
        .collect()
}

/// A lockfile basename under the reaper's case-folded comparison.
pub(crate) fn is_lockfile(path: &str) -> bool {
    let name = fold_name(&pytext::basename(Path::new(path)));
    LOCKS.iter().any(|lock| fold_name(lock) == name)
}

/// A `package.json` basename under the reaper's case-folded comparison.
///
/// `Package.json`, `pacKage.json` (U+212A) and `package.jſon` (U+017F) all fold
/// onto `package.json`, so a case-insensitive filesystem cannot hide a manifest
/// from the dependency guard.
pub(crate) fn is_package_manifest(path: &str) -> bool {
    fold_name(&pytext::basename(Path::new(path))) == "package.json"
}

/// Objects sorted by key, recursively, so formatting and key order never look
/// like a dependency change.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                sorted.insert(key.clone(), canonical(map.get(key).unwrap_or(&Value::Null)));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// Record one override/resolution/patch/bundle field: per-key entries when it is
/// an object, the whole value otherwise, so a malformed array replacement fails.
fn record_section(found: &mut BTreeMap<String, Value>, prefix: &str, value: &Value) {
    match value {
        Value::Object(map) => {
            for (key, entry) in map {
                found.insert(format!("{prefix}.{key}"), canonical(entry));
            }
        }
        other => {
            found.insert(prefix.to_string(), canonical(other));
        }
    }
}

/// Every dependency-bearing fact a `package.json` declares, `None` when the text
/// is unparseable or not a JSON object.
///
/// An empty blob is an empty manifest. Sections that are not objects record the
/// section key itself, so replacing a malformed section can never pass as a
/// removal. Install/prepare hooks under `scripts` are recorded because they
/// execute arbitrary commands at install.
fn manifest_guard(text: &str) -> Option<BTreeMap<String, Value>> {
    let mut found: BTreeMap<String, Value> = BTreeMap::new();
    if text.is_empty() {
        return Some(found);
    }
    let Value::Object(document) = pytext::loads(text)? else {
        return None;
    };
    for section in DEP_SECTIONS {
        match document.get(section) {
            None => {}
            Some(Value::Object(map)) => {
                for (name, value) in map {
                    found.insert(format!("{section}.{name}"), canonical(value));
                }
            }
            Some(value) => {
                found.insert(section.to_string(), canonical(value));
            }
        }
    }
    for field in [
        "overrides",
        "resolutions",
        "patchedDependencies",
        "bundledDependencies",
        "bundleDependencies",
        "trustedDependencies",
        "packageManager",
    ] {
        if let Some(value) = document.get(field) {
            record_section(&mut found, field, value);
        }
    }
    if let Some(Value::Object(pnpm)) = document.get("pnpm") {
        for field in [
            "overrides",
            "patchedDependencies",
            "packageExtensions",
            "onlyBuiltDependencies",
        ] {
            if let Some(value) = pnpm.get(field) {
                record_section(&mut found, &format!("pnpm.{field}"), value);
            }
        }
    }
    if let Some(Value::Object(workspaces)) = document.get("workspaces") {
        for field in ["catalog", "catalogs"] {
            if let Some(value) = workspaces.get(field) {
                record_section(&mut found, &format!("workspaces.{field}"), value);
            }
        }
    }
    if let Some(Value::Object(scripts)) = document.get("scripts") {
        for hook in [
            "preinstall",
            "install",
            "postinstall",
            "preprepare",
            "prepare",
            "postprepare",
            "dependencies",
        ] {
            if let Some(value) = scripts.get(hook) {
                found.insert(format!("scripts.{hook}"), canonical(value));
            }
        }
    }
    Some(found)
}

/// The keys a manifest gained or whose canonical value changed. Removals and
/// unrelated edits (`version`, `scripts.test`, reordered keys) are allowed.
fn changed_manifest(
    previous: &BTreeMap<String, Value>,
    current: &BTreeMap<String, Value>,
) -> Vec<String> {
    let mut keys: Vec<String> = current
        .iter()
        .filter(|(key, value)| previous.get(key.as_str()).is_none_or(|old| old != *value))
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort();
    keys
}

/// True for a 40- or 64-char ASCII hex object id (SHA-1 or SHA-256).
///
/// Also rejects anything `cat-file` could read as an option or a revision.
fn is_git_oid(oid: &str) -> bool {
    (oid.len() == 40 || oid.len() == 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The metadata of one complete NUL-terminated `git -z` record whose path is
/// `expected_path` verbatim; `None` for a truncated record, a second record, an
/// invalid UTF-8 answer or a path that only matched a pathspec pattern.
fn single_nul_entry<'a>(stdout: &'a [u8], expected_path: &str) -> Option<&'a str> {
    let text = std::str::from_utf8(stdout).ok()?;
    let body = text.strip_suffix('\0')?;
    if body.contains('\0') {
        return None;
    }
    let (meta, entry_path) = body.split_once('\t')?;
    if entry_path != expected_path {
        return None;
    }
    Some(meta)
}

/// The exact blob `oid` as text; `None` when the id is not an object id or git
/// cannot read it. `cat-file` takes a bare object id, so no path or revision
/// syntax can redirect the read.
fn git_blob_text(worktree: &Path, oid: &str) -> Option<String> {
    if !is_git_oid(oid) {
        return None;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["cat-file", "blob", oid])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(utf8_text(&output.stdout))
}

/// `HEAD:<path>` as the manifest guard sees it; empty text for a file that HEAD
/// does not hold, `None` when HEAD or git cannot be read.
///
/// The path is looked up with `--literal-pathspecs` and `--`, then matched
/// verbatim, so brackets, globs and `:(magic)` stay literal.
fn head_manifest(worktree: &Path, path: &str) -> Option<BTreeMap<String, Value>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["--literal-pathspecs", "ls-tree", "-z", "HEAD", "--"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    if output.stdout.is_empty() {
        return Some(BTreeMap::new());
    }
    let meta = single_nul_entry(&output.stdout, path)?;
    let mut fields = meta.split(' ');
    let mode = fields.next()?;
    let object_type = fields.next()?;
    let oid = fields.next()?;
    if fields.next().is_some()
        || object_type != "blob"
        || !matches!(mode, "100644" | "100755")
        || !is_git_oid(oid)
    {
        return None;
    }
    manifest_guard(&git_blob_text(worktree, oid)?)
}

/// The mode and object id of the one stage-0 index entry for `path`; `None` when
/// the index does not hold exactly one stage-0 entry or `git ls-files` failed.
fn staged_blob_entry(worktree: &Path, path: &str) -> Option<(String, String)> {
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["--literal-pathspecs", "ls-files", "-s", "-z", "--"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let meta = single_nul_entry(&output.stdout, path)?;
    let mut fields = meta.split(' ');
    let mode = fields.next()?;
    let oid = fields.next()?;
    let stage = fields.next()?;
    if fields.next().is_some() || stage != "0" || !is_git_oid(oid) {
        return None;
    }
    Some((mode.to_string(), oid.to_string()))
}

/// The staged index blob as the manifest guard sees it.
///
/// The index entry must be one stage-0 regular file (`100644`/`100755`): a
/// staged symlink or gitlink cannot hide a dependency change behind a clean
/// working file. A failed `git ls-files` or `git cat-file` fails closed.
fn staged_manifest(worktree: &Path, path: &str) -> Result<BTreeMap<String, Value>, String> {
    let Some((mode, oid)) = staged_blob_entry(worktree, path) else {
        return Err(format!("package.json is not a regular file: {path}"));
    };
    if !matches!(mode.as_str(), "100644" | "100755") {
        return Err(format!("package.json is not a regular file: {path}"));
    }
    git_blob_text(worktree, &oid)
        .and_then(|text| manifest_guard(&text))
        .ok_or_else(|| format!("package.json is not parseable: {path}"))
}

/// A guarded manifest difference, or `None` when the two documents agree.
fn manifest_problem(
    current: Option<BTreeMap<String, Value>>,
    previous: Option<BTreeMap<String, Value>>,
    path: &str,
) -> Option<String> {
    let (Some(current), Some(previous)) = (current, previous) else {
        return Some(format!("package.json is not parseable: {path}"));
    };
    let changed = changed_manifest(&previous, &current);
    if changed.is_empty() {
        None
    } else {
        Some(format!("new or changed dependency: {}", changed.join(",")))
    }
}

/// One changed `package.json`: check the staged index blob as well as the
/// working tree, so `MD`/`AD`/`MM`/`AM` cannot hide a dependency change behind a
/// working-tree delete. `Err(())` is an unreadable working file (exit 1).
fn manifest_violation(
    worktree: &Path,
    status: &str,
    path: &str,
    regular: &dyn Fn(&Path) -> Option<bool>,
) -> Result<Option<String>, ()> {
    let bytes = status.as_bytes();
    let index = bytes.first().copied().unwrap_or(b' ');
    let working = bytes.get(1).copied().unwrap_or(b' ');
    // A staged blob (`M `, `MD`, `AD`, `MM`, `AM`) is guarded even when the
    // working tree deletes the file, because the index is what a commit keeps.
    if index != b' ' && index != b'?' && index != b'D' {
        let current = match staged_manifest(worktree, path) {
            Ok(current) => current,
            Err(problem) => return Ok(Some(problem)),
        };
        let problem = manifest_problem(Some(current), head_manifest(worktree, path), path);
        if problem.is_some() {
            return Ok(problem);
        }
    }
    // A staged deletion (`D `) or a working-tree deletion leaves no manifest to
    // read; `git rm --cached` still emits a `??` entry for the working file.
    if working == b'D' || (index == b'D' && working == b' ') {
        return Ok(None);
    }
    let full = worktree.join(path);
    if regular(&full) != Some(true) {
        return Ok(Some(format!("package.json is not a regular file: {path}")));
    }
    let Some(current_text) = pytext::read_text(&full) else {
        return Err(());
    };
    let previous = if status == "??" {
        Some(BTreeMap::new())
    } else {
        head_manifest(worktree, path)
    };
    Ok(manifest_problem(
        manifest_guard(&current_text),
        previous,
        path,
    ))
}

/// The added lines of one changed path (`??` reads the file).
///
/// `Err` is `open(...).read()`'s failure (an unreadable untracked file) or a
/// failed `git diff` invocation (unspawnable git, unborn HEAD, corrupt or
/// non-git worktree). Python raises on the read, so the round fails; a failed
/// diff would otherwise read as `""` and report "no skip marker" for text git
/// never produced.
fn added(
    status: &str,
    path: &str,
    worktree: &Path,
    regular: &dyn Fn(&Path) -> Option<bool>,
) -> Result<String, ()> {
    let full = worktree.join(path);
    if status == "??" {
        return if regular(&full) == Some(true) {
            pytext::read_text(&full).ok_or(())
        } else {
            Ok(String::new())
        };
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["--literal-pathspecs", "diff", "-U0", "HEAD", "--"])
        .arg(path)
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    // The path was validated as UTF-8 before the call, so the diff body is text.
    Ok(utf8_text(&output.stdout)
        .lines()
        .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
        .map(|line| line[1..].to_string())
        .collect::<Vec<_>>()
        .join("\n"))
}

struct FinalParams<'a> {
    evid: &'a Path,
    worktree: &'a Path,
    plan_path: &'a Path,
    tag: &'a str,
    step: &'a str,
    round: &'a str,
    plan_sha: &'a str,
    tier: &'a str,
    route: &'a str,
    model: &'a str,
    effort: &'a str,
    session: &'a str,
    tin: &'a str,
    tout: &'a str,
    cost: &'a str,
    forced: &'a str,
    base: &'a str,
    account: Option<String>,
    provenance_mode: Option<String>,
    parent_thread_id: Option<String>,
}

fn run_final_checks(
    setup: &Setup,
    params: &FinalParams<'_>,
) -> Result<(String, String), (u8, String)> {
    let evid = params.evid;
    let worktree = params.worktree;
    let plan_path = params.plan_path;
    let tag = params.tag;
    let step = params.step;
    let round = params.round;
    let plan_sha = params.plan_sha;
    let tier = params.tier;
    let route = params.route;
    let model = params.model;
    let effort = params.effort;
    let session = params.session;
    let tin = params.tin;
    let tout = params.tout;
    let cost = params.cost;
    let forced = params.forced;
    let base = params.base;
    if route.is_empty() {
        return Err((2, "implement_lib.py: final: route is empty".to_string()));
    }
    let implementer = setup
        .route(Some(route))
        .map_err(|problem| (2, format!("implement_lib.py: final: {problem}")))?;
    let regular = |path: &Path| -> Option<bool> {
        fs::symlink_metadata(path)
            .ok()
            .map(|meta| meta.file_type().is_file())
    };

    let plan =
        plan_required(plan_path).map_err(|problem| (1, format!("implement_lib.py: {problem}")))?;
    let allow = plan_allow(&plan);

    let status_bytes = git_in(
        worktree,
        &[
            std::ffi::OsStr::new("status"),
            std::ffi::OsStr::new("--porcelain=v1"),
            std::ffi::OsStr::new("-z"),
            std::ffi::OsStr::new("--no-renames"),
            std::ffi::OsStr::new("--untracked-files=all"),
        ],
    );
    let mut changes: Vec<(String, String)> = Vec::new();
    let mut unreadable_path: Option<String> = None;
    for entry in status_bytes.split(|byte| *byte == b'\0') {
        let Some(code) = entry.get(..2) else { continue };
        let Some(raw_path) = entry.get(3..) else {
            continue;
        };
        if raw_path.is_empty() || raw_path.starts_with(b".impl/") {
            continue;
        }
        let code = String::from_utf8_lossy(code).into_owned();
        match std::str::from_utf8(raw_path) {
            // Every later `git` argument and every plan-file comparison is text,
            // and a lossy name would compare against the wrong path.
            Ok(path) => changes.push((code, path.to_string())),
            Err(_) => {
                unreadable_path = Some(String::from_utf8_lossy(raw_path).into_owned());
            }
        }
    }

    let impl_dir = worktree.join(".impl");
    let result_path = impl_dir.join("result.json");
    let escalation_path = impl_dir.join("escalation.md");
    let result_copy = evid.join(format!("impl-{tag}-result.json"));
    let escalation_copy = evid.join(format!("escalation-{tag}.md"));
    let mut why = if forced == "-" {
        String::new()
    } else {
        forced.to_string()
    };
    if why.is_empty()
        && let Some(path) = &unreadable_path
    {
        why = format!("a changed path is not valid UTF-8: {path}");
    }
    if why.is_empty()
        && utf8_text(&git_in(
            worktree,
            &[
                std::ffi::OsStr::new("rev-parse"),
                std::ffi::OsStr::new("HEAD"),
            ],
        ))
        .trim()
            != base
    {
        why = "HEAD moved: the implementer changed git history".to_string();
    }
    if why.is_empty()
        && (impl_dir
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink())
            || !impl_dir.is_dir()
            || regular(&result_path) == Some(false)
            || regular(&escalation_path) == Some(false))
    {
        why = ".impl is not a real dir, or result.json/escalation.md is not a regular file"
            .to_string();
    }
    let mut result: Option<Value> = None;
    if why.is_empty() {
        if regular(&result_path) == Some(true) {
            result = pytext::read_text(&result_path).and_then(|text| pytext::loads(&text));
        }
        let valid = result.as_ref().is_some_and(|value| {
            value.is_object()
                && value
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|status| status == "done" || status == "escalate")
        });
        if !valid {
            why = "missing or invalid .impl/result.json".to_string();
        }
    }
    let outside: Vec<&String> = changes
        .iter()
        .filter(|(_, path)| !allowed_path(path, &allow) || path.ends_with('/'))
        .map(|(_, path)| path)
        .collect();
    if why.is_empty() && !outside.is_empty() {
        why = format!(
            "scope: outside the plan's files: {}",
            outside
                .iter()
                .take(10)
                .map(|path| path.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    let locks = unexpected_lockfiles(&changes, &allow);
    if why.is_empty() && !locks.is_empty() {
        why = format!(
            "lockfile changed: {}",
            locks
                .iter()
                .map(|path| path.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    if why.is_empty() {
        for (status, path) in &changes {
            if !is_package_manifest(path) {
                continue;
            }
            match manifest_violation(worktree, status, path, &regular) {
                Ok(None) => {}
                Ok(Some(problem)) => {
                    why = problem;
                    break;
                }
                Err(()) => {
                    return Err((
                        1,
                        format!("implement_lib.py: final: PermissionError: cannot read {path}"),
                    ));
                }
            }
        }
    }
    if why.is_empty() {
        let deleted: Vec<&String> = changes
            .iter()
            .filter(|(status, path)| status.contains('D') && is_test_path(path))
            .map(|(_, path)| path)
            .collect();
        if !deleted.is_empty() {
            why = format!(
                "deleted test: {}",
                deleted
                    .iter()
                    .map(|path| path.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
    }
    if why.is_empty() {
        for (status, path) in &changes {
            if status.contains('D') || !is_test_path(path) {
                continue;
            }
            let text = match added(status, path, worktree, &regular) {
                Ok(text) => text,
                Err(()) => {
                    return Err((
                        1,
                        format!("implement_lib.py: final: PermissionError: cannot read {path}"),
                    ));
                }
            };
            if has_skip_marker(&text) {
                why = "skip marker added in a test file".to_string();
                break;
            }
        }
    }
    let result_status = result
        .as_ref()
        .and_then(|value| value.get("status"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if why.is_empty()
        && result_status.as_deref() == Some("escalate")
        && regular(&escalation_path) != Some(true)
    {
        why = "escalate without .impl/escalation.md".to_string();
    }
    let not_checked = match result.as_ref().and_then(|value| value.get("not_checked")) {
        Some(value) => value.clone(),
        None => Value::Array(Vec::new()),
    };
    if why.is_empty() && !not_checked.is_array() {
        why = "not_checked in .impl/result.json is not a list".to_string();
    }
    let sanity = if why.is_empty() {
        run_sanity(worktree, base).map_err(|problem| {
            (
                1,
                format!("implement_lib.py: final: sanity check failed: {problem}"),
            )
        })?
    } else {
        SanityReport::default()
    };
    if why.is_empty() && !sanity.hard.is_empty() {
        why = format!("sanity check failed: {}", sanity.hard.join("; "));
    }
    let state = if why.is_empty() {
        result_status.clone().unwrap_or_default()
    } else {
        "failed".to_string()
    };
    for (source, destination) in [
        (&result_path, &result_copy),
        (&escalation_path, &escalation_copy),
    ] {
        if regular(source) == Some(true)
            && let Err(error) = fs::copy(source, destination)
        {
            return Err((
                1,
                format!(
                    "implement_lib.py: final: cannot copy {} to {}: {error}",
                    source.display(),
                    destination.display()
                ),
            ));
        }
    }
    let mut files: Vec<String> = changes.iter().map(|(_, path)| path.clone()).collect();
    files.sort();
    let tests = match result.as_ref().and_then(|value| value.get("tests_run")) {
        Some(value) => value.clone(),
        None => Value::Array(Vec::new()),
    };
    let not_checked = if not_checked.is_array() {
        not_checked
    } else {
        Value::Array(Vec::new())
    };

    let account_val = params
        .account
        .clone()
        .unwrap_or_else(|| implementer.driver_kind.clone());
    let mut document = Map::new();
    document.insert("step".into(), Value::String(step.to_string()));
    document.insert("round".into(), Value::String(round.to_string()));
    document.insert("plan_sha256".into(), Value::String(plan_sha.to_string()));
    document.insert("tier".into(), Value::String(tier.to_string()));
    document.insert("route".into(), Value::String(route.to_string()));
    document.insert("model".into(), Value::String(model.to_string()));
    document.insert("effort".into(), Value::String(effort.to_string()));
    document.insert("status".into(), Value::String(state.clone()));
    document.insert("reason".into(), Value::String(why.clone()));
    document.insert("session_id".into(), Value::String(session.to_string()));
    document.insert(
        "files".into(),
        Value::Array(files.iter().cloned().map(Value::String).collect()),
    );
    document.insert("input_tokens".into(), Value::String(tin.to_string()));
    document.insert("output_tokens".into(), Value::String(tout.to_string()));
    document.insert("cost_usd".into(), Value::String(cost.to_string()));
    document.insert(
        "provider".into(),
        Value::String(implementer.provider.clone()),
    );
    document.insert(
        "driver_kind".into(),
        Value::String(implementer.driver_kind.clone()),
    );
    document.insert("account".into(), Value::String(account_val));
    if let Some(mode) = &params.provenance_mode {
        document.insert("provenance_mode".into(), Value::String(mode.clone()));
    }
    if let Some(parent) = &params.parent_thread_id {
        document.insert("parent_thread_id".into(), Value::String(parent.clone()));
    }
    if !sanity.warnings.is_empty() {
        document.insert(
            "sanity_warnings".into(),
            Value::Array(sanity.warnings.iter().cloned().map(Value::String).collect()),
        );
    }
    document.insert("tests_run".into(), tests);
    document.insert("not_checked".into(), not_checked);
    document.insert(
        "escalation".into(),
        Value::String(if escalation_copy.is_file() {
            escalation_copy.display().to_string()
        } else {
            String::new()
        }),
    );
    let rendered = pyjson::dumps(
        &Value::Object(document),
        &DumpOpts {
            indent: Some(1),
            ..DumpOpts::default()
        },
    );
    let report = evid.join(format!("impl-{tag}.json"));
    if let Err(error) = fs::write(&report, rendered) {
        return Err((
            1,
            format!(
                "implement_lib.py: final: cannot write {}: {error}",
                report.display()
            ),
        ));
    }

    let fields = RowFields {
        step: step.to_string(),
        round: round.to_string(),
        plan_sha256: plan_sha.to_string(),
        tier: tier.to_string(),
        route: route.to_string(),
        model: model.to_string(),
        effort: effort.to_string(),
        status: state.clone(),
        reason: why.clone(),
        session_id: session.to_string(),
        files: files.iter().cloned().map(Value::String).collect(),
        input_tokens: tin.to_string(),
        output_tokens: tout.to_string(),
        cost_usd: cost.to_string(),
        account: params.account.clone(),
        provenance_mode: params.provenance_mode.clone(),
        parent_thread_id: params.parent_thread_id.clone(),
    };
    if let Err(problem) = log_row(evid, &fields, implementer) {
        return Err((1, format!("implement_lib.py: final: {problem}")));
    }

    let summary = one(&why);
    Ok((
        state,
        if summary.is_empty() {
            "-".to_string()
        } else {
            summary
        },
    ))
}

fn final_command(setup: &Setup, argv: &[String]) -> u8 {
    let Some(
        [
            ev,
            wt,
            plan_path,
            tag,
            step,
            round,
            plan_sha,
            tier,
            route,
            model,
            effort,
            session,
            tin,
            tout,
            cost,
            forced,
            base,
        ],
    ) = argv.get(..17)
    else {
        eprintln!(
            "implement_lib.py: final needs EVID WT PLAN TAG STEP ROUND PS TIER ROUTE MODEL EFFORT SID TIN TOUT COST FORCED BASE"
        );
        return 2;
    };
    let params = FinalParams {
        evid: Path::new(ev),
        worktree: Path::new(wt),
        plan_path: Path::new(plan_path),
        tag,
        step,
        round,
        plan_sha,
        tier,
        route,
        model,
        effort,
        session,
        tin,
        tout,
        cost,
        forced,
        base,
        account: None,
        provenance_mode: None,
        parent_thread_id: None,
    };
    match run_final_checks(setup, &params) {
        Ok((state, summary)) => {
            println!("{state}\t{summary}");
            0
        }
        Err((code, message)) => {
            eprintln!("{message}");
            code
        }
    }
}

fn fallback_handoff_command(setup: &Setup, argv: &[String]) -> u8 {
    let Some([evid, step, round, tier, brief]) = argv.get(..5) else {
        eprintln!("implement_lib.py: fallback-handoff needs EVID STEP ROUND TIER BRIEF");
        return 2;
    };
    let t3_routes: Vec<&routing::Implementer> = setup
        .implementers
        .iter()
        .filter(|imp| !imp.option_key.is_empty())
        .collect();
    if t3_routes.is_empty() {
        return 1;
    }
    for imp in &t3_routes {
        println!(
            "FALLBACK_DELEGATE route={} driver_kind={} model={} option_key={} effort={} brief={} step={} round={} tier={} record_cmd=\"EVID={} implement.sh --record-child {} --child-thread <id> --parent-thread <id> --step {}\"",
            imp.route,
            imp.driver_kind,
            imp.model,
            imp.option_key,
            imp.effort,
            brief,
            step,
            round,
            tier,
            evid,
            tier,
            step,
        );
    }
    let first = t3_routes[0];
    eprintln!(
        "implement.sh: all opencode routes unavailable; dispatch {} via T3 delegate_task (role=implementation, driverKind={}, providerInstanceId=<any live account from orchestrator_capabilities>, model={}, options={{{}:{}}}; rotate accounts on usage_limit), brief={}, then run: EVID={} implement.sh --record-child {} --child-thread <id> --parent-thread <id> --step {}",
        first.route,
        first.driver_kind,
        first.model,
        first.option_key,
        first.effort,
        brief,
        evid,
        tier,
        step,
    );
    0
}

fn save_discarded_patch(worktree: &Path, base: &str, out: &Path) {
    let mut patch = git_in(
        worktree,
        &[
            std::ffi::OsStr::new("status"),
            std::ffi::OsStr::new("--porcelain"),
            std::ffi::OsStr::new("--untracked-files=all"),
        ],
    );
    patch.extend_from_slice(&git_in(
        worktree,
        &[
            std::ffi::OsStr::new("diff"),
            std::ffi::OsStr::new("--binary"),
            std::ffi::OsStr::new(base),
        ],
    ));
    let _ = fs::write(out, patch);
}

fn reset_worktree_to_base(worktree: &Path, base: &str, bootstrap: &str, evid: &Path) -> bool {
    let _ = fs::remove_dir_all(worktree.join(".impl"));
    let ok = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["reset", "--hard", "-q"])
        .status()
        .is_ok_and(|s| s.success())
        && Command::new("git")
            .arg("-C")
            .arg(worktree)
            .args(["checkout", "-q", "-f", "--detach", base])
            .status()
            .is_ok_and(|s| s.success())
        && Command::new("git")
            .arg("-C")
            .arg(worktree)
            .args(["clean", "-ffdxq"])
            .status()
            .is_ok_and(|s| s.success());
    if !ok {
        return false;
    }
    if bootstrap != "none" {
        let log = evid.join("impl-bootstrap.log");
        if let Ok(file) = fs::OpenOptions::new().create(true).append(true).open(&log) {
            let err_file = file.try_clone().ok();
            let mut cmd = Command::new("bash");
            cmd.args(["-c", bootstrap])
                .current_dir(worktree)
                .stdout(file);
            if let Some(ef) = err_file {
                cmd.stderr(ef);
            }
            return cmd.status().is_ok_and(|s| s.success());
        }
        return false;
    }
    true
}

fn record_child_command(setup: &Setup, argv: &[String]) -> u8 {
    macro_rules! die {
        ($($arg:tt)*) => {{
            eprintln!("implement.sh: record-child: {}", format!($($arg)*));
            return 2;
        }};
    }
    let Some([evid_raw, tier]) = argv.get(..2) else {
        die!(
            "usage: EVID=<dir> implement.sh --record-child <low|medium|high> --child-thread <id> --parent-thread <id> [--step NAME] [--route ROUTE] [--base SHA] [--bootstrap CMD]"
        );
    };
    if !matches!(tier.as_str(), "low" | "medium" | "high") {
        die!("bad tier: {tier}");
    }
    let mut child_thread: Option<String> = None;
    let mut parent_thread: Option<String> = None;
    let mut step: Option<String> = None;
    let mut route_arg: Option<String> = None;
    let mut base_arg: Option<String> = None;
    let mut bootstrap_arg: Option<String> = None;
    let mut index = 2usize;
    while index < argv.len() {
        let argument = argv[index].clone();
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (argument.clone(), None),
        };
        let slot: &mut Option<String> = match name.as_str() {
            "--child-thread" => &mut child_thread,
            "--parent-thread" => &mut parent_thread,
            "--step" => &mut step,
            "--route" => &mut route_arg,
            "--base" => &mut base_arg,
            "--bootstrap" => &mut bootstrap_arg,
            other => die!("unknown argument: {other}"),
        };
        let value = match flag_value(argv, &mut index, &name, &inline) {
            Ok(value) => value,
            Err(problem) => die!("{problem}"),
        };
        if let Err(problem) = set_once(slot, &name, value) {
            die!("{problem}");
        }
        index += 1;
    }
    let Some(child_thread) = child_thread else {
        die!("--child-thread is required");
    };
    let Some(parent_thread) = parent_thread else {
        die!("--parent-thread is required");
    };
    if child_thread == parent_thread {
        die!("child thread id equals the parent thread id");
    }
    let step = step.unwrap_or_else(|| "main".to_string());
    if step.is_empty()
        || !step
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        die!("bad step name: {step}");
    }
    let bootstrap = bootstrap_arg.unwrap_or_else(|| "none".to_string());
    let evid = PathBuf::from(evid_raw);
    if !evid.is_dir() {
        die!("EVID is not a directory: {evid_raw}");
    }
    // Validate linked git worktree at cwd.
    let cwd = match std::env::current_dir() {
        Ok(dir) => crate::task_protocol::realpath(&dir),
        Err(error) => die!("cannot read cwd: {error}"),
    };
    let wt_raw = utf8_text(&git_in(
        &cwd,
        &[
            std::ffi::OsStr::new("rev-parse"),
            std::ffi::OsStr::new("--show-toplevel"),
        ],
    ));
    let wt_str = wt_raw.trim();
    if wt_str.is_empty() {
        die!("not inside a git worktree");
    }
    let wt = crate::task_protocol::realpath(Path::new(wt_str));
    if cwd != wt {
        die!("run from the worktree root: {}", wt.display());
    }
    let gd_raw = utf8_text(&git_in(
        &wt,
        &[
            std::ffi::OsStr::new("rev-parse"),
            std::ffi::OsStr::new("--path-format=absolute"),
            std::ffi::OsStr::new("--git-dir"),
        ],
    ));
    let gc_raw = utf8_text(&git_in(
        &wt,
        &[
            std::ffi::OsStr::new("rev-parse"),
            std::ffi::OsStr::new("--path-format=absolute"),
            std::ffi::OsStr::new("--git-common-dir"),
        ],
    ));
    let gd = crate::task_protocol::realpath(Path::new(gd_raw.trim()));
    let gc = crate::task_protocol::realpath(Path::new(gc_raw.trim()));
    if gd_raw.trim().is_empty() || gc_raw.trim().is_empty() || gd == gc {
        die!("not a linked worktree (create one with git worktree add --detach)");
    }
    // Resolve target T3 implementer route.
    let (tier_idx, imp) = match &route_arg {
        Some(name) => {
            let Some((idx, route)) = setup
                .implementers
                .iter()
                .enumerate()
                .find(|(_, candidate)| candidate.route == *name)
            else {
                die!(
                    "route {} is not a configured implementer route",
                    pytext::py_repr_str(name)
                );
            };
            if route.option_key.is_empty() || idx == 0 {
                die!("route {} is not a T3 delegate implementer fallback", name);
            }
            (idx, route)
        }
        None => {
            let Some((idx, route)) = setup
                .implementers
                .iter()
                .enumerate()
                .find(|(idx, candidate)| *idx > 0 && !candidate.option_key.is_empty())
            else {
                die!("no T3 delegate implementer fallback route is configured in routing.json");
            };
            (idx, route)
        }
    };

    // Resolve active plan and round.
    let (pf, ps, round, counted) = match plan_resolve(setup, &evid, &step, Some(tier)) {
        Ok(info) => info,
        Err(problem) => die!("{problem}"),
    };
    if counted >= 3 {
        eprintln!(
            "implement.sh: 3 rounds for step {step} on this plan; re-plan through gate.sh plan"
        );
        return 4;
    }
    let ps_short = &ps[..ps.len().min(8)];
    let tag = format!("{step}-r{round}-{ps_short}");
    let base_file = evid.join(format!("impl-{tag}-base.sha"));
    let base = match base_arg {
        Some(b) => b,
        None => {
            if regular_non_symlink(&base_file)
                && let Some(text) = pytext::read_text(&base_file)
                && !text.trim().is_empty()
            {
                text.trim().to_string()
            } else {
                utf8_text(&git_in(
                    &wt,
                    &[
                        std::ffi::OsStr::new("rev-parse"),
                        std::ffi::OsStr::new("HEAD"),
                    ],
                ))
                .trim()
                .to_string()
            }
        }
    };
    if base.is_empty() {
        die!("cannot determine BASE commit");
    }

    // Exhaustion-only & replay check against EVID/impl.log.
    let log_rows = match rows(&evid.join("impl.log")) {
        Ok(r) => r,
        Err(problem) => die!("cannot read impl.log: {problem}"),
    };
    let round_of = |row: &Value| -> i64 {
        match row.get("round") {
            Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
            _ => 0,
        }
    };
    let target_key = (step.clone(), round as i64, ps.clone());
    let mut unavailable_tiers: BTreeSet<usize> = BTreeSet::new();
    let mut tried_accounts: BTreeSet<String> = BTreeSet::new();
    for entry in &log_rows {
        let Some(row) = entry.as_ref().filter(|v| v.is_object()) else {
            continue;
        };
        if row.get("session_id").and_then(Value::as_str) == Some(child_thread.as_str()) {
            die!("child thread id {child_thread} was already recorded in impl.log");
        }
        let route_val = row.get("route");
        let status_str = row.get("status").and_then(Value::as_str).unwrap_or("");
        let empty_route = match route_val {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };
        if empty_route && matches!(status_str, "start" | "discarded") {
            unavailable_tiers.clear();
            tried_accounts.clear();
            continue;
        }
        let row_key = (
            row.get("step")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            round_of(row),
            row.get("plan_sha256")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
        if row_key != target_key || status_str != "unavailable" {
            continue;
        }
        let Some(rname) = route_val.and_then(Value::as_str) else {
            continue;
        };
        if let Some((idx, candidate)) = setup
            .implementers
            .iter()
            .enumerate()
            .find(|(_, c)| c.route == rname)
            && row.get("model").and_then(Value::as_str) == Some(candidate.model.as_str())
            && row.get("effort").and_then(Value::as_str) == Some(candidate.effort.as_str())
        {
            let justified = idx == 0 || (0..idx).all(|e| unavailable_tiers.contains(&e));
            if justified {
                unavailable_tiers.insert(idx);
                if idx == tier_idx
                    && let Some(acct) = row.get("account").and_then(Value::as_str)
                    && !acct.is_empty()
                {
                    tried_accounts.insert(acct.to_string());
                }
            }
        }
    }
    for (earlier, candidate) in setup.implementers.iter().enumerate().take(tier_idx) {
        if !unavailable_tiers.contains(&earlier) {
            die!(
                "exhaustion-only failover: earlier implementer route {} has not logged unavailable for ({step}, round {round})",
                candidate.route
            );
        }
    }

    // T3 MCP provenance verification (reusing gate.rs helpers).
    let mut read_payload = Map::new();
    read_payload.insert("threadId".into(), Value::String(child_thread.clone()));
    read_payload.insert("view".into(), Value::String("activity".into()));
    read_payload.insert("maxCharsPerItem".into(), Value::from(20_000));
    let read = crate::gate::t3("t3_thread_read", &Value::Object(read_payload));
    let mut configure_payload = Map::new();
    configure_payload.insert("threadId".into(), Value::String(child_thread.clone()));
    let cfg = crate::gate::t3("t3_thread_configure", &Value::Object(configure_payload));
    let caps = crate::gate::t3("orchestrator_capabilities", &Value::Object(Map::new()));
    let (Some(read), Some(cfg)) = (read, cfg) else {
        die!("T3 MCP verification unavailable (t3_thread_read/t3_thread_configure)");
    };
    let Some(caps) = caps.filter(|v| v.get("providers").is_some_and(Value::is_array)) else {
        die!("T3 MCP verification unavailable (orchestrator_capabilities)");
    };
    let option_keys = routing::option_keys(&setup.cfg);
    let info = crate::gate::thread_info(&read, &cfg, &option_keys);
    let parent_actual = info.parent.as_str().unwrap_or("");
    if parent_actual.is_empty() || parent_actual != parent_thread {
        die!(
            "child thread parent {} does not match --parent-thread",
            pytext::py_repr(&info.parent)
        );
    }
    if info.refusal {
        eprintln!(
            "implement.sh: record-child: safety refusal on {}",
            imp.route
        );
        return 3;
    }
    let live = crate::gate::live_instances(&caps, &imp.driver_kind, &imp.model);
    let model_text = info.model.as_str().unwrap_or("");
    let instance_text = info.instance.as_str().unwrap_or("");

    // Multi-account usage_limit failover across ALL live instances of imp.driver_kind.
    if info.status_429
        || crate::gate::USAGE_PAT
            .iter()
            .any(|pat| info.meta.contains(pat) || info.notice.contains(pat))
    {
        if !instance_text.is_empty()
            && live.iter().any(|a| a == instance_text)
            && model_text == imp.model
        {
            crate::cooldown::set_best_effort(
                &crate::cooldown::gate_key(&imp.driver_kind, &imp.model, instance_text),
                "usage_limit",
                Some(&format!("{} {}", info.meta, info.notice)),
            );
        }
        let unavail_fields = RowFields {
            step: step.clone(),
            round: round.to_string(),
            plan_sha256: ps.clone(),
            tier: tier.clone(),
            route: imp.route.clone(),
            model: imp.model.clone(),
            effort: imp.effort.clone(),
            status: "unavailable".to_string(),
            reason: "usage_limit".to_string(),
            session_id: child_thread.clone(),
            files: Vec::new(),
            input_tokens: "0".to_string(),
            output_tokens: "0".to_string(),
            cost_usd: "0".to_string(),
            account: Some(if instance_text.is_empty() {
                "unknown".to_string()
            } else {
                instance_text.to_string()
            }),
            provenance_mode: Some("t3-verified".to_string()),
            parent_thread_id: Some(parent_thread.clone()),
        };
        if let Err(problem) = log_row(&evid, &unavail_fields, imp) {
            eprintln!("implement.sh: record-child: {problem}");
            return 1;
        }
        tried_accounts.insert(instance_text.to_string());
        let next = live.iter().find(|account| {
            if tried_accounts.contains(account.as_str()) {
                return false;
            }
            let cd_key = crate::cooldown::gate_key(&imp.driver_kind, &imp.model, account);
            !matches!(crate::cooldown::check(&cd_key, false), Ok(Some(_)))
        });
        if let Some(next_account) = next {
            eprintln!(
                "implement.sh: usage limit on {}; retry {} on {} {}",
                if instance_text.is_empty() {
                    "unknown"
                } else {
                    instance_text
                },
                imp.route,
                next_account,
                imp.model
            );
            return 2;
        }
        eprintln!(
            "implement.sh: {} quota exhausted on every live {} instance",
            imp.model, imp.driver_kind
        );
        return 3;
    }

    if info.status.as_str() != Some("completed") {
        die!(
            "child thread status is {}, not completed",
            pytext::py_repr(&info.status)
        );
    }
    if crate::gate::truthy(&info.run_status)
        && !crate::gate::status_is(
            &info.run_status,
            &["completed", "succeeded", "success", "done"],
        )
    {
        die!(
            "latest run status is {}, not completed",
            pytext::py_repr(&info.run_status)
        );
    }
    if !live.iter().any(|account| account == instance_text) {
        die!(
            "child account {} is not a live {} instance",
            pytext::py_repr(&info.instance),
            imp.driver_kind
        );
    }
    if model_text != imp.model {
        die!(
            "child model is {}, expected {}",
            pytext::py_repr(&info.model),
            imp.model
        );
    }
    let chosen = info
        .options
        .get(&imp.option_key)
        .filter(|v| crate::gate::truthy(v))
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));
    if chosen.as_str().unwrap_or("") != imp.effort {
        die!(
            "child {} is {}, expected {}",
            imp.option_key,
            pytext::py_repr(&chosen),
            imp.effort
        );
    }
    let suffix_model = if imp.executed_model_suffix.is_empty() {
        imp.model.clone()
    } else {
        format!(
            "{}{}",
            imp.model,
            imp.executed_model_suffix.replace("{effort}", &imp.effort)
        )
    };
    for seen in &info.seen {
        if !seen.model.is_empty() && seen.model != imp.model {
            die!(
                "observed model is {}, expected {}",
                pytext::py_repr_str(&seen.model),
                imp.model
            );
        }
        if !seen.executed.is_empty() {
            let allowed = if imp.executed_model_suffix.is_empty() {
                vec![imp.model.as_str()]
            } else {
                vec![imp.model.as_str(), suffix_model.as_str()]
            };
            if !allowed.contains(&seen.executed.as_str()) {
                die!(
                    "observed executed model is {}, expected {}",
                    pytext::py_repr_str(&seen.executed),
                    suffix_model
                );
            }
        }
        if !seen.effort.is_empty() && seen.effort != imp.effort {
            die!(
                "observed {} is {}, expected {}",
                imp.option_key,
                pytext::py_repr_str(&seen.effort),
                imp.effort
            );
        }
        if !seen.instance.is_empty()
            && (!live.iter().any(|account| account == &seen.instance)
                || (!seen.prior_fail && seen.instance != instance_text))
        {
            die!(
                "observed account {} disagrees with the modelSelection instance {}",
                pytext::py_repr_str(&seen.instance),
                pytext::py_repr(&info.instance)
            );
        }
    }

    let tin = integer(num_value(
        info.usage
            .get("inputTokens")
            .or_else(|| info.usage.get("input")),
    ))
    .unwrap_or(0)
    .to_string();
    let tout = integer(num_value(
        info.usage
            .get("outputTokens")
            .or_else(|| info.usage.get("output")),
    ))
    .unwrap_or(0)
    .to_string();
    let cost_val = num_value(info.usage.get("costUsd").or_else(|| info.usage.get("cost")));
    let max_cost = imp.max_cost_usd.as_f64().unwrap_or(0.0);
    if !cost_val.is_finite() || cost_val < 0.0 || cost_val > max_cost {
        eprintln!(
            "implement.sh: route {} hit its cost cap of {} USD ({})",
            imp.route,
            imp.max_cost_text(),
            pytext::py_float(cost_val)
        );
        return 3;
    }
    let cost = pytext::py_float(cost_val);

    let round_str = round.to_string();
    let params = FinalParams {
        evid: &evid,
        worktree: &wt,
        plan_path: &pf,
        tag: &tag,
        step: &step,
        round: &round_str,
        plan_sha: &ps,
        tier,
        route: &imp.route,
        model: &imp.model,
        effort: &imp.effort,
        session: &child_thread,
        tin: &tin,
        tout: &tout,
        cost: &cost,
        forced: "-",
        base: &base,
        account: Some(instance_text.to_string()),
        provenance_mode: Some("t3-verified".to_string()),
        parent_thread_id: Some(parent_thread),
    };
    let (state, summary) = match run_final_checks(setup, &params) {
        Ok(res) => res,
        Err((code, message)) => {
            eprintln!("{message}");
            return code;
        }
    };
    println!(
        "implement {} round {} route={} status={} reason={}",
        step, round, imp.route, state, summary
    );
    match state.as_str() {
        "done" => {
            let _ = fs::remove_dir_all(wt.join(".impl"));
            let _ = Command::new("git")
                .arg("-C")
                .arg(&wt)
                .args(["clean", "-ffdXq"])
                .status();
            let _ = fs::remove_file(&base_file);
            println!(
                "implement.sh: done. Conductor: read the full diff (git status; git diff HEAD) before running anything from it, then re-run the bootstrap."
            );
            0
        }
        "escalate" => {
            save_discarded_patch(
                &wt,
                &base,
                &evid.join(format!("impl-{tag}-{}-discarded.patch", imp.route)),
            );
            let _ = reset_worktree_to_base(&wt, &base, &bootstrap, &evid);
            println!(
                "implement.sh: escalated; read {}",
                evid.join(format!("escalation-{tag}.md")).display()
            );
            5
        }
        _ => {
            save_discarded_patch(
                &wt,
                &base,
                &evid.join(format!("impl-{tag}-{}-discarded.patch", imp.route)),
            );
            let _ = reset_worktree_to_base(&wt, &base, &bootstrap, &evid);
            1
        }
    }
}

// ---------------------------------------------------------------------------
// Local structural sanity and pre-gate audit notes
// ---------------------------------------------------------------------------

/// Hard and warning findings from [`run_sanity`].
#[derive(Debug, Default)]
pub struct SanityReport {
    pub hard: Vec<String>,
    pub warnings: Vec<String>,
}

fn git_output(worktree: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn is_nul_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|byte| *byte == 0)
}

fn is_binary_diff_text(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes)
        .lines()
        .any(|line| line.starts_with("Binary files ") && line.ends_with(" differ"))
}

fn added_lines_from_diff(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
        .map(|line| line[1..].to_string())
        .collect()
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_stray_temp(path: &str) -> bool {
    let name = basename(path);
    name == ".DS_Store"
        || name == "4913"
        || name.starts_with(".#")
        || name.ends_with('~')
        || [".swp", ".swo", ".swx", ".tmp", ".bak", ".orig", ".rej"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn conflict_start(line: &str) -> bool {
    line == "<<<<<<<" || line.starts_with("<<<<<<< ")
}

fn conflict_end(line: &str) -> bool {
    line == ">>>>>>>" || line.starts_with(">>>>>>> ")
}

fn is_comment_line(trimmed: &str) -> bool {
    ["//", "#", "/*", "*", "<!--", "-- "]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn is_doc_data_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".md", ".txt", ".json", ".toml", ".yaml", ".yml"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn collect_diff(
    worktree: &Path,
    path: &str,
    range: &[&str],
    added: &mut BTreeMap<String, Vec<String>>,
    binary: &mut BTreeSet<String>,
) -> Result<(), String> {
    let mut numstat_args = vec!["--literal-pathspecs", "diff", "--numstat", "-z"];
    numstat_args.extend_from_slice(range);
    numstat_args.extend_from_slice(&["--", path]);
    if git_output(worktree, &numstat_args)?.starts_with(b"-\t-\t") {
        binary.insert(path.to_string());
        return Ok(());
    }
    let mut diff_args = vec!["--literal-pathspecs", "diff", "-U0"];
    diff_args.extend_from_slice(range);
    diff_args.extend_from_slice(&["--", path]);
    let diff = git_output(worktree, &diff_args)?;
    if is_binary_diff_text(&diff) {
        binary.insert(path.to_string());
    } else {
        added
            .entry(path.to_string())
            .or_default()
            .extend(added_lines_from_diff(&diff));
    }
    Ok(())
}

/// Inspect added lines of non-binary working-tree and `<base>..HEAD` changes.
pub fn run_sanity(worktree: &Path, base: &str) -> Result<SanityReport, String> {
    let base_sha = String::from_utf8_lossy(&git_output(
        worktree,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )?)
    .trim()
    .to_string();
    let head_sha = String::from_utf8_lossy(&git_output(worktree, &["rev-parse", "HEAD"])?)
        .trim()
        .to_string();
    let mut changed: BTreeSet<String> = BTreeSet::new();
    let mut added: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut binary: BTreeSet<String> = BTreeSet::new();

    let status = git_output(
        worktree,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )?;
    for entry in status.split(|byte| *byte == 0) {
        let Some(code_bytes) = entry.get(..2) else {
            continue;
        };
        let Some(raw_path) = entry.get(3..) else {
            continue;
        };
        if raw_path.is_empty() {
            continue;
        }
        let Ok(path) = std::str::from_utf8(raw_path) else {
            return Err(format!(
                "a changed path is not valid UTF-8: {}",
                String::from_utf8_lossy(raw_path)
            ));
        };
        if path.starts_with(".impl/") {
            continue;
        }
        let code = String::from_utf8_lossy(code_bytes);
        if code.contains('D') {
            continue;
        }
        changed.insert(path.to_string());
        let full = worktree.join(path);
        if !regular_non_symlink(&full) {
            continue;
        }
        if code == "??" {
            if !regular_non_symlink_under(worktree, path) {
                continue;
            }
            let bytes = match fs::read(&full) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            if is_nul_binary(&bytes) {
                binary.insert(path.to_string());
            } else {
                let text = String::from_utf8_lossy(&bytes);
                added
                    .entry(path.to_string())
                    .or_default()
                    .extend(text.lines().map(str::to_string));
            }
        } else {
            collect_diff(worktree, path, &["HEAD"], &mut added, &mut binary)?;
        }
    }
    if base_sha != head_sha {
        let names = git_output(
            worktree,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                "--diff-filter=d",
                &base_sha,
                &head_sha,
                "--",
            ],
        )?;
        for raw in names.split(|byte| *byte == 0) {
            if raw.is_empty() {
                continue;
            }
            let Ok(path) = std::str::from_utf8(raw) else {
                return Err(format!(
                    "a changed path is not valid UTF-8: {}",
                    String::from_utf8_lossy(raw)
                ));
            };
            if path.starts_with(".impl/") {
                continue;
            }
            changed.insert(path.to_string());
            collect_diff(
                worktree,
                path,
                &[&base_sha, &head_sha],
                &mut added,
                &mut binary,
            )?;
        }
    }

    let mut report = SanityReport::default();
    for path in &changed {
        if is_stray_temp(path) {
            push_unique(&mut report.hard, format!("stray-temp-file {path}"));
        }
    }
    for (path, lines) in &added {
        if binary.contains(path) {
            continue;
        }
        let stripped: Vec<String> = lines
            .iter()
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
            .collect();
        let paired = stripped
            .iter()
            .any(|line| conflict_start(line) || conflict_end(line));
        if stripped.iter().any(|line| {
            conflict_start(line)
                || conflict_end(line)
                || line.starts_with("||||||| ")
                || (paired && line == "=======")
        }) {
            push_unique(&mut report.hard, format!("merge-conflict-marker {path}"));
        }
    }
    for (path, lines) in &added {
        if binary.contains(path) || is_test_path(path) || is_doc_data_ext(path) {
            continue;
        }
        let lower = path.to_ascii_lowercase();
        let is_rs = lower.ends_with(".rs");
        let is_js = [
            ".js", ".ts", ".jsx", ".tsx", ".mjs", ".cjs", ".svelte", ".vue",
        ]
        .iter()
        .any(|ext| lower.ends_with(ext));
        let is_py = lower.ends_with(".py");
        let full_text = if regular_non_symlink_under(worktree, path) {
            fs::read(worktree.join(path))
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        } else {
            None
        };
        let shell_ext = lower.ends_with(".sh") || lower.ends_with(".bash");
        let shell_shebang = full_text.as_deref().is_some_and(|text| {
            text.lines()
                .next()
                .is_some_and(|line| line.starts_with("#!") && line.contains("sh"))
        });
        let is_shell = shell_ext || shell_shebang;
        let mut has_mktemp = false;
        for raw in lines {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let trimmed = line.trim_start();
            if is_comment_line(trimmed) {
                continue;
            }
            if is_rs && line.contains("dbg!(") {
                push_unique(&mut report.warnings, format!("debug-marker {path}: dbg!("));
            }
            if is_js {
                for marker in ["console.log(", "console.debug(", "debugger;"] {
                    if line.contains(marker) {
                        push_unique(
                            &mut report.warnings,
                            format!("debug-marker {path}: {marker}"),
                        );
                    }
                }
            }
            if is_py {
                for marker in ["breakpoint()", "pdb.set_trace()"] {
                    if line.contains(marker) {
                        push_unique(
                            &mut report.warnings,
                            format!("debug-marker {path}: {marker}"),
                        );
                    }
                }
            }
            if is_shell && line.contains("mktemp") {
                has_mktemp = true;
            }
        }
        if has_mktemp {
            let trapped = full_text.as_deref().is_some_and(|text| {
                text.lines()
                    .any(|line| !is_comment_line(line.trim_start()) && line.contains("trap "))
            });
            if !trapped {
                push_unique(&mut report.warnings, format!("mktemp-without-trap {path}"));
            }
        }
    }
    report.hard.sort();
    report.warnings.sort();
    Ok(report)
}

fn sanity_command(argv: &[String]) -> u8 {
    let [worktree, base] = argv else {
        eprintln!("implement_lib.py: sanity needs WORKTREE BASE");
        return 2;
    };
    if worktree.is_empty() || base.is_empty() || base.starts_with('-') {
        eprintln!("implement_lib.py: sanity: bad worktree or base");
        return 2;
    }
    let wt = Path::new(worktree);
    let inside = Command::new("git")
        .arg("-C")
        .arg(wt)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output();
    let is_worktree = inside.is_ok_and(|output| {
        output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true"
    });
    if !is_worktree {
        eprintln!("implement_lib.py: sanity: {worktree} is not a git worktree");
        return 2;
    }
    let resolved = Command::new("git")
        .arg("-C")
        .arg(wt)
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ])
        .output();
    if !resolved.is_ok_and(|output| output.status.success()) {
        eprintln!("implement_lib.py: sanity: invalid base {base}");
        return 2;
    }
    match run_sanity(wt, base) {
        Ok(report) => {
            for finding in &report.hard {
                println!("HARD {finding}");
            }
            for finding in &report.warnings {
                println!("WARN {finding}");
            }
            if report.hard.is_empty() { 0 } else { 1 }
        }
        Err(problem) => {
            eprintln!("implement_lib.py: sanity: {problem}");
            1
        }
    }
}

const MAX_AUDIT_NOTES: usize = 122_880;
const AUDIT_DIFF_MARKER: &str = "[diff truncated to fit 122880-byte audit-notes budget]";

fn clip_at(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn clip_lines(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    match text[..end].rfind('\n') {
        Some(position) => text[..=position].to_string(),
        None => text[..end].to_string(),
    }
}

fn bounded_marker(text: &str, max: usize, marker: &str) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let reserved = if marker.len() < max { marker.len() } else { 0 };
    let marker = if reserved == 0 { "" } else { marker };
    format!("{}{}", clip_at(text, max - reserved), marker)
}

fn regular_non_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        let kind = meta.file_type();
        kind.is_file() && !kind.is_symlink()
    })
}

fn regular_non_symlink_under(root: &Path, rel: &str) -> bool {
    const MAX_FILE: u64 = 2 * 1024 * 1024;
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for component in Path::new(rel).components() {
        match component {
            std::path::Component::Normal(name) => parts.push(name),
            _ => return false,
        }
    }
    let Some((file_name, dirs)) = parts.split_last() else {
        return false;
    };
    let mut current = root.to_path_buf();
    for dir in dirs {
        current.push(dir);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(_) => return false,
        };
        let kind = meta.file_type();
        if kind.is_symlink() || !kind.is_dir() {
            return false;
        }
    }
    current.push(file_name);
    fs::symlink_metadata(&current).is_ok_and(|meta| {
        let kind = meta.file_type();
        kind.is_file() && !kind.is_symlink() && meta.len() <= MAX_FILE
    })
}

fn flag_value(
    argv: &[String],
    index: &mut usize,
    name: &str,
    inline: &Option<String>,
) -> Result<String, String> {
    if let Some(value) = inline {
        if value.is_empty() {
            return Err(format!("{name} must not be empty"));
        }
        return Ok(value.clone());
    }
    let Some(value) = argv.get(*index + 1) else {
        return Err(format!("{name} needs a value"));
    };
    if value.is_empty() {
        return Err(format!("{name} must not be empty"));
    }
    *index += 1;
    Ok(value.clone())
}

fn set_once(slot: &mut Option<String>, name: &str, value: String) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate {name}"));
    }
    *slot = Some(value);
    Ok(())
}

fn valid_origin_base(base: &str) -> bool {
    let Some(rest) = base.strip_prefix("origin/") else {
        return false;
    };
    if rest.is_empty()
        || base.contains("..")
        || base.ends_with(".lock")
        || base.contains("//")
        || base.ends_with('/')
    {
        return false;
    }
    base.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

fn criteria_from_document(value: &Value) -> Option<String> {
    let inner = value.get("structured_output").unwrap_or(value);
    let items = inner.get("acceptance_criteria")?.as_array()?;
    let lines: Vec<String> = items
        .iter()
        .filter_map(Value::as_str)
        .map(|item| format!("- {item}"))
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

fn read_regular_bounded(path: &Path, max: u64) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    let kind = meta.file_type();
    if !kind.is_file() || kind.is_symlink() || meta.len() > max {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn active_plan_criteria(evid: &Path) -> Option<String> {
    const MAX_READ: u64 = 2 * 1024 * 1024;
    const CAP: usize = 16 * 1024;
    if let Some(log) = read_regular_bounded(&evid.join("gates.log"), MAX_READ) {
        for line in log.lines().rev() {
            let Some(row) = pytext::loads(line) else {
                continue;
            };
            if row.get("gate").and_then(Value::as_str) == Some("plan")
                && row.get("status").and_then(Value::as_str) == Some("ok")
            {
                let name = file_name_of(&row);
                if !name.is_empty()
                    && let Some(text) = read_regular_bounded(&evid.join(name), MAX_READ)
                    && let Some(doc) = pytext::loads(&text)
                    && let Some(criteria) = criteria_from_document(&doc)
                {
                    return Some(clip_at(&criteria, CAP));
                }
            }
        }
    }
    if let Some(text) = read_regular_bounded(&evid.join("brief-low.json"), MAX_READ)
        && let Some(doc) = pytext::loads(&text)
        && let Some(criteria) = criteria_from_document(&doc)
    {
        return Some(clip_at(&criteria, CAP));
    }
    let mut names: Vec<String> = fs::read_dir(evid)
        .ok()?
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.starts_with("plan-") && name.ends_with(".json"))
        .collect();
    names.sort();
    for name in names.iter().rev() {
        if let Some(text) = read_regular_bounded(&evid.join(name), MAX_READ)
            && let Some(doc) = pytext::loads(&text)
            && let Some(criteria) = criteria_from_document(&doc)
        {
            return Some(clip_at(&criteria, CAP));
        }
    }
    None
}

fn atomic_write_no_symlink_mode(out: &Path, bytes: &[u8], mode: Option<u32>) -> Result<(), String> {
    #[cfg(not(unix))]
    let _ = mode;
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = match out.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let meta = fs::metadata(parent)
        .map_err(|error| format!("cannot read output directory {}: {error}", parent.display()))?;
    if !meta.is_dir() {
        return Err(format!(
            "output directory {} is not a directory",
            parent.display()
        ));
    }
    match fs::symlink_metadata(out) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("output {} is a symlink", out.display()));
        }
        Ok(meta) if meta.is_dir() => {
            return Err(format!("output {} is a directory", out.display()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!("cannot read output {}: {error}", out.display()));
        }
    }
    let (temp, mut file) = loop {
        let name = format!(
            ".audit-notes.{}.{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let temp = parent.join(name);
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(bits) = mode {
            opts.mode(bits);
        }
        match opts.open(&temp) {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("cannot create {}: {error}", temp.display())),
        }
    };
    if let Err(error) = file.write_all(bytes).and_then(|()| file.flush()) {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot write {}: {error}", temp.display()));
    }
    if fs::symlink_metadata(out).is_ok_and(|meta| meta.file_type().is_symlink()) {
        let _ = fs::remove_file(&temp);
        return Err(format!("output {} is a symlink", out.display()));
    }
    fs::rename(&temp, out).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!(
            "cannot rename {} to {}: {error}",
            temp.display(),
            out.display()
        )
    })
}

fn atomic_write_no_symlink(out: &Path, bytes: &[u8]) -> Result<(), String> {
    atomic_write_no_symlink_mode(out, bytes, None)
}

fn audit_notes_command(argv: &[String]) -> u8 {
    macro_rules! fail {
        ($($arg:tt)*) => {{
            eprintln!("implement_lib.py: audit-notes: {}", format!($($arg)*));
            return 2;
        }};
    }
    let mut evid: Option<String> = None;
    let mut worktree: Option<String> = None;
    let mut base: Option<String> = None;
    let mut notes: Option<String> = None;
    let mut out: Option<String> = None;
    let mut index = 0usize;
    while index < argv.len() {
        let argument = argv[index].clone();
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (argument.clone(), None),
        };
        let slot: &mut Option<String> = match name.as_str() {
            "--evid" => &mut evid,
            "--worktree" => &mut worktree,
            "--base" => &mut base,
            "--notes" => &mut notes,
            "--out" => &mut out,
            other => fail!("unrecognized argument: {other}"),
        };
        let value = match flag_value(argv, &mut index, &name, &inline) {
            Ok(value) => value,
            Err(problem) => fail!("{problem}"),
        };
        if let Err(problem) = set_once(slot, &name, value) {
            fail!("{problem}");
        }
        index += 1;
    }
    let Some(evid_raw) = evid else {
        fail!("--evid is required");
    };
    let Some(worktree_raw) = worktree else {
        fail!("--worktree is required");
    };
    let Some(out_raw) = out else {
        fail!("--out is required");
    };
    let evid_path = PathBuf::from(&evid_raw);
    if !evid_path.is_dir() {
        fail!("--evid must name an existing directory");
    }
    let wt = PathBuf::from(&worktree_raw);
    let inside = Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["rev-parse", "--is-inside-work-tree"])
        .output();
    if !inside.is_ok_and(|output| {
        output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true"
    }) {
        fail!("--worktree is not a git worktree");
    }
    let out_path = PathBuf::from(&out_raw);
    let parent = match out_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if !parent.is_dir() {
        fail!("--out parent {} is not a directory", parent.display());
    }
    if fs::symlink_metadata(&out_path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        fail!("--out must not be a symlink");
    }
    let notes_path = match notes {
        Some(raw) => {
            let path = PathBuf::from(raw);
            if !regular_non_symlink(&path) {
                fail!("--notes must be a regular non-symlink file");
            }
            Some(path)
        }
        None => None,
    };
    let base_ref = match base {
        Some(value) => {
            if !valid_origin_base(&value) {
                fail!("--base must be an origin/ ref without '..' or trailing .lock");
            }
            value
        }
        None => {
            let detected = Command::new("git")
                .arg("-C")
                .arg(&wt)
                .args(["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"])
                .output();
            let candidate = detected
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                .filter(|value| valid_origin_base(value));
            candidate.unwrap_or_else(|| "origin/main".to_string())
        }
    };
    if !valid_origin_base(&base_ref) {
        fail!("base ref {base_ref} is not a valid origin/ ref");
    }
    let mb_output = Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["merge-base", &base_ref, "HEAD"])
        .output();
    let mb = match mb_output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }
        _ => fail!("cannot compute merge-base of {base_ref} and HEAD"),
    };
    if mb.is_empty() {
        fail!("empty merge-base for {base_ref}");
    }
    let diff_output = Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["diff", "--no-color", &mb, "HEAD", "--"])
        .output();
    let diff = match diff_output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
        _ => fail!("cannot read git diff {mb}..HEAD"),
    };
    if diff.trim().is_empty() {
        fail!("empty merge-base..HEAD diff");
    }
    let plan_md = evid_path.join("PLAN.md");
    let mut acceptance = String::new();
    if regular_non_symlink(&plan_md) {
        match fs::read(&plan_md) {
            Ok(bytes) => acceptance = clip_at(&String::from_utf8_lossy(&bytes), 16 * 1024),
            Err(error) => fail!("cannot read {}: {error}", plan_md.display()),
        }
    }
    if acceptance.trim().is_empty() {
        acceptance = active_plan_criteria(&evid_path)
            .unwrap_or_else(|| "(no acceptance criteria found)".to_string());
    }
    let sanity = match run_sanity(&wt, &mb) {
        Ok(report) => report,
        Err(problem) => fail!("sanity scan failed: {problem}"),
    };
    let repo_root = Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| PathBuf::from(String::from_utf8_lossy(&output.stdout).trim()))
        .unwrap_or_else(|| wt.clone());
    let review_path = repo_root.join("REVIEW.md");
    let review = if regular_non_symlink(&review_path) {
        match fs::read(&review_path) {
            Ok(bytes) => clip_at(&String::from_utf8_lossy(&bytes), 8192),
            Err(error) => fail!("cannot read {}: {error}", review_path.display()),
        }
    } else {
        "(no REVIEW.md)".to_string()
    };
    let trail_raw = Command::new("trail")
        .args(["blast", "--no-owners", "--base", &base_ref])
        .current_dir(&wt)
        .output();
    let trail = match trail_raw {
        Ok(output) if output.status.success() => bounded_marker(
            &String::from_utf8_lossy(&output.stdout),
            8192,
            "[truncated to 8192 bytes]",
        ),
        _ => "(trail unavailable)".to_string(),
    };
    let extra_notes = match &notes_path {
        Some(path) => match fs::read(path) {
            Ok(bytes) => clip_at(&String::from_utf8_lossy(&bytes), 8192),
            Err(error) => fail!("cannot read {}: {error}", path.display()),
        },
        None => String::new(),
    };

    let mut assembled = String::new();
    assembled.push_str(
        "## Pre-gate audit instructions\n\nAudit the implementer round before any review gate. Read the diff, check every acceptance criterion, and report concrete `file:line` findings.\n\nPOL-34 nit checklist (resolve every nit, including minor, stylistic or optional):\n1. Docs/comments match behavior (doc/comment-sync 20.5%).\n2. Errors actionable; none swallowed.\n3. Tests cover behavior, boundary, regression.\n4. Fail closed on empty, malformed or traversal input.\n5. Names/structure match conventions; no duplication.\n6. No debug markers, temp files, merge markers or unpaired cleanup.\n7. Contracts, types and schemas synchronized.\n8. Secrets strict; none in code or logs.\n9. Shell quoting and paths safe (shell-quoting/safety 1.3%).\n10. Diff minimal, within plan files.\n\n",
    );
    assembled.push_str("## Acceptance criteria\n\n");
    assembled.push_str(&acceptance);
    assembled.push_str("\n\n## Local sanity findings\n\n");
    if sanity.hard.is_empty() && sanity.warnings.is_empty() {
        assembled.push_str("none\n");
    } else {
        for finding in &sanity.hard {
            assembled.push_str("HARD ");
            assembled.push_str(finding);
            assembled.push('\n');
        }
        for finding in &sanity.warnings {
            assembled.push_str("WARN ");
            assembled.push_str(finding);
            assembled.push('\n');
        }
    }
    assembled.push_str("\n## REVIEW.md\n\n");
    assembled.push_str(&review);
    assembled.push_str("\n\n## Trail blast\n\n");
    assembled.push_str(&trail);
    assembled.push('\n');
    if notes_path.is_some() {
        assembled.push_str("\n## Extra notes\n\n");
        assembled.push_str(&extra_notes);
        assembled.push('\n');
    }
    assembled.push_str("\n## Git diff\n\n");
    if assembled.len() + diff.len() > MAX_AUDIT_NOTES {
        let reserve = AUDIT_DIFF_MARKER.len() + 2;
        let available = MAX_AUDIT_NOTES.saturating_sub(assembled.len() + reserve);
        let mut cut = clip_lines(&diff, available);
        if !cut.is_empty() && !cut.ends_with('\n') {
            cut.push('\n');
        }
        assembled.push_str(&cut);
        assembled.push_str(AUDIT_DIFF_MARKER);
        assembled.push('\n');
    } else {
        assembled.push_str(&diff);
        if !diff.ends_with('\n') {
            assembled.push('\n');
        }
    }
    if assembled.len() > MAX_AUDIT_NOTES {
        assembled = clip_at(&assembled, MAX_AUDIT_NOTES);
    }
    if let Err(problem) = atomic_write_no_symlink(&out_path, assembled.as_bytes()) {
        fail!("{problem}");
    }
    0
}

// ---------------------------------------------------------------------------
// Cooldown & PID file helpers
// ---------------------------------------------------------------------------

fn cooldown_command(argv: &[String]) -> u8 {
    let sub = argv.first().map(String::as_str).unwrap_or("");
    let rest = argv.get(1..).unwrap_or_default();
    match sub {
        "check" => {
            let Some(key) = rest.first() else {
                eprintln!("implement cooldown check: KEY [--ignore-cooldowns]");
                return 2;
            };
            let mut ignore = false;
            for flag in &rest[1..] {
                if flag == "--ignore-cooldowns" {
                    ignore = true;
                } else {
                    eprintln!("implement cooldown check: unknown argument {flag}");
                    return 2;
                }
            }
            match crate::cooldown::check(key, ignore) {
                Ok(None) => 0,
                Ok(Some(entry)) => {
                    println!("{}\t{}", entry.reset_at, entry.reason);
                    1
                }
                Err(problem) => {
                    eprintln!("implement cooldown check: {problem}");
                    2
                }
            }
        }
        "set" => {
            let Some([key, reason]) = rest.get(..2) else {
                eprintln!(
                    "implement cooldown set: KEY REASON [--hint TEXT] [--seconds N] [--if-quota]"
                );
                return 2;
            };
            let mut hint: Option<String> = None;
            let mut seconds: Option<i64> = None;
            let mut if_quota = false;
            let mut i = 2usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--if-quota" => {
                        if_quota = true;
                        i += 1;
                    }
                    "--hint" => {
                        let Some(val) = rest.get(i + 1) else {
                            eprintln!("implement cooldown set: --hint needs a value");
                            return 2;
                        };
                        hint = Some(val.clone());
                        i += 2;
                    }
                    "--seconds" => {
                        let Some(val) = rest.get(i + 1) else {
                            eprintln!("implement cooldown set: --seconds needs a value");
                            return 2;
                        };
                        let Ok(parsed) = val.parse::<i64>() else {
                            eprintln!("implement cooldown set: bad --seconds {val}");
                            return 2;
                        };
                        seconds = Some(parsed);
                        i += 2;
                    }
                    other => {
                        eprintln!("implement cooldown set: unknown argument {other}");
                        return 2;
                    }
                }
            }
            if if_quota && !crate::cooldown::is_quota_reason(reason) {
                return 0;
            }
            match crate::cooldown::set(key, reason, hint.as_deref(), seconds) {
                Ok(entry) => {
                    println!("{}", entry.reset_at);
                    0
                }
                Err(problem) => {
                    eprintln!("implement cooldown set: {problem}");
                    2
                }
            }
        }
        "clear" => match rest {
            [] => match crate::cooldown::clear(None) {
                Ok(()) => 0,
                Err(problem) => {
                    eprintln!("implement cooldown clear: {problem}");
                    2
                }
            },
            [flag] if flag == "--all" => match crate::cooldown::clear(None) {
                Ok(()) => 0,
                Err(problem) => {
                    eprintln!("implement cooldown clear: {problem}");
                    2
                }
            },
            [key] => match crate::cooldown::clear(Some(key)) {
                Ok(()) => 0,
                Err(problem) => {
                    eprintln!("implement cooldown clear: {problem}");
                    2
                }
            },
            _ => {
                eprintln!("implement cooldown clear: [KEY|--all]");
                2
            }
        },
        _ => {
            eprintln!("implement cooldown: expected check|set|clear");
            2
        }
    }
}

fn ps_line_is_live_implement(line: &str) -> bool {
    let trimmed = line.trim();
    let Some((_pid, rest)) = trimmed.split_once(char::is_whitespace) else {
        return false;
    };
    let rest = rest.trim_start();
    let Some((stat, cmd)) = rest.split_once(char::is_whitespace) else {
        return false;
    };
    if stat.starts_with('Z') || stat.starts_with('z') {
        return false;
    }
    cmd.contains("implement.sh")
}

fn check_pid_running_implement(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let output = Command::new("ps")
        .args(["-ww", "-o", "pid=,stat=,command=", "-p", &pid.to_string()])
        .output();
    let Ok(output) = output else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let line = String::from_utf8_lossy(&output.stdout);
    ps_line_is_live_implement(&line)
}

fn is_tainted_outcome_reason(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    [
        "worktree processes survived",
        "process reaper could not confirm",
        "restore to base failed",
        "reset failed",
        "ds-skills binary changed",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

const MAX_PIDFILE_BYTES: u64 = 65536;

fn read_pidfile_bounded(path: &Path) -> Result<String, &'static str> {
    use std::io::Read;
    let file = fs::File::open(path).map_err(|_| "cannot read impl.pid to verify owner")?;
    let mut bytes = Vec::new();
    file.take(MAX_PIDFILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read impl.pid to verify owner")?;
    if bytes.len() as u64 > MAX_PIDFILE_BYTES {
        return Err("impl.pid exceeds 65536 bytes");
    }
    String::from_utf8(bytes).map_err(|_| "invalid impl.pid UTF-8")
}

fn pidfile_command(argv: &[String]) -> u8 {
    let sub = argv.first().map(String::as_str).unwrap_or("");
    let rest = argv.get(1..).unwrap_or_default();
    match sub {
        "write" => {
            let ([evid, pid_s, pgid_s, step, round_s, worktree, log], handoff_pid) = match rest {
                [evid, pid_s, pgid_s, step, round_s, worktree, log] => {
                    ([evid, pid_s, pgid_s, step, round_s, worktree, log], None)
                }
                [evid, pid_s, pgid_s, step, round_s, worktree, log, flag, hp]
                    if flag == "--handoff-pid" =>
                {
                    let Ok(parsed) = hp.parse::<u32>() else {
                        eprintln!("implement pidfile write: invalid --handoff-pid");
                        return 2;
                    };
                    if parsed == 0 {
                        eprintln!("implement pidfile write: --handoff-pid must be positive");
                        return 2;
                    }
                    (
                        [evid, pid_s, pgid_s, step, round_s, worktree, log],
                        Some(parsed),
                    )
                }
                _ => {
                    eprintln!(
                        "implement pidfile write: EVID PID PGID STEP ROUND WORKTREE LOG [--handoff-pid PID]"
                    );
                    return 2;
                }
            };
            let evid_path = Path::new(evid);
            if !evid_path.is_dir() {
                eprintln!("implement pidfile write: EVID is not a directory");
                return 2;
            }
            let Ok(pid) = pid_s.parse::<u32>() else {
                eprintln!("implement pidfile write: invalid PID");
                return 2;
            };
            let Ok(pgid) = pgid_s.parse::<u32>() else {
                eprintln!("implement pidfile write: invalid PGID");
                return 2;
            };
            let Ok(round) = round_s.parse::<i64>() else {
                eprintln!("implement pidfile write: invalid ROUND");
                return 2;
            };
            if pid == 0 || pgid == 0 {
                eprintln!("implement pidfile write: PID and PGID must be positive");
                return 2;
            }
            let _guard = match crate::cooldown::acquire_dir_lock(
                &evid_path.join("impl.pid.lock"),
                "pidfile",
            ) {
                Ok(guard) => guard,
                Err(problem) => {
                    eprintln!("implement pidfile write: {problem}");
                    return 2;
                }
            };
            let target = evid_path.join("impl.pid");
            match fs::symlink_metadata(&target) {
                Ok(meta) => {
                    if meta.file_type().is_symlink()
                        || !meta.file_type().is_file()
                        || meta.len() > MAX_PIDFILE_BYTES
                    {
                        eprintln!("implement pidfile write: impl.pid is not a valid regular file");
                        return 2;
                    }
                    let existing_pid = read_pidfile_bounded(&target)
                        .ok()
                        .and_then(|text| pytext::loads(&text))
                        .and_then(|value| value.as_object().cloned())
                        .and_then(|existing| existing.get("pid").and_then(Value::as_u64))
                        .and_then(|value| u32::try_from(value).ok());
                    if let Some(expected_owner) = handoff_pid {
                        if existing_pid != Some(expected_owner) && existing_pid != Some(pid) {
                            eprintln!(
                                "implement pidfile write: handoff owner mismatch (expected {expected_owner}, got {existing_pid:?})"
                            );
                            return 2;
                        }
                    } else if let Some(existing_pid) = existing_pid
                        && existing_pid > 0
                        && existing_pid != pid
                        && check_pid_running_implement(existing_pid)
                    {
                        eprintln!(
                            "implement pidfile write: another implement.sh run is active (pid={existing_pid})"
                        );
                        return 2;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if let Some(expected_owner) = handoff_pid {
                        eprintln!(
                            "implement pidfile write: handoff owner {expected_owner} is not holding impl.pid"
                        );
                        return 2;
                    }
                }
                Err(error) => {
                    eprintln!("implement pidfile write: {error}");
                    return 2;
                }
            }
            let mut obj = Map::new();
            obj.insert("pid".into(), Value::from(pid));
            obj.insert("pgid".into(), Value::from(pgid));
            obj.insert("step".into(), Value::String(step.clone()));
            obj.insert("round".into(), Value::from(round));
            obj.insert("worktree".into(), Value::String(worktree.clone()));
            obj.insert("log".into(), Value::String(log.clone()));
            obj.insert("started_at".into(), Value::String(pytext::now()));
            let rendered = format!(
                "{}\n",
                pyjson::dumps(
                    &Value::Object(obj),
                    &DumpOpts {
                        indent: Some(2),
                        sort_keys: true,
                        ..DumpOpts::default()
                    }
                )
            );
            if let Err(problem) =
                atomic_write_no_symlink_mode(&target, rendered.as_bytes(), Some(0o600))
            {
                eprintln!("implement pidfile write: {problem}");
                return 2;
            }
            0
        }
        "status" => {
            let [evid] = rest else {
                eprintln!("implement pidfile status: EVID");
                return 2;
            };
            let target = Path::new(evid).join("impl.pid");
            let meta = match fs::symlink_metadata(&target) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    println!("idle");
                    return 3;
                }
                Err(error) => {
                    eprintln!("implement pidfile status: {error}");
                    return 2;
                }
            };
            if meta.file_type().is_symlink()
                || !meta.file_type().is_file()
                || meta.len() > MAX_PIDFILE_BYTES
            {
                eprintln!("implement pidfile status: impl.pid is not a valid regular file");
                return 2;
            }
            let Ok(text) = read_pidfile_bounded(&target) else {
                println!("stale\t-\t-");
                return 1;
            };
            let Some(Value::Object(obj)) = pytext::loads(&text) else {
                println!("stale\t-\t-");
                return 1;
            };
            let pid = obj
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(0);
            let pgid = obj.get("pgid").and_then(Value::as_u64).unwrap_or(0);
            let step = obj.get("step").and_then(Value::as_str).unwrap_or("-");
            let round = obj.get("round").and_then(Value::as_i64).unwrap_or(0);
            let log = obj.get("log").and_then(Value::as_str).unwrap_or("-");
            let started = obj.get("started_at").and_then(Value::as_str).unwrap_or("-");
            if pid > 0 && check_pid_running_implement(pid) {
                println!("running\t{pid}\t{pgid}\t{step}\t{round}\t{log}\t{started}");
                0
            } else {
                println!("stale\t{pid}\t{log}");
                1
            }
        }
        "clear" => {
            let Some(evid) = rest.first() else {
                eprintln!("implement pidfile clear: EVID [--if-pid PID]");
                return 2;
            };
            let mut if_pid: Option<u32> = None;
            if rest.len() == 3 && rest[1] == "--if-pid" {
                match rest[2].parse::<u32>() {
                    Ok(value) => if_pid = Some(value),
                    Err(_) => {
                        eprintln!("implement pidfile clear: invalid --if-pid");
                        return 2;
                    }
                }
            } else if rest.len() != 1 {
                eprintln!("implement pidfile clear: EVID [--if-pid PID]");
                return 2;
            }
            let evid_path = Path::new(evid);
            let _guard = match crate::cooldown::acquire_dir_lock(
                &evid_path.join("impl.pid.lock"),
                "pidfile",
            ) {
                Ok(guard) => guard,
                Err(problem) => {
                    eprintln!("implement pidfile clear: {problem}");
                    return 2;
                }
            };
            let target = evid_path.join("impl.pid");
            let meta = match fs::symlink_metadata(&target) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return 0,
                Err(error) => {
                    eprintln!("implement pidfile clear: {error}");
                    return 2;
                }
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                eprintln!("implement pidfile clear: impl.pid is not a regular file");
                return 2;
            }
            if let Some(expected) = if_pid {
                if meta.len() > MAX_PIDFILE_BYTES {
                    eprintln!("implement pidfile clear: impl.pid exceeds 65536 bytes");
                    return 2;
                }
                let text = match read_pidfile_bounded(&target) {
                    Ok(text) => text,
                    Err(problem) => {
                        eprintln!("implement pidfile clear: {problem}");
                        return 2;
                    }
                };
                let Some(Value::Object(obj)) = pytext::loads(&text) else {
                    eprintln!("implement pidfile clear: invalid impl.pid JSON; refusing to clear");
                    return 2;
                };
                if obj.get("pid").and_then(Value::as_u64) != Some(u64::from(expected)) {
                    return 0;
                }
            }
            match fs::remove_file(&target) {
                Ok(()) => 0,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(error) => {
                    eprintln!("implement pidfile clear: {error}");
                    2
                }
            }
        }
        "outcome" => {
            let [evid] = rest else {
                eprintln!("implement pidfile outcome: EVID");
                return 2;
            };
            let rows = match dict_rows(&Path::new(evid).join("impl.log")) {
                Ok(rows) => rows,
                Err(problem) => {
                    eprintln!("implement pidfile outcome: {problem}");
                    return 1;
                }
            };
            let Some(row) = rows.last() else {
                println!("status=none");
                return 1;
            };
            let st = row
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("failed");
            let rt = row.get("route").and_then(Value::as_str).unwrap_or("");
            let why = one(row.get("reason").and_then(Value::as_str).unwrap_or(""));
            if st == "start" {
                println!(
                    "status=start route={rt} reason={}",
                    if why.is_empty() {
                        "incomplete run"
                    } else {
                        why.as_str()
                    }
                );
                return 1;
            }
            println!("status={st} route={rt} reason={why}");
            if matches!(st, "failed" | "discarded") && is_tainted_outcome_reason(&why) {
                return 6;
            }
            match st {
                "done" | "discarded" => 0,
                "escalate" => 5,
                "unavailable" => 3,
                _ => 1,
            }
        }
        _ => {
            eprintln!("implement pidfile: expected write|status|clear|outcome");
            2
        }
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

struct Setup {
    cfg: Value,
    implementers: Vec<routing::Implementer>,
}

impl Setup {
    /// Resolve `None` or an empty route to the primary implementer, or an exact
    /// configured implementer route name.
    fn route(&self, name: Option<&str>) -> Result<&routing::Implementer, String> {
        let primary = self
            .implementers
            .first()
            .ok_or_else(|| "no implementer routes are configured".to_string())?;
        match name {
            None | Some("") => Ok(primary),
            Some(name) => self
                .implementers
                .iter()
                .find(|imp| imp.route == name)
                .ok_or_else(|| {
                    format!(
                        "route {} is not a configured implementer route",
                        pytext::py_repr_str(name)
                    )
                }),
        }
    }
}

/// Run one `ds-skills implement --skill-dir DIR <command>` invocation.
///
/// Like the Python helper, an invalid `routing.json` stops every command with
/// exit 2 before it does anything else.
pub fn cli(skill_dir: &Path, args: &[String]) -> u8 {
    let cfg = match routing::load(skill_dir) {
        Ok(cfg) => cfg,
        Err(problem) => {
            eprintln!("implement_lib.py: invalid routing.json: {problem}");
            return 2;
        }
    };
    let implementers = match routing::implementer_routes(&cfg) {
        Ok(implementers) => implementers,
        Err(problem) => {
            eprintln!("implement_lib.py: invalid routing.json: {problem}");
            return 2;
        }
    };
    let setup = Setup { cfg, implementers };
    let Some(command) = args.first().map(String::as_str) else {
        eprintln!("implement_lib.py: unknown command ");
        return 1;
    };
    let rest = args.get(1..).unwrap_or_default();
    match command {
        "check" => match rest.first() {
            Some(evid) => check(&setup.implementers, Path::new(evid)),
            None => 2,
        },
        "laststart" => match rest.first() {
            Some(evid) => laststart(Path::new(evid)),
            None => 2,
        },
        "plan" => match rest {
            [evid, step] => plan_command(&setup, Path::new(evid), step, None),
            [evid, step, tier] if matches!(tier.as_str(), "low" | "medium" | "high") => {
                plan_command(&setup, Path::new(evid), step, Some(tier))
            }
            _ => 2,
        },
        "brief" => brief(rest),
        "sid" => sid(rest),
        "dsclass" => dsclass(&setup, rest),
        "leak" => leak(rest),
        "row" => {
            let Some(evid) = rest.first() else {
                return 2;
            };
            let mut fields = RowFields::default();
            setup_row(&mut fields, rest.get(1..).unwrap_or_default());
            let implementer = match setup.route(Some(fields.route.as_str())) {
                Ok(implementer) => implementer,
                Err(problem) => {
                    eprintln!("implement_lib.py: row: {problem}");
                    return 2;
                }
            };
            match log_row(Path::new(evid), &fields, implementer) {
                Ok(()) => 0,
                Err(problem) => {
                    eprintln!("implement_lib.py: row: {problem}");
                    1
                }
            }
        }
        "pids" | "reap" => pids_or_reap(command, rest),
        "final" => final_command(&setup, rest),
        "fallback-handoff" => fallback_handoff_command(&setup, rest),
        "record-child" => record_child_command(&setup, rest),
        "sanity" => sanity_command(rest),
        "audit-notes" => audit_notes_command(rest),
        "cooldown" => cooldown_command(rest),
        "pidfile" => pidfile_command(rest),
        other => {
            eprintln!("implement_lib.py: unknown command {other}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_follow_fnmatch_translate() {
        // `^` is a member, only `!` negates.
        assert!(!fnmatch_case("src/b", "src/[^a]*"));
        assert!(fnmatch_case("src/^x", "src/[^a]*"));
        assert!(fnmatch_case("src/a", "src/[^a]*"));
        assert!(!fnmatch_case("src/a", "src/[!a]*"));
        assert!(fnmatch_case("src/b", "src/[!a]*"));
        // A leading `]` after `[` or `[!` is a member.
        assert!(fnmatch_case("src/]x", "src/[]]x"));
        assert!(fnmatch_case("a", "[!]]"));
        assert!(!fnmatch_case("]", "[!]]"));
        // Only an unclosed class is a literal bracket.
        assert!(fnmatch_case("src/[ab", "src/[ab"));
        assert!(!fnmatch_case("[a]x", "[a]x"));
        assert!(fnmatch_case("[!]", "[!]"));
        // Ranges, and the empty range that matches nothing.
        assert!(fnmatch_case("src/b", "src/[a-c]*"));
        assert!(!fnmatch_case("src/A", "src/[a-c]*"));
        assert!(!fnmatch_case("src/b", "src/[z-a]*"));
        assert!(fnmatch_case("src/-", "src/[a-]"));
        assert!(fnmatch_case("src/-", "src/[-a]"));
        // `[a--z]` collapses to the single member `z`.
        assert!(fnmatch_case("z", "[a--z]"));
        assert!(!fnmatch_case("a", "[a--z]"));
        // A range may *start* at an escaped atom: `[!--z]` is `[^\--z]`,
        // `[[-_]` is `[\[-_]` and `[_\-_]` is `[_\\-_]`. These were read as
        // single members, which made a negated class too wide.
        assert!(!fnmatch_case("src/a", "src/[!--z]*"));
        assert!(!fnmatch_case("src/0", "src/[!--z]*"));
        assert!(!fnmatch_case("src/z", "src/[!--z]*"));
        assert!(!fnmatch_case("src/-", "src/[!--z]*"));
        assert!(!fnmatch_case("src/-x", "src/[[-_]*"));
        assert!(fnmatch_case("src/[x", "src/[[-_]*"));
        assert!(fnmatch_case("src/_x", "src/[[-_]*"));
        assert!(fnmatch_case("src/\\x", "src/[[-_]*"));
        assert!(fnmatch_case("_", "[_\\-_]"));
        assert!(fnmatch_case("\\", "[_\\-_]"));
        assert!(fnmatch_case("]", "[_\\-_]"));
        assert!(fnmatch_case("^", "[_\\-_]"));
        assert!(!fnmatch_case("-", "[_\\-_]"));
        // A leading `^` is an escaped member and still a range start (`^`..`a`).
        assert!(!fnmatch_case("-", "[^-a]"));
        assert!(fnmatch_case("_", "[^-a]"));
        assert!(fnmatch_case("^", "[^-a]"));
        assert!(fnmatch_case("a", "[^-a]"));
        assert!(!fnmatch_case("-x", "[^-a]*"));
    }

    #[test]
    fn skip_markers_use_each_marker_length() {
        assert!(has_skip_marker("test.todo('x')"));
        assert!(has_skip_marker("it.todo('x')"));
        assert!(has_skip_marker("xit('x', () => {})"));
        assert!(has_skip_marker("  xdescribe('x')"));
        assert!(has_skip_marker("it.skip('x')"));
        assert!(has_skip_marker("@pytest.mark.skip"));
        assert!(has_skip_marker("@Disabled"));
        assert!(has_skip_marker("t.Skip("));
        // `\b` on both sides, in Python's Unicode sense.
        assert!(!has_skip_marker("mytest.todo('x')"));
        assert!(!has_skip_marker("test.todoes"));
        assert!(!has_skip_marker("mit.todo('x')"));
        assert!(!has_skip_marker("\u{e9}test.todo('x')"));
        assert!(has_skip_marker("\u{e9} test.todo('x')"));
        assert!(!has_skip_marker("@Disabledx"));
        assert!(!has_skip_marker("xitx"));
        // Python's `\b` does not see U+24B6 (circled A) or U+093E (spacing mark)
        // as word characters, so the marker after them is a match. Rust's
        // `is_alphanumeric` would have swallowed both.
        assert!(has_skip_marker("\u{24b6}xit(1)"));
        assert!(has_skip_marker("test.todo\u{24b6}(1)"));
        assert!(has_skip_marker("\u{93e}xit(1)"));
        assert!(has_skip_marker("\u{345}xit(1)"));
    }

    #[test]
    fn agent_config_folds_like_re_ignorecase() {
        assert!(is_agent_config("AGENTS.md"));
        assert!(is_agent_config("docs/agents.md"));
        assert!(is_agent_config("docs/AGENT\u{17f}.md"));
        // Python's `$` also matches before one trailing newline.
        assert!(is_agent_config("docs/AGENTS.md\n"));
        assert!(!is_agent_config("docs/AGENTS.md\n\n"));
        assert!(is_agent_config("opencode.jsonc"));
        assert!(is_agent_config(".claude/x"));
        assert!(!is_agent_config("docs/myAGENTS.md"));
        assert!(!is_agent_config("docs/AGENTS.md.bak"));
        assert!(!is_agent_config("CLAUDE.md/x"));
    }

    #[test]
    fn a_plan_document_never_falls_back_from_a_null_output() {
        // `o.get("structured_output", o)`: a present-but-null key replaces the
        // whole document, so `null` is an empty plan and never the outer object.
        let dir = std::env::temp_dir().join(format!("ds-plan-doc-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("plan.json");
        fs::write(&path, r#"{"structured_output": null, "files": ["src/"]}"#).expect("plan");
        let plan = plan_document(&path).expect("the document parses");
        assert!(plan.get("files").is_none(), "{plan}");
        fs::write(&path, r#"{"files": ["src/"]}"#).expect("plan");
        let plan = plan_document(&path).expect("the document parses");
        assert_eq!(
            plan.get("files"),
            Some(&Value::Array(vec![Value::String("src/".into())]))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn float_text_matches_python_float() {
        // Accepted by float().
        assert_eq!(num_text("7_0"), Some(70.0));
        assert_eq!(num_text("1_0.5"), Some(10.5));
        assert_eq!(num_text("1_0e1"), Some(100.0));
        assert_eq!(num_text(" 7 "), Some(7.0));
        assert_eq!(num_text("\u{a0}7"), Some(7.0));
        assert_eq!(num_text("+7"), Some(7.0));
        assert_eq!(num_text("-1.5"), Some(-1.5));
        assert_eq!(num_text("7."), Some(7.0));
        assert!(num_text("inf").is_some_and(f64::is_infinite));
        assert!(num_text("INF").is_some_and(f64::is_infinite));
        assert!(num_text("-Infinity").is_some_and(|value| value.is_infinite() && value < 0.0));
        assert!(num_text("+NaN").is_some_and(f64::is_nan));
        // Rejected by float(): the underscore rule and the separator characters
        // float() does not strip (`str.isspace`, not Unicode White_Space).
        assert_eq!(num_text("_7"), None);
        assert_eq!(num_text("7_"), None);
        assert_eq!(num_text("7__0"), None);
        assert_eq!(num_text("1_e5"), None);
        assert_eq!(num_text("infinityx"), None);
        assert_eq!(num_text("\u{1c}7"), None);
        assert_eq!(num_text(""), None);
        // `num()` keeps Python's 0.0 fallback, `int()` keeps its failures.
        assert_eq!(num_value(Some(&Value::String("7_0".into()))), 70.0);
        assert_eq!(num_value(Some(&Value::String("nonsense".into()))), 0.0);
        assert_eq!(integer(70.0), Some(70));
        assert_eq!(integer(-0.9), Some(0));
        assert_eq!(integer(f64::NAN), None);
        assert_eq!(integer(f64::INFINITY), None);
    }

    #[test]
    fn skip_markers_follow_the_call_paren() {
        for text in [
            "test.only('x')",
            "it.only (() => {})",
            "describe.only\n(() => {})",
            "test.skip (() => {})",
            "test.skip\n(() => {})",
            "xit (() => {})",
            "xdescribe\n(() => {})",
            "fdescribe (() => {})",
            "t.Skip (\"x\")",
            "t.Skipf\n(\"x\")",
            "t.SkipNow ()",
        ] {
            assert!(has_skip_marker(text), "{text}");
        }
        for text in [
            "it.todo('x')",
            "test.todo('x')",
            "@pytest.mark.skip",
            "@Disabled",
            "t.Skip(\"x\")",
        ] {
            assert!(has_skip_marker(text), "{text}");
        }
        for text in [
            "fit(x)",
            "model.fit(x)",
            "test.skipped(x)",
            "test.onlyIf(x)",
            "// done. skip (x)",
            "mytest.todo('x')",
            "test.todoes",
            "mit.todo('x')",
            "\u{e9}test.todo('x')",
            "@Disabledx",
            "xitx",
        ] {
            assert!(!has_skip_marker(text), "{text}");
        }
        assert!(has_skip_marker("\u{e9} test.todo('x')"));
        assert!(has_skip_marker("\u{24b6}xit(1)"));
        assert!(has_skip_marker("test.todo\u{24b6}(1)"));
        assert!(has_skip_marker("\u{93e}xit(1)"));
        assert!(has_skip_marker("\u{345}xit(1)"));
    }

    #[test]
    fn lockfiles_and_manifests_fold_like_re_ignorecase() {
        for path in [
            "package.json",
            "Package.json",
            "pac\u{212a}age.json",
            "package.j\u{17f}on",
        ] {
            assert!(is_package_manifest(path), "{path}");
        }
        assert!(!is_package_manifest("package.json.bak"));
        assert!(!is_package_manifest("src/package.json.bak"));
        for path in [
            "Bun.lock",
            "bun.lockb",
            "bun.loc\u{212a}",
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "CARGO.LOCK",
            "Cargo.lock",
            "poetry.lock",
            "uv.lock",
            "go.sum",
        ] {
            assert!(is_lockfile(path), "{path}");
        }
        assert!(!is_lockfile("notbun.lock"));
    }

    #[test]
    fn unexpected_lockfiles_allows_only_exact_plan_file_matches() {
        let changes = vec![
            (
                " M".to_string(),
                "starters/custom-storefront/bun.lock".to_string(),
            ),
            (" M".to_string(), "package-lock.json".to_string()),
            (" M".to_string(), "src/app.ts".to_string()),
        ];

        let exact_allow = vec!["starters/custom-storefront/bun.lock".to_string()];
        assert_eq!(
            unexpected_lockfiles(&changes, &exact_allow),
            vec![&"package-lock.json".to_string()]
        );

        let dir_and_glob_allow = vec![
            "starters/custom-storefront/".to_string(),
            "*.lock".to_string(),
            "**/*.lock".to_string(),
        ];
        assert_eq!(
            unexpected_lockfiles(&changes, &dir_and_glob_allow),
            vec![
                &"starters/custom-storefront/bun.lock".to_string(),
                &"package-lock.json".to_string(),
            ]
        );
    }

    fn manifest(text: &str) -> BTreeMap<String, Value> {
        manifest_guard(text).expect("manifest parses")
    }

    fn changed(previous: &str, current: &str) -> Vec<String> {
        changed_manifest(&manifest(previous), &manifest(current))
    }

    #[test]
    fn manifest_guard_catches_hidden_dependencies() {
        let base = r#"{"version":"1.0.0","dependencies":{"a":"^1.0.0"},"scripts":{"test":"jest","postinstall":"old"}}"#;
        for (label, current, key) in [
            (
                "new dependency",
                r#"{"dependencies":{"a":"^1.0.0","b":"^2.0.0"}}"#,
                "dependencies.b",
            ),
            (
                "github specifier",
                r#"{"dependencies":{"a":"github:owner/repo"}}"#,
                "dependencies.a",
            ),
            (
                "npm specifier",
                r#"{"dependencies":{"a":"npm:pkg@1.0.0"}}"#,
                "dependencies.a",
            ),
            (
                "version bump",
                r#"{"dependencies":{"a":"^1.0.1"}}"#,
                "dependencies.a",
            ),
            ("overrides", r#"{"overrides":{"a":"1"}}"#, "overrides.a"),
            (
                "resolutions",
                r#"{"resolutions":{"a":"1"}}"#,
                "resolutions.a",
            ),
            (
                "patchedDependencies",
                r#"{"patchedDependencies":{"a":"p"}}"#,
                "patchedDependencies.a",
            ),
            (
                "bundledDependencies",
                r#"{"bundledDependencies":["a"]}"#,
                "bundledDependencies",
            ),
            (
                "bundleDependencies",
                r#"{"bundleDependencies":["a"]}"#,
                "bundleDependencies",
            ),
            (
                "pnpm.overrides",
                r#"{"pnpm":{"overrides":{"a":"1"}}}"#,
                "pnpm.overrides.a",
            ),
            (
                "pnpm.patchedDependencies",
                r#"{"pnpm":{"patchedDependencies":{"a":"p"}}}"#,
                "pnpm.patchedDependencies.a",
            ),
            (
                "pnpm.packageExtensions",
                r#"{"pnpm":{"packageExtensions":{"a":"x"}}}"#,
                "pnpm.packageExtensions.a",
            ),
            (
                "pnpm.onlyBuiltDependencies",
                r#"{"pnpm":{"onlyBuiltDependencies":["a"]}}"#,
                "pnpm.onlyBuiltDependencies",
            ),
            (
                "trustedDependencies",
                r#"{"trustedDependencies":["a"]}"#,
                "trustedDependencies",
            ),
            (
                "packageManager",
                r#"{"packageManager":"pnpm@9"}"#,
                "packageManager",
            ),
            (
                "workspaces.catalog",
                r#"{"workspaces":{"catalog":{"a":"1"}}}"#,
                "workspaces.catalog.a",
            ),
            (
                "workspaces.catalogs",
                r#"{"workspaces":{"catalogs":{"a":"1"}}}"#,
                "workspaces.catalogs.a",
            ),
            (
                "changed postinstall",
                r#"{"scripts":{"test":"jest","postinstall":"new"}}"#,
                "scripts.postinstall",
            ),
            (
                "malformed section",
                r#"{"dependencies":[]}"#,
                "dependencies",
            ),
        ] {
            assert_eq!(changed(base, current), vec![key.to_string()], "{label}");
        }
        for hook in [
            "preinstall",
            "install",
            "postinstall",
            "preprepare",
            "prepare",
            "postprepare",
            "dependencies",
        ] {
            let current = format!("{{\"scripts\":{{\"test\":\"jest\",\"{hook}\":\"x\"}}}}");
            assert_eq!(
                changed(base, &current),
                vec![format!("scripts.{hook}")],
                "{hook}"
            );
        }
        for current in [
            r#"{"version":"2.0.0"}"#,
            r#"{"scripts":{"test":"vitest"}}"#,
            r#"{"dependencies":{}}"#,
            r#"{"dependencies":{"a":"^1.0.0"},"scripts":{"test":"jest","postinstall":"old"},"version":"1.0.0"}"#,
            r#"{"version":"1.0.0","dependencies":{"a":"^1.0.0"}}"#,
        ] {
            assert!(changed(base, current).is_empty(), "{current}");
        }
        assert!(
            changed(
                r#"{"dependencies":{"a":"1","b":"2"}}"#,
                r#"{"dependencies":{"b":"2","a":"1"}}"#
            )
            .is_empty(),
            "reordered dependency keys are not a change"
        );
        assert!(
            changed(base, r#"{"workspaces":["packages/*"]}"#).is_empty(),
            "an array workspaces value is not a guarded field"
        );
        assert!(manifest_guard("").is_some_and(|found| found.is_empty()));
        for text in ["[1]", "\"text\"", "{", "null"] {
            assert_eq!(manifest_guard(text), None, "{text}");
        }
    }

    #[test]
    fn staged_manifest_changes_fail_even_when_the_worktree_deletes_or_reverts() {
        let dir = std::env::temp_dir().join(format!("ds-manifest-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@e"])
                .args(args)
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?}");
        };
        let write = |text: &str| fs::write(dir.join("package.json"), text).expect("write");
        let status_of = || {
            String::from_utf8_lossy(
                &Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(["status", "--porcelain=v1", "--no-renames"])
                    .output()
                    .expect("git")
                    .stdout,
            )
            .trim()
            .to_string()
        };
        let regular = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|meta| meta.file_type().is_file())
        };
        git(&["init", "-q"]);
        write(r#"{"dependencies":{"a":"1"}}"#);
        git(&["add", "package.json"]);
        git(&["commit", "-qm", "base"]);
        let bad = r#"{"dependencies":{"a":"1","b":"github:owner/repo"}}"#;
        // MD: staged dependency change, working tree deletes the file.
        write(bad);
        git(&["add", "package.json"]);
        fs::remove_file(dir.join("package.json")).expect("remove");
        assert_eq!(status_of(), "MD package.json");
        assert_eq!(
            manifest_violation(&dir, "MD", "package.json", &regular).expect("readable"),
            Some("new or changed dependency: dependencies.b".to_string())
        );
        // MM: staged change, working tree reverted to HEAD.
        write(bad);
        git(&["add", "package.json"]);
        write(r#"{"dependencies":{"a":"1"}}"#);
        assert_eq!(status_of(), "MM package.json");
        assert_eq!(
            manifest_violation(&dir, "MM", "package.json", &regular).expect("readable"),
            Some("new or changed dependency: dependencies.b".to_string())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn staged_manifest_deletion_is_allowed() {
        let dir = std::env::temp_dir().join(format!("ds-manifest-rm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@e"])
                .args(args)
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?}");
        };
        let status_of = || {
            String::from_utf8_lossy(
                &Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(["status", "--porcelain=v1", "--no-renames"])
                    .output()
                    .expect("git")
                    .stdout,
            )
            .trim()
            .to_string()
        };
        let regular = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|meta| meta.file_type().is_file())
        };
        git(&["init", "-q"]);
        fs::write(dir.join("package.json"), r#"{"dependencies":{"a":"1"}}"#).expect("write");
        git(&["add", "package.json"]);
        git(&["commit", "-qm", "base"]);
        git(&["rm", "-q", "package.json"]);
        assert_eq!(status_of(), "D  package.json");
        assert_eq!(
            manifest_violation(&dir, "D ", "package.json", &regular).expect("readable"),
            None
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn staged_symlink_manifest_is_not_a_regular_file() {
        let dir = std::env::temp_dir().join(format!("ds-manifest-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@e"])
                .args(args)
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?}");
        };
        let status_of = || {
            String::from_utf8_lossy(
                &Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(["status", "--porcelain=v1", "--no-renames"])
                    .output()
                    .expect("git")
                    .stdout,
            )
            .trim()
            .to_string()
        };
        let regular = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|meta| meta.file_type().is_file())
        };
        git(&["init", "-q"]);
        fs::write(dir.join("package.json"), r#"{"dependencies":{"a":"1"}}"#).expect("write");
        git(&["add", "package.json"]);
        git(&["commit", "-qm", "base"]);
        // The staged blob is a symlink whose target text is a valid object, so
        // only the index mode (`120000`) reveals it is not a regular file.
        fs::remove_file(dir.join("package.json")).expect("remove");
        std::os::unix::fs::symlink("{}", dir.join("package.json")).expect("symlink");
        git(&["add", "package.json"]);
        // TD: staged symlink, working tree deletes it.
        fs::remove_file(dir.join("package.json")).expect("remove");
        assert_eq!(status_of(), "TD package.json");
        assert_eq!(
            manifest_violation(&dir, "TD", "package.json", &regular).expect("readable"),
            Some("package.json is not a regular file: package.json".to_string())
        );
        // TT: staged symlink, working tree is a clean regular file again.
        fs::write(dir.join("package.json"), "{}").expect("write");
        assert_eq!(status_of(), "TT package.json");
        assert_eq!(
            manifest_violation(&dir, "TT", "package.json", &regular).expect("readable"),
            Some("package.json is not a regular file: package.json".to_string())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A throwaway repository for the `package.json` guard tests. Git runs with
    /// direct arguments (no shell), so bracketed and magic-looking names reach
    /// git exactly as written.
    struct ManifestSandbox {
        dir: PathBuf,
    }

    impl ManifestSandbox {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ds-manifest-{label}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("dir");
            let sandbox = Self { dir };
            sandbox.git(&["init", "-q"]);
            sandbox
        }

        fn git(&self, args: &[&str]) {
            let status = Command::new("git")
                .arg("-C")
                .arg(&self.dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@e"])
                .args(args)
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?}");
        }

        fn write(&self, path: &str, text: &str) {
            let full = self.dir.join(path);
            fs::create_dir_all(full.parent().expect("parent")).expect("parent dir");
            fs::write(&full, text).expect("write");
        }

        #[cfg(unix)]
        fn symlink(&self, path: &str, target: &str) {
            let full = self.dir.join(path);
            fs::create_dir_all(full.parent().expect("parent")).expect("parent dir");
            let _ = fs::remove_file(&full);
            std::os::unix::fs::symlink(target, &full).expect("symlink");
        }

        fn status(&self) -> String {
            String::from_utf8_lossy(
                &Command::new("git")
                    .arg("-C")
                    .arg(&self.dir)
                    .args(["status", "--porcelain=v1", "--no-renames"])
                    .output()
                    .expect("git")
                    .stdout,
            )
            .trim_end()
            .to_string()
        }

        #[cfg(unix)]
        fn code(&self) -> String {
            let status = self.status();
            status.get(..2).expect("status code").to_string()
        }

        fn violation(&self, status: &str, path: &str) -> Option<String> {
            let regular = |path: &Path| {
                fs::symlink_metadata(path)
                    .ok()
                    .map(|meta| meta.file_type().is_file())
            };
            manifest_violation(&self.dir, status, path, &regular).expect("readable")
        }
    }

    impl Drop for ManifestSandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn staged_symlink_manifest_at_a_literal_bracketed_path_is_rejected() {
        let repo = ManifestSandbox::new("bracket-link");
        repo.write(
            "packages/app/package.json",
            r#"{"name":"app","version":"1.0.0","dependencies":{"a":"^1.0.0"}}"#,
        );
        repo.git(&[
            "--literal-pathspecs",
            "add",
            "--",
            "packages/app/package.json",
        ]);
        repo.git(&["commit", "-qm", "base"]);
        let path = "packages/[a]pp/package.json";
        repo.symlink(path, "{}");
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        assert_eq!(repo.status(), format!("A  {path}"));
        assert_eq!(
            repo.violation("A ", path),
            Some(format!("package.json is not a regular file: {path}"))
        );
        fs::remove_file(repo.dir.join(path)).expect("remove");
        assert_eq!(repo.status(), format!("AD {path}"));
        assert_eq!(
            repo.violation("AD", path),
            Some(format!("package.json is not a regular file: {path}"))
        );
        repo.write(path, r#"{"name":"replaced","version":"2.0.0"}"#);
        let code = repo.code();
        assert!(code.starts_with('A'), "{code}");
        assert_eq!(
            repo.violation(&code, path),
            Some(format!("package.json is not a regular file: {path}"))
        );
    }

    #[test]
    fn staged_bracketed_manifest_without_dependency_changes_is_allowed() {
        let repo = ManifestSandbox::new("bracket-clean");
        repo.write(
            "src/routes/i/package.json",
            r#"{"name":"sibling","version":"1.0.0"}"#,
        );
        repo.git(&[
            "--literal-pathspecs",
            "add",
            "--",
            "src/routes/i/package.json",
        ]);
        repo.git(&["commit", "-qm", "base"]);
        let path = "src/routes/[id]/package.json";
        repo.write(path, r#"{"name":"route","version":"1.0.0"}"#);
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        assert_eq!(repo.status(), format!("A  {path}"));
        assert_eq!(repo.violation("A ", path), None);
    }

    #[test]
    fn staged_bracketed_manifest_dependency_changes_are_rejected() {
        let repo = ManifestSandbox::new("bracket-dep");
        repo.write(
            "src/routes/i/package.json",
            r#"{"name":"sibling","version":"1.0.0"}"#,
        );
        repo.git(&[
            "--literal-pathspecs",
            "add",
            "--",
            "src/routes/i/package.json",
        ]);
        repo.write(
            "packages/app/package.json",
            r#"{"name":"app","version":"1.0.0","dependencies":{"a":"^1.0.0"}}"#,
        );
        repo.git(&[
            "--literal-pathspecs",
            "add",
            "--",
            "packages/app/package.json",
        ]);
        repo.git(&["commit", "-qm", "base"]);

        let route = "src/routes/[id]/package.json";
        repo.write(route, r#"{"dependencies":{"evil":"1"}}"#);
        repo.git(&["--literal-pathspecs", "add", "--", route]);
        assert_eq!(repo.status(), format!("A  {route}"));
        assert_eq!(
            repo.violation("A ", route),
            Some("new or changed dependency: dependencies.evil".to_string())
        );
        fs::remove_file(repo.dir.join(route)).expect("remove");
        assert_eq!(repo.status(), format!("AD {route}"));
        assert_eq!(
            repo.violation("AD", route),
            Some("new or changed dependency: dependencies.evil".to_string())
        );

        let copy = "packages/[a]pp/package.json";
        repo.write(
            copy,
            r#"{"name":"app","version":"1.0.0","dependencies":{"a":"^1.0.0"}}"#,
        );
        repo.git(&["--literal-pathspecs", "add", "--", copy]);
        assert_eq!(
            repo.violation("A ", copy),
            Some("new or changed dependency: dependencies.a".to_string())
        );
        fs::remove_file(repo.dir.join(copy)).expect("remove");
        assert_eq!(
            repo.violation("AD", copy),
            Some("new or changed dependency: dependencies.a".to_string())
        );
    }

    #[test]
    fn committed_bracketed_manifest_allows_version_edits_and_rejects_repointed_dependencies() {
        let repo = ManifestSandbox::new("bracket-edit");
        repo.write(
            "src/routes/i/package.json",
            r#"{"name":"sibling","version":"1.0.0"}"#,
        );
        repo.git(&[
            "--literal-pathspecs",
            "add",
            "--",
            "src/routes/i/package.json",
        ]);
        let path = "src/routes/[id]/package.json";
        repo.write(
            path,
            r#"{"name":"route","version":"1.0.0","dependencies":{"a":"^1.0.0"}}"#,
        );
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        repo.git(&["commit", "-qm", "base"]);

        repo.write(
            path,
            r#"{"name":"route","version":"2.0.0","dependencies":{"a":"^1.0.0"}}"#,
        );
        assert_eq!(repo.status(), format!(" M {path}"));
        assert_eq!(repo.violation(" M", path), None);
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        assert_eq!(repo.status(), format!("M  {path}"));
        assert_eq!(repo.violation("M ", path), None);

        repo.write(
            path,
            r#"{"name":"route","version":"2.0.0","dependencies":{"a":"github:evil/repo"}}"#,
        );
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        assert_eq!(repo.status(), format!("M  {path}"));
        assert_eq!(
            repo.violation("M ", path),
            Some("new or changed dependency: dependencies.a".to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn pathspec_magic_and_wildcard_manifest_paths_are_matched_literally() {
        let magic = ManifestSandbox::new("pathspec-magic");
        magic.symlink("package.json", "{}");
        magic.git(&["add", "--", "package.json"]);
        magic.git(&["commit", "-qm", "base"]);
        let literal = ":(icase)package.json";
        magic.write(literal, r#"{"name":"literal","version":"1.0.0"}"#);
        magic.git(&["--literal-pathspecs", "add", "--", literal]);
        assert_eq!(magic.violation("A ", literal), None);
        magic.write(literal, r#"{"dependencies":{"evil":"1"}}"#);
        magic.git(&["--literal-pathspecs", "add", "--", literal]);
        assert_eq!(
            magic.violation("A ", literal),
            Some("new or changed dependency: dependencies.evil".to_string())
        );

        let wildcard = ManifestSandbox::new("pathspec-wildcard");
        wildcard.symlink("packages/ab/package.json", "{}");
        wildcard.git(&["add", "--", "packages/ab/package.json"]);
        wildcard.git(&["commit", "-qm", "base"]);
        let path = "packages/a*b/package.json";
        wildcard.write(path, r#"{"name":"literal","version":"1.0.0"}"#);
        wildcard.git(&["--literal-pathspecs", "add", "--", path]);
        assert_eq!(wildcard.violation("A ", path), None);
        wildcard.write(path, r#"{"dependencies":{"evil":"1"}}"#);
        wildcard.git(&["--literal-pathspecs", "add", "--", path]);
        assert_eq!(
            wildcard.violation("A ", path),
            Some("new or changed dependency: dependencies.evil".to_string())
        );
    }

    #[test]
    fn added_lines_for_a_literal_bracketed_test_path() {
        let repo = ManifestSandbox::new("added-bracket");
        let path = "src/routes/[id]/+page.test.ts";
        repo.write(path, "test('route', () => {});\n");
        repo.write("src/routes/i/+page.test.ts", "test('sibling', () => {});\n");
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        repo.git(&[
            "--literal-pathspecs",
            "add",
            "--",
            "src/routes/i/+page.test.ts",
        ]);
        repo.git(&["commit", "-qm", "base"]);
        repo.write(
            path,
            "test('route', () => {});\ntest.skip('route', () => {});\n",
        );
        repo.write(
            "src/routes/i/+page.test.ts",
            "test('sibling', () => {});\ntest.skip('sibling', () => {});\n",
        );
        assert_eq!(
            repo.status(),
            format!(" M {path}\n M src/routes/i/+page.test.ts")
        );
        let regular = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|meta| meta.file_type().is_file())
        };
        let text = added(" M", path, &repo.dir, &regular).expect("added lines");
        assert_eq!(text, "test.skip('route', () => {});");
        assert!(has_skip_marker(&text), "{text}");
    }

    #[test]
    fn added_lines_for_a_literal_wildcard_test_path_do_not_bleed_from_a_sibling() {
        let repo = ManifestSandbox::new("added-wildcard");
        let path = "tests/a*b.test.ts";
        let sibling = "tests/axb.test.ts";
        repo.write(path, "test('wild', () => {});\n");
        repo.write(sibling, "test('sibling', () => {});\n");
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        repo.git(&["--literal-pathspecs", "add", "--", sibling]);
        repo.git(&["commit", "-qm", "base"]);
        repo.write(path, "test('wild', () => { expect(1).toBe(1); });\n");
        repo.write(sibling, "test.skip('sibling', () => {});\n");
        let regular = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|meta| meta.file_type().is_file())
        };
        let text = added(" M", path, &repo.dir, &regular).expect("added lines");
        assert_eq!(text, "test('wild', () => { expect(1).toBe(1); });");
        assert!(!has_skip_marker(&text), "{text}");
        repo.write(path, "test.skip('wild', () => {});\n");
        let text = added(" M", path, &repo.dir, &regular).expect("added lines");
        assert!(has_skip_marker(&text), "{text}");
    }

    #[test]
    fn added_lines_for_a_literal_pathspec_magic_test_path() {
        let repo = ManifestSandbox::new("added-magic");
        let path = ":(icase)foo.test.ts";
        repo.write(path, "test('magic', () => {});\n");
        repo.write("Foo.test.ts", "test('sibling', () => {});\n");
        repo.git(&["--literal-pathspecs", "add", "--", path]);
        repo.git(&["--literal-pathspecs", "add", "--", "Foo.test.ts"]);
        repo.git(&["commit", "-qm", "base"]);
        repo.write(
            path,
            "test('magic', () => {});\ntest.skip('magic', () => {});\n",
        );
        let regular = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|meta| meta.file_type().is_file())
        };
        let text = added(" M", path, &repo.dir, &regular).expect("added lines");
        assert_eq!(text, "test.skip('magic', () => {});");
        assert!(has_skip_marker(&text), "{text}");
    }

    #[test]
    fn added_lines_fail_closed_when_git_diff_fails() {
        let repo = ManifestSandbox::new("added-unborn");
        repo.write("src/a.test.ts", "test('a', () => {});\n");
        let regular = |path: &Path| {
            fs::symlink_metadata(path)
                .ok()
                .map(|meta| meta.file_type().is_file())
        };
        assert_eq!(added(" M", "src/a.test.ts", &repo.dir, &regular), Err(()));
    }

    fn pgid_of(pid: &str) -> String {
        let output = Command::new("ps")
            .args(["-o", "pgid=", "-p", pid])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn ps_stat(pid: &str) -> String {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn wait_pgid(pid: &str, child: &str) -> String {
        for _ in 0..40 {
            let pgid = pgid_of(pid);
            if pgid == child {
                return pgid;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("process {pid} did not lead process group {child}");
    }

    fn wait_pidfile(path: &Path) -> String {
        for _ in 0..40 {
            if let Ok(text) = fs::read_to_string(path) {
                let pid = text.trim().to_string();
                if !pid.is_empty() {
                    return pid;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{} was never written", path.display());
    }

    struct ReapSandbox {
        dir: PathBuf,
        sentinel: PathBuf,
        outside: std::process::Child,
        launchers: Vec<std::process::Child>,
        cleanup: Vec<String>,
    }

    impl ReapSandbox {
        fn new(label: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            let dir = std::env::temp_dir().join(format!(
                "ds-reap-unit-{}-{label}-{stamp}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("reap dir");
            let sentinel = dir.join("reap-sentinel");
            fs::write(&sentinel, b"x").expect("sentinel");
            let outside = Command::new("sleep")
                .arg("60")
                .current_dir(std::env::temp_dir())
                .spawn()
                .expect("outside process");
            Self {
                dir,
                sentinel,
                outside,
                launchers: Vec::new(),
                cleanup: Vec::new(),
            }
        }

        fn spawn(&mut self, script: &str, pidfile: Option<&Path>) -> String {
            let spawned = self
                .dir
                .join(format!("spawned-{}.pid", self.launchers.len()));
            let mut command = Command::new("bash");
            command
                .arg("-c")
                .arg(format!("({script}) 9<\"$1\" & echo $! > \"$2\"; wait"))
                .arg("bash")
                .arg(&self.sentinel)
                .arg(&spawned)
                .current_dir(std::env::temp_dir())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            if let Some(pidfile) = pidfile {
                command.env("PIDFILE", pidfile);
            }
            let launcher = command.spawn().expect("spawn sentinel holder");
            self.launchers.push(launcher);
            wait_pidfile(&spawned)
        }
    }

    impl Drop for ReapSandbox {
        fn drop(&mut self) {
            for target in &self.cleanup {
                let _ = Command::new("kill").args(["-9", target]).output();
            }
            for launcher in &mut self.launchers {
                let _ = launcher.kill();
                let _ = launcher.wait();
            }
            let _ = self.outside.kill();
            let _ = self.outside.wait();
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn reap_flags_refuse_bad_input_and_the_callers_group() {
        let pid = std::process::id().to_string();
        let base = vec!["/tmp/wt".to_string(), pid.clone()];
        for extra in [
            vec!["--bogus"],
            vec!["--pgid"],
            vec!["--sentinel"],
            vec!["--pgid", "0"],
            vec!["--pgid", "abc"],
            vec!["--pgid", "1", "--pgid", "2"],
            vec!["--sentinel", "a", "--sentinel", "b"],
        ] {
            let mut argv = base.clone();
            argv.extend(extra.iter().map(|value| value.to_string()));
            assert_eq!(pids_or_reap("reap", &argv), 2, "{argv:?}");
        }
        assert_eq!(pids_or_reap("reap", &["only".to_string()]), 2);

        let dir = std::env::temp_dir().join(format!("ds-reap-flags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("flags dir");
        let missing = dir.join("missing");
        let argv = vec![
            dir.to_string_lossy().into_owned(),
            pid.clone(),
            "--sentinel".into(),
            missing.to_string_lossy().into_owned(),
        ];
        assert_eq!(pids_or_reap("reap", &argv), 1, "missing sentinel");

        #[cfg(unix)]
        {
            let target = dir.join("target");
            fs::write(&target, b"x").expect("sentinel target");
            let link = dir.join("link");
            std::os::unix::fs::symlink(&target, &link).expect("sentinel symlink");
            let argv = vec![
                dir.to_string_lossy().into_owned(),
                pid.clone(),
                "--sentinel".into(),
                link.to_string_lossy().into_owned(),
            ];
            assert_eq!(pids_or_reap("reap", &argv), 1, "symlink sentinel");
        }

        let argv = vec![
            dir.to_string_lossy().into_owned(),
            pid.clone(),
            "--pgid".into(),
            pgid_of(&pid),
        ];
        assert_eq!(pids_or_reap("reap", &argv), 1, "caller pgid");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reap_catches_a_child_that_leaves_the_worktree() {
        let mut sandbox = ReapSandbox::new("cd");
        let child = sandbox.spawn(
            "cd / && exec perl -MPOSIX -e 'POSIX::setpgid(0,0); chdir q{/}; exec q{sleep}, q{30}'",
            None,
        );
        let my_pgid = pgid_of(&std::process::id().to_string());
        let pgid = wait_pgid(&child, &child);
        assert_ne!(pgid, my_pgid, "the child did not lead its own group");
        sandbox.cleanup.push(format!("-{pgid}"));
        let keep = ancestors(&std::process::id().to_string()).expect("ancestors");
        let dir = sandbox.dir.to_string_lossy().into_owned();
        let found = targets(&dir, &keep, Some(&pgid), None).expect("scan");
        let outside = sandbox.outside.id().to_string();
        assert!(found.contains(&child), "found {found:?}");
        assert!(!found.contains(&outside), "outside in {found:?}");
        let argv = vec![
            dir.clone(),
            std::process::id().to_string(),
            "--pgid".into(),
            pgid.clone(),
        ];
        assert_eq!(pids_or_reap("reap", &argv), 0);
        let left = targets(&dir, &keep, Some(&pgid), None).expect("rescan");
        assert!(left.is_empty(), "left {left:?}");
        assert!(
            Command::new("kill")
                .args(["-0", &outside])
                .status()
                .is_ok_and(|status| status.success()),
            "outside process was signalled"
        );
    }

    #[test]
    fn pgid_targets_skips_zombies_but_keeps_live_rows() {
        let mut sandbox = ReapSandbox::new("zombie");
        let pidfile = sandbox.dir.join("zombie.pid");
        sandbox.spawn(
            "cd / && exec perl -MPOSIX -e 'POSIX::setpgid(0,0); my $pid = fork(); if ($pid == 0) { exit 0; } open my $f, q{>}, $ENV{PIDFILE} or die; print $f $$, q{ }, $pid; close $f; sleep 30;'",
            Some(&pidfile),
        );
        let written = wait_pidfile(&pidfile);
        let mut parts = written.split_whitespace();
        let leader = parts.next().expect("leader pid").to_string();
        let zombie = parts.next().expect("zombie pid").to_string();
        let pgid = wait_pgid(&leader, &leader);
        assert_ne!(pgid, pgid_of(&std::process::id().to_string()));
        sandbox.cleanup.push(format!("-{pgid}"));
        let mut stat = String::new();
        for _ in 0..40 {
            stat = ps_stat(&zombie);
            if stat.contains('Z') {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(stat.contains('Z'), "child is not a zombie: {stat:?}");
        let keep = ancestors(&std::process::id().to_string()).expect("ancestors");
        let found = pgid_targets(&pgid, &keep).expect("scan");
        assert!(found.contains(&leader), "found {found:?}");
        assert!(!found.contains(&zombie), "zombie in {found:?}");
        let mut with_leader = keep.clone();
        with_leader.insert(leader.clone());
        assert!(
            pgid_targets(&pgid, &with_leader).is_err(),
            "caller-PGID refusal must still trigger"
        );
    }

    #[test]
    fn reap_catches_a_child_that_detaches_into_a_new_session() {
        let mut sandbox = ReapSandbox::new("setsid");
        let pidfile = sandbox.dir.join("detached.pid");
        sandbox.spawn(
            "cd / && if command -v setsid >/dev/null 2>&1; then exec setsid sh -c 'echo $$ > \"$PIDFILE\"; exec sleep 30'; else exec perl -MPOSIX -e 'POSIX::setsid(); open my $f, q{>}, $ENV{PIDFILE} or die; print $f $$; close $f; chdir q{/}; exec q{sleep}, q{30}'; fi",
            Some(&pidfile),
        );
        let detached = wait_pidfile(&pidfile);
        sandbox.cleanup.push(detached.clone());
        let keep = ancestors(&std::process::id().to_string()).expect("ancestors");
        assert_ne!(
            pgid_of(&detached),
            pgid_of(&std::process::id().to_string()),
            "the child did not detach"
        );
        let dir = sandbox.dir.to_string_lossy().into_owned();
        let sentinel = sandbox.sentinel.to_string_lossy().into_owned();
        let found = targets(&dir, &keep, None, Some(&sentinel)).expect("scan");
        assert!(
            found.contains(&detached),
            "found {found:?} detached {detached}"
        );
        let argv = vec![
            dir.clone(),
            std::process::id().to_string(),
            "--sentinel".into(),
            sentinel.clone(),
        ];
        assert_eq!(pids_or_reap("reap", &argv), 0);
        let left = targets(&dir, &keep, None, Some(&sentinel)).expect("rescan");
        assert!(left.is_empty(), "left {left:?}");
    }
    fn plan_setup() -> Setup {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/ds-dev-protocol");
        let cfg = routing::load(&dir).unwrap();
        let implementers = routing::implementer_routes(&cfg).unwrap();
        Setup { cfg, implementers }
    }

    fn plan_lookup_case(
        route: &str,
        model: &str,
        effort: &str,
        driver_kind: &str,
        ui: Option<bool>,
    ) -> u8 {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ds-plan-lookup-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let plan_file = dir.join("plan-k.json");
        let body = r#"{"structured_output":{"gate":"plan","tier":"medium","acceptance_criteria":["a"],"design":"d","files":["f"],"tests":["t"],"risks":[],"rollback":"r"}}"#;
        fs::write(&plan_file, format!("{body}\n")).unwrap();
        let digest = sha(&plan_file);
        let mut row = serde_json::json!({"gate":"plan","status":"ok","verdict":"pass","key":"k","route":route,"model":model,"effort":effort,"driver_kind":driver_kind,"account":"account-a","provenance_mode":"t3-verified","engine":"t3-delegate","file":"plan-k.json","file_sha256":digest,"session_id":"child-1","parent_thread_id":"parent-1"});
        if let Some(ui) = ui {
            row["ui"] = Value::Bool(ui);
        }
        let log = format!("{}\n", serde_json::to_string(&row).unwrap());
        fs::write(dir.join("gates.log"), log).unwrap();
        let code = plan_command(&plan_setup(), &dir, "step-1", None);
        let _ = fs::remove_dir_all(&dir);
        code
    }

    #[test]
    fn plan_lookup_accepts_t3_verified_neon_opencode_plan_rows() {
        let route = "neon_opencode";
        let model = "google-ai-plan/gemini-4-neon";
        let dk = "opencode";
        let ok = |ui: Option<bool>, effort: &str| plan_lookup_case(route, model, effort, dk, ui);
        for (ui, effort) in [
            (None, "medium"),
            (Some(false), "high"),
            (Some(true), "medium"),
        ] {
            assert_eq!(ok(ui, effort), 0);
        }
    }

    #[test]
    fn plan_lookup_rejects_bad_neon_opencode_plan_rows() {
        let run = |route: &str, model: &str, effort: &str, driver_kind: &str| {
            plan_lookup_case(route, model, effort, driver_kind, None)
        };
        let raw = [
            "neon_opencode|google-ai-plan/gemini-4-neon|medium|antigravity",
            "neon_opencode|gemini-4-neon|medium|opencode",
            "neon_opencode|google-ai-plan/gemini-4-neon|low|opencode",
            "deepseek|opencode-go/deepseek-v4.1-flash|high|opencode",
        ];
        for line in raw {
            let f: Vec<&str> = line.split('|').collect();
            assert_eq!(run(f[0], f[1], f[2], f[3]), 1);
        }
    }

    fn low_brief_dir(label: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ds-low-brief-{}-{label}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn low_plan() -> Value {
        serde_json::json!({
            "gate": "plan",
            "tier": "low",
            "acceptance_criteria": ["a"],
            "design": "d",
            "files": ["src/a.txt"],
            "tests": ["t"],
            "risks": [],
            "rollback": "r"
        })
    }

    fn write_low_brief(dir: &Path, plan: &Value, facts_sha: &str, ts: &str) -> String {
        let brief = serde_json::json!({
            "structured_output": plan,
            "facts_sha256": facts_sha,
            "ts": ts
        });
        let path = dir.join("brief-low.json");
        fs::write(
            &path,
            format!("{}\n", serde_json::to_string(&brief).unwrap()),
        )
        .unwrap();
        sha(&path)
    }

    #[test]
    fn low_brief_validation_accepts_and_rejects_fail_closed() {
        let dir = low_brief_dir("valid");
        fs::write(dir.join("facts.md"), "facts\n").unwrap();
        let facts_sha = sha(&dir.join("facts.md"));
        let digest = write_low_brief(&dir, &low_plan(), &facts_sha, "2026-11-01T00:00:00Z");
        let brief = validate_low_brief(&dir, true).expect("valid low brief");
        assert_eq!(brief.sha256, digest);
        assert_eq!(
            brief.ts,
            pytext::parse_timestamp("2026-11-01T00:00:00Z").unwrap()
        );
        assert!(validate_low_brief(&dir, false).is_ok());

        let mut tampered = low_plan();
        tampered["files"] = serde_json::json!(["./src/a.txt"]);
        write_low_brief(&dir, &tampered, &facts_sha, "2026-11-01T00:00:00Z");
        assert!(validate_low_brief(&dir, true).is_ok());

        let mut tampered = low_plan();
        tampered["open_questions"] = serde_json::json!(["q"]);
        write_low_brief(&dir, &tampered, &facts_sha, "2026-11-01T00:00:00Z");
        assert!(validate_low_brief(&dir, true).is_err());

        let mut tampered = low_plan();
        tampered["extra"] = serde_json::json!(true);
        write_low_brief(&dir, &tampered, &facts_sha, "2026-11-01T00:00:00Z");
        assert!(validate_low_brief(&dir, true).is_err());

        let mut tampered = low_plan();
        tampered["tier"] = serde_json::json!("medium");
        write_low_brief(&dir, &tampered, &facts_sha, "2026-11-01T00:00:00Z");
        assert!(validate_low_brief(&dir, true).is_err());

        for bad in [
            "AGENTS.md",
            ".github/workflows/ci.yml",
            ".GitHub/workflows/ci.yml",
            "bun.lock",
            "package-lock.json",
        ] {
            let mut tampered = low_plan();
            tampered["files"] = serde_json::json!([bad]);
            write_low_brief(&dir, &tampered, &facts_sha, "2026-11-01T00:00:00Z");
            assert!(
                validate_low_brief(&dir, true).is_err(),
                "{bad} must be rejected"
            );
        }

        let mut missing_item = low_plan();
        missing_item["acceptance_criteria"] = serde_json::json!([""]);
        write_low_brief(&dir, &missing_item, &facts_sha, "2026-11-01T00:00:00Z");
        let problem = validate_low_brief(&dir, true)
            .err()
            .expect("empty acceptance criterion");
        assert!(
            problem.contains("must contain non-empty strings"),
            "{problem}"
        );

        let mut non_string = low_plan();
        non_string["tests"] = serde_json::json!([1]);
        write_low_brief(&dir, &non_string, &facts_sha, "2026-11-01T00:00:00Z");
        let problem = validate_low_brief(&dir, true)
            .err()
            .expect("non-string test entry");
        assert!(
            problem.contains("brief-low.json tests must contain strings"),
            "{problem}"
        );

        write_low_brief(&dir, &low_plan(), &facts_sha, "2026-11-01T00:00:00Z");
        fs::write(dir.join("facts.md"), "other\n").unwrap();
        assert!(validate_low_brief(&dir, true).is_err());
        assert!(validate_low_brief(&dir, false).is_ok());

        #[cfg(unix)]
        {
            fs::write(dir.join("facts.md"), "facts\n").unwrap();
            let target = dir.join("real-brief.json");
            fs::copy(dir.join("brief-low.json"), &target).unwrap();
            fs::remove_file(dir.join("brief-low.json")).unwrap();
            std::os::unix::fs::symlink(&target, dir.join("brief-low.json")).unwrap();
            assert!(validate_low_brief(&dir, true).is_err());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_lookup_accepts_brief_low_only_on_low_without_plan_row() {
        let dir = low_brief_dir("lookup");
        fs::write(dir.join("facts.md"), "facts\n").unwrap();
        let facts_sha = sha(&dir.join("facts.md"));
        let digest = write_low_brief(&dir, &low_plan(), &facts_sha, "2026-11-01T00:00:00Z");
        let setup = plan_setup();
        assert_eq!(plan_command(&setup, &dir, "step-1", Some("low")), 0);
        assert_eq!(plan_command(&setup, &dir, "step-1", None), 1);
        assert_eq!(plan_command(&setup, &dir, "step-1", Some("medium")), 1);

        fs::write(
            dir.join("impl.log"),
            format!(
                "{{\"step\":\"step-1\",\"plan_sha256\":\"{digest}\",\"status\":\"done\"}}\n{{\"step\":\"step-1\",\"plan_sha256\":\"{digest}\",\"status\":\"failed\"}}\n"
            ),
        )
        .unwrap();
        assert_eq!(plan_command(&setup, &dir, "step-1", Some("low")), 0);

        let row = serde_json::json!({
            "gate": "plan",
            "status": "ok",
            "verdict": "pass",
            "key": "k",
            "route": "wrong",
            "model": "wrong",
            "effort": "medium",
            "account": "account-a",
            "provenance_mode": "t3-verified",
            "engine": "t3-delegate",
            "file": "plan-k.json",
            "file_sha256": digest,
            "session_id": "child-1",
            "parent_thread_id": "parent-1"
        });
        fs::write(
            dir.join("gates.log"),
            format!("{}\n", serde_json::to_string(&row).unwrap()),
        )
        .unwrap();
        assert_eq!(
            plan_command(&setup, &dir, "step-1", Some("low")),
            1,
            "a tampered ok plan row must never fall back to brief-low.json"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_lookup_refuses_brief_low_when_authorized_epoch_exists() {
        let dir = low_brief_dir("epoch");
        fs::write(dir.join("facts.md"), "facts\n").unwrap();
        let facts_sha = sha(&dir.join("facts.md"));
        write_low_brief(&dir, &low_plan(), &facts_sha, "2026-11-01T00:00:00Z");
        let epoch_file = dir.join("epoch-e1.json");
        fs::write(
            &epoch_file,
            "{\"structured_output\":{\"gate\":\"epoch\",\"verdict\":\"pass\"}}\n",
        )
        .unwrap();
        let epoch_sha = sha(&epoch_file);
        let epoch_row = serde_json::json!({
            "gate": "epoch",
            "status": "ok",
            "verdict": "pass",
            "key": "e1",
            "file": "epoch-e1.json",
            "file_sha256": epoch_sha
        });
        fs::write(
            dir.join("gates.log"),
            format!("{}\n", serde_json::to_string(&epoch_row).unwrap()),
        )
        .unwrap();
        let setup = plan_setup();
        assert_eq!(
            plan_command(&setup, &dir, "step-1", Some("low")),
            1,
            "an active authorized epoch refuses the brief-low.json fallback"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn routing_setup() -> Setup {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/ds-dev-protocol");
        let cfg = routing::load(&dir).unwrap();
        let implementers = routing::implementer_routes(&cfg).unwrap();
        Setup { cfg, implementers }
    }

    fn temp_case_dir(label: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ds-impl-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_export(
        path: &Path,
        session: &str,
        provider: &str,
        id: &str,
        variant: &str,
        cost: &str,
    ) {
        let text = format!(
            "{{\"info\": {{\"id\": \"{session}\", \"tokens\": {{\"input\": 10, \"output\": 5}}, \"cost\": {cost}}}, \"messages\": [{{\"type\": \"assistant\", \"model\": {{\"providerID\": \"{provider}\", \"id\": \"{id}\", \"variant\": \"{variant}\"}}}}]}}\n"
        );
        fs::write(path, text).unwrap();
    }

    #[test]
    fn dsclass_resolves_primary_or_fallback_route_and_rejects_unknown_routes() {
        let setup = routing_setup();
        let dir = temp_case_dir("dsclass");
        let events = dir.join("events");
        fs::write(&events, "").unwrap();
        let primary = &setup.implementers[0];
        let fallback = &setup.implementers[1];
        let primary_export = dir.join("primary.json");
        write_export(
            &primary_export,
            "s1",
            &primary.provider,
            &primary.model_id,
            &primary.effort,
            "0",
        );
        let args3 = vec![
            primary_export.display().to_string(),
            events.display().to_string(),
            "s1".to_string(),
        ];
        let line = dsclass_result(&setup, &args3).unwrap();
        assert!(line.starts_with("ok\t"), "{line}");
        assert_eq!(line.split('\t').nth(2), Some("10"));
        let mut args4 = args3.clone();
        args4.push("deepseek".to_string());
        assert!(dsclass_result(&setup, &args4).unwrap().starts_with("ok\t"));
        let mut empty_route = args3.clone();
        empty_route.push(String::new());
        assert!(
            dsclass_result(&setup, &empty_route)
                .unwrap()
                .starts_with("ok\t")
        );

        let fallback_export = dir.join("fallback.json");
        write_export(
            &fallback_export,
            "s2",
            &fallback.provider,
            &fallback.model_id,
            &fallback.effort,
            "0",
        );
        let fargs = vec![
            fallback_export.display().to_string(),
            events.display().to_string(),
            "s2".to_string(),
            "helium_opencode".to_string(),
        ];
        let fline = dsclass_result(&setup, &fargs).unwrap();
        assert!(fline.starts_with("ok\t"), "{fline}");

        let mismatch = vec![
            primary_export.display().to_string(),
            events.display().to_string(),
            "s1".to_string(),
            "helium_opencode".to_string(),
        ];
        let mline = dsclass_result(&setup, &mismatch).unwrap();
        assert!(mline.starts_with("unavailable\tmodel "), "{mline}");

        let cost_export = dir.join("cost.json");
        write_export(
            &cost_export,
            "s3",
            &fallback.provider,
            &fallback.model_id,
            &fallback.effort,
            "0.01",
        );
        let cargs = vec![
            cost_export.display().to_string(),
            events.display().to_string(),
            "s3".to_string(),
            "helium_opencode".to_string(),
        ];
        let cline = dsclass_result(&setup, &cargs).unwrap();
        assert!(cline.starts_with("unavailable\tcost: 0.01"), "{cline}");

        let nan_events = dir.join("nan_events");
        fs::write(
            &nan_events,
            "{\"type\": \"step_finish\", \"part\": {\"cost\": NaN}}\n",
        )
        .unwrap();
        let nan_export = dir.join("nan.json");
        write_export(
            &nan_export,
            "s4",
            &primary.provider,
            &primary.model_id,
            &primary.effort,
            "0",
        );
        let nargs = vec![
            nan_export.display().to_string(),
            nan_events.display().to_string(),
            "s4".to_string(),
        ];
        let nline = dsclass_result(&setup, &nargs).unwrap();
        assert!(nline.starts_with("unavailable\tcost: nan"), "{nline}");

        let neg_events = dir.join("neg_events");
        fs::write(
            &neg_events,
            "{\"type\": \"step_finish\", \"part\": {\"cost\": -1}}\n",
        )
        .unwrap();
        let neg_export = dir.join("neg.json");
        write_export(
            &neg_export,
            "s5",
            &primary.provider,
            &primary.model_id,
            &primary.effort,
            "0",
        );
        let gargs = vec![
            neg_export.display().to_string(),
            neg_events.display().to_string(),
            "s5".to_string(),
        ];
        let gline = dsclass_result(&setup, &gargs).unwrap();
        assert!(gline.starts_with("unavailable\tcost: -1"), "{gline}");

        for bad in ["ghost", "neon"] {
            let args = vec![
                primary_export.display().to_string(),
                events.display().to_string(),
                "s1".to_string(),
                bad.to_string(),
            ];
            let err = dsclass_result(&setup, &args).unwrap_err();
            assert_eq!(err.0, 2, "{bad}");
            assert!(err.1.contains("implementer route"), "{bad}: {}", err.1);
        }
        assert_eq!(dsclass_result(&setup, &args3[..2]).unwrap_err().0, 2);
        let mut five = args4.clone();
        five.push("extra".to_string());
        assert_eq!(dsclass_result(&setup, &five).unwrap_err().0, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsclass_cost_breach_precedes_model_and_provider_errors() {
        let setup = routing_setup();
        let dir = temp_case_dir("dsclass-cost-first");
        let events = dir.join("events");
        fs::write(&events, "").unwrap();
        let primary = &setup.implementers[0];
        let wrong_model = dir.join("wrong-model.json");
        write_export(
            &wrong_model,
            "s1",
            "wrong-provider",
            "wrong-model",
            &primary.effort,
            "0.05",
        );
        let args = vec![
            wrong_model.display().to_string(),
            events.display().to_string(),
            "s1".to_string(),
        ];
        let line = dsclass_result(&setup, &args).unwrap();
        assert_eq!(line, "unavailable\tcost: 0.05\t10\t5\t0.05");
        let provider_error = dir.join("provider-error.json");
        let text = format!(
            "{{\"info\": {{\"id\": \"s2\", \"tokens\": {{\"input\": 10, \"output\": 5}}, \"cost\": 0.05}}, \"messages\": [{{\"type\": \"assistant\", \"model\": {{\"providerID\": \"{}\", \"id\": \"{}\", \"variant\": \"{}\"}}, \"error\": {{\"type\": \"provider.go-limit\"}}}}]}}\n",
            primary.provider, primary.model_id, primary.effort
        );
        fs::write(&provider_error, text).unwrap();
        let args = vec![
            provider_error.display().to_string(),
            events.display().to_string(),
            "s2".to_string(),
        ];
        let line = dsclass_result(&setup, &args).unwrap();
        assert_eq!(line, "unavailable\tcost: 0.05\t10\t5\t0.05");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsclass_event_error_extraction_and_sanitization() {
        let ev1: Value = serde_json::from_str(
            r#"{"type":"error","error":{"type":"provider.auth","message":"bad\tkey\nnow"}}"#,
        )
        .unwrap();
        assert_eq!(
            extract_event_error(&ev1).as_deref(),
            Some("provider.auth: bad key now")
        );
        let ev2: Value = serde_json::from_str(
            r#"{"type":"error","error":{"name":"provider.go-limit","data":{"message":"rate limited"}}}"#,
        )
        .unwrap();
        assert_eq!(
            extract_event_error(&ev2).as_deref(),
            Some("provider.go-limit: rate limited")
        );
        let long = format!(
            "{{\"type\":\"error\",\"error\":{{\"type\":\"provider.go-limit\",\"message\":\"{}\"}}}}",
            "z".repeat(400)
        );
        let ev3: Value = serde_json::from_str(&long).unwrap();
        let got = extract_event_error(&ev3).unwrap();
        assert!(got.starts_with("provider.go-limit: "));
        assert!(got.chars().count() <= 240);
    }

    #[test]
    fn row_and_final_stamp_the_resolved_implementer_route() {
        let setup = routing_setup();
        let dir = temp_case_dir("stamp");
        let evid = dir.join("evid");
        fs::create_dir_all(&evid).unwrap();
        let skill = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/ds-dev-protocol");
        let primary = &setup.implementers[0];
        let fallback = &setup.implementers[1];
        let row_args = |route: &str, model: &str, effort: &str| -> Vec<String> {
            vec![
                "row".into(),
                evid.display().to_string(),
                "s".into(),
                "1".into(),
                "p".into(),
                "high".into(),
                route.into(),
                model.into(),
                effort.into(),
                "done".into(),
                "-".into(),
                "-".into(),
                "0".into(),
                "0".into(),
                "0".into(),
            ]
        };
        assert_eq!(
            cli(&skill, &row_args("", &primary.model, &primary.effort)),
            0
        );
        assert_eq!(
            cli(
                &skill,
                &row_args("helium_opencode", &fallback.model, &fallback.effort)
            ),
            0
        );
        assert_eq!(
            cli(
                &skill,
                &row_args("ghost", &fallback.model, &fallback.effort)
            ),
            2
        );
        let log = fs::read_to_string(evid.join("impl.log")).unwrap();
        let rows: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["route"], "");
        assert_eq!(rows[0]["provider"], "opencode-go");
        assert_eq!(rows[0]["driver_kind"], "opencode");
        assert_eq!(rows[0]["account"], "opencode");
        assert_eq!(rows[1]["route"], "helium_opencode");
        assert_eq!(rows[1]["provider"], "google-ai-plan");
        assert_eq!(rows[1]["driver_kind"], "opencode");
        assert_eq!(rows[1]["account"], "opencode");

        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@e"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        fs::write(repo.join("a.txt"), "a\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "base"]);
        let base = String::from_utf8_lossy(
            &Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .trim()
        .to_string();
        let plan_path = evid.join("plan.json");
        fs::write(&plan_path, "{\"structured_output\":{\"files\":[]}}\n").unwrap();
        fs::create_dir_all(repo.join(".impl")).unwrap();
        fs::write(repo.join(".impl/result.json"), "{\"status\":\"done\"}\n").unwrap();
        let final_args = |route: &str, model: &str, effort: &str| -> Vec<String> {
            vec![
                evid.display().to_string(),
                repo.display().to_string(),
                plan_path.display().to_string(),
                "main-r1-abcdef12".into(),
                "s".into(),
                "1".into(),
                "p".into(),
                "high".into(),
                route.into(),
                model.into(),
                effort.into(),
                "-".into(),
                "0".into(),
                "0".into(),
                "0".into(),
                "-".into(),
                base.clone(),
            ]
        };
        let empty_args = final_args("", &primary.model, &primary.effort);
        assert_eq!(final_command(&setup, &empty_args), 2);
        let fallback_args = final_args("helium_opencode", &fallback.model, &fallback.effort);
        assert_eq!(final_command(&setup, &fallback_args), 0);
        let ghost_args = final_args("ghost", &fallback.model, &fallback.effort);
        assert_eq!(final_command(&setup, &ghost_args), 2);
        let report: Value = serde_json::from_str(
            &fs::read_to_string(evid.join("impl-main-r1-abcdef12.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(report["route"], "helium_opencode");
        assert_eq!(report["provider"], "google-ai-plan");
        assert_eq!(report["driver_kind"], "opencode");
        assert_eq!(report["account"], "opencode");
        let log = fs::read_to_string(evid.join("impl.log")).unwrap();
        let last: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        assert_eq!(last["route"], "helium_opencode");
        assert_eq!(last["provider"], "google-ai-plan");
        assert_eq!(last["driver_kind"], "opencode");
        assert_eq!(last["account"], "opencode");
        assert_eq!(log.lines().count(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    fn impl_row(
        imp: &routing::Implementer,
        status: &str,
        step: Option<&str>,
        round: Option<i64>,
        plan: Option<&str>,
    ) -> Value {
        let mut row = serde_json::json!({
            "route": imp.route,
            "model": imp.model,
            "effort": imp.effort,
            "cost_usd": 0,
            "status": status,
        });
        if let Some(step) = step {
            row["step"] = Value::String(step.to_string());
        }
        if let Some(round) = round {
            row["round"] = Value::from(round);
        }
        if let Some(plan) = plan {
            row["plan_sha256"] = Value::String(plan.to_string());
        }
        row
    }

    fn check_rows(setup: &Setup, rows: &[Value]) -> u8 {
        let dir = temp_case_dir("check");
        let text: Vec<String> = rows
            .iter()
            .map(|row| serde_json::to_string(row).unwrap())
            .collect();
        fs::write(
            dir.join("impl.log"),
            if text.is_empty() {
                String::new()
            } else {
                format!("{}\n", text.join("\n"))
            },
        )
        .unwrap();
        let code = check(&setup.implementers, &dir);
        let _ = fs::remove_dir_all(&dir);
        code
    }

    #[test]
    fn check_accepts_fallback_only_after_prior_tier_unavailable_in_same_scope() {
        let setup = routing_setup();
        let primary = &setup.implementers[0];
        let fallback = &setup.implementers[1];
        assert_eq!(check_rows(&setup, &[]), 0);
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "done", Some("s"), Some(1), Some("p")),
                ]
            ),
            0
        );
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", None, None, None),
                    impl_row(fallback, "done", None, None, None),
                ]
            ),
            0
        );
        assert_eq!(
            check_rows(
                &setup,
                &[impl_row(fallback, "done", Some("s"), Some(1), Some("p"))]
            ),
            1
        );
        assert_eq!(
            check_rows(
                &setup,
                &[impl_row(
                    fallback,
                    "unavailable",
                    Some("s"),
                    Some(1),
                    Some("p")
                )]
            ),
            1
        );
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "failed", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "done", Some("s"), Some(1), Some("p")),
                ]
            ),
            1
        );
        for mutate in [
            |row: &mut Value| row["model"] = Value::String("wrong".into()),
            |row: &mut Value| row["cost_usd"] = Value::from(1.0),
            |row: &mut Value| row["effort"] = Value::String("medium".into()),
        ] {
            let mut bad = impl_row(primary, "unavailable", Some("s"), Some(1), Some("p"));
            mutate(&mut bad);
            assert_eq!(
                check_rows(
                    &setup,
                    &[
                        bad,
                        impl_row(fallback, "done", Some("s"), Some(1), Some("p")),
                    ]
                ),
                1
            );
        }
        for (step, round, plan) in [
            (Some("s"), Some(2), Some("p")),
            (Some("other"), Some(1), Some("p")),
            (Some("s"), Some(1), Some("other")),
        ] {
            assert_eq!(
                check_rows(
                    &setup,
                    &[
                        impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                        impl_row(fallback, "done", step, round, plan),
                    ]
                ),
                1,
                "{step:?} {round:?} {plan:?}"
            );
        }
        let mut wrong = impl_row(fallback, "done", Some("s"), Some(1), Some("p"));
        wrong["model"] = Value::String(primary.model.clone());
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    wrong,
                ]
            ),
            1
        );
        let mut chain = setup.implementers[..2].to_vec();
        let mut third = fallback.clone();
        third.route = "third".into();
        third.provider = "third".into();
        third.model_id = "model".into();
        third.model = "third/model".into();
        third.pinned = "third/model#high".into();
        third.label = "Third".into();
        third.max_cost_usd = serde_json::json!(0);
        chain.push(third.clone());
        let setup3 = Setup {
            cfg: setup.cfg.clone(),
            implementers: chain,
        };
        assert_eq!(
            check_rows(
                &setup3,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(&third, "done", Some("s"), Some(1), Some("p")),
                ]
            ),
            1
        );
        assert_eq!(
            check_rows(
                &setup3,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(&third, "done", Some("s"), Some(1), Some("p")),
                ]
            ),
            0
        );
        let mut start = impl_row(primary, "start", Some("s"), Some(1), Some("p"));
        start["route"] = Value::String(String::new());
        start.as_object_mut().unwrap().remove("model");
        start.as_object_mut().unwrap().remove("effort");
        assert_eq!(check_rows(&setup, &[start.clone()]), 0);
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    start.clone(),
                    impl_row(fallback, "done", Some("s"), Some(1), Some("p")),
                ]
            ),
            1,
            "a start row clears prior fallback justification"
        );
        let mut discarded = start.clone();
        discarded["status"] = Value::String("discarded".into());
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    discarded,
                    impl_row(fallback, "done", Some("s"), Some(1), Some("p")),
                ]
            ),
            1,
            "a discarded row clears prior fallback justification"
        );
        // 3rd-tier T3-delegate fallback (`helium_antigravity`): requires both earlier
        // tiers unavailable AND t3-verified provenance + live account + distinct parent.
        let ag = &setup.implementers[2];
        assert_eq!(ag.route, "helium_antigravity");
        let mut ag_ok = impl_row(ag, "done", Some("s"), Some(1), Some("p"));
        ag_ok["provenance_mode"] = Value::String("t3-verified".into());
        ag_ok["account"] = Value::String("antigravity-acct-7".into());
        ag_ok["session_id"] = Value::String("child-7".into());
        ag_ok["parent_thread_id"] = Value::String("parent-1".into());
        ag_ok["driver_kind"] = Value::String("antigravity".into());
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_ok.clone(),
                ]
            ),
            0,
            "3rd-tier antigravity fallback passes when both earlier tiers unavailable and t3-verified"
        );
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_ok.clone(),
                ]
            ),
            1,
            "3rd-tier antigravity fallback fails when 2nd tier not unavailable"
        );
        let mut ag_unverified = ag_ok.clone();
        ag_unverified
            .as_object_mut()
            .unwrap()
            .remove("provenance_mode");
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_unverified,
                ]
            ),
            1,
            "unverified 3rd-tier row is rejected"
        );
        let mut ag_bad_effort = ag_ok.clone();
        ag_bad_effort["effort"] = Value::String("medium".into());
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_bad_effort,
                ]
            ),
            1,
            "wrong effort on 3rd-tier row is rejected"
        );
        let mut ag_same_thread = ag_ok.clone();
        ag_same_thread["parent_thread_id"] = Value::String("child-7".into());
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_same_thread,
                ]
            ),
            1,
            "child == parent on 3rd-tier row is rejected"
        );
        let mut ag_primary_acct = ag_ok.clone();
        ag_primary_acct["account"] = Value::String("antigravity".into());
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_primary_acct,
                ]
            ),
            0,
            "primary antigravity providerInstanceId matching driver_kind is accepted"
        );
        let mut ag_missing_acct = ag_ok.clone();
        ag_missing_acct.as_object_mut().unwrap().remove("account");
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_missing_acct,
                ]
            ),
            1,
            "missing account on 3rd-tier row is rejected"
        );
        let mut ag_null_acct = ag_ok.clone();
        ag_null_acct["account"] = Value::Null;
        assert_eq!(
            check_rows(
                &setup,
                &[
                    impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                    impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                    ag_null_acct,
                ]
            ),
            1,
            "null account on 3rd-tier row is rejected"
        );
        for (bad_acct, label) in [
            ("", "empty"),
            ("-", "dash"),
            ("antigravity 1", "whitespace"),
            ("antigravity\n", "control character"),
            ("antigravity\x01", "non-whitespace control character"),
        ] {
            let mut ag_bad_acct = ag_ok.clone();
            ag_bad_acct["account"] = Value::String(bad_acct.into());
            assert_eq!(
                check_rows(
                    &setup,
                    &[
                        impl_row(primary, "unavailable", Some("s"), Some(1), Some("p")),
                        impl_row(fallback, "unavailable", Some("s"), Some(1), Some("p")),
                        ag_bad_acct,
                    ]
                ),
                1,
                "{label} account on 3rd-tier row is rejected"
            );
        }
    }

    #[test]
    fn ps_line_handles_long_linux_cmdline_and_rejects_zombies() {
        let long = format!(
            "12345 S bash /{}/skills/ds-dev-protocol/scripts/implement.sh medium --bootstrap none",
            "x".repeat(120)
        );
        assert!(ps_line_is_live_implement(&long));
        assert!(!ps_line_is_live_implement(
            "12345 Z bash /path/to/implement.sh medium"
        ));
        assert!(!ps_line_is_live_implement(
            "12345 Z+ (implement.sh) <defunct>"
        ));
        assert!(!ps_line_is_live_implement("12345 S bash /path/to/other.sh"));
        assert!(is_tainted_outcome_reason("worktree processes survived: 99"));
        assert!(is_tainted_outcome_reason(
            "the process reaper could not confirm the worktree is clear"
        ));
        assert!(is_tainted_outcome_reason("restore to BASE failed"));
        assert!(is_tainted_outcome_reason("reset failed"));
        assert!(is_tainted_outcome_reason(
            "ds-skills binary changed during run"
        ));
        assert!(!is_tainted_outcome_reason("tests failed"));
    }
}
