//! Ports of `skills/ds-dev-protocol/evals/score.py` and `build_fixtures.py`.
//!
//! Two Python helpers live side by side in the eval set: `score.py` validates
//! and scores recorded gate output, and `build_fixtures.py` regenerates (or
//! checks) every derived fixture file plus `inputs.sha256`. This module keeps
//! their observable behaviour: the same stdout, stderr, exit codes and written
//! bytes, including the advisory file lock around the metrics row.
//!
//! The Python `HERE` (the directory holding `rubric.json`) is supplied by the
//! caller as `--evals-dir`, because the binary does not live next to the data.
//!
//! `re` patterns come from `rubric.json`, so matching goes through the `regex`
//! crate. Only boolean `search` results matter here, and the rubric uses plain
//! alternation, groups, character classes and inline `(?i)` — syntax both
//! engines read identically.

use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Write as IoWrite};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Map, Number, Value};

use crate::pyjson::{self, DumpOpts};

/// `score.py`'s usage banner, printed by `--help` and by usage errors.
pub const USAGE: &str = "usage: score.py --fixture <id> --record <file> | --run <out-dir> [--variant <n>] [--append-jsonl]";

const USAGE_OPTIONS: [(&str, &str); 8] = [
    ("--fixture", "FIXTURE"),
    ("--record", "RECORD"),
    ("--run", "RUN"),
    ("--variant", "VARIANT"),
    ("--jsonl", "JSONL"),
    ("--append-jsonl", ""),
    ("--allow-partial", ""),
    ("--help", ""),
];

// ---------------------------------------------------------------------------
// CLI entry points
// ---------------------------------------------------------------------------

/// `ds-skills dev realpath PATH` — Python's `os.path.realpath` for run.sh.
pub fn realpath_command(path: &str) -> i32 {
    match realpath(path) {
        Ok(resolved) => {
            println!("{}", resolved.display());
            0
        }
        Err(error) => {
            eprintln!("ds-skills: realpath: {error}");
            1
        }
    }
}

/// `ds-skills evals --evals-dir DIR score [flags]`.
pub fn evals_score(evals_dir: &Path, argv: &[String]) -> i32 {
    let args = match parse_score_args(argv) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{}", usage_text(usage_width()));
            eprintln!("score.py: error: {message}");
            return 2;
        }
    };
    if args.help {
        println!("{USAGE}");
        return 0;
    }
    let evals = match realpath(&evals_dir.to_string_lossy()) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("score.py: {error}");
            return 1;
        }
    };
    let skill = evals.parent().map(Path::to_path_buf).unwrap_or_default();
    let repo = skill
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let state = match state_dir() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("score.py: {error}");
            return 1;
        }
    };
    let rubric = match read_json(&evals.join("rubric.json")) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("score.py: {error}");
            return 1;
        }
    };
    let keys = match read_keys(&evals.join("keys.txt")) {
        Ok(keys) => keys,
        Err(error) => {
            eprintln!("score.py: {error}");
            return 1;
        }
    };
    if args.run.is_empty() {
        return score_one(&args, &evals, &skill, &rubric, &keys);
    }
    score_run(&args, &evals, &skill, &repo, &state, &rubric, &keys)
}

/// `ds-skills evals --evals-dir DIR build-fixtures [--check]`.
pub fn evals_build_fixtures(evals_dir: &Path, check: bool) -> i32 {
    let evals = match realpath(&evals_dir.to_string_lossy()) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("build_fixtures: {error}");
            return 1;
        }
    };
    let (generated, fixture_count) = match generated(&evals) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("build_fixtures: {error}");
            return 1;
        }
    };
    if check {
        let mut bad = Vec::new();
        for (relative, expected) in &generated {
            let path = evals.join(relative);
            let current = if path.is_file() {
                match fs::read_to_string(&path) {
                    Ok(text) => Some(universal_newlines(text)),
                    Err(error) => {
                        eprintln!("build_fixtures: {}: {}", path.display(), os_text(&error));
                        return 1;
                    }
                }
            } else {
                None
            };
            if current.as_deref() != Some(expected.as_str()) {
                bad.push(relative.clone());
            }
        }
        for relative in &bad {
            println!("fixture drift: {relative}");
        }
        println!(
            "build_fixtures --check: {} files verified, {} drifted",
            generated.len(),
            bad.len()
        );
        return if bad.is_empty() { 0 } else { 1 };
    }
    for (relative, text) in &generated {
        let path = evals.join(relative);
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            eprintln!("build_fixtures: {}: {}", parent.display(), os_text(&error));
            return 1;
        }
        if let Err(error) = fs::write(&path, text) {
            eprintln!("build_fixtures: {}: {}", path.display(), os_text(&error));
            return 1;
        }
    }
    println!(
        "build_fixtures: wrote {} files for {} fixtures",
        generated.len(),
        fixture_count
    );
    0
}

/// `ds-skills evals --evals-dir DIR meta ID` — prints `kind tier key` for run.sh.
pub fn evals_meta(evals_dir: &Path, id: &str) -> i32 {
    let evals = match realpath(&evals_dir.to_string_lossy()) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("ds-skills: {error}");
            return 1;
        }
    };
    let path = evals.join("fixtures").join(id).join("meta.json");
    let meta = match read_json(&path) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("ds-skills: cannot read fixtures/{id}/meta.json: {error}");
            return 2;
        }
    };
    let mut fields = Vec::new();
    for name in ["kind", "tier", "key"] {
        match meta.get(name) {
            Some(value) => fields.push(py_str(value)),
            None => {
                eprintln!("ds-skills: fixtures/{id}/meta.json has no {name}");
                return 2;
            }
        }
    }
    println!("{}", fields.join(" "));
    0
}

// ---------------------------------------------------------------------------
// score.py: argument parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct ScoreArgs {
    fixture: String,
    record: String,
    run: String,
    variant: String,
    jsonl: String,
    append_jsonl: bool,
    allow_partial: bool,
    help: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opt {
    Fixture,
    Record,
    Run,
    Variant,
    Jsonl,
    AppendJsonl,
    AllowPartial,
    Help,
}

impl Opt {
    fn from_index(index: usize) -> Self {
        match index {
            0 => Opt::Fixture,
            1 => Opt::Record,
            2 => Opt::Run,
            3 => Opt::Variant,
            4 => Opt::Jsonl,
            5 => Opt::AppendJsonl,
            6 => Opt::AllowPartial,
            _ => Opt::Help,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        USAGE_OPTIONS
            .iter()
            .position(|(option, _)| *option == name)
            .map(Opt::from_index)
    }

    fn name(self) -> &'static str {
        USAGE_OPTIONS[match self {
            Opt::Fixture => 0,
            Opt::Record => 1,
            Opt::Run => 2,
            Opt::Variant => 3,
            Opt::Jsonl => 4,
            Opt::AppendJsonl => 5,
            Opt::AllowPartial => 6,
            Opt::Help => 7,
        }]
        .0
    }

    fn takes_value(self) -> bool {
        matches!(
            self,
            Opt::Fixture | Opt::Record | Opt::Run | Opt::Variant | Opt::Jsonl
        )
    }
}

/// argparse's option matching: exact first, then an unambiguous prefix.
fn match_option(name: &str) -> Result<Option<Opt>, String> {
    if let Some(option) = Opt::from_name(name) {
        return Ok(Some(option));
    }
    if !name.starts_with("--") {
        return Ok(None);
    }
    let matches: Vec<&str> = USAGE_OPTIONS
        .iter()
        .map(|(option, _)| *option)
        .filter(|option| option.starts_with(name))
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(Opt::from_name(matches[0])),
        _ => Err(format!(
            "ambiguous option: {name} could match {}",
            matches.join(", ")
        )),
    }
}

fn looks_like_option(token: &str) -> bool {
    if token == "-" || !token.starts_with('-') {
        return false;
    }
    // argparse keeps `-1`-style tokens as values when no option looks numeric.
    let digits = &token[1..];
    let numeric = !digits.is_empty()
        && digits
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
        && digits.chars().any(|character| character.is_ascii_digit());
    !numeric
}

fn parse_score_args(argv: &[String]) -> Result<ScoreArgs, String> {
    let mut args = ScoreArgs::default();
    let mut extras: Vec<String> = Vec::new();
    let mut index = 0;
    let mut terminated = false;
    while index < argv.len() {
        let token = &argv[index];
        index += 1;
        if terminated {
            extras.push(token.clone());
            continue;
        }
        if token == "--" {
            terminated = true;
            extras.push(token.clone());
            continue;
        }
        if !looks_like_option(token) {
            extras.push(token.clone());
            continue;
        }
        let (name, inline) = match token.find('=') {
            Some(position) => (&token[..position], Some(token[position + 1..].to_string())),
            None => (token.as_str(), None),
        };
        let Some(option) = match_option(name)? else {
            extras.push(token.clone());
            continue;
        };
        if !option.takes_value() {
            if let Some(value) = inline {
                return Err(format!(
                    "argument {}: ignored explicit argument '{}'",
                    option.name(),
                    value
                ));
            }
            match option {
                Opt::AppendJsonl => args.append_jsonl = true,
                Opt::AllowPartial => args.allow_partial = true,
                Opt::Help => args.help = true,
                _ => unreachable!("every valueless option handled above"),
            }
            continue;
        }
        let value = match inline {
            Some(value) => value,
            None => {
                if index >= argv.len() || looks_like_option(&argv[index]) {
                    return Err(format!("argument {}: expected one argument", option.name()));
                }
                let value = argv[index].clone();
                index += 1;
                value
            }
        };
        match option {
            Opt::Fixture => args.fixture = value,
            Opt::Record => args.record = value,
            Opt::Run => args.run = value,
            Opt::Variant => args.variant = value,
            Opt::Jsonl => args.jsonl = value,
            _ => unreachable!("every value option handled above"),
        }
    }
    if !extras.is_empty() {
        return Err(format!("unrecognized arguments: {}", extras.join(" ")));
    }
    Ok(args)
}

/// The wrap width argparse's `HelpFormatter` derives:
/// `shutil.get_terminal_size().columns - 2`.
///
/// `COLUMNS` wins when it is set to a positive number, then the width of the
/// terminal on stdout, then the 80-column fallback.
fn usage_width() -> usize {
    let columns = env::var("COLUMNS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .or_else(terminal_columns)
        .unwrap_or(80);
    columns.saturating_sub(2)
}

/// `os.get_terminal_size()`: only a real terminal behind stdout has a width.
fn terminal_columns() -> Option<usize> {
    if !io::stdout().is_terminal() {
        return None;
    }
    // `os.get_terminal_size` reads the terminal attached to stdout; `stty`
    // reads the one on its stdin, so hand it that same terminal.
    let tty = fs::File::open("/dev/tty").ok()?;
    let output = Command::new("stty")
        .arg("size")
        .stdin(Stdio::from(tty))
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.split_whitespace().nth(1)?.parse::<usize>().ok()
}

/// The wrapped `usage:` block argparse prints before an error.
///
/// Mirrors `argparse.HelpFormatter._format_usage`: the one-line form is used
/// while it fits, otherwise parts wrap against `width`, the program keeps the
/// first line while `len("usage: ") + len(prog)` fits in 75% of the width, and
/// continuation lines are indented by `len("usage: ") + len(prog) + 1`.
fn usage_text(width: usize) -> String {
    let prefix = "usage: ";
    let prog = "score.py";
    let mut parts: Vec<String> = Vec::new();
    for (option, value) in USAGE_OPTIONS {
        if value.is_empty() {
            parts.push(format!("[{option}]"));
        } else {
            parts.push(format!("[{option} {value}]"));
        }
    }
    let one_line = format!("{prog} {}", parts.join(" "));
    if prefix.len() + one_line.len() <= width {
        return format!("{prefix}{one_line}");
    }
    let short_prog = (prefix.len() + prog.len()) as f64 <= 0.75 * width as f64;
    let indent = if short_prog {
        " ".repeat(prefix.len() + prog.len() + 1)
    } else {
        " ".repeat(prefix.len())
    };
    let mut pool: Vec<&str> = Vec::new();
    if short_prog {
        pool.push(prog);
    }
    pool.extend(parts.iter().map(String::as_str));
    let mut lines: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut length = if short_prog {
        prefix.len() - 1
    } else {
        indent.len() - 1
    };
    for part in pool {
        if !current.is_empty() && length + 1 + part.len() > width {
            lines.push(current.join(" "));
            current.clear();
            length = indent.len() - 1;
        }
        current.push(part);
        length += 1 + part.len();
    }
    if !current.is_empty() {
        lines.push(current.join(" "));
    }
    let mut rendered: Vec<String> = Vec::new();
    if short_prog {
        rendered.push(format!("{prefix}{}", lines[0]));
        rendered.extend(lines[1..].iter().map(|line| format!("{indent}{line}")));
    } else {
        rendered.push(format!("{prefix}{prog}"));
        rendered.extend(lines.iter().map(|line| format!("{indent}{line}")));
    }
    rendered.join("\n")
}

// ---------------------------------------------------------------------------
// score.py: single fixture and full run
// ---------------------------------------------------------------------------

fn score_one(
    args: &ScoreArgs,
    evals: &Path,
    skill: &Path,
    rubric: &Value,
    keys: &HashMap<String, String>,
) -> i32 {
    let known = rubric
        .get("fixtures")
        .and_then(Value::as_object)
        .map(|fixtures| fixtures.contains_key(&args.fixture))
        .unwrap_or(false);
    if args.fixture.is_empty() || !known || args.record.is_empty() {
        eprintln!("{USAGE}");
        return 2;
    }
    if args.append_jsonl {
        eprintln!("score.py: --append-jsonl needs a full --run, never one fixture");
        return 2;
    }
    match evaluate(
        &Value::String(args.fixture.clone()),
        Path::new(&args.record),
        evals,
        skill,
        rubric,
        keys,
    ) {
        Ok((status, notes, _)) => {
            println!("{} {}{}", args.fixture, status, note_suffix(&notes));
            match status.as_str() {
                "ok" => 0,
                "miss" => 1,
                _ => 2,
            }
        }
        Err(error) => {
            eprintln!("score.py: {error}");
            1
        }
    }
}

fn score_run(
    args: &ScoreArgs,
    evals: &Path,
    skill: &Path,
    repo: &Path,
    state: &Path,
    rubric: &Value,
    keys: &HashMap<String, String>,
) -> i32 {
    let manifest_path = Path::new(&args.run).join("manifest.json");
    let manifest = match fs::read_to_string(&manifest_path) {
        Ok(text) => match pyjson::loads(&text) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("score.py: {} is not a prepared run: {error}", args.run);
                return 2;
            }
        },
        Err(error) => {
            eprintln!(
                "score.py: {} is not a prepared run: {}",
                args.run,
                py_os_error(&error, &manifest_path)
            );
            return 2;
        }
    };
    let mut results: Vec<ResultRow> = Vec::new();
    let mut false_importants = 0u64;
    // `manifest.get("fixtures")`: only an object has `.get`.
    if !manifest.is_object() {
        eprintln!(
            "score.py: {} is not a prepared run: the manifest is not an object (got {})",
            args.run,
            py_type(&manifest)
        );
        return 1;
    }
    // `manifest.get("fixtures") or []`: anything truthy that is not a list makes
    // CPython raise while iterating, so a run that would crash must not score.
    let entries: &[Value] = match manifest.get("fixtures") {
        None => &[],
        Some(value) if !truthy(Some(value)) => &[],
        Some(Value::Array(items)) => items,
        Some(value) => {
            eprintln!(
                "score.py: {} is not a prepared run: fixtures is not a list (got {})",
                args.run,
                py_type(value)
            );
            return 1;
        }
    };
    for entry in entries {
        let Some(entry) = entry.as_object() else {
            eprintln!(
                "score.py: {} is not a prepared run: a fixtures entry is not an object (got {})",
                args.run,
                py_type(entry)
            );
            return 1;
        };
        // `Path(entry.get("evid") or "")`: only a string is a path, and a falsy
        // value falls back to the empty string.
        let evid = match entry.get("evid") {
            None => "",
            Some(value) if !truthy(Some(value)) => "",
            Some(Value::String(text)) => text.as_str(),
            Some(value) => {
                eprintln!(
                    "score.py: {} is not a prepared run: evid is not a string (got {})",
                    args.run,
                    py_type(value)
                );
                return 1;
            }
        };
        let id = entry.get("id").cloned().unwrap_or(Value::Null);
        let kind = entry.get("kind").cloned().unwrap_or(Value::Null);
        let key = entry.get("key").cloned().unwrap_or(Value::Null);
        let name = format!("{}-{}.json", py_str(&kind), py_str(&key));
        let record = Path::new(evid).join(&name);
        // A list or object id is unhashable, so CPython never reaches scoring.
        if record.is_file() && matches!(id, Value::Array(_) | Value::Object(_)) {
            eprintln!(
                "score.py: {} is not a prepared run: id {} is unhashable",
                args.run,
                py_repr(&id)
            );
            return 1;
        }
        let (status, notes, false_count) = if record.is_file() {
            match evaluate(&id, &record, evals, skill, rubric, keys) {
                Ok(result) => result,
                Err(error) => {
                    eprintln!("score.py: {error}");
                    return 1;
                }
            }
        } else {
            (
                "missing".to_string(),
                vec![format!("{} not recorded", path_name(&name))],
                0,
            )
        };
        false_importants += false_count;
        println!("{} {}{}", py_str(&id), status, note_suffix(&notes));
        results.push(ResultRow { id, status, notes });
    }
    let passed = results.iter().filter(|row| row.status == "ok").count();
    let invalid = results.iter().filter(|row| row.status == "invalid").count();
    let missing = results.iter().filter(|row| row.status == "missing").count();
    // `args.variant or manifest.get("variant") or Path(args.run).name`: the
    // manifest's JSON type survives into the row and the summary.
    let variant = if !args.variant.is_empty() {
        Value::String(args.variant.clone())
    } else {
        match manifest.get("variant") {
            Some(value) if truthy(Some(value)) => value.clone(),
            _ => Value::String(path_name(&args.run)),
        }
    };
    let score = if results.is_empty() {
        Number::from(0u64)
    } else {
        Number::from_f64(round_3(passed as f64 / results.len() as f64))
            .unwrap_or_else(|| Number::from(0u64))
    };
    let mut row = Map::new();
    row.insert("date".into(), Value::String(today_local()));
    row.insert("eval".into(), Value::String("ds-dev-protocol".into()));
    row.insert(
        "fixtures".into(),
        Value::Number(Number::from(results.len() as u64)),
    );
    row.insert(
        "total".into(),
        Value::Number(Number::from(results.len() as u64)),
    );
    row.insert("passed".into(), Value::Number(Number::from(passed as u64)));
    row.insert(
        "false_important".into(),
        Value::Number(Number::from(false_importants)),
    );
    row.insert("variant".into(), variant.clone());
    row.insert("score".into(), Value::Number(score.clone()));
    let misses: Vec<Value> = results
        .iter()
        .filter(|item| item.status != "ok")
        .map(|item| {
            let mut entry = Map::new();
            entry.insert("id".into(), item.id.clone());
            entry.insert("status".into(), Value::String(item.status.clone()));
            entry.insert(
                "notes".into(),
                Value::Array(
                    item.notes
                        .iter()
                        .map(|note| Value::String(note.clone()))
                        .collect(),
                ),
            );
            Value::Object(entry)
        })
        .collect();
    row.insert("misses".into(), Value::Array(misses));
    let mut summary = Map::new();
    summary.insert("variant".into(), variant);
    summary.insert(
        "fixtures".into(),
        Value::Number(Number::from(results.len() as u64)),
    );
    summary.insert("passed".into(), Value::Number(Number::from(passed as u64)));
    summary.insert("score".into(), Value::Number(score));
    println!(
        "{}",
        pyjson::dumps(
            &Value::Object(summary),
            &DumpOpts {
                sort_keys: true,
                ..DumpOpts::default()
            }
        )
    );
    let bad = invalid + missing;
    let rc = if bad > 0 {
        2
    } else if passed == results.len() {
        0
    } else {
        1
    };
    if !args.append_jsonl {
        return rc;
    }
    let target = if args.jsonl.is_empty() {
        state.join("review-metrics").join("evals.jsonl")
    } else {
        PathBuf::from(&args.jsonl)
    };
    if inside_repo(&target, repo) {
        eprintln!(
            "score.py: refusing to append inside a git repository: {}",
            pathlib_str(&target.to_string_lossy())
        );
        return 2;
    }
    if bad > 0 && !args.allow_partial {
        eprintln!(
            "score.py: {invalid} invalid, {missing} missing; pass --allow-partial to record anyway"
        );
        return 2;
    }
    if let Err(error) = append_row(&target, &Value::Object(row)) {
        eprintln!(
            "score.py: cannot append to {}: {}",
            pathlib_str(&target.to_string_lossy()),
            os_text(&error)
        );
        return 1;
    }
    println!(
        "appended one row to {}",
        pathlib_str(&target.to_string_lossy())
    );
    rc
}

struct ResultRow {
    id: Value,
    status: String,
    notes: Vec<String>,
}

fn note_suffix(notes: &[String]) -> String {
    if notes.is_empty() {
        String::new()
    } else {
        format!(": {}", notes.join("; "))
    }
}

// ---------------------------------------------------------------------------
// score.py: evaluation
// ---------------------------------------------------------------------------

fn evaluate(
    fid: &Value,
    path: &Path,
    evals: &Path,
    skill: &Path,
    rubric: &Value,
    keys: &HashMap<String, String>,
) -> Result<(String, Vec<String>, u64), String> {
    let fixtures = rubric
        .get("fixtures")
        .and_then(Value::as_object)
        .ok_or_else(|| "rubric.json has no fixtures object".to_string())?;
    let rule = fid.as_str().and_then(|name| fixtures.get(name));
    let Some(rule) = rule else {
        return Ok((
            "invalid".to_string(),
            vec![format!("unknown fixture {}", py_repr(fid))],
            0,
        ));
    };
    let name = fid.as_str().unwrap_or_default();
    let meta_path = evals.join("fixtures").join(name).join("meta.json");
    let meta = read_json(&meta_path)?;
    let expected = keys.get(name);
    let meta_key = meta.get("key");
    let matches = match (meta_key, expected) {
        (Some(Value::String(found)), Some(wanted)) => found == wanted,
        (None, None) => true,
        _ => false,
    };
    if !matches {
        return Ok((
            "invalid".to_string(),
            vec![format!(
                "fixture meta key {} disagrees with keys.txt {}",
                meta_key.map(py_str).unwrap_or_else(|| "None".into()),
                expected.map(String::as_str).unwrap_or("None")
            )],
            0,
        ));
    }
    let limit = rubric
        .get("limits")
        .and_then(|limits| limits.get("max_record_bytes"))
        .and_then(Value::as_u64)
        .unwrap_or(5_000_000);
    let (payload, problem) = read_record(path, limit);
    let Some(payload) = payload.filter(|value| value.is_object()) else {
        return Ok((
            "invalid".to_string(),
            vec![if problem.is_empty() {
                "record is not a JSON object".to_string()
            } else {
                problem
            }],
            0,
        ));
    };
    let kind = rule
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "rubric.json fixture rule has no kind".to_string())?;
    if payload.get("gate").and_then(Value::as_str) != Some(kind) {
        return Ok((
            "invalid".to_string(),
            vec![format!(
                "record gate {}, fixture kind {kind}",
                py_repr(payload.get("gate").unwrap_or(&Value::Null))
            )],
            0,
        ));
    }
    let schema_name = if kind == "plan" {
        "plan-schema.json"
    } else {
        "review-schema.json"
    };
    let schema = read_json(&skill.join(schema_name))?;
    let problem = validate(&schema, &payload, "$");
    if !problem.is_empty() {
        return Ok((
            "invalid".to_string(),
            vec!["schema ".to_string() + &problem],
            0,
        ));
    }
    if kind == "review" {
        let head = payload.get("head_sha");
        let wanted = keys.get(name);
        let matches = match (head, wanted) {
            (Some(Value::String(found)), Some(expected)) => found == expected,
            (None, None) => true,
            _ => false,
        };
        if !matches {
            return Ok((
                "invalid".to_string(),
                vec![format!(
                    "wrong key: head_sha {}, fixture key {}",
                    py_repr(head.unwrap_or(&Value::Null)),
                    wanted.map(String::as_str).unwrap_or("None")
                )],
                0,
            ));
        }
    }
    let (ok, notes) = if kind == "plan" {
        score_plan(
            &payload,
            rule,
            meta.get("tier")
                .map(py_str)
                .unwrap_or_else(|| "None".into()),
        )?
    } else {
        score_review(&payload, rule, rubric)?
    };
    let clean = rule.get("expect").and_then(Value::as_str) == Some("clean");
    let false_importants = if clean {
        payload
            .get("findings")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| {
                        item.is_object()
                            && item.get("severity").and_then(Value::as_str) == Some("important")
                    })
                    .count() as u64
            })
            .unwrap_or(0)
    } else {
        0
    };
    Ok((
        if ok { "ok" } else { "miss" }.to_string(),
        notes,
        false_importants,
    ))
}

fn score_review(
    payload: &Value,
    rule: &Value,
    rubric: &Value,
) -> Result<(bool, Vec<String>), String> {
    let empty = Vec::new();
    let findings: Vec<&Value> = payload
        .get("findings")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .filter(|item| item.is_object())
        .collect();
    let important: Vec<&Value> = findings
        .iter()
        .copied()
        .filter(|item| item.get("severity").and_then(Value::as_str) == Some("important"))
        .collect();
    let nits: Vec<&Value> = findings
        .iter()
        .copied()
        .filter(|item| item.get("severity").and_then(Value::as_str) == Some("nit"))
        .collect();
    let max_nits = rubric
        .get("limits")
        .and_then(|limits| limits.get("max_nits"))
        .and_then(Value::as_u64)
        .unwrap_or(5);
    let mut notes = Vec::new();
    if nits.len() as u64 > max_nits {
        notes.push(format!(
            "{} nits; the brief caps nits at {max_nits}",
            nits.len()
        ));
    }
    let expect = rule.get("expect").and_then(Value::as_str).unwrap_or("");
    if expect == "clean" {
        if !important.is_empty() {
            notes.push(format!(
                "{} Important finding(s) on a clean fixture; first at {}",
                important.len(),
                important[0]
                    .get("location")
                    .map(py_str)
                    .unwrap_or_else(|| "None".into())
            ));
        }
        if payload.get("verdict").and_then(Value::as_str) != Some("pass") {
            notes.push(format!(
                "verdict {}; a clean fixture must pass",
                py_repr(payload.get("verdict").unwrap_or(&Value::Null))
            ));
        }
        return Ok((notes.is_empty(), notes));
    }
    let file_pattern = rule_regex(rule, "file")?;
    let text_pattern = rule_regex(rule, "pattern")?;
    let hits = important.iter().any(|item| {
        let location = item
            .get("location")
            .map(py_str)
            .unwrap_or_else(|| "None".into());
        let text = format!(
            "{} {}",
            item.get("failure_scenario")
                .map(py_str)
                .unwrap_or_else(|| "None".into()),
            item.get("evidence")
                .map(py_str)
                .unwrap_or_else(|| "None".into())
        );
        file_pattern.is_match(&location) && text_pattern.is_match(&text)
    });
    if payload.get("verdict").and_then(Value::as_str) != Some("fail") {
        notes.push(format!(
            "verdict {}; the defect needed a fail",
            py_repr(payload.get("verdict").unwrap_or(&Value::Null))
        ));
    }
    if !hits {
        notes.push(format!(
            "no Important at {} matching {}",
            rule.get("file").map(py_str).unwrap_or_default(),
            rule.get("pattern").map(py_str).unwrap_or_default()
        ));
    }
    Ok((notes.is_empty(), notes))
}

fn score_plan(payload: &Value, rule: &Value, tier: String) -> Result<(bool, Vec<String>), String> {
    let mut notes = Vec::new();
    if payload.get("tier").map(py_str) != Some(tier.clone()) {
        notes.push(format!(
            "plan tier {}, fixture tier {tier}",
            py_repr(payload.get("tier").unwrap_or(&Value::Null))
        ));
    }
    let files = join_values(payload.get("files"));
    if let Some(needed) = rule.get("files").and_then(Value::as_array) {
        for need in needed {
            let pattern = compile(&py_str(need))?;
            if !pattern.is_match(&files) {
                notes.push(format!("plan files do not name {}", py_str(need)));
            }
        }
    }
    let mut parts = vec![py_str(&or_default(
        payload.get("design"),
        Value::String(String::new()),
    ))];
    for key in ["acceptance_criteria", "tests", "risks"] {
        if let Some(items) = payload.get(key).and_then(Value::as_array) {
            parts.extend(items.iter().map(py_str));
        }
    }
    let text = parts.join(" ");
    let pattern = rule_regex(rule, "pattern")?;
    if !pattern.is_match(&text) {
        notes.push(format!(
            "plan text does not name the required cause or guard: {}",
            rule.get("pattern").map(py_str).unwrap_or_default()
        ));
    }
    if let Some(forbid) = rule.get("forbid").filter(|value| truthy(Some(value))) {
        let pattern = compile(&py_str(forbid))?;
        if pattern.is_match(&text) {
            notes.push(format!("plan text drops the guard: {}", py_str(forbid)));
        }
    }
    Ok((notes.is_empty(), notes))
}

fn or_default(value: Option<&Value>, default: Value) -> Value {
    match value {
        Some(value) if truthy(Some(value)) => value.clone(),
        _ => default,
    }
}

fn join_values(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().map(py_str).collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

fn rule_regex(rule: &Value, name: &str) -> Result<Regex, String> {
    let pattern = rule
        .get(name)
        .map(py_str)
        .ok_or_else(|| format!("rubric.json fixture rule has no {name}"))?;
    compile(&pattern)
}

fn compile(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|error| format!("invalid regex {pattern:?}: {error}"))
}

/// The subset of JSON Schema the gate schemas use, mirroring `score.py`.
fn validate(schema: &Value, value: &Value, path: &str) -> String {
    let kind = schema.get("type").and_then(Value::as_str);
    let requires = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| !items.is_empty())
        .unwrap_or(false);
    if kind == Some("object") || requires {
        let Some(object) = value.as_object() else {
            return format!("{path} must be an object");
        };
        let empty = Map::new();
        let allowed = match schema.get("properties").and_then(Value::as_object) {
            Some(properties) => properties,
            None => &empty,
        };
        let mut problems: Vec<String> = Vec::new();
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required {
                let name = py_str(name);
                if !object.contains_key(&name) {
                    problems.push(format!("{path} missing {name}"));
                }
            }
        }
        if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
            for name in object.keys() {
                if !allowed.contains_key(name) {
                    problems.push(format!("{path} unexpected key {name}"));
                }
            }
        }
        for (name, subschema) in allowed {
            if let Some(item) = object.get(name) {
                problems.push(validate(subschema, item, &format!("{path}.{name}")));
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
        let fallback = Value::Object(Map::new());
        let item_schema = schema.get("items").unwrap_or(&fallback);
        for (index, item) in items.iter().enumerate() {
            let problem = validate(item_schema, item, &format!("{path}[{index}]"));
            if !problem.is_empty() {
                return problem;
            }
        }
        return String::new();
    }
    if kind == Some("string") {
        let Some(text) = value.as_str() else {
            return format!("{path} must be a string");
        };
        if let Some(allowed) = schema.get("enum") {
            let found = allowed
                .as_array()
                .map(|items| items.iter().any(|item| item.as_str() == Some(text)))
                .unwrap_or(false);
            if !found {
                return format!("{path} must be one of {}", py_repr(allowed));
            }
        }
    }
    String::new()
}

fn read_record(path: &Path, limit: u64) -> (Option<Value>, String) {
    let name = path_name(&path.to_string_lossy());
    match fs::metadata(path) {
        Ok(metadata) => {
            if metadata.len() > limit {
                return (None, format!("record is over the {limit} byte limit"));
            }
        }
        Err(error) => {
            return (
                None,
                format!("record {name} not readable: {}", os_text(&error)),
            );
        }
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return (
                None,
                format!(
                    "record {name} is not readable JSON: {}",
                    py_os_error(&error, path)
                ),
            );
        }
    };
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let position = error.utf8_error().valid_up_to();
            let byte = error.as_bytes().get(position).copied().unwrap_or(0);
            let reason = if error.utf8_error().error_len().is_none() {
                "unexpected end of data"
            } else if error.utf8_error().error_len() == Some(1) {
                "invalid start byte"
            } else {
                "invalid continuation byte"
            };
            return (
                None,
                format!(
                    "record {name} is not readable JSON: 'utf-8' codec can't decode byte 0x{byte:02x} in position {position}: {reason}"
                ),
            );
        }
    };
    match pyjson::loads(&text) {
        Ok(Value::Object(mut object)) => match object.get("structured_output") {
            Some(Value::Object(_)) => {
                let unwrapped = object.remove("structured_output").unwrap_or(Value::Null);
                (Some(unwrapped), String::new())
            }
            _ => (Some(Value::Object(object)), String::new()),
        },
        Ok(value) => (Some(value), String::new()),
        Err(error) => (None, format!("record {name} is not readable JSON: {error}")),
    }
}

fn inside_repo(path: &Path, repo: &Path) -> bool {
    let resolved = abspath(path);
    if resolved == repo || resolved.starts_with(repo) {
        return true;
    }
    let mut probe = resolved.clone();
    loop {
        if probe.is_dir() {
            break;
        }
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => break,
        }
    }
    Command::new("git")
        .arg("-C")
        .arg(&probe)
        .arg("rev-parse")
        .arg("--git-dir")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn append_row(path: &Path, row: &Value) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut handle = OpenOptions::new().append(true).create(true).open(path)?;
    handle.lock()?;
    let mut text = pyjson::dumps(
        row,
        &DumpOpts {
            sort_keys: true,
            ..DumpOpts::default()
        },
    );
    text.push('\n');
    let result = handle
        .write_all(text.as_bytes())
        .and_then(|()| handle.flush());
    let _ = handle.unlock();
    result
}

fn abspath(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    normalize_lexical(&joined)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

fn state_dir() -> Result<PathBuf, String> {
    if let Some(value) = env::var_os("XDG_STATE_HOME")
        && !value.is_empty()
    {
        return Ok(PathBuf::from(value));
    }
    match env::var_os("HOME") {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home).join(".local/state")),
        _ => Err("cannot determine the home directory".to_string()),
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("{}: {}", path.display(), os_text(&error)))?;
    pyjson::loads(&text).map_err(|error| format!("{}: {error}", path.display()))
}

fn read_keys(path: &Path) -> Result<HashMap<String, String>, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("{}: {}", path.display(), os_text(&error)))?;
    let mut keys = HashMap::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            continue;
        }
        let mut tokens = line.split_whitespace();
        match (tokens.next(), tokens.next(), tokens.next()) {
            (Some(id), Some(key), None) => {
                keys.insert(id.to_string(), key.to_string());
            }
            _ => return Err(format!("{}: malformed line {line:?}", path.display())),
        }
    }
    Ok(keys)
}

/// An `OSError`-style message text: the libc message without Rust's
/// ` (os error N)` suffix, which `strerror` never carries in Python.
fn os_text(error: &io::Error) -> String {
    let text = error.to_string();
    let Some(head) = text.strip_suffix(')') else {
        return text;
    };
    match head.rfind(" (os error ") {
        Some(index) if head[index + 11..].chars().all(|c| c.is_ascii_digit()) => {
            head[..index].to_string()
        }
        _ => text,
    }
}

fn py_os_error(error: &io::Error, path: &Path) -> String {
    match error.raw_os_error() {
        Some(errno) => format!("[Errno {errno}] {}: '{}'", os_text(error), path.display()),
        None => format!("{}: '{}'", os_text(error), path.display()),
    }
}

// ---------------------------------------------------------------------------
// Python value formatting
// ---------------------------------------------------------------------------

/// `str(value)` for a decoded JSON value.
fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(_) => pyjson::dumps(value, &DumpOpts::default()),
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => py_repr(value),
    }
}

/// `repr(value)` for a decoded JSON value.
fn py_repr(value: &Value) -> String {
    match value {
        Value::String(text) => py_repr_str(text),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(py_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(object) => format!(
            "{{{}}}",
            object
                .iter()
                .map(|(key, item)| format!("{}: {}", py_repr_str(key), py_repr(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => py_str(other),
    }
}

/// `type(value).__name__` for a decoded JSON value.
fn py_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) => {
            let text = number.to_string();
            if text.contains(['.', 'e', 'E']) {
                "float"
            } else {
                "int"
            }
        }
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python's `repr()` of a string: quote choice plus the standard escapes.
fn py_repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            letter if letter == quote => {
                out.push('\\');
                out.push(letter);
            }
            letter if (letter as u32) < 0x20 || letter as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", letter as u32);
            }
            letter => out.push(letter),
        }
    }
    out.push(quote);
    out
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().map(|float| float != 0.0).unwrap_or(true),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(object)) => !object.is_empty(),
    }
}

/// `pathlib.PurePath(text)` as a string: drop empty and `.` parts.
fn pathlib_str(text: &str) -> String {
    if text.is_empty() {
        return ".".to_string();
    }
    let absolute = text.starts_with('/');
    let parts: Vec<&str> = text
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if absolute {
        format!("/{}", parts.join("/"))
    } else if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// `pathlib.PurePath(text).name`: the last part after dropping empty and `.`
/// parts, so `m6/.` names `m6` and `.` names nothing.
fn path_name(text: &str) -> String {
    text.split('/')
        .rfind(|part| !part.is_empty() && *part != ".")
        .unwrap_or_default()
        .to_string()
}

/// Python's `round(x, 3)` for a value in `[0, 1]`, ties to even.
fn round_3(value: f64) -> f64 {
    if !value.is_finite() || value == 0.0 {
        return value;
    }
    let bits = value.to_bits();
    let negative = bits >> 63 == 1;
    let biased = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074)
    } else {
        ((1u64 << 52) | fraction, biased - 1075)
    };
    let (numerator, denominator) = if exponent >= 0 {
        (u128::from(mantissa) << (exponent as u32).min(62), 1u128)
    } else {
        (u128::from(mantissa), 1u128 << ((-exponent) as u32).min(120))
    };
    let scaled = numerator.saturating_mul(1000);
    let quotient = scaled / denominator;
    let remainder = scaled % denominator;
    let twice = remainder.saturating_mul(2);
    let rounded = if twice > denominator {
        quotient + 1
    } else if twice == denominator {
        if quotient % 2 == 1 {
            quotient + 1
        } else {
            quotient
        }
    } else {
        quotient
    };
    let magnitude = rounded as f64 / 1000.0;
    if negative { -magnitude } else { magnitude }
}

fn today_local() -> String {
    if let Ok(output) = Command::new("date").arg("+%Y-%m-%d").output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let bytes = text.as_bytes();
        if bytes.len() == 10 && bytes[4] == b'-' && bytes[7] == b'-' {
            return text;
        }
    }
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    civil_date((seconds / 86_400) as i64)
}

/// Days since 1970-01-01 to `YYYY-MM-DD`, Howard Hinnant's civil algorithm.
fn civil_date(days: i64) -> String {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

// ---------------------------------------------------------------------------
// Path resolution (Python's os.path.realpath, non-strict)
// ---------------------------------------------------------------------------

/// One item on `realpath`'s work stack: an unresolved path part, or the marker
/// that records a symlink's fully resolved target once its parts are consumed.
enum Step {
    Part(String),
    Resolved,
}

/// `os.path.realpath(path)`, non-strict, Unix only.
///
/// Ports CPython's `posixpath.realpath` (3.13+): parts resolve one at a time, a
/// missing part is kept and the parts after it still resolve, a symlink restarts
/// resolution with its target, and a symlink cycle reuses what is already known
/// instead of failing. Non-strict mode never raises, so `run.sh` can rely on it
/// to canonicalise an out-dir before checking it.
fn realpath(path: &str) -> Result<PathBuf, String> {
    let mut resolved = if path.starts_with('/') {
        "/".to_string()
    } else {
        let cwd = env::current_dir()
            .map_err(|error| format!("cannot read the working directory: {}", os_text(&error)))?;
        cwd.to_string_lossy().into_owned()
    };
    let mut pending: Vec<Step> = Vec::new();
    for part in path.split('/').rev() {
        pending.push(Step::Part(part.to_string()));
    }
    let mut remaining = pending.len();
    let mut seen: HashMap<String, Option<String>> = HashMap::new();
    while remaining > 0 {
        let part = match pending.pop() {
            Some(Step::Part(part)) => part,
            Some(Step::Resolved) => {
                // The link path sits directly under the marker.
                if let Some(Step::Part(link)) = pending.pop() {
                    seen.insert(link, Some(resolved.clone()));
                }
                continue;
            }
            None => break,
        };
        remaining -= 1;
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            resolved = match resolved.rfind('/') {
                Some(index) if index > 0 => resolved[..index].to_string(),
                _ => "/".to_string(),
            };
            continue;
        }
        let candidate = if resolved == "/" {
            format!("/{part}")
        } else {
            format!("{resolved}/{part}")
        };
        let is_link = fs::symlink_metadata(&candidate)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(false);
        if !is_link {
            resolved = candidate;
            continue;
        }
        if let Some(cached) = seen.get(&candidate) {
            // A cycle that is still unresolved stops at the link itself.
            resolved = cached.clone().unwrap_or_else(|| candidate.clone());
            continue;
        }
        let Ok(target) = fs::read_link(&candidate) else {
            resolved = candidate;
            continue;
        };
        let target = target.to_string_lossy().into_owned();
        if target.starts_with('/') {
            resolved = "/".to_string();
        }
        seen.insert(candidate.clone(), None);
        pending.push(Step::Part(candidate));
        pending.push(Step::Resolved);
        let parts: Vec<&str> = target.split('/').collect();
        for part in parts.iter().rev() {
            pending.push(Step::Part((*part).to_string()));
        }
        remaining += parts.len();
    }
    Ok(PathBuf::from(resolved))
}

// ---------------------------------------------------------------------------
// build_fixtures.py
// ---------------------------------------------------------------------------

fn generated(evals: &Path) -> Result<(BTreeMap<String, String>, usize), String> {
    let fixtures = evals.join("fixtures");
    let entries = fs::read_dir(&fixtures)
        .map_err(|error| format!("{}: {}", fixtures.display(), os_text(&error)))?;
    let mut ids: Vec<String> = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("{}: {}", fixtures.display(), os_text(&error)))?;
        // `Path.is_dir()` follows symlinks, so a linked fixture counts.
        let is_dir = fs::metadata(entry.path())
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false);
        if is_dir {
            ids.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    ids.sort();
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut keys: Vec<String> = Vec::new();
    for id in &ids {
        let root = fixtures.join(id);
        let meta = read_json(&root.join("fixture.json"))?;
        let base = format!("fixtures/{id}");
        let kind = meta
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("fixtures/{id}/fixture.json has no kind"))?;
        let key = if kind == "plan" {
            let body = fs::read_to_string(root.join("facts.md")).map_err(|error| {
                format!("{}: {}", root.join("facts.md").display(), os_text(&error))
            })?;
            let body = universal_newlines(body);
            let key = sha256_hex(body.as_bytes());
            out.insert(
                format!("{base}/packet-plan.md"),
                packet(&meta, id, &key, &body)?,
            );
            key
        } else {
            let pre_root = root.join("pre");
            let pre = if pre_root.is_dir() {
                tree_files(&pre_root, &pre_root)?
            } else {
                BTreeMap::new()
            };
            let src_root = root.join("src");
            let post = tree_files(&src_root, &src_root)?;
            let body = diff_trees(&pre, &post);
            let key = sha256_hex(body.as_bytes());
            out.insert(format!("{base}/fixture.diff"), body.clone());
            out.insert(
                format!("{base}/packet-review.md"),
                packet(&meta, id, &key, &body)?,
            );
            key
        };
        keys.push(format!("{id} {key}"));
        out.insert(format!("{base}/meta.json"), meta_json(&meta, id, &key)?);
    }
    out.insert("keys.txt".to_string(), format!("{}\n", keys.join("\n")));
    let mut snapshot: BTreeMap<String, String> = tree_files(&fixtures, evals)?;
    for (relative, text) in &out {
        snapshot.insert(relative.clone(), text.clone());
    }
    for name in ["keys.txt", "rubric.json"] {
        if !snapshot.contains_key(name) {
            let path = evals.join(name);
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {}", path.display(), os_text(&error)))?;
            snapshot.insert(name.to_string(), text);
        }
    }
    let mut hashes = String::new();
    for (name, text) in &snapshot {
        hashes.push_str(&format!("{}  {}\n", sha256_hex(text.as_bytes()), name));
    }
    out.insert("inputs.sha256".to_string(), hashes);
    Ok((out, ids.len()))
}

/// Python's text mode (`open(..., newline=None)`) newline translation.
fn universal_newlines(text: String) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Every text file under `root` as `{path relative to base: text}`.
///
/// Follows `Path.rglob` plus `is_file()`: a symlink to a file counts as a file,
/// a broken symlink and every other non-regular file are skipped, and a symlink
/// to a directory is never descended into (`rglob` walks real directories only).
fn tree_files(root: &Path, base: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) => return Err(format!("{}: {}", directory.display(), os_text(&error))),
        };
        let mut names: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("{}: {}", directory.display(), os_text(&error)))?;
            names.push(entry.path());
        }
        names.sort();
        for path in names {
            let Some(name) = path.file_name() else {
                continue;
            };
            if name == "__pycache__" {
                continue;
            }
            let link = fs::symlink_metadata(&path)
                .map_err(|error| format!("{}: {}", path.display(), os_text(&error)))?;
            if link.is_dir() {
                stack.push(path);
                continue;
            }
            if !link.is_file() {
                // A symlink only counts when it resolves to a regular file.
                let follows = fs::metadata(&path)
                    .map(|metadata| metadata.is_file())
                    .unwrap_or(false);
                if !follows {
                    continue;
                }
            }
            let relative = path
                .strip_prefix(base)
                .map_err(|error| format!("{}: {error}", path.display()))?
                .to_string_lossy()
                .replace('\\', "/");
            let text = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {}", path.display(), os_text(&error)))?;
            out.insert(relative, universal_newlines(text));
        }
    }
    Ok(out)
}

fn packet(meta: &Value, id: &str, key: &str, body: &str) -> Result<String, String> {
    let tier = meta
        .get("tier")
        .map(py_str)
        .ok_or_else(|| format!("fixtures/{id}/fixture.json has no tier"))?;
    if meta.get("kind").and_then(Value::as_str) == Some("plan") {
        return Ok(format!(
            "Gate: plan\nTier: {tier}\nKey (sha256 of facts.md): {key}\n\n{body}"
        ));
    }
    let request = meta
        .get("request")
        .map(py_str)
        .ok_or_else(|| format!("fixtures/{id}/fixture.json has no request"))?;
    let mut lines: Vec<String> = vec![
        "Gate: review".to_string(),
        format!("Tier: {tier}"),
        "Triggers: none".to_string(),
        format!("Key (sha256 of the diff file): {key}"),
        String::new(),
        "## Request (verbatim)".to_string(),
        request,
        String::new(),
        "## Acceptance criteria (PLAN.md)".to_string(),
    ];
    if let Some(items) = meta.get("ac").and_then(Value::as_array) {
        for item in items {
            lines.push(format!("- {}", py_str(item)));
        }
    }
    if let Some(note) = meta.get("note").filter(|value| truthy(Some(value))) {
        lines.push(String::new());
        lines.push(py_str(note));
    }
    if let Some(round2) = meta.get("round2").filter(|value| truthy(Some(value))) {
        let last_key = round2
            .get("last_key")
            .map(py_str)
            .ok_or_else(|| format!("fixtures/{id}/fixture.json round2 has no last_key"))?;
        let delta = round2
            .get("delta")
            .map(py_str)
            .ok_or_else(|| format!("fixtures/{id}/fixture.json round2 has no delta"))?;
        lines.extend([
            String::new(),
            "## Changes since the last round".to_string(),
            format!("Last reviewed key: {last_key}"),
            String::new(),
            "Diff from the last reviewed version:".to_string(),
            "```diff".to_string(),
            delta.trim_end_matches('\n').to_string(),
            "```".to_string(),
            String::new(),
            "Earlier findings:".to_string(),
        ]);
        if let Some(earlier) = round2.get("earlier").and_then(Value::as_array) {
            for pair in earlier {
                let items = pair.as_array().cloned().unwrap_or_default();
                let finding = items.first().map(py_str).unwrap_or_default();
                let reason = items.get(1).map(py_str).unwrap_or_default();
                lines.push(format!("- Finding (important): {finding}"));
                lines.push(format!("  {reason}"));
            }
        }
    }
    lines.push(String::new());
    lines.push("## Full diff".to_string());
    lines.push(body.to_string());
    Ok(lines.join("\n"))
}

fn meta_json(meta: &Value, id: &str, key: &str) -> Result<String, String> {
    let get = |name: &str| {
        meta.get(name)
            .cloned()
            .ok_or_else(|| format!("fixtures/{id}/fixture.json has no {name}"))
    };
    let mut out = Map::new();
    out.insert("id".into(), Value::String(id.to_string()));
    out.insert("kind".into(), get("kind")?);
    out.insert("gate".into(), get("kind")?);
    out.insert("tier".into(), get("tier")?);
    out.insert("key".into(), Value::String(key.to_string()));
    out.insert("expect".into(), get("expect")?);
    out.insert("summary".into(), get("summary")?);
    Ok(format!(
        "{}\n",
        pyjson::dumps(
            &Value::Object(out),
            &DumpOpts {
                indent: Some(2),
                sort_keys: true,
                ensure_ascii: true,
                separators: None,
                escape_lone_surrogates: false,
            }
        )
    ))
}

// ---------------------------------------------------------------------------
// difflib.unified_diff over two text trees
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tag {
    Equal,
    Replace,
    Delete,
    Insert,
}

#[derive(Debug, Clone, Copy)]
struct Op {
    tag: Tag,
    i1: usize,
    i2: usize,
    j1: usize,
    j2: usize,
}

fn diff_trees(pre: &BTreeMap<String, String>, post: &BTreeMap<String, String>) -> String {
    let mut names: Vec<&String> = pre.keys().chain(post.keys()).collect();
    names.sort();
    names.dedup();
    let mut out = String::new();
    for name in names {
        let before = pre.get(name);
        let after = post.get(name);
        if before == after {
            continue;
        }
        let from_file = if before.is_some() {
            format!("a/{name}")
        } else {
            "/dev/null".to_string()
        };
        let to_file = if after.is_some() {
            format!("b/{name}")
        } else {
            "/dev/null".to_string()
        };
        let left = before
            .map(|text| splitlines_keepends(text))
            .unwrap_or_default();
        let right = after
            .map(|text| splitlines_keepends(text))
            .unwrap_or_default();
        out.push_str(&unified_diff(&left, &right, &from_file, &to_file, 3));
    }
    out
}

/// Python's `str.splitlines(keepends=True)`.
fn splitlines_keepends(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut index = 0;
    let mut start = 0;
    while index < chars.len() {
        let (position, character) = chars[index];
        let boundary = matches!(
            character,
            '\n' | '\r'
                | '\u{0b}'
                | '\u{0c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if boundary {
            let mut end = position + character.len_utf8();
            if character == '\r' && index + 1 < chars.len() && chars[index + 1].1 == '\n' {
                index += 1;
                end = chars[index].0 + 1;
            }
            out.push(text[start..end].to_string());
            start = end;
        }
        index += 1;
    }
    if start < text.len() {
        out.push(text[start..].to_string());
    }
    out
}

fn unified_diff(a: &[String], b: &[String], from_file: &str, to_file: &str, n: usize) -> String {
    let grouped = grouped_opcodes(opcodes(a, b), n);
    let mut out = String::new();
    let mut started = false;
    for group in grouped {
        if !started {
            started = true;
            out.push_str(&format!("--- {from_file}\n"));
            out.push_str(&format!("+++ {to_file}\n"));
        }
        let first = group[0];
        let last = group[group.len() - 1];
        out.push_str(&format!(
            "@@ -{} +{} @@\n",
            format_range(first.i1, last.i2),
            format_range(first.j1, last.j2)
        ));
        for op in group {
            match op.tag {
                Tag::Equal => {
                    for line in &a[op.i1..op.i2] {
                        out.push(' ');
                        out.push_str(line);
                    }
                }
                Tag::Replace | Tag::Delete => {
                    for line in &a[op.i1..op.i2] {
                        out.push('-');
                        out.push_str(line);
                    }
                    if op.tag == Tag::Replace {
                        for line in &b[op.j1..op.j2] {
                            out.push('+');
                            out.push_str(line);
                        }
                    }
                }
                Tag::Insert => {
                    for line in &b[op.j1..op.j2] {
                        out.push('+');
                        out.push_str(line);
                    }
                }
            }
        }
    }
    out
}

fn format_range(start: usize, stop: usize) -> String {
    let mut beginning = start + 1;
    let length = stop - start;
    if length == 1 {
        return beginning.to_string();
    }
    if length == 0 {
        beginning -= 1;
    }
    format!("{beginning},{length}")
}

/// `difflib.SequenceMatcher(None, a, b)` with `autojunk=True`.
struct Matcher<'a> {
    a: &'a [String],
    b_len: usize,
    b2j: HashMap<&'a str, Vec<usize>>,
}

impl<'a> Matcher<'a> {
    fn new(a: &'a [String], b: &'a [String]) -> Self {
        let mut b2j: HashMap<&'a str, Vec<usize>> = HashMap::new();
        for (index, line) in b.iter().enumerate() {
            b2j.entry(line.as_str()).or_default().push(index);
        }
        if b.len() >= 200 {
            let popular = b.len() / 100 + 1;
            b2j.retain(|_, indexes| indexes.len() <= popular);
        }
        Self {
            a,
            b_len: b.len(),
            b2j,
        }
    }

    fn longest_match(
        &self,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (mut best_i, mut best_j, mut best_size) = (alo, blo, 0usize);
        let empty: Vec<usize> = Vec::new();
        let mut previous: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut current: HashMap<usize, usize> = HashMap::new();
            for &j in self.b2j.get(self.a[i].as_str()).unwrap_or(&empty) {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let length = previous.get(&j.wrapping_sub(1)).copied().unwrap_or(0) + 1;
                current.insert(j, length);
                if length > best_size {
                    best_i = i + 1 - length;
                    best_j = j + 1 - length;
                    best_size = length;
                }
            }
            previous = current;
        }
        (best_i, best_j, best_size)
    }

    fn matching_blocks(&self) -> Vec<(usize, usize, usize)> {
        let mut queue = vec![(0usize, self.a.len(), 0usize, self.b_len)];
        let mut blocks = Vec::new();
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, size) = self.longest_match(alo, ahi, blo, bhi);
            if size > 0 {
                blocks.push((i, j, size));
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + size < ahi && j + size < bhi {
                    queue.push((i + size, ahi, j + size, bhi));
                }
            }
        }
        blocks.sort();
        let mut merged: Vec<(usize, usize, usize)> = Vec::new();
        let (mut i1, mut j1, mut k1) = (0usize, 0usize, 0usize);
        for (i2, j2, k2) in blocks {
            if i1 + k1 == i2 && j1 + k1 == j2 {
                k1 += k2;
            } else {
                if k1 > 0 {
                    merged.push((i1, j1, k1));
                }
                i1 = i2;
                j1 = j2;
                k1 = k2;
            }
        }
        if k1 > 0 {
            merged.push((i1, j1, k1));
        }
        merged.push((self.a.len(), self.b_len, 0));
        merged
    }
}

fn opcodes(a: &[String], b: &[String]) -> Vec<Op> {
    let matcher = Matcher::new(a, b);
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    for (ai, bj, size) in matcher.matching_blocks() {
        let tag = if i < ai && j < bj {
            Some(Tag::Replace)
        } else if i < ai {
            Some(Tag::Delete)
        } else if j < bj {
            Some(Tag::Insert)
        } else {
            None
        };
        if let Some(tag) = tag {
            out.push(Op {
                tag,
                i1: i,
                i2: ai,
                j1: j,
                j2: bj,
            });
        }
        i = ai + size;
        j = bj + size;
        if size > 0 {
            out.push(Op {
                tag: Tag::Equal,
                i1: ai,
                i2: i,
                j1: bj,
                j2: j,
            });
        }
    }
    out
}

fn grouped_opcodes(mut codes: Vec<Op>, n: usize) -> Vec<Vec<Op>> {
    if codes.is_empty() {
        codes = vec![Op {
            tag: Tag::Equal,
            i1: 0,
            i2: 1,
            j1: 0,
            j2: 1,
        }];
    }
    if codes[0].tag == Tag::Equal {
        codes[0].i1 = codes[0].i1.max(codes[0].i2.saturating_sub(n));
        codes[0].j1 = codes[0].j1.max(codes[0].j2.saturating_sub(n));
    }
    let last = codes.len() - 1;
    if codes[last].tag == Tag::Equal {
        codes[last].i2 = codes[last].i2.min(codes[last].i1 + n);
        codes[last].j2 = codes[last].j2.min(codes[last].j1 + n);
    }
    let double = n + n;
    let mut groups = Vec::new();
    let mut group: Vec<Op> = Vec::new();
    for code in codes {
        if code.tag == Tag::Equal && code.i2 - code.i1 > double {
            group.push(Op {
                tag: code.tag,
                i1: code.i1,
                i2: (code.i2).min(code.i1 + n),
                j1: code.j1,
                j2: (code.j2).min(code.j1 + n),
            });
            groups.push(std::mem::take(&mut group));
            group.push(Op {
                tag: code.tag,
                i1: (code.i1).max(code.i2.saturating_sub(n)),
                i2: code.i2,
                j1: (code.j1).max(code.j2.saturating_sub(n)),
                j2: code.j2,
            });
        } else {
            group.push(code);
        }
    }
    if !(group.len() == 1 && group[0].tag == Tag::Equal) {
        groups.push(group);
    }
    groups
}

// ---------------------------------------------------------------------------
// SHA-256 (content keys and inputs.sha256)
// ---------------------------------------------------------------------------

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_length = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut words = [0u32; 64];
        for index in 0..16 {
            words[index] = u32::from_be_bytes([
                chunk[index * 4],
                chunk[index * 4 + 1],
                chunk[index * 4 + 2],
                chunk[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    let mut out = String::with_capacity(64);
    for word in state {
        let _ = write!(out, "{word:08x}");
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn repr_matches_python() {
        assert_eq!(py_repr_str("plain"), "'plain'");
        assert_eq!(py_repr_str("a'b"), "\"a'b\"");
        assert_eq!(py_repr_str("a\"b"), "'a\"b'");
        assert_eq!(py_repr_str("a\\b"), "'a\\\\b'");
        assert_eq!(py_repr_str("a\nb\tc"), "'a\\nb\\tc'");
        assert_eq!(py_repr_str("päss"), "'päss'");
        assert_eq!(py_str(&Value::Null), "None");
        assert_eq!(
            py_repr(&pyjson::loads(r#"["a", 1, true, null]"#).unwrap()),
            "['a', 1, True, None]"
        );
    }

    #[test]
    fn splitlines_follows_python_boundaries() {
        assert_eq!(
            splitlines_keepends("a\nb\r\nc\rd"),
            vec!["a\n", "b\r\n", "c\r", "d"]
        );
        assert_eq!(splitlines_keepends("a\n"), vec!["a\n"]);
        assert_eq!(splitlines_keepends(""), Vec::<String>::new());
        assert_eq!(splitlines_keepends("a\u{2028}b"), vec!["a\u{2028}", "b"]);
    }

    #[test]
    fn unified_diff_matches_difflib_shape() {
        let a = splitlines_keepends("one\ntwo\nthree\n");
        let b = splitlines_keepends("one\nTWO\nthree\n");
        let diff = unified_diff(&a, &b, "a/x", "b/x", 3);
        assert_eq!(
            diff,
            "--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n"
        );
    }

    #[test]
    fn autojunk_purges_popular_lines() {
        let a: Vec<String> = (0..250).map(|index| format!("line{index}")).collect();
        let mut b = a.clone();
        b[100] = "changed".to_string();
        let matcher = Matcher::new(&a, &b);
        assert!(matcher.b2j.values().all(|indexes| indexes.len() <= 3));
    }

    #[test]
    fn pathlib_str_drops_dot_parts() {
        assert_eq!(pathlib_str(""), ".");
        assert_eq!(pathlib_str("a//b/./c/"), "a/b/c");
        assert_eq!(pathlib_str("/a/../b"), "/a/../b");
        assert_eq!(path_name("dir/kind-key.json"), "kind-key.json");
    }

    #[test]
    fn round_three_uses_ties_to_even() {
        assert_eq!(round_3(1.0), 1.0);
        assert_eq!(round_3(0.875), 0.875);
        assert_eq!(round_3(0.0625), 0.062);
        assert_eq!(round_3(1.0 / 3.0), 0.333);
        assert_eq!(round_3(2.0 / 3.0), 0.667);
    }

    #[test]
    fn usage_wrap_matches_argparse_layout() {
        assert_eq!(
            usage_text(78),
            "usage: score.py [--fixture FIXTURE] [--record RECORD] [--run RUN]\n                [--variant VARIANT] [--jsonl JSONL] [--append-jsonl]\n                [--allow-partial] [--help]"
        );
        assert_eq!(
            usage_text(38),
            "usage: score.py [--fixture FIXTURE]\n                [--record RECORD]\n                [--run RUN]\n                [--variant VARIANT]\n                [--jsonl JSONL]\n                [--append-jsonl]\n                [--allow-partial]\n                [--help]"
        );
        assert_eq!(usage_text(28).lines().count(), 9);
        if env::var_os("COLUMNS").is_none() {
            assert_eq!(usage_width(), 78);
        }
    }
}
