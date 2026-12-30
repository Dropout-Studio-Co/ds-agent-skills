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
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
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
pub(crate) const USAGE_PAT: [&str; 5] = [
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
const HEADER_PREFIXES: [&str; 11] = [
    "Gate:",
    "Tier:",
    "Effort:",
    "Scope:",
    "key:",
    "head:",
    "base_ref:",
    "base:",
    "diff_sha256:",
    "diff_context:",
    "delta_from:",
];

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Atomically write `bytes` to `path` (mode 0600) without following symlinks.
fn atomic_write_no_symlink(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Err(format!("{} has no parent directory", path.display()));
    };
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            let kind = metadata.file_type();
            if kind.is_symlink() {
                return Err(format!("{} is a symlink", path.display()));
            }
            if kind.is_dir() {
                return Err(format!("{} is a directory", path.display()));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
    }
    let pid = std::process::id();
    for _ in 0..128 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".tmp-{pid}-{counter}"));
        let mut open = OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            open.mode(0o600);
        }
        let mut file = match open.open(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create {}: {error}", temp.display())),
        };
        let written = file
            .write_all(bytes)
            .and_then(|()| file.flush())
            .map_err(|error| format!("cannot write {}: {error}", temp.display()));
        drop(file);
        if let Err(problem) = written {
            let _ = fs::remove_file(&temp);
            return Err(problem);
        }
        if let Err(error) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(format!("cannot replace {}: {error}", path.display()));
        }
        return Ok(());
    }
    Err(format!(
        "cannot create a temporary file next to {}",
        path.display()
    ))
}

// ---------------------------------------------------------------------------
// Small Python-compatible predicates
// ---------------------------------------------------------------------------

/// Python truthiness of a JSON value.
pub(crate) fn truthy(value: &Value) -> bool {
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

pub(crate) fn status_is(value: &Value, wanted: &[&str]) -> bool {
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
    from_child: bool,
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

fn take_nonempty_value(
    args: &[String],
    index: &mut usize,
    name: &str,
    inline: &Option<String>,
) -> Result<String, String> {
    let value = take_value(args, index, name, inline)?;
    if value.is_empty() {
        return Err(format!("argument {name}: value must not be empty"));
    }
    Ok(value)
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
        if argument == "--from-child" {
            parsed.from_child = true;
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
pub(crate) fn t3(tool: &str, payload: &Value) -> Option<Value> {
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
pub(crate) struct Observed {
    pub(crate) model: String,
    pub(crate) executed: String,
    pub(crate) instance: String,
    pub(crate) effort: String,
    pub(crate) prior_fail: bool,
}

/// The child thread state a gate verifies.
pub(crate) struct ThreadInfo {
    pub(crate) status: Value,
    pub(crate) parent: Value,
    pub(crate) instance: Value,
    pub(crate) model: Value,
    pub(crate) run_status: Value,
    pub(crate) usage: Map<String, Value>,
    pub(crate) options: Map<String, Value>,
    pub(crate) seen: Vec<Observed>,
    pub(crate) meta: String,
    pub(crate) notice: String,
    pub(crate) refusal: bool,
    pub(crate) status_429: bool,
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
pub(crate) fn thread_info(read: &Value, cfg: &Value, keys: &[String]) -> ThreadInfo {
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
pub(crate) fn live_instances(caps: &Value, driver_kind: &str, model: &str) -> Vec<String> {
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
        eprintln!("gate packet-check: PACKET GATE KEY SOURCE BASE TIER HEAD UI [EVID] [DIFF_SHA]");
        return 2;
    };
    if argv.len() > 10 {
        eprintln!("gate packet-check: PACKET GATE KEY SOURCE BASE TIER HEAD UI [EVID] [DIFF_SHA]");
        return 2;
    }
    let Some(text) = pytext::read_text(Path::new(packet)) else {
        return 1;
    };
    let evid = argv
        .get(8)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| Path::new(packet).parent().map(Path::to_path_buf));
    let diff_sha = argv.get(9).filter(|value| !value.is_empty());
    let located = match verify_and_locate_packet_body(PacketVerify {
        raw: &text,
        source: Path::new(source),
        packet: Path::new(packet),
        gate,
        tier,
        ui: ui == "1",
        key,
        base_hint: base,
        head_hint: head,
        evid: evid.as_deref(),
        diff_sha: diff_sha.map(String::as_str),
    }) {
        Ok(located) => located,
        Err(_) => return 1,
    };
    let text = &located.text;
    let mut ok = text.contains(key.as_str());
    if packet_is_new_format(text) {
        ok = ok && strict_header_binding(text, gate, tier, ui == "1");
    } else {
        ok = ok
            && text.contains(&format!("Gate: {gate}"))
            && text.contains(&format!("Tier: {tier}"));
        if ui == "1" {
            ok = ok && text.contains("Scope: ui");
        }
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
    plan_start: usize,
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
        && (!epochs.is_empty() || (round_no >= 3 && prior_fail));
    GateState {
        rows,
        epochs,
        epoch_start,
        plan_start,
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
        if (status == Some("invalid") && reason == Some("usage_limit"))
            || (status == Some("blocked")
                && reason
                    .is_some_and(|text| text.ends_with(" quota exhausted on every live instance")))
        {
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
/// `usage_limit` for this `(gate, key)` since the last `ok` row and are not
/// currently in active cooldown.
fn untried_earlier_tiers_with_cooldown(
    contracts: &[routing::Contract],
    hit_idx: usize,
    live_for: impl Fn(&str) -> Vec<String>,
    tried: &[(Option<String>, Option<String>)],
    is_cooled: impl Fn(&routing::Contract, &str) -> bool,
) -> Vec<String> {
    let mut untried: Vec<String> = Vec::new();
    for earlier in contracts.iter().take(hit_idx) {
        for account in live_for(&earlier.route) {
            let pair = (Some(earlier.model.clone()), Some(account.clone()));
            if !tried.iter().any(|known| known == &pair) && !is_cooled(earlier, &account) {
                let label = format!("{} {account}", earlier.model);
                if !untried.contains(&label) {
                    untried.push(label);
                }
            }
        }
    }
    untried
}

/// The live instances of every tier before `hit_idx` that have not logged
/// `usage_limit` for this `(gate, key)` since the last `ok` row.
#[cfg(test)]
fn untried_earlier_tiers(
    contracts: &[routing::Contract],
    hit_idx: usize,
    live_for: impl Fn(&str) -> Vec<String>,
    tried: &[(Option<String>, Option<String>)],
) -> Vec<String> {
    untried_earlier_tiers_with_cooldown(contracts, hit_idx, live_for, tried, |_, _| false)
}

/// Returns the non-empty `driverKind` registered for `instance_id` in
/// `caps.providers`, without requiring `canRunChildTask: true` (the parent
/// thread already runs on that instance). Malformed entries are skipped.
#[allow(dead_code)]
fn provider_driver_kind(caps: &Value, instance_id: &str) -> Option<String> {
    if instance_id.is_empty() {
        return None;
    }
    for provider in caps
        .get("providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(obj) = provider.as_object() else {
            continue;
        };
        if obj.get("providerInstanceId").and_then(Value::as_str) != Some(instance_id) {
            continue;
        }
        if let Some(kind) = obj
            .get("driverKind")
            .and_then(Value::as_str)
            .filter(|kind| !kind.is_empty())
        {
            return Some(kind.to_string());
        }
    }
    None
}

/// Resolves the minimum tier index pinned by the parent thread's active
/// `driverKind`. Returns `None` on a cross-thread or non-string non-null
/// `caps.parentThreadId`, an absent/unknown instance, or an unmatched
/// `driverKind`.
#[allow(dead_code)]
fn parent_affinity_tier(
    contracts: &[routing::Contract],
    caps: &Value,
    parent_instance: Option<&str>,
    expected_parent_thread: Option<&str>,
) -> Option<usize> {
    if let Some(expected) = expected_parent_thread
        && let Some(parent_val) = caps.get("parentThreadId")
        && !parent_val.is_null()
    {
        let actual = parent_val.as_str()?;
        if !actual.is_empty() && actual != expected {
            return None;
        }
    }
    let inst = parent_instance.filter(|id| !id.is_empty()).or_else(|| {
        caps.get("inheritedProviderInstanceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
    })?;
    let kind = provider_driver_kind(caps, inst)?;
    contracts
        .iter()
        .position(|contract| contract.driver_kind == kind)
}

/// Returns the highest tier index that already recorded `status == "ok"` in
/// `EVID/gates.log` (matching `row.route` first, then non-empty
/// `row.driver_kind`). Non-`ok` rows never pin or advance the tier.
fn evid_pinned_tier(contracts: &[routing::Contract], rows: &[Value]) -> Option<usize> {
    let mut max_idx: Option<usize> = None;
    for row in rows {
        if row.get("status").and_then(Value::as_str) != Some("ok") {
            continue;
        }
        let route = row
            .get("route")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        let matched = route
            .and_then(|name| contracts.iter().position(|contract| contract.route == name))
            .or_else(|| {
                row.get("driver_kind")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .and_then(|kind| {
                        contracts
                            .iter()
                            .position(|contract| contract.driver_kind == kind)
                    })
            });
        if let Some(idx) = matched {
            max_idx = Some(max_idx.map_or(idx, |current| current.max(idx)));
        }
    }
    max_idx
}

/// Minimum allowed tier index from EVID-wide monotonic non-oscillation.
/// Child gates follow their `routing.json` chain priority-first without pinning
/// to the parent conductor's `driver_kind`.
fn pinned_tier(
    contracts: &[routing::Contract],
    _caps: &Value,
    rows: &[Value],
    _parent_instance: Option<&str>,
    _expected_parent_thread: Option<&str>,
) -> usize {
    evid_pinned_tier(contracts, rows).unwrap_or(0)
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
fn locate_body_span(ptext: &str, body: &str) -> Option<(usize, usize)> {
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
                Some((line_start, after))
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

#[cfg(test)]
fn locate_body(ptext: &str, body: &str) -> Option<usize> {
    locate_body_span(ptext, body).map(|(start, _)| start)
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
    base_hint: &'a str,
    head_hint: &'a str,
}

fn packet_binding<'a>(gate: &'a str, tier: &'a str, key: &'a str, ui: bool) -> PacketBinding<'a> {
    PacketBinding {
        gate,
        tier,
        key,
        ui,
        base_hint: "",
        head_hint: "",
    }
}

impl<'a> PacketBinding<'a> {
    fn with_hints(self, base_hint: &'a str, head_hint: &'a str) -> Self {
        Self {
            base_hint,
            head_hint,
            ..self
        }
    }
}

/// Validate a packet's `Effort:` header against the verified efforts.
///
/// `expected` is in contract order; its first entry names the verified effort
/// in the refusal. A packet without the header is a legacy or frozen-eval
/// packet and is accepted. With a source, the header area before the body must
/// also bind the gate, tier, key and UI scope, so a header line posing as the
/// body, or a blank line splitting the headers, cannot skip the check.
fn check_packet_effort_at(
    located: &LocatedPacket,
    source_present: bool,
    binding: &PacketBinding,
    expected: &[String],
    triggers: &[String],
) -> Result<(), String> {
    let packet_text = &located.text;
    let position = if source_present {
        Some(located.body_start)
    } else {
        None
    };
    if source_present {
        let Some(index) = position else {
            return Err(SOURCE_NOT_LOCATED.to_string());
        };
        let header_area = &packet_text[..index];
        let unbound = if packet_is_new_format(packet_text) {
            !strict_header_binding(packet_text, binding.gate, binding.tier, binding.ui)
                || (!binding.key.is_empty() && !header_area.contains(binding.key))
        } else {
            !header_area.contains(&format!("Gate: {}", binding.gate))
                || !header_area.contains(&format!("Tier: {}", binding.tier))
                || (!binding.key.is_empty() && !header_area.contains(binding.key))
                || (binding.ui && !header_area.contains("Scope: ui"))
        };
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
    let packet_path = Path::new(packet);
    let source_path = Path::new(source);
    let result = match pytext::read_text(packet_path) {
        None => Err("cannot read packet or source for Effort header check".to_string()),
        Some(raw) => verify_and_locate_packet_body(PacketVerify {
            raw: &raw,
            source: source_path,
            packet: packet_path,
            gate,
            tier,
            ui,
            key,
            base_hint: "",
            head_hint: "",
            evid: Some(Path::new(evid)),
            diff_sha: None,
        })
        .and_then(|located| {
            check_packet_effort_at(
                &located,
                !source_path.as_os_str().is_empty(),
                &packet_binding(gate, tier, key, ui),
                &expected,
                &triggers,
            )
        }),
    };
    match result {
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
        .arg("--")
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
        Some("dispatch-args") => return dispatch_args_cli(skill_dir, &args[1..]),
        Some("build-packet") => return build_packet_cli(skill_dir, &args[1..]),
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

    if log.args.from_child && !log.args.record.is_empty() {
        stop!(2, "reason" => "--from-child is not valid with --record");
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
    if log.args.key.is_empty()
        || log.args.key.contains('/')
        || log.args.key.contains('\\')
        || log.args.key.contains("..")
    {
        stop!(2, "reason" => "invalid raw output key".to_string());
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
    if let Err(problem) = verify_check_packet_effort(
        &packet_path,
        Path::new(&log.args.source),
        Some(&evid),
        Some(&log.args.diff_sha),
        &packet_binding(&gate, &tier, &log.args.key, ui)
            .with_hints(&log.args.base_sha, &log.args.expected_head),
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
    let pinned_idx = pinned_tier(&contracts, &caps, rows, None, Some(&log.args.parent_thread));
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
                .skip(pinned_idx)
                .find(|contract| !live_for(&contract.route).is_empty())
        })
        .or_else(|| contracts.get(pinned_idx))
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
        && let Err(problem) = verify_check_packet_effort(
            &packet_path,
            Path::new(&log.args.source),
            Some(&evid),
            Some(&log.args.diff_sha),
            &packet_binding(&gate, &tier, &log.args.key, ui)
                .with_hints(&log.args.base_sha, &log.args.expected_head),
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
    if hit_idx < pinned_idx {
        stop!(
            2,
            with_obs(vec![(
                "reason",
                format!(
                    "route {route} violates provider affinity; pinned to {} ({})",
                    contracts[pinned_idx].route, contracts[pinned_idx].driver_kind
                ),
            )])
        );
    }
    let meta_lower = info.meta.clone();
    let notice_lower = info.notice.clone();
    if info.status_429
        || USAGE_PAT
            .iter()
            .any(|pattern| meta_lower.contains(pattern) || notice_lower.contains(pattern))
    {
        if !driver_kind.is_empty()
            && !model.is_empty()
            && !instance_text.is_empty()
            && live.iter().any(|account| account == instance_text)
            && model_text == model
        {
            crate::cooldown::set_best_effort(
                &crate::cooldown::gate_key(&driver_kind, &model, instance_text),
                "usage_limit",
                Some(&format!("{} {}", info.meta, info.notice)),
            );
        }
        let mut tried = usage_limit_tried(rows, state.last_ok, &gate, &log.args.key);
        tried.push((
            Some(info.model.as_str().unwrap_or("").to_string()),
            Some(instance_text.to_string()),
        ));
        let mut rest: Vec<(String, String)> = Vec::new();
        for contract in contracts.iter().skip(pinned_idx) {
            for account in live_for(&contract.route) {
                let pair = (Some(contract.model.clone()), Some(account.clone()));
                if tried.contains(&pair) {
                    continue;
                }
                let cd_key =
                    crate::cooldown::gate_key(&contract.driver_kind, &contract.model, &account);
                if matches!(crate::cooldown::check(&cd_key, false), Ok(Some(_))) {
                    continue;
                }
                rest.push((contract.model.clone(), account));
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
    if hit_idx > pinned_idx {
        let tried = usage_limit_tried(rows, state.last_ok, &gate, &log.args.key);
        let untried = untried_earlier_tiers_with_cooldown(
            &contracts[pinned_idx..],
            hit_idx - pinned_idx,
            live_for,
            &tried,
            |contract, account| {
                let cd_key =
                    crate::cooldown::gate_key(&contract.driver_kind, &contract.model, account);
                matches!(crate::cooldown::check(&cd_key, false), Ok(Some(_)))
            },
        );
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

    let payload = if log.args.from_child {
        let Some(final_value) = output_of(&read, &log.args.child_thread).filter(Value::is_object)
        else {
            return bad("child output is not a JSON object".to_string());
        };
        let raw_name = format!("raw-{}-{}.json", gate, log.args.key);
        let raw_path = evid.join(&raw_name);
        let raw_text = format!(
            "{}\n",
            pyjson::dumps(
                &final_value,
                &DumpOpts {
                    sort_keys: true,
                    ..DumpOpts::default()
                }
            )
        );
        if let Err(problem) = atomic_write_no_symlink(&raw_path, raw_text.as_bytes()) {
            stop!(
                2,
                with_obs(vec![(
                    "reason",
                    format!("cannot write {raw_name}: {problem}")
                )])
            );
        }
        final_value
    } else {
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
            payload
        } else {
            return bad("--record payload is not a JSON object".to_string());
        }
    };
    let payload = if log.args.from_child {
        payload
    } else {
        match payload.get("structured_output") {
            Some(inner) if inner.is_object() => inner.clone(),
            _ => payload,
        }
    };
    let schema = match load_gate_schema(skill_dir, &gate) {
        Ok(schema) => schema,
        Err(problem) => stop!(
            2,
            with_obs(vec![(
                "reason",
                format!("gate schema unavailable: {problem}")
            )])
        ),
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
    if !log.args.from_child {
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
    if let Err(error) = atomic_write_no_symlink(&target, format!("{rendered}\n").as_bytes()) {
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

// ---------------------------------------------------------------------------
// Packet verification and dispatch/build helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LocatedPacket {
    text: String,
    body_start: usize,
}

fn git_output_bytes(argv: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git").args(argv).output().ok()?;
    if output.status.success() {
        Some(output.stdout)
    } else {
        None
    }
}

fn git_trim(argv: &[&str]) -> Option<String> {
    let bytes = git_output_bytes(argv)?;
    Some(pytext::py_strip(&String::from_utf8_lossy(&bytes)).to_string())
}

fn git_is_ancestor(ancestor: &str, descendant: &str) -> bool {
    Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .status()
        .is_ok_and(|status| status.success())
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_hex40(text: &str) -> bool {
    is_hex(text, 40)
}

fn valid_base_ref(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("origin/") else {
        return false;
    };
    !rest.is_empty()
        && !text.contains("..")
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-'))
}

fn file_regular_non_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

fn header_prefix_key(line: &str) -> Option<(&'static str, &str)> {
    let trimmed = strip_header_prefix(line);
    for prefix in HEADER_PREFIXES {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some((prefix, rest));
        }
    }
    None
}

fn leading_header_entries(text: &str) -> Vec<(&'static str, String)> {
    let mut entries = Vec::new();
    for line in text.split('\n') {
        match header_prefix_key(line) {
            Some((prefix, rest)) => entries.push((prefix, pytext::py_strip(rest).to_string())),
            None => break,
        }
    }
    entries
}

fn packet_is_new_format(text: &str) -> bool {
    leading_header_entries(text)
        .iter()
        .any(|(prefix, _)| matches!(*prefix, "diff_context:" | "delta_from:"))
}

fn strict_header_binding(text: &str, gate: &str, tier: &str, ui: bool) -> bool {
    let entries = leading_header_entries(text);
    let values = |name: &str| -> Vec<&str> {
        entries
            .iter()
            .filter(|(prefix, _)| *prefix == name)
            .map(|(_, value)| value.as_str())
            .collect()
    };
    let gate_values = values("Gate:");
    let tier_values = values("Tier:");
    if gate_values.len() != 1 || gate_values[0] != gate {
        return false;
    }
    if tier_values.len() != 1 || tier_values[0] != tier {
        return false;
    }
    if ui {
        let scope = values("Scope:");
        if scope.len() != 1 || scope[0] != "ui" {
            return false;
        }
    } else if !values("Scope:").is_empty() {
        return false;
    }
    true
}

/// The legacy all-tier packet layout written by older UI smoke fixtures:
/// exactly one `Tier:` header for each of `low`, `medium`, and `high`.
fn legacy_tier_list(header_area: &str) -> bool {
    let tiers: Vec<String> = header_area
        .split('\n')
        .filter_map(|line| match header_prefix_key(line) {
            Some(("Tier:", rest)) => Some(pytext::py_strip(rest).to_string()),
            _ => None,
        })
        .collect();
    tiers.len() == 3 && tiers == ["low", "medium", "high"]
}

fn reject_duplicate_metadata(header_area: &str, allow_duplicate_tier: bool) -> Result<(), String> {
    let mut seen: Vec<(&'static str, usize)> = Vec::new();
    for line in header_area.split('\n') {
        let Some((prefix, _)) = header_prefix_key(line) else {
            continue;
        };
        if prefix == "Effort:" || (allow_duplicate_tier && prefix == "Tier:") {
            continue;
        }
        match seen.iter_mut().find(|(name, _)| *name == prefix) {
            Some((_, count)) => *count += 1,
            None => seen.push((prefix, 1)),
        }
    }
    for (prefix, count) in seen {
        if count > 1 {
            return Err(format!(
                "duplicate metadata header {} in packet",
                prefix.trim_end_matches(':')
            ));
        }
    }
    Ok(())
}

fn render_prior_findings_section(
    gate: &str,
    delta_from: &str,
    document: &Value,
) -> Result<String, String> {
    let base = match document.get("structured_output") {
        Some(inner) if inner.is_object() => inner,
        _ => document,
    };
    if !base.is_object() {
        return Err("prior gate output is not a JSON object".to_string());
    }
    let findings = match base.get("findings") {
        Some(Value::Array(items)) => items.clone(),
        None => Vec::new(),
        Some(_) => return Err("prior gate output findings is not an array".to_string()),
    };
    let mut out = format!("## Prior findings ({gate} at {delta_from})\n");
    if findings.is_empty() {
        out.push_str("- none\n");
    } else {
        for finding in &findings {
            out.push_str("- ");
            out.push_str(&pyjson::dumps(
                finding,
                &DumpOpts {
                    sort_keys: true,
                    ..DumpOpts::default()
                },
            ));
            out.push('\n');
        }
    }
    Ok(out)
}

fn verified_delta_reference(
    evid: &Path,
    gate: &str,
    delta_from: &str,
    base_sha: &str,
    tier: &str,
    ui: bool,
) -> Result<String, String> {
    if !is_hex40(delta_from) {
        return Err(format!(
            "delta_from must be a 40-character lowercase hex commit: {delta_from}"
        ));
    }
    let state = load_gate_state(evid, gate);
    let Some(tier_rank) = rank(tier) else {
        return Err(format!("unrecognized tier for delta reference: {tier}"));
    };
    let matched = state
        .rows
        .get(state.plan_start..)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|row| {
            row.get("gate").and_then(Value::as_str) == Some(gate)
                && row.get("status").and_then(Value::as_str) == Some("ok")
                && row.get("key").and_then(Value::as_str) == Some(delta_from)
                && row.get("head_sha").and_then(Value::as_str) == Some(delta_from)
                && row.get("base_sha").and_then(Value::as_str) == Some(base_sha)
                && row
                    .get("tier")
                    .and_then(Value::as_str)
                    .and_then(rank)
                    .is_some_and(|prior| prior >= tier_rank)
                && (!ui || row.get("ui").and_then(Value::as_bool).unwrap_or(false))
                && row.get("provenance_mode").and_then(Value::as_str) == Some("t3-verified")
        });
    let Some(row) = matched else {
        return Err(format!(
            "no verified ok {gate} row for delta_from {delta_from}"
        ));
    };
    let expected = row.get("file_sha256").and_then(Value::as_str).unwrap_or("");
    if expected.is_empty() {
        return Err(format!("delta row {gate} {delta_from} has no file_sha256"));
    }
    let path = evid.join(format!("{gate}-{delta_from}.json"));
    if !file_regular_non_symlink(&path) {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let bytes =
        fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let actual = crate::task_protocol::sha256_hex(&bytes);
    if actual != expected {
        return Err(format!("{} does not match file_sha256", path.display()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let document = pytext::loads_message(&text)
        .map_err(|problem| format!("invalid prior gate output {}: {problem}", path.display()))?;
    render_prior_findings_section(gate, delta_from, &document)
}

const PRIOR_FINDINGS_PREFIX: &str = "## Prior findings (";
const SECURITY_OMITTED_HEADER: &str = "## Omitted non-security files";
const ALL_OMITTED_BODY: &str = "(all changed files omitted by the security filter)\n";

#[derive(Debug, Clone)]
struct RawEntry {
    old_mode: String,
    new_mode: String,
    new_oid: String,
    path: String,
}

fn parse_raw_entries(bytes: &[u8]) -> Result<Vec<RawEntry>, String> {
    let mut parts = bytes.split(|byte| *byte == 0);
    let mut entries = Vec::new();
    loop {
        let header = match parts.next() {
            Some(header) if !header.is_empty() => header,
            Some(_) => continue,
            None => break,
        };
        let path = parts
            .next()
            .ok_or_else(|| "malformed git raw diff".to_string())?;
        let path = std::str::from_utf8(path)
            .map_err(|_| "security diff contains a non-UTF-8 path".to_string())?;
        let header_text = std::str::from_utf8(header)
            .map_err(|_| "security diff contains a malformed raw header".to_string())?;
        let rest = header_text
            .strip_prefix(':')
            .ok_or_else(|| "malformed git raw diff".to_string())?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() < 5 {
            return Err("malformed git raw diff".to_string());
        }
        entries.push(RawEntry {
            old_mode: fields[0].to_string(),
            new_mode: fields[1].to_string(),
            new_oid: fields[3].to_string(),
            path: path.to_string(),
        });
    }
    Ok(entries)
}

fn is_security_omittable(path: &str, old_mode: &str, new_mode: &str) -> bool {
    if crate::implement::is_agent_config(path) {
        return false;
    }
    let lower: String = path.chars().map(pytext::ignore_case).collect();
    if lower.starts_with(".github/") || lower.contains("/.github/") {
        return false;
    }
    if !matches!(old_mode, "000000" | "100644") || !matches!(new_mode, "000000" | "100644") {
        return false;
    }
    if path.contains('\n') || path.contains('\r') {
        return false;
    }
    let name: String = pytext::basename(Path::new(path))
        .chars()
        .map(pytext::ignore_case)
        .collect();
    const LOCKS: [&str; 6] = [
        "package-lock.json",
        "bun.lock",
        "bun.lockb",
        "pnpm-lock.yaml",
        "yarn.lock",
        "cargo.lock",
    ];
    name.ends_with(".snap")
        || LOCKS.contains(&name.as_str())
        || name.ends_with(".css")
        || name.ends_with(".md")
}

fn per_file_diff_sha(top: &str, from: &str, path: &str) -> Result<String, String> {
    let output = Command::new("git")
        .args([
            "-C",
            top,
            "--literal-pathspecs",
            "diff",
            "--no-color",
            "--full-index",
            "--no-renames",
            from,
            "HEAD",
            "--",
        ])
        .arg(path)
        .output()
        .map_err(|error| format!("cannot diff {path}: {error}"))?;
    if !output.status.success() {
        return Err(format!("cannot diff {path}"));
    }
    Ok(crate::task_protocol::sha256_hex(&output.stdout))
}

struct SecurityParts {
    body: String,
    omitted: Option<String>,
}

fn security_packet_parts(from: &str, ctx: &str) -> Result<SecurityParts, String> {
    let top = git_trim(&["rev-parse", "--show-toplevel"])
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "cannot resolve the repository toplevel".to_string())?;
    let raw = git_output_bytes(&[
        "-C",
        &top,
        "-c",
        "core.quotePath=false",
        "diff",
        "--no-renames",
        "--raw",
        "--abbrev=40",
        "-z",
        from,
        "HEAD",
        "--",
    ])
    .ok_or_else(|| "cannot enumerate the security diff".to_string())?;
    let entries = parse_raw_entries(&raw)?;
    if entries.is_empty() {
        return Err("empty diff against the base ref".to_string());
    }
    let mut included: Vec<String> = Vec::new();
    let mut omitted_lines: Vec<String> = Vec::new();
    for entry in &entries {
        if is_security_omittable(&entry.path, &entry.old_mode, &entry.new_mode) {
            let sha = per_file_diff_sha(&top, from, &entry.path)?;
            omitted_lines.push(format!(
                "- {} blob={} diff_sha256={}",
                entry.path, entry.new_oid, sha
            ));
        } else {
            included.push(entry.path.clone());
        }
    }
    let body = if included.is_empty() {
        ALL_OMITTED_BODY.to_string()
    } else {
        let mut combined = String::new();
        for chunk in included.chunks(200) {
            let mut command = Command::new("git");
            command.args([
                "-C",
                &top,
                "--literal-pathspecs",
                "diff",
                &format!("-U{ctx}"),
                "--no-color",
                "--no-renames",
                from,
                "HEAD",
                "--",
            ]);
            for path in chunk {
                command.arg(path);
            }
            let output = command
                .output()
                .map_err(|error| format!("cannot diff included security files: {error}"))?;
            if !output.status.success() {
                return Err("cannot diff included security files".to_string());
            }
            combined.push_str(&String::from_utf8_lossy(&output.stdout));
        }
        if combined.is_empty() {
            return Err("empty included security diff".to_string());
        }
        combined
    };
    let omitted = if omitted_lines.is_empty() {
        None
    } else {
        Some(format!(
            "{SECURITY_OMITTED_HEADER}\n{}\n",
            omitted_lines.join("\n")
        ))
    };
    Ok(SecurityParts { body, omitted })
}

fn review_packet_body(from: &str, ctx: &str) -> Result<String, String> {
    let bytes = git_output_bytes(&[
        "diff",
        &format!("-U{ctx}"),
        "--no-color",
        from,
        "HEAD",
        "--",
    ])
    .ok_or_else(|| "cannot diff the repository".to_string())?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if pytext::py_strip(&text).is_empty() {
        return Err("empty diff against the base ref".to_string());
    }
    Ok(text)
}

fn expect_section_after(tail: &str, expected_trimmed: &str, what: &str) -> Result<usize, String> {
    if expected_trimmed.is_empty() {
        return Err(format!("missing {what}"));
    }
    let mut skipped = 0usize;
    while skipped < tail.len() {
        let line_end = tail[skipped..]
            .find('\n')
            .map_or(tail.len(), |index| skipped + index);
        if !pytext::py_strip(&tail[skipped..line_end]).is_empty() {
            break;
        }
        skipped = if line_end < tail.len() {
            line_end + 1
        } else {
            tail.len()
        };
    }
    let rest = &tail[skipped..];
    if !rest.starts_with(expected_trimmed) {
        return Err(format!("packet {what} does not match the verified section"));
    }
    let after = &rest[expected_trimmed.len()..];
    if !(after.is_empty() || after.starts_with('\n')) {
        return Err(format!("packet {what} does not match the verified section"));
    }
    let after = after.trim_start_matches('\n');
    if !(after.is_empty() || after.starts_with("## ")) {
        return Err(format!("packet has unexpected content after {what}"));
    }
    Ok(skipped + expected_trimmed.len())
}

struct PacketVerify<'a> {
    raw: &'a str,
    source: &'a Path,
    packet: &'a Path,
    gate: &'a str,
    tier: &'a str,
    ui: bool,
    key: &'a str,
    base_hint: &'a str,
    head_hint: &'a str,
    evid: Option<&'a Path>,
    diff_sha: Option<&'a str>,
}

fn outside_body_any(
    text: &str,
    span: Option<(usize, usize)>,
    matches: impl Fn(&str) -> bool,
) -> bool {
    match span {
        Some((start, end)) => [&text[..start], &text[end..]]
            .iter()
            .any(|area| area.split('\n').any(&matches)),
        None => text.split('\n').any(&matches),
    }
}

fn verify_and_locate_packet_body(verify: PacketVerify<'_>) -> Result<LocatedPacket, String> {
    let PacketVerify {
        raw: packet_raw,
        source,
        packet,
        gate,
        tier,
        ui,
        key,
        base_hint,
        head_hint,
        evid: evid_arg,
        diff_sha: diff_sha_hint,
    } = verify;
    let text = packet_raw.replace("\r\n", "\n").replace('\r', "\n");
    let entries = leading_header_entries(&text);
    let header = |name: &str| -> Option<&str> {
        entries
            .iter()
            .find(|(prefix, _)| *prefix == name)
            .map(|(_, value)| value.as_str())
    };
    let has_git_header = entries
        .iter()
        .any(|(prefix, _)| matches!(*prefix, "diff_sha256:" | "diff_context:" | "delta_from:"));
    let header_base = header("base:").unwrap_or("").to_string();
    let header_head = header("head:").unwrap_or("").to_string();
    let header_base_ref = header("base_ref:").unwrap_or("").to_string();
    let is_git_gate = (gate == "review" || gate == "security")
        && (!header_base.is_empty() || !base_hint.is_empty());
    if !is_git_gate && has_git_header {
        return Err("git diff metadata headers are not valid for this packet".to_string());
    }
    let has_context = header("diff_context:").is_some();
    let has_delta = header("delta_from:").is_some();
    if is_git_gate && (has_context || has_delta) {
        if !strict_header_binding(&text, gate, tier, ui) {
            return Err("packet metadata headers do not bind the gate".to_string());
        }
        let ctx = header("diff_context:")
            .ok_or_else(|| "new-format packet is missing diff_context".to_string())?;
        if !matches!(ctx, "8" | "3") {
            return Err(format!("invalid diff_context in packet: {ctx}"));
        }
        let diff_sha_header = header("diff_sha256:")
            .ok_or_else(|| "new-format packet is missing diff_sha256".to_string())?;
        if !is_hex40(&header_base) || !is_hex40(&header_head) {
            return Err("packet base or head is not a 40-character hex commit".to_string());
        }
        if (!base_hint.is_empty() && !is_hex40(base_hint))
            || (!head_hint.is_empty() && !is_hex40(head_hint))
        {
            return Err("packet base or head hint is not a 40-character hex commit".to_string());
        }
        if !valid_base_ref(&header_base_ref) {
            return Err(format!("invalid base_ref in packet: {header_base_ref}"));
        }
        let live_head = git_trim(&["rev-parse", "HEAD"])
            .filter(|value| is_hex40(value))
            .ok_or_else(|| "cannot resolve the live HEAD".to_string())?;
        if header_head != live_head {
            return Err("packet head does not match the live HEAD".to_string());
        }
        if header("key:").unwrap_or("") != live_head || (!key.is_empty() && key != live_head) {
            return Err("packet key does not match the live HEAD".to_string());
        }
        if !head_hint.is_empty() && head_hint != live_head {
            return Err("packet head does not match the live HEAD".to_string());
        }
        let live_mb = git_trim(&["merge-base", &header_base_ref, "HEAD"])
            .filter(|value| is_hex40(value))
            .ok_or_else(|| "cannot resolve the merge-base".to_string())?;
        if header_base != live_mb || (!base_hint.is_empty() && base_hint != live_mb) {
            return Err("packet base does not match the live merge-base".to_string());
        }
        let full_bytes = git_output_bytes(&[
            "diff",
            "--no-color",
            "--full-index",
            live_mb.as_str(),
            "HEAD",
            "--",
        ])
        .ok_or_else(|| "cannot hash the live diff".to_string())?;
        if pytext::py_strip(&String::from_utf8_lossy(&full_bytes)).is_empty() {
            return Err("empty diff against the base ref".to_string());
        }
        let live_sha = crate::task_protocol::sha256_hex(&full_bytes);
        if diff_sha_header != live_sha
            || diff_sha_hint
                .filter(|value| !value.is_empty())
                .is_some_and(|hint| hint != live_sha)
        {
            return Err("packet diff_sha256 does not match the live diff".to_string());
        }
        let delta_opt = header("delta_from:").map(str::to_string);
        let from = match &delta_opt {
            Some(delta) => {
                if !is_hex40(delta) {
                    return Err(format!("invalid delta_from in packet: {delta}"));
                }
                if delta == &live_head {
                    return Err("delta_from must precede HEAD".to_string());
                }
                if !git_is_ancestor(&live_mb, delta) || !git_is_ancestor(delta, &live_head) {
                    return Err(
                        "delta_from is not an ancestor of HEAD after the merge-base".to_string()
                    );
                }
                let delta_bytes =
                    git_output_bytes(&["diff", "--no-color", delta.as_str(), "HEAD", "--"])
                        .ok_or_else(|| "cannot diff from delta_from".to_string())?;
                if pytext::py_strip(&String::from_utf8_lossy(&delta_bytes)).is_empty() {
                    return Err("empty delta diff".to_string());
                }
                delta.clone()
            }
            None => live_mb.clone(),
        };
        let evid = evid_arg
            .map(Path::to_path_buf)
            .or_else(|| packet.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let prior_section = match &delta_opt {
            Some(delta) => Some(verified_delta_reference(
                &evid, gate, delta, &live_mb, tier, ui,
            )?),
            None => None,
        };
        let (expected_body, omitted_section) = if gate == "security" {
            let parts = security_packet_parts(&from, ctx)?;
            (parts.body, parts.omitted)
        } else {
            (review_packet_body(&from, ctx)?, None)
        };
        let expected_body = expected_body.replace("\r\n", "\n").replace('\r', "\n");
        let body_trim = pytext::py_strip(&expected_body);
        let Some((body_start, body_end)) = locate_body_span(&text, body_trim) else {
            return Err(SOURCE_NOT_LOCATED.to_string());
        };
        reject_duplicate_metadata(&text[..body_start], false)?;
        let header_end = header_block_end(&text);
        if header_end > body_start
            || body_end - body_start > body_trim.len()
            || !pytext::py_strip(&text[header_end..body_start]).is_empty()
        {
            return Err("packet has unexpected content before the source body".to_string());
        }
        let tail = &text[body_end..];
        let mut rest = tail;
        if let Some(section) = &prior_section {
            let expected = pytext::py_strip(section);
            let consumed = expect_section_after(rest, expected, "prior findings section")?;
            rest = &rest[consumed..];
            let count = tail
                .split('\n')
                .filter(|line| {
                    pytext::py_rstrip(strip_header_prefix(line)).starts_with(PRIOR_FINDINGS_PREFIX)
                })
                .count();
            if count != 1 {
                return Err("packet must hold exactly one prior findings section".to_string());
            }
        } else if tail.split('\n').any(|line| {
            pytext::py_rstrip(strip_header_prefix(line)).starts_with(PRIOR_FINDINGS_PREFIX)
        }) {
            return Err("packet has an unexpected prior findings section".to_string());
        }
        if gate == "security" {
            let header_count = tail
                .split('\n')
                .filter(|line| {
                    pytext::py_rstrip(strip_header_prefix(line)) == SECURITY_OMITTED_HEADER
                })
                .count();
            match &omitted_section {
                Some(section) => {
                    if header_count != 1 {
                        return Err(
                            "packet must hold exactly one omitted non-security files section"
                                .to_string(),
                        );
                    }
                    expect_section_after(
                        rest,
                        pytext::py_strip(section),
                        "omitted non-security files section",
                    )?;
                }
                None => {
                    if header_count != 0 {
                        return Err(
                            "packet has an unexpected omitted non-security files section"
                                .to_string(),
                        );
                    }
                }
            }
        } else if tail
            .split('\n')
            .any(|line| pytext::py_rstrip(strip_header_prefix(line)) == SECURITY_OMITTED_HEADER)
        {
            return Err("security omission section is allowed on security only".to_string());
        }
        return Ok(LocatedPacket { text, body_start });
    }
    let source_present = !source.as_os_str().is_empty();
    let body = if source_present {
        let Some(raw) = pytext::read_text(source) else {
            return Err("cannot read packet or source for Effort header check".to_string());
        };
        Some(pytext::py_strip(&raw.replace("\r\n", "\n").replace('\r', "\n")).to_string())
    } else {
        None
    };
    let span = match &body {
        Some(body) if !body.is_empty() => locate_body_span(&text, body),
        _ => None,
    };
    if source_present && span.is_none() {
        return Err(SOURCE_NOT_LOCATED.to_string());
    }
    let body_start = span.map(|(start, _)| start).unwrap_or(text.len());
    let header_area = if span.is_some() {
        &text[..body_start]
    } else {
        &text[..header_block_end(&text)]
    };
    reject_duplicate_metadata(header_area, legacy_tier_list(header_area))?;
    if header_area.split('\n').any(|line| {
        matches!(
            header_prefix_key(line),
            Some(("diff_sha256:" | "diff_context:" | "delta_from:", _))
        )
    }) {
        return Err(if is_git_gate {
            "git diff metadata headers require a contiguous new-format git packet".to_string()
        } else {
            "git diff metadata headers are not valid for this packet".to_string()
        });
    }
    let omitted_outside_body = outside_body_any(&text, span, |line| {
        pytext::py_rstrip(strip_header_prefix(line)) == SECURITY_OMITTED_HEADER
    });
    if omitted_outside_body {
        return Err(if is_git_gate {
            "security omission section requires a new-format git packet".to_string()
        } else {
            "security omission section is not valid for this packet".to_string()
        });
    }
    let prior_outside_body = outside_body_any(&text, span, |line| {
        pytext::py_rstrip(strip_header_prefix(line)).starts_with(PRIOR_FINDINGS_PREFIX)
    });
    if prior_outside_body {
        return Err(if is_git_gate {
            "prior findings section requires a new-format delta git packet".to_string()
        } else {
            "prior findings section is not valid for this packet".to_string()
        });
    }
    Ok(LocatedPacket { text, body_start })
}

fn verify_check_packet_effort(
    packet: &Path,
    source: &Path,
    evid: Option<&Path>,
    diff_sha: Option<&str>,
    binding: &PacketBinding,
    expected: &[String],
    triggers: &[String],
) -> Result<(), String> {
    let Some(raw) = pytext::read_text(packet) else {
        return Err("cannot read packet or source for Effort header check".to_string());
    };
    let located = verify_and_locate_packet_body(PacketVerify {
        raw: &raw,
        source,
        packet,
        gate: binding.gate,
        tier: binding.tier,
        ui: binding.ui,
        key: binding.key,
        base_hint: binding.base_hint,
        head_hint: binding.head_hint,
        evid,
        diff_sha,
    })?;
    check_packet_effort_at(
        &located,
        !source.as_os_str().is_empty(),
        binding,
        expected,
        triggers,
    )
}

fn load_gate_schema(skill_dir: &Path, gate: &str) -> Result<Value, String> {
    let schema_name = if gate == "plan" {
        "plan-schema.json"
    } else {
        "review-schema.json"
    };
    let schema_path = skill_dir.join(schema_name);
    let meta = fs::symlink_metadata(&schema_path)
        .map_err(|error| pytext::os_error(&error, &schema_path))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file", schema_path.display()));
    }
    if meta.len() > 256 * 1024 {
        return Err(format!(
            "{} is larger than 262144 bytes",
            schema_path.display()
        ));
    }
    let bytes = fs::read(&schema_path).map_err(|error| pytext::os_error(&error, &schema_path))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| format!("{} is not valid UTF-8", schema_path.display()))?;
    let schema = pytext::loads_message(text)?;
    if !schema.is_object() {
        return Err(format!("{} must be a JSON object", schema_path.display()));
    }
    Ok(schema)
}

fn dispatch_args_cli(skill_dir: &Path, argv: &[String]) -> u8 {
    macro_rules! die {
        ($($arg:tt)*) => {{
            eprintln!("gate dispatch-args: {}", format!($($arg)*));
            return 2;
        }};
    }
    let mut evid = String::new();
    let mut gate = String::new();
    let mut tier = String::new();
    let mut key = String::new();
    let mut high_effort = String::new();
    let mut ui = false;
    let mut ignore_cooldowns = false;
    let mut parent_instance = String::new();
    let mut slot: Option<usize> = None;
    let mut caps_file = String::new();
    let mut index = 0usize;
    while index < argv.len() {
        let argument = argv[index].clone();
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (argument.clone(), None),
        };
        let value = |index: &mut usize| take_nonempty_value(argv, index, &name, &inline);
        match name.as_str() {
            "--evid" => {
                evid = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                }
            }
            "--gate" => {
                gate = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                }
            }
            "--tier" => {
                tier = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                }
            }
            "--key" => {
                key = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                }
            }
            "--high-effort" => {
                let tag = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                };
                if !high_effort.is_empty() {
                    high_effort.push(',');
                }
                high_effort.push_str(&tag);
            }
            "--ui" => {
                if inline.is_some() {
                    die!("--ui does not take a value");
                }
                ui = true;
            }
            "--ignore-cooldowns" => {
                if inline.is_some() {
                    die!("--ignore-cooldowns does not take a value");
                }
                ignore_cooldowns = true;
            }
            "--parent-instance" => {
                parent_instance = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                }
            }
            "--slot" => {
                let raw = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                };
                slot = Some(match raw.parse::<usize>() {
                    Ok(value) => value,
                    Err(_) => die!("invalid --slot: {raw}"),
                });
            }
            "--caps-file" => {
                caps_file = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => die!("{problem}"),
                }
            }
            other => die!("unrecognized argument: {other}"),
        }
        index += 1;
    }
    if evid.is_empty() {
        evid = std::env::var("EVID").unwrap_or_default();
    }
    if evid.is_empty() || !Path::new(&evid).is_dir() {
        die!("EVID must name an existing directory");
    }
    if !matches!(gate.as_str(), "plan" | "review" | "security" | "epoch") {
        die!("bad gate: {gate}");
    }
    if !matches!(tier.as_str(), "low" | "medium" | "high") {
        die!("bad tier: {tier}");
    }
    if ui && !matches!(gate.as_str(), "plan" | "review") {
        die!("--ui is valid on plan and review only");
    }
    if gate == "security" && tier != "high" {
        die!("security gate requires tier high");
    }
    if (gate == "security" || gate == "epoch") && tier == "low" {
        die!("low tier is not valid with {gate}");
    }
    let rcfg = match routing::load(skill_dir) {
        Ok(config) => config,
        Err(problem) => die!("invalid routing.json: {problem}"),
    };
    let mut triggers = match routing::parse_triggers(&gate, &high_effort) {
        Ok(tags) => tags,
        Err(problem) => die!("invalid --high-effort tags: {problem}"),
    };
    let evid_path = PathBuf::from(&evid);
    let state = load_gate_state(&evid_path, &gate);
    if state.reactive && !triggers.iter().any(|tag| tag == "reactive-round") {
        triggers.push("reactive-round".to_string());
    }
    if key.is_empty() {
        key = match gate.as_str() {
            "plan" | "epoch" => {
                let name = if gate == "plan" {
                    "facts.md"
                } else {
                    "epoch.md"
                };
                let path = evid_path.join(name);
                match fs::read(&path) {
                    Ok(bytes) if !bytes.is_empty() => crate::task_protocol::sha256_hex(&bytes),
                    _ => die!("cannot hash {} for --key", path.display()),
                }
            }
            _ => {
                let packet = evid_path.join(format!("packet-{gate}.md"));
                let from_packet = pytext::read_text(&packet).and_then(|text| {
                    let text = text.replace("\r\n", "\n").replace('\r', "\n");
                    leading_header_entries(&text)
                        .into_iter()
                        .find(|(prefix, _)| *prefix == "key:")
                        .map(|(_, value)| value)
                        .filter(|value| !value.is_empty())
                });
                match from_packet {
                    Some(value) => value,
                    None => match git_trim(&["rev-parse", "HEAD"]) {
                        Some(value) if !value.is_empty() => value,
                        _ => die!("cannot resolve --key for {gate}"),
                    },
                }
            }
        };
    }
    let caps = if !caps_file.is_empty() {
        let path = Path::new(&caps_file);
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    die!("caps file is a symlink");
                }
                if !meta.file_type().is_file() {
                    die!("caps file is not a regular file");
                }
                if meta.len() > 4 * 1024 * 1024 {
                    die!("caps file is larger than 4194304 bytes");
                }
            }
            Err(error) => die!("cannot read caps file: {error}"),
        }
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => die!("cannot read caps file: {error}"),
        };
        let text = String::from_utf8_lossy(&bytes);
        match pytext::loads(&text) {
            Some(value) => value,
            None => die!("caps file is not valid JSON"),
        }
    } else {
        match t3("orchestrator_capabilities", &Value::Object(Map::new())) {
            Some(value) => value,
            None => die!("orchestrator_capabilities unavailable"),
        }
    };
    if !caps.get("providers").is_some_and(Value::is_array) {
        die!("capabilities are malformed: missing providers");
    }
    let contracts = match routing::gate_contracts(&rcfg, &gate, ui) {
        Ok(contracts) => contracts,
        Err(problem) => die!("{problem}"),
    };
    let schema = match load_gate_schema(skill_dir, &gate) {
        Ok(schema) => schema,
        Err(problem) => die!("gate schema unavailable: {problem}"),
    };
    let tried = usage_limit_tried(&state.rows, state.last_ok, &gate, &key);
    let ignore_cd = crate::cooldown::is_ignored(ignore_cooldowns);
    let mut cooled: Vec<String> = Vec::new();
    let use_count = |model: &str, instance: &str| -> usize {
        state
            .rows
            .iter()
            .filter(|row| {
                row.get("model").and_then(Value::as_str) == Some(model)
                    && row.get("account").and_then(Value::as_str) == Some(instance)
            })
            .count()
    };
    let effective_parent = (!parent_instance.is_empty()).then_some(parent_instance.as_str());
    let balance_parent = effective_parent.or_else(|| {
        caps.get("inheritedProviderInstanceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
    });
    let pinned_idx = pinned_tier(&contracts, &caps, &state.rows, effective_parent, None);
    let slot_value = slot.unwrap_or(0);
    let mut selected: Option<(usize, routing::Contract, String)> = None;
    for (idx, contract) in contracts.iter().enumerate().skip(pinned_idx) {
        let live = live_instances(&caps, &contract.driver_kind, &contract.model);
        if live.is_empty() {
            continue;
        }
        let mut available: Vec<(usize, String)> = Vec::new();
        for (original, instance) in live.into_iter().enumerate() {
            if tried.iter().any(|(model, account)| {
                model.as_deref() == Some(contract.model.as_str())
                    && account.as_deref() == Some(instance.as_str())
            }) {
                continue;
            }
            if !ignore_cd {
                let cd_key =
                    crate::cooldown::gate_key(&contract.driver_kind, &contract.model, &instance);
                match crate::cooldown::check(&cd_key, false) {
                    Ok(Some(entry)) => {
                        cooled.push(format!("{cd_key} reset_at={}", entry.reset_at));
                        continue;
                    }
                    Ok(None) => {}
                    Err(problem) => die!("{problem}"),
                }
            }
            available.push((original, instance));
        }
        if available.is_empty() {
            continue;
        }
        available.sort_by_key(|(original, instance)| {
            let is_parent = if balance_parent == Some(instance.as_str()) {
                1u8
            } else {
                0u8
            };
            (is_parent, use_count(&contract.model, instance), *original)
        });
        let chosen = available[slot_value % available.len()].1.clone();
        selected = Some((idx, contract.clone(), chosen));
        break;
    }
    let Some((idx, contract, instance)) = selected else {
        if cooled.is_empty() {
            eprintln!("gate dispatch-args: every live instance is exhausted for {gate}");
        } else {
            eprintln!(
                "gate dispatch-args: every live instance is exhausted for {gate} ({})",
                cooled.join(", ")
            );
        }
        return 3;
    };
    let effort = match routing::effort_for(
        &rcfg,
        &gate,
        &tier,
        !triggers.is_empty(),
        ui,
        Some(&contract.route),
    ) {
        Ok(effort) => effort,
        Err(problem) => die!("{problem}"),
    };
    let mut options = Map::new();
    options.insert(contract.option_key.clone(), Value::String(effort.clone()));
    let mut target = Map::new();
    target.insert("providerInstanceId".into(), Value::String(instance.clone()));
    target.insert("model".into(), Value::String(contract.model.clone()));
    target.insert("options".into(), Value::Object(options));
    let mut out = Map::new();
    out.insert("target".into(), Value::Object(target));
    out.insert("route".into(), Value::String(contract.route.clone()));
    out.insert(
        "driver_kind".into(),
        Value::String(contract.driver_kind.clone()),
    );
    out.insert("effort".into(), Value::String(effort));
    out.insert(
        "effort_triggers".into(),
        Value::Array(
            triggers
                .iter()
                .map(|tag| Value::String(tag.clone()))
                .collect(),
        ),
    );
    out.insert("fallback".into(), Value::Bool(idx > 0));
    out.insert("outputSchema".into(), schema);
    println!(
        "{}",
        pyjson::dumps(&Value::Object(out), &DumpOpts::default())
    );
    0
}

fn build_packet_cli(skill_dir: &Path, argv: &[String]) -> u8 {
    macro_rules! fail {
        ($($arg:tt)*) => {{
            eprintln!("build-packet: {}", format!($($arg)*));
            return 2;
        }};
    }
    let mut gate = String::new();
    let mut tier = String::new();
    let mut evid = String::new();
    let mut high_effort = String::new();
    let mut ui = false;
    let mut base = String::new();
    let mut diff = String::new();
    let mut delta = false;
    let mut delta_from = String::new();
    let mut index = 0usize;
    while index < argv.len() {
        let argument = argv[index].clone();
        if !argument.starts_with('-') {
            if gate.is_empty() {
                gate = argument;
            } else if tier.is_empty() {
                tier = argument;
            } else {
                fail!("unrecognized argument: {argument}");
            }
            index += 1;
            continue;
        }
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (argument.clone(), None),
        };
        let value = |index: &mut usize| take_nonempty_value(argv, index, &name, &inline);
        match name.as_str() {
            "--evid" => {
                evid = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => fail!("{problem}"),
                }
            }
            "--high-effort" => {
                let tag = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => fail!("{problem}"),
                };
                if !high_effort.is_empty() {
                    high_effort.push(',');
                }
                high_effort.push_str(&tag);
            }
            "--ui" => {
                if inline.is_some() {
                    fail!("--ui does not take a value");
                }
                ui = true;
            }
            "--base" => {
                base = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => fail!("{problem}"),
                }
            }
            "--diff" => {
                diff = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => fail!("{problem}"),
                }
            }
            "--delta" => {
                if inline.is_some() {
                    fail!("--delta does not take a value");
                }
                delta = true;
            }
            "--delta-from" => {
                delta_from = match value(&mut index) {
                    Ok(item) => item,
                    Err(problem) => fail!("{problem}"),
                }
            }
            other => fail!("unknown argument: {other}"),
        }
        index += 1;
    }
    if evid.is_empty() {
        evid = std::env::var("EVID").unwrap_or_default();
    }
    if evid.is_empty() || !Path::new(&evid).is_dir() {
        fail!("EVID must name an existing directory");
    }
    if gate.is_empty() || tier.is_empty() {
        fail!("usage: build-packet <gate> <tier> [options]");
    }
    if !matches!(gate.as_str(), "plan" | "review" | "security" | "epoch") {
        fail!("bad gate: {gate}");
    }
    if !matches!(tier.as_str(), "low" | "medium" | "high") {
        fail!("bad tier: {tier}");
    }
    if ui && !matches!(gate.as_str(), "plan" | "review") {
        fail!("--ui is valid on plan and review only");
    }
    if gate == "security" && tier != "high" {
        fail!("security gate requires tier high");
    }
    if (gate == "security" || gate == "epoch") && tier == "low" {
        fail!("low tier is not valid with {gate}");
    }
    if delta && !delta_from.is_empty() {
        fail!("--delta and --delta-from are mutually exclusive");
    }
    if delta || !delta_from.is_empty() {
        if !matches!(gate.as_str(), "review" | "security") {
            fail!("--delta and --delta-from are valid on review and security only");
        }
        if !diff.is_empty() {
            fail!("--delta requires git mode; no --diff");
        }
    }
    if matches!(gate.as_str(), "plan" | "epoch") && (!diff.is_empty() || !base.is_empty()) {
        fail!("{gate} reads EVID/facts.md or EVID/epoch.md; no --diff or --base");
    }
    let evid_path = PathBuf::from(&evid);
    let effort_hdr =
        match packet_effort_value(skill_dir, &evid_path, &gate, &tier, ui, &high_effort) {
            Ok(header) => header,
            Err(problem) => fail!("{problem}"),
        };
    let repo = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .output()
        .is_ok_and(|output| output.status.success());
    let top = if repo {
        git_trim(&["rev-parse", "--show-toplevel"]).unwrap_or_default()
    } else {
        String::new()
    };
    if repo && (matches!(gate.as_str(), "plan" | "epoch") || diff.is_empty()) {
        let status = match git_output_bytes(&["status", "--porcelain", "--untracked-files=all"]) {
            Some(bytes) => bytes,
            None => fail!("cannot check git status"),
        };
        if !pytext::py_strip(&String::from_utf8_lossy(&status)).is_empty() {
            fail!("worktree is dirty or has untracked files; a gate must run on a clean tree");
        }
    }
    let mut body = String::new();
    let key: String;
    let mut head = String::new();
    let mut base_ref = String::new();
    let mut mb = String::new();
    let mut full_sha = String::new();
    let mut delta_used: Option<String> = None;
    let mut prior_section: Option<String> = None;
    let mut git_diff_mode = false;
    if matches!(gate.as_str(), "plan" | "epoch") {
        let name = if gate == "plan" {
            "facts.md"
        } else {
            "epoch.md"
        };
        let path = evid_path.join(name);
        let bytes = match fs::read(&path) {
            Ok(bytes) if !bytes.is_empty() => bytes,
            _ => fail!("missing {}", path.display()),
        };
        body = String::from_utf8_lossy(&bytes).into_owned();
        key = crate::task_protocol::sha256_hex(&bytes);
        if repo {
            head = match git_trim(&["rev-parse", "HEAD"]) {
                Some(value) if !value.is_empty() => value,
                _ => fail!("cannot resolve HEAD"),
            };
        }
    } else if !diff.is_empty() {
        let bytes = match fs::read(Path::new(&diff)) {
            Ok(bytes) if !bytes.is_empty() => bytes,
            _ => fail!("missing diff file: {diff}"),
        };
        body = String::from_utf8_lossy(&bytes).into_owned();
        key = crate::task_protocol::sha256_hex(&bytes);
        if repo {
            head = match git_trim(&["rev-parse", "HEAD"]) {
                Some(value) if !value.is_empty() => value,
                _ => fail!("cannot resolve HEAD"),
            };
        }
    } else {
        if !repo {
            fail!("review/security need a git worktree or --diff");
        }
        git_diff_mode = true;
        base_ref = if !base.is_empty() {
            base.clone()
        } else {
            git_trim(&["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"])
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "origin/main".to_string())
        };
        if !valid_base_ref(&base_ref) {
            fail!("--base must be an origin/<branch> ref: {base_ref}");
        }
        mb = match git_trim(&["merge-base", &base_ref, "HEAD"]) {
            Some(value) if !value.is_empty() => value,
            _ => fail!("no merge-base with {base_ref}"),
        };
        head = match git_trim(&["rev-parse", "HEAD"]) {
            Some(value) if !value.is_empty() => value,
            _ => fail!("cannot resolve HEAD"),
        };
        let full_bytes = match git_output_bytes(&[
            "diff",
            "--no-color",
            "--full-index",
            mb.as_str(),
            "HEAD",
            "--",
        ]) {
            Some(bytes) => bytes,
            None => fail!("cannot diff against {base_ref}"),
        };
        if pytext::py_strip(&String::from_utf8_lossy(&full_bytes)).is_empty() {
            fail!("empty diff against {base_ref}");
        }
        full_sha = crate::task_protocol::sha256_hex(&full_bytes);
        key = head.clone();
        if delta || !delta_from.is_empty() {
            let state = load_gate_state(&evid_path, &gate);
            let window = state.rows.get(state.plan_start..).unwrap_or_default();
            let tier_rank = rank(&tier).unwrap_or(0);
            let eligible = |row: &Value| -> bool {
                row.get("tier")
                    .and_then(Value::as_str)
                    .and_then(rank)
                    .is_some_and(|prior| prior >= tier_rank)
                    && (!ui || row.get("ui").and_then(Value::as_bool).unwrap_or(false))
                    && row.get("provenance_mode").and_then(Value::as_str) == Some("t3-verified")
            };
            let selected = if delta {
                window
                    .iter()
                    .rev()
                    .find(|row| {
                        eligible(row)
                            && row.get("gate").and_then(Value::as_str) == Some(gate.as_str())
                            && row.get("status").and_then(Value::as_str) == Some("ok")
                            && row.get("base_sha").and_then(Value::as_str) == Some(mb.as_str())
                            && row
                                .get("file_sha256")
                                .and_then(Value::as_str)
                                .is_some_and(|v| !v.is_empty())
                            && row.get("head_sha").and_then(Value::as_str)
                                == row.get("key").and_then(Value::as_str)
                            && row
                                .get("head_sha")
                                .and_then(Value::as_str)
                                .is_some_and(is_hex40)
                    })
                    .and_then(|row| {
                        row.get("head_sha")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
            } else {
                if !is_hex40(&delta_from) {
                    fail!("--delta-from must be a 40-character lowercase hex commit: {delta_from}");
                }
                window
                    .iter()
                    .rev()
                    .find(|row| {
                        eligible(row)
                            && row.get("gate").and_then(Value::as_str) == Some(gate.as_str())
                            && row.get("status").and_then(Value::as_str) == Some("ok")
                            && row.get("base_sha").and_then(Value::as_str) == Some(mb.as_str())
                            && row.get("key").and_then(Value::as_str) == Some(delta_from.as_str())
                            && row.get("head_sha").and_then(Value::as_str)
                                == Some(delta_from.as_str())
                            && row
                                .get("file_sha256")
                                .and_then(Value::as_str)
                                .is_some_and(|v| !v.is_empty())
                    })
                    .map(|_| delta_from.clone())
            };
            let Some(delta_sha) = selected else {
                fail!("no verified ok {gate} row for --delta");
            };
            if !is_hex40(&delta_sha) {
                fail!("delta_from must be a 40-character lowercase hex commit: {delta_sha}");
            }
            if delta_sha == head {
                fail!("delta_from equals HEAD: {delta_sha}");
            }
            if !git_is_ancestor(&mb, &delta_sha) || !git_is_ancestor(&delta_sha, &head) {
                fail!("delta_from {delta_sha} is not an ancestor of HEAD after the merge-base");
            }
            let delta_bytes =
                match git_output_bytes(&["diff", "--no-color", delta_sha.as_str(), "HEAD", "--"]) {
                    Some(bytes) => bytes,
                    None => fail!("cannot diff from delta_from {delta_sha}"),
                };
            if pytext::py_strip(&String::from_utf8_lossy(&delta_bytes)).is_empty() {
                fail!("empty delta diff from {delta_sha}");
            }
            prior_section =
                match verified_delta_reference(&evid_path, &gate, &delta_sha, &mb, &tier, ui) {
                    Ok(section) => Some(section),
                    Err(problem) => fail!("{problem}"),
                };
            delta_used = Some(delta_sha);
        }
    }
    let mut extras = String::new();
    if repo && diff.is_empty() && matches!(gate.as_str(), "review" | "security") {
        let review_path = Path::new(&top).join("REVIEW.md");
        if file_regular_non_symlink(&review_path)
            && let Ok(bytes) = fs::read(&review_path)
            && !bytes.is_empty()
        {
            extras.push_str("\n## REVIEW.md\n");
            extras.push_str(&String::from_utf8_lossy(&bytes));
        }
        if !base_ref.is_empty() {
            let result = crate::task_protocol::run_cmd(
                &["trail", "blast", "--no-owners", "--base", base_ref.as_str()],
                Some(Path::new(".")),
                Duration::from_secs(10),
                None,
                None,
            );
            if result.ok() && !result.stdout.is_empty() {
                extras.push_str("\n## Trail blast\n");
                let bytes = result.stdout.as_bytes();
                if bytes.len() > 8192 {
                    extras.push_str(&String::from_utf8_lossy(&bytes[..8192]));
                    extras.push_str("\n[truncated to 8192 bytes]\n");
                } else {
                    extras.push_str(&result.stdout);
                }
            }
        }
    }
    let headers = |ctx: Option<&str>| -> String {
        let mut out = format!("Gate: {gate}\nTier: {tier}\nEffort: {effort_hdr}\n");
        if ui {
            out.push_str("Scope: ui\n");
        }
        out.push_str(&format!("key: {key}\n"));
        if !head.is_empty() {
            out.push_str(&format!("head: {head}\n"));
        }
        if !base_ref.is_empty() {
            out.push_str(&format!("base_ref: {base_ref}\nbase: {mb}\n"));
        }
        if let Some(ctx) = ctx {
            out.push_str(&format!("diff_sha256: {full_sha}\ndiff_context: {ctx}\n"));
            if let Some(delta_sha) = &delta_used {
                out.push_str(&format!("delta_from: {delta_sha}\n"));
            }
        }
        out
    };
    let packet_text = if git_diff_mode {
        let assemble = |ctx: &str| -> Result<String, String> {
            let from = delta_used.as_deref().unwrap_or(&mb);
            let (diff_body, omitted) = if gate == "security" {
                let parts = security_packet_parts(from, ctx)?;
                (parts.body, parts.omitted)
            } else {
                (review_packet_body(from, ctx)?, None)
            };
            let mut out = headers(Some(ctx));
            out.push_str(&diff_body);
            if let Some(section) = &prior_section {
                out.push('\n');
                out.push_str(section);
            }
            if let Some(section) = &omitted {
                out.push('\n');
                out.push_str(section);
            }
            out.push_str(&extras);
            Ok(out)
        };
        let first = match assemble("8") {
            Ok(text) => text,
            Err(problem) => fail!("{problem}"),
        };
        if first.len() <= 122880 {
            first
        } else {
            let second = match assemble("3") {
                Ok(text) => text,
                Err(problem) => fail!("{problem}"),
            };
            if second.len() > 204800 {
                fail!(
                    "packet is {} bytes (max 204800); split the candidate",
                    second.len()
                );
            }
            second
        }
    } else {
        let mut text = headers(None);
        text.push_str(&body);
        if text.len() > 204800 {
            fail!(
                "packet is {} bytes (max 204800); split the candidate",
                text.len()
            );
        }
        text
    };
    let target = evid_path.join(format!("packet-{gate}.md"));
    if let Err(problem) = atomic_write_no_symlink(&target, packet_text.as_bytes()) {
        fail!("{problem}");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn check_packet_effort(
        packet: &Path,
        source: &Path,
        binding: &PacketBinding,
        expected: &[String],
        triggers: &[String],
    ) -> Result<(), String> {
        let Some(raw) = pytext::read_text(packet) else {
            return Err("cannot read packet or source for Effort header check".to_string());
        };
        let located = verify_and_locate_packet_body(PacketVerify {
            raw: &raw,
            source,
            packet,
            gate: binding.gate,
            tier: binding.tier,
            ui: binding.ui,
            key: binding.key,
            base_hint: "",
            head_hint: "",
            evid: None,
            diff_sha: None,
        })?;
        check_packet_effort_at(
            &located,
            !source.as_os_str().is_empty(),
            binding,
            expected,
            triggers,
        )
    }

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
        let temp = Temp::new("round2");
        write_rows(
            &temp.path,
            &[row("plan", "ok", "pass"), row("review", "ok", "fail")],
        );
        assert_eq!(
            packet_effort_value(&skill(), &temp.path, "review", "medium", false, ""),
            Ok("medium".to_string())
        );
        assert_eq!(
            packet_effort_value(
                &skill(),
                &temp.path,
                "review",
                "medium",
                false,
                "diff-large"
            ),
            Ok("high (diff-large)".to_string())
        );

        let temp = Temp::new("reactive");
        write_rows(
            &temp.path,
            &[
                row("plan", "ok", "pass"),
                row("review", "ok", "fail"),
                row("review", "ok", "pass"),
            ],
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
        json!({"gate": gate, "key": key, "status": status, "reason": reason, "model": model, "account": account})
    }

    fn v(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn replayed_child_thread_rejects_ok_and_usage_limit_rows_only() {
        let raw = [
            r#"{"session_id":"used-ok","gate":"plan","key":"k","status":"ok","reason":""}"#,
            r#"{"session_id":"used-limit","gate":"review","key":"other-key","status":"invalid","reason":"usage_limit"}"#,
            r#"{"session_id":"blocked-quota","gate":"plan","key":"k","status":"blocked","reason":"neon-model quota exhausted on every live instance"}"#,
            r#"{"session_id":"retry-invalid","gate":"plan","key":"k","status":"invalid","reason":"invalid output: bad"}"#,
            r#"{"session_id":"refused","gate":"plan","key":"k","status":"blocked","reason":"safety refusal"}"#,
        ];
        let rows: Vec<Value> = raw.into_iter().map(v).collect();
        assert_eq!(replayed_child_thread(&rows, "used-ok"), Some("ok"));
        let got = replayed_child_thread(&rows, "used-limit");
        assert_eq!(got, Some("usage_limit"));
        assert_eq!(
            replayed_child_thread(&rows, "blocked-quota"),
            Some("usage_limit")
        );
        assert_eq!(replayed_child_thread(&rows, "retry-invalid"), None);
        assert_eq!(replayed_child_thread(&rows, "refused"), None);
        assert_eq!(replayed_child_thread(&rows, "fresh"), None);
    }

    #[test]
    fn usage_limit_tried_filters_gate_key_window_status_and_reason() {
        let raw = [
            r#"{"gate":"plan","key":"k","status":"invalid","reason":"usage_limit","model":"neon-model","account":"neon-a0"}"#,
            r#"{"gate":"plan","key":"k","status":"ok","verdict":"pass"}"#,
            r#"{"gate":"plan","key":"k","status":"invalid","reason":"usage_limit","model":"neon-model","account":"neon-a1"}"#,
            r#"{"gate":"plan","key":"k","status":"invalid","reason":"invalid output: bad","model":"neon-model","account":"neon-a2"}"#,
            r#"{"gate":"plan","key":"k","status":"ok","reason":"usage_limit","model":"neon-model","account":"neon-a3"}"#,
            r#"{"gate":"plan","key":"other-key","status":"invalid","reason":"usage_limit","model":"neon-model","account":"neon-a4"}"#,
            r#"{"gate":"review","key":"k","status":"invalid","reason":"usage_limit","model":"neon-model","account":"neon-a5"}"#,
            r#"{"gate":"plan","key":"k","status":"invalid","reason":"usage_limit","model":"neon-model","account":"neon-a2"}"#,
        ];
        let rows: Vec<Value> = raw.into_iter().map(v).collect();
        let pair = |account: &str| (Some("neon-model".to_string()), Some(account.to_string()));
        let got = usage_limit_tried(&rows, 1, "plan", "k");
        assert_eq!(got, vec![pair("neon-a1"), pair("neon-a2")]);
        let got = usage_limit_tried(&rows, 2, "plan", "k");
        assert_eq!(got, vec![pair("neon-a2")]);
        assert!(usage_limit_tried(&rows, 2, "plan", "nope").is_empty());
        let got = usage_limit_tried(&rows, -1, "plan", "k");
        assert_eq!(got, vec![pair("neon-a0"), pair("neon-a1"), pair("neon-a2")]);
    }

    fn contract(spec: &str) -> routing::Contract {
        let f: Vec<&str> = spec.split(',').collect();
        routing::Contract {
            provider: f[0].into(),
            route: f[1].into(),
            model: f[2].into(),
            option_key: f[3].into(),
            driver_kind: f[4].into(),
        }
    }

    fn contracts() -> Vec<routing::Contract> {
        let raw = [
            "prov-neon,neon,neon-model,thought_level,antigravity",
            "prov-open,neon_opencode,opencode-model,variant,opencode",
        ];
        raw.into_iter().map(contract).collect()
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
        let tried_for = |accounts: &[&str]| -> Vec<(Option<String>, Option<String>)> {
            accounts
                .iter()
                .map(|a| (Some("neon-model".to_string()), Some((*a).to_string())))
                .collect()
        };
        let split = |s: &str| s.split(';').map(str::to_string).collect::<Vec<_>>();
        let untried = split("neon-model neon-a;neon-model neon-b;neon-model neon-c");
        let none: Vec<(Option<String>, Option<String>)> = Vec::new();
        assert_eq!(untried_earlier_tiers(&contracts, 1, live, &none), untried);
        let partial = tried_for(&["neon-a", "neon-b"]);
        let got = untried_earlier_tiers(&contracts, 1, live, &partial);
        assert_eq!(got, strings(&["neon-model neon-c"]));
        let exhausted = tried_for(&["neon-a", "neon-b", "neon-c"]);
        assert!(untried_earlier_tiers(&contracts, 1, live, &exhausted).is_empty());

        let limit = |a: &str| usage_row("plan", "k", "invalid", "usage_limit", "neon-model", a);
        let malformed = r#"{"gate":"plan","key":"k","status":"invalid","reason":"invalid output: bad json","model":"opencode-model","account":"opencode-a"}"#;
        let refusal = r#"{"gate":"plan","key":"k","status":"blocked","reason":"safety refusal","model":"neon-model","account":"neon-a"}"#;
        let mut rows = vec![limit("neon-a"), limit("neon-b"), limit("neon-c")];
        rows.push(v(malformed));
        let tried = usage_limit_tried(&rows, -1, "plan", "k");
        assert!(untried_earlier_tiers(&contracts, 1, live, &tried).is_empty());
        rows.push(v(refusal));
        let tried = usage_limit_tried(&rows, -1, "plan", "k");
        assert_eq!(tried.len(), 3);
        assert!(untried_earlier_tiers(&contracts, 1, live, &tried).is_empty());
        let refused_rows = vec![v(refusal)];
        let tried = usage_limit_tried(&refused_rows, -1, "plan", "k");
        assert!(tried.is_empty());
        assert_eq!(untried_earlier_tiers(&contracts, 1, live, &tried), untried);

        let none = |_route: &str| -> Vec<String> { Vec::new() };
        assert!(untried_earlier_tiers(&contracts, 1, none, &tried).is_empty());
        assert!(untried_earlier_tiers(&contracts, 0, live, &tried).is_empty());

        // Active cooldowns on earlier-tier instances count as exhausted.
        let empty: Vec<(Option<String>, Option<String>)> = Vec::new();
        let cooled = untried_earlier_tiers_with_cooldown(
            &contracts,
            1,
            live,
            &empty,
            |contract, account| {
                contract.model == "neon-model" && matches!(account, "neon-a" | "neon-b")
            },
        );
        assert_eq!(cooled, strings(&["neon-model neon-c"]));
        let all_cooled =
            untried_earlier_tiers_with_cooldown(&contracts, 1, live, &empty, |_, _| true);
        assert!(all_cooled.is_empty());
    }

    #[test]
    fn expected_efforts_and_packet_effort_value_cover_multi_tier_chains() {
        let rcfg = routing::load(&skill()).unwrap();
        let check = |gate: &str, tier: &str, ui: bool, triggers: &[&str], want: &str| {
            let got = expected_efforts(&rcfg, gate, tier, ui, &strings(triggers));
            assert_eq!(got, Ok(strings(&[want])));
        };
        check("plan", "medium", false, &[], "medium");
        check("plan", "medium", false, &["arch-trust-state"], "high");
        check("security", "high", false, &[], "medium");
        check("epoch", "high", false, &[], "high");
        check("plan", "medium", true, &[], "medium");
        check("review", "medium", true, &["diff-large"], "high");

        let mut alt = rcfg.clone();
        alt["gates"]["plan"][1]["efforts"]["low"] = json!("high");
        alt["ui_gates"]["plan"][1]["efforts"]["low"] = json!("high");
        for ui in [false, true] {
            let got = expected_efforts(&alt, "plan", "low", ui, &[]);
            assert_eq!(got, Ok(strings(&["medium", "high"])));
        }

        let temp = Temp::new("packet-effort-chains");
        let packet = |gate: &str, tier: &str, ui: bool, high: &str| {
            packet_effort_value(&skill(), &temp.path, gate, tier, ui, high)
        };
        let check = |gate: &str, tier: &str, ui: bool, high: &str, want: &str| {
            let got = packet(gate, tier, ui, high);
            assert_eq!(got, Ok(want.to_string()));
        };
        check("plan", "medium", false, "", "medium");
        check(
            "plan",
            "medium",
            false,
            "arch-trust-state",
            "high (arch-trust-state)",
        );
        check("review", "high", false, "diff-large", "high (diff-large)");
        check("security", "high", false, "", "medium");
        check("epoch", "high", false, "", "high");
        check("plan", "medium", true, "", "medium");
        check("review", "medium", true, "diff-large", "high (diff-large)");
        let got = packet("epoch", "high", true, "");
        assert_eq!(got, Err("gate epoch has no ui route".to_string()));
    }

    #[test]
    fn provider_driver_kind_and_parent_affinity_tier_enforce_binding() {
        let cs = contracts();
        let caps = json!({
            "parentThreadId": "parent-1",
            "inheritedProviderInstanceId": "oc-a",
            "providers": [
                "malformed",
                {"providerInstanceId": "ag-a", "driverKind": "antigravity", "canRunChildTask": false},
                {"providerInstanceId": "oc-a", "driverKind": "opencode", "canRunChildTask": false},
                {"providerInstanceId": "other-a", "driverKind": "other", "canRunChildTask": true},
                {"providerInstanceId": "empty-dk", "driverKind": "", "canRunChildTask": true}
            ]
        });

        assert_eq!(
            provider_driver_kind(&caps, "ag-a"),
            Some("antigravity".to_string())
        );
        assert_eq!(
            provider_driver_kind(&caps, "oc-a"),
            Some("opencode".to_string())
        );
        assert_eq!(provider_driver_kind(&caps, "empty-dk"), None);
        assert_eq!(provider_driver_kind(&caps, "missing"), None);
        assert_eq!(provider_driver_kind(&caps, ""), None);

        // Inherited instance pins to opencode tier (1) even when canRunChildTask is false.
        assert_eq!(
            parent_affinity_tier(&cs, &caps, None, Some("parent-1")),
            Some(1)
        );
        assert_eq!(parent_affinity_tier(&cs, &caps, None, None), Some(1));
        // Absent parentThreadId still allows inherited affinity.
        let no_parent_id = json!({
            "inheritedProviderInstanceId": "oc-a",
            "providers": [{"providerInstanceId": "oc-a", "driverKind": "opencode"}]
        });
        assert_eq!(
            parent_affinity_tier(&cs, &no_parent_id, None, Some("parent-1")),
            Some(1)
        );
        // Empty parentThreadId still allows inherited affinity.
        let empty_parent_id = json!({
            "parentThreadId": "",
            "inheritedProviderInstanceId": "oc-a",
            "providers": [{"providerInstanceId": "oc-a", "driverKind": "opencode"}]
        });
        assert_eq!(
            parent_affinity_tier(&cs, &empty_parent_id, None, Some("parent-1")),
            Some(1)
        );
        // Non-string non-null parentThreadId fails closed (None).
        for bad in [json!(42), json!(true), json!({"id": "parent-1"})] {
            let bad_parent_id = json!({
                "parentThreadId": bad,
                "inheritedProviderInstanceId": "oc-a",
                "providers": [{"providerInstanceId": "oc-a", "driverKind": "opencode"}]
            });
            assert_eq!(
                parent_affinity_tier(&cs, &bad_parent_id, None, Some("parent-1")),
                None
            );
        }
        // Null parentThreadId is treated as absent.
        let null_parent_id = json!({
            "parentThreadId": null,
            "inheritedProviderInstanceId": "oc-a",
            "providers": [{"providerInstanceId": "oc-a", "driverKind": "opencode"}]
        });
        assert_eq!(
            parent_affinity_tier(&cs, &null_parent_id, None, Some("parent-1")),
            Some(1)
        );
        // Cross-thread mismatch fails closed (None).
        assert_eq!(
            parent_affinity_tier(&cs, &caps, None, Some("parent-other")),
            None
        );
        // Explicit parent_instance overrides inheritedProviderInstanceId.
        assert_eq!(
            parent_affinity_tier(&cs, &caps, Some("ag-a"), Some("parent-1")),
            Some(0)
        );
        // Explicit unknown or empty-dk instance does not fall back to inherited.
        assert_eq!(
            parent_affinity_tier(&cs, &caps, Some("missing"), Some("parent-1")),
            None
        );
        assert_eq!(
            parent_affinity_tier(&cs, &caps, Some("other-a"), Some("parent-1")),
            None
        );
        assert_eq!(
            parent_affinity_tier(&cs, &caps, Some("empty-dk"), Some("parent-1")),
            None
        );
        // Empty explicit parent_instance falls back to inheritedProviderInstanceId.
        assert_eq!(
            parent_affinity_tier(&cs, &caps, Some(""), Some("parent-1")),
            Some(1)
        );
        // Absent inheritedProviderInstanceId yields None.
        let no_inherited =
            json!({"providers": [{"providerInstanceId": "oc-a", "driverKind": "opencode"}]});
        assert_eq!(
            parent_affinity_tier(&cs, &no_inherited, None, Some("parent-1")),
            None
        );
    }

    #[test]
    fn evid_pinned_tier_and_pinned_tier_are_monotonic_and_ignore_non_ok() {
        let cs = contracts();
        let rows = vec![
            json!({"gate": "plan", "status": "invalid", "reason": "usage_limit", "route": "neon_opencode"}),
            json!({"gate": "plan", "status": "blocked", "reason": "safety refusal", "route": "neon_opencode"}),
            json!({"gate": "plan", "status": "cap", "route": "neon_opencode"}),
            json!({"gate": "plan", "status": "invalid", "reason": "invalid output: bad", "driver_kind": "opencode"}),
        ];
        assert_eq!(evid_pinned_tier(&cs, &rows), None);

        let rows_route = vec![
            json!({"gate": "plan", "status": "ok", "route": "neon_opencode"}),
            json!({"gate": "review", "status": "ok", "route": "neon"}),
        ];
        assert_eq!(evid_pinned_tier(&cs, &rows_route), Some(1));

        // Fallback to driver_kind when route is absent or unknown.
        let rows_dk = vec![
            json!({"gate": "plan", "status": "ok", "driver_kind": "opencode"}),
            json!({"gate": "review", "status": "ok", "route": "unknown", "driver_kind": "antigravity"}),
        ];
        assert_eq!(evid_pinned_tier(&cs, &rows_dk), Some(1));

        let caps_primary = json!({
            "parentThreadId": "p1",
            "inheritedProviderInstanceId": "ag-a",
            "providers": [
                {"providerInstanceId": "ag-a", "driverKind": "antigravity"},
                {"providerInstanceId": "oc-a", "driverKind": "opencode"}
            ]
        });
        assert_eq!(
            pinned_tier(&cs, &caps_primary, &rows_route, None, Some("p1")),
            1
        );
        // Parent instance no longer overrides child gate priority; only EVID-wide
        // monotonic ok rows pin subsequent gates.
        assert_eq!(
            pinned_tier(&cs, &caps_primary, &rows, Some("oc-a"), Some("p1")),
            0
        );
        assert_eq!(pinned_tier(&cs, &caps_primary, &rows, None, Some("p1")), 0);
        // Cross-thread mismatch still preserves evid_pinned_tier.
        assert_eq!(
            pinned_tier(&cs, &caps_primary, &rows_route, Some("oc-a"), Some("p2")),
            1
        );
        assert_eq!(
            pinned_tier(&cs, &caps_primary, &rows, Some("oc-a"), Some("p2")),
            0
        );
    }
}
