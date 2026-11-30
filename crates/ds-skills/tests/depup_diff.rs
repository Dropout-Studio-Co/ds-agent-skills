//! Differential tests: run the Python helper and the Rust port on identical
//! fixture repositories and compare JSON output and run state trees.
//!
//! Set `DS_SKILLS_SKIP_PYTHON_DIFF=1` to skip when Python is unavailable.

mod depup_support;

use depup_support::python::{python_command, skipped};

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use depup_support::{TempDir, git, git_init, js_monorepo, write};
use ds_skills::depup::toml_py::MAX_TOML_NESTING;
use regex::Regex;
use serde_json::Value;

static ISO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\+00:00").expect("valid regex")
});
static SHA256_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[0-9a-f]{64}\b").expect("valid regex"));
static HEX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[0-9a-f]{12,40}\b").expect("valid regex"));
static REPO_HASH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-[0-9a-f]{8}\b").expect("valid regex"));

fn python_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/ds-deps-upgrade/scripts/depup.py")
        .canonicalize()
        .expect("depup.py exists")
}

fn cargo_binary() -> &'static str {
    env!("CARGO_BIN_EXE_ds-skills")
}

#[derive(Debug, Clone)]
struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

struct Normalizer {
    replacements: Vec<(String, String)>,
}

impl Normalizer {
    fn new(replacements: &[(&Path, &str)]) -> Self {
        let mut pairs: Vec<(String, String)> = replacements
            .iter()
            .map(|(path, label)| (path.to_string_lossy().into_owned(), (*label).to_string()))
            .collect();
        // Longest first so a state dir inside a repo root is replaced first.
        pairs.sort_by_key(|left| std::cmp::Reverse(left.0.len()));
        Self {
            replacements: pairs,
        }
    }

    /// Normalise one output stream.
    ///
    /// Only timestamps and generated identifiers are normalised: everything
    /// else, including JSON key order and whitespace, is compared verbatim, so
    /// a reordered object or a reshaped error message fails the test.
    fn text(&self, value: &str) -> String {
        let mut text = value.to_string();
        for (from, to) in &self.replacements {
            text = text.replace(from, to);
        }
        // An accepted deviation: the `next` hints and the summary rollback line
        // name the Rust binary, because agents are expected to follow them.
        let text = text.replace("ds-skills depup ", "depup.py ");
        let text = ISO_RE.replace_all(&text, "<TIME>").into_owned();
        // Receipt hashes cover path-derived plan ids, which differ by state dir.
        let text = SHA256_RE.replace_all(&text, "<SHA256>").into_owned();
        let text = HEX_RE.replace_all(&text, "<HEX>").into_owned();
        REPO_HASH_RE.replace_all(&text, "-<HASH>").into_owned()
    }
}

struct Toolchains {
    bin: PathBuf,
}

impl Toolchains {
    fn new(root: &Path) -> Self {
        let bin = root.join("bin");
        fs::create_dir_all(&bin).expect("bin dir");
        let npm = r#"#!/bin/sh
case "$1" in
  outdated)
    printf '{"left-pad":{"current":"1.0.0","wanted":"1.3.0","latest":"1.3.0","type":"dependencies","dependent":"x"},"react":{"current":"18.2.0","wanted":"19.0.0","latest":"19.0.0","type":"devDependencies","dependent":"@mono/app"}}\n'
    exit 1 ;;
  view)
    printf '{"dist-tags":{"latest":"9.9.9"},"deprecated":false}\n' ;;
  *)
    printf 'npm 10.9.0\n' ;;
esac
"#;
        let pnpm = r#"#!/bin/sh
case "$1" in
  outdated)
    printf '[{"packageName":"vite","current":"5.0.0","latest":"6.0.0","dependencyType":"devDependencies"}]\n'
    exit 1 ;;
  *)
    printf 'pnpm 9.0.0\n' ;;
esac
"#;
        let cargo = r#"#!/bin/sh
case "$1" in
  update)
    printf '    Updating serde v1.0.190 -> v1.0.210\n' >&2
    printf '   Unchanged rand v0.8.5 (available: v0.9.0)\n' >&2
    exit 0 ;;
  *)
    printf 'cargo 1.83.0\n' ;;
esac
"#;
        let go = r#"#!/bin/sh
case "$1" in
  list)
    printf '{"Path":"example.com/fixture","Main":true}\n{"Path":"github.com/a/b","Version":"v1.0.0","Update":{"Version":"v1.2.0"}}\n' ;;
  version)
    printf 'go version go1.22.0 darwin/arm64\n' ;;
  *)
    printf 'go version go1.22.0 darwin/arm64\n' ;;
esac
"#;
        let uv = r#"#!/bin/sh
case "$1" in
  tree)
    printf '├── sample-py v1.0.0 (latest: v1.4.0)\n' ;;
  *)
    printf 'uv 0.5.0\n' ;;
esac
"#;
        let gradle = r#"#!/bin/sh
printf 'Gradle 8.10.2\n'
"#;
        for (name, body) in [
            ("npm", npm),
            ("pnpm", pnpm),
            ("cargo", cargo),
            ("go", go),
            ("gradle", gradle),
            ("uv", uv),
        ] {
            let path = bin.join(name);
            write(&path, body);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
            }
        }
        Self { bin }
    }

    fn path_env(&self) -> String {
        let existing = std::env::var("PATH").unwrap_or_default();
        format!("{}:{}", self.bin.to_string_lossy(), existing)
    }
}

fn child_env<'a>(
    command: &'a mut Command,
    tools: &Toolchains,
    state: &Path,
    cwd: &Path,
) -> &'a mut Command {
    command
        .current_dir(cwd)
        .env("DEPUP_STATE_DIR", state)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00+0000")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00+0000")
        .env("PATH", tools.path_env())
}

fn run_python(tools: &Toolchains, state: &Path, cwd: &Path, args: &[&str]) -> Output {
    let mut command = python_command();
    command.arg(python_script());
    command.args(args);
    child_env(&mut command, tools, state, cwd);
    let output = command.output().expect("python3 runs");
    Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn run_rust(tools: &Toolchains, state: &Path, cwd: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(cargo_binary());
    command.arg("depup");
    command.args(args);
    child_env(&mut command, tools, state, cwd);
    let output = command.output().expect("ds-skills runs");
    Output {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn parse_stdout(output: &Output) -> Value {
    let trimmed = output.stdout.trim();
    if trimmed.is_empty() {
        return Value::String(String::new());
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(trimmed.to_string()))
}

fn compare(normalizer: &Normalizer, label: &str, python: &Output, rust: &Output) {
    assert_eq!(
        python.code,
        rust.code,
        "{label}: exit code (python stdout: {}, python stderr: {}, rust stdout: {}, rust stderr: {})",
        python.stdout.trim(),
        python.stderr.trim(),
        rust.stdout.trim(),
        rust.stderr.trim()
    );
    // Raw bytes, not a parsed document: key order, indentation and every byte
    // of a usage or error message have to match exactly.
    let expected = normalizer.text(&python.stdout);
    let actual = normalizer.text(&rust.stdout);
    assert_eq!(actual, expected, "{label}: stdout");
    let expected = normalizer.text(&python.stderr);
    let actual = normalizer.text(&rust.stderr);
    assert_eq!(actual, expected, "{label}: stderr");
}

fn build_repo(root: &Path) {
    js_monorepo(root);
    write(
        &root.join("Cargo.toml"),
        "[package]\nname = \"fixture-rust\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1\"\n",
    );
    write(
        &root.join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.190\"\n",
    );
    write(
        &root.join("go.mod"),
        "module example.com/fixture\n\ngo 1.22\n\nrequire github.com/a/b v1.0.0\n",
    );
    write(&root.join("go.sum"), "github.com/a/b v1.0.0 h1:fixture\n");
    write(
        &root.join("pyproject.toml"),
        "[project]\nname = \"fixture-python\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\ndependencies = [\"sample-py>=1.0\"]\n",
    );
    write(
        &root.join("uv.lock"),
        "version = 1\nrequires-python = \">=3.10\"\n",
    );
    // `pnpm_workspaces` and `vendored` are non-empty, so `inventory`'s key
    // order after `ecosystems` is exercised, not just asserted on empties.
    write(
        &root.join("pnpm-workspace.yaml"),
        "packages:\n  - 'packages/*'\n  - apps/site\ncatalogs:\n  react: ^19\n",
    );
    write(&root.join("vendor").join("lib.js"), "module.exports = 1;\n");
    git_init(root);
}

fn state_tree(root: &Path, normalizer: &Normalizer) -> BTreeMap<String, String> {
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    fn walk(
        base: &Path,
        current: &Path,
        normalizer: &Normalizer,
        files: &mut BTreeMap<String, String>,
    ) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                walk(base, &path, normalizer, files);
            } else {
                let relative = path
                    .strip_prefix(base)
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let key = normalizer.text(&relative);
                let content = fs::read_to_string(&path).unwrap_or_default();
                files.insert(key, normalizer.text(&content));
            }
        }
    }
    walk(root, root, normalizer, &mut files);
    files
}

fn mixed_read_only_commands_match() {
    if skipped() {
        return;
    }
    let temp = TempDir::new("diff-readonly");
    let tools = Toolchains::new(&temp.path);
    let repo_py = temp.join("py").join("repo");
    let repo_rs = temp.join("rs").join("repo");
    build_repo(&repo_py);
    build_repo(&repo_rs);
    let state_py = temp.join("state-py");
    let state_rs = temp.join("state-rs");
    let py_root = repo_py.to_string_lossy().into_owned();
    let rs_root = repo_rs.to_string_lossy().into_owned();
    let normalizer = Normalizer::new(&[
        (&repo_py, "<ROOT>"),
        (&repo_rs, "<ROOT>"),
        (&state_py, "<STATE>"),
        (&state_rs, "<STATE>"),
        (&tools.bin, "<BIN>"),
    ]);

    let records = temp.join("records.json");
    write(
        &records,
        "{\"records\":[{\"name\":\"react\",\"current\":\"18.2.0\",\"latest\":\"19.0.0\"},{\"name\":\"lodash\",\"current\":\"4.17.20\",\"latest\":\"4.17.21\"}]}\n",
    );
    let records_text = records.to_string_lossy().into_owned();

    for args in [
        vec!["inventory", "--repo", py_root.as_str()],
        vec!["outdated", "--repo", py_root.as_str()],
        vec!["outdated", "--repo", py_root.as_str(), "--classify"],
        vec!["preflight", "--repo", py_root.as_str()],
        vec!["classify", "--input", records_text.as_str()],
        vec!["capabilities"],
        vec!["run", "list", "--repo", py_root.as_str()],
        vec!["run", "status", "--repo", py_root.as_str()],
    ] {
        let python_owned: Vec<String> = args.iter().map(|value| value.to_string()).collect();
        let rust_owned: Vec<String> = args
            .iter()
            .map(|value| value.replace(&py_root, &rs_root))
            .collect();
        let python_args: Vec<&str> = python_owned.iter().map(String::as_str).collect();
        let rust_args: Vec<&str> = rust_owned.iter().map(String::as_str).collect();
        let label = args.join(" ");
        let python = run_python(&tools, &state_py, &repo_py, &python_args);
        let rust = run_rust(&tools, &state_rs, &repo_rs, &rust_args);
        compare(&normalizer, &label, &python, &rust);
        if label == "capabilities" {
            for (origin, output) in [("python", &python), ("rust", &rust)] {
                let capabilities = parse_stdout(output);
                let gradle = &capabilities["tools"]["gradle"];
                let path = gradle["path"].as_str().unwrap_or_default();
                assert_eq!(
                    normalizer.text(path),
                    "<BIN>/gradle",
                    "{origin}: capabilities gradle path"
                );
                assert_eq!(
                    gradle["version"], "Gradle 8.10.2",
                    "{origin}: capabilities gradle version"
                );
            }
        }
    }
}

#[test]
fn read_only_commands_match() {
    mixed_read_only_commands_match();
}

/// `argparse` invocations that exercise the emulation, including the cases
/// where CPython's own `_parse_optional` decides a token is a value, a combined
/// `-h` help request, or an ambiguous option.
fn argparse_cases() -> Vec<Vec<&'static str>> {
    vec![
        vec![],
        vec!["review", "run", "x"],
        vec!["run", "start", "--mode", "bogus"],
        vec!["inventory", "--bogus"],
        vec!["run", "step"],
        vec!["report"],
        vec!["rollback"],
        vec!["classify"],
        vec!["outdated", "--timeout", "abc"],
        vec!["run", "--", "step", "--id", "i"],
        vec!["--help", "run"],
        vec!["review", "prepare", "run", "--re", "x"],
        vec!["run", "worktree", "--isolation", "bad", "run"],
        vec!["capabilities", "extra"],
        // Negative numbers are values: 3.15's `^-\.?\d` prefix match.
        vec!["rollback", "-1x"],
        vec!["outdated", "--timeout", "-1_0", "--repo", "/nonexistent-zz"],
        vec!["outdated", "--timeout", "-5e3"],
        vec!["outdated", "--timeout", "--5"],
        // A token with a space is a value.
        vec!["inventory", "--repo", "-x y"],
        vec!["inventory", "--repo", "-1 x"],
        // A combined `-h` token prints help and exits 0.
        vec!["inventory", "-hfoo"],
        vec!["-hx"],
        vec!["inventory", "-h x"],
        // `--` before a top-level subcommand still selects and runs it.
        vec!["--", "inventory"],
        vec!["--", "inventory", "--repo", "/nonexistent-zz"],
        // Python's ambiguity order is `-h/--help` before declared options.
        vec!["inventory", "--=x"],
        // `int()` strips Unicode `White_Space`, not `str.isspace()`.
        vec![
            "outdated",
            "--timeout",
            "\u{1c}5\u{1c}",
            "--repo",
            "/nonexistent-zz",
        ],
        // CPython's `\d` is any Unicode decimal digit (`Nd`), so `-١`
        // (U+0661) and `-１` (U+FF11) are values, not options.
        vec!["outdated", "--repo", "/nonexistent-zz", "--timeout", "-١"],
        vec!["outdated", "--timeout", "-.١"],
        vec!["outdated", "--timeout", "-１", "--repo", "/nonexistent-zz"],
        vec!["inventory", "--repo", "-١"],
    ]
}

/// `argparse` failures: usage line, `error:` message, exit code and stream.
///
/// The whole point of the port is that an agent or a script sees exactly what
/// Python printed, so these compare raw stdout and stderr bytes.
fn usage_errors(tools: &Toolchains, repo: &Path, state: &Path) -> Vec<(String, Output)> {
    let cases = argparse_cases();
    let mut outputs: Vec<(String, Output)> = Vec::new();
    for args in cases {
        let label = if args.is_empty() {
            "<no args>".to_string()
        } else {
            args.join(" ")
        };
        // A missing argument is only reached when nothing else consumes the
        // call, so both sides see the same working directory and state root.
        outputs.push((label, run_python(tools, state, repo, &args)));
    }
    outputs
}

fn usage_errors_compare() {
    if skipped() {
        return;
    }
    let temp = TempDir::new("diff-usage");
    let tools = Toolchains::new(&temp.path);
    let repo_py = temp.join("py").join("repo");
    let repo_rs = temp.join("rs").join("repo");
    build_repo(&repo_py);
    build_repo(&repo_rs);
    let state_py = temp.join("state-py");
    let state_rs = temp.join("state-rs");
    let normalizer = Normalizer::new(&[
        (&repo_py, "<ROOT>"),
        (&repo_rs, "<ROOT>"),
        (&state_py, "<STATE>"),
        (&state_rs, "<STATE>"),
        (&tools.bin, "<BIN>"),
    ]);
    let python = usage_errors(&tools, &repo_py, &state_py);
    let cases = argparse_cases();
    let rust: Vec<(String, Output)> = cases
        .iter()
        .map(|args| {
            let label = if args.is_empty() {
                "<no args>".to_string()
            } else {
                args.join(" ")
            };
            let owned: Vec<&str> = args.to_vec();
            (label, run_rust(&tools, &state_rs, &repo_rs, &owned))
        })
        .collect();
    for ((label, python), (rust_label, rust)) in python.iter().zip(rust.iter()) {
        assert_eq!(label, rust_label);
        compare(&normalizer, label, python, rust);
    }
}

#[test]
fn argparse_usage_errors_match() {
    usage_errors_compare();
}

/// A cargo config past the fixed nesting bound is refused before any native
/// query: the hazard names `RecursionError`, and the cargo binary never runs.
///
/// CPython's own behaviour depends on how deep the document is relative to its
/// frame-limited parser and recursive `walk`: it refuses 2000 arrays with the
/// same hazard, accepts 257 inline tables (its limit is about 322), crashes in
/// `walk` for a 992-part header, and parses a 751-level table that its `walk`
/// still survives. The port fails closed on all of them; every case past 256
/// value-tree levels is the documented deliberate deviation (REVIEW-4 #1: the
/// bound now counts nested inline-table parts, so cargo never runs on a config
/// `walk` cannot inspect).
#[test]
fn cargo_config_past_nesting_bound_fails_closed() {
    if skipped() {
        return;
    }
    let temp = TempDir::new("diff-nesting-hazard");
    let tools = Toolchains::new(&temp.path);
    let marker = temp.join("cargo-invoked");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 1\n",
        marker.display()
    );
    // Overwrite the fake cargo: any invocation leaves the marker behind.
    write(&tools.bin.join("cargo"), &script);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tools.bin.join("cargo"), fs::Permissions::from_mode(0o755))
            .expect("chmod");
    }
    let repo_py = temp.join("py").join("repo");
    let repo_rs = temp.join("rs").join("repo");
    let state_py = temp.join("state-py");
    let state_rs = temp.join("state-rs");
    let normalizer = Normalizer::new(&[
        (&repo_py, "<ROOT>"),
        (&repo_rs, "<ROOT>"),
        (&state_py, "<STATE>"),
        (&state_rs, "<STATE>"),
        (&tools.bin, "<BIN>"),
    ]);
    let parts = (0..1000)
        .map(|index| format!("k{index}"))
        .collect::<Vec<_>>()
        .join(".");
    // `{levels}` nested inline tables, each holding one `parts`-part dotted key:
    // every key stays small while the table depth is `levels * parts`.
    let nest = |levels: usize, parts: usize| {
        let mut value = "1".to_string();
        for level in (0..levels).rev() {
            let key = (0..parts)
                .map(|index| format!("t{level}_{index}"))
                .collect::<Vec<_>>()
                .join(".");
            value = format!("{{{key} = {value}}}");
        }
        value
    };
    let header = |parts: usize| {
        (0..parts)
            .map(|index| format!("h{index}"))
            .collect::<Vec<_>>()
            .join(".")
    };
    let cases: [(&str, String); 6] = [
        (
            "past-bound-array",
            format!("a = {}1{}\n", "[".repeat(2000), "]".repeat(2000)),
        ),
        (
            "past-bound-table",
            format!(
                "a = {}1{}\n",
                "{b = ".repeat(MAX_TOML_NESTING + 1),
                "}".repeat(MAX_TOML_NESTING + 1)
            ),
        ),
        ("past-bound-parts", format!("[{parts}]\nx = 1\n")),
        // 249-level header + one 248-part key + three 248-part tables (994).
        (
            "dict-depth-header-tables",
            format!("[{}]\nm = {}\n", header(248), nest(3, 248)),
        ),
        // 251-level table + two 250-part tables (751): CPython parses it and
        // queries cargo, the port refuses.
        (
            "dict-depth-key-tables",
            format!(
                "{} = {}\n",
                (0..250)
                    .map(|index| format!("k{index}"))
                    .collect::<Vec<_>>()
                    .join("."),
                nest(2, 250)
            ),
        ),
        // 251-level header + one 250-part key + two 250-part tables (1001).
        (
            "dict-depth-header-key-tables",
            format!("[{}]\nm = {}\n", header(250), nest(3, 250)),
        ),
    ];
    for (name, config) in cases {
        for root in [&repo_py, &repo_rs] {
            write(
                &root.join("Cargo.toml"),
                "[package]\nname = \"x\"\n\n[dependencies]\nserde = \"1\"\n",
            );
            write(&root.join(".cargo/config.toml"), &config);
        }
        let _ = fs::remove_file(&marker);
        let python = run_python(
            &tools,
            &state_py,
            &repo_py,
            &["outdated", "--repo", repo_py.to_str().expect("utf8")],
        );
        let python_ran_cargo = marker.exists();
        let _ = fs::remove_file(&marker);
        let rust = run_rust(
            &tools,
            &state_rs,
            &repo_rs,
            &["outdated", "--repo", repo_rs.to_str().expect("utf8")],
        );
        let rust_ran_cargo = marker.exists();
        assert!(!rust_ran_cargo, "{name}: rust must never run cargo");
        assert!(
            rust.stdout
                .contains("is not valid TOML (RecursionError); not inspected"),
            "{name}: rust must fail closed: {}",
            rust.stdout
        );
        assert!(
            rust.stdout.contains("cargo query skipped"),
            "{name}: rust must skip the cargo query: {}",
            rust.stdout
        );
        match name {
            // Both parsers refuse this depth, so the whole output matches.
            "past-bound-array" => {
                assert!(
                    !python_ran_cargo,
                    "{name}: python must not run cargo either"
                );
                compare(&normalizer, name, &python, &rust);
            }
            // CPython accepts these and still queries cargo.
            "past-bound-table" | "dict-depth-key-tables" => {
                assert!(python_ran_cargo, "{name}: python should query cargo");
                assert_eq!(python.code, 0, "{name}: python exit");
                assert!(
                    !python.stdout.contains("not valid TOML"),
                    "{name}: python should accept the document"
                );
                assert_eq!(rust.code, 0, "{name}: rust exit");
            }
            // CPython's recursive `walk` crashes; the port refuses instead.
            "past-bound-parts" | "dict-depth-header-tables" | "dict-depth-header-key-tables" => {
                assert_eq!(python.code, 1, "{name}: python walk crashes");
                assert!(!python_ran_cargo, "{name}: python crashes before cargo");
                assert_eq!(rust.code, 0, "{name}: rust fails closed, no crash");
            }
            _ => unreachable!(),
        }
    }
}

/// A Cargo.toml whose table depth is far past the bound must never reach the
/// recursive parser or the recursive deserializer, so `inventory` reports the
/// fail-closed `"parser": "fallback"` record instead of aborting (REVIEW-4 #2).
///
/// `tomllib` builds those table chains iteratively and `depup.py` prints the
/// parsed record, so refusing them is the documented fail-closed deviation at
/// [`MAX_TOML_NESTING`]. The same family at depth 256 matches CPython byte for
/// byte. Both build profiles must behave identically: this runs the binary of
/// the profile under test, so `cargo test` covers debug and
/// `cargo test --release` covers release.
#[test]
fn inventory_deep_table_shapes_never_abort() {
    if skipped() {
        return;
    }
    let temp = TempDir::new("diff-deep-inventory");
    let tools = Toolchains::new(&temp.path);
    let repo_py = temp.join("py").join("repo");
    let repo_rs = temp.join("rs").join("repo");
    let state_py = temp.join("state-py");
    let state_rs = temp.join("state-rs");
    let normalizer = Normalizer::new(&[
        (&repo_py, "<ROOT>"),
        (&repo_rs, "<ROOT>"),
        (&state_py, "<STATE>"),
        (&state_rs, "<STATE>"),
        (&tools.bin, "<BIN>"),
    ]);
    // `levels` nested inline tables, each holding one `parts`-part dotted key,
    // is a value tree `levels * parts` levels below the root.
    let nest = |levels: usize, parts: usize| {
        let mut value = "1".to_string();
        for level in (0..levels).rev() {
            let key = (0..parts)
                .map(|index| format!("t{level}_{index}"))
                .collect::<Vec<_>>()
                .join(".");
            value = format!("{{{key} = {value}}}");
        }
        value
    };
    let cargo_toml = |levels: usize, parts: usize| {
        format!(
            "meta = {}\n\n[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1\"\n",
            nest(levels, parts)
        )
    };
    // Depth 256: matches CPython byte for byte.
    let within = cargo_toml(1, MAX_TOML_NESTING - 1);
    for root in [&repo_py, &repo_rs] {
        write(&root.join("Cargo.toml"), &within);
        git_init(root);
    }
    let python = run_python(
        &tools,
        &state_py,
        &repo_py,
        &["inventory", "--repo", repo_py.to_str().expect("utf8")],
    );
    let rust = run_rust(
        &tools,
        &state_rs,
        &repo_rs,
        &["inventory", "--repo", repo_rs.to_str().expect("utf8")],
    );
    compare(&normalizer, "inventory-depth-256", &python, &rust);
    assert!(
        !rust.stdout.contains("\"parser\": \"fallback\""),
        "depth 256 must parse: {}",
        rust.stdout
    );
    // Past the bound: no abort, deterministic, fail-closed fallback.
    for (levels, parts) in [(40usize, 40usize), (150, 150), (256, 256), (2000, 1)] {
        let document = cargo_toml(levels, parts);
        assert!(
            document.len() < 4_000_000,
            "{levels}x{parts} stays under the read cap"
        );
        for root in [&repo_py, &repo_rs] {
            write(&root.join("Cargo.toml"), &document);
        }
        let python = run_python(
            &tools,
            &state_py,
            &repo_py,
            &["inventory", "--repo", repo_py.to_str().expect("utf8")],
        );
        let python_fell_back = python.stdout.contains("\"parser\": \"fallback\"");
        let first = run_rust(
            &tools,
            &state_rs,
            &repo_rs,
            &["inventory", "--repo", repo_rs.to_str().expect("utf8")],
        );
        let second = run_rust(
            &tools,
            &state_rs,
            &repo_rs,
            &["inventory", "--repo", repo_rs.to_str().expect("utf8")],
        );
        for run in [&first, &second] {
            assert_eq!(run.code, 0, "{levels}x{parts}: rust exit");
            assert!(
                !run.stderr.contains("overflowed"),
                "{levels}x{parts}: rust aborted: {}",
                run.stderr
            );
            assert!(
                run.stdout.contains("\"parser\": \"fallback\""),
                "{levels}x{parts}: rust must fail closed: {}",
                run.stdout
            );
            assert!(
                run.stdout.contains("\"serde\""),
                "{levels}x{parts}: the fallback keeps the dependencies: {}",
                run.stdout
            );
        }
        assert_eq!(
            normalizer.text(&first.stdout),
            normalizer.text(&second.stdout),
            "{levels}x{parts}: output must be deterministic"
        );
        if python_fell_back {
            // Deep enough that `tomllib` raises `RecursionError` too, which
            // `load_toml` turns into the same fallback record.
            compare(&normalizer, "inventory-deep-both", &python, &first);
        } else {
            // `tomllib` builds the chain iteratively: CPython prints the parsed
            // record, and the fallback is the documented fail-closed deviation.
            assert_eq!(python.code, 0, "{levels}x{parts}: python exit");
        }
    }
}

/// `rollback --apply` on every state the planner distinguishes.
///
/// The cases are a dirty owned worktree (preserved), a dirty user checkout, an
/// isolated clone (removed) and a locked worktree `git worktree remove` cannot
/// delete, which also has to keep its branch.
fn rollback_states(
    impl_name: &str,
    tools: &Toolchains,
    repo: &Path,
    state: &Path,
) -> Vec<(String, Output)> {
    let run = |args: &[&str]| -> Output {
        if impl_name == "python" {
            run_python(tools, state, repo, args)
        } else {
            run_rust(tools, state, repo, args)
        }
    };
    let root = repo.to_string_lossy().into_owned();
    let mut outputs: Vec<(String, Output)> = Vec::new();
    let record = |outputs: &mut Vec<(String, Output)>, label: &str, output: Output| {
        outputs.push((label.to_string(), output));
    };
    let run_ref = |run_id: &str| format!("{}/{}", depup_repo_key(repo), run_id);
    let journal_of = |run_id: &str| -> Value {
        let path = state
            .join(depup_repo_key(repo))
            .join(run_id)
            .join("journal.json");
        serde_json::from_str(&fs::read_to_string(&path).expect("journal")).expect("journal json")
    };

    // A worktree with an uncommitted change is preserved, and so is its branch.
    record(
        &mut outputs,
        "dirty worktree: start",
        run(&[
            "run", "start", "--repo", &root, "--mode", "upgrade", "--run-id", "dirty",
        ]),
    );
    record(
        &mut outputs,
        "dirty worktree: worktree",
        run(&["run", "worktree", run_ref("dirty").as_str()]),
    );
    let worktree = PathBuf::from(
        journal_of("dirty")["worktree"]
            .as_str()
            .unwrap_or("")
            .to_string(),
    );
    write(&worktree.join("uncommitted.txt"), "local edit\n");
    write(&repo.join("user-untracked.txt"), "user file\n");
    record(
        &mut outputs,
        "dirty worktree: rollback dry",
        run(&["rollback", run_ref("dirty").as_str()]),
    );
    record(
        &mut outputs,
        "dirty worktree: rollback apply",
        run(&["rollback", run_ref("dirty").as_str(), "--apply"]),
    );
    record(
        &mut outputs,
        "dirty worktree: status",
        run(&["run", "status", run_ref("dirty").as_str()]),
    );

    // A locked worktree cannot be removed; its branch must be kept too.
    record(
        &mut outputs,
        "locked worktree: start",
        run(&[
            "run", "start", "--repo", &root, "--mode", "upgrade", "--run-id", "locked",
        ]),
    );
    record(
        &mut outputs,
        "locked worktree: worktree",
        run(&["run", "worktree", run_ref("locked").as_str()]),
    );
    let locked = PathBuf::from(
        journal_of("locked")["worktree"]
            .as_str()
            .unwrap_or("")
            .to_string(),
    );
    git(
        &locked,
        &["worktree", "lock", locked.to_string_lossy().as_ref()],
    );
    record(
        &mut outputs,
        "locked worktree: rollback apply",
        run(&["rollback", run_ref("locked").as_str(), "--apply"]),
    );
    record(
        &mut outputs,
        "locked worktree: status",
        run(&["run", "status", run_ref("locked").as_str()]),
    );

    // A clean isolated clone is removed.
    record(
        &mut outputs,
        "clone: start",
        run(&[
            "run", "start", "--repo", &root, "--mode", "upgrade", "--run-id", "clone",
        ]),
    );
    record(
        &mut outputs,
        "clone: worktree",
        run(&[
            "run",
            "worktree",
            run_ref("clone").as_str(),
            "--isolation",
            "clone",
        ]),
    );
    record(
        &mut outputs,
        "clone: rollback dry",
        run(&["rollback", run_ref("clone").as_str()]),
    );
    record(
        &mut outputs,
        "clone: rollback apply",
        run(&["rollback", run_ref("clone").as_str(), "--apply"]),
    );
    record(
        &mut outputs,
        "clone: status",
        run(&["run", "status", run_ref("clone").as_str()]),
    );
    outputs
}

#[test]
fn rollback_apply_states_match() {
    if skipped() {
        return;
    }
    let temp = TempDir::new("diff-rollback");
    let tools = Toolchains::new(&temp.path);
    let repo_py = temp.join("py").join("repo");
    let repo_rs = temp.join("rs").join("repo");
    build_repo(&repo_py);
    build_repo(&repo_rs);
    let state_py = temp.join("state-py");
    let state_rs = temp.join("state-rs");
    let normalizer = Normalizer::new(&[
        (&repo_py, "<ROOT>"),
        (&repo_rs, "<ROOT>"),
        (&state_py, "<STATE>"),
        (&state_rs, "<STATE>"),
        (&tools.bin, "<BIN>"),
    ]);
    let python = rollback_states("python", &tools, &repo_py, &state_py);
    let rust = rollback_states("rust", &tools, &repo_rs, &state_rs);
    assert_eq!(python.len(), rust.len(), "same command count");
    for ((label, python), (rust_label, rust)) in python.iter().zip(rust.iter()) {
        assert_eq!(label, rust_label);
        compare(&normalizer, label, python, rust);
    }
}

fn review_output(output_path: &str) {
    write(
        Path::new(output_path),
        "Reviewer answer.\nDEPUP_REVIEW_RESULT_BEGIN\n{\"verdict\":\"pass\",\"summary\":\"ok\",\"findings\":[]}\nDEPUP_REVIEW_RESULT_END\n",
    );
}

fn plan_output(output_path: &str) {
    write(
        Path::new(output_path),
        "Planner answer.\nDEPUP_PLAN_RESULT_BEGIN\n{\"summary\":\"plan\",\"decisions\":[{\"decision\":\"d\",\"rationale\":\"r\"}],\"steps\":[{\"summary\":\"s\"}],\"risks\":[],\"holds\":[],\"open_questions\":[]}\nDEPUP_PLAN_RESULT_END\n",
    );
}

fn lifecycle(
    impl_name: &str,
    tools: &Toolchains,
    repo: &Path,
    state: &Path,
) -> Vec<(String, Output)> {
    let run = |args: &[&str]| -> Output {
        if impl_name == "python" {
            run_python(tools, state, repo, args)
        } else {
            run_rust(tools, state, repo, args)
        }
    };
    let root = repo.to_string_lossy().into_owned();
    let run_ref = format!("{}/fixed-id", depup_repo_key(repo));
    let mut outputs: Vec<(String, Output)> = Vec::new();
    let mut record = |label: &str, args: &[&str]| {
        let output = run(args);
        outputs.push((label.to_string(), output));
    };
    record(
        "run start",
        &[
            "run", "start", "--repo", &root, "--mode", "upgrade", "--run-id", "fixed-id",
        ],
    );
    record("run list", &["run", "list", "--repo", &root]);
    record(
        "run step baseline",
        &[
            "run",
            "step",
            run_ref.as_str(),
            "--id",
            "baseline",
            "--status",
            "done",
            "--title",
            "Baseline",
        ],
    );
    record("run status", &["run", "status", run_ref.as_str()]);
    record("run worktree", &["run", "worktree", run_ref.as_str()]);
    record("run worktree again", &["run", "worktree", run_ref.as_str()]);

    // Commit a candidate inside the owned worktree (independent of depup).
    let run_dir = state.join("");
    let _ = run_dir;
    let journal_path = state
        .join(depup_repo_key(repo))
        .join("fixed-id")
        .join("journal.json");
    let journal: Value = serde_json::from_str(&fs::read_to_string(&journal_path).expect("journal"))
        .expect("journal json");
    let worktree = journal["worktree"].as_str().expect("worktree").to_string();
    write(
        &Path::new(&worktree).join("upgrade.txt"),
        "candidate change\n",
    );
    git(Path::new(&worktree), &["add", "-A"]);
    git(Path::new(&worktree), &["commit", "-qm", "deps: candidate"]);

    record(
        "run step batch",
        &[
            "run",
            "step",
            run_ref.as_str(),
            "--id",
            "batch-1",
            "--status",
            "done",
            "--dangerous",
        ],
    );
    record("run status candidate", &["run", "status", run_ref.as_str()]);
    record(
        "run worker",
        &["run", "worker", run_ref.as_str(), "--domain", "api"],
    );

    let prepare = run(&["review", "prepare", run_ref.as_str(), "--kind", "critical"]);
    let prepare_json = parse_stdout(&prepare);
    let review_id = prepare_json["id"].as_str().unwrap_or("").to_string();
    let output_path = prepare_json["output_path"]
        .as_str()
        .unwrap_or("")
        .to_string();
    record(
        "review prepare",
        &["review", "prepare", run_ref.as_str(), "--kind", "critical"],
    );
    review_output(&output_path);
    record(
        "review record",
        &[
            "review",
            "record",
            run_ref.as_str(),
            "--review-id",
            &review_id,
            "--output",
            &output_path,
            "--reviewer",
            "rev-1",
        ],
    );
    let independent = run(&[
        "review",
        "prepare",
        run_ref.as_str(),
        "--kind",
        "independent",
        "--subject",
        "db",
        "--required",
    ]);
    let independent_json = parse_stdout(&independent);
    let independent_id = independent_json["id"].as_str().unwrap_or("").to_string();
    record(
        "review prepare independent",
        &[
            "review",
            "prepare",
            run_ref.as_str(),
            "--kind",
            "independent",
            "--subject",
            "db",
            "--required",
        ],
    );
    record(
        "review unavailable",
        &[
            "review",
            "unavailable",
            run_ref.as_str(),
            "--review-id",
            &independent_id,
            "--reason",
            "no fresh context",
        ],
    );

    let handoff = state.parent().unwrap_or(state).join("handoff.md");
    write(&handoff, "Requirements and constraints\n");
    let handoff_text = handoff.to_string_lossy().into_owned();
    let plan = run(&[
        "planning",
        "prepare",
        run_ref.as_str(),
        "--context",
        &handoff_text,
    ]);
    let plan_json = parse_stdout(&plan);
    let plan_id = plan_json["id"].as_str().unwrap_or("").to_string();
    let plan_output_path = plan_json["output_path"].as_str().unwrap_or("").to_string();
    record(
        "planning prepare",
        &[
            "planning",
            "prepare",
            run_ref.as_str(),
            "--context",
            &handoff_text,
        ],
    );
    plan_output(&plan_output_path);
    record(
        "planning record",
        &[
            "planning",
            "record",
            run_ref.as_str(),
            "--plan-id",
            &plan_id,
            "--output",
            &plan_output_path,
            "--planner",
            "plan-1",
        ],
    );
    let architecture = run(&[
        "planning",
        "prepare",
        run_ref.as_str(),
        "--kind",
        "architecture",
        "--subject",
        "db",
        "--context",
        &handoff_text,
    ]);
    let architecture_json = parse_stdout(&architecture);
    let architecture_id = architecture_json["id"].as_str().unwrap_or("").to_string();
    record(
        "planning prepare architecture",
        &[
            "planning",
            "prepare",
            run_ref.as_str(),
            "--kind",
            "architecture",
            "--subject",
            "db",
            "--context",
            &handoff_text,
        ],
    );
    record(
        "planning unavailable",
        &[
            "planning",
            "unavailable",
            run_ref.as_str(),
            "--plan-id",
            &architecture_id,
            "--reason",
            "no fresh context",
        ],
    );

    let findings = state.parent().unwrap_or(state).join("findings.json");
    write(
        &findings,
        "{\"status\":\"PARTIAL\",\"upgrades\":[{\"name\":\"serde\",\"from\":\"1.0.190\",\"to\":\"1.0.210\",\"risk\":\"low\"}]}\n",
    );
    let findings_text = findings.to_string_lossy().into_owned();
    record(
        "report",
        &["report", run_ref.as_str(), "--input", &findings_text],
    );
    record("rollback dry", &["rollback", run_ref.as_str()]);
    record("rollback apply", &["rollback", run_ref.as_str(), "--apply"]);
    record(
        "run status after rollback",
        &["run", "status", run_ref.as_str()],
    );
    record("run finish", &["run", "finish", run_ref.as_str()]);

    // Plan mode and stale-plan cleanup on a fresh run.
    record(
        "run start plan",
        &[
            "run", "start", "--repo", &root, "--mode", "plan", "--run-id", "plan-run",
        ],
    );
    record("run status latest", &["run", "status", "--repo", &root]);
    let upgrade_two = format!("{}/upgrade-2", depup_repo_key(repo));
    record(
        "run start upgrade two",
        &[
            "run",
            "start",
            "--repo",
            &root,
            "--mode",
            "upgrade",
            "--run-id",
            "upgrade-2",
        ],
    );
    record(
        "run status upgrade two",
        &["run", "status", upgrade_two.as_str()],
    );
    record(
        "run finish upgrade two",
        &["run", "finish", upgrade_two.as_str()],
    );
    outputs
}

fn depup_repo_key(root: &Path) -> String {
    ds_skills::task_protocol::repo_key(root)
}

#[test]
fn run_lifecycle_matches() {
    if skipped() {
        return;
    }
    let temp = TempDir::new("diff-lifecycle");
    let tools = Toolchains::new(&temp.path);
    let repo_py = temp.join("py").join("repo");
    let repo_rs = temp.join("rs").join("repo");
    build_repo(&repo_py);
    build_repo(&repo_rs);
    let state_py = temp.join("state-py");
    let state_rs = temp.join("state-rs");
    let normalizer = Normalizer::new(&[
        (&repo_py, "<ROOT>"),
        (&repo_rs, "<ROOT>"),
        (&state_py, "<STATE>"),
        (&state_rs, "<STATE>"),
        (&tools.bin, "<BIN>"),
    ]);
    let python = lifecycle("python", &tools, &repo_py, &state_py);
    let rust = lifecycle("rust", &tools, &repo_rs, &state_rs);
    assert_eq!(python.len(), rust.len(), "same command count");
    for ((label, python), (rust_label, rust)) in python.iter().zip(rust.iter()) {
        assert_eq!(label, rust_label);
        compare(&normalizer, label, python, rust);
    }

    let py_tree = state_tree(&state_py, &normalizer);
    let rs_tree = state_tree(&state_rs, &normalizer);
    let keys_py: Vec<&String> = py_tree.keys().collect();
    let keys_rs: Vec<&String> = rs_tree.keys().collect();
    assert_eq!(keys_rs, keys_py, "same run state files");
    for (key, value) in &py_tree {
        assert_eq!(rs_tree.get(key), Some(value), "state file {key}");
    }
}

#[test]
fn python_run_continued_by_rust_matches() {
    if skipped() {
        return;
    }
    let temp = TempDir::new("diff-continuation");
    let tools = Toolchains::new(&temp.path);
    let repo_py = temp.join("py").join("repo");
    let repo_rs = temp.join("rs").join("repo");
    build_repo(&repo_py);
    build_repo(&repo_rs);
    let state_py = temp.join("state-py");
    let state_rs = temp.join("state-rs");
    let normalizer = Normalizer::new(&[
        (&repo_py, "<ROOT>"),
        (&repo_rs, "<ROOT>"),
        (&state_py, "<STATE>"),
        (&state_rs, "<STATE>"),
        (&tools.bin, "<BIN>"),
    ]);

    // Both runs are created by Python; one continues in Python, one in Rust.
    for (repo, state) in [(&repo_py, &state_py), (&repo_rs, &state_rs)] {
        let root = repo.to_string_lossy().into_owned();
        let output = run_python(
            &tools,
            state,
            repo,
            &[
                "run", "start", "--repo", &root, "--mode", "upgrade", "--run-id", "cont-id",
            ],
        );
        assert_eq!(output.code, 0, "{}", output.stderr);
        let run_ref = format!("{}/cont-id", depup_repo_key(repo));
        let output = run_python(&tools, state, repo, &["run", "worktree", run_ref.as_str()]);
        assert_eq!(output.code, 0, "{}", output.stderr);
    }

    let rust_key = depup_repo_key(&repo_rs);
    let python_key = depup_repo_key(&repo_py);
    let run_ref = format!("{rust_key}/cont-id");
    let compare_step = |label: &str, args: &[&str]| {
        let python_owned: Vec<String> = args
            .iter()
            .map(|value| value.replace(&rust_key, &python_key))
            .collect();
        let python_args: Vec<&str> = python_owned.iter().map(String::as_str).collect();
        let python = run_python(&tools, &state_py, &repo_py, &python_args);
        let rust = run_rust(&tools, &state_rs, &repo_rs, args);
        compare(&normalizer, label, &python, &rust);
    };

    compare_step(
        "continued step",
        &[
            "run",
            "step",
            run_ref.as_str(),
            "--id",
            "baseline",
            "--status",
            "done",
        ],
    );
    compare_step("continued status", &["run", "status", run_ref.as_str()]);

    // Commit the same candidate in both worktrees.
    for (repo, state, runner) in [
        (&repo_py, &state_py, "python"),
        (&repo_rs, &state_rs, "rust"),
    ] {
        let _ = runner;
        let journal_path = state
            .join(depup_repo_key(repo))
            .join("cont-id")
            .join("journal.json");
        let journal: Value =
            serde_json::from_str(&fs::read_to_string(&journal_path).expect("journal"))
                .expect("journal json");
        let worktree = journal["worktree"].as_str().expect("worktree");
        write(&Path::new(worktree).join("candidate.txt"), "x\n");
        git(Path::new(worktree), &["add", "-A"]);
        git(Path::new(worktree), &["commit", "-qm", "candidate"]);
    }

    compare_step(
        "continued status candidate",
        &["run", "status", run_ref.as_str()],
    );

    let findings = temp.join("continued-findings.json");
    write(
        &findings,
        "{\"status\":\"PARTIAL\",\"upgrades\":[{\"name\":\"serde\",\"from\":\"1\",\"to\":\"2\"}]}\n",
    );
    let findings_text = findings.to_string_lossy().into_owned();
    compare_step(
        "continued report",
        &["report", run_ref.as_str(), "--input", &findings_text],
    );
    compare_step("continued rollback dry", &["rollback", run_ref.as_str()]);
    compare_step(
        "continued rollback apply",
        &["rollback", run_ref.as_str(), "--apply"],
    );

    let py_tree = state_tree(&state_py, &normalizer);
    let rs_tree = state_tree(&state_rs, &normalizer);
    let keys_py: Vec<&String> = py_tree.keys().collect();
    let keys_rs: Vec<&String> = rs_tree.keys().collect();
    assert_eq!(keys_rs, keys_py, "same run state files after rollback");
    for (key, value) in &py_tree {
        assert_eq!(rs_tree.get(key), Some(value), "state file {key}");
    }
}
