//! Byte-for-byte tests for [`ds_skills::pyjson`].
//!
//! `json_corpus_parses_and_renders_deterministically` walks
//! `tests/fixtures/json_corpus.jsonl` and proves every line parses and renders
//! to the same bytes on repeated calls and across option sets. The corpus holds
//! unicode (emoji, CJK, astral pairs), control characters, nested empty
//! containers, float edge cases, integers beyond `u64`, key-order cases,
//! duplicate keys, the non-finite literals Python accepts (`NaN`, `Infinity`,
//! `-Infinity`, plus `1e999` which becomes `Infinity`) and 190 deterministic
//! pseudo-random doubles (`random.Random(20261129)` over raw IEEE-754 bit
//! patterns plus uniform samples).
//!
//! No Python interpreter is needed: the corpus, the option sets and the
//! committed expectations are the only oracle.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use ds_skills::pyjson::{DumpOpts, dumps, loads};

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
fn json_corpus_parses_and_renders_deterministically() {
    let corpus = std::fs::read_to_string(corpus_path()).expect("corpus file is readable");
    let lines: Vec<&str> = corpus
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert!(!lines.is_empty(), "corpus is not empty");

    let sets = option_sets();
    for (line_index, line) in lines.iter().enumerate() {
        let value =
            loads(line).unwrap_or_else(|error| panic!("corpus line {}: {error}", line_index + 1));
        for opts in &sets {
            let rendered = dumps(&value, opts);
            let repeated = dumps(&loads(line).expect("corpus line parses again"), opts);
            assert_eq!(
                rendered,
                repeated,
                "line {} with {opts:?} rendered differently on a second call",
                line_index + 1
            );
        }
    }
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

/// `dev json-dumps` must handle real Plane 15/16 characters exactly.
///
/// They live in the `U+F0000..=U+F07FF` range that `loads_cpython` uses for
/// lone-surrogate placeholders, but a real character is not a placeholder: the
/// command has to escape it as a surrogate pair, or write it as UTF-8 when
/// `--no-ensure-ascii` is set.
#[test]
fn dev_json_dumps_handles_plane_15_and_16() {
    let raw = "\u{f0000}\u{f07ff}";
    let documents = [
        format!("[\"{raw}\"]"),
        // The same characters written as their surrogate-pair escapes.
        "[\"\\udb80\\udc00\\udb81\\udfff\"]".to_string(),
    ];
    let expected_ascii = "[\"\\udb80\\udc00\\udb81\\udfff\"]";
    let expected_raw = format!("[\"{raw}\"]");
    for document in &documents {
        assert_eq!(
            run_json_dumps(document, &[]),
            expected_ascii.as_bytes(),
            "{document} with ensure-ascii"
        );
        assert_eq!(
            run_json_dumps(document, &["--no-ensure-ascii"]),
            expected_raw.as_bytes(),
            "{document} with --no-ensure-ascii"
        );
    }
}
