//! Differential test: TOML parsing against CPython 3.15's `tomllib`.
//!
//! `depup.py` parses Cargo/pyproject/rust-toolchain/cargo-config TOML with
//! `tomllib`, and Python 3.15 implements TOML 1.1. The port must accept and
//! reject exactly the same documents and produce the same values, so this test
//! compares both sides on a corpus built from every shape where a TOML 1.0
//! parser and `tomllib` disagree, plus a fuzz pass over number and datetime
//! tokens and the depths around the fixed nesting bound.
//!
//! Set `DS_SKILLS_SKIP_PYTHON_DIFF=1` to skip when Python is unavailable.

mod depup_support;

use std::io::Write;
use std::process::Stdio;

use depup_support::python::{python_command, skipped};
use ds_skills::depup::inventory::{load_toml, load_toml_checked};
use ds_skills::depup::toml_py::{MAX_TOML_NESTING, TomlError};
use ds_skills::pyjson::{self, DumpOpts};
use serde_json::Value;

/// Documents where the two implementations must agree, by construction.
fn corpus() -> Vec<&'static str> {
    vec![
        // TOML 1.1 additions: inline-table newlines and trailing commas.
        "a = {b = 1,}\n",
        "a = {b = 1 ,}\n",
        "a = {\n b = 1\n}\n",
        "a = {b = 1,\n c = 2}\n",
        "a = [{b = 1,}, {c = 2,}]\n",
        "[t]\na = {b = {c = 1,},}\n",
        // TOML 1.1 escapes.
        "a = \"\\e\"\n",
        "a = \"\\x41\"\n",
        "a = \"\\x7f\"\n",
        "a = \"\\xff\"\n",
        "a = \"\\e\\x41\\u0042\"\n",
        "a = '''\\x41'''\n",
        "a = \"\"\"\\e\"\"\"\n",
        // TOML 1.1 seconds-less datetimes and times.
        "a = 1979-05-27T07:32\n",
        "a = 1979-05-27 07:32\n",
        "a = 1979-05-27T07:32Z\n",
        "a = 1979-05-27T07:32:00\n",
        "a = 07:32\n",
        "a = 07:32:00.999999\n",
        "a = 1979-05-27\n",
        // Unbounded integers, which Python accepts and a 64-bit parser rejects.
        "a = 9223372036854775807\n",
        "a = 9223372036854775808\n",
        "a = -9223372036854775808\n",
        "a = -9223372036854775809\n",
        "a = 99999999999999999999\n",
        "a = 12345678901234567890123456789012345678901234567890\n",
        "a = 0x7fffffffffffffff\n",
        "a = 0xffffffffffffffffffff\n",
        "a = 0o777777777777777777777777\n",
        "a = 0b1111111111111111111111111111111111111111111111111111111111111111\n",
        "a = 1_000_000_000_000_000_000_000\n",
        "[dependencies]\nfoo = { version = \"1\", x = 99999999999999999999 }\n",
        "[dependencies]\nfoo = { version = \"1\", x = 99999999999999999999, y = -1 }\n",
        // Malformed numbers near the range boundary: `tomllib`'s `RE_NUMBER`
        // rejects these, so the masking retry must not rescue them.
        "a = 0099999999999999999999\n",
        "a = 009\n",
        "a = +0xffffffffffffffffffff\n",
        "a = 9999999999999999999_\n",
        "a = 99999999999999999999_\n",
        "a = 1__99999999999999999999\n",
        "a = 1.e400\n",
        "a = 01e400\n",
        "a = 1_e400\n",
        "a = 1e_400\n",
        "a = 1e400_\n",
        "a = 0x_1\n",
        "a = 0x1_\n",
        "a = 1e1_0\n",
        // Out-of-range numbers in key position are text, not values: the bare
        // key must keep its spelling while the sibling value is restored.
        "1e400 = 1\nb = 99999999999999999999\n",
        "0xffffffffffffffffffff = 1\nb = 99999999999999999999\n",
        "a.1e400 = 1\nb = 99999999999999999999\n",
        "a = {1e400 = 1, b = 99999999999999999999}\n",
        // Leap seconds, a `:60` time and year `0000` are invalid in `tomllib`,
        // though the `toml` crate accepts them.
        "a = 1979-05-27T00:00:60Z\n",
        "a = 1979-05-27T00:00:60\n",
        "a = 23:59:60\n",
        "a = 00:00:60.5\n",
        "a = 0000-01-01\n",
        "a = 0000-01-01T00:00:00Z\n",
        "[t]\nv = 1979-05-27T00:00:60Z\n",
        // Floats that overflow to an infinity in Python.
        "a = 1e400\n",
        "a = 1.0e400\n",
        "a = -1e400\n",
        "a = 1e308\n",
        "a = 1e-400\n",
        // Non-finite values that must stay non-finite.
        "a = nan\n",
        "a = +nan\n",
        "a = -nan\n",
        "a = inf\n",
        "a = -inf\n",
        "[dependencies]\nfoo = { version = \"1\", x = nan }\n",
        // A leading BOM: the crate accepts it, Python rejects it.
        "\u{feff}a = 1\n",
        "\u{feff}[a]\nb = 1\n",
        "\u{feff}",
        // Rejections both must share.
        "a = 1\na = 2\n",
        "a = 1\ra = 2\n",
        "a = 1 2\n",
        "a = \n",
        "a =\n",
        "= 1\n",
        "[a\nb = 1\n",
        "a = {b = 1\n",
        "a = \"unterminated\n",
        "a = \"\\q\"\n",
        "a = 07:32:61\n",
        "a = 2024-13-01\n",
        "é = 1\n",
        "# \u{7f}\na = 1\n",
        "a = \"\\u0000\"\n",
        "a = 1e\n",
        "a = +\n",
        "a = 0x\n",
        "a = [1, 2\n",
        // Accepted shapes that must round-trip.
        "a.b = 1\n",
        "\"\" = 1\n",
        "[a.b]\nc = 1\n",
        "[[a]]\nb = 1\n[[a]]\nb = 2\n",
        "a = \"\"\"x\ny\"\"\"\n",
        "a = '''x\ny'''\n",
        "a = \"\"\"\"quoted\"\"\"\"\n",
        "a\t=\t1\n",
        "a = 1 # comment\n",
        "a = [1, 2, 3,]\n",
        "# only a comment\n",
        "",
        "  \n\n",
        "a = true\nb = false\n",
        "a = 1_0.0_1\n",
        "a = 0.0\n",
        "a = -0.0\n",
        "a = 1e-7\n",
        "a = 'literal \\e'\n",
        "[tool.poetry.dependencies]\nserde = { version = \"^1\", features = [\"derive\"] }\n",
        "[workspace]\nmembers = [\"a\", \"b\"]\n",
        "[package]\nrust-version = \"1.85\"\n",
        "[toolchain]\npath = \"./toolchain\"\n",
        "[registries.evil]\nindex = \"x\"\n",
        "[patch.crates-io]\nserde = { path = \"x\" }\n",
        "a = { b = [1, {c = 2}], d = '''x''' }\n",
        "a = \"\\u00e9\"\n",
        "a = \"é\"\n",
        "a = \"\"\n",
        "a = 1979-05-27T00:32:00-07:00\n",
        // REVIEW-7 dotted keys: the scan must measure the same depth `tomllib`
        // descends, whether the value follows `=` or a `,`/`}` ends the key.
        "a.b = 1\n",
        "a.b.c = 1\n",
        "q = {a.b = 1}\n",
        "q = {a.b = 1,}\n",
        "q = {b = 1, c.d = 2}\n",
        "[\"a\".\"b\"]\nx = 1\n",
        "a . b = 1\n",
        // Rejections: a dotted key with no `=` inside an inline table or at the
        // root nests, but is not TOML.
        "q = {a.b}\n",
        "q = {a.b,}\n",
        "q = [{a.b}]\n",
        "q = {b = 1, c.d,}\n",
        "a.b\n",
        // REVIEW-9: `tomllib` skips line breaks and comments inside an inline
        // table only between entries, so these accepted shapes stay accepted.
        "a = {\n b = 1 }\n",
        "a = { b = 1\n}\n",
        "a = { b = 1\n, c = 2 }\n",
        "a = { b = 1,\n c = 2 }\n",
        "a = { b = 1,\n}\n",
        "a = { # note\n b = 1 }\n",
        "a = { b = 1 # note\n}\n",
        "a = { b = 1 # note\n, c = 2 }\n",
        "a = { b = 1, # note\n c = 2 }\n",
        "a = { b = [\n1,\n2\n] }\n",
        "a = [ { b = 1 },\n { c = 2 } ]\n",
        "a = { b = {\n c = 1\n } }\n",
        "a = {\n}\n",
        "a = {\r\n b = 1\r\n}\r\n",
        // REVIEW-9: a break or comment inside the key/value pair is never TOML,
        // while the `toml` crate accepts several of them for TOML 1.1.
        "a = { b\n= 1 }\n",
        "a = { b =\n1 }\n",
        "a = { b \n= 1 }\n",
        "t = { b\n}\n",
        "a = { b = 1\n c = 2 }\n",
        "a = { b # note\n= 1 }\n",
        "a = { b = # note\n1 }\n",
        "a = { b\n.c = 1 }\n",
        "a = { b.\nc = 1 }\n",
        "a = { b. # note\nc = 1 }\n",
        "a = { \"b\"\n= 1 }\n",
        "a = { \"\"\n= 1 }\n",
        "a = { b = { c\n= 1 } }\n",
        "a = { b = { c =\n1 } }\n",
        "a = [ { b =\n1 } ]\n",
        "a = { b =\n[1] }\n",
        "a = { b =\n{ c = 1 } }\n",
        "a = { b =\r\n1 }\r\n",
        "a = { b = { c = { d =\n1 } } }\n",
    ]
}

/// Documents built from numeric shapes around the 64-bit and `f64` boundaries.
fn numeric_corpus() -> Vec<String> {
    let mut documents: Vec<String> = Vec::new();
    for exponent in [1e6, 1e7, 1e8, 1e9, 1e10, 1e18, 1e19, 1e20, 1e30, 1e40] {
        documents.push(format!("a = {exponent:e}\n"));
    }
    for count in 18..=30usize {
        let decimal: String = std::iter::repeat_n('9', count).collect();
        documents.push(format!("a = {decimal}\n"));
        documents.push(format!("a = -{decimal}\n"));
        let hex: String = std::iter::repeat_n('f', count).collect();
        documents.push(format!("a = 0x{hex}\n"));
        let binary: String = std::iter::repeat_n('1', count).collect();
        documents.push(format!("a = 0b{binary}\n"));
        let octal: String = std::iter::repeat_n('7', count).collect();
        documents.push(format!("a = 0o{octal}\n"));
    }
    for exponent in [
        "307", "308", "309", "310", "400", "-307", "-308", "-309", "-400",
    ] {
        documents.push(format!("a = 1e{exponent}\n"));
        documents.push(format!("a = -1e{exponent}\n"));
        documents.push(format!("a = [1e{exponent}]\n"));
        documents.push(format!("[t]\nv = {{x = 1e{exponent}}}\n"));
    }
    documents
}

/// A deterministic fuzz sweep of number and datetime tokens.
///
/// Every token is written as a value (`a = TOKEN`); the two sides must agree
/// on whether `tomllib` accepts it and on the value it produces.
fn fuzz_corpus() -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let digits = ["0", "1", "9", "00", "01", "0099", "1_0", "_1", "1_", "1__0"];
    let signs = ["", "+", "-"];
    let prefixes = ["", "0x", "0o", "0b", "0X", "0B"];
    let bodies = [
        "", "0", "1", "f", "F", "ff", "1f", "777", "8", "2", "_1", "1_", "1__f",
    ];
    for sign in signs {
        for digits in digits {
            for exponent in [
                "", "e1", "E1", "e+1", "e-1", "e_1", "e1_", ".5", ".", ".5e3",
            ] {
                tokens.push(format!("{sign}{digits}{exponent}"));
            }
        }
    }
    for prefix in prefixes {
        for body in bodies {
            tokens.push(format!("{prefix}{body}"));
        }
    }
    // Numeric-looking words and near-datetimes.
    for token in [
        "1e400",
        "1E400",
        "-1e400",
        "+1e400",
        "1.e400",
        "01e400",
        "1_0e400",
        "1e400_0",
        "1e4_00",
        "99999999999999999999",
        "0xffffffffffffffffffff",
        "+0xffffffffffffffffffff",
        "-0xffffffffffffffffffff",
        "0xFFFFFFFFFFFFFFFFFFFF",
        "0o777777777777777777777777",
        "0b1111111111111111111111111111111111111111111111111111111111111111",
        "1979-05-27T00:00:60Z",
        "1979-05-27T00:00:59Z",
        "1979-05-27T23:59:60",
        "1979-05-27T00:00:60.5Z",
        "0000-01-01",
        "0000-01-01T00:00:00",
        "0001-01-01",
        "23:59:60",
        "23:59:59",
        "00:00:60.999999999",
        "24:00:00",
        "12:60:00",
        "1979-05-27 00:00:60Z",
        "1979-05-27t00:00:60z",
    ] {
        tokens.push(token.to_string());
    }
    tokens
        .into_iter()
        .map(|token| format!("a = {token}\n"))
        .collect()
}

/// Value-nesting and key-part documents at and inside the port's fixed bound.
///
/// The bound is the value-tree depth (see [`MAX_TOML_NESTING`]): `a = ...` adds
/// one level, so a document may nest `MAX_TOML_NESTING - 1` arrays or inline
/// tables below it. A header opens its table one level below the root, so a
/// header may hold `MAX_TOML_NESTING - 1` dotted parts while a dotted key may
/// hold `MAX_TOML_NESTING` (`k0.k1 = 1` ends in a scalar, not a table).
fn nesting_corpus() -> Vec<String> {
    let mut documents: Vec<String> = Vec::new();
    // At and under the bound, which arrays and inline tables share.
    for depth in [
        80usize,
        81,
        100,
        128,
        129,
        200,
        MAX_TOML_NESTING - 2,
        MAX_TOML_NESTING - 1,
    ] {
        documents.push(format!("a = {}1{}\n", "[".repeat(depth), "]".repeat(depth)));
    }
    for depth in [
        80usize,
        81,
        100,
        128,
        129,
        200,
        MAX_TOML_NESTING - 2,
        MAX_TOML_NESTING - 1,
    ] {
        documents.push(format!(
            "a = {}1{}\n",
            "{b = ".repeat(depth),
            "}".repeat(depth)
        ));
    }
    // Dotted keys and headers: the same fixed bound.
    for parts in [200usize, MAX_TOML_NESTING - 2, MAX_TOML_NESTING - 1] {
        let key = (0..parts)
            .map(|index| format!("k{index}"))
            .collect::<Vec<_>>()
            .join(".");
        documents.push(format!("[{key}]\nx = 1\n"));
    }
    for parts in [200usize, MAX_TOML_NESTING - 1, MAX_TOML_NESTING] {
        let key = (0..parts)
            .map(|index| format!("k{index}"))
            .collect::<Vec<_>>()
            .join(".");
        documents.push(format!("{key} = 1\n"));
    }
    // Deeply nested *separate* headers are not recursive for `tomllib`.
    for depth in [MAX_TOML_NESTING - 1] {
        let mut document = String::new();
        for level in 1..=depth {
            let key = (0..level)
                .map(|index| format!("k{index}"))
                .collect::<Vec<_>>()
                .join(".");
            document.push_str(&format!("[{key}]\n"));
        }
        documents.push(document);
    }
    // Every inline table starts a fresh key count, so sibling keys do not
    // accumulate (REVIEW-3 #2: Python accepts 1001 `{x.y = 1}` elements).
    let siblings = vec!["{x.y = 1}"; 1001].join(", ");
    documents.push(format!("m = [{siblings}]\n"));
    documents.push("m = [{a.b = 1}, {a.b = 1}, {a.b = 1}]\n".to_string());
    documents.push("m = {a = {b.c = 1}, d.e = 2, f = {g.h = 3}}\n".to_string());
    documents
}

/// Python's verdict per document: `ERRS`, `ERRR`, `TIMEDATA`, or the JSON text.
fn python_results(documents: &[String]) -> Vec<String> {
    let script = r#"
import json, sys, tomllib
out = []
for line in sys.stdin:
    doc = json.loads(line)
    try:
        value = tomllib.loads(doc)
    except RecursionError:
        out.append('ERRR')
        continue
    except Exception:
        out.append('ERRS')
        continue
    try:
        out.append(json.dumps(value, sort_keys=True, allow_nan=True))
    except TypeError:
        out.append('TIMEDATA')
print(json.dumps(out))
"#;
    let mut child = python_command()
        .arg("-I")
        .arg("-c")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 runs");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for document in documents {
            let line = pyjson::dumps(&Value::String(document.clone()), &DumpOpts::default());
            stdin.write_all(line.as_bytes()).expect("write stdin");
            stdin.write_all(b"\n").expect("write stdin");
        }
    }
    let output = child.wait_with_output().expect("python3 finishes");
    assert!(
        output.status.success(),
        "python3 failed (does it have tomllib?): {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("python JSON")
}

/// The Rust verdict for one document, in Python's `json.dumps` spelling.
fn rust_result(document: &str) -> String {
    match load_toml(document) {
        None => "ERRS".to_string(),
        Some(value) => pyjson::dumps(
            &value,
            &DumpOpts {
                sort_keys: true,
                ..DumpOpts::default()
            },
        ),
    }
}

/// Compare a corpus; certain verdict classes describe the same acceptance.
fn compare(documents: &[String], treat_recursion_as_error: bool) {
    let expected = python_results(documents);
    assert_eq!(expected.len(), documents.len(), "one result per document");
    let mut mismatches: Vec<String> = Vec::new();
    for (document, want) in documents.iter().zip(expected.iter()) {
        let got = rust_result(document);
        // `depup.py` only ever hands datetimes to `json.dumps`, which raises;
        // the port keeps the RFC 3339 text, so only acceptance is compared.
        // Past the bound (or CPython's own limit) `load_toml` returns `None`
        // for both `RecursionError` and `TOMLDecodeError`, so both map to `None`.
        let matches = if want == "TIMEDATA" {
            got != "ERRS"
        } else if want == "ERRR" && treat_recursion_as_error {
            got == "ERRS"
        } else {
            &got == want
        };
        if !matches {
            mismatches.push(format!("{document:.60?}: python {want}, rust {got}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} documents differ:\n{}",
        mismatches.len(),
        documents.len(),
        mismatches.join("\n")
    );
}

#[test]
fn toml_parsing_matches_tomllib() {
    if skipped() {
        return;
    }
    let mut documents: Vec<String> = corpus().into_iter().map(str::to_string).collect();
    documents.extend(numeric_corpus());
    assert!(documents.len() >= 50, "at least 50 documents");
    compare(&documents, false);
}

#[test]
fn toml_number_fuzz_matches_tomllib() {
    if skipped() {
        return;
    }
    let documents = fuzz_corpus();
    assert!(documents.len() >= 300, "at least 300 fuzz tokens");
    compare(&documents, false);
}

#[test]
fn toml_nesting_matches_tomllib() {
    if skipped() {
        return;
    }
    let documents = nesting_corpus();
    assert!(documents.len() >= 20, "at least 20 nesting documents");
    // Every corpus document is at or under the fixed bound, so the verdicts
    // must match exactly: no `RecursionError` on either side.
    compare(&documents, false);
}

/// The fixed nesting bound is a deliberate deviation from CPython: the bound
/// itself matches `tomllib` byte for byte, one level past it fails closed here
/// even though CPython's deeper limit still accepts the document.
#[test]
fn toml_nesting_bound_matches_python_and_fails_closed_past_it() {
    if skipped() {
        return;
    }
    let dotted = |parts: usize| {
        (0..parts)
            .map(|index| format!("k{index}"))
            .collect::<Vec<_>>()
            .join(".")
    };
    let at_bound: Vec<String> = vec![
        format!(
            "a = {}1{}\n",
            "[".repeat(MAX_TOML_NESTING - 1),
            "]".repeat(MAX_TOML_NESTING - 1)
        ),
        format!(
            "a = {}1{}\n",
            "{b = ".repeat(MAX_TOML_NESTING - 1),
            "}".repeat(MAX_TOML_NESTING - 1)
        ),
        format!("{} = 1\n", dotted(MAX_TOML_NESTING)),
        format!("[{}]\nx = 1\n", dotted(MAX_TOML_NESTING - 1)),
    ];
    compare(&at_bound, false);
    let past_bound: Vec<String> = vec![
        format!(
            "a = {}1{}\n",
            "[".repeat(MAX_TOML_NESTING),
            "]".repeat(MAX_TOML_NESTING)
        ),
        format!(
            "a = {}1{}\n",
            "{b = ".repeat(MAX_TOML_NESTING),
            "}".repeat(MAX_TOML_NESTING)
        ),
        format!("{} = 1\n", dotted(MAX_TOML_NESTING + 1)),
        format!("[{}]\nx = 1\n", dotted(MAX_TOML_NESTING)),
    ];
    // CPython accepts all four: its measured limits are about 322 nested
    // inline tables and 494 nested arrays, with 1000 key parts.
    for want in python_results(&past_bound) {
        assert!(
            want != "ERRS" && want != "ERRR",
            "python should accept a past-bound document, got {want}"
        );
    }
    for document in &past_bound {
        assert_eq!(
            load_toml_checked(document),
            Err(TomlError::Recursion),
            "{document:.40?} must fail closed"
        );
    }
}

/// The bound measures the *parsed* table depth, not the bracket stack: nested
/// inline tables with dotted keys add their parts along one path (REVIEW-4 #1).
/// Each level of `m = {k0...kP-1 = ...}` adds `P` levels plus `m` itself, so
/// `1 + levels * parts` is the depth `depup.py`'s recursive walk would descend.
#[test]
fn table_depth_counts_nested_inline_table_parts() {
    if skipped() {
        return;
    }
    let nest = |levels: usize, parts: usize| {
        let key = |level: usize| {
            (0..parts)
                .map(|index| format!("k{level}_{index}"))
                .collect::<Vec<_>>()
                .join(".")
        };
        let mut value = "1".to_string();
        for level in (0..levels).rev() {
            value = format!("{{{} = {value}}}", key(level));
        }
        format!("m = {value}\n")
    };
    // Depth 256 on each shape: CPython accepts it and the port must match.
    let at_bound = vec![
        nest(1, MAX_TOML_NESTING - 1),
        nest(2, (MAX_TOML_NESTING - 1) / 2),
        nest(8, (MAX_TOML_NESTING - 1) / 8),
    ];
    for (document, depth) in [
        (&at_bound[0], 1 + (MAX_TOML_NESTING - 1)),
        (&at_bound[1], 1 + 2 * ((MAX_TOML_NESTING - 1) / 2)),
        (&at_bound[2], 1 + 8 * ((MAX_TOML_NESTING - 1) / 8)),
    ] {
        assert!(depth <= MAX_TOML_NESTING, "case must sit at the bound");
        assert!(
            load_toml_checked(document).is_ok(),
            "depth {depth} must parse"
        );
    }
    compare(&at_bound, false);
    // One level deeper: every key is still far under the bound on its own, but
    // the path is 257 levels, which CPython accepts and the port refuses.
    let past_bound = vec![nest(1, MAX_TOML_NESTING), nest(2, MAX_TOML_NESTING / 2)];
    for want in python_results(&past_bound) {
        assert!(
            want != "ERRS" && want != "ERRR",
            "python should accept a past-bound document, got {want}"
        );
    }
    for document in &past_bound {
        assert_eq!(
            load_toml_checked(document),
            Err(TomlError::Recursion),
            "table depth 257 must fail closed"
        );
    }
}

/// A header that resolves through an array of tables names one level fewer
/// than the array's element adds (`[[a]]` then `[a.k0...]`), so the scan can
/// undercount by one; the exact post-parse walk catches it.
#[test]
fn table_depth_counts_the_array_element_a_header_resolves_through() {
    if skipped() {
        return;
    }
    let dotted = |parts: usize| {
        (0..parts)
            .map(|index| format!("k{index}"))
            .collect::<Vec<_>>()
            .join(".")
    };
    let document = |parts: usize| format!("[[a]]\n[a.{}]\nx = 1\n", dotted(parts));
    // Header parts = parts + 1, so the scan measures parts + 2 and the real
    // depth (array + element + parts) is parts + 3.
    let at_bound = document(MAX_TOML_NESTING - 3);
    assert!(load_toml_checked(&at_bound).is_ok(), "depth 256 must parse");
    compare(&[at_bound], false);
    let past_bound = document(MAX_TOML_NESTING - 2);
    // CPython accepts it; its `walk` limit is far deeper.
    assert!(
        python_results(std::slice::from_ref(&past_bound))[0] != "ERRS",
        "python should accept the document"
    );
    assert_eq!(
        load_toml_checked(&past_bound),
        Err(TomlError::Recursion),
        "depth 257 through an array element must fail closed"
    );
}

/// Inline tables start their own key count, so sibling and nested dotted keys
/// do not accumulate past the bound (REVIEW-3 #2).
#[test]
fn sibling_and_nested_inline_table_keys_do_not_accumulate() {
    if skipped() {
        return;
    }
    let siblings = vec!["{x.y = 1}"; 1001].join(", ");
    let documents: Vec<String> = vec![
        format!("m = [{siblings}]\n"),
        "m = {a = {b.c = 1}, d.e = 2, f = {g.h = 3}}\n".to_string(),
    ];
    for document in &documents {
        assert!(
            load_toml_checked(document).is_ok(),
            "within the bound, {document:.40?} must parse"
        );
    }
    compare(&documents, false);
}

/// The fail-closed hazard text distinguishes `RecursionError` from a decode
/// error, exactly as `depup._cargo_config_hazard` does.
#[test]
fn cargo_config_hazard_reports_recursion_error_like_python() {
    if skipped() {
        return;
    }
    let deep_array = format!("a = {}1{}\n", "[".repeat(2000), "]".repeat(2000));
    let deep_parts = {
        let key = (0..1001)
            .map(|index| format!("k{index}"))
            .collect::<Vec<_>>()
            .join(".");
        format!("[{key}]\nx = 1\n")
    };
    let cases: [(&str, String); 3] = [
        ("deep-array.toml", deep_array),
        ("deep-parts.toml", deep_parts),
        ("decode.toml", "a = \n".to_string()),
    ];
    let temp = depup_support::TempDir::new("toml-hazard-recursion");
    let script = r#"
import importlib.util, json, sys
spec = importlib.util.spec_from_file_location('depup_under_test', sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
out = []
for line in sys.stdin:
    path = json.loads(line)
    out.append(module._cargo_config_hazard(path))
print(json.dumps(out))
"#;
    let paths: Vec<String> = cases
        .iter()
        .map(|(name, content)| {
            let path = temp.join(name);
            depup_support::write(&path, content);
            path.to_string_lossy().into_owned()
        })
        .collect();
    let mut child = python_command()
        .arg("-I")
        .arg("-c")
        .arg(script)
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../skills/ds-deps-upgrade/scripts/depup.py")
                .canonicalize()
                .expect("depup.py exists"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 runs");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for path in &paths {
            let line = pyjson::dumps(&Value::String(path.clone()), &DumpOpts::default());
            stdin.write_all(line.as_bytes()).expect("write stdin");
            stdin.write_all(b"\n").expect("write stdin");
        }
    }
    let output = child.wait_with_output().expect("python3 finishes");
    assert!(
        output.status.success(),
        "python3 failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected: Vec<Option<String>> =
        serde_json::from_slice(&output.stdout).expect("python JSON");
    let got: Vec<Option<String>> = paths
        .iter()
        .map(|path| ds_skills::depup::hazard::cargo_config_hazard(std::path::Path::new(path)))
        .collect();
    assert_eq!(got, expected, "hazard text differs");
    assert_eq!(
        got[0].as_deref(),
        Some("is not valid TOML (RecursionError); not inspected")
    );
    assert_eq!(
        got[1].as_deref(),
        Some("is not valid TOML (RecursionError); not inspected")
    );
    assert_eq!(
        got[2].as_deref(),
        Some("is not valid TOML (TOMLDecodeError); not inspected")
    );
}
