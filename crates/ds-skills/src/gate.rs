//! Port of `skills/ds-dev-protocol/scripts/gate_lib.py`.
//!
//! One `gate.sh` round: T3-verified provenance, schema validation, round caps,
//! epoch authorization and logging. The module keeps the Python helper's
//! behaviour, messages, JSON and exit codes byte for byte, because the row it
//! appends to `EVID/gates.log` is what `premerge_lib.py` later authorises.
//!
//! Routing questions go to [`crate::routing`]; Python's `repr()`/`str()`/JSON
//! spelling lives in [`crate::pytext`] and [`crate::pyjson`].
//!
//! Two hidden helpers back the shell runner's inline Python:
//! `gate packet-check` (does the packet bind the key, gate, tier, base, HEAD and
//! the exact source?) and `gate binary-check` (is a text file hidden behind
//! `.gitattributes -diff`?).

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::pyjson::{self, DumpOpts};
use crate::pytext;
use crate::routing;

const RANK: [(&str, u8); 3] = [("low", 0), ("medium", 1), ("high", 2)];
const SEVERITY: [(&str, &str); 3] = [
    ("important", "Important"),
    ("nit", "Nit"),
    ("pre-existing", "Pre-existing"),
];
const ERR_KEYS: [&str; 13] = [
    "stopReason",
    "stop_reason",
    "error",
    "errorCode",
    "errorMessage",
    "code",
    "type",
    "reason",
    "status",
    "message",
    "detail",
    "details",
    "finishReason",
];
const USAGE_PAT: [&str; 5] = [
    "usage_limit",
    "rate_limit",
    "rate limit",
    "usage limit",
    "quota",
];
/// Numeric HTTP-style status fields a provider may put a `429` in.
const CODE_KEYS: [&str; 3] = ["code", "errorCode", "status"];
const STOP_KEYS: [&str; 4] = ["stop_reason", "stopReason", "finish_reason", "finishReason"];
const REFUSALS: [&str; 6] = [
    "refusal",
    "safety",
    "prohibited_content",
    "blocklist",
    "spii",
    "recitation",
];
const MARKS: [&str; 3] = ["[cyber]", "prohibited_content", "safety_block"];
/// The metadata header prefixes `build-packet.sh` and the gate tests emit. The
/// leading contiguous run of these lines is the packet header block, never the
/// source body.
const HEADER_PREFIXES: [&str; 8] = [
    "Gate:",
    "Tier:",
    "Effort:",
    "Scope:",
    "key:",
    "head:",
    "base_ref:",
    "base:",
];

// ---------------------------------------------------------------------------
// Small Python-compatible predicates
// ---------------------------------------------------------------------------

/// Python truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `str(value or "")`.
fn or_str(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(value) => pytext::py_str(value),
        _ => String::new(),
    }
}

/// `os.path.basename(str(row.get("file") or "-"))`.
fn file_name_of(row: &Value) -> String {
    let raw = or_str(row.get("file"));
    let name = if raw.is_empty() { "-".to_string() } else { raw };
    pytext::basename(Path::new(&name))
}

fn rank(value: &str) -> Option<u8> {
    RANK.iter()
        .find(|(name, _)| *name == value)
        .map(|(_, order)| *order)
}

fn status_is(value: &Value, wanted: &[&str]) -> bool {
    value.as_str().is_some_and(|text| wanted.contains(&text))
}

/// Append one line to a log file.
///
/// The callers that record gate evidence treat a failure as fatal: Python's
/// `open(...).write(...)` raises there, and a gate that cannot log its row must
/// not report a verdict.
fn append(path: &Path, text: &str) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| format!("cannot append to {}: {error}", path.display()))?;
    file.write_all(text.as_bytes())
        .map_err(|error| format!("cannot append to {}: {error}", path.display()))
}

/// `git(...)` with the inherited working directory: stdout stripped, `None`
/// when git cannot run at all.
fn git(argv: &[&str]) -> Option<String> {
    let output = Command::new("git").args(argv).output().ok()?;
    Some(pytext::py_strip(&String::from_utf8_lossy(&output.stdout)).to_string())
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

/// Every `--name` the Python `argparse` parser accepts, all defaulting to `""`.
#[derive(Debug, Clone, Default)]
struct Args {
    evid: String,
    gate: String,
    tier: String,
    record: String,
    child_thread: String,
    parent_thread: String,
    key: String,
    expected_head: String,
    facts_sha: String,
    base_ref: String,
    base_sha: String,
    diff_sha: String,
    repo: String,
    skill: String,
    ui: String,
    high_effort: String,
    reason: String,
    source: String,
    effort: String,
    log_invalid: bool,
}

fn take_value(
    args: &[String],
    index: &mut usize,
    name: &str,
    inline: &Option<String>,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value.clone());
    }
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("argument {name}: expected one argument"))
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut index = 0usize;
    while index < args.len() {
        let argument = args[index].clone();
        if argument == "--log-invalid" {
            parsed.log_invalid = true;
            index += 1;
            continue;
        }
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (argument.clone(), None),
        };
        let value = |index: &mut usize| take_value(args, index, &name, &inline);
        match name.as_str() {
            "--evid" => parsed.evid = value(&mut index)?,
            "--gate" => parsed.gate = value(&mut index)?,
            "--tier" => parsed.tier = value(&mut index)?,
            "--record" => parsed.record = value(&mut index)?,
            "--child-thread" => parsed.child_thread = value(&mut index)?,
            "--parent-thread" => parsed.parent_thread = value(&mut index)?,
            "--key" => parsed.key = value(&mut index)?,
            "--expected-head" => parsed.expected_head = value(&mut index)?,
            "--facts-sha" => parsed.facts_sha = value(&mut index)?,
            "--base-ref" => parsed.base_ref = value(&mut index)?,
            "--base-sha" => parsed.base_sha = value(&mut index)?,
            "--diff-sha" => parsed.diff_sha = value(&mut index)?,
            "--repo" => parsed.repo = value(&mut index)?,
            "--skill" => parsed.skill = value(&mut index)?,
            "--ui" => parsed.ui = value(&mut index)?,
            "--high-effort" => parsed.high_effort = value(&mut index)?,
            "--reason" => parsed.reason = value(&mut index)?,
            "--source" => parsed.source = value(&mut index)?,
            "--effort" => parsed.effort = value(&mut index)?,
            other => return Err(format!("unrecognized arguments: {other}")),
        }
        index += 1;
    }
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// Log rows
// ---------------------------------------------------------------------------

/// The fixed part of the `gates.log` row; fields passed to [`Log::stop`] override
/// or extend it.
struct Log {
    evid: PathBuf,
    args: Args,
    round_no: usize,
    ui: bool,
}

impl Log {
    fn emit(&self, triggers: &[String], fields: Vec<(&'static str, Value)>) -> Result<(), String> {
        let mut row = Map::new();
        row.insert("ts".into(), Value::String(pytext::now()));
        row.insert(
            "task_id".into(),
            Value::String(pytext::basename(&pytext::abspath(&self.evid))),
        );
        row.insert("gate".into(), Value::String(self.args.gate.clone()));
        row.insert("tier".into(), Value::String(self.args.tier.clone()));
        row.insert("round".into(), Value::from(self.round_no));
        row.insert("key".into(), Value::String(self.args.key.clone()));
        row.insert(
            "facts_sha256".into(),
            Value::String(self.args.facts_sha.clone()),
        );
        row.insert("base_ref".into(), Value::String(self.args.base_ref.clone()));
        row.insert("base_sha".into(), Value::String(self.args.base_sha.clone()));
        row.insert(
            "diff_sha256".into(),
            Value::String(self.args.diff_sha.clone()),
        );
        row.insert(
            "head_sha".into(),
            Value::String(self.args.expected_head.clone()),
        );
        row.insert("status".into(), Value::String("invalid".into()));
        row.insert("provenance_mode".into(), Value::String(String::new()));
        row.insert("engine".into(), Value::String("t3-delegate".into()));
        row.insert("provider".into(), Value::String(String::new()));
        row.insert("route".into(), Value::String(String::new()));
        row.insert("model".into(), Value::String(String::new()));
        row.insert("effort".into(), Value::String(self.args.effort.clone()));
        row.insert(
            "effort_triggers".into(),
            Value::Array(
                triggers
                    .iter()
                    .map(|tag| Value::String(tag.clone()))
                    .collect(),
            ),
        );
        row.insert("driver_kind".into(), Value::String(String::new()));
        row.insert("ui".into(), Value::Bool(self.ui));
        row.insert(
            "session_id".into(),
            Value::String(self.args.child_thread.clone()),
        );
        row.insert(
            "parent_thread_id".into(),
            Value::String(self.args.parent_thread.clone()),
        );
        row.insert("account".into(), Value::String(String::new()));
        row.insert("input_tokens".into(), Value::from(0));
        row.insert("output_tokens".into(), Value::from(0));
        row.insert("cost_usd".into(), Value::from(0));
        row.insert("verdict".into(), Value::String(String::new()));
        row.insert("reason".into(), Value::String(String::new()));
        row.insert("file".into(), Value::String(String::new()));
        row.insert("file_sha256".into(), Value::String(String::new()));
        for (key, value) in fields {
            row.insert(key.to_string(), value);
        }
        let rendered = pyjson::dumps(
            &Value::Object(row),
            &DumpOpts {
                sort_keys: true,
                ..DumpOpts::default()
            },
        );
        append(&self.evid.join("gates.log"), &format!("{rendered}\n"))
    }

    /// Record one row and return the shell exit code.
    ///
    /// A row that cannot be appended fails the command with exit 1: CPython
    /// raises out of `main()` there, so the shell sees a failure and no verdict.
    fn stop(&self, triggers: &[String], code: u8, fields: Vec<(&'static str, Value)>) -> u8 {
        match self.emit(triggers, fields) {
            Ok(()) => code,
            Err(problem) => {
                eprintln!("gate_lib.py: {problem}");
                1
            }
        }
    }
}

// ---------------------------------------------------------------------------
// T3 MCP bridge
// ---------------------------------------------------------------------------

/// `t3(tool, payload)`: one `acp-mcp-call` through the configured T3 node.
///
/// The 120 s budget is Python's `subprocess.run(timeout=120)` and it covers the
/// pipes as well as the child: a grandchild that inherits stdout can hold the
/// read end open long after the child exits, and waiting for that EOF unbounded
/// would hang `gate.sh` instead of reporting the verification as unavailable.
/// At the deadline the child is killed and both readers are abandoned, so the
/// call fails closed.
fn t3(tool: &str, payload: &Value) -> Option<Value> {
    let node = std::env::var("T3_ACP_MCP_NODE").unwrap_or_default();
    let node = pytext::py_strip(&node).to_string();
    if node.is_empty() {
        return None;
    }
    let entry =
        pytext::py_strip(&std::env::var("T3_ACP_MCP_ENTRYPOINT").unwrap_or_default()).to_string();
    let mut command = Command::new(&node);
    if !entry.is_empty() {
        command.arg(entry);
    }
    command
        .arg("acp-mcp-call")
        .arg(tool)
        .arg(pyjson::dumps(payload, &DumpOpts::default()))
        .env("ELECTRON_RUN_AS_NODE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;
    let (out_tx, out_rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        let _ = out_tx.send(buffer);
    });
    let (err_tx, err_rx) = std::sync::mpsc::channel();
    let drain = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        let _ = err_tx.send(buffer);
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // Both readers get what is left of the budget; a reader that outlives it is
    // left blocked on a pipe no one reads and this call reports unavailable.
    let stdout = out_rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?;
    let _ = err_rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    // The handles are deliberately not joined: joining is the wait the deadline
    // above exists to bound.
    drop((reader, drain));
    if !status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&stdout);
    unwrap(pytext::loads(&text)?)
}

/// Peel T3's result envelopes until the payload dict is reached.
fn unwrap(value: Value) -> Option<Value> {
    let value = match value {
        Value::Array(items) => items
            .iter()
            .find(|item| item.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new())),
        other => other,
    };
    let map = value.as_object()?;
    if map.get("isError") == Some(&Value::Bool(true)) {
        return None;
    }
    for key in ["structuredContent", "result", "data"] {
        if let Some(nested) = map.get(key).filter(|nested| nested.is_object()) {
            return unwrap(nested.clone());
        }
    }
    let nested = map
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            if !item.is_object() {
                return None;
            }
            item.get("text")
                .and_then(Value::as_str)
                .and_then(pytext::loads)
        })
        .find(|entry| entry.is_object());
    match nested {
        Some(nested) => unwrap(nested),
        None => Some(value),
    }
}

/// `items_of(read)`: the first non-empty activity list a read carries.
fn items_of(read: &Value) -> Vec<&Value> {
    let thread = read.get("thread").filter(|value| value.is_object());
    let candidates = [
        Some(read),
        thread,
        read.get("activity"),
        thread.and_then(|node| node.get("activity")),
    ];
    for source in candidates.into_iter().flatten() {
        match source {
            Value::Array(items) if !items.is_empty() => return items.iter().collect(),
            Value::Object(map) => {
                if let Some(Value::Array(items)) = map.get("items")
                    && !items.is_empty()
                {
                    return items.iter().collect();
                }
            }
            _ => {}
        }
    }
    Vec::new()
}

/// `parse_json(text)`: the last top-level object an assistant message carries.
fn parse_json(text: Option<&str>) -> Option<Value> {
    let mut body = pytext::py_strip(text.unwrap_or("")).to_string();
    if body.starts_with("```") && body.ends_with("```") {
        body = match body.find('\n') {
            Some(index) => {
                let end = body.len().saturating_sub(3);
                if end > index {
                    body[index + 1..end].to_string()
                } else {
                    String::new()
                }
            }
            None => String::new(),
        };
    }
    let start = body.find('{')?;
    let end = body.rfind('}')?;
    if start >= end {
        return None;
    }
    if let Some(value) = pytext::loads(&body[start..=end])
        && value.is_object()
        && pytext::py_strip(&body[end + 1..]).is_empty()
    {
        return Some(value);
    }
    let mut last: Option<Value> = None;
    let mut position = start;
    for _ in 0..128 {
        let (found, next) = pytext::raw_decode(&body[position..])?;
        position += next;
        if found.is_object() {
            last = Some(found);
        }
        while let Some(letter) = body[position..].chars().next() {
            if !pytext::py_isspace(letter) {
                break;
            }
            position += letter.len_utf8();
        }
        if position >= body.len() {
            return last;
        }
        if !body[position..].starts_with('{') {
            return None;
        }
    }
    None
}

/// `full_text(thread, item)`: the item text, paged through `t3_thread_read`
/// while T3 reports it truncated.
fn full_text(thread: &str, item: &Value) -> Option<String> {
    let mut text = match item.get("text") {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    };
    let mut offset = item.get("nextTextOffset").cloned();
    if item.get("textTruncated") != Some(&Value::Bool(true)) {
        return Some(text);
    }
    for _ in 0..40 {
        let position = offset
            .as_ref()
            .and_then(Value::as_i64)
            .filter(|value| *value > 0)?;
        let mut payload = Map::new();
        payload.insert("threadId".into(), Value::String(thread.to_string()));
        payload.insert(
            "itemId".into(),
            item.get("itemId").cloned().unwrap_or(Value::Null),
        );
        payload.insert("textOffset".into(), Value::from(position));
        payload.insert("maxCharsPerItem".into(), Value::from(20_000));
        let chunk = t3("t3_thread_read", &Value::Object(payload))
            .unwrap_or_else(|| Value::Object(Map::new()));
        let found = if chunk.get("text").is_some_and(Value::is_string) {
            chunk
        } else {
            items_of(&chunk)
                .into_iter()
                .find(|entry| entry.get("itemId") == item.get("itemId"))
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new()))
        };
        let piece = found
            .get("text")
            .and_then(Value::as_str)
            .filter(|piece| !piece.is_empty())?;
        text.push_str(piece);
        if found.get("textTruncated") != Some(&Value::Bool(true)) {
            return Some(text);
        }
        match found.get("nextTextOffset").and_then(Value::as_i64) {
            Some(following) if following > position => offset = Some(Value::from(following)),
            _ => return None,
        }
    }
    None
}

/// `output_of(read, thread)`: the child's final submission, else its last
/// assistant message.
fn output_of(read: &Value, thread: &str) -> Option<Value> {
    let mut message: Option<Option<Value>> = None;
    let mut submit: Option<Option<Value>> = None;
    for item in items_of(read) {
        if !item.is_object() {
            continue;
        }
        match item.get("type").and_then(Value::as_str) {
            Some("assistant_message") => {
                message = Some(parse_json(full_text(thread, item).as_deref()));
            }
            Some("dynamic_tool")
                if item.get("status").and_then(Value::as_str) == Some("completed") =>
            {
                let text = full_text(thread, item);
                let call = parse_json(text.as_deref()).unwrap_or_else(|| Value::Object(Map::new()));
                if text.is_none() {
                    submit = Some(None);
                    continue;
                }
                let tool_name = call
                    .get("toolName")
                    .filter(|value| truthy(value))
                    .map(pytext::py_str)
                    .unwrap_or_default();
                if !tool_name.ends_with("t3_submit_output") {
                    continue;
                }
                let raw = call
                    .get("input")
                    .filter(|value| truthy(value))
                    .and_then(|input| input.get("json"))
                    .cloned();
                submit = Some(match raw {
                    Some(value) if value.is_object() => Some(value),
                    other => parse_json(other.as_ref().and_then(Value::as_str)),
                });
            }
            _ => {}
        }
    }
    match submit {
        Some(value) => value,
        None => message.unwrap_or(None),
    }
}

/// One `recentRuns` observation the gate checks for agreement.
struct Observed {
    model: String,
    executed: String,
    instance: String,
    effort: String,
    prior_fail: bool,
}

/// The child thread state a gate verifies.
struct ThreadInfo {
    status: Value,
    parent: Value,
    instance: Value,
    model: Value,
    run_status: Value,
    usage: Map<String, Value>,
    options: Map<String, Value>,
    seen: Vec<Observed>,
    meta: String,
    notice: String,
    refusal: bool,
    status_429: bool,
}

fn id_of(node: &Value) -> Option<Value> {
    match node.get("runId") {
        Some(value) if truthy(value) => Some(value.clone()),
        _ => node.get("id").filter(|value| truthy(value)).cloned(),
    }
}

fn pick(sources: &[&Value], keys: &[&str]) -> Value {
    for source in sources {
        if !source.is_object() {
            continue;
        }
        for key in keys {
            if let Some(value) = source.get(*key)
                && truthy(value)
            {
                return value.clone();
            }
        }
    }
    Value::String(String::new())
}

fn first_truthy(pairs: [Option<&Value>; 2]) -> Value {
    for value in pairs.into_iter().flatten() {
        if truthy(value) {
            return value.clone();
        }
    }
    Value::String(String::new())
}

/// A `429` carried by one of [`CODE_KEYS`]: an exact integer or a token bounded
/// by non-alphanumeric/non-dot ASCII in a string.
///
/// `"HTTP 429"`, `"HTTP_429"` and `"429 Too Many Requests"` are rate limits;
/// `"1429"`, `"4290"`, `"429.5"`, `"1.429"` and a hex SHA that merely contains
/// `429` are not.
fn has_code_429(value: &Value) -> bool {
    match value {
        Value::Number(_) => pytext::py_str(value) == "429",
        Value::String(text) => {
            let bytes = text.as_bytes();
            text.match_indices("429").any(|(index, _)| {
                let before = index
                    .checked_sub(1)
                    .map(|before| bytes[before])
                    .unwrap_or(b' ');
                let after = bytes.get(index + 3).copied().unwrap_or(b' ');
                !before.is_ascii_alphanumeric()
                    && before != b'.'
                    && !after.is_ascii_alphanumeric()
                    && after != b'.'
            })
        }
        _ => false,
    }
}

/// `thread_info(read, cfg, option_keys)`.
fn thread_info(read: &Value, cfg: &Value, keys: &[String]) -> ThreadInfo {
    let thread = match read.get("thread") {
        Some(value) if value.is_object() => value.clone(),
        _ => read.clone(),
    };
    let selection = match cfg.get("modelSelection") {
        Some(value) if value.is_object() => value.clone(),
        _ => cfg.clone(),
    };
    let runs: Vec<Value> = read
        .get("recentRuns")
        .filter(|value| truthy(value))
        .or_else(|| thread.get("recentRuns").filter(|value| truthy(value)))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| entry.is_object())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let latest = thread
        .get("latestRunId")
        .filter(|value| truthy(value))
        .or_else(|| read.get("latestRunId").filter(|value| truthy(value)))
        .cloned();
    let chosen = match &latest {
        Some(wanted) => runs
            .iter()
            .position(|run| id_of(run).as_ref() == Some(wanted)),
        None => None,
    };
    let chosen = chosen.or(if runs.is_empty() { None } else { Some(0) });
    let run = chosen
        .and_then(|index| runs.get(index))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));

    let mut meta_parts: Vec<String> = Vec::new();
    for node in [read, &thread, &run] {
        let Some(map) = node.as_object() else {
            continue;
        };
        for key in ERR_KEYS {
            if let Some(value @ (Value::String(_) | Value::Number(_))) = map.get(key) {
                meta_parts.push(pytext::py_str(value));
            }
        }
    }
    let meta = meta_parts.join(" ").to_lowercase();
    let notice = items_of(read)
        .into_iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("system_notice"))
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let status_429 = [read, &thread, &run].iter().any(|node| {
        CODE_KEYS
            .iter()
            .any(|key| node.get(*key).is_some_and(has_code_429))
    });

    let mut options = Map::new();
    for source in [
        selection.get("options"),
        thread.get("options"),
        thread
            .get("target")
            .filter(|value| value.is_object())
            .and_then(|target| target.get("options")),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(map) = source.as_object() {
            for (key, value) in map {
                options.insert(key.clone(), value.clone());
            }
        } else {
            for entry in source.as_array().into_iter().flatten() {
                if let Some(Value::String(id)) = entry.get("id") {
                    options.insert(
                        id.clone(),
                        entry.get("value").cloned().unwrap_or(Value::Null),
                    );
                }
            }
        }
    }

    let mut seen: Vec<Observed> = Vec::new();
    let mut sources: Vec<(&Value, Option<usize>)> =
        vec![(&selection, None), (&thread, None), (read, None)];
    for (index, entry) in runs.iter().enumerate() {
        sources.push((entry, Some(index)));
    }
    for (source, run_index) in sources {
        if !source.is_object() {
            continue;
        }
        let opts = source.get("options");
        let effort: Value = if let Some(map) = opts.and_then(Value::as_object) {
            keys.iter()
                .find_map(|key| map.get(key).filter(|value| truthy(value)).cloned())
                .unwrap_or(Value::Null)
        } else {
            opts.and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|entry| {
                    entry.is_object()
                        && keys.iter().any(|key| {
                            entry.get("id").and_then(Value::as_str) == Some(key.as_str())
                        })
                })
                .and_then(|entry| entry.get("value").cloned())
                .unwrap_or(Value::Null)
        };
        let prior = match (&latest, run_index) {
            (_, None) => false,
            (latest, Some(index)) => {
                let same_latest = latest
                    .as_ref()
                    .is_some_and(|wanted| id_of(source).as_ref() == Some(wanted));
                Some(index) != chosen
                    && !same_latest
                    && status_is(
                        source.get("status").unwrap_or(&Value::Null),
                        &["failed", "cancelled", "interrupted"],
                    )
            }
        };
        let strings = |names: &[&str]| -> String {
            for name in names {
                if let Some(Value::String(text)) = source.get(*name)
                    && !text.is_empty()
                {
                    return text.clone();
                }
            }
            String::new()
        };
        seen.push(Observed {
            model: strings(&["model", "modelId"]),
            executed: strings(&["executedModel"]),
            instance: strings(&["instanceId", "providerInstanceId"]),
            effort: effort.as_str().unwrap_or("").to_string(),
            prior_fail: prior,
        });
    }

    let sources = [&selection, &thread, read, &run];
    let mut usage = Map::new();
    for value in [
        thread.get("usage"),
        read.get("usage"),
        run.get("usage"),
        thread.get("tokenUsage"),
    ] {
        if let Some(map) = value.and_then(Value::as_object) {
            usage = map.clone();
            break;
        }
    }

    let mut stops: Vec<String> = Vec::new();
    let mut nodes: Vec<&Value> = vec![&selection, &thread, read, &run];
    nodes.extend(runs.iter());
    nodes.extend(items_of(read));
    for node in nodes {
        if !node.is_object() {
            continue;
        }
        for key in STOP_KEYS {
            if let Some(Value::String(text)) = node.get(key)
                && !text.is_empty()
            {
                stops.push(text.to_lowercase());
            }
        }
    }
    let refusal = stops.iter().any(|stop| REFUSALS.contains(&stop.as_str()))
        || MARKS
            .iter()
            .any(|mark| meta.contains(mark) || notice.contains(mark));

    ThreadInfo {
        status: pick(&sources, &["status"]),
        parent: first_truthy([thread.get("parentThreadId"), read.get("parentThreadId")]),
        instance: pick(&sources, &["instanceId", "providerInstanceId"]),
        model: pick(&sources, &["model", "modelId"]),
        run_status: run.get("status").cloned().unwrap_or(Value::Null),
        usage,
        options,
        seen,
        meta,
        notice,
        refusal,
        status_429,
    }
}

/// `live_instances(caps, driver_kind, model)`: enabled instances that run the
/// exact model on the route's driver kind.
fn live_instances(caps: &Value, driver_kind: &str, model: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let providers = caps
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for provider in providers {
        let ids: Vec<Value> = provider
            .get("models")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| entry.is_object())
                    .map(|entry| entry.get("id").cloned().unwrap_or(Value::Null))
                    .collect()
            })
            .unwrap_or_default();
        let Some(instance) = provider
            .get("providerInstanceId")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        if ids.is_empty()
            || provider.get("canRunChildTask") != Some(&Value::Bool(true))
            || provider.get("driverKind").and_then(Value::as_str) != Some(driver_kind)
            || !ids.iter().any(|id| id.as_str() == Some(model))
            || found.iter().any(|known| known == instance)
        {
            continue;
        }
        found.push(instance.to_string());
    }
    found
}

/// `validate(schema, value, path)`: the first schema problem, or `""`.
fn validate(schema: &Value, value: &Value, path: &str) -> String {
    let kind = schema.get("type").and_then(Value::as_str);
    if kind == Some("object") || schema.get("required").is_some_and(truthy) {
        let Some(object) = value.as_object() else {
            return format!("{path} must be an object");
        };
        let mut problems: Vec<String> = Vec::new();
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required {
                let name = pytext::py_str(name);
                if !object.contains_key(&name) {
                    problems.push(format!("{path} missing {name}"));
                }
            }
        }
        if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
            let properties = schema.get("properties").and_then(Value::as_object);
            for name in object.keys() {
                if !properties.is_some_and(|map| map.contains_key(name)) {
                    problems.push(format!("{path} unexpected key {name}"));
                }
            }
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (key, sub) in properties {
                if let Some(item) = object.get(key) {
                    let problem = validate(sub, item, &format!("{path}.{key}"));
                    problems.push(problem);
                }
            }
        }
        return problems
            .into_iter()
            .find(|problem| !problem.is_empty())
            .unwrap_or_default();
    }
    if kind == Some("array") {
        let Some(items) = value.as_array() else {
            return format!("{path} must be an array");
        };
        let sub = schema
            .get("items")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        for (index, item) in items.iter().enumerate() {
            let problem = validate(&sub, item, &format!("{path}[{index}]"));
            if !problem.is_empty() {
                return problem;
            }
        }
        return String::new();
    }
    if kind == Some("string") {
        if !value.is_string() {
            return format!("{path} must be a string");
        }
        if let Some(allowed) = schema.get("enum") {
            let listed = allowed
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item == value));
            if !listed {
                return format!("{path} must be one of {}", pytext::py_repr(allowed));
            }
        }
    }
    String::new()
}

/// `log_metrics`: one `findings.jsonl` line per finding of a review/security
/// round.
fn log_metrics(evid: &Path, args: &Args, payload: &Value, model: &str, round_no: usize) {
    if args.gate != "review" && args.gate != "security" {
        return;
    }
    let base = match std::env::var("XDG_STATE_HOME") {
        Ok(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join(".local")
            .join("state"),
    };
    let path = base.join("review-metrics").join("findings.jsonl");
    let mut lines = String::new();
    for finding in payload
        .get("findings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|finding| finding.is_object())
    {
        let severity = finding
            .get("severity")
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()));
        let severity = severity
            .as_str()
            .and_then(|text| {
                SEVERITY
                    .iter()
                    .find(|(name, _)| *name == text)
                    .map(|(_, shown)| Value::String((*shown).to_string()))
            })
            .unwrap_or(severity);
        let mut row = Map::new();
        row.insert(
            "date".into(),
            Value::String(pytext::now().chars().take(10).collect()),
        );
        row.insert(
            "task".into(),
            Value::String(pytext::basename(&pytext::abspath(evid))),
        );
        row.insert(
            "repo".into(),
            Value::String(if args.repo.is_empty() {
                "outside".to_string()
            } else {
                args.repo.clone()
            }),
        );
        row.insert("sha".into(), Value::String(args.key.clone()));
        row.insert("tier".into(), Value::String(args.tier.clone()));
        row.insert("round".into(), Value::from(round_no));
        row.insert("reviewer".into(), Value::String(model.to_string()));
        row.insert("outcome".into(), Value::String("reported".into()));
        row.insert("class".into(), Value::String(args.gate.clone()));
        row.insert("severity".into(), severity);
        lines.push_str(&pyjson::dumps(&Value::Object(row), &DumpOpts::default()));
        lines.push('\n');
    }
    if path
        .parent()
        .map(fs::create_dir_all)
        .is_none_or(|result| result.is_err())
    {
        return;
    }
    // Python wraps this whole block in `except OSError: return`, so the metrics
    // log stays best-effort: only the audit rows are fatal.
    let _ = append(&path, &lines);
}

// ---------------------------------------------------------------------------
// Hidden helpers for gate.sh
// ---------------------------------------------------------------------------

/// `gate.sh` packet binding: the key, `Gate:`, `Tier:`, the merge-base, the HEAD
/// and the exact gate source must all appear in the packet.
fn packet_check(argv: &[String]) -> u8 {
    let Some([packet, gate, key, source, base, tier, head, ui]) = argv.get(..8) else {
        eprintln!("gate packet-check: PACKET GATE KEY SOURCE BASE TIER HEAD UI");
        return 2;
    };
    let Some(text) = pytext::read_text(Path::new(packet)) else {
        return 1;
    };
    let body = pytext::read_text(Path::new(source))
        .map(|text| pytext::py_strip(&text).to_string())
        .unwrap_or_default();
    let mut ok = !body.is_empty()
        && text.contains(key.as_str())
        && text.contains(&format!("Gate: {gate}"))
        && text.contains(&format!("Tier: {tier}"))
        && text.contains(&body);
    if ui == "1" {
        ok = ok && text.contains("Scope: ui");
    }
    if (gate == "review" || gate == "security") && !base.is_empty() {
        ok = ok && text.contains(base.as_str());
    }
    if (gate == "plan" || gate == "epoch") && head.chars().count() == 40 {
        ok = ok && text.contains(head.as_str());
    }
    if ok { 0 } else { 1 }
}

// ---------------------------------------------------------------------------
// Effort resolution and the packet Effort header
// ---------------------------------------------------------------------------

/// The read-only part of `EVID/gates.log` a gate needs before it talks to T3.
struct GateState {
    rows: Vec<Value>,
    epochs: Vec<usize>,
    epoch_start: usize,
    last_ok: i64,
    used: usize,
    total: usize,
    round_no: usize,
    reactive: bool,
}

/// Load `EVID/gates.log` (missing or unreadable is empty), authorize epochs by
/// file existence plus sha256, and compute the round counters and whether a
/// review/security round is reactive. Reads only; never writes the log.
fn load_gate_state(evid: &Path, gate: &str) -> GateState {
    let rows: Vec<Value> = pytext::read_text(&evid.join("gates.log"))
        .map(|text| {
            pytext::splitlines(&text)
                .into_iter()
                .filter_map(pytext::loads)
                .filter(Value::is_object)
                .collect()
        })
        .unwrap_or_default();
    let authorized = |row: &Value| -> bool {
        if row.get("gate").and_then(Value::as_str) != Some("epoch")
            || row.get("status").and_then(Value::as_str) != Some("ok")
            || row.get("verdict").and_then(Value::as_str) != Some("pass")
        {
            return false;
        }
        let path = evid.join(file_name_of(row));
        let digest = pytext::sha256_file(&path);
        path.is_file() && row.get("file_sha256").and_then(Value::as_str) == Some(digest.as_str())
    };
    let epochs: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| authorized(row))
        .map(|(index, _)| index)
        .collect();
    let plans: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            row.get("gate").and_then(Value::as_str) == Some("plan")
                && row.get("status").and_then(Value::as_str) == Some("ok")
        })
        .map(|(index, _)| index)
        .collect();
    let epoch_start = epochs.last().map_or(0, |last| last + 1);
    let plan_start = std::cmp::max(epoch_start, plans.last().map_or(0, |last| last + 1));
    let last_ok: i64 = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            row.get("gate").and_then(Value::as_str) == Some(gate)
                && row.get("status").and_then(Value::as_str) == Some("ok")
        })
        .map(|(index, _)| index as i64)
        .next_back()
        .unwrap_or(-1);
    let count_ok = |from: usize| -> usize {
        rows.iter()
            .enumerate()
            .filter(|(index, row)| {
                *index >= from
                    && row.get("gate").and_then(Value::as_str) == Some(gate)
                    && row.get("status").and_then(Value::as_str) == Some("ok")
            })
            .count()
    };
    let used = count_ok(plan_start);
    let total = count_ok(epoch_start);
    let round_no = if gate == "plan" {
        plans.len() + 1
    } else {
        used + 1
    };
    let prior_fail = rows
        .get(plan_start..)
        .unwrap_or_default()
        .iter()
        .any(|row| {
            row.get("gate").and_then(Value::as_str) == Some(gate)
                && row.get("status").and_then(Value::as_str) == Some("ok")
                && row.get("verdict").and_then(Value::as_str) == Some("fail")
        });
    let reactive = (gate == "review" || gate == "security")
        && (!epochs.is_empty() || (round_no >= 2 && prior_fail));
    GateState {
        rows,
        epochs,
        epoch_start,
        last_ok,
        used,
        total,
        round_no,
        reactive,
    }
}

/// Why `child_thread` may not be replayed as a fresh child, if it already
/// appears on an `ok` row or on a `usage_limit` row.
fn replayed_child_thread(rows: &[Value], child_thread: &str) -> Option<&'static str> {
    let mut usage_limit = false;
    for row in rows {
        if row.get("session_id").and_then(Value::as_str) != Some(child_thread) {
            continue;
        }
        let status = row.get("status").and_then(Value::as_str);
        let reason = row.get("reason").and_then(Value::as_str);
        if status == Some("ok") {
            return Some("ok");
        }
        if status == Some("invalid") && reason == Some("usage_limit") {
            usage_limit = true;
        }
    }
    usage_limit.then_some("usage_limit")
}

/// Every `(model, account)` pair already logged `usage_limit` for `(gate, key)`
/// after the last `ok` row of that gate.
fn usage_limit_tried(
    rows: &[Value],
    last_ok: i64,
    gate: &str,
    key: &str,
) -> Vec<(Option<String>, Option<String>)> {
    rows.get((last_ok + 1).max(0) as usize..)
        .unwrap_or_default()
        .iter()
        .filter(|row| {
            row.get("gate").and_then(Value::as_str) == Some(gate)
                && row.get("key").and_then(Value::as_str) == Some(key)
                && row.get("status").and_then(Value::as_str) == Some("invalid")
                && row.get("reason").and_then(Value::as_str) == Some("usage_limit")
        })
        .map(|row| {
            (
                row.get("model").and_then(Value::as_str).map(str::to_string),
                row.get("account")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            )
        })
        .collect()
}

/// The live instances of every tier before `hit_idx` that have not logged
/// `usage_limit` for this `(gate, key)` since the last `ok` row.
fn untried_earlier_tiers(
    contracts: &[routing::Contract],
    hit_idx: usize,
    live_for: impl Fn(&str) -> Vec<String>,
    tried: &[(Option<String>, Option<String>)],
) -> Vec<String> {
    let mut untried: Vec<String> = Vec::new();
    for earlier in contracts.iter().take(hit_idx) {
        for account in live_for(&earlier.route) {
            let pair = (Some(earlier.model.clone()), Some(account.clone()));
            if !tried.iter().any(|known| known == &pair) {
                let label = format!("{} {account}", earlier.model);
                if !untried.contains(&label) {
                    untried.push(label);
                }
            }
        }
    }
    untried
}

/// Every effort an active route of `gate` may verify for `tier` (in contract
/// order, without duplicates), failing closed on an inactive gate.
fn expected_efforts(
    rcfg: &Value,
    gate: &str,
    tier: &str,
    ui: bool,
    triggers: &[String],
) -> Result<Vec<String>, String> {
    let contracts = routing::gate_contracts(rcfg, gate, ui)?;
    if contracts.is_empty() {
        return Err(format!("gate {gate} has no active route"));
    }
    let mut expected: Vec<String> = Vec::new();
    for contract in &contracts {
        let effort = routing::effort_for(
            rcfg,
            gate,
            tier,
            !triggers.is_empty(),
            ui,
            Some(&contract.route),
        )?;
        if !expected.contains(&effort) {
            expected.push(effort);
        }
    }
    Ok(expected)
}

/// Strip every leading UTF-8 BOM and Python whitespace character from a header
/// line.
///
/// A prefixed `Gate:`/`Effort:` line must still count as a header: otherwise it
/// could end the metadata block early or hide a duplicate `Effort:`, and a
/// crafted packet could keep a mismatched header out of the check.
fn strip_header_prefix(line: &str) -> &str {
    line.trim_start_matches(|letter| letter == '\u{feff}' || pytext::py_isspace(letter))
}

/// The offset just after the leading contiguous packet metadata header block.
///
/// `build-packet.sh` writes `Gate:`, `Tier:`, `Effort:`, optional `Scope: ui`,
/// `key:`, optional `head:`/`base_ref:`/`base:`, then the source body. A body
/// that matches inside that block is a header, not the source.
fn header_block_end(text: &str) -> usize {
    let mut end = 0usize;
    for line in text.split('\n') {
        if !HEADER_PREFIXES
            .iter()
            .any(|prefix| strip_header_prefix(line).starts_with(prefix))
        {
            break;
        }
        end = (end + line.len() + 1).min(text.len());
    }
    end
}

/// Locate the gate source body on its last whole-line boundary.
///
/// The scan walks backwards, so every metadata header above the real body stays
/// inside the `Effort:` header area: a short body such as `plan` cannot match
/// inside an earlier `Gate: plan`, and the body appended last always wins over
/// an identical line in the headers. Both texts are newline-normalised before
/// this runs, so a bare CR cannot hide a header either. A match inside the
/// leading header block (with metadata headers still after it) is not the
/// source, so it refuses instead of treating a header as the body.
fn locate_body(ptext: &str, body: &str) -> Option<usize> {
    if body.is_empty() {
        return None;
    }
    let header_end = header_block_end(ptext);
    let mut end = ptext.len();
    while let Some(position) = ptext[..end].rfind(body) {
        let line_start = ptext[..position].rfind('\n').map_or(0, |index| index + 1);
        let after = position + body.len();
        let line_end = ptext[after..]
            .find('\n')
            .map_or(ptext.len(), |index| after + index);
        let next_line = (line_end + 1).min(ptext.len());
        if pytext::py_strip(&ptext[line_start..position]).is_empty()
            && pytext::py_strip(&ptext[after..line_end]).is_empty()
        {
            return if next_line >= header_end {
                Some(line_start)
            } else {
                None
            };
        }
        // Step to the newline strictly before this match's end. Every valid
        // overlapping earlier match ends at or before that newline, and a match
        // that ended on the same line would carry this match's non-whitespace
        // tail, so it can never pass the whole-line check above.
        match ptext[..after].rfind('\n') {
            Some(newline) => end = newline,
            None => break,
        }
    }
    None
}

/// The refusal shared by the unlocatable body and a header block that does not
/// bind the gate it claims to gate.
const SOURCE_NOT_LOCATED: &str =
    "cannot locate the gate source in the packet for the Effort header check";

/// The packet bindings a located source body must sit under.
struct PacketBinding<'a> {
    gate: &'a str,
    tier: &'a str,
    key: &'a str,
    ui: bool,
}

fn packet_binding<'a>(gate: &'a str, tier: &'a str, key: &'a str, ui: bool) -> PacketBinding<'a> {
    PacketBinding {
        gate,
        tier,
        key,
        ui,
    }
}

/// Validate a packet's `Effort:` header against the verified efforts.
///
/// `expected` is in contract order; its first entry names the verified effort
/// in the refusal. A packet without the header is a legacy or frozen-eval
/// packet and is accepted. With a source, the header area before the body must
/// also bind the gate, tier, key and UI scope, so a header line posing as the
/// body, or a blank line splitting the headers, cannot skip the check.
fn check_packet_effort(
    packet: &Path,
    source: &Path,
    binding: &PacketBinding,
    expected: &[String],
    triggers: &[String],
) -> Result<(), String> {
    let Some(packet_text) = pytext::read_text(packet) else {
        return Err("cannot read packet or source for Effort header check".to_string());
    };
    let packet_text = packet_text.replace("\r\n", "\n").replace('\r', "\n");
    let body = if source.as_os_str().is_empty() {
        String::new()
    } else {
        match pytext::read_text(source) {
            Some(text) => {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                pytext::py_strip(&text).to_string()
            }
            None => {
                return Err("cannot read packet or source for Effort header check".to_string());
            }
        }
    };
    let position = locate_body(&packet_text, &body);
    if !source.as_os_str().is_empty() {
        let Some(index) = position else {
            return Err(SOURCE_NOT_LOCATED.to_string());
        };
        let header_area = &packet_text[..index];
        let unbound = !header_area.contains(&format!("Gate: {}", binding.gate))
            || !header_area.contains(&format!("Tier: {}", binding.tier))
            || (!binding.key.is_empty() && !header_area.contains(binding.key))
            || (binding.ui && !header_area.contains("Scope: ui"));
        if unbound {
            return Err(SOURCE_NOT_LOCATED.to_string());
        }
    }
    let header_area = match position {
        Some(index) => &packet_text[..index],
        None => packet_text.as_str(),
    };
    let headers: Vec<String> = pytext::splitlines(header_area)
        .into_iter()
        .map(strip_header_prefix)
        .filter(|line| line.starts_with("Effort:"))
        .map(|line| {
            line.split_once(':')
                .map(|(_, rest)| pytext::py_strip(rest).to_string())
                .unwrap_or_default()
        })
        .collect();
    if headers.len() > 1 {
        return Err("duplicate Effort header in packet".to_string());
    }
    let Some(header) = headers.first() else {
        return Ok(());
    };
    let tags: Vec<&str> =
        if header.starts_with("high (") && header.ends_with(')') && header.len() >= 7 {
            header[6..header.len() - 1]
                .split(',')
                .map(pytext::py_strip)
                .filter(|tag| !tag.is_empty())
                .collect()
        } else {
            Vec::new()
        };
    let matched = expected.iter().any(|value| value == header)
        || (expected.iter().any(|value| value == "high")
            && !tags.is_empty()
            && tags
                .iter()
                .all(|tag| triggers.iter().any(|known| known == tag)));
    if matched {
        Ok(())
    } else {
        Err(format!(
            "packet Effort header {} does not match verified effort {}",
            pytext::py_repr_str(header),
            expected.first().cloned().unwrap_or_default()
        ))
    }
}

/// The exact `Effort:` header value `build-packet.sh` writes.
fn packet_effort_value(
    skill_dir: &Path,
    evid: &Path,
    gate: &str,
    tier: &str,
    ui: bool,
    high_effort: &str,
) -> Result<String, String> {
    let rcfg = routing::load(skill_dir)?;
    let mut triggers = routing::parse_triggers(gate, high_effort)?;
    if load_gate_state(evid, gate).reactive && !triggers.iter().any(|tag| tag == "reactive-round") {
        triggers.push("reactive-round".to_string());
    }
    let effort = routing::effort_for(&rcfg, gate, tier, !triggers.is_empty(), ui, None)?;
    if gate == "epoch" {
        Ok("high".to_string())
    } else if triggers.is_empty() {
        Ok(effort)
    } else {
        Ok(format!("high ({})", triggers.join(",")))
    }
}

/// Resolve the verified efforts of a gate with this run's reactive rule applied.
fn run_efforts(
    skill_dir: &Path,
    evid: &Path,
    gate: &str,
    tier: &str,
    ui: bool,
    high_effort: &str,
) -> Result<(Value, Vec<String>, Vec<String>), String> {
    let rcfg = routing::load(skill_dir)?;
    let mut triggers = routing::parse_triggers(gate, high_effort)?;
    if load_gate_state(evid, gate).reactive && !triggers.iter().any(|tag| tag == "reactive-round") {
        triggers.push("reactive-round".to_string());
    }
    let expected = expected_efforts(&rcfg, gate, tier, ui, &triggers)?;
    Ok((rcfg, triggers, expected))
}

/// `ds-skills gate --skill-dir DIR packet-effort EVID GATE TIER UI HIGH_EFFORT`.
fn packet_effort_cli(skill_dir: &Path, argv: &[String]) -> u8 {
    let [evid, gate, tier, ui, high_effort] = argv else {
        eprintln!("gate packet-effort: EVID GATE TIER UI HIGH_EFFORT");
        return 2;
    };
    let ui = !matches!(pytext::py_strip(ui), "" | "0");
    match packet_effort_value(skill_dir, Path::new(evid), gate, tier, ui, high_effort) {
        Ok(header) => {
            println!("{header}");
            0
        }
        Err(problem) => {
            eprintln!("gate packet-effort: {problem}");
            2
        }
    }
}

/// `ds-skills gate --skill-dir DIR effort-check EVID PACKET GATE TIER KEY SOURCE UI HIGH_EFFORT`.
fn effort_check_cli(skill_dir: &Path, argv: &[String]) -> u8 {
    let [evid, packet, gate, tier, key, source, ui, high_effort] = argv else {
        eprintln!("gate effort-check: EVID PACKET GATE TIER KEY SOURCE UI HIGH_EFFORT");
        return 2;
    };
    let ui = !matches!(pytext::py_strip(ui), "" | "0");
    let (_, triggers, expected) =
        match run_efforts(skill_dir, Path::new(evid), gate, tier, ui, high_effort) {
            Ok(state) => state,
            Err(problem) => {
                eprintln!("gate effort-check: {problem}");
                return 2;
            }
        };
    match check_packet_effort(
        Path::new(packet),
        Path::new(source),
        &packet_binding(gate, tier, key, ui),
        &expected,
        &triggers,
    ) {
        Ok(()) => 0,
        Err(reason) => {
            eprintln!("{reason}");
            1
        }
    }
}

/// `gate.sh` binary-as-text guard: refuse when a file git calls binary is
/// actually text, because `.gitattributes` can hide it from the diff.
///
/// `--numstat -z` reports raw path bytes; they are kept as bytes all the way into
/// `git cat-file`, because decoding them lossily makes the lookup miss and the
/// guard pass. When neither side can be read the guard refuses rather than
/// skipping the entry.
fn binary_check(argv: &[String]) -> u8 {
    let Some(base) = argv.first() else {
        eprintln!("gate binary-check BASE");
        return 2;
    };
    let output = Command::new("git")
        .args(["--no-pager", "diff", "--no-renames", "--numstat", "-z"])
        .arg(base)
        .arg("HEAD")
        .output();
    let Ok(output) = output else { return 1 };
    if !output.status.success() {
        return 1;
    }
    for entry in output.stdout.split(|byte| *byte == 0) {
        let Some(raw_path) = entry.strip_prefix(b"-\t-\t") else {
            continue;
        };
        let Some(path) = raw_os_str(raw_path) else {
            return 1;
        };
        let mut sides: Vec<Vec<u8>> = Vec::new();
        for revision in [base.as_str(), "HEAD"] {
            let mut spec = std::ffi::OsString::from(revision);
            spec.push(":");
            spec.push(&path);
            let blob = Command::new("git")
                .args(["cat-file", "blob"])
                .arg(&spec)
                .output();
            if let Ok(blob) = blob
                && blob.status.success()
            {
                sides.push(blob.stdout.into_iter().take(8000).collect());
            }
        }
        if sides.is_empty() {
            return 1;
        }
        if sides.iter().all(|side| !side.contains(&0)) {
            return 1;
        }
    }
    0
}

/// A git path as an `OsStr`, byte for byte.
#[cfg(unix)]
fn raw_os_str(bytes: &[u8]) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStrExt;
    Some(std::ffi::OsStr::from_bytes(bytes).to_os_string())
}

#[cfg(not(unix))]
fn raw_os_str(bytes: &[u8]) -> Option<std::ffi::OsString> {
    String::from_utf8(bytes.to_vec())
        .ok()
        .map(std::ffi::OsString::from)
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/// Run one `ds-skills gate --skill-dir DIR <command>` invocation.
pub fn cli(skill_dir: &Path, args: &[String]) -> u8 {
    match args.first().map(String::as_str) {
        Some("packet-check") => return packet_check(&args[1..]),
        Some("binary-check") => return binary_check(&args[1..]),
        Some("packet-effort") => return packet_effort_cli(skill_dir, &args[1..]),
        Some("effort-check") => return effort_check_cli(skill_dir, &args[1..]),
        _ => {}
    }
    let parsed = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(problem) => {
            eprintln!("gate_lib.py: error: {problem}");
            return 2;
        }
    };
    run(skill_dir, parsed)
}

fn run(skill_dir: &Path, args: Args) -> u8 {
    let evid = PathBuf::from(&args.evid);
    let gate = args.gate.clone();
    let tier = args.tier.clone();
    let ui = !matches!(pytext::py_strip(&args.ui), "" | "0");

    let state = load_gate_state(&evid, &gate);
    let rows = &state.rows;
    let round_no = state.round_no;
    let reactive = state.reactive;

    let log = Log {
        evid: evid.clone(),
        args,
        round_no,
        ui,
    };
    let mut triggers: Vec<String> = Vec::new();
    macro_rules! stop {
        ($code:expr, $($key:literal => $value:expr),* $(,)?) => {
            return log.stop(&triggers, $code, vec![$(($key, Value::from($value))),*])
        };
        ($code:expr, $fields:expr) => {
            return log.stop(&triggers, $code, $fields)
        };
    }

    if log.args.log_invalid {
        let parsed = routing::load(skill_dir).and_then(|cfg| {
            let tags = routing::parse_triggers(&log.args.gate, &log.args.high_effort)?;
            Ok((cfg, tags))
        });
        let logged = match parsed {
            Ok((cfg, tags)) => {
                let mut tags = tags;
                if reactive && !tags.iter().any(|tag| tag == "reactive-round") {
                    tags.push("reactive-round".to_string());
                }
                triggers = tags;
                routing::effort_for(
                    &cfg,
                    &log.args.gate,
                    &log.args.tier,
                    !triggers.is_empty(),
                    ui,
                    None,
                )
                .unwrap_or_else(|_| log.args.effort.clone())
            }
            Err(_) => log.args.effort.clone(),
        };
        let reason = if log.args.reason.is_empty() {
            "gate.sh refused".to_string()
        } else {
            log.args.reason.clone()
        };
        stop!(2, "reason" => reason, "effort" => logged);
    }
    if ui && !matches!(gate.as_str(), "plan" | "review") {
        stop!(2, "reason" => "--ui is valid on plan and review only");
    }
    let rcfg = match routing::load(skill_dir) {
        Ok(cfg) => cfg,
        Err(problem) => {
            stop!(2, "reason" => format!("invalid routing.json or effort triggers: {problem}"));
        }
    };
    match routing::parse_triggers(&gate, &log.args.high_effort) {
        Ok(tags) => triggers = tags,
        Err(problem) => {
            stop!(2, "reason" => format!("invalid routing.json or effort triggers: {problem}"));
        }
    }
    if reactive && !triggers.iter().any(|tag| tag == "reactive-round") {
        triggers.push("reactive-round".to_string());
    }

    if gate == "epoch" {
        let blocked: Vec<&Value> = rows
            .get(state.epoch_start..)
            .unwrap_or_default()
            .iter()
            .filter(|row| {
                status_is(
                    row.get("gate").unwrap_or(&Value::Null),
                    &["review", "security"],
                ) && row.get("status").and_then(Value::as_str) == Some("blocked")
                    && row.get("reason").and_then(Value::as_str) == Some("round cap after re-plan")
            })
            .collect();
        let Some(last_blocked) = blocked.last() else {
            stop!(2, "reason" => "epoch needs a review/security round-cap block");
        };
        let blocked_tier = last_blocked
            .get("tier")
            .and_then(Value::as_str)
            .and_then(rank)
            .unwrap_or(0);
        if rank(&tier).unwrap_or(0) < blocked_tier {
            stop!(2, "reason" => "epoch tier is below the blocked gate tier");
        }
        let denied = rows
            .get(state.epoch_start..)
            .unwrap_or_default()
            .iter()
            .any(|row| {
                row.get("gate").and_then(Value::as_str) == Some("epoch")
                    && row.get("status").and_then(Value::as_str) == Some("ok")
                    && row.get("verdict").and_then(Value::as_str) == Some("fail")
            });
        if denied {
            stop!(3, "status" => "blocked", "reason" => "epoch denied for this block");
        }
        if state.epochs.len() >= 2 {
            stop!(3, "status" => "blocked", "reason" => "epoch ceiling: 2 authorized per task");
        }
    } else if gate != "plan" && state.total >= 6 {
        stop!(3, "status" => "blocked", "reason" => "round cap after re-plan");
    } else if state.used >= 3 {
        stop!(4, "status" => "cap", "reason" => "3 ok rounds reached; re-plan required");
    }
    if log.args.child_thread == log.args.parent_thread {
        stop!(2, "reason" => "child thread id equals the parent thread id");
    }
    match replayed_child_thread(rows, &log.args.child_thread) {
        Some("ok") => stop!(
            2,
            "reason" => "child thread id was already recorded on an ok gate row"
        ),
        Some(_) => stop!(
            2,
            "reason" => "child thread id was already recorded on a usage_limit gate row"
        ),
        None => {}
    }
    if (gate == "review" || gate == "security") && !state.epochs.is_empty() {
        let last_epoch = state.epochs.last().copied().unwrap_or(0);
        let fresh = rows.iter().enumerate().any(|(index, row)| {
            index > last_epoch
                && row.get("gate").and_then(Value::as_str) == Some("plan")
                && row.get("status").and_then(Value::as_str) == Some("ok")
        });
        if !fresh {
            stop!(2, "reason" => format!("a passing epoch requires a fresh plan before {gate}"));
        }
    }

    // The packet Effort header is a local precondition: verify it before any T3
    // call so a mismatch, a duplicate or an unlocatable body costs no model.
    let expected = match expected_efforts(&rcfg, &gate, &tier, ui, &triggers) {
        Ok(expected) => expected,
        Err(problem) => stop!(2, "reason" => problem),
    };
    let packet_path = evid.join(format!("packet-{gate}.md"));
    if let Err(problem) = check_packet_effort(
        &packet_path,
        Path::new(&log.args.source),
        &packet_binding(&gate, &tier, &log.args.key, ui),
        &expected,
        &triggers,
    ) {
        stop!(2, "reason" => problem);
    }

    let mut read_payload = Map::new();
    read_payload.insert(
        "threadId".into(),
        Value::String(log.args.child_thread.clone()),
    );
    read_payload.insert("view".into(), Value::String("activity".into()));
    read_payload.insert("maxCharsPerItem".into(), Value::from(20_000));
    let read = t3("t3_thread_read", &Value::Object(read_payload));
    let mut configure_payload = Map::new();
    configure_payload.insert(
        "threadId".into(),
        Value::String(log.args.child_thread.clone()),
    );
    let cfg = t3("t3_thread_configure", &Value::Object(configure_payload));
    let caps = t3("orchestrator_capabilities", &Value::Object(Map::new()));
    let (Some(read), Some(cfg)) = (read, cfg) else {
        stop!(2, "reason" => "T3 MCP verification unavailable (t3_thread_read/t3_thread_configure)");
    };
    let Some(caps) = caps.filter(|value| value.get("providers").is_some_and(Value::is_array))
    else {
        stop!(2, "reason" => "T3 MCP verification unavailable (orchestrator_capabilities)");
    };

    let option_keys = routing::option_keys(&rcfg);
    let info = thread_info(&read, &cfg, &option_keys);
    let contracts = match routing::gate_contracts(&rcfg, &gate, ui) {
        Ok(contracts) => contracts,
        Err(problem) => stop!(2, "reason" => problem),
    };
    let mut live_map: Vec<(String, Vec<String>)> = Vec::new();
    for contract in &contracts {
        live_map.push((
            contract.route.clone(),
            live_instances(&caps, &contract.driver_kind, &contract.model),
        ));
    }
    let mut inst_dk: Vec<(String, String)> = Vec::new();
    for provider in caps
        .get("providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(Value::String(instance)), Some(Value::String(kind))) = (
            provider.get("providerInstanceId"),
            provider.get("driverKind"),
        ) {
            inst_dk.push((instance.clone(), kind.clone()));
        }
    }
    let live_for = |route: &str| -> Vec<String> {
        live_map
            .iter()
            .find(|(name, _)| name == route)
            .map(|(_, instances)| instances.clone())
            .unwrap_or_default()
    };
    let model_text = info.model.as_str().unwrap_or("");
    let instance_text = info.instance.as_str().unwrap_or("");
    let hit = contracts
        .iter()
        .find(|contract| {
            contract.model == model_text
                && live_for(&contract.route)
                    .iter()
                    .any(|live| live == instance_text)
        })
        .or_else(|| {
            contracts
                .iter()
                .find(|contract| contract.model == model_text)
        })
        .or_else(|| {
            contracts
                .iter()
                .find(|contract| !live_for(&contract.route).is_empty())
        })
        .or_else(|| contracts.first());
    let Some(hit) = hit else {
        stop!(2, "reason" => format!("gate {gate} has no active route"));
    };
    let provider = hit.provider.clone();
    let route = hit.route.clone();
    let model = hit.model.clone();
    let option = hit.option_key.clone();
    let driver_kind = hit.driver_kind.clone();
    let live = live_for(&route);
    let suffix = rcfg
        .get("routes")
        .and_then(|routes| routes.get(&route))
        .and_then(|spec| spec.get("executed_model_suffix"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let effort =
        match routing::effort_for(&rcfg, &gate, &tier, !triggers.is_empty(), ui, Some(&route)) {
            Ok(effort) => effort,
            Err(problem) => stop!(2, "reason" => problem),
        };
    let chosen = info
        .options
        .get(&option)
        .filter(|value| truthy(value))
        .cloned()
        .unwrap_or_else(|| Value::String(String::new()));
    let instance_kind = inst_dk
        .iter()
        .find(|(instance, _)| instance == instance_text)
        .map(|(_, kind)| kind.clone())
        .unwrap_or_default();
    let obs: Vec<(&'static str, Value)> = vec![
        ("model", info.model.clone()),
        ("effort", chosen.clone()),
        ("account", info.instance.clone()),
        ("driver_kind", Value::String(instance_kind)),
    ];
    let with_obs = |extra: Vec<(&'static str, String)>| -> Vec<(&'static str, Value)> {
        let mut fields: Vec<(&'static str, Value)> = extra
            .into_iter()
            .map(|(key, value)| (key, Value::String(value)))
            .collect();
        fields.extend(obs.iter().map(|(key, value)| (*key, value.clone())));
        fields
    };

    // A gate chain whose active routes verify different efforts re-checks the
    // header against the exact effort of the route T3 resolved.
    if expected.len() > 1
        && let Err(problem) = check_packet_effort(
            &packet_path,
            Path::new(&log.args.source),
            &packet_binding(&gate, &tier, &log.args.key, ui),
            std::slice::from_ref(&effort),
            &triggers,
        )
    {
        stop!(2, with_obs(vec![("reason", problem)]));
    }

    let bad = |reason: String| -> u8 {
        let prior = rows
            .get((state.last_ok + 1).max(0) as usize..)
            .unwrap_or_default()
            .iter()
            .any(|row| {
                row.get("gate").and_then(Value::as_str) == Some(gate.as_str())
                    && row.get("key").and_then(Value::as_str) == Some(log.args.key.as_str())
                    && row.get("status").and_then(Value::as_str) == Some("invalid")
                    && or_str(row.get("reason")).starts_with("invalid output")
            });
        if prior {
            log.stop(
                &triggers,
                3,
                with_obs(vec![
                    ("status", "blocked".into()),
                    ("reason", "invalid output after retry".into()),
                ]),
            )
        } else {
            log.stop(
                &triggers,
                2,
                with_obs(vec![("reason", format!("invalid output: {reason}"))]),
            )
        }
    };

    let parent_text = info.parent.as_str().unwrap_or("");
    if parent_text.is_empty() || parent_text != log.args.parent_thread {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                format!(
                    "child thread parent {} does not match --parent-thread",
                    pytext::py_repr(&info.parent)
                ),
            )])
        );
    }
    if info.refusal {
        stop!(
            3,
            with_obs(vec![
                ("status", "blocked".into()),
                ("reason", "safety refusal".into()),
            ])
        );
    }
    let meta_lower = info.meta.clone();
    let notice_lower = info.notice.clone();
    if info.status_429
        || USAGE_PAT
            .iter()
            .any(|pattern| meta_lower.contains(pattern) || notice_lower.contains(pattern))
    {
        let mut tried = usage_limit_tried(rows, state.last_ok, &gate, &log.args.key);
        tried.push((
            Some(info.model.as_str().unwrap_or("").to_string()),
            Some(instance_text.to_string()),
        ));
        let mut rest: Vec<(String, String)> = Vec::new();
        for contract in &contracts {
            for account in live_for(&contract.route) {
                let pair = (Some(contract.model.clone()), Some(account.clone()));
                if !tried.contains(&pair) {
                    rest.push((contract.model.clone(), account));
                }
            }
        }
        let Some(next) = rest.first() else {
            stop!(
                3,
                with_obs(vec![
                    ("status", "blocked".into()),
                    (
                        "reason",
                        format!("{model} quota exhausted on every live instance")
                    ),
                ])
            );
        };
        if let Err(problem) = log.emit(
            &triggers,
            with_obs(vec![
                ("status", "invalid".into()),
                ("reason", "usage_limit".into()),
            ]),
        ) {
            // CPython raises here, so the retry message is never printed.
            eprintln!("gate_lib.py: {problem}");
            return 1;
        }
        let account = if instance_text.is_empty() {
            "unknown"
        } else {
            instance_text
        };
        eprintln!(
            "gate.sh: usage limit on {account}; retry this gate on {} {}",
            next.1, next.0
        );
        return 2;
    }
    if info.status.as_str() != Some("completed") {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                format!(
                    "child thread status is {}, not completed",
                    pytext::py_repr(&info.status)
                ),
            )])
        );
    }
    if truthy(&info.run_status)
        && !status_is(
            &info.run_status,
            &["completed", "succeeded", "success", "done"],
        )
    {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                format!(
                    "latest run status is {}, not completed",
                    pytext::py_repr(&info.run_status)
                ),
            )])
        );
    }
    if !log.args.expected_head.is_empty()
        && git(&["rev-parse", "HEAD"]).as_deref() != Some(log.args.expected_head.as_str())
    {
        stop!(
            2,
            with_obs(vec![("reason", "HEAD moved during the gate run".into())])
        );
    }
    if !log.args.expected_head.is_empty()
        && git(&["status", "--porcelain", "--untracked-files=all"])
            .is_some_and(|status| !status.is_empty())
    {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                "worktree is dirty after the gate run".into()
            )])
        );
    }
    if !live.iter().any(|account| account == instance_text) {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                format!(
                    "child account {} is not a live {driver_kind} instance",
                    pytext::py_repr(&info.instance)
                ),
            )])
        );
    }
    if model_text != model {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                format!(
                    "child model is {}, expected {model}",
                    pytext::py_repr(&info.model)
                ),
            )])
        );
    }
    if chosen.as_str().unwrap_or("") != effort {
        let reason = if !truthy(&chosen) {
            format!(
                "child {option} is missing (pass target.options.{option}={effort}), expected {effort}"
            )
        } else {
            format!(
                "child {option} is {}, expected {effort}",
                pytext::py_repr(&chosen)
            )
        };
        stop!(2, with_obs(vec![("reason", reason)]));
    }
    let suffix_model = if suffix.is_empty() {
        model.clone()
    } else {
        format!("{model}{}", suffix.replace("{effort}", &effort))
    };
    for seen in &info.seen {
        for (field, allowed, label) in [
            (
                seen.model.as_str(),
                vec![model.clone()],
                "model".to_string(),
            ),
            (
                seen.executed.as_str(),
                if suffix.is_empty() || effort.is_empty() {
                    vec![model.clone()]
                } else {
                    vec![model.clone(), suffix_model.clone()]
                },
                "executed model".to_string(),
            ),
            (seen.effort.as_str(), vec![effort.clone()], option.clone()),
        ] {
            if !field.is_empty() && !allowed.iter().any(|value| value == field) {
                stop!(
                    2,
                    with_obs(vec![(
                        "reason",
                        format!(
                            "observed {label} is {}, expected {}",
                            pytext::py_repr_str(field),
                            pytext::py_str(&Value::String(allowed[0].clone()))
                        ),
                    )])
                );
            }
        }
        if !seen.instance.is_empty()
            && (!live.iter().any(|account| account == &seen.instance)
                || (!seen.prior_fail && seen.instance != instance_text))
        {
            stop!(
                2,
                with_obs(vec![(
                    "reason",
                    format!(
                        "observed account {} disagrees with the modelSelection instance {}",
                        pytext::py_repr_str(&seen.instance),
                        pytext::py_repr(&info.instance)
                    ),
                )])
            );
        }
    }

    // Last-resort order: a fallback tier is accepted only after every live
    // instance of every earlier tier logged `usage_limit` for this gate key
    // since the last ok row (or an earlier tier has zero live instances).
    let Some(hit_idx) = contracts
        .iter()
        .position(|contract| contract.route == route)
    else {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                format!("route {route} is not in gate {gate} contracts")
            )])
        );
    };
    if hit_idx > 0 {
        let tried = usage_limit_tried(rows, state.last_ok, &gate, &log.args.key);
        let untried = untried_earlier_tiers(&contracts, hit_idx, live_for, &tried);
        if !untried.is_empty() {
            stop!(
                2,
                with_obs(vec![(
                    "reason",
                    format!(
                        "fallback route {route} is last-resort only; live earlier-tier instance(s) not yet exhausted: {}",
                        untried.join(", ")
                    ),
                )])
            );
        }
    }

    let record_path = Path::new(&log.args.record);
    let record_text = match fs::read(record_path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) => {
            stop!(
                2,
                with_obs(vec![(
                    "reason",
                    format!(
                        "--record is not readable JSON: {}",
                        pytext::os_error(&error, record_path)
                    ),
                )])
            );
        }
    };
    let payload = match pytext::loads_message(&record_text) {
        Ok(payload) => payload,
        Err(problem) => stop!(
            2,
            with_obs(vec![(
                "reason",
                format!("--record is not readable JSON: {problem}"),
            )])
        ),
    };
    if payload.is_object() {
    } else {
        return bad("--record payload is not a JSON object".to_string());
    }
    let payload = match payload.get("structured_output") {
        Some(inner) if inner.is_object() => inner.clone(),
        _ => payload,
    };
    let schema_name = if gate == "plan" {
        "plan-schema.json"
    } else {
        "review-schema.json"
    };
    let schema_path = skill_dir.join(schema_name);
    let schema = match fs::read(&schema_path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            match pytext::loads_message(&text) {
                Ok(schema) => schema,
                Err(problem) => stop!(
                    2,
                    with_obs(vec![(
                        "reason",
                        format!("gate schema unavailable: {problem}"),
                    )])
                ),
            }
        }
        Err(error) => {
            stop!(
                2,
                with_obs(vec![(
                    "reason",
                    format!(
                        "gate schema unavailable: {}",
                        pytext::os_error(&error, &schema_path)
                    ),
                )])
            );
        }
    };
    let problem = validate(&schema, &payload, "$");
    if !problem.is_empty() {
        return bad(problem);
    }
    if payload.get("gate").and_then(Value::as_str) != Some(gate.as_str()) {
        return bad(format!(
            "record gate {} does not match {gate}",
            pytext::py_repr(payload.get("gate").unwrap_or(&Value::Null))
        ));
    }
    if gate == "plan" && payload.get("tier").and_then(Value::as_str) != Some(tier.as_str()) {
        return bad(format!(
            "record tier {} does not match {tier}",
            pytext::py_repr(payload.get("tier").unwrap_or(&Value::Null))
        ));
    }
    if gate != "plan"
        && payload.get("head_sha").and_then(Value::as_str) != Some(log.args.key.as_str())
    {
        return bad(format!(
            "record head_sha {} does not match key {}",
            pytext::py_repr(payload.get("head_sha").unwrap_or(&Value::Null)),
            log.args.key
        ));
    }
    let final_output = output_of(&read, &log.args.child_thread);
    let matches = match &final_output {
        Some(final_value) if final_value.is_object() => {
            pyjson::dumps(
                &payload,
                &DumpOpts {
                    sort_keys: true,
                    ..DumpOpts::default()
                },
            ) == pyjson::dumps(
                final_value,
                &DumpOpts {
                    sort_keys: true,
                    ..DumpOpts::default()
                },
            )
        }
        _ => false,
    };
    if !matches {
        return bad(
            "record payload does not match the child thread output (final submission only)"
                .to_string(),
        );
    }
    let verdict = payload
        .get("verdict")
        .cloned()
        .unwrap_or_else(|| Value::String("pass".into()));
    let important = payload
        .get("findings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|item| item.get("severity").and_then(Value::as_str) == Some("important"));
    if verdict.as_str() == Some("pass") && important {
        return bad("verdict pass is invalid alongside an Important finding".to_string());
    }
    let name = format!("{gate}-{}.json", log.args.key);
    let mut provenance = Map::new();
    provenance.insert(
        "provenance_mode".into(),
        Value::String("t3-verified".into()),
    );
    provenance.insert("engine".into(), Value::String("t3-delegate".into()));
    provenance.insert("provider".into(), Value::String(provider.clone()));
    provenance.insert("route".into(), Value::String(route.clone()));
    provenance.insert("model".into(), Value::String(model.clone()));
    provenance.insert("effort".into(), Value::String(effort.clone()));
    provenance.insert(
        "effort_triggers".into(),
        Value::Array(
            triggers
                .iter()
                .map(|tag| Value::String(tag.clone()))
                .collect(),
        ),
    );
    provenance.insert("driver_kind".into(), Value::String(driver_kind.clone()));
    provenance.insert("ui".into(), Value::Bool(ui));
    provenance.insert(
        "session_id".into(),
        Value::String(log.args.child_thread.clone()),
    );
    provenance.insert(
        "parent_thread_id".into(),
        Value::String(log.args.parent_thread.clone()),
    );
    provenance.insert("account".into(), info.instance.clone());
    provenance.insert("verified_at".into(), Value::String(pytext::now()));
    let mut document = Map::new();
    document.insert("structured_output".into(), payload.clone());
    document.insert("provenance".into(), Value::Object(provenance));
    let rendered = pyjson::dumps(
        &Value::Object(document),
        &DumpOpts {
            indent: Some(2),
            sort_keys: true,
            ..DumpOpts::default()
        },
    );
    let target = evid.join(&name);
    if let Err(error) = fs::write(&target, format!("{rendered}\n")) {
        // CPython's write raises before any row is logged.
        eprintln!("gate_lib.py: cannot write {}: {error}", target.display());
        return 1;
    }

    let count = |names: &[&str]| -> Value {
        for name in names {
            if let Some(value @ Value::Number(_)) = info.usage.get(*name) {
                return value.clone();
            }
        }
        Value::from(0)
    };
    let fields: Vec<(&'static str, Value)> = vec![
        ("status", "ok".into()),
        ("verdict", verdict.clone()),
        ("file", Value::String(name.clone())),
        ("file_sha256", Value::String(pytext::sha256_file(&target))),
        ("input_tokens", count(&["inputTokens", "input_tokens"])),
        ("output_tokens", count(&["outputTokens", "output_tokens"])),
        ("cost_usd", count(&["costUsd", "cost_usd", "totalCostUsd"])),
        ("provenance_mode", "t3-verified".into()),
        ("provider", Value::String(provider)),
        ("route", Value::String(route)),
        ("model", Value::String(model.clone())),
        ("effort", Value::String(effort.clone())),
        ("driver_kind", Value::String(driver_kind)),
        ("account", info.instance.clone()),
    ];
    // The row records the routed model, effort and driver kind; the observed
    // values were checked against them above, and Python does not log them.
    if let Err(problem) = log.emit(&triggers, fields) {
        eprintln!("gate_lib.py: {problem}");
        return 1;
    }
    log_metrics(&evid, &log.args, &payload, &model, round_no);

    println!(
        "{gate} {} model={model} effort={effort} account={} verdict={} file={name}",
        log.args.key,
        pytext::py_str(&info.instance),
        pytext::py_str(&verdict)
    );
    if gate == "plan" || verdict.as_str() == Some("pass") {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn skill() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("skills/ds-dev-protocol")
    }

    struct Temp {
        path: PathBuf,
    }

    impl Temp {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "ds-gate-unit-{}-{label}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("temp dir");
            Self { path }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn write_rows(dir: &Path, rows: &[Value]) {
        let mut text = String::new();
        for row in rows {
            text.push_str(&serde_json::to_string(row).expect("row"));
            text.push('\n');
        }
        fs::write(dir.join("gates.log"), text).expect("gates.log");
    }

    fn row(gate: &str, status: &str, verdict: &str) -> Value {
        json!({"gate": gate, "status": status, "verdict": verdict})
    }

    #[test]
    fn locate_body_ignores_short_matches_inside_headers() {
        let packet = "Gate: plan\nTier: medium\nkey: k1\nhead: h\nplan\n";
        let found = locate_body(packet, "plan").expect("body located");
        assert!(found > 0);
        assert_eq!(found, packet.rfind("plan").expect("body"));
        assert!(packet[found..].starts_with("plan\n"));
        assert_eq!(locate_body("Gate: plan\nkey: k1\n", "plan"), None);

        let packet = "Gate: plan\nTier: medium\nkey: k1\nhead: h\nGate: plan\n";
        let found = locate_body(packet, "Gate: plan").expect("body located");
        assert_eq!(found, packet.rfind("Gate: plan").expect("body"));
        assert_ne!(found, 0);

        let packet = "Gate: plan\nkey: k1\nhead: h\n\x1cbody\x1c\n";
        let found = locate_body(packet, "body").expect("separator body");
        assert!(packet[found..].starts_with("\x1cbody\x1c"));

        assert_eq!(locate_body("Gate: plan\nbody\n", "body"), Some(11));
        assert_eq!(locate_body("Gate: plan\n", ""), None);

        // A later overlapping match that fails the whole-line boundary must not
        // hide the earlier body that does occupy whole lines.
        for (text, body) in [
            (
                "---\nplan details\n---\nplan details\n---X",
                "---\nplan details\n---",
            ),
            ("a\na\na extra", "a\na"),
            ("€\n€\n€X", "€\n€"),
        ] {
            assert_eq!(
                locate_body(text, body),
                Some(0),
                "the earlier overlapping whole-line body wins: {body:?}"
            );
        }

        // Three consecutive Effort lines with a two-line body: the last
        // whole-line match is the source, not the earlier overlapping one.
        let packet = "Gate: plan\nTier: medium\nkey: k1\nhead: h\nEffort: high\nEffort: high\nEffort: high\n";
        assert_eq!(
            locate_body(packet, "Effort: high\nEffort: high"),
            Some(
                packet
                    .rfind("Effort: high\nEffort: high")
                    .expect("last body")
            )
        );
    }

    #[test]
    fn packet_effort_resolves_headers_and_triggers() {
        let temp = Temp::new("packet-effort");
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "plan", "medium", false, ""),
            Ok("medium".to_string())
        );
        assert!(
            packet_effort_value(&skill(), &temp.path, "plan", "medium", false, "diff-large")
                .is_err()
        );
        assert!(
            packet_effort_value(&skill(), &temp.path, "plan", "medium", false, "bogus").is_err()
        );
        assert_eq!(
            packet_effort_value(
                &skill(),
                &temp.path,
                "plan",
                "medium",
                false,
                "arch-trust-state"
            ),
            Ok("high (arch-trust-state)".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "review", "medium", false, ""),
            Ok("medium".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "security", "high", false, ""),
            Ok("medium".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "epoch", "high", false, ""),
            Ok("high".to_string())
        );
        assert!(
            packet_effort_value(
                &skill(),
                &temp.path,
                "epoch",
                "high",
                false,
                "attack-surface"
            )
            .is_err()
        );
    }

    #[test]
    fn packet_effort_cli_requires_exactly_five_arguments() {
        let temp = Temp::new("packet-effort-arity");
        let evid = temp.path.display().to_string();
        assert_eq!(
            packet_effort_cli(
                &skill(),
                &strings(&[evid.as_str(), "plan", "medium", "0", ""])
            ),
            0
        );
        assert_eq!(
            packet_effort_cli(
                &skill(),
                &strings(&[evid.as_str(), "plan", "medium", "0", "", ""])
            ),
            2
        );
    }

    #[test]
    fn packet_effort_cli_effort_check_requires_exactly_eight_arguments() {
        let temp = Temp::new("effort-check-arity");
        let evid = temp.path.display().to_string();
        let facts = temp.path.join("facts.md");
        fs::write(&facts, "body\n").expect("facts");
        let source = facts.display().to_string();
        let packet = temp.path.join("packet-plan.md");
        fs::write(
            &packet,
            "Gate: plan\nTier: medium\nEffort: medium\nkey: k\nbody\n",
        )
        .expect("packet");
        let packet = packet.display().to_string();
        assert_eq!(
            effort_check_cli(
                &skill(),
                &strings(&[
                    evid.as_str(),
                    packet.as_str(),
                    "plan",
                    "medium",
                    "k",
                    source.as_str(),
                    "0",
                    ""
                ])
            ),
            0
        );
        assert_eq!(
            effort_check_cli(
                &skill(),
                &strings(&[
                    evid.as_str(),
                    packet.as_str(),
                    "plan",
                    "medium",
                    "k",
                    source.as_str(),
                    "0",
                    "",
                    ""
                ])
            ),
            2
        );
    }

    #[test]
    fn packet_effort_detects_reactive_rounds() {
        let temp = Temp::new("reactive");
        write_rows(
            &temp.path,
            &[row("plan", "ok", "pass"), row("review", "ok", "fail")],
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "review", "medium", false, ""),
            Ok("high (reactive-round)".to_string())
        );

        let temp = Temp::new("epoch");
        let target = temp.path.join("epoch-a.json");
        fs::write(&target, "{}\n").expect("epoch file");
        let digest = pytext::sha256_file(&target);
        write_rows(
            &temp.path,
            &[
                json!({"gate": "epoch", "status": "ok", "verdict": "pass", "file": "epoch-a.json", "file_sha256": digest}),
                row("plan", "ok", "pass"),
            ],
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "security", "high", false, ""),
            Ok("high (reactive-round)".to_string())
        );

        let temp = Temp::new("forged");
        write_rows(
            &temp.path,
            &[
                json!({"gate": "epoch", "status": "ok", "verdict": "pass", "file": "epoch-a.json", "file_sha256": "deadbeef"}),
            ],
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "review", "medium", false, ""),
            Ok("medium".to_string())
        );
    }

    #[test]
    fn check_packet_effort_enforces_the_header() {
        let temp = Temp::new("effort-check");
        let packet = temp.path.join("packet-review.md");
        let source = temp.path.join("source.md");
        fs::write(&source, "review body\n").expect("source");

        let write = |header: &str| {
            fs::write(
                &packet,
                format!("Gate: review\nTier: medium\n{header}key: k1\nhead: h\nreview body\n"),
            )
            .expect("packet");
        };

        write("Effort: high (diff-large)\n");
        assert_eq!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["high"]),
                &strings(&["diff-large"])
            ),
            Ok(())
        );

        write("Effort: medium\n");
        let problem = check_packet_effort(
            &packet,
            &source,
            &packet_binding("review", "medium", "k1", false),
            &strings(&["high"]),
            &strings(&["diff-large"]),
        )
        .expect_err("mismatch");
        assert!(problem.starts_with("packet Effort header"), "{problem}");

        write("Effort: medium\nEffort: high (diff-large)\n");
        assert_eq!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["medium", "high"]),
                &strings(&["diff-large"])
            ),
            Err("duplicate Effort header in packet".to_string())
        );

        write("");
        assert_eq!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[])
            ),
            Ok(())
        );

        write("Effort: high (reactive-round)\n");
        assert_eq!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["high"]),
                &strings(&["reactive-round"])
            ),
            Ok(())
        );

        fs::write(
            &packet,
            "Gate: review\nTier: medium\nEffort: medium\nkey: k1\nhead: h\nreview body\nEffort: high\n",
        )
        .expect("packet");
        assert_eq!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[])
            ),
            Ok(())
        );

        fs::write(
            &packet,
            "Gate: review\nTier: medium\nkey: k1\nEffort: high (diff-large)\nhead: h\nreview body\n",
        )
        .expect("packet");
        assert!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[])
            )
            .is_err()
        );

        fs::write(
            &packet,
            "Gate: review\nTier: medium\nkey: k1\nhead: h\nother\n",
        )
        .expect("packet");
        assert_eq!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[])
            ),
            Err(
                "cannot locate the gate source in the packet for the Effort header check"
                    .to_string()
            )
        );
    }

    #[test]
    fn header_scanning_matches_splitlines_and_key_boundaries() {
        let temp = Temp::new("header-scan");
        let packet = temp.path.join("packet-plan.md");
        let source = temp.path.join("facts.md");
        fs::write(&source, "plan\n").expect("source");

        let check = |text: &str| {
            fs::write(&packet, text).expect("packet");
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("plan", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[]),
            )
        };

        let problem = check(
            "Gate: plan\rTier: medium\rEffort: high (attack-surface)\rkey: k1\nhead: h\nplan\n",
        )
        .expect_err("a bare CR separator must not hide the header");
        assert!(problem.starts_with("packet Effort header"), "{problem}");

        assert_eq!(
            check(
                "Gate: plan\rTier: medium\rEffort: medium\rEffort: high (attack-surface)\rkey: k1\nhead: h\nplan\n"
            ),
            Err("duplicate Effort header in packet".to_string())
        );

        fs::write(&source, "Gate: plan\n").expect("source");
        for text in [
            "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: k1 \nhead: h\nGate: plan\n",
            "Gate: plan\r\nTier: medium\r\nEffort: high (arch-trust-state)\r\nkey: k1\r\nhead: h\r\nGate: plan\r\n",
        ] {
            fs::write(&packet, text).expect("packet");
            let problem = check_packet_effort(
                &packet,
                &source,
                &packet_binding("plan", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&["arch-trust-state"]),
            )
            .expect_err("a trailing space or CRLF key line must still locate the body");
            assert!(problem.starts_with("packet Effort header"), "{problem}");
        }
    }

    #[test]
    fn round_two_packets_cannot_hide_a_mismatched_header() {
        let temp = Temp::new("round-two");
        let packet = temp.path.join("packet-plan.md");
        let source = temp.path.join("facts.md");
        fs::write(&source, "Gate: plan\n").expect("source");
        for (label, text) in [
            (
                "a bare CR before the body",
                "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: k1\rGate: plan\n",
            ),
            (
                "a bare CR after the head line",
                "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: k1\nhead: h\rGate: plan\n",
            ),
            (
                "extra tokens on the key line",
                "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: k1 head: h\nGate: plan\n",
            ),
            (
                "a non-ASCII space after the key",
                "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: k1\u{00a0}\nhead: h\nGate: plan\n",
            ),
            (
                "the key line first",
                "key: k1\nGate: plan\nTier: medium\nEffort: high (arch-trust-state)\nGate: plan\n",
            ),
        ] {
            fs::write(&packet, text).expect("packet");
            let problem = check_packet_effort(
                &packet,
                &source,
                &packet_binding("plan", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[]),
            )
            .expect_err(label);
            assert!(
                problem.starts_with("packet Effort header"),
                "{label}: {problem}"
            );
        }
    }

    #[test]
    fn short_source_bodies_cannot_hide_a_mismatched_header() {
        let temp = Temp::new("short-body");
        let packet = temp.path.join("packet-plan.md");
        let source = temp.path.join("facts.md");
        for body in ["plan\n", "Gate: plan\n"] {
            fs::write(&source, body).expect("source");
            fs::write(
                &packet,
                format!("Gate: plan\nTier: medium\nEffort: medium\nkey: k1\nhead: h\n{body}"),
            )
            .expect("packet");
            let problem = check_packet_effort(
                &packet,
                &source,
                &packet_binding("plan", "medium", "k1", false),
                &strings(&["high"]),
                &strings(&["arch-trust-state"]),
            )
            .expect_err("a short body must not hide the header");
            assert!(problem.starts_with("packet Effort header"), "{problem}");
        }
    }

    #[test]
    fn header_only_packets_cannot_bypass_the_effort_check() {
        let temp = Temp::new("header-only");
        let packet = temp.path.join("packet-plan.md");
        let source = temp.path.join("facts.md");
        let cannot = "cannot locate the gate source in the packet for the Effort header check";
        let check = |body: &str, text: &str| {
            fs::write(&source, body).expect("source");
            fs::write(&packet, text).expect("packet");
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("plan", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[]),
            )
        };
        for (label, body, text) in [
            (
                "a body of Gate: plan",
                "Gate: plan\n",
                "Gate: plan\nTier: medium\nEffort: medium\nkey: k1\nhead: h\n",
            ),
            (
                "a body of Tier: medium",
                "Tier: medium\n",
                "Gate: plan\nTier: medium\nEffort: medium\nkey: k1\nhead: h\n",
            ),
            (
                "a body of Effort: high (arch-trust-state)",
                "Effort: high (arch-trust-state)\n",
                "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: k1\nhead: h\n",
            ),
            (
                "head: reordered before Effort:",
                "Effort: high\n",
                "Gate: plan\nTier: medium\nhead: h\nEffort: high\nkey: k1\n",
            ),
            (
                "a blank line splits the headers",
                "Gate: plan\n",
                "Gate: plan\n\nTier: medium\nEffort: medium\nkey: k1\nhead: h\n",
            ),
        ] {
            assert_eq!(check(body, text), Err(cannot.to_string()), "{label}");
        }
    }

    #[test]
    fn bodies_equal_to_header_lines_are_not_false_rejections() {
        let temp = Temp::new("body-header");
        let packet = temp.path.join("packet-plan.md");
        let source = temp.path.join("facts.md");
        let check = |body: &str, text: &str, expected: &[&str], triggers: &[&str]| {
            fs::write(&source, body).expect("source");
            fs::write(&packet, text).expect("packet");
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("plan", "medium", "k1", false),
                &strings(expected),
                &strings(triggers),
            )
        };
        assert_eq!(
            check(
                "Gate: plan\n",
                "Gate: plan\nTier: medium\nEffort: medium\nkey: k1\nhead: h\nGate: plan\n",
                &["medium"],
                &[],
            ),
            Ok(())
        );
        assert_eq!(
            check(
                "Effort: high (arch-trust-state)\n",
                "Gate: plan\nTier: medium\nEffort: high (arch-trust-state)\nkey: k1\nhead: h\nEffort: high (arch-trust-state)\n",
                &["high"],
                &["arch-trust-state"],
            ),
            Ok(())
        );
        assert_eq!(
            check(
                "Gate: plan\n",
                "Gate: plan\nTier: medium\nkey: k1\nhead: h\nGate: plan\n",
                &["medium"],
                &[],
            ),
            Ok(())
        );
        assert_eq!(
            check(
                "review body\nEffort: high\n",
                "Gate: plan\nTier: medium\nEffort: medium\nkey: k1\nhead: h\nreview body\nEffort: high\n",
                &["medium"],
                &[],
            ),
            Ok(())
        );
        assert_eq!(
            check(
                "Effort: high\nEffort: high\n",
                "Gate: plan\nTier: medium\nEffort: medium\nkey: k1\nhead: h\nEffort: high\nEffort: high\n",
                &["medium"],
                &[],
            ),
            Ok(())
        );
    }

    #[test]
    fn header_block_end_strips_bom_and_python_whitespace() {
        let text = "\u{feff}Gate: plan\n \tTier: medium\n\u{00a0}\x1cEffort: medium\nkey: k1\nhead: h\nplan\n";
        let header =
            "\u{feff}Gate: plan\n \tTier: medium\n\u{00a0}\x1cEffort: medium\nkey: k1\nhead: h\n";
        assert_eq!(header_block_end(text), header.len());
        // A blank line still terminates the metadata block.
        assert_eq!(
            header_block_end("Gate: plan\n\nTier: medium\n"),
            "Gate: plan\n".len()
        );
    }

    #[test]
    fn prefixed_effort_headers_are_checked_and_stripped() {
        let temp = Temp::new("prefixed-effort");
        let packet = temp.path.join("packet-review.md");
        let source = temp.path.join("source.md");
        fs::write(&source, "review body\n").expect("source");
        let check = |header: &str, expected: &[&str], triggers: &[&str]| {
            fs::write(
                &packet,
                format!("Gate: review\nTier: medium\n{header}key: k1\nhead: h\nreview body\n"),
            )
            .expect("packet");
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(expected),
                &strings(triggers),
            )
        };
        for header in [
            " Effort: high\n",
            "\tEffort: high\n",
            "\u{feff}Effort: high\n",
            " \u{feff} \t\u{feff}Effort: high\n",
            "\u{00a0}Effort: high\n",
            "\x1cEffort: high\n",
            "\x1fEffort: high\n",
        ] {
            let problem = check(header, &["medium"], &[]).expect_err(header);
            assert!(
                problem.starts_with("packet Effort header"),
                "{header:?}: {problem}"
            );
        }
        assert_eq!(
            check(" \u{feff}Effort: \n", &["medium"], &[]),
            Err("packet Effort header '' does not match verified effort medium".to_string())
        );
        assert_eq!(
            check("Effort: medium\n \u{feff}Effort: high\n", &["medium"], &[]),
            Err("duplicate Effort header in packet".to_string())
        );

        // Legacy headerless packets stay accepted, and a prefixed header that
        // matches the verified effort passes.
        assert_eq!(check("", &["medium"], &[]), Ok(()));
        assert_eq!(check(" \u{feff}Effort: medium\n", &["medium"], &[]), Ok(()));

        // An `Effort:` line inside the source body is not a packet header.
        fs::write(&source, "review body\nEffort: high\n").expect("source");
        fs::write(
            &packet,
            "Gate: review\nTier: medium\nEffort: medium\nkey: k1\nhead: h\nreview body\nEffort: high\n",
        )
        .expect("packet");
        assert_eq!(
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("review", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[]),
            ),
            Ok(())
        );
    }

    #[test]
    fn prefixed_header_lines_cannot_pose_as_the_source_body() {
        let temp = Temp::new("prefixed-spoof");
        let packet = temp.path.join("packet-plan.md");
        let source = temp.path.join("facts.md");
        fs::write(&source, "Effort: high\n").expect("source");
        let check = |text: &str| {
            fs::write(&packet, text).expect("packet");
            check_packet_effort(
                &packet,
                &source,
                &packet_binding("plan", "medium", "k1", false),
                &strings(&["medium"]),
                &strings(&[]),
            )
        };
        // The spoofed body sits before the trailing `head:` header, so it only
        // refuses when the prefixed header keeps the whole block inside the
        // header area: ending the block early would locate it and pass.
        for (label, text) in [
            (
                "a BOM-prefixed Gate header keeps the Effort line inside the header block",
                "\u{feff}Gate: plan\nTier: medium\nkey: k1\nEffort: high\nhead: h\n",
            ),
            (
                "a space-prefixed Effort header stays inside the header block",
                "Gate: plan\nTier: medium\nkey: k1\n Effort: high\nhead: h\n",
            ),
        ] {
            assert_eq!(check(text), Err(SOURCE_NOT_LOCATED.to_string()), "{label}");
        }
    }

    #[test]
    fn code_429_is_bounded() {
        for value in [
            json!(429),
            json!("429"),
            json!("HTTP 429"),
            json!("HTTP_429"),
            json!("429 Too Many Requests"),
        ] {
            assert!(has_code_429(&value), "{value}");
        }
        for value in [
            json!(1429),
            json!(4290),
            json!(429.5),
            json!("1429"),
            json!("4290"),
            json!("429.5"),
            json!("1.429"),
            json!("abc429def"),
            json!(["429"]),
            json!(null),
        ] {
            assert!(!has_code_429(&value), "{value}");
        }
    }

    #[test]
    fn thread_info_limits_bare_429_to_code_fields() {
        let info = |read: Value| thread_info(&read, &json!({}), &[]);
        let with_thread = |key: &str, value: Value| {
            let mut thread = Map::new();
            thread.insert(key.to_string(), value);
            json!({ "thread": thread })
        };
        for key in CODE_KEYS {
            for value in [json!(429), json!("429"), json!("HTTP_429")] {
                assert!(
                    info(with_thread(key, value.clone())).status_429,
                    "{key} {value}"
                );
            }
        }
        for key in ["message", "detail", "error", "system_notice"] {
            assert!(
                !info(with_thread(key, json!("HTTP 429 Too Many Requests"))).status_429,
                "{key}"
            );
        }
        let notice = json!({
            "thread": {},
            "items": [{"type": "system_notice", "text": "429 Too Many Requests"}]
        });
        assert!(!info(notice).status_429);
        let sha = json!({
            "thread": {"diff_sha256": "0123456789abcdef0123456789abcdef01242900"}
        });
        assert!(!info(sha).status_429);
        let run = json!({ "thread": { "recentRuns": [{ "code": "HTTP 429" }] } });
        assert!(info(run).status_429);
    }

    #[test]
    fn textual_usage_patterns_stay_active() {
        assert_eq!(
            USAGE_PAT,
            [
                "usage_limit",
                "rate_limit",
                "rate limit",
                "usage limit",
                "quota"
            ]
        );
        let with_thread = |key: &str, value: Value| {
            let mut thread = Map::new();
            thread.insert(key.to_string(), value);
            json!({ "thread": thread })
        };
        for pattern in USAGE_PAT {
            let info = thread_info(
                &with_thread("error", Value::String(pattern.to_string())),
                &json!({}),
                &[],
            );
            assert!(info.meta.contains(pattern), "{pattern}");
        }
        let notice = thread_info(
            &json!({"thread": {}, "items": [{"type": "system_notice", "text": "Rate Limit"}]}),
            &json!({}),
            &[],
        );
        assert!(notice.notice.contains("rate limit"));
    }
    fn usage_row(
        gate: &str,
        key: &str,
        status: &str,
        reason: &str,
        model: &str,
        account: &str,
    ) -> Value {
        json!({
            "gate": gate,
            "key": key,
            "status": status,
            "reason": reason,
            "model": model,
            "account": account
        })
    }

    #[test]
    fn replayed_child_thread_rejects_ok_and_usage_limit_rows_only() {
        let row = |session: &str, gate: &str, key: &str, status: &str, reason: &str| {
            json!({
                "session_id": session,
                "gate": gate,
                "key": key,
                "status": status,
                "reason": reason
            })
        };
        let rows = vec![
            row("used-ok", "plan", "k", "ok", ""),
            row(
                "used-limit",
                "review",
                "other-key",
                "invalid",
                "usage_limit",
            ),
            row(
                "retry-invalid",
                "plan",
                "k",
                "invalid",
                "invalid output: bad",
            ),
            row("refused", "plan", "k", "blocked", "safety refusal"),
        ];
        assert_eq!(replayed_child_thread(&rows, "used-ok"), Some("ok"));
        assert_eq!(
            replayed_child_thread(&rows, "used-limit"),
            Some("usage_limit")
        );
        assert_eq!(replayed_child_thread(&rows, "retry-invalid"), None);
        assert_eq!(replayed_child_thread(&rows, "refused"), None);
        assert_eq!(replayed_child_thread(&rows, "fresh"), None);
    }

    #[test]
    fn usage_limit_tried_filters_gate_key_window_status_and_reason() {
        let rows = vec![
            usage_row(
                "plan",
                "k",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-a0",
            ),
            json!({"gate": "plan", "key": "k", "status": "ok", "verdict": "pass"}),
            usage_row(
                "plan",
                "k",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-a1",
            ),
            usage_row(
                "plan",
                "k",
                "invalid",
                "invalid output: bad",
                "neon-model",
                "neon-a2",
            ),
            usage_row("plan", "k", "ok", "usage_limit", "neon-model", "neon-a3"),
            usage_row(
                "plan",
                "other-key",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-a4",
            ),
            usage_row(
                "review",
                "k",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-a5",
            ),
            usage_row(
                "plan",
                "k",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-a2",
            ),
        ];
        assert_eq!(
            usage_limit_tried(&rows, 1, "plan", "k"),
            vec![
                (Some("neon-model".to_string()), Some("neon-a1".to_string())),
                (Some("neon-model".to_string()), Some("neon-a2".to_string())),
            ]
        );
        assert_eq!(
            usage_limit_tried(&rows, 2, "plan", "k"),
            vec![(Some("neon-model".to_string()), Some("neon-a2".to_string()))]
        );
        assert!(usage_limit_tried(&rows, 2, "plan", "nope").is_empty());
        assert_eq!(
            usage_limit_tried(&rows, -1, "plan", "k")
                .into_iter()
                .map(|(model, account)| (model.expect("model"), account.expect("account")))
                .collect::<Vec<_>>(),
            vec![
                ("neon-model".to_string(), "neon-a0".to_string()),
                ("neon-model".to_string(), "neon-a1".to_string()),
                ("neon-model".to_string(), "neon-a2".to_string()),
            ]
        );
    }

    fn contracts() -> Vec<routing::Contract> {
        vec![
            routing::Contract {
                provider: "prov-neon".into(),
                route: "neon".into(),
                model: "neon-model".into(),
                option_key: "thought_level".into(),
                driver_kind: "antigravity".into(),
            },
            routing::Contract {
                provider: "prov-open".into(),
                route: "neon_opencode".into(),
                model: "opencode-model".into(),
                option_key: "variant".into(),
                driver_kind: "opencode".into(),
            },
        ]
    }

    fn live(route: &str) -> Vec<String> {
        match route {
            "neon" => strings(&["neon-a", "neon-b", "neon-c"]),
            _ => strings(&["opencode-a"]),
        }
    }

    #[test]
    fn untried_earlier_tiers_enforces_last_resort_order() {
        let contracts = contracts();
        let tried: Vec<(Option<String>, Option<String>)> = Vec::new();
        assert_eq!(
            untried_earlier_tiers(&contracts, 1, live, &tried),
            strings(&[
                "neon-model neon-a",
                "neon-model neon-b",
                "neon-model neon-c"
            ])
        );
        let partial = vec![
            (Some("neon-model".to_string()), Some("neon-a".to_string())),
            (Some("neon-model".to_string()), Some("neon-b".to_string())),
        ];
        assert_eq!(
            untried_earlier_tiers(&contracts, 1, live, &partial),
            strings(&["neon-model neon-c"])
        );

        let exhausted = vec![
            (Some("neon-model".to_string()), Some("neon-a".to_string())),
            (Some("neon-model".to_string()), Some("neon-b".to_string())),
            (Some("neon-model".to_string()), Some("neon-c".to_string())),
        ];
        assert!(untried_earlier_tiers(&contracts, 1, live, &exhausted).is_empty());

        // A retry after an invalid-output row on the fallback stays unlocked:
        // the earlier usage_limit rows remain inside the exhaustion window.
        let mut rows = vec![
            usage_row(
                "plan",
                "k",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-a",
            ),
            usage_row(
                "plan",
                "k",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-b",
            ),
            usage_row(
                "plan",
                "k",
                "invalid",
                "usage_limit",
                "neon-model",
                "neon-c",
            ),
            usage_row(
                "plan",
                "k",
                "invalid",
                "invalid output: bad json",
                "opencode-model",
                "opencode-a",
            ),
        ];
        let tried = usage_limit_tried(&rows, -1, "plan", "k");
        assert!(untried_earlier_tiers(&contracts, 1, live, &tried).is_empty());

        // A safety refusal never logs usage_limit, so it never unlocks the fallback.
        rows.push(usage_row(
            "plan",
            "k",
            "blocked",
            "safety refusal",
            "neon-model",
            "neon-a",
        ));
        let tried = usage_limit_tried(&rows, -1, "plan", "k");
        assert_eq!(tried.len(), 3);
        assert!(untried_earlier_tiers(&contracts, 1, live, &tried).is_empty());
        let refused_rows = vec![usage_row(
            "plan",
            "k",
            "blocked",
            "safety refusal",
            "neon-model",
            "neon-a",
        )];
        let tried = usage_limit_tried(&refused_rows, -1, "plan", "k");
        assert!(tried.is_empty());
        assert_eq!(
            untried_earlier_tiers(&contracts, 1, live, &tried),
            strings(&[
                "neon-model neon-a",
                "neon-model neon-b",
                "neon-model neon-c"
            ])
        );

        // Zero live instances in every earlier tier unlocks the fallback at once.
        let none = |_route: &str| -> Vec<String> { Vec::new() };
        assert!(untried_earlier_tiers(&contracts, 1, none, &tried).is_empty());
        // A primary run (index 0) has no earlier tier.
        assert!(untried_earlier_tiers(&contracts, 0, live, &tried).is_empty());
    }

    #[test]
    fn expected_efforts_and_packet_effort_value_cover_multi_tier_chains() {
        let rcfg = routing::load(&skill()).expect("production routing");
        assert_eq!(
            expected_efforts(&rcfg, "plan", "medium", false, &[]),
            Ok(strings(&["medium"]))
        );
        assert_eq!(
            expected_efforts(
                &rcfg,
                "plan",
                "medium",
                false,
                &strings(&["arch-trust-state"])
            ),
            Ok(strings(&["high"]))
        );
        assert_eq!(
            expected_efforts(&rcfg, "security", "high", false, &[]),
            Ok(strings(&["medium"]))
        );
        assert_eq!(
            expected_efforts(&rcfg, "epoch", "high", false, &[]),
            Ok(strings(&["high"]))
        );
        assert_eq!(
            expected_efforts(&rcfg, "plan", "medium", true, &[]),
            Ok(strings(&["medium"]))
        );
        assert_eq!(
            expected_efforts(&rcfg, "review", "medium", true, &strings(&["diff-large"])),
            Ok(strings(&["high"]))
        );

        // Distinct per-tier efforts stay in contract order without duplicates.
        let mut alt = rcfg.clone();
        alt["gates"]["plan"][1]["efforts"]["low"] = json!("high");
        assert_eq!(
            expected_efforts(&alt, "plan", "low", false, &[]),
            Ok(strings(&["medium", "high"]))
        );
        alt["ui_gates"]["plan"][1]["efforts"]["low"] = json!("high");
        assert_eq!(
            expected_efforts(&alt, "plan", "low", true, &[]),
            Ok(strings(&["medium", "high"]))
        );

        let temp = Temp::new("packet-effort-chains");
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "plan", "medium", false, ""),
            Ok("medium".to_string())
        );
        assert_eq!(
            packet_effort_value(
                &skill(),
                &temp.path,
                "plan",
                "medium",
                false,
                "arch-trust-state"
            ),
            Ok("high (arch-trust-state)".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "review", "high", false, "diff-large"),
            Ok("high (diff-large)".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "security", "high", false, ""),
            Ok("medium".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "epoch", "high", false, ""),
            Ok("high".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "plan", "medium", true, ""),
            Ok("medium".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "review", "medium", true, "diff-large"),
            Ok("high (diff-large)".to_string())
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "epoch", "high", true, ""),
            Err("gate epoch has no ui route".to_string())
        );
    }
}
