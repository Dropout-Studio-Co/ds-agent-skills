//! Differential test: the pnpm hazard scanner against CPython's own regex.
//!
//! `depup.py` rejects a repository whose pnpm config would make a native query
//! run code. The scan is a hand-written scanner because the `regex` crate has
//! no lookbehind, so it is compared here against `depup.PNPM_CONFIG_HAZARD_RE`
//! on a fixed, reproducible input set: a code-point sweep over the templates
//! that exercise every boundary rule, plus seeded random compositions.
//!
//! Set `DS_SKILLS_SKIP_PYTHON_DIFF=1` to skip when Python is unavailable.

mod depup_support;

use depup_support::python::{python_command, skipped};

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

use ds_skills::depup::hazard::pnpm_config_hazard_matches;

fn python_script() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/ds-deps-upgrade/scripts/depup.py")
        .canonicalize()
        .expect("depup.py exists")
}

/// Deterministic 64-bit generator so the corpus never depends on the platform.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut state = self.0;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0 = state;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// The inputs the scanner must classify exactly like CPython.
fn corpus() -> Vec<String> {
    let mut inputs: Vec<String> = Vec::new();
    let templates = [
        "configdependencies",
        "pnpmfile=",
        "globalpnpmfile=",
        "managepackagemanagerversions=true",
    ];
    // Every code point substituted in place: this is how the review found the
    // `\w` and `re.I` fold differences (combining marks, U+212A, U+017F).
    for code in 1u32..0x30000 {
        if (0xd800..0xe000).contains(&code) {
            continue;
        }
        let Some(letter) = char::from_u32(code) else {
            continue;
        };
        for template in templates {
            // In place (replacing the first letter), prefixed and suffixed.
            inputs.push(format!("{letter}{}", &template[1..]));
            inputs.push(format!("{letter}{template}"));
            inputs.push(format!("{template}{letter}"));
        }
    }
    // The same code points inside the boundary rules the scanner implements:
    // a preceding word character or hyphen, and a quoted key.
    for code in 1u32..0x1000 {
        if (0xd800..0xe000).contains(&code) {
            continue;
        }
        let Some(letter) = char::from_u32(code) else {
            continue;
        };
        for template in templates {
            inputs.push(format!("x{letter}{template}"));
            inputs.push(format!("-{letter}{template}"));
            inputs.push(format!("\"{letter}{template}\"="));
            inputs.push(format!("{template}{letter}="));
        }
    }
    // Seeded random compositions of the characters the grammar cares about.
    let alphabet = [
        "a", "c", "o", "n", "f", "i", "g", "d", "e", "p", "m", "l", "s", "-", "_", " ", "\"", "'",
        "=", ":", "t", "r", "u", "v", "b", "k", "\t", "\n", "x", "1", "\u{130}", "\u{131}",
        "\u{17f}", "\u{212a}", "\u{345}", "\u{200d}", "\u{a0}", "\u{1c}", "\u{2028}", "\u{0}",
        "\u{e9}", "[", "]", "{", "}", ",", ".", "K", "S", "I",
    ];
    let bases = [
        "configDependencies",
        "globalPnpmfile=",
        "pnpmfile:",
        "'manage-package-manager-versions': true",
        "config_dependencies",
        "ManagePackageManagerVersions=true",
        "\"global-pnpmfile\" = x",
        "GLOBALPNPMFILE=x",
    ];
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    for _ in 0..250_000 {
        let base = bases[rng.below(bases.len())];
        let mut letters: Vec<String> = base.chars().map(|letter| letter.to_string()).collect();
        let edits = rng.below(5);
        for _ in 0..edits {
            let position = rng.below(letters.len() + 1);
            let choice = rng.below(10);
            let letter = alphabet[rng.below(alphabet.len())].to_string();
            match choice {
                0..=3 => letters.insert(position, letter),
                4..=6 if !letters.is_empty() => {
                    letters.remove(position.min(letters.len() - 1));
                }
                7..=8 if !letters.is_empty() => {
                    let slot = position.min(letters.len() - 1);
                    letters[slot] = letter;
                }
                _ => letters.insert(position, letter),
            }
        }
        inputs.push(letters.concat());
    }
    inputs
}

/// `PNPM_CONFIG_HAZARD_RE.search(text)` for every input, as `true`/`false`.
fn python_results(inputs: &[String]) -> Vec<bool> {
    let script = r#"
import importlib.util, json, sys
spec = importlib.util.spec_from_file_location('depup_under_test', sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
pattern = module.PNPM_CONFIG_HAZARD_RE
out = []
for line in sys.stdin:
    text = json.loads(line)
    out.append('1' if pattern.search(text) else '0')
print(''.join(out))
"#;
    let mut child = python_command()
        .arg("-I")
        .arg("-c")
        .arg(script)
        .arg(python_script())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("python3 runs");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        let mut buffer = String::with_capacity(inputs.len() * 24);
        for input in inputs {
            buffer.push_str(&json_line(input));
            buffer.push('\n');
            if buffer.len() > 1 << 20 {
                stdin.write_all(buffer.as_bytes()).expect("write stdin");
                buffer.clear();
            }
        }
        stdin.write_all(buffer.as_bytes()).expect("write stdin");
    }
    let output = child.wait_with_output().expect("python3 finishes");
    assert!(
        output.status.success(),
        "python3 failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .chars()
        .map(|letter| letter == '1')
        .collect()
}

/// `json.dumps(text)`, which is all the harness needs.
fn json_line(text: &str) -> String {
    ds_skills::pyjson::dumps(
        &serde_json::Value::String(text.to_string()),
        &Default::default(),
    )
}

#[test]
fn pnpm_hazard_scanner_matches_python() {
    if skipped() {
        return;
    }
    let inputs = corpus();
    assert!(inputs.len() >= 200_000, "at least 200k inputs");
    let expected = python_results(&inputs);
    assert_eq!(expected.len(), inputs.len(), "one result per input");
    let mut mismatches: Vec<String> = Vec::new();
    for (input, want) in inputs.iter().zip(expected.iter()) {
        let got = pnpm_config_hazard_matches(input);
        if got != *want {
            mismatches.push(format!(
                "{:?}: python {want}, rust {got}",
                input.chars().take(80).collect::<String>()
            ));
            if mismatches.len() >= 20 {
                break;
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} inputs differ:\n{}",
        mismatches.len(),
        inputs.len(),
        mismatches.join("\n")
    );
}
