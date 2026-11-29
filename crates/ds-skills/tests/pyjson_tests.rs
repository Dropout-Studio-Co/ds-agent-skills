//! Byte-for-byte tests for [`ds_skills::pyjson`].
//!
//! `matches_cpython_json_dumps` is the differential oracle: it runs CPython's
//! `json.dumps` over `tests/fixtures/json_corpus.jsonl` for every option
//! combination and compares the bytes with the Rust writer. The corpus holds
//! unicode (emoji, CJK, astral pairs), control characters, nested empty
//! containers, float edge cases, integers beyond `u64`, key-order cases,
//! duplicate keys, the non-finite literals Python accepts (`NaN`, `Infinity`,
//! `-Infinity`, plus `1e999` which becomes `Infinity`) and 190 deterministic
//! pseudo-random doubles (`random.Random(20261129)` over raw IEEE-754 bit
//! patterns plus uniform samples).
//!
//! The oracle needs CPython 3.9 or newer. A missing interpreter, or one older
//! than 3.9, fails the test: set `DS_SKILLS_SKIP_PYTHON_DIFF=1` to skip it
//! deliberately.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use ds_skills::pyjson::{DumpOpts, dumps, loads};

/// Turns the missing-interpreter failure into an explicit opt-out.
const SKIP_ENV: &str = "DS_SKILLS_SKIP_PYTHON_DIFF";

/// Prints the interpreter version, refusing anything older than 3.9.
const PYTHON_VERSION: &str = r#"
import sys

if sys.version_info < (3, 9):
    sys.exit("python %s is older than 3.9" % sys.version.split()[0])
print("%d.%d.%d" % sys.version_info[:3])
"#;

/// The version of the expected CPython oracle, or `None` when the run opted out.
///
/// A missing `python3`, or one older than 3.9, is a failure rather than a silent
/// skip: the differential test is the only proof that the writer matches Python.
/// Both cases print what to do, and `DS_SKILLS_SKIP_PYTHON_DIFF=1` is the only
/// way out.
fn python3_or_skip() -> Option<String> {
    let skipped = std::env::var(SKIP_ENV).as_deref() == Ok("1");
    let output = match Command::new("python3")
        .args(["-I", "-c", PYTHON_VERSION])
        .output()
    {
        Ok(output) => output,
        Err(error) if skipped => {
            println!("python3 unavailable ({error}); {SKIP_ENV}=1, skipping the differential test");
            return None;
        }
        Err(error) => panic!(
            "python3 is required by the CPython differential test but could not be run: {error}\n\
             install Python 3.9 or newer, or set {SKIP_ENV}=1 to skip it deliberately"
        ),
    };
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if skipped {
            println!(
                "python3 is unusable ({reason}); {SKIP_ENV}=1, skipping the differential test"
            );
            return None;
        }
        panic!(
            "the CPython differential test needs Python 3.9 or newer: {reason}\n\
             install Python 3.9 or newer, or set {SKIP_ENV}=1 to skip it deliberately"
        );
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn render(text: &str, opts: &DumpOpts) -> String {
    dumps(&loads(text).expect("corpus line parses"), opts)
}

fn indent(level: usize) -> DumpOpts {
    DumpOpts {
        indent: Some(level),
        ..DumpOpts::default()
    }
}

#[test]
fn default_output_matches_python() {
    let text = r#"{"a":[1,2],"b":{},"c":[]}"#;
    assert_eq!(
        render(text, &DumpOpts::default()),
        r#"{"a": [1, 2], "b": {}, "c": []}"#
    );
}

#[test]
fn indent_two_puts_each_item_on_its_own_line() {
    let text = r#"{"a":[1,{"b":[]}],"c":{}}"#;
    let expected = "{\n  \"a\": [\n    1,\n    {\n      \"b\": []\n    }\n  ],\n  \"c\": {}\n}";
    assert_eq!(render(text, &indent(2)), expected);
}

#[test]
fn indent_one_and_zero() {
    assert_eq!(
        render(r#"{"a":[1]}"#, &indent(1)),
        "{\n \"a\": [\n  1\n ]\n}"
    );
    assert_eq!(render(r#"{"a":[1]}"#, &indent(0)), "{\n\"a\": [\n1\n]\n}");
}

#[test]
fn indent_keeps_empty_containers_compact() {
    assert_eq!(
        render("[{}, [], [[]], {\"a\": {}}]", &indent(2)),
        "[\n  {},\n  [],\n  [\n    []\n  ],\n  {\n    \"a\": {}\n  }\n]"
    );
}

#[test]
fn sort_keys_orders_by_unicode_code_point() {
    let text = r#"{"😀":1,"Z":2,"é":3,"中":4,"a":5,"":6}"#;
    let sorted = DumpOpts {
        sort_keys: true,
        ensure_ascii: false,
        ..DumpOpts::default()
    };
    assert_eq!(
        render(text, &sorted),
        r#"{"": 6, "Z": 2, "a": 5, "é": 3, "中": 4, "😀": 1}"#
    );
    let insertion = DumpOpts {
        ensure_ascii: false,
        ..DumpOpts::default()
    };
    assert_eq!(
        render(text, &insertion),
        r#"{"😀": 1, "Z": 2, "é": 3, "中": 4, "a": 5, "": 6}"#
    );
    let escaped = DumpOpts {
        sort_keys: true,
        ..DumpOpts::default()
    };
    assert_eq!(
        render(text, &escaped),
        r#"{"": 6, "Z": 2, "a": 5, "\u00e9": 3, "\u4e2d": 4, "\ud83d\ude00": 1}"#
    );
}

#[test]
fn ensure_ascii_escapes_every_non_ascii_character() {
    let text = "[\"é\", \"中\", \"😀\", \"\\u007f\", \"a\\u0001b\"]";
    assert_eq!(
        render(text, &DumpOpts::default()),
        r#"["\u00e9", "\u4e2d", "\ud83d\ude00", "\u007f", "a\u0001b"]"#
    );
    let raw = DumpOpts {
        ensure_ascii: false,
        ..DumpOpts::default()
    };
    // Control characters stay escaped even with `ensure_ascii=False`; DEL does not.
    assert_eq!(
        render(text, &raw),
        "[\"é\", \"中\", \"😀\", \"\u{7f}\", \"a\\u0001b\"]"
    );
}

#[test]
fn separators_override_the_defaults() {
    let compact = DumpOpts {
        separators: Some((String::from(","), String::from(":"))),
        ..DumpOpts::default()
    };
    assert_eq!(render(r#"{"a": [1, 2]}"#, &compact), r#"{"a":[1,2]}"#);
    let spaced = DumpOpts {
        separators: Some((String::from(" , "), String::from(" = "))),
        ..DumpOpts::default()
    };
    assert_eq!(render(r#"{"a": [1, 2]}"#, &spaced), r#"{"a" = [1 , 2]}"#);
}

#[test]
fn numbers_print_like_python() {
    let text = "[0, -1, 9223372036854775807, -9223372036854775808, 18446744073709551615, \
                1.0, 0.1, 1e-05, 1e16, 123456789012345678.0, -0.0, 5e-324, \
                1.7976931348623157e308]";
    assert_eq!(
        render(text, &DumpOpts::default()),
        "[0, -1, 9223372036854775807, -9223372036854775808, 18446744073709551615, \
         1.0, 0.1, 1e-05, 1e+16, 1.2345678901234568e+17, -0.0, 5e-324, \
         1.7976931348623157e+308]"
    );
}

#[test]
fn loads_keeps_first_position_and_last_value() {
    let value = loads(r#"{"a": 1, "b": 2, "a": 3}"#).expect("valid JSON");
    assert_eq!(dumps(&value, &DumpOpts::default()), r#"{"a": 3, "b": 2}"#);
}

#[test]
fn loads_reports_invalid_json() {
    assert!(loads("{").is_err());
    assert_eq!(
        dumps(&loads("null").expect("valid JSON"), &DumpOpts::default()),
        "null"
    );
}

#[test]
fn loads_keeps_python_number_semantics() {
    // Integer text stays an integer, float text stays a float.
    assert_eq!(
        render("[1, 1.0, -0, -0.0, 1E+2]", &DumpOpts::default()),
        "[1, 1.0, 0, -0.0, 100.0]"
    );
    // Out-of-range literals become infinities, as in Python.
    assert_eq!(
        render("[1e999, -1e999]", &DumpOpts::default()),
        "[Infinity, -Infinity]"
    );
    // Floats keep the correctly rounded value, not the parser's approximation.
    assert_eq!(
        render("[1.9651283062141054e-15]", &DumpOpts::default()),
        "[1.9651283062141054e-15]"
    );
}

const PYTHON_DUMPS: &str = r#"
import json, sys

jobs = json.load(sys.stdin)
out = sys.stdout.buffer
first = True
with open(sys.argv[1], encoding="utf-8") as corpus:
    for line in corpus:
        line = line.strip()
        if not line:
            continue
        document = json.loads(line)
        for opts in jobs["options"]:
            kwargs = {
                "indent": opts["indent"],
                "sort_keys": opts["sort_keys"],
                "ensure_ascii": opts["ensure_ascii"],
            }
            separators = opts["separators"]
            if separators is not None:
                kwargs["separators"] = (separators[0], separators[1])
            if not first:
                out.write(b"\x00")
            out.write(json.dumps(document, **kwargs).encode("utf-8"))
            first = False
"#;

fn option_sets() -> Vec<DumpOpts> {
    let mut sets = Vec::new();
    for indent in [None, Some(0), Some(1), Some(2)] {
        for sort_keys in [false, true] {
            for ensure_ascii in [false, true] {
                sets.push(DumpOpts {
                    indent,
                    sort_keys,
                    ensure_ascii,
                    separators: None,
                    escape_lone_surrogates: false,
                });
            }
        }
    }
    sets.push(DumpOpts {
        separators: Some((String::from(","), String::from(":"))),
        ..DumpOpts::default()
    });
    sets.push(DumpOpts {
        separators: Some((String::from(", "), String::from(" = "))),
        ..DumpOpts::default()
    });
    sets.push(DumpOpts {
        indent: Some(2),
        sort_keys: true,
        ensure_ascii: false,
        separators: Some((String::from(","), String::from(" : "))),
        escape_lone_surrogates: false,
    });
    sets
}

fn corpus_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/json_corpus.jsonl")
}

#[test]
fn matches_cpython_json_dumps() {
    let Some(python_version) = python3_or_skip() else {
        return;
    };
    let corpus_path = corpus_path();
    let corpus = std::fs::read_to_string(&corpus_path).expect("corpus file is readable");
    let lines: Vec<&str> = corpus
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert!(!lines.is_empty(), "corpus is not empty");

    let sets = option_sets();
    let options = sets
        .iter()
        .map(|opts| {
            serde_json::json!({
                "indent": opts.indent,
                "sort_keys": opts.sort_keys,
                "ensure_ascii": opts.ensure_ascii,
                "separators": opts.separators,
            })
        })
        .collect::<Vec<_>>();
    let payload = serde_json::json!({ "options": options }).to_string();

    let mut child = Command::new("python3")
        .args(["-I", "-c", PYTHON_DUMPS])
        .arg(&corpus_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 was already verified to run");
    child
        .stdin
        .as_mut()
        .expect("stdin is piped")
        .write_all(payload.as_bytes())
        .expect("options are written");
    let output = child.wait_with_output().expect("python3 runs");
    assert!(
        output.status.success(),
        "python3 failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<&[u8]> = output.stdout.split(|byte| *byte == 0).collect();
    assert_eq!(
        expected.len(),
        lines.len() * sets.len(),
        "one Python rendering per corpus line and option set"
    );

    for (line_index, line) in lines.iter().enumerate() {
        let value =
            loads(line).unwrap_or_else(|error| panic!("corpus line {}: {error}", line_index + 1));
        for (set_index, opts) in sets.iter().enumerate() {
            let ours = dumps(&value, opts);
            let theirs = expected[line_index * sets.len() + set_index];
            assert_eq!(
                ours.as_bytes(),
                theirs,
                "line {} with {opts:?}\n  rust: {ours}\n  py:   {}",
                line_index + 1,
                String::from_utf8_lossy(theirs)
            );
        }
    }

    println!(
        "matched CPython {python_version} json.dumps on {} corpus lines x {} option sets = {} documents",
        lines.len(),
        sets.len(),
        expected.len()
    );
}

/// Runs `ds-skills dev json-dumps` over `input` and returns its stdout.
fn run_json_dumps(input: &str, args: &[&str]) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ds-skills"))
        .args(["dev", "json-dumps"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the test binary runs");
    child
        .stdin
        .as_mut()
        .expect("stdin is piped")
        .write_all(input.as_bytes())
        .expect("input is written");
    let output = child.wait_with_output().expect("the test binary finishes");
    assert!(
        output.status.success(),
        "dev json-dumps failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// `dev json-dumps` must agree with CPython for real Plane 15/16 characters.
///
/// They live in the `U+F0000..=U+F07FF` range that `loads_cpython` uses for
/// lone-surrogate placeholders, but a real character is not a placeholder: the
/// command has to write the character CPython writes, never `\ud800`.
#[test]
fn dev_json_dumps_matches_cpython_for_plane_15_and_16() {
    if python3_or_skip().is_none() {
        return;
    }
    let raw = "\u{f0000}\u{f07ff}";
    let documents = [
        format!("[\"{raw}\"]"),
        // The same characters written as their surrogate-pair escapes.
        "[\"\\udb80\\udc00\\udb81\\udfff\"]".to_string(),
    ];
    let script = r#"
import json, sys

document = json.loads(sys.stdin.buffer.read().decode("utf-8"))
sys.stdout.write(json.dumps(document, ensure_ascii=sys.argv[1] == "1"))
"#;
    for document in &documents {
        for (flag, ensure_ascii) in [("-", true), ("--no-ensure-ascii", false)] {
            let args: &[&str] = if flag == "-" { &[] } else { &[flag] };
            let mut child = Command::new("python3")
                .args(["-I", "-c", script, if ensure_ascii { "1" } else { "0" }])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("python3 was already verified to run");
            child
                .stdin
                .as_mut()
                .expect("stdin is piped")
                .write_all(document.as_bytes())
                .expect("document is written");
            let theirs = child.wait_with_output().expect("python3 runs");
            assert!(
                theirs.status.success(),
                "python3 failed: {}",
                String::from_utf8_lossy(&theirs.stderr)
            );
            assert_eq!(
                run_json_dumps(document, args),
                theirs.stdout,
                "{document} with {flag}"
            );
        }
    }
}
