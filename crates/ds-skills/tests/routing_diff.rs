//! Differential test: `ds-skills routing` against `routing_lib.py`.
//!
//! Every case copies `skills/ds-dev-protocol` into a temp directory, runs the
//! Python helper and the Rust binary against that *same* path (restoring the
//! copy in between, so error text that names the directory still compares byte
//! for byte), and asserts equal stdout, stderr and exit code. `sync` must also
//! leave byte-identical derived files.
//!
//! The mutations are the ones `skills/ds-dev-protocol/tests/smoke.sh` drives
//! through its `mutate.py` heredoc (read from that file at run time, so the two
//! suites cannot drift apart and every case is asserted to be one CPython
//! rejects), plus drifted derived files, invalid JSON, a missing
//! `routing.json`, unknown gates, tiers, triggers and argument shapes, a UTF-8
//! BOM, an over-long integer literal and lone surrogates in every field.
//!
//! The suite needs `python3` 3.9 or newer: a missing or older interpreter
//! fails it, unless `DS_SKILLS_SKIP_PYTHON_DIFF=1` asks for a skip.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

const BIN: &str = env!("CARGO_BIN_EXE_ds-skills");

/// Every mutation case `tests/smoke.sh` runs through `invalid_case`.
const MUTATIONS: &[&str] = &[
    "missing",
    "corrupt",
    "schema",
    "low",
    "max",
    "tab-model",
    "hash-model",
    "legacy-accounts",
    "suffix",
    "bad-driver",
    "empty-driver",
    "cost",
    "symlink",
    "no-marker",
    "dup-marker",
    "desc",
    "huge",
    "oc",
    "conductor-option",
    "allowed-unhashable",
    "nan-cost",
    "pending-model",
    "pending-option",
    "pending-conductor",
    "pending-gate",
    "ui-primary",
    "ui-missing",
    "ui-extra",
    "ui-empty",
    "ui-dup",
    "ui-model-id",
    "ui-effort",
    "gate-nonmono",
    "ui-nonmono",
];

/// Invalid JSON documents, each also rejected by CPython's decoder.
const INVALID_JSON: &[&str] = &[
    "{",
    "",
    "{\"a\":}",
    "[1,",
    "{\"a\" 1}",
    "{\"a\":1}x",
    "{\"a\":\"x",
    "{\"a\":\"\\q\"}",
    "{\"a\":1,}",
    "[1,]",
    "nul",
    "1.",
    "{\"a\": 01}",
    "{\n\"a\": 1,\n}",
];

/// The command matrix every fixture is checked against.
const COMMANDS: &[&[&str]] = &[
    &["check"],
    &["sync"],
    &["opencode-config"],
    &["impl-tsv"],
    &["gate-tsv", "plan"],
    &["ui-gate-tsv", "review"],
    &["conductor-tsv"],
    &["effort", "plan", "high"],
    &["ui-effort", "plan", "medium", "", "opus"],
    &["check-triggers", "plan", "arch-trust-state,scope-multi"],
];

fn skill_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crate lives at <repo>/crates/ds-skills")
        .join("skills")
        .join("ds-dev-protocol")
}

/// `(major, minor)` of the local `python3`, or `None` when it does not run.
fn python_version() -> Option<(u32, u32)> {
    static VERSION: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    *VERSION.get_or_init(|| {
        let output = Command::new("python3")
            .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut parts = text.trim().split('.');
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
    })
}

/// The differential suite is only meaningful against a real CPython 3.9+.
fn require_python() -> bool {
    let skip = std::env::var_os("DS_SKILLS_SKIP_PYTHON_DIFF").is_some_and(|value| value == "1");
    if skip {
        eprintln!("routing_diff: DS_SKILLS_SKIP_PYTHON_DIFF=1; skipping the differential test");
        return false;
    }
    match python_version() {
        Some(version) if version >= (3, 9) => true,
        Some((major, minor)) => panic!(
            "routing_diff needs python3 3.9 or newer; python3 is {major}.{minor}. Set DS_SKILLS_SKIP_PYTHON_DIFF=1 to skip."
        ),
        None => panic!(
            "routing_diff needs python3 3.9 or newer on PATH. Set DS_SKILLS_SKIP_PYTHON_DIFF=1 to skip."
        ),
    }
}

/// True when the interpreter has `sys.set_int_max_str_digits` (3.11+), which is
/// what makes an over-long integer literal a CPython error.
fn python_has_int_digit_limit() -> bool {
    python_version().is_some_and(|version| version >= (3, 11))
}

/// A scratch directory that removes itself.
struct Temp {
    root: PathBuf,
}

impl Temp {
    fn new(label: &str) -> Self {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "ds-routing-diff-{}-{label}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("temp dir");
        Self { root }
    }

    fn pristine(&self) -> PathBuf {
        self.root.join("pristine")
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn python(&self, args: &[&str]) -> Output {
        Command::new("python3")
            .arg("-I")
            .arg(self.work().join("scripts").join("routing_lib.py"))
            .args(args)
            .env("PYTHONPYCACHEPREFIX", self.root.join("pycache"))
            .output()
            .expect("python3 is available")
    }

    fn rust(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .arg("routing")
            .arg("--skill-dir")
            .arg(self.work())
            .args(args)
            .output()
            .expect("ds-skills runs")
    }

    /// Recreate `work/` from the pristine copy so both helpers see one path.
    fn reset(&self) {
        let work = self.work();
        if work.exists() {
            fs::remove_dir_all(&work).expect("clear the work copy");
        }
        copy_dir(&self.pristine(), &work).expect("copy the skill");
    }

    fn run_python(&self, args: &[&str]) -> Snapshot {
        self.reset();
        snapshot(self.python(args), &self.work())
    }

    fn run_rust(&self, args: &[&str]) -> Snapshot {
        self.reset();
        snapshot(self.rust(args), &self.work())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// One run's observable result: streams, exit code and both derived files.
#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    derived: Vec<(String, Vec<u8>)>,
}

fn snapshot(output: Output, dir: &Path) -> Snapshot {
    let mut derived = Vec::new();
    for relative in ["opencode/opencode.json", "SKILL.md"] {
        let bytes = fs::read(dir.join(relative)).unwrap_or_default();
        derived.push((relative.to_string(), bytes));
    }
    Snapshot {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
        derived,
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn describe_mismatch(label: &str, args: &[&str], python: &Snapshot, rust: &Snapshot) -> String {
    let mut report = format!("{label} [{}]\n", args.join(" "));
    if python.code != rust.code {
        report.push_str(&format!(
            "  exit: python {:?} rust {:?}\n",
            python.code, rust.code
        ));
    }
    if python.stdout != rust.stdout {
        report.push_str(&format!(
            "  stdout python <<<{}>>>\n  stdout rust   <<<{}>>>\n",
            text(&python.stdout),
            text(&rust.stdout)
        ));
    }
    if python.stderr != rust.stderr {
        report.push_str(&format!(
            "  stderr python <<<{}>>>\n  stderr rust   <<<{}>>>\n",
            text(&python.stderr),
            text(&rust.stderr)
        ));
    }
    for ((name, left), (_, right)) in python.derived.iter().zip(rust.derived.iter()) {
        if left != right {
            report.push_str(&format!(
                "  derived {name} differs (python {} bytes, rust {} bytes)\n",
                left.len(),
                right.len()
            ));
        }
    }
    report
}

/// Run one command against a pristine copy and compare both helpers.
fn compare(temp: &Temp, label: &str, args: &[&str], failures: &mut Vec<String>) {
    let python = temp.run_python(args);
    let rust = temp.run_rust(args);
    if python != rust {
        failures.push(describe_mismatch(label, args, &python, &rust));
    }
}

/// Build a pristine template from the real skill, then apply `build` to it.
fn fixture(label: &str, build: impl Fn(&Path)) -> Temp {
    let temp = Temp::new(label);
    copy_dir(&skill_dir(), &temp.pristine()).expect("copy the skill");
    build(&temp.pristine());
    temp
}

/// The `mutate.py` heredoc `tests/smoke.sh` runs, taken from that file.
fn mutate_script() -> String {
    let smoke = skill_dir().join("tests").join("smoke.sh");
    let text = fs::read_to_string(&smoke).expect("read smoke.sh");
    let mut body: Vec<&str> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if !inside {
            inside = line.contains("<<'PY'") && line.contains("mutate.py");
            continue;
        }
        if line == "PY" {
            assert!(!body.is_empty(), "the mutate.py heredoc is empty");
            return body.join("\n");
        }
        body.push(line);
    }
    panic!("smoke.sh holds no mutate.py heredoc");
}

fn mutate_case(label: &str, case: &str) -> Temp {
    fixture(label, |dir| {
        let script = dir.parent().expect("temp root").join("mutate.py");
        fs::write(&script, mutate_script()).expect("write mutate.py");
        let status = Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg(dir)
            .arg(case)
            .status()
            .expect("python3 is available");
        assert!(status.success(), "mutate.py failed for {case}");
    })
}

/// Every read-only command and argument shape against the real skill content.
#[test]
fn every_command_matches_on_the_real_skill() {
    if !require_python() {
        return;
    }
    let temp = fixture("real", |_| {});
    let mut failures = Vec::new();
    for args in COMMANDS {
        compare(&temp, "real", args, &mut failures);
    }
    for gate in ["plan", "review", "security", "epoch"] {
        compare(&temp, "real", &["gate-tsv", gate], &mut failures);
        compare(&temp, "real", &["ui-gate-tsv", gate], &mut failures);
        for tier in ["low", "medium", "high"] {
            for trigger in [&[][..], &[""][..], &["0"][..], &["1"][..]] {
                let mut args = vec!["effort", gate, tier];
                args.extend_from_slice(trigger);
                compare(&temp, "real", &args, &mut failures);
            }
        }
    }
    for route in ["opus", "neon", "deepseek", "nope"] {
        compare(
            &temp,
            "real",
            &["ui-effort", "plan", "medium", "", route],
            &mut failures,
        );
        compare(
            &temp,
            "real",
            &["ui-effort", "review", "high", "1", route],
            &mut failures,
        );
    }
    for raw in [
        "arch-trust-state",
        "arch-trust-state,scope-multi,arch-trust-state",
        "diff-large",
        "",
        " ",
        " a",
        "a,",
        "legacy-trigger",
        "bogus",
    ] {
        for gate in ["plan", "review", "security", "epoch", "bogus"] {
            compare(&temp, "real", &["check-triggers", gate, raw], &mut failures);
        }
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// The smoke suite's mutation matrix, every command, `sync` files included.
///
/// Each case is asserted to be one CPython itself rejects, so a case that
/// stopped being invalid fails here instead of passing quietly.
#[test]
fn mutations_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures = Vec::new();
    for case in MUTATIONS {
        let temp = mutate_case(case, case);
        let rejected = temp.run_python(&["check"]);
        assert_eq!(
            rejected.code,
            Some(2),
            "python3 must reject the {case:?} mutation: {}",
            text(&rejected.stderr)
        );
        for args in COMMANDS {
            compare(&temp, case, args, &mut failures);
        }
        compare(
            &temp,
            case,
            &["check-triggers", "plan", "bogus"],
            &mut failures,
        );
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// A hand-drifted derived file set: drift is reported, sync repairs it, then
/// `check` is clean and a second `sync` changes nothing.
#[test]
fn drifted_derived_files_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let temp = fixture("drift", |dir| {
        let op = dir.join("opencode").join("opencode.json");
        let text = fs::read_to_string(&op).expect("opencode.json");
        let drifted = text.replace("\"model\": ", "\"model\": \"drifted/model#low\", \"was\": ");
        fs::write(&op, drifted).expect("write drifted opencode.json");
        let skill = dir.join("SKILL.md");
        let text = fs::read_to_string(&skill).expect("SKILL.md");
        fs::write(
            &skill,
            text.replace("Four roles, one model each", "Drifted roles"),
        )
        .expect("write drifted SKILL.md");
    });
    let mut failures = Vec::new();
    for args in [&["check"][..], &["sync"][..], &["check"][..]] {
        compare(&temp, "drift", args, &mut failures);
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// Invalid JSON documents report CPython's decoder messages.
#[test]
fn invalid_json_matches_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures = Vec::new();
    for document in INVALID_JSON {
        let temp = fixture("invalid-json", |dir| {
            fs::write(dir.join("routing.json"), document).expect("write routing.json");
        });
        for args in [&["check"][..], &["sync"][..], &["opencode-config"][..]] {
            compare(&temp, "invalid-json", args, &mut failures);
        }
        // The derived-file readers parse their own JSON too.
        let broken = fixture("invalid-opencode", |dir| {
            fs::write(dir.join("opencode").join("opencode.json"), document)
                .expect("write opencode.json");
        });
        compare(&broken, "invalid-opencode", &["check"], &mut failures);
        compare(&broken, "invalid-opencode", &["sync"], &mut failures);
        compare(
            &broken,
            "invalid-opencode",
            &["opencode-config"],
            &mut failures,
        );
    }
    failures.sort();
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// A `routing.json` edit through `serde_json`, written back like Python's
/// `json.dumps(indent=1)`, so a case can mutate values `smoke.sh` never does.
fn edit_routing(dir: &Path, edit: impl Fn(&mut serde_json::Value)) {
    let path = dir.join("routing.json");
    let text = fs::read_to_string(&path).expect("read routing.json");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("routing.json parses");
    edit(&mut value);
    let rendered = ds_skills::pyjson::dumps(
        &value,
        &ds_skills::pyjson::DumpOpts {
            indent: Some(1),
            ..ds_skills::pyjson::DumpOpts::default()
        },
    );
    fs::write(&path, format!("{rendered}\n")).expect("write routing.json");
}

/// A lone `\ud800` escape CPython decodes but cannot encode.
///
/// Rust stores it as a placeholder instead of dropping it to U+FFFD, so every
/// command that would write it fails closed with CPython's exit code and codec
/// message, and nothing is rewritten.
#[test]
fn lone_surrogates_fail_closed_like_cpython() {
    if !require_python() {
        return;
    }
    let mut failures = Vec::new();
    for field in ["label", "provider", "model_id", "option_key", "model"] {
        let temp = fixture("surrogate", |dir| {
            let path = dir.join("routing.json");
            let text = fs::read_to_string(&path).expect("read routing.json");
            let needle = format!("\"{field}\": \"");
            assert!(text.contains(&needle), "routing.json holds {field}");
            let marked = text.replacen(&needle, &format!("{needle}\\ud800"), 1);
            fs::write(&path, marked).expect("write routing.json");
        });
        for args in COMMANDS {
            compare(&temp, field, args, &mut failures);
        }
        // The port must never fall back to U+FFFD, and must never write.
        for args in [&["check"][..], &["sync"][..], &["conductor-tsv"][..]] {
            let rust = temp.run_rust(args);
            assert!(
                !text(&rust.stdout).contains('\u{fffd}')
                    && !text(&rust.stderr).contains('\u{fffd}'),
                "{field} {args:?} leaked U+FFFD: {rust:?}"
            );
        }
    }
    // A real surrogate pair is an ordinary character in both implementations.
    let paired = fixture("surrogate-pair", |dir| {
        let path = dir.join("routing.json");
        let text = fs::read_to_string(&path).expect("read routing.json");
        let marked = text.replacen("\"label\": \"", "\"label\": \"\\ud83d\\ude00 ", 1);
        fs::write(&path, marked).expect("write routing.json");
    });
    for args in [&["check"][..], &["sync"][..], &["conductor-tsv"][..]] {
        compare(&paired, "surrogate-pair", args, &mut failures);
    }
    // The derived files are read as JSON too, so a surrogate there has to
    // follow CPython through the same re-encoding.
    for (label, needle, value) in [
        (
            "opencode-model-surrogate",
            "\"model\": \"",
            "\"model\": \"\\ud800",
        ),
        (
            "opencode-schema-surrogate",
            "\"$schema\": \"",
            "\"$schema\": \"\\ud800",
        ),
    ] {
        let derived = fixture(label, |dir| {
            let path = dir.join("opencode").join("opencode.json");
            let text = fs::read_to_string(&path).expect("read opencode.json");
            assert!(text.contains(needle), "opencode.json holds {needle}");
            fs::write(&path, text.replacen(needle, value, 1)).expect("write opencode.json");
        });
        for args in [&["check"][..], &["sync"][..], &["opencode-config"][..]] {
            compare(&derived, label, args, &mut failures);
        }
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// `ui_gates` routes that are not strings keep CPython's `%r` message.
#[test]
fn non_string_ui_routes_are_reported_like_cpython() {
    if !require_python() {
        return;
    }
    let mut failures = Vec::new();
    let one = fixture("ui-route-7", |dir| {
        edit_routing(dir, |cfg| {
            let plan = cfg["ui_gates"]["plan"].as_array_mut().expect("plan list");
            plan.push(serde_json::json!({"route": 7}));
        });
    });
    for args in COMMANDS {
        compare(&one, "ui-route-7", args, &mut failures);
    }
    let two = fixture("ui-routes-7-8", |dir| {
        edit_routing(dir, |cfg| {
            let plan = cfg["ui_gates"]["plan"].as_array_mut().expect("plan list");
            plan.push(serde_json::json!({"route": 7}));
            plan.push(serde_json::json!({"route": 8}));
        });
    });
    for args in COMMANDS {
        compare(&two, "ui-routes-7-8", args, &mut failures);
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
    // The message names the value, not `None`.
    let rust = one.run_rust(&["check"]);
    assert_eq!(rust.code, Some(2), "rust check: {rust:?}");
    assert_eq!(
        text(&rust.stderr),
        "routing_lib: ui_gates plan route 7 is not an active model/option_key route or is a pending primary\n"
    );
    let rust = two.run_rust(&["check"]);
    assert_eq!(
        text(&rust.stderr),
        "routing_lib: ui_gates plan route 7 is not an active model/option_key route or is a pending primary\n"
    );
}

/// A UTF-8 BOM and an over-long integer literal carry CPython's own messages.
#[test]
fn bom_and_int_digit_limit_match_cpython() {
    if !require_python() {
        return;
    }
    let mut failures = Vec::new();
    let bom = fixture("bom", |dir| {
        let path = dir.join("routing.json");
        let text = fs::read_to_string(&path).expect("read routing.json");
        fs::write(&path, format!("\u{feff}{text}")).expect("write routing.json");
    });
    for args in COMMANDS {
        compare(&bom, "bom", args, &mut failures);
    }
    let rust = bom.run_rust(&["check"]);
    assert_eq!(rust.code, Some(2), "rust check on a BOM: {rust:?}");
    assert_eq!(
        text(&rust.stderr),
        "routing_lib: Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)\n"
    );
    if python_has_int_digit_limit() {
        let huge = fixture("int-limit", |dir| {
            let path = dir.join("routing.json");
            let text = fs::read_to_string(&path).expect("read routing.json");
            let digits = format!("\"schema_version\": 1{}", "0".repeat(5000));
            let replaced = text.replacen("\"schema_version\": 1", &digits, 1);
            fs::write(&path, replaced).expect("write routing.json");
        });
        for args in COMMANDS {
            compare(&huge, "int-limit", args, &mut failures);
        }
        let rust = huge.run_rust(&["check"]);
        assert_eq!(rust.code, Some(2), "rust check on 5001 digits: {rust:?}");
        assert_eq!(
            text(&rust.stderr),
            "routing_lib: Exceeds the limit (4300 digits) for integer string conversion: value has 5001 digits; use sys.set_int_max_str_digits() to increase the limit\n"
        );
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// A valid document that is not a routing object fails closed identically.
#[test]
fn non_routing_documents_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let mut failures = Vec::new();
    for document in [
        "[]",
        "null",
        "3",
        "\"routing\"",
        "{}",
        "{\"schema_version\": 1.0}",
    ] {
        let temp = fixture("shape", |dir| {
            fs::write(dir.join("routing.json"), document).expect("write routing.json");
        });
        for args in [&["check"][..], &["sync"][..], &["impl-tsv"][..]] {
            compare(&temp, "shape", args, &mut failures);
        }
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// A missing `routing.json` names the same absolute path and errno.
#[test]
fn missing_routing_file_matches_the_python_helper() {
    if !require_python() {
        return;
    }
    let temp = fixture("missing", |dir| {
        fs::remove_file(dir.join("routing.json")).expect("remove routing.json");
    });
    let mut failures = Vec::new();
    for args in COMMANDS {
        compare(&temp, "missing", args, &mut failures);
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// Unknown gates, tiers, triggers and argument counts fail closed identically.
#[test]
fn unknown_gates_tiers_triggers_and_usage_match_the_python_helper() {
    if !require_python() {
        return;
    }
    let temp = fixture("unknown", |_| {});
    let mut failures = Vec::new();
    for args in [
        &["ui-gate-tsv", "security"][..],
        &["ui-gate-tsv", "bogus"][..],
        &["ui-effort", "bogus", "low"][..],
        &["ui-effort", "security", "high"][..],
        &["effort", "plan", "bogus"][..],
        &["ui-effort", "plan", "medium", "", "nope"][..],
        &["check-triggers", "bogus", "x"][..],
        &["check-triggers", "plan", "legacy-trigger"][..],
        &["check-triggers", "epoch", "attack-surface"][..],
        &["check-triggers", "plan"][..],
        &["gate-tsv"][..],
        &["gate-tsv", "plan", "extra"][..],
        &["ui-gate-tsv"][..],
        &["effort", "plan"][..],
        &["effort", "plan", "medium", "x", "y"][..],
        &["ui-effort", "plan", "medium", "x", "y", "z"][..],
        &[][..],
        &[""][..],
        &["bogus"][..],
        &["conductor"][..],
        &["impl-tsv", "extra"][..],
        &["check", "extra"][..],
        &["sync", "extra"][..],
    ] {
        compare(&temp, "unknown", args, &mut failures);
    }
    assert!(
        failures.is_empty(),
        "differential mismatches:\n{}",
        failures.join("\n")
    );
}

/// CPython raises an uncaught `KeyError` for an unknown gate on `gate-tsv` and
/// `effort`; the port reports a clean `routing_lib: unknown gate ...` instead.
/// This is the one deliberate deviation, asserted here so it stays visible.
#[test]
fn unknown_gate_on_a_tsv_query_reports_cleanly_instead_of_crashing() {
    if !require_python() {
        return;
    }
    let temp = fixture("unknown-gate", |_| {});
    for args in [&["gate-tsv", "bogus"][..], &["effort", "bogus", "low"][..]] {
        let python = temp.run_python(args);
        assert_eq!(python.code, Some(1), "python crashes for {args:?}");
        assert!(
            text(&python.stderr).starts_with("Traceback (most recent call last):"),
            "python traceback for {args:?}: {}",
            text(&python.stderr)
        );
        let rust = temp.run_rust(args);
        assert_eq!(rust.code, Some(2), "rust exits 2 for {args:?}");
        assert_eq!(
            text(&rust.stderr),
            "routing_lib: unknown gate bogus\n",
            "rust message for {args:?}"
        );
        assert!(rust.stdout.is_empty(), "rust prints nothing for {args:?}");
    }
}

/// `sync` on an in-sync copy rewrites nothing and reports success.
#[test]
fn sync_is_a_noop_when_the_derived_files_are_current() {
    if !require_python() {
        return;
    }
    let temp = fixture("noop", |_| {});
    let python = temp.run_python(&["check"]);
    assert_eq!(python.code, Some(0), "python check: {python:?}");
    let rust = temp.run_rust(&["check"]);
    assert_eq!(rust.code, Some(0), "rust check: {rust:?}");
    let before = temp.run_rust(&["check"]).derived;
    let synced = temp.run_rust(&["sync"]);
    assert_eq!(synced.code, Some(0), "rust sync: {synced:?}");
    assert_eq!(
        before, synced.derived,
        "sync must not rewrite in-sync files"
    );
    // The module API agrees with the CLI about the derived bytes.
    let skill = temp.work();
    let (_, pairs) = ds_skills::routing::inspect(&skill).expect("inspect");
    for pair in pairs {
        let on_disk = fs::read(&pair.path).expect("derived file");
        assert_eq!(on_disk, pair.wanted.as_bytes(), "{}", pair.path.display());
    }
}

/// The library surface later ports call mirrors the Python names.
#[test]
fn library_surface_matches_routing_json() {
    if !require_python() {
        return;
    }
    let dir = skill_dir();
    let cfg = ds_skills::routing::load(&dir).expect("routing.json loads");
    let implementer = ds_skills::routing::implementer(&cfg).expect("implementer");
    assert_eq!(
        implementer.pinned,
        format!("{}#{}", implementer.model, implementer.effort)
    );
    assert_eq!(
        implementer.model,
        format!("{}/{}", implementer.provider, implementer.model_id)
    );
    assert_eq!(implementer.max_cost_text(), "0");
    let conductor = ds_skills::routing::conductor(&cfg).expect("conductor");
    assert_eq!(conductor.effort, "medium");
    let plan = ds_skills::routing::gate_contract(&cfg, "plan").expect("plan contract");
    assert_eq!(plan.route, "neon");
    assert_eq!(plan.model, "gemini-4-neon");
    assert_eq!(plan.driver_kind, "antigravity");
    let ui = ds_skills::routing::gate_contracts(&cfg, "plan", true).expect("ui contracts");
    assert_eq!(ui.len(), 2);
    assert_eq!(ui[0].route, "opus");
    assert_eq!(
        ds_skills::routing::option_keys(&cfg),
        vec!["thought_level", "effort"]
    );
    assert_eq!(
        ds_skills::routing::effort_for(&cfg, "review", "low", true, false, None).expect("trigger"),
        "high"
    );
    assert_eq!(
        ds_skills::routing::effort_for(&cfg, "review", "low", false, false, None).expect("base"),
        "medium"
    );
    assert_eq!(
        ds_skills::routing::allowed_efforts_for(&cfg, "epoch", "medium", false, None)
            .expect("epoch")
            .len(),
        1
    );
    assert_eq!(
        ds_skills::routing::parse_triggers(
            "plan",
            "arch-trust-state,scope-multi,arch-trust-state",
            false
        )
        .expect("triggers"),
        vec!["arch-trust-state", "scope-multi"]
    );
    let block = ds_skills::routing::render_block(&cfg).expect("block");
    assert!(block.starts_with(ds_skills::routing::START));
    assert!(block.ends_with(ds_skills::routing::END));
    assert!(
        ds_skills::routing::describe(&cfg)
            .expect("describe")
            .contains("conducts (Medium always)")
    );
}

/// The Python helper itself still passes its own `check` (no fixture drift).
#[test]
fn the_repository_skill_is_in_sync() {
    if !require_python() {
        return;
    }
    let dir = skill_dir();
    let output = Command::new("python3")
        .arg("-I")
        .arg(dir.join("scripts").join("routing_lib.py"))
        .arg("check")
        .output()
        .expect("python3 is available");
    assert_eq!(
        output.status.code(),
        Some(0),
        "python check: {}",
        text(&output.stderr)
    );
    let output = Command::new(BIN)
        .arg("routing")
        .arg("--skill-dir")
        .arg(&dir)
        .args(["check"])
        .output()
        .expect("ds-skills runs");
    assert_eq!(
        output.status.code(),
        Some(0),
        "rust check: {}",
        text(&output.stderr)
    );
}
