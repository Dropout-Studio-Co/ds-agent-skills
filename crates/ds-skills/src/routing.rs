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
#[cfg(unix)]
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

const USAGE: &str = "usage: routing_lib.py <check|sync|check-triggers GATE RAW|opencode-config [route]|impl-tsv|gate-tsv GATE|ui-gate-tsv GATE|conductor-tsv|effort GATE TIER [trigger] [route]|ui-effort GATE TIER [trigger] [route]>";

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
    let implementer_spec = cfg.get("implementer").filter(|value| value.is_object());
    if let Some(fallbacks) = implementer_spec.and_then(|value| value.get("fallbacks")) {
        let problem =
            "implementer fallbacks must be a non-empty list of unique active implementer routes";
        let Some(items) = fallbacks.as_array().filter(|items| !items.is_empty()) else {
            return Err(problem.to_string());
        };
        let implementer_route = implementer_spec.and_then(|value| as_text(value.get("route")));
        let mut seen: Vec<&str> = Vec::new();
        for item in items {
            let Some(name) = item.as_str() else {
                return Err(problem.to_string());
            };
            if implementer_route == Some(name) {
                return Err("implementer fallbacks must not name the implementer route".to_string());
            }
            if seen.contains(&name) {
                return Err("implementer fallbacks must be unique".to_string());
            }
            let Some(route) = routes.get(name).filter(|route| route.is_object()) else {
                return Err(format!(
                    "implementer fallback route {} is not defined",
                    py_repr_str(name)
                ));
            };
            if pending(route) {
                return Err(format!(
                    "implementer fallback route {} is pending",
                    py_repr_str(name)
                ));
            }
            if route.get("max_cost_usd").is_none() {
                return Err(format!(
                    "implementer fallback route {} needs max_cost_usd",
                    py_repr_str(name)
                ));
            }
            if route.get("model_id").is_some() {
                if route.get("model").is_some() || route.get("option_key").is_some() {
                    return Err(format!(
                        "implementer fallback route {} cannot mix model_id with model or option_key",
                        py_repr_str(name)
                    ));
                }
                ident(
                    route.get("provider"),
                    &format!("implementer fallback {name} provider"),
                    true,
                )?;
                ident(
                    route.get("model_id"),
                    &format!("implementer fallback {name} model_id"),
                    true,
                )?;
            } else if as_text(route.get("driver_kind")) == Some("antigravity") {
                if missing_or_null(route, "model") || missing_or_null(route, "option_key") {
                    return Err(format!(
                        "implementer fallback route {} needs model and option_key",
                        py_repr_str(name)
                    ));
                }
            } else {
                return Err(format!(
                    "implementer fallback route {} must be a model_id route or an active antigravity route",
                    py_repr_str(name)
                ));
            }
            seen.push(name);
        }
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

/// Derived implementer route: the primary implementer or one ordered fallback.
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
    pub option_key: String,
    pub executed_model_suffix: String,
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

/// The primary implementer route.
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
        option_key: String::new(),
        executed_model_suffix: as_text(route.get("executed_model_suffix"))
            .unwrap_or("")
            .to_string(),
    })
}

/// The primary implementer route followed by every configured fallback, all
/// pinned to `implementer.effort`.
pub fn implementer_routes(cfg: &Value) -> Result<Vec<Implementer>, String> {
    let primary = implementer(cfg)?;
    let mut routes = vec![primary.clone()];
    let spec = cfg.get("implementer").filter(|value| value.is_object());
    let Some(fallbacks) = spec.and_then(|value| value.get("fallbacks")) else {
        return Ok(routes);
    };
    let items = fallbacks
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or_else(|| {
            "implementer fallbacks must be a non-empty list of unique active implementer routes"
                .to_string()
        })?;
    for item in items {
        let name = item.as_str().ok_or_else(|| {
            "implementer fallbacks must be a non-empty list of unique active implementer routes"
                .to_string()
        })?;
        let route = route_of(cfg, name)?;
        let provider = required_text(route, "provider")?;
        let (model_id, model, option_key) = if route.get("model_id").is_some() {
            let model_id = required_text(route, "model_id")?;
            let model = format!("{provider}/{model_id}");
            (model_id, model, String::new())
        } else {
            let model = required_text(route, "model")?;
            let option_key = required_text(route, "option_key")?;
            (model.clone(), model, option_key)
        };
        routes.push(Implementer {
            route: name.to_string(),
            provider,
            model_id,
            pinned: format!("{model}#{}", primary.effort),
            model,
            effort: primary.effort.clone(),
            driver_kind: required_text(route, "driver_kind")?,
            max_cost_usd: route
                .get("max_cost_usd")
                .cloned()
                .ok_or_else(|| "implementer route needs max_cost_usd".to_string())?,
            label: required_text(route, "label")?,
            option_key,
            executed_model_suffix: as_text(route.get("executed_model_suffix"))
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(routes)
}

/// Resolve `None` to the primary implementer or a named implementer route.
pub fn implementer_for(cfg: &Value, route: Option<&str>) -> Result<Implementer, String> {
    let routes = implementer_routes(cfg)?;
    match route {
        None => routes
            .into_iter()
            .next()
            .ok_or_else(|| "implementer must name an active route with model_id".to_string()),
        Some(name) => routes
            .into_iter()
            .find(|candidate| candidate.route == name)
            .ok_or_else(|| {
                format!(
                    "route {} is not a configured implementer route",
                    py_repr_str(name)
                )
            }),
    }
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
    let implementer_chain = implementer_routes(cfg)?;
    let implementer_fallback = if implementer_chain.len() > 1 {
        format!(
            "implement.sh, fallback {}",
            implementer_chain
                .iter()
                .skip(1)
                .map(|route| route.route.as_str())
                .collect::<Vec<_>>()
                .join(">")
        )
    } else {
        "implement.sh, no model fallback".to_string()
    };
    let plan_eff = effort_text(gate_spec(cfg, "plan")?, tiers("plan"), true)?;
    let review_eff = effort_text(gate_spec(cfg, "review")?, tiers("review"), true)?;
    let sec_eff = effort_text(gate_spec(cfg, "security")?, tiers("security"), true)?;
    let epoch_eff = effort_text(gate_spec(cfg, "epoch")?, tiers("epoch"), true)?;
    let roles_summary = if planner == conductor.label && reviewer == conductor.label {
        format!(
            "{} conducts ({} always), plans ({plan_eff}); {} {} implementer ({implementer_fallback}); {reviewer} review/security/epoch ({review_eff}, {sec_eff}, {epoch_eff})",
            conductor.label,
            capitalize(&conductor.effort),
            implementer.label,
            implementer.effort,
        )
    } else if planner == reviewer {
        format!(
            "{} conducts ({} always); {planner} plans ({plan_eff}), review/security/epoch ({review_eff}, {sec_eff}, {epoch_eff}); {} {} implementer ({implementer_fallback})",
            conductor.label,
            capitalize(&conductor.effort),
            implementer.label,
            implementer.effort,
        )
    } else {
        format!(
            "{} conducts ({} always); {planner} plans ({plan_eff}); {} {} implementer ({implementer_fallback}); {reviewer} review/security/epoch ({review_eff}, {sec_eff}, {epoch_eff})",
            conductor.label,
            capitalize(&conductor.effort),
            implementer.label,
            implementer.effort,
        )
    };
    Ok(format!(
        "ds-dev-protocol: Always on by default: all work, every harness, model, AI agent & T3 Code; opt-out: explicit, session-only, never global. {roles_summary}; UI {} (plan {}, review {}){}.",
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
    let implementer_chain = implementer_routes(cfg)?;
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
    let mut other_labels = vec![implementer.label.clone(), required_text(reviewer, "label")?];
    for fallback in implementer_chain.iter().skip(1) {
        other_labels.push(fallback.label.clone());
    }
    let mut non_conductor: Vec<String> = Vec::new();
    for candidate in &other_labels {
        if candidate != &conductor.label && !non_conductor.contains(candidate) {
            non_conductor.push(candidate.clone());
        }
    }
    let non_conductor = if non_conductor.is_empty() {
        implementer.label.clone()
    } else {
        non_conductor.join("/")
    };
    let implementer_fallback = if implementer_chain.len() > 1 {
        let extras: Vec<String> = implementer_chain
            .iter()
            .skip(1)
            .map(|fallback| {
                if fallback.option_key.is_empty() {
                    format!("{} `{}`", fallback.label, fallback.pinned)
                } else {
                    format!(
                        "{} `{}` (`delegate_task` on any live `{}` account, `{}: {}`, then `implement.sh --record-child`)",
                        fallback.label,
                        fallback.model,
                        fallback.driver_kind,
                        fallback.option_key,
                        fallback.effort
                    )
                }
            })
            .collect();
        format!("; fallbacks {}", extras.join("; "))
    } else {
        String::new()
    };
    let implementer_path = if implementer_chain.len() > 1 {
        "primary implementer, ordered fallback only when unavailable"
    } else {
        "sole implementer, no fallback"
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
            "| Implementer | {} `{}`, `variant: {}` always{} | `scripts/implement.sh`, mechanical runner, no OS sandbox; {} |",
            implementer.label,
            implementer.pinned,
            implementer.effort,
            implementer_fallback,
            implementer_path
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
        format!(
            "- **Parent-vs-child priority & exhaustion failover:** use only live `orchestrator_capabilities` `providerInstanceId` serial IDs (no names/emails). Conductor stays pinned to `{}`; child gates run their `routing.json` chain priority-first (no parent `driver_kind` pin). Never switch on transient errors, safety refusals, or role transitions. On `usage_limit`, `task_cancel` and re-dispatch within the tier; only full live current-tier exhaustion unlocks the next tier, with no oscillation back. Exhausted: log `blocked` (exit 3), record `STATUS: blocked external — <model> quota exhausted; waiting for reset` + `Routes tried:`, stop.",
            conductor.driver_kind
        ),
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
                "- **Frontend & UI routing (`--ui`, plan/review):** `Scope: ui` uses this {}-tier chain: {}. Zero-instance routes skip; later tiers need full earlier-tier `usage_limit`. {}. Exhausted: log `blocked` (exit 3), no other model.",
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

/// Re-pin the `model` field of `opencode/opencode.json` to the primary
/// implementer, keeping its layout.
pub fn render_opencode(text: &str, cfg: &Value) -> Result<String, String> {
    render_opencode_for(text, cfg, None)
}

/// Re-pin the `model` field of `opencode/opencode.json` to the primary or a
/// named implementer route, keeping its layout.
pub fn render_opencode_for(text: &str, cfg: &Value, route: Option<&str>) -> Result<String, String> {
    let problem = "opencode/opencode.json is not valid JSON".to_string();
    let data = pyjson::loads_cpython(text).map_err(|_| problem.clone())?;
    let Some(agents) = data.get("agents").filter(|value| value.is_object()) else {
        return Err("opencode/opencode.json needs an agents.implementer entry".to_string());
    };
    if agents.get("implementer").is_none() {
        return Err("opencode/opencode.json needs an agents.implementer entry".to_string());
    }
    let imp = implementer_for(cfg, route)?;
    if !imp.option_key.is_empty() {
        return Err(format!(
            "route {} is not an opencode implementer route",
            py_repr_str(&imp.route)
        ));
    }
    let pinned = imp.pinned;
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
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(&tmp).map_err(|error| fail(&error))?;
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

/// One 8-column `impl-tsv` line per configured implementer route, in priority order.
fn implementer_tsv_lines(cfg: &Value) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for imp in implementer_routes(cfg)? {
        let max_cost = imp.max_cost_text();
        lines.push(tsv(&[
            &imp.route,
            &imp.provider,
            &imp.model,
            &imp.model_id,
            &imp.effort,
            &imp.pinned,
            &imp.driver_kind,
            &max_cost,
        ]));
    }
    Ok(lines)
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
            if rest.len() > 1 {
                return Err("opencode-config takes at most one route".to_string());
            }
            let route = rest.first().map(String::as_str);
            let path = abspath(skill_dir).join("opencode").join("opencode.json");
            let text = render_opencode_for(&read(&path)?, &load(skill_dir)?, route)?;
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
                    for line in implementer_tsv_lines(&cfg)? {
                        emit(&line)?;
                    }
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

    fn v(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn with_cfg(cfg: &Value) -> Result<Value, String> {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "dsr-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("routing.json"), serde_json::to_string(cfg).unwrap()).unwrap();
        let r = load(&p);
        let _ = fs::remove_dir_all(&p);
        r
    }

    fn production() -> Value {
        load(&skill()).unwrap()
    }

    fn pending_route() -> Value {
        let raw = r#"{"label":"Pending Tier","provider":"pending-provider","model":null,"option_key":null,"driver_kind":"pending-driver"}"#;
        v(raw)
    }

    fn routes_for(cfg: &Value, gate: &str, ui: bool) -> Vec<String> {
        let contracts = gate_contracts(cfg, gate, ui).unwrap();
        contracts.into_iter().map(|c| c.route).collect()
    }

    fn single_gates() -> Value {
        let mut cfg = production();
        for gate in GATES {
            let first = cfg["gates"][gate][0].clone();
            cfg["gates"][gate] = first;
        }
        cfg
    }

    #[test]
    fn load_accepts_single_object_and_ordered_array_gates() {
        let cfg = production();
        let opencode = r#"{"label":"Gemini 4 Neon (OpenCode)","provider":"google-ai-plan","model":"google-ai-plan/gemini-4-neon","option_key":"variant","driver_kind":"opencode"}"#;
        assert_eq!(cfg["routes"]["neon_opencode"], v(opencode));
        for absent in ["model_id", "max_cost_usd", "executed_model_suffix"] {
            assert!(cfg["routes"]["neon_opencode"].get(absent).is_none());
        }
        let conductor = r#"{"route":"neon","effort":"medium","fallbacks":["neon_opencode"]}"#;
        assert_eq!(cfg["conductor"], v(conductor));
        let implementer = r#"{"route":"deepseek","effort":"high","fallbacks":["helium_opencode","helium_antigravity"]}"#;
        assert_eq!(cfg["implementer"], v(implementer));
        let helium = r#"{"label":"Gemini 4 Helium","provider":"google-ai-plan","model_id":"gemini-helium","driver_kind":"opencode","max_cost_usd":0}"#;
        assert_eq!(cfg["routes"]["helium_opencode"], v(helium));
        let helium_ag = r#"{"label":"Gemini 4 Helium (Antigravity)","provider":"google-antigravity","model":"gemini-helium","option_key":"thought_level","driver_kind":"antigravity","executed_model_suffix":"-{effort}","max_cost_usd":0}"#;
        assert_eq!(cfg["routes"]["helium_antigravity"], v(helium_ag));
        for (section, gates) in [("gates", &GATES[..]), ("ui_gates", &UI_GATES[..])] {
            for &gate in gates {
                let s = cfg[section][gate].as_array().unwrap();
                assert_eq!(s.len(), 2);
                assert_eq!(s[0]["route"], "neon_opencode");
                assert_eq!(s[1]["route"], "neon");
                assert_eq!(s[0]["efforts"], s[1]["efforts"]);
                let (a, b) = (s[0].get("trigger_effort"), s[1].get("trigger_effort"));
                assert_eq!(a, b);
            }
        }
        let neon = r#"{"label":"Gemini 4 Neon","provider":"google-antigravity","model":"gemini-4-neon","option_key":"thought_level","driver_kind":"antigravity","executed_model_suffix":"-{effort}"}"#;
        assert_eq!(cfg["routes"]["neon"], v(neon));
        let loaded = with_cfg(&single_gates()).unwrap();
        assert_eq!(loaded["gates"]["plan"]["route"], "neon_opencode");
        let mut pending = production();
        pending["routes"]["pt"] = pending_route();
        pending["gates"]["plan"][1]["route"] = "pt".into();
        assert!(with_cfg(&pending).is_ok());
    }

    #[test]
    fn load_rejects_malformed_gate_chains_and_role_fallbacks() {
        let cases: &[fn(&mut Value)] = &[
            |c| c["gates"]["plan"] = json!([]),
            |c| c["gates"]["review"][1]["route"] = json!("neon_opencode"),
            |c| {
                let raw = r#"[{"route":"pt","efforts":{"high":"medium"},"trigger_effort":"high"},{"route":"neon","efforts":{"high":"medium"},"trigger_effort":"high"}]"#;
                c["routes"]["pt"] = pending_route();
                c["gates"]["security"] = v(raw);
            },
            |c| c["gates"]["plan"][1]["route"] = json!("deepseek"),
            |c| {
                c["gates"]["security"][0]["efforts"]["high"] = json!("high");
                c["gates"]["security"][1]["efforts"]["high"] = json!("medium");
            },
            |c| {
                c["ui_gates"]["review"][0]["efforts"]["high"] = json!("high");
                c["ui_gates"]["review"][1]["efforts"]["high"] = json!("medium");
            },
            |c| c["conductor"]["fallbacks"] = json!([]),
            |c| c["conductor"]["fallbacks"] = json!(["neon_opencode", "neon_opencode"]),
            |c| c["conductor"]["fallbacks"] = json!(["neon"]),
            |c| {
                c["routes"]["pt"] = pending_route();
                c["conductor"]["fallbacks"] = json!(["pt"]);
            },
            |c| c["conductor"]["fallbacks"] = json!(["deepseek"]),
            |c| c["conductor"]["fallbacks"] = json!(["ghost"]),
            |c| c["implementer"]["fallbacks"] = json!(["neon_opencode"]),
        ];
        for mutate in cases {
            let mut cfg = production();
            mutate(&mut cfg);
            assert!(with_cfg(&cfg).is_err());
        }
    }

    #[test]
    fn runtime_queries_resolve_per_route_contracts_and_efforts() {
        let cfg = production();
        let plan = gate_contracts(&cfg, "plan", false).unwrap();
        assert_eq!(plan.len(), 2);
        let fields = |c: &Contract| {
            format!(
                "{},{},{},{},{}",
                c.provider, c.route, c.model, c.option_key, c.driver_kind
            )
        };
        assert_eq!(
            fields(&plan[0]),
            "google-ai-plan,neon_opencode,google-ai-plan/gemini-4-neon,variant,opencode"
        );
        assert_eq!(
            fields(&plan[1]),
            "google-antigravity,neon,gemini-4-neon,thought_level,antigravity"
        );
        assert_eq!(gate_contracts(&cfg, "plan", true).unwrap(), plan);
        for gate in ["review", "security", "epoch"] {
            assert_eq!(routes_for(&cfg, gate, false), vec!["neon_opencode", "neon"]);
        }
        for (gate, ui, route, want) in [
            ("plan", false, Some("neon"), "neon"),
            ("plan", false, None, "neon_opencode"),
            ("review", true, Some("neon"), "neon"),
            ("review", true, None, "neon_opencode"),
        ] {
            let spec = spec_for(&cfg, gate, ui, route).unwrap();
            assert_eq!(spec["route"], want);
        }
        for (gate, tier, trigger, ui, want) in [
            ("plan", "medium", false, false, "medium"),
            ("plan", "medium", true, false, "high"),
            ("epoch", "high", false, false, "high"),
            ("plan", "medium", false, true, "medium"),
            ("plan", "medium", true, true, "high"),
        ] {
            let got = effort_for(&cfg, gate, tier, trigger, ui, Some("neon_opencode"));
            assert_eq!(got, Ok(want.to_string()));
        }
        for (gate, tier, ui, want) in [
            ("plan", "medium", false, vec!["high", "medium"]),
            ("security", "high", false, vec!["high", "medium"]),
            ("epoch", "high", false, vec!["high"]),
            ("plan", "medium", true, vec!["high", "medium"]),
        ] {
            let want: BTreeSet<String> = want.into_iter().map(str::to_string).collect();
            let got = allowed_efforts_for(&cfg, gate, tier, ui, Some("neon_opencode"));
            assert_eq!(got, Ok(want));
        }

        let single = single_gates();
        assert_eq!(routes_for(&single, "plan", false).len(), 1);
        let spec = spec_for(&single, "plan", false, Some("neon_opencode")).unwrap();
        assert_eq!(spec["route"], "neon_opencode");
        let effort = effort_for(
            &single,
            "epoch",
            "high",
            false,
            false,
            Some("neon_opencode"),
        );
        assert_eq!(effort, Ok("high".to_string()));
    }

    #[test]
    fn conductor_routes_returns_primary_then_fallbacks_at_conductor_effort() {
        let cfg = production();
        let primary = conductor(&cfg).unwrap();
        assert_eq!(primary.route, "neon");
        assert_eq!(primary.effort, "medium");
        let routes = conductor_routes(&cfg).unwrap();
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0], primary);
        let fallback = &routes[1];
        assert_eq!(fallback.route, "neon_opencode");
        assert_eq!(fallback.label, "Gemini 4 Neon (OpenCode)");
        assert_eq!(fallback.provider, "google-ai-plan");
        assert_eq!(fallback.model, "google-ai-plan/gemini-4-neon");
        assert_eq!(fallback.option_key, "variant");
        assert_eq!(fallback.driver_kind, "opencode");
        assert_eq!(fallback.effort, primary.effort);

        let mut no_fallbacks = production();
        let conductor = no_fallbacks["conductor"].as_object_mut().unwrap();
        conductor.remove("fallbacks");
        let single = conductor_routes(&no_fallbacks).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].route, "neon");
    }

    #[test]
    fn gate_specs_rejects_single_object_ui_gates() {
        let mut cfg = production();
        cfg["ui_gates"]["plan"] = cfg["ui_gates"]["plan"][0].clone();
        assert!(gate_specs(&cfg, "plan", true).is_err());
        assert!(gate_contracts(&cfg, "plan", true).is_err());
        let single = single_gates();
        assert!(gate_specs(&single, "plan", false).is_ok());
        assert!(gate_contracts(&single, "plan", false).is_ok());
    }

    #[test]
    fn render_block_lists_every_conductor_fallback_in_start_check() {
        let mut cfg = production();
        let alt = r#"{"label":"Alt OpenCode Fallback","provider":"alt-fallback","model":"alt-open-code-1","option_key":"variant","driver_kind":"opencode"}"#;
        cfg["routes"]["alt_code"] = v(alt);
        cfg["conductor"]["fallbacks"] = json!(["neon_opencode", "alt_code"]);
        let block = render_block(&cfg).unwrap();
        let mut lines = block.lines();
        let start = lines
            .find(|line| line.contains("Start check (MUST):"))
            .unwrap();
        let needle = "`opencode` `google-ai-plan/gemini-4-neon` `medium` / `opencode` `alt-open-code-1` `medium`";
        assert!(start.contains(needle));
    }

    #[test]
    fn describe_and_render_skill_stay_within_budgets() {
        let text = fs::read_to_string(skill().join("SKILL.md")).unwrap();
        let cfg = production();
        let description = describe(&cfg).unwrap();
        assert!(description.chars().count() <= MAX_DESC);
        assert!(description.contains("UI neon_opencode>neon"));
        assert!(description.contains("fallback neon."));
        let rendered = render_skill(&text, &cfg).unwrap();
        assert!(rendered.len() <= MAX_SKILL);
        let block = render_block(&cfg).unwrap();
        assert!(block.starts_with(START));
        assert!(block.contains("Parent-vs-child priority & exhaustion failover"));
        assert!(block.contains("no oscillation"));
        assert!(block.contains("transient errors"));
        assert!(block.contains("2-tier chain"));
        assert!(block.contains("Scope: ui"));
        assert!(block.contains("UI review"));
        assert!(block.contains("usage_limit"));
        assert!(block.contains("blocked"));
        assert!(block.contains("exit 3"));
        assert!(!block.contains("Non-UI gates keep the single route"));
        let prefix = format!("{START}\nFour roles, one model each, no substitution:");
        assert!(block.starts_with(&prefix));

        let mut alt = production();
        for (key, value) in [
            ("label", "Alt Planner"),
            ("provider", "alt-provider"),
            ("model", "alt-plan-1"),
            ("driver_kind", "alt-plan-driver"),
        ] {
            alt["routes"]["neon"][key] = json!(value);
        }
        let review = r#"{"label":"Alt Reviewer","provider":"alt-reviewer","model":"alt-review-1","option_key":"effort","driver_kind":"alt-review-driver"}"#;
        let code = r#"{"label":"Alt OpenCode Fallback","provider":"alt-fallback","model":"alt-open-code-1","option_key":"variant","driver_kind":"opencode"}"#;
        alt["routes"]["alt_review"] = v(review);
        alt["routes"]["alt_code"] = v(code);
        alt["conductor"]["fallbacks"] = json!(["alt_code"]);
        alt["gates"]["plan"][0]["route"] = "neon".into();
        alt["gates"]["plan"][1]["route"] = "alt_code".into();
        let review_gate = r#"[{"route":"alt_review","efforts":{"low":"medium","medium":"medium","high":"medium"},"trigger_effort":"high"}]"#;
        let sec_gate = r#"[{"route":"alt_review","efforts":{"high":"medium"},"trigger_effort":"high"},{"route":"alt_code","efforts":{"high":"medium"},"trigger_effort":"high"}]"#;
        let epoch_gate = r#"[{"route":"alt_review","efforts":{"medium":"high","high":"high"}}]"#;
        alt["gates"]["review"] = v(review_gate);
        alt["gates"]["security"] = v(sec_gate);
        alt["gates"]["epoch"] = v(epoch_gate);
        alt["ui_gates"]["plan"][0]["route"] = "neon".into();
        alt["ui_gates"]["plan"][1]["route"] = "alt_code".into();
        alt["ui_gates"]["review"][0]["route"] = "neon".into();
        alt["ui_gates"]["review"][1]["route"] = "alt_code".into();
        let description = describe(&alt).unwrap();
        assert!(description.chars().count() <= MAX_DESC);
        let rendered = render_skill(&text, &alt).unwrap();
        assert!(rendered.len() <= MAX_SKILL);
    }

    #[test]
    fn load_validates_implementer_fallbacks() {
        let mut cfg = production();
        assert_eq!(
            cfg["implementer"]["fallbacks"],
            json!(["helium_opencode", "helium_antigravity"])
        );
        assert!(with_cfg(&cfg).is_ok());
        cfg["implementer"]
            .as_object_mut()
            .unwrap()
            .remove("fallbacks");
        assert!(with_cfg(&cfg).is_ok());
        let invalid: &[fn(&mut Value)] = &[
            |c| c["implementer"]["fallbacks"] = json!([]),
            |c| c["implementer"]["fallbacks"] = json!("helium_opencode"),
            |c| c["implementer"]["fallbacks"] = json!([1]),
            |c| c["implementer"]["fallbacks"] = json!(["helium_opencode", "helium_opencode"]),
            |c| c["implementer"]["fallbacks"] = json!(["deepseek"]),
            |c| c["implementer"]["fallbacks"] = json!(["ghost"]),
            |c| {
                c["routes"]["pt"] = pending_route();
                c["implementer"]["fallbacks"] = json!(["pt"]);
            },
            |c| c["implementer"]["fallbacks"] = json!(["neon_opencode"]),
            |c| c["implementer"]["fallbacks"] = json!(["neon"]),
            |c| {
                c["routes"]["no_cost"] = json!({"label":"No Cost","provider":"no-cost","model_id":"no-cost-1","driver_kind":"opencode"});
                c["implementer"]["fallbacks"] = json!(["no_cost"]);
            },
            |c| {
                c["routes"]["slash_provider"] = json!({"label":"Slash Provider","provider":"bad/provider","model_id":"slash-1","driver_kind":"opencode","max_cost_usd":0});
                c["implementer"]["fallbacks"] = json!(["slash_provider"]);
            },
            |c| {
                c["routes"]["slash_model"] = json!({"label":"Slash Model","provider":"slash-provider","model_id":"bad/model","driver_kind":"opencode","max_cost_usd":0});
                c["implementer"]["fallbacks"] = json!(["slash_model"]);
            },
            |c| {
                c["routes"]["hash_provider"] = json!({"label":"Hash Provider","provider":"bad#provider","model_id":"hash-1","driver_kind":"opencode","max_cost_usd":0});
                c["implementer"]["fallbacks"] = json!(["hash_provider"]);
            },
            |c| {
                c["routes"]["space_model"] = json!({"label":"Space Model","provider":"space-provider","model_id":"bad model","driver_kind":"opencode","max_cost_usd":0});
                c["implementer"]["fallbacks"] = json!(["space_model"]);
            },
        ];
        for mutate in invalid {
            let mut cfg = production();
            mutate(&mut cfg);
            assert!(with_cfg(&cfg).is_err());
        }
    }

    #[test]
    fn implementer_routes_returns_primary_then_fallbacks_at_primary_effort() {
        let cfg = production();
        let primary = implementer(&cfg).unwrap();
        assert_eq!(primary.route, "deepseek");
        assert_eq!(primary.effort, "high");
        let routes = implementer_routes(&cfg).unwrap();
        assert_eq!(routes.len(), 3);
        assert_eq!(routes[0], primary);
        let fallback = &routes[1];
        assert_eq!(fallback.route, "helium_opencode");
        assert_eq!(fallback.label, "Gemini 4 Helium");
        assert_eq!(fallback.provider, "google-ai-plan");
        assert_eq!(fallback.model_id, "gemini-helium");
        assert_eq!(fallback.model, "google-ai-plan/gemini-helium");
        assert_eq!(fallback.pinned, "google-ai-plan/gemini-helium#high");
        assert_eq!(fallback.effort, "high");
        assert_eq!(fallback.driver_kind, "opencode");
        assert_eq!(fallback.max_cost_text(), "0");
        let ag = &routes[2];
        assert_eq!(ag.route, "helium_antigravity");
        assert_eq!(ag.label, "Gemini 4 Helium (Antigravity)");
        assert_eq!(ag.provider, "google-antigravity");
        assert_eq!(ag.model, "gemini-helium");
        assert_eq!(ag.option_key, "thought_level");
        assert_eq!(ag.driver_kind, "antigravity");
        assert_eq!(ag.executed_model_suffix, "-{effort}");
        assert_eq!(ag.effort, "high");
        assert_eq!(ag.max_cost_text(), "0");

        let mut medium = production();
        medium["implementer"]["effort"] = json!("medium");
        let pinned = implementer_routes(&medium).unwrap();
        assert_eq!(pinned[1].effort, "medium");
        assert_eq!(pinned[1].pinned, "google-ai-plan/gemini-helium#medium");
        assert_eq!(pinned[2].effort, "medium");
        assert_eq!(pinned[2].pinned, "gemini-helium#medium");

        let mut no_fallbacks = production();
        no_fallbacks["implementer"]
            .as_object_mut()
            .unwrap()
            .remove("fallbacks");
        let single = implementer_routes(&no_fallbacks).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].route, "deepseek");

        assert_eq!(implementer_for(&cfg, None).unwrap().route, "deepseek");
        assert_eq!(
            implementer_for(&cfg, Some("deepseek")).unwrap().route,
            "deepseek"
        );
        assert_eq!(
            implementer_for(&cfg, Some("helium_opencode"))
                .unwrap()
                .route,
            "helium_opencode"
        );
        assert_eq!(
            implementer_for(&cfg, Some("helium_antigravity"))
                .unwrap()
                .route,
            "helium_antigravity"
        );
        for bad in ["neon", "ghost", ""] {
            assert!(implementer_for(&cfg, Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn impl_tsv_emits_one_line_per_implementer_route() {
        let cfg = production();
        let lines = implementer_tsv_lines(&cfg).unwrap();
        assert_eq!(lines.len(), 3);
        let first: Vec<&str> = lines[0].split('\t').collect();
        assert_eq!(
            first,
            vec![
                "deepseek",
                "opencode-go",
                "opencode-go/deepseek-v4.1-flash",
                "deepseek-v4.1-flash",
                "high",
                "opencode-go/deepseek-v4.1-flash#high",
                "opencode",
                "0",
            ]
        );
        let second: Vec<&str> = lines[1].split('\t').collect();
        assert_eq!(
            second,
            vec![
                "helium_opencode",
                "google-ai-plan",
                "google-ai-plan/gemini-helium",
                "gemini-helium",
                "high",
                "google-ai-plan/gemini-helium#high",
                "opencode",
                "0",
            ]
        );
        let third: Vec<&str> = lines[2].split('\t').collect();
        assert_eq!(
            third,
            vec![
                "helium_antigravity",
                "google-antigravity",
                "gemini-helium",
                "gemini-helium",
                "high",
                "gemini-helium#high",
                "antigravity",
                "0",
            ]
        );
    }

    #[test]
    fn opencode_config_renders_primary_or_named_implementer_and_rejects_unknown_routes() {
        let cfg = production();
        let text = fs::read_to_string(skill().join("opencode/opencode.json")).unwrap();
        let primary = render_opencode_for(&text, &cfg, None).unwrap();
        assert!(
            primary.contains("\"model\": \"opencode-go/deepseek-v4.1-flash#high\""),
            "{primary}"
        );
        assert_eq!(render_opencode(&text, &cfg).unwrap(), primary);
        let fallback = render_opencode_for(&text, &cfg, Some("helium_opencode")).unwrap();
        assert!(
            fallback.contains("\"model\": \"google-ai-plan/gemini-helium#high\""),
            "{fallback}"
        );
        for bad in ["neon", "helium_antigravity", "ghost", ""] {
            assert!(
                render_opencode_for(&text, &cfg, Some(bad)).is_err(),
                "{bad}"
            );
        }
        let dir = skill();
        assert_eq!(cli(&dir, &["opencode-config".into(), "ghost".into()]), 2);
        assert_eq!(
            cli(
                &dir,
                &["opencode-config".into(), "helium_antigravity".into()]
            ),
            2
        );
        assert_eq!(
            cli(
                &dir,
                &["opencode-config".into(), "one".into(), "two".into()]
            ),
            2
        );
        assert_eq!(
            cli(&dir, &["opencode-config".into(), "helium_opencode".into()]),
            0
        );
    }

    #[test]
    fn describe_and_render_skill_document_implementer_fallbacks_within_budgets() {
        let text = fs::read_to_string(skill().join("SKILL.md")).unwrap();
        let cfg = production();
        let description = describe(&cfg).unwrap();
        assert!(
            description.contains(
                "implementer (implement.sh, fallback helium_opencode>helium_antigravity)"
            ),
            "{description}"
        );
        assert!(
            description.chars().count() <= MAX_DESC,
            "{} chars",
            description.chars().count()
        );
        let rendered = render_skill(&text, &cfg).unwrap();
        assert!(rendered.len() <= MAX_SKILL, "{} bytes", rendered.len());
        assert!(
            rendered.contains("Gemini 4 Helium `google-ai-plan/gemini-helium#high`"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Gemini 4 Helium (Antigravity) `gemini-helium`"),
            "{rendered}"
        );
        let block = render_block(&cfg).unwrap();
        let start = block
            .lines()
            .find(|line| line.contains("Start check (MUST):"))
            .unwrap();
        assert!(start.contains("Gemini 4 Helium"), "{start}");
        let row = block
            .lines()
            .find(|line| line.starts_with("| Implementer |"))
            .unwrap();
        assert!(row.contains("Gemini 4 Helium"), "{row}");
        assert!(row.contains("google-ai-plan/gemini-helium#high"), "{row}");
        assert!(row.contains("implement.sh --record-child"), "{row}");

        let mut no_fallbacks = production();
        no_fallbacks["implementer"]
            .as_object_mut()
            .unwrap()
            .remove("fallbacks");
        let plain = describe(&no_fallbacks).unwrap();
        assert!(
            plain.contains("implementer (implement.sh, no model fallback)"),
            "{plain}"
        );
        assert!(plain.chars().count() <= MAX_DESC);
        let rendered = render_skill(&text, &no_fallbacks).unwrap();
        assert!(rendered.len() <= MAX_SKILL);
    }
}
