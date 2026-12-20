//! Port of `skills/ds-dev-protocol/scripts/routing_lib.py`.
//!
//! `routing.json` is the single place a ds-dev-protocol model route, provider,
//! option key, driver kind, cost cap, tier/trigger effort or UI gate chain is
//! defined. This module validates it (fail closed), renders the two derived
//! files (`opencode/opencode.json` and the `SKILL.md` routing block) and answers
//! the runtime queries the shell runners make (`gate-tsv`, `impl-tsv`, `effort`,
//! ...).
//!
//! Every public helper mirrors the Python function of the same name, and
//! [`cli`] reproduces the Python CLI's stdout, stderr and exit codes so the
//! differential test can compare them byte for byte.
//!
//! The JSON reader is [`pyjson::loads_cpython`], a CPython-compatible scanner
//! rather than `serde_json`'s: it accepts the `NaN`/`Infinity` literals CPython
//! accepts and reports the same decoder messages, which the CLI prints verbatim.
//! A lone surrogate it decodes stays un-encodable exactly like CPython's, so
//! `check`, `sync` and the `*-tsv` queries fail closed with CPython's
//! `UnicodeEncodeError` text instead of writing U+FFFD.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Map, Number, Value};

use crate::pyjson::{self, DumpOpts};
use crate::pytext::basename;

/// First marker line of the generated `SKILL.md` routing block.
pub const START: &str = "<!-- routing:start -->";
/// Last marker line of the generated `SKILL.md` routing block.
pub const END: &str = "<!-- routing:end -->";

const GATES: [&str; 4] = ["plan", "review", "security", "epoch"];
const UI_GATES: [&str; 2] = ["plan", "review"];
const MAX_BYTES: usize = 65536;
const MAX_SKILL: usize = 25600;
const MAX_DESC: usize = 450;

const USAGE: &str = "usage: routing_lib.py <check|sync|check-triggers GATE RAW|opencode-config|impl-tsv|gate-tsv GATE|ui-gate-tsv GATE|conductor-tsv|effort GATE TIER [trigger] [route]|ui-effort GATE TIER [trigger] [route]>";

/// Tiers each gate accepts, in effort order.
fn tiers(gate: &str) -> &'static [&'static str] {
    match gate {
        "plan" | "review" => &["low", "medium", "high"],
        "security" => &["high"],
        "epoch" => &["medium", "high"],
        _ => &[],
    }
}

/// Effort triggers each gate accepts; `None` for an unknown gate.
fn triggers(gate: &str) -> Option<&'static [&'static str]> {
    match gate {
        "plan" => Some(&[
            "arch-trust-state",
            "scope-multi",
            "arch-ambiguous",
            "reactive-replan",
        ]),
        "review" => Some(&[
            "diff-large",
            "contract-or-guard",
            "ui-overhaul",
            "reactive-round",
        ]),
        "security" => Some(&["attack-surface", "reactive-round"]),
        "epoch" => Some(&[]),
        _ => None,
    }
}

fn effort_rank(value: &str) -> Option<u8> {
    match value {
        "medium" => Some(0),
        "high" => Some(1),
        _ => None,
    }
}

fn short_effort(value: &str) -> &str {
    match value {
        "medium" => "Med",
        "high" => "High",
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Python-compatible helpers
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
    let mut parts: Vec<OsString> = Vec::new();
    for component in joined.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => {}
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|part| part.as_os_str() != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push(OsString::from(".."));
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

/// Python's `repr()` for the values these helpers handle.
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(number) => py_number_text(number),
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

/// Python's `repr()` for a string: single quotes unless that would need escaping.
pub fn py_repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for letter in text.chars() {
        if let Some(unit) = pyjson::lone_surrogate(letter) {
            // CPython prints a lone surrogate as `\ud800` in `repr`.
            out.push_str(&format!("\\u{unit:04x}"));
            continue;
        }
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

fn py_number_text(number: &Number) -> String {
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

// ---------------------------------------------------------------------------
// File access and validation
// ---------------------------------------------------------------------------

/// Read one routing file: no symlinks, at most [`MAX_BYTES`], valid UTF-8.
pub fn read(path: &Path) -> Result<String, String> {
    let name = basename(path);
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(format!("{name} is a symlink"));
    }
    let mut file = File::open(path)
        .map_err(|error| format!("{name} is unreadable: {}", os_error(&error, path)))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .map_err(|error| format!("{name} is unreadable: {}", os_error(&error, path)))?;
    if data.len() > MAX_BYTES {
        return Err(format!("{name} is larger than {MAX_BYTES} bytes"));
    }
    String::from_utf8(data).map_err(|_| format!("{name} is not UTF-8"))
}

fn missing_or_null(value: &Value, key: &str) -> bool {
    value.get(key).is_none_or(Value::is_null)
}

fn pending(route: &Value) -> bool {
    route.get("model_id").is_none()
        && missing_or_null(route, "model")
        && missing_or_null(route, "option_key")
}

fn as_text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

fn ident(value: Option<&Value>, what: &str, slash: bool) -> Result<String, String> {
    let Some(text) = as_text(value).filter(|text| !text.is_empty()) else {
        return Err(format!("{what} must be a non-empty string"));
    };
    let bad = text
        .chars()
        .any(|letter| (letter as u32) < 32 || letter.is_whitespace() || letter == '#');
    if bad || (slash && text.contains('/')) {
        return Err(format!(
            "{what} has whitespace, a control character, '#' or '/'"
        ));
    }
    Ok(text.to_string())
}

fn label(value: Option<&Value>, what: &str) -> Result<(), String> {
    let problem =
        format!("{what} must be non-empty and hold no control character, quote, pipe or backtick");
    let Some(text) = as_text(value) else {
        return Err(problem);
    };
    if text.trim().is_empty()
        || text
            .chars()
            .any(|letter| (letter as u32) < 32 || matches!(letter, '\'' | '|' | '`'))
    {
        return Err(problem);
    }
    Ok(())
}

fn effort_value(value: Option<&Value>, allowed: &[String], what: &str) -> Result<String, String> {
    if let Some(text) = as_text(value)
        && allowed.iter().any(|candidate| candidate == text)
    {
        return Ok(text.to_string());
    }
    let shown = value.map_or_else(|| "None".to_string(), py_repr);
    Err(format!("{what} {shown} is not in allowed_efforts"))
}

/// True when every later tier effort and trigger effort is at least the
/// earlier tier's (efforts must not fall down a gate chain).
fn efforts_monotonic(earlier: &Value, later: &Value, gate: &str) -> bool {
    let rank_of = |spec: &Value, tier: Option<&str>| -> Option<u8> {
        let raw = match tier {
            Some(tier) => spec.get("efforts").and_then(|efforts| efforts.get(tier)),
            None => spec.get("trigger_effort"),
        };
        raw.and_then(Value::as_str).and_then(effort_rank)
    };
    for tier in tiers(gate).iter().copied().map(Some).chain([None]) {
        match (rank_of(earlier, tier), rank_of(later, tier)) {
            (Some(before), Some(after)) if after < before => return false,
            (Some(_), None) => return false,
            _ => {}
        }
    }
    true
}

/// Validate one `gates` or `ui_gates` entry: a non-empty ordered chain of
/// unique-route gate specs. `gates` also accepts a single spec object for
/// backward compatibility.
fn validate_gate_chain(
    section: &str,
    gate: &str,
    raw: &Value,
    allow_single: bool,
    routes: &Map<String, Value>,
    allowed: &[String],
) -> Result<(), String> {
    let list_problem = format!("{section} {gate} must be a non-empty list with unique routes");
    let specs: Vec<&Value> = if raw.is_array() {
        raw.as_array()
            .filter(|specs| !specs.is_empty())
            .ok_or_else(|| list_problem.clone())?
            .iter()
            .collect()
    } else if allow_single && raw.is_object() {
        vec![raw]
    } else {
        return Err(list_problem);
    };
    let mut seen: Vec<Option<&Value>> = Vec::new();
    for spec in &specs {
        let name = spec.get("route");
        if seen.contains(&name) {
            return Err(list_problem.clone());
        }
        seen.push(name);
    }
    let mut previous: Option<&Value> = None;
    for (position, spec) in specs.iter().enumerate() {
        let name = spec.get("route").and_then(Value::as_str);
        let route = name.and_then(|route| routes.get(route));
        let ready = route.is_some_and(|value| {
            value.is_object()
                && (pending(value)
                    || (value.get("model").is_some() && value.get("option_key").is_some()))
                && !(position == 0 && pending(value))
        });
        if !ready {
            let shown = spec
                .get("route")
                .map_or_else(|| "None".to_string(), py_repr);
            return Err(format!(
                "{section} {gate} route {shown} is not an active model/option_key route or is a pending primary"
            ));
        }
        check_efforts(spec, gate, allowed)?;
        if let Some(earlier) = previous
            && !efforts_monotonic(earlier, spec, gate)
        {
            return Err(format!(
                "{section} {gate} fallback efforts must not fall below the previous tier"
            ));
        }
        previous = Some(spec);
    }
    Ok(())
}

fn check_efforts(spec: &Value, gate: &str, allowed: &[String]) -> Result<(), String> {
    let accepted = tiers(gate);
    let expected = accepted.join("/");
    let Some(values) = spec.get("efforts").and_then(Value::as_object) else {
        return Err(format!("{gate} efforts must be {expected}"));
    };
    if values.len() != accepted.len() || !accepted.iter().all(|tier| values.contains_key(*tier)) {
        return Err(format!("{gate} efforts must be {expected}"));
    }
    for (tier, value) in values {
        effort_value(Some(value), allowed, &format!("{gate} {tier} effort"))?;
    }
    let rank = |tier: &str| {
        values
            .get(tier)
            .and_then(Value::as_str)
            .and_then(effort_rank)
            .unwrap_or(0)
    };
    for pair in accepted.windows(2) {
        if rank(pair[0]) > rank(pair[1]) {
            return Err(format!("{gate} efforts must not fall across {expected}"));
        }
    }
    if let Some(trigger) = spec.get("trigger_effort") {
        effort_value(Some(trigger), allowed, &format!("{gate} trigger_effort"))?;
        let highest = values
            .values()
            .filter_map(Value::as_str)
            .filter_map(effort_rank)
            .max();
        let trigger_rank = trigger.as_str().and_then(effort_rank);
        if let (Some(highest), Some(trigger_rank)) = (highest, trigger_rank)
            && trigger_rank < highest
        {
            return Err(format!("{gate} trigger_effort is below its tier efforts"));
        }
    }
    Ok(())
}

/// Validate `routing.json` in `skill_dir` and return it, failing closed.
pub fn load(skill_dir: &Path) -> Result<Value, String> {
    let text = read(&abspath(skill_dir).join("routing.json"))?;
    let cfg = pyjson::loads_cpython(&text)?;
    if !cfg.is_object()
        || cfg
            .get("schema_version")
            .is_some_and(|version| version.is_boolean())
        || !cfg
            .get("schema_version")
            .and_then(Value::as_number)
            .is_some_and(|version| {
                version.as_i64() == Some(1) || version.as_f64().is_some_and(|value| value == 1.0)
            })
    {
        return Err("routing.json must be an object with schema_version 1".to_string());
    }
    let allowed_problem = "allowed_efforts must be a non-empty subset of [medium, high]";
    let Some(items) = cfg.get("allowed_efforts").and_then(Value::as_array) else {
        return Err(allowed_problem.to_string());
    };
    if items.is_empty() || !items.iter().all(Value::is_string) {
        return Err(allowed_problem.to_string());
    }
    let mut allowed: Vec<String> = Vec::new();
    for item in items {
        let text = item.as_str().unwrap_or_default();
        if !matches!(text, "medium" | "high") || allowed.iter().any(|known| known == text) {
            return Err(allowed_problem.to_string());
        }
        allowed.push(text.to_string());
    }
    let Some(routes) = cfg.get("routes").and_then(Value::as_object) else {
        return Err("routes must be a non-empty object".to_string());
    };
    if routes.is_empty() {
        return Err("routes must be a non-empty object".to_string());
    }
    for (key, route) in routes {
        if !route_key_ok(key) || !route.is_object() {
            return Err(format!(
                "invalid route {}: needs a lowercase key",
                py_repr_str(key)
            ));
        }
        label(route.get("label"), &format!("route {key} label"))?;
        ident(
            route.get("provider"),
            &format!("route {key} provider"),
            false,
        )?;
        let model = route.get("model");
        let option = route.get("option_key");
        if route.get("model_id").is_some() {
            if route.get("model").is_some() || route.get("option_key").is_some() {
                return Err(format!(
                    "route {key} cannot mix model_id with model or option_key"
                ));
            }
            ident(
                route.get("model_id"),
                &format!("route {key} model_id"),
                false,
            )?;
        } else if missing_or_null(route, "model") || missing_or_null(route, "option_key") {
            if route.get("model").is_none()
                || route.get("option_key").is_none()
                || !model.is_some_and(Value::is_null)
                || !option.is_some_and(Value::is_null)
            {
                return Err(format!(
                    "route {key} is half-configured: model and option_key must both be null (catalog-pending)"
                ));
            }
        } else {
            ident(model, &format!("route {key} model"), false)?;
            ident(option, &format!("route {key} option_key"), false)?;
        }
        if route.get("accounts").is_some() {
            return Err(format!(
                "route {key} must use driver_kind, never legacy accounts"
            ));
        }
        ident(
            route.get("driver_kind"),
            &format!("route {key} driver_kind"),
            false,
        )?;
        if let Some(suffix) = route.get("executed_model_suffix")
            && !suffix.is_null()
            && suffix.as_str() != Some("-{effort}")
        {
            return Err(format!(
                "route {key} executed_model_suffix must be '-{{effort}}'"
            ));
        }
        if let Some(cost) = route.get("max_cost_usd")
            && !non_negative_number(cost)
        {
            return Err(format!(
                "route {key} max_cost_usd must be a non-negative number"
            ));
        }
    }
    for (role, fields) in [
        ("conductor", &["model", "option_key"][..]),
        ("implementer", &["model_id"][..]),
    ] {
        let spec = cfg.get(role).filter(|value| value.is_object());
        let route = spec
            .and_then(|value| as_text(value.get("route")))
            .and_then(|name| routes.get(name))
            .filter(|value| value.is_object());
        let ready = route.is_some_and(|value| {
            fields.iter().all(|field| value.get(*field).is_some()) && !pending(value)
        });
        if !ready {
            return Err(format!(
                "{role} must name an active route with {}",
                fields.join(" and ")
            ));
        }
        effort_value(
            spec.and_then(|value| value.get("effort")),
            &allowed,
            &format!("{role} effort"),
        )?;
    }
    let implementer_route = as_text(cfg.get("implementer").and_then(|value| value.get("route")))
        .and_then(|name| routes.get(name));
    let Some(implementer_route) = implementer_route else {
        return Err("implementer must name an active route with model_id".to_string());
    };
    if implementer_route.get("max_cost_usd").is_none() {
        return Err("implementer route needs max_cost_usd".to_string());
    }
    ident(
        implementer_route.get("provider"),
        "implementer provider",
        true,
    )?;
    ident(
        implementer_route.get("model_id"),
        "implementer model_id",
        true,
    )?;
    if cfg
        .get("implementer")
        .and_then(|value| value.get("fallbacks"))
        .is_some()
    {
        return Err("implementer must not declare fallbacks".to_string());
    }
    let conductor_spec = cfg.get("conductor").filter(|value| value.is_object());
    if let Some(fallbacks) = conductor_spec.and_then(|value| value.get("fallbacks")) {
        let problem = "conductor fallbacks must be a non-empty list of unique active routes";
        let Some(items) = fallbacks.as_array().filter(|items| !items.is_empty()) else {
            return Err(problem.to_string());
        };
        let conductor_route = conductor_spec.and_then(|value| as_text(value.get("route")));
        let mut seen: Vec<&str> = Vec::new();
        for item in items {
            let Some(name) = item.as_str() else {
                return Err(problem.to_string());
            };
            if conductor_route == Some(name) {
                return Err("conductor fallbacks must not name the conductor route".to_string());
            }
            if seen.contains(&name) {
                return Err("conductor fallbacks must be unique".to_string());
            }
            let Some(route) = routes.get(name).filter(|route| route.is_object()) else {
                return Err(format!(
                    "conductor fallback route {} is not defined",
                    py_repr_str(name)
                ));
            };
            if route.get("model_id").is_some()
                || pending(route)
                || missing_or_null(route, "model")
                || missing_or_null(route, "option_key")
            {
                return Err(format!(
                    "conductor fallback route {} is not an active model/option_key route",
                    py_repr_str(name)
                ));
            }
            seen.push(name);
        }
    }
    let Some(gates) = cfg.get("gates").and_then(Value::as_object) else {
        return Err("gates must be exactly plan, review, security, epoch".to_string());
    };
    if gates.len() != GATES.len() || !GATES.iter().all(|gate| gates.contains_key(*gate)) {
        return Err("gates must be exactly plan, review, security, epoch".to_string());
    }
    for gate in GATES {
        validate_gate_chain("gates", gate, &gates[gate], true, routes, &allowed)?;
    }
    let ui_problem = "ui_gates must be exactly plan, review";
    let Some(ui) = cfg.get("ui_gates").and_then(Value::as_object) else {
        return Err(ui_problem.to_string());
    };
    if ui.len() != UI_GATES.len() || !UI_GATES.iter().all(|gate| ui.contains_key(*gate)) {
        return Err(ui_problem.to_string());
    }
    for gate in UI_GATES {
        validate_gate_chain("ui_gates", gate, &ui[gate], false, routes, &allowed)?;
    }
    Ok(cfg)
}

fn route_key_ok(key: &str) -> bool {
    let mut letters = key.chars();
    match letters.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    letters.all(|letter| {
        letter.is_ascii_lowercase() || letter.is_ascii_digit() || matches!(letter, '_' | '-')
    })
}

/// Python: `isinstance(cost, (int, float)) and math.isfinite(cost) and cost >= 0`.
fn non_negative_number(value: &Value) -> bool {
    match value {
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                return int >= 0;
            }
            if number.as_u64().is_some() {
                return true;
            }
            number
                .as_f64()
                .is_some_and(|float| float.is_finite() && float >= 0.0)
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Runtime queries
// ---------------------------------------------------------------------------

/// One `(provider, route, model, option_key, driver_kind)` gate contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    pub provider: String,
    pub route: String,
    pub model: String,
    pub option_key: String,
    pub driver_kind: String,
}

impl Contract {
    fn fields(&self) -> [&str; 5] {
        [
            &self.provider,
            &self.route,
            &self.model,
            &self.option_key,
            &self.driver_kind,
        ]
    }
}

/// Derived implementer route: one model per role, no substitution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Implementer {
    pub route: String,
    pub provider: String,
    pub model_id: String,
    pub model: String,
    pub effort: String,
    pub pinned: String,
    pub driver_kind: String,
    pub max_cost_usd: Value,
    pub label: String,
}

impl Implementer {
    /// The cost cap as the Python CLI prints it.
    pub fn max_cost_text(&self) -> String {
        py_str(&self.max_cost_usd)
    }
}

/// Derived conductor route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conductor {
    pub route: String,
    pub provider: String,
    pub model: String,
    pub option_key: String,
    pub driver_kind: String,
    pub effort: String,
    pub label: String,
}

fn route_of<'a>(cfg: &'a Value, name: &str) -> Result<&'a Value, String> {
    cfg.get("routes")
        .and_then(|routes| routes.get(name))
        .filter(|route| route.is_object())
        .ok_or_else(|| format!("route {} is not defined", py_repr_str(name)))
}

fn required_text(value: &Value, key: &str) -> Result<String, String> {
    as_text(value.get(key))
        .map(str::to_string)
        .ok_or_else(|| format!("{key} must be a non-empty string"))
}

/// The active implementer route.
pub fn implementer(cfg: &Value) -> Result<Implementer, String> {
    let spec = cfg
        .get("implementer")
        .filter(|value| value.is_object())
        .ok_or_else(|| "implementer must name an active route with model_id".to_string())?;
    let route_name = required_text(spec, "route")?;
    let route = route_of(cfg, &route_name)?;
    let provider = required_text(route, "provider")?;
    let model_id = required_text(route, "model_id")?;
    let effort = required_text(spec, "effort")?;
    let model = format!("{provider}/{model_id}");
    Ok(Implementer {
        route: route_name,
        provider,
        model_id,
        pinned: format!("{model}#{effort}"),
        model,
        effort,
        driver_kind: required_text(route, "driver_kind")?,
        max_cost_usd: route
            .get("max_cost_usd")
            .cloned()
            .ok_or_else(|| "implementer route needs max_cost_usd".to_string())?,
        label: required_text(route, "label")?,
    })
}

/// The active conductor route.
pub fn conductor(cfg: &Value) -> Result<Conductor, String> {
    let spec = cfg
        .get("conductor")
        .filter(|value| value.is_object())
        .ok_or_else(|| {
            "conductor must name an active route with model and option_key".to_string()
        })?;
    let route_name = required_text(spec, "route")?;
    let route = route_of(cfg, &route_name)?;
    Ok(Conductor {
        route: route_name,
        provider: required_text(route, "provider")?,
        model: required_text(route, "model")?,
        option_key: required_text(route, "option_key")?,
        driver_kind: required_text(route, "driver_kind")?,
        effort: required_text(spec, "effort")?,
        label: required_text(route, "label")?,
    })
}

/// The active conductor route followed by every configured fallback, all
/// pinned to `conductor.effort`.
pub fn conductor_routes(cfg: &Value) -> Result<Vec<Conductor>, String> {
    let primary = conductor(cfg)?;
    let mut routes = vec![primary.clone()];
    let spec = cfg.get("conductor").filter(|value| value.is_object());
    let Some(fallbacks) = spec.and_then(|value| value.get("fallbacks")) else {
        return Ok(routes);
    };
    let items = fallbacks.as_array().ok_or_else(|| {
        "conductor fallbacks must be a non-empty list of unique active routes".to_string()
    })?;
    for item in items {
        let name = item.as_str().ok_or_else(|| {
            "conductor fallbacks must be a non-empty list of unique active routes".to_string()
        })?;
        let route = route_of(cfg, name)?;
        routes.push(Conductor {
            route: name.to_string(),
            provider: required_text(route, "provider")?,
            model: required_text(route, "model")?,
            option_key: required_text(route, "option_key")?,
            driver_kind: required_text(route, "driver_kind")?,
            effort: primary.effort.clone(),
            label: required_text(route, "label")?,
        });
    }
    Ok(routes)
}

/// Every distinct `option_key` a route declares, in `routing.json` order.
pub fn option_keys(cfg: &Value) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let routes = cfg.get("routes").and_then(Value::as_object);
    for route in routes.into_iter().flat_map(Map::values) {
        if let Some(key) = as_text(route.get("option_key"))
            && !keys.iter().any(|known| known == key)
        {
            keys.push(key.to_string());
        }
    }
    keys
}

/// The ordered gate specs of one gate (`gates` also accepts a single object).
fn gate_specs<'a>(cfg: &'a Value, gate: &str, ui: bool) -> Result<Vec<&'a Value>, String> {
    if ui && !UI_GATES.contains(&gate) {
        return Err(format!("gate {gate} has no ui route"));
    }
    let section = if ui { "ui_gates" } else { "gates" };
    let entry = cfg
        .get(section)
        .and_then(|gates| gates.get(gate))
        .ok_or_else(|| format!("unknown gate {gate}"))?;
    let specs: Vec<&'a Value> = if entry.is_array() {
        entry
            .as_array()
            .map(|items| items.iter().collect())
            .unwrap_or_default()
    } else if !ui && entry.is_object() {
        vec![entry]
    } else {
        return Err(format!("unknown gate {gate}"));
    };
    if specs.is_empty() {
        return Err(format!("gate {gate} has no active route"));
    }
    Ok(specs)
}

/// The `(provider, route, model, option_key, driver_kind)` contracts of a gate.
pub fn gate_contracts(cfg: &Value, gate: &str, ui: bool) -> Result<Vec<Contract>, String> {
    let specs = gate_specs(cfg, gate, ui)?;
    let mut contracts = Vec::new();
    for spec in specs {
        let name = as_text(spec.get("route"))
            .ok_or_else(|| format!("gate {gate} names no route"))?
            .to_string();
        let route = route_of(cfg, &name)?;
        if route.get("model").is_some_and(Value::is_null)
            || route.get("option_key").is_some_and(Value::is_null)
        {
            continue;
        }
        contracts.push(Contract {
            provider: required_text(route, "provider")?,
            route: name,
            model: required_text(route, "model")?,
            option_key: required_text(route, "option_key")?,
            driver_kind: required_text(route, "driver_kind")?,
        });
    }
    Ok(contracts)
}

/// The primary contract of one gate.
pub fn gate_contract(cfg: &Value, gate: &str) -> Result<Contract, String> {
    gate_contracts(cfg, gate, false)?
        .into_iter()
        .next()
        .ok_or_else(|| format!("gate {gate} has no active route"))
}

/// The gate spec a runtime query resolves to (chains pick by route).
pub fn spec_for<'a>(
    cfg: &'a Value,
    gate: &str,
    ui: bool,
    route: Option<&str>,
) -> Result<&'a Value, String> {
    let specs = gate_specs(cfg, gate, ui)?;
    if let Some(spec) = specs
        .into_iter()
        .find(|spec| route.is_none() || spec.get("route").and_then(Value::as_str) == route)
    {
        return Ok(spec);
    }
    let shown = route.map_or_else(|| "None".to_string(), py_repr_str);
    Err(format!("gate {gate} has no route {shown}"))
}

/// The effort a gate runs at for `tier`, or its trigger effort.
pub fn effort_for(
    cfg: &Value,
    gate: &str,
    tier: &str,
    trigger: bool,
    ui: bool,
    route: Option<&str>,
) -> Result<String, String> {
    let spec = spec_for(cfg, gate, ui, route)?;
    let Some(efforts) = spec.get("efforts").and_then(Value::as_object) else {
        return Err(format!("gate {gate} has no {tier} tier"));
    };
    let Some(base) = as_text(efforts.get(tier)) else {
        return Err(format!("gate {gate} has no {tier} tier"));
    };
    if trigger
        && let Some(raised) = as_text(spec.get("trigger_effort")).filter(|text| !text.is_empty())
    {
        return Ok(raised.to_string());
    }
    Ok(base.to_string())
}

/// Every effort a gate may legitimately run at for `tier`.
pub fn allowed_efforts_for(
    cfg: &Value,
    gate: &str,
    tier: &str,
    ui: bool,
    route: Option<&str>,
) -> Result<BTreeSet<String>, String> {
    let spec = spec_for(cfg, gate, ui, route)?;
    let mut allowed = BTreeSet::from([effort_for(cfg, gate, tier, false, ui, route)?]);
    if let Some(raised) = as_text(spec.get("trigger_effort")).filter(|text| !text.is_empty()) {
        allowed.insert(raised.to_string());
    }
    Ok(allowed)
}

/// Normalize `--high-effort` tags, failing closed on unknown or duplicate ones.
pub fn parse_triggers(gate: &str, raw: &str) -> Result<Vec<String>, String> {
    let Some(accepted) = triggers(gate) else {
        return Err(format!("unknown gate {gate}"));
    };
    let tags: Vec<String> = if raw.is_empty() {
        Vec::new()
    } else {
        raw.split(',').map(str::to_string).collect()
    };
    for tag in &tags {
        if tag.is_empty() || tag.trim() != tag.as_str() || tag.chars().any(char::is_whitespace) {
            return Err(format!("invalid --high-effort tag {}", py_repr_str(tag)));
        }
        if !accepted.contains(&tag.as_str()) {
            return Err(format!(
                "effort trigger {} is not valid for {gate}",
                py_repr_str(tag)
            ));
        }
    }
    let mut normalized: Vec<String> = Vec::new();
    for tag in tags {
        if !normalized.contains(&tag) {
            normalized.push(tag);
        }
    }
    Ok(normalized)
}

// ---------------------------------------------------------------------------
// Derived-file rendering
// ---------------------------------------------------------------------------

/// `Med+High`-style summary of one gate's efforts.
fn effort_text(spec: &Value, tiers: &[&str], short: bool) -> Result<String, String> {
    let efforts = spec
        .get("efforts")
        .and_then(Value::as_object)
        .ok_or_else(|| "efforts must be an object".to_string())?;
    let mut values: Vec<&str> = Vec::new();
    for tier in tiers {
        let Some(value) = as_text(efforts.get(*tier)) else {
            return Err(format!("efforts must declare {tier}"));
        };
        values.push(value);
    }
    let trigger = as_text(spec.get("trigger_effort")).filter(|text| !text.is_empty());
    let mut distinct: Vec<&str> = Vec::new();
    for value in &values {
        if !distinct.contains(value) {
            distinct.push(value);
        }
    }
    let base = if distinct.len() > 1 {
        distinct
            .iter()
            .map(|value| if short { short_effort(value) } else { value })
            .collect::<Vec<_>>()
            .join("/")
    } else if short {
        short_effort(values[0]).to_string()
    } else {
        values[0].to_string()
    };
    if short {
        let mut out = base;
        if let Some(raised) = trigger.filter(|raised| !values.contains(raised)) {
            out.push('+');
            out.push_str(short_effort(raised));
        }
        Ok(out)
    } else {
        let mut out = format!("`{base}`");
        if let Some(raised) = trigger {
            out.push_str(&format!(" (`{raised}` on `--high-effort`)"));
        }
        Ok(out)
    }
}

fn ui_summary(specs: &[Value]) -> Result<String, String> {
    let first = effort_text(&specs[0], tiers("plan"), true)?;
    let last = effort_text(specs.last().expect("non-empty"), tiers("plan"), true)?;
    if last == first {
        Ok(first)
    } else {
        Ok(format!("{first}/{last}"))
    }
}
fn capitalize(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &letters.as_str().to_lowercase(),
        None => String::new(),
    }
}

fn gate_spec<'a>(cfg: &'a Value, name: &str) -> Result<&'a Value, String> {
    gate_specs(cfg, name, false)?
        .into_iter()
        .next()
        .ok_or_else(|| format!("unknown gate {name}"))
}

fn gate_route<'a>(cfg: &'a Value, name: &str) -> Result<&'a Value, String> {
    let spec = gate_spec(cfg, name)?;
    let route_name = required_text(spec, "route")?;
    route_of(cfg, &route_name)
}

/// The single-quoted `SKILL.md` frontmatter description.
pub fn describe(cfg: &Value) -> Result<String, String> {
    let conductor = conductor(cfg)?;
    let implementer = implementer(cfg)?;
    let planner = required_text(gate_route(cfg, "plan")?, "label")?;
    let who = if planner == conductor.label {
        conductor.label.clone()
    } else {
        format!("{} and {planner}", conductor.label)
    };
    let reviewer = required_text(gate_route(cfg, "review")?, "label")?;
    let ui = cfg
        .get("ui_gates")
        .and_then(Value::as_object)
        .ok_or_else(ui_problem)?;
    let chain: Vec<String> = ui_specs(ui, "plan")?
        .iter()
        .map(|spec| required_text(spec, "route"))
        .collect::<Result<_, _>>()?;
    let mut fallbacks: Vec<String> = Vec::new();
    for gate in GATES {
        for spec in gate_specs(cfg, gate, false)?.iter().skip(1) {
            let name = required_text(spec, "route")?;
            if !fallbacks.contains(&name) {
                fallbacks.push(name);
            }
        }
    }
    let fallback = if fallbacks.is_empty() {
        String::new()
    } else {
        format!("; fallback {}", fallbacks.join(">"))
    };
    Ok(format!(
        "ds-dev-protocol: Always on by default for all work across every harness, model, AI agent & T3 Code; off only on explicit request, session-only (never globally). {who} conducts ({} always), plans ({}); {} {} implementer (implement.sh, no model fallback); {reviewer} review/security/epoch ({}, {}, {}); UI {} (plan {}, review {}){}.",
        capitalize(&conductor.effort),
        effort_text(gate_spec(cfg, "plan")?, tiers("plan"), true)?,
        implementer.label,
        implementer.effort,
        effort_text(gate_spec(cfg, "review")?, tiers("review"), true)?,
        effort_text(gate_spec(cfg, "security")?, tiers("security"), true)?,
        effort_text(gate_spec(cfg, "epoch")?, tiers("epoch"), true)?,
        chain.join(">"),
        ui_summary(ui_specs(ui, "plan")?)?,
        ui_summary(ui_specs(ui, "review")?)?,
        fallback,
    ))
}

fn ui_problem() -> String {
    "ui_gates must be exactly plan, review".to_string()
}

fn ui_specs<'a>(ui: &'a Map<String, Value>, gate: &str) -> Result<&'a [Value], String> {
    ui.get(gate)
        .and_then(Value::as_array)
        .filter(|specs| !specs.is_empty())
        .map(Vec::as_slice)
        .ok_or_else(ui_problem)
}

fn ui_routes<'a>(
    cfg: &'a Value,
    ui: &'a Map<String, Value>,
    gate: &str,
) -> Result<Vec<&'a Value>, String> {
    ui_specs(ui, gate)?
        .iter()
        .map(|spec| {
            let name = as_text(spec.get("route")).ok_or_else(ui_problem)?;
            route_of(cfg, name)
        })
        .collect()
}

/// The `<!-- routing:start -->..<!-- routing:end -->` block.
pub fn render_block(cfg: &Value) -> Result<String, String> {
    let conductor = conductor(cfg)?;
    let implementer = implementer(cfg)?;
    let conductor_routes = conductor_routes(cfg)?;
    let plan_specs = gate_specs(cfg, "plan", false)?;
    let review_specs = gate_specs(cfg, "review", false)?;
    let security_specs = gate_specs(cfg, "security", false)?;
    let epoch_specs = gate_specs(cfg, "epoch", false)?;
    let plan_spec = plan_specs[0];
    let review_spec = review_specs[0];
    let security_spec = security_specs[0];
    let epoch_spec = epoch_specs[0];
    let route_for = |spec: &Value| -> Result<&Value, String> {
        let name = required_text(spec, "route")?;
        route_of(cfg, &name)
    };
    let planner = route_for(plan_spec)?;
    let reviewer = route_for(security_spec)?;
    let allowed: Vec<String> = cfg
        .get("allowed_efforts")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let other = allowed
        .iter()
        .find(|value| **value != conductor.effort)
        .cloned()
        .unwrap_or_else(|| "any other".to_string());
    let mut non_conductor: Vec<String> = Vec::new();
    for candidate in [&implementer.label, &required_text(reviewer, "label")?] {
        if *candidate != conductor.label && !non_conductor.contains(candidate) {
            non_conductor.push(candidate.clone());
        }
    }
    let non_conductor = if non_conductor.is_empty() {
        implementer.label.clone()
    } else {
        non_conductor.join("/")
    };
    let ui = cfg
        .get("ui_gates")
        .and_then(Value::as_object)
        .ok_or_else(ui_problem)?;
    let ui_plan = ui_specs(ui, "plan")?;
    let ui_review = ui_specs(ui, "review")?;
    let ui_names = ui_routes(cfg, ui, "plan")?
        .iter()
        .map(|route| match as_text(route.get("model")) {
            None => required_text(route, "label"),
            Some(model) => Ok(format!("{} `{model}`", required_text(route, "label")?)),
        })
        .collect::<Result<Vec<_>, String>>()?
        .join(" → ");
    let billing = |specs: &[Value], gate: &str| -> Result<String, String> {
        let first = effort_text(&specs[0], tiers(gate), false)?;
        let last = effort_text(specs.last().expect("non-empty"), tiers(gate), false)?;
        if specs.len() > 1 && last != first {
            Ok(format!("{first}, fallback {last}"))
        } else {
            Ok(first)
        }
    };
    let ui_plan_text = billing(ui_plan, "plan")?;
    let ui_review_text = billing(ui_review, "review")?;
    let fallback_label = |spec: &Value, gate: &str, primary: &Value| -> Result<String, String> {
        let mut text = required_text(spec, "route")?;
        let base = effort_text(primary, tiers(gate), false)?;
        let raised = effort_text(spec, tiers(gate), false)?;
        if raised != base {
            text.push_str(&format!(" at {raised}"));
        }
        Ok(text)
    };
    let mut plan_fallbacks: Vec<String> = Vec::new();
    for spec in plan_specs.iter().skip(1) {
        let text = fallback_label(spec, "plan", plan_spec)?;
        if !plan_fallbacks.contains(&text) {
            plan_fallbacks.push(text);
        }
    }
    let plan_fallback = if plan_fallbacks.is_empty() {
        String::new()
    } else {
        format!("; last-resort {}", plan_fallbacks.join("; "))
    };
    let mut reviewer_fallbacks: Vec<String> = Vec::new();
    for (specs, gate, primary) in [
        (&review_specs, "review", review_spec),
        (&security_specs, "security", security_spec),
        (&epoch_specs, "epoch", epoch_spec),
    ] {
        for spec in specs.iter().skip(1) {
            let text = fallback_label(spec, gate, primary)?;
            if !reviewer_fallbacks.contains(&text) {
                reviewer_fallbacks.push(text);
            }
        }
    }
    let reviewer_fallback = if reviewer_fallbacks.is_empty() {
        String::new()
    } else {
        format!("; last-resort {}", reviewer_fallbacks.join("; "))
    };
    let conductor_fallback = if conductor_routes.len() > 1 {
        let extras: Vec<String> = conductor_routes
            .iter()
            .skip(1)
            .map(|route| route.route.clone())
            .collect();
        format!("; last-resort {}", extras.join("; "))
    } else {
        String::new()
    };
    let start_fallback = if conductor_routes.len() > 1 {
        let fallbacks: Vec<String> = conductor_routes
            .iter()
            .skip(1)
            .map(|fallback| {
                format!(
                    "`{}` `{}` `{}`",
                    fallback.driver_kind, fallback.model, fallback.effort
                )
            })
            .collect();
        format!(
            "; last-resort {} only after all live `{}` accounts are exhausted",
            fallbacks.join(" / "),
            conductor.driver_kind
        )
    } else {
        String::new()
    };
    let rows = [
        "Four roles, one model each, no substitution:".to_string(),
        String::new(),
        "| Role | Model and effort | Path |".to_string(),
        "|---|---|---|".to_string(),
        format!(
            "| Conductor | {} `{}`, `{}` always (never `{}` or other){} | this T3 Code thread (`{}`) |",
            conductor.label,
            conductor.model,
            conductor.effort,
            other,
            conductor_fallback,
            conductor.driver_kind
        ),
        format!(
            "| Architect & Planner | {} `{}`, {}{} | `delegate_task` (`{}`), then `gate.sh plan --record` |",
            required_text(planner, "label")?,
            required_text(planner, "model")?,
            effort_text(plan_spec, tiers("plan"), false)?,
            plan_fallback,
            required_text(planner, "driver_kind")?
        ),
        format!(
            "| Implementer | {} `{}`, `variant: {}` always | `scripts/implement.sh`, mechanical runner, no OS sandbox; sole implementer, no fallback |",
            implementer.label, implementer.pinned, implementer.effort
        ),
        {
            let review_text = effort_text(review_spec, tiers("review"), false)?;
            let security_text = effort_text(security_spec, tiers("security"), false)?;
            let epoch_text = effort_text(epoch_spec, tiers("epoch"), false)?;
            let duties = if review_text == security_text {
                format!("review/security {review_text}; epoch {epoch_text}")
            } else {
                format!("review {review_text}; security {security_text}; epoch {epoch_text}")
            };
            format!(
                "| Reviewer, Security & Epoch | {} `{}`, {}{} | `delegate_task` (`{}`), then `gate.sh <gate> --record` |",
                required_text(reviewer, "label")?,
                required_text(reviewer, "model")?,
                duties,
                reviewer_fallback,
                required_text(reviewer, "driver_kind")?
            )
        },
        String::new(),
        "- **Dynamic `driver_kind` failover:** call `orchestrator_capabilities`; use only live `providerInstanceId` serial IDs (no display names or emails). Ordered primary-first failover: on `usage_limit` `task_cancel` and re-dispatch a fresh `delegate_task` on the next live instance of that tier; never cross a `driver_kind` or model within a tier, never ask. A fallback tier applies only after every live earlier-tier instance logged `usage_limit` (or has none); a refusal never unlocks it. When every live pair is tried, log `blocked` (exit 3), record `STATUS: blocked external — <model> quota exhausted; waiting for reset` with `Routes tried:`, stop cleanly.".to_string(),
        format!(
            "- **Start check (MUST):** session must be {} at `{}` in T3 Code; any other model or effort stops{}. {} never conducts: runs only its brief, no gate, premerge, git mutation or PR.",
            conductor.label, conductor.effort, start_fallback, non_conductor
        ),
        {
            let suite = if ui_plan_text == ui_review_text {
                format!("UI plan and UI review: {ui_plan_text}")
            } else {
                format!("UI plan: {ui_plan_text}; UI review: {ui_review_text}")
            };
            format!(
                "- **Frontend & UI routing (`--ui`, plan and review only):** with `--ui` and `Scope: ui` the gate uses this {}-tier chain in priority order: {}. A tier needs a live `orchestrator_capabilities` instance of its `driver_kind` running its model; zero-instance routes are skipped; a fallback tier only after every live earlier-tier instance logged `usage_limit`. {}. If every tier is exhausted, log `blocked` (exit 3) and never use another model.",
                ui_plan.len(),
                ui_names,
                suite
            )
        },
    ];
    let mut lines = vec![START.to_string()];
    lines.extend(rows);
    lines.push(END.to_string());
    Ok(lines.join("\n"))
}

/// Replace the frontmatter description and the routing block of `SKILL.md`.
pub fn render_skill(text: &str, cfg: &Value) -> Result<String, String> {
    let description = describe(cfg)?;
    if description.chars().count() > MAX_DESC
        || description.contains('\'')
        || description.contains('\n')
    {
        return Err(format!(
            "description must be one single-quoted line of at most {MAX_DESC} characters"
        ));
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim() == START)
        .map(|(index, _)| index)
        .collect();
    let ends: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim() == END)
        .map(|(index, _)| index)
        .collect();
    if starts.len() != 1 || ends.len() != 1 {
        return Err(
            "SKILL.md must hold exactly one routing:start and one routing:end marker".to_string(),
        );
    }
    let (top, bottom) = (starts[0], ends[0]);
    if bottom < top {
        return Err("routing markers are out of order".to_string());
    }
    let hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("description: '"))
        .map(|(index, _)| index)
        .collect();
    if hits.len() != 1 {
        return Err(
            "SKILL.md needs exactly one single-quoted frontmatter description line".to_string(),
        );
    }
    let mut rendered: Vec<String> = lines.iter().map(|line| (*line).to_string()).collect();
    rendered[hits[0]] = format!("description: '{description}'");
    let block: Vec<String> = render_block(cfg)?.split('\n').map(str::to_string).collect();
    rendered.splice(top..=bottom, block);
    let out = rendered.join("\n");
    let encoded = pyjson::encode_utf8(&out)?;
    if encoded.len() > MAX_SKILL {
        return Err(format!(
            "rendered SKILL.md is {} bytes (max {MAX_SKILL})",
            encoded.len()
        ));
    }
    Ok(out)
}

/// Re-pin the `model` field of `opencode/opencode.json`, keeping its layout.
pub fn render_opencode(text: &str, cfg: &Value) -> Result<String, String> {
    let problem = "opencode/opencode.json is not valid JSON".to_string();
    let data = pyjson::loads_cpython(text).map_err(|_| problem.clone())?;
    let Some(agents) = data.get("agents").filter(|value| value.is_object()) else {
        return Err("opencode/opencode.json needs an agents.implementer entry".to_string());
    };
    if agents.get("implementer").is_none() {
        return Err("opencode/opencode.json needs an agents.implementer entry".to_string());
    }
    let pinned = implementer(cfg)?.pinned;
    if data.get("model").and_then(Value::as_str) == Some(pinned.as_str()) {
        return Ok(text.to_string());
    }
    let mut updated = data;
    if let Some(map) = updated.as_object_mut() {
        map.insert("model".to_string(), Value::String(pinned));
    }
    let rendered = pyjson::dumps(
        &updated,
        &DumpOpts {
            indent: Some(1),
            escape_lone_surrogates: true,
            ..DumpOpts::default()
        },
    );
    Ok(format!("{rendered}\n"))
}

/// One derived file: its path, what is on disk and what `routing.json` wants.
#[derive(Debug, Clone)]
pub struct Derived {
    pub path: PathBuf,
    pub current: String,
    pub wanted: String,
}

/// Render both derived files of `skill_dir` and report their drift.
pub fn inspect(skill_dir: &Path) -> Result<(Value, Vec<Derived>), String> {
    let base = abspath(skill_dir);
    let cfg = load(&base)?;
    let mut pairs = Vec::new();
    for (relative, render) in [
        (
            "opencode/opencode.json",
            render_opencode as fn(&str, &Value) -> Result<String, String>,
        ),
        (
            "SKILL.md",
            render_skill as fn(&str, &Value) -> Result<String, String>,
        ),
    ] {
        let path = base.join(relative);
        let current = read(&path)?;
        let wanted = render(&current, &cfg)?;
        pairs.push(Derived {
            path,
            current,
            wanted,
        });
    }
    Ok((cfg, pairs))
}

/// Atomically replace `path` with `text` (temp file in the same directory).
pub fn write(path: &Path, text: &str) -> Result<(), String> {
    let name = basename(path);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let tmp = dir.join(format!(
        ".routing-{}.{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let fail = |error: &std::io::Error| format!("cannot write {name}: {}", os_error(error, &tmp));
    let bytes = pyjson::encode_utf8(text)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|error| fail(&error))?;
    let written = file.write_all(bytes.as_bytes());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(fail(&error));
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(fail(&error));
    }
    Ok(())
}

/// Rewrite any derived file that drifted from `routing.json`.
pub fn sync(skill_dir: &Path) -> Result<Value, String> {
    let (cfg, pairs) = inspect(skill_dir)?;
    for pair in &pairs {
        if pair.current != pair.wanted {
            write(&pair.path, &pair.wanted)?;
        }
    }
    Ok(cfg)
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

fn tsv(fields: &[&str]) -> String {
    fields.join("\t")
}

/// `print()` one line.
///
/// CPython encodes the whole argument before writing it, so a lone surrogate
/// fails here with its codec message, after the lines already printed.
fn emit(line: &str) -> Result<(), String> {
    let bytes = pyjson::encode_utf8(line)?;
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(bytes.as_bytes());
    let _ = stdout.write_all(b"\n");
    Ok(())
}

/// Run one `ds-skills routing --skill-dir DIR <cmd>` invocation.
///
/// Returns the shell exit code: 0 success, 1 `check` drift, 2 usage or
/// validation error (one `routing_lib: ...` line on stderr).
pub fn cli(skill_dir: &Path, args: &[String]) -> u8 {
    match dispatch(skill_dir, args) {
        Ok(code) => code,
        Err(problem) => {
            eprintln!("routing_lib: {problem}");
            2
        }
    }
}

fn dispatch(skill_dir: &Path, args: &[String]) -> Result<u8, String> {
    let command = args.first().map(String::as_str).unwrap_or("");
    let rest = args.get(1..).unwrap_or_default();
    match command {
        "check" => {
            let (_, pairs) = inspect(skill_dir)?;
            let drifted: Vec<String> = pairs
                .iter()
                .filter(|pair| pair.current != pair.wanted)
                .map(|pair| pair.path.display().to_string())
                .collect();
            if drifted.is_empty() {
                Ok(0)
            } else {
                eprintln!("routing_lib: drifted: {}", drifted.join(", "));
                Ok(1)
            }
        }
        "sync" => {
            sync(skill_dir)?;
            Ok(0)
        }
        "check-triggers" => {
            if rest.len() != 2 || rest[1].is_empty() {
                return Err("check-triggers needs GATE and a non-empty RAW".to_string());
            }
            emit(&parse_triggers(&rest[0], &rest[1])?.join(","))?;
            Ok(0)
        }
        "opencode-config" => {
            let path = abspath(skill_dir).join("opencode").join("opencode.json");
            let text = render_opencode(&read(&path)?, &load(skill_dir)?)?;
            let bytes = pyjson::encode_utf8(&text)?;
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(bytes.as_bytes());
            if !text.ends_with('\n') {
                let _ = stdout.write_all(b"\n");
            }
            let _ = stdout.flush();
            Ok(0)
        }
        _ => {
            let cfg = load(skill_dir)?;
            match command {
                "impl-tsv" => {
                    let imp = implementer(&cfg)?;
                    let max_cost = imp.max_cost_text();
                    emit(&tsv(&[
                        &imp.route,
                        &imp.provider,
                        &imp.model,
                        &imp.model_id,
                        &imp.effort,
                        &imp.pinned,
                        &imp.driver_kind,
                        &max_cost,
                    ]))?;
                    Ok(0)
                }
                "gate-tsv" if rest.len() == 1 => {
                    for contract in gate_contracts(&cfg, &rest[0], false)? {
                        emit(&tsv(&contract.fields()))?;
                    }
                    Ok(0)
                }
                "ui-gate-tsv" if rest.len() == 1 => {
                    for contract in gate_contracts(&cfg, &rest[0], true)? {
                        emit(&tsv(&contract.fields()))?;
                    }
                    Ok(0)
                }
                "conductor-tsv" => {
                    for cond in conductor_routes(&cfg)? {
                        emit(&tsv(&[
                            &cond.provider,
                            &cond.route,
                            &cond.model,
                            &cond.option_key,
                            &cond.effort,
                            &cond.label,
                            &cond.driver_kind,
                        ]))?;
                    }
                    Ok(0)
                }
                "effort" if matches!(rest.len(), 2..=4) => {
                    let trigger = rest.len() >= 3 && !matches!(rest[2].as_str(), "" | "0");
                    let route = rest.get(3).map(String::as_str);
                    emit(&effort_for(
                        &cfg, &rest[0], &rest[1], trigger, false, route,
                    )?)?;
                    Ok(0)
                }
                "ui-effort" if matches!(rest.len(), 2..=4) => {
                    let trigger = rest.len() >= 3 && !matches!(rest[2].as_str(), "" | "0");
                    let route = rest.get(3).map(String::as_str);
                    emit(&effort_for(&cfg, &rest[0], &rest[1], trigger, true, route)?)?;
                    Ok(0)
                }
                _ => {
                    eprintln!("{USAGE}");
                    Ok(2)
                }
            }
        }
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
                "ds-routing-unit-{}-{label}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("temp dir");
            Self { path }
        }

        fn with_cfg(label: &str, cfg: &Value) -> Self {
            let temp = Self::new(label);
            let text = serde_json::to_string_pretty(cfg).expect("serialize");
            fs::write(temp.path.join("routing.json"), text).expect("write routing.json");
            temp
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn production() -> Value {
        load(&skill()).expect("production routing.json validates")
    }

    fn rejected(label: &str, cfg: &Value) {
        let temp = Temp::with_cfg(label, cfg);
        assert!(load(&temp.path).is_err(), "{label}: load must reject");
    }

    fn pending_route() -> Value {
        json!({
            "label": "Pending Tier",
            "provider": "pending-provider",
            "model": null,
            "option_key": null,
            "driver_kind": "pending-driver"
        })
    }

    #[test]
    fn load_accepts_single_object_and_ordered_array_gates() {
        let cfg = production();
        let opencode = &cfg["routes"]["neon_opencode"];
        assert_eq!(opencode["label"], json!("Gemini 4 Neon (OpenCode)"));
        assert_eq!(opencode["provider"], json!("google-ai-plan"));
        assert_eq!(opencode["model"], json!("google-ai-plan/gemini-4-neon"));
        assert_eq!(opencode["option_key"], json!("variant"));
        assert_eq!(opencode["driver_kind"], json!("opencode"));
        for absent in ["model_id", "max_cost_usd", "executed_model_suffix"] {
            assert!(opencode.get(absent).is_none(), "neon_opencode has {absent}");
        }
        assert_eq!(cfg["conductor"]["route"], json!("neon"));
        assert_eq!(cfg["conductor"]["effort"], json!("medium"));
        assert_eq!(cfg["conductor"]["fallbacks"], json!(["neon_opencode"]));
        assert_eq!(
            cfg["implementer"],
            json!({"route": "deepseek", "effort": "high"})
        );
        for gate in GATES {
            let specs = cfg["gates"][gate].as_array().expect("gate array");
            assert_eq!(specs.len(), 2, "gate {gate} has two tiers");
            assert_eq!(specs[0]["route"], json!("neon"));
            assert_eq!(specs[1]["route"], json!("neon_opencode"));
            assert_eq!(specs[0]["efforts"], specs[1]["efforts"]);
            assert_eq!(
                specs[0].get("trigger_effort"),
                specs[1].get("trigger_effort")
            );
        }
        for gate in UI_GATES {
            let specs = cfg["ui_gates"][gate].as_array().expect("ui gate array");
            assert_eq!(specs.len(), 2, "ui gate {gate} has two tiers");
            assert_eq!(specs[0]["route"], json!("neon"));
            assert_eq!(specs[1]["route"], json!("neon_opencode"));
            assert_eq!(specs[0]["efforts"], specs[1]["efforts"]);
            assert_eq!(
                specs[0].get("trigger_effort"),
                specs[1].get("trigger_effort")
            );
        }
        assert_eq!(
            cfg["routes"]["neon"],
            json!({
                "label": "Gemini 4 Neon",
                "provider": "google-antigravity",
                "model": "gemini-4-neon",
                "option_key": "thought_level",
                "driver_kind": "antigravity",
                "executed_model_suffix": "-{effort}"
            })
        );

        // Backward compatibility: every `gates.<gate>` may still be a single
        // gate-spec object.
        let mut single = production();
        for gate in GATES {
            let first = single["gates"][gate][0].clone();
            single["gates"][gate] = first;
        }
        let temp = Temp::with_cfg("single-gates", &single);
        let loaded = load(&temp.path).expect("single-object gates still load");
        assert_eq!(loaded["gates"]["plan"]["route"], json!("neon"));

        // A catalog-pending fallback stays valid in a gate chain (skipped at runtime).
        let mut pending_fallback = production();
        pending_fallback["routes"]["pt"] = pending_route();
        pending_fallback["gates"]["plan"][1]["route"] = json!("pt");
        let temp = Temp::with_cfg("pending-fallback", &pending_fallback);
        assert!(load(&temp.path).is_ok(), "pending fallback is accepted");
    }

    #[test]
    fn load_rejects_malformed_gate_chains_and_role_fallbacks() {
        let mut empty_gate = production();
        empty_gate["gates"]["plan"] = json!([]);
        rejected("empty gate array", &empty_gate);

        let mut dup_gate = production();
        dup_gate["gates"]["review"][1]["route"] = json!("neon");
        rejected("duplicate gate route", &dup_gate);

        let mut pending_primary = production();
        pending_primary["routes"]["pt"] = pending_route();
        pending_primary["gates"]["security"] = json!([
            {"route": "pt", "efforts": {"high": "medium"}, "trigger_effort": "high"},
            {"route": "neon", "efforts": {"high": "medium"}, "trigger_effort": "high"}
        ]);
        rejected("pending gate primary", &pending_primary);

        let mut model_id_fallback = production();
        model_id_fallback["gates"]["plan"][1]["route"] = json!("deepseek");
        rejected("model_id gate fallback", &model_id_fallback);

        let mut falling_effort = production();
        falling_effort["gates"]["security"][0]["efforts"]["high"] = json!("high");
        falling_effort["gates"]["security"][1]["efforts"]["high"] = json!("medium");
        rejected("non-monotonic gate fallback effort", &falling_effort);

        let mut falling_ui_effort = production();
        falling_ui_effort["ui_gates"]["review"][0]["efforts"]["high"] = json!("high");
        falling_ui_effort["ui_gates"]["review"][1]["efforts"]["high"] = json!("medium");
        rejected("non-monotonic ui fallback effort", &falling_ui_effort);

        let mut empty_fallbacks = production();
        empty_fallbacks["conductor"]["fallbacks"] = json!([]);
        rejected("empty conductor fallbacks", &empty_fallbacks);

        let mut dup_fallbacks = production();
        dup_fallbacks["conductor"]["fallbacks"] = json!(["neon_opencode", "neon_opencode"]);
        rejected("duplicate conductor fallback", &dup_fallbacks);

        let mut self_fallback = production();
        self_fallback["conductor"]["fallbacks"] = json!(["neon"]);
        rejected("self referential conductor fallback", &self_fallback);

        let mut pending_fallback = production();
        pending_fallback["routes"]["pt"] = pending_route();
        pending_fallback["conductor"]["fallbacks"] = json!(["pt"]);
        rejected("pending conductor fallback", &pending_fallback);

        let mut model_id_fallback = production();
        model_id_fallback["conductor"]["fallbacks"] = json!(["deepseek"]);
        rejected("model_id conductor fallback", &model_id_fallback);

        let mut unknown_fallback = production();
        unknown_fallback["conductor"]["fallbacks"] = json!(["ghost"]);
        rejected("unknown conductor fallback", &unknown_fallback);

        let mut impl_fallback = production();
        impl_fallback["implementer"]["fallbacks"] = json!(["neon_opencode"]);
        rejected("implementer fallback", &impl_fallback);
    }

    #[test]
    fn runtime_queries_resolve_per_route_contracts_and_efforts() {
        let cfg = production();
        let plan = gate_contracts(&cfg, "plan", false).expect("plan contracts");
        assert_eq!(plan.len(), 2);
        assert_eq!(
            plan[0],
            Contract {
                provider: "google-antigravity".into(),
                route: "neon".into(),
                model: "gemini-4-neon".into(),
                option_key: "thought_level".into(),
                driver_kind: "antigravity".into(),
            }
        );
        assert_eq!(
            plan[1],
            Contract {
                provider: "google-ai-plan".into(),
                route: "neon_opencode".into(),
                model: "google-ai-plan/gemini-4-neon".into(),
                option_key: "variant".into(),
                driver_kind: "opencode".into(),
            }
        );
        let ui_plan = gate_contracts(&cfg, "plan", true).expect("ui plan contracts");
        assert_eq!(ui_plan, plan);
        assert_eq!(
            gate_contracts(&cfg, "review", false)
                .expect("review contracts")
                .iter()
                .map(|contract| contract.route.as_str())
                .collect::<Vec<_>>(),
            vec!["neon", "neon_opencode"]
        );
        assert_eq!(
            gate_contracts(&cfg, "security", false)
                .expect("security contracts")
                .iter()
                .map(|contract| contract.route.as_str())
                .collect::<Vec<_>>(),
            vec!["neon", "neon_opencode"]
        );
        assert_eq!(
            gate_contracts(&cfg, "epoch", false)
                .expect("epoch contracts")
                .iter()
                .map(|contract| contract.route.as_str())
                .collect::<Vec<_>>(),
            vec!["neon", "neon_opencode"]
        );

        assert_eq!(
            spec_for(&cfg, "plan", false, Some("neon_opencode"))
                .expect("fallback spec")
                .get("route"),
            Some(&json!("neon_opencode"))
        );
        assert_eq!(
            spec_for(&cfg, "plan", false, None)
                .expect("primary spec")
                .get("route"),
            Some(&json!("neon"))
        );
        assert_eq!(
            spec_for(&cfg, "review", true, Some("neon_opencode"))
                .expect("ui fallback spec")
                .get("route"),
            Some(&json!("neon_opencode"))
        );
        assert_eq!(
            spec_for(&cfg, "review", true, None)
                .expect("ui primary spec")
                .get("route"),
            Some(&json!("neon"))
        );
        assert_eq!(
            effort_for(&cfg, "plan", "medium", false, false, Some("neon_opencode")),
            Ok("medium".to_string())
        );
        assert_eq!(
            effort_for(&cfg, "plan", "medium", true, false, Some("neon_opencode")),
            Ok("high".to_string())
        );
        assert_eq!(
            effort_for(&cfg, "epoch", "high", false, false, Some("neon_opencode")),
            Ok("high".to_string())
        );
        assert_eq!(
            effort_for(&cfg, "plan", "medium", false, true, Some("neon_opencode")),
            Ok("medium".to_string())
        );
        assert_eq!(
            effort_for(&cfg, "plan", "medium", true, true, Some("neon_opencode")),
            Ok("high".to_string())
        );
        assert_eq!(
            allowed_efforts_for(&cfg, "plan", "medium", false, Some("neon_opencode")),
            Ok(BTreeSet::from(["high".to_string(), "medium".to_string()]))
        );
        assert_eq!(
            allowed_efforts_for(&cfg, "security", "high", false, Some("neon_opencode")),
            Ok(BTreeSet::from(["high".to_string(), "medium".to_string()]))
        );
        assert_eq!(
            allowed_efforts_for(&cfg, "epoch", "high", false, Some("neon_opencode")),
            Ok(BTreeSet::from(["high".to_string()]))
        );
        assert_eq!(
            allowed_efforts_for(&cfg, "plan", "medium", true, Some("neon_opencode")),
            Ok(BTreeSet::from(["high".to_string(), "medium".to_string()]))
        );

        // Single-object gates resolve through the same runtime queries.
        let mut single = production();
        for gate in GATES {
            let first = single["gates"][gate][0].clone();
            single["gates"][gate] = first;
        }
        assert_eq!(
            gate_contracts(&single, "plan", false)
                .expect("contracts")
                .len(),
            1
        );
        assert_eq!(
            spec_for(&single, "plan", false, Some("neon"))
                .expect("spec")
                .get("route"),
            Some(&json!("neon"))
        );
        assert_eq!(
            effort_for(&single, "epoch", "high", false, false, Some("neon")),
            Ok("high".to_string())
        );
    }

    #[test]
    fn conductor_routes_returns_primary_then_fallbacks_at_conductor_effort() {
        let cfg = production();
        let primary = conductor(&cfg).expect("conductor");
        assert_eq!(primary.route, "neon");
        assert_eq!(primary.effort, "medium");
        let routes = conductor_routes(&cfg).expect("conductor routes");
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0], primary);
        assert_eq!(routes[1].route, "neon_opencode");
        assert_eq!(routes[1].label, "Gemini 4 Neon (OpenCode)");
        assert_eq!(routes[1].provider, "google-ai-plan");
        assert_eq!(routes[1].model, "google-ai-plan/gemini-4-neon");
        assert_eq!(routes[1].option_key, "variant");
        assert_eq!(routes[1].driver_kind, "opencode");
        assert_eq!(routes[1].effort, primary.effort);

        let mut no_fallbacks = production();
        no_fallbacks["conductor"]
            .as_object_mut()
            .expect("object")
            .remove("fallbacks");
        let single = conductor_routes(&no_fallbacks).expect("primary only");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].route, "neon");
    }

    #[test]
    fn gate_specs_rejects_single_object_ui_gates() {
        let mut cfg = production();
        cfg["ui_gates"]["plan"] = cfg["ui_gates"]["plan"][0].clone();
        assert!(gate_specs(&cfg, "plan", true).is_err());
        assert!(gate_contracts(&cfg, "plan", true).is_err());

        let mut single = production();
        single["gates"]["plan"] = single["gates"]["plan"][0].clone();
        assert!(gate_specs(&single, "plan", false).is_ok());
        assert!(gate_contracts(&single, "plan", false).is_ok());
    }

    #[test]
    fn render_block_lists_every_conductor_fallback_in_start_check() {
        let mut cfg = production();
        cfg["routes"]["alt_code"] = json!({
            "label": "Alt OpenCode Fallback",
            "provider": "alt-fallback",
            "model": "alt-open-code-1",
            "option_key": "variant",
            "driver_kind": "opencode"
        });
        cfg["conductor"]["fallbacks"] = json!(["neon_opencode", "alt_code"]);
        let block = render_block(&cfg).expect("block");
        let start = block
            .lines()
            .find(|line| line.contains("Start check (MUST):"))
            .expect("start check line");
        assert!(
            start.contains(
                "`opencode` `google-ai-plan/gemini-4-neon` `medium` / `opencode` `alt-open-code-1` `medium`"
            ),
            "{start}"
        );
    }

    #[test]
    fn describe_and_render_skill_stay_within_budgets() {
        let text = fs::read_to_string(skill().join("SKILL.md")).expect("SKILL.md");
        let cfg = production();
        let description = describe(&cfg).expect("description");
        assert!(
            description.chars().count() <= MAX_DESC,
            "production description is {} chars",
            description.chars().count()
        );
        assert!(
            description.contains("UI neon>neon_opencode"),
            "{description}"
        );
        assert!(
            description.contains("fallback neon_opencode"),
            "{description}"
        );
        let rendered = render_skill(&text, &cfg).expect("production SKILL.md renders");
        assert!(
            rendered.len() <= MAX_SKILL,
            "production SKILL.md is {} bytes",
            rendered.len()
        );
        let block = render_block(&cfg).expect("production block");
        assert!(block.starts_with(START));
        assert!(block.contains("2-tier chain"));
        assert!(!block.contains("Non-UI gates keep the single route"));
        assert!(block.contains("fallback"));
        assert!(block.starts_with(&format!(
            "{START}\nFour roles, one model each, no substitution:"
        )));

        // An alternate routing config with other labels and mixed gate shapes
        // still renders inside both budgets.
        let mut alt = production();
        alt["routes"]["neon"]["label"] = json!("Alt Planner");
        alt["routes"]["neon"]["provider"] = json!("alt-provider");
        alt["routes"]["neon"]["model"] = json!("alt-plan-1");
        alt["routes"]["neon"]["driver_kind"] = json!("alt-plan-driver");
        alt["routes"]["alt_review"] = json!({
            "label": "Alt Reviewer",
            "provider": "alt-reviewer",
            "model": "alt-review-1",
            "option_key": "effort",
            "driver_kind": "alt-review-driver"
        });
        alt["routes"]["alt_code"] = json!({
            "label": "Alt OpenCode Fallback",
            "provider": "alt-fallback",
            "model": "alt-open-code-1",
            "option_key": "variant",
            "driver_kind": "opencode"
        });
        alt["conductor"]["fallbacks"] = json!(["alt_code"]);
        alt["gates"]["review"] = json!([{
            "route": "alt_review",
            "efforts": {"low": "medium", "medium": "medium", "high": "medium"},
            "trigger_effort": "high"
        }]);
        alt["gates"]["security"] = json!([
            {"route": "alt_review", "efforts": {"high": "medium"}, "trigger_effort": "high"},
            {"route": "alt_code", "efforts": {"high": "medium"}, "trigger_effort": "high"}
        ]);
        alt["gates"]["epoch"] = json!([{
            "route": "alt_review",
            "efforts": {"medium": "high", "high": "high"}
        }]);
        alt["ui_gates"]["plan"][1]["route"] = json!("alt_code");
        alt["ui_gates"]["review"][1]["route"] = json!("alt_code");
        let description = describe(&alt).expect("alt description");
        assert!(
            description.chars().count() <= MAX_DESC,
            "alt description is {} chars: {description}",
            description.chars().count()
        );
        let rendered = render_skill(&text, &alt).expect("alt SKILL.md renders");
        assert!(
            rendered.len() <= MAX_SKILL,
            "alt SKILL.md is {} bytes",
            rendered.len()
        );
    }
}
