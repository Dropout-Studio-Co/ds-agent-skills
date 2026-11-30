//! Differential fuzz of the port's `fnmatch.fnmatchcase` against CPython.
//!
//! The plan's `files` are globs and `allowed_path` decides whether a changed path
//! is inside them, so a class the port matches more widely than Python is a scope
//! bypass. The bracket grammar is where the two implementations drifted: an
//! escaped atom (`\`, a leading `[`/`^`) can still start a range, `]` is a member
//! straight after `[` or `[!`, only `!` negates, and an empty range never matches.
//!
//! Three seeds, 72 000 bracket-heavy pattern/path pairs each (216 000 total), one
//! Python process per run. A missing `python3` fails the test; skipping is
//! allowed only through `DS_SKILLS_SKIP_PYTHON_DIFF=1`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use ds_skills::implement::fnmatch_case;

const SEEDS: [u64; 3] = [1, 2, 3];
const PAIRS_PER_SEED: usize = 72_000;

/// SplitMix64: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn pick<'a>(&mut self, choices: &[&'a str]) -> &'a str {
        choices[(self.next() % choices.len() as u64) as usize]
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

/// One bracket-heavy pattern.
fn pattern(rng: &mut Rng) -> String {
    // The class body alphabet: the atoms `fnmatch._translate` rewrites.
    const BODY: [&str; 10] = ["a", "b", "c", "z", "0", "-", "!", "^", "[", "\\"];
    const OUTSIDE: [&str; 6] = ["a", "b", "*", "?", "/", "0"];
    let mut out = String::new();
    if rng.below(2) == 0 {
        out.push_str("src/");
    }
    // A path with a bracket-heavy region: at least one class per pattern, and
    // often a class straight after another.
    out.push_str(rng.pick(&OUTSIDE));
    for _ in 0..1 + rng.below(3) {
        out.push('[');
        if rng.below(2) == 0 {
            out.push('!');
        }
        if rng.below(3) == 0 {
            out.push(']');
        }
        for _ in 0..rng.below(5) {
            out.push_str(rng.pick(&BODY));
        }
        if rng.below(4) != 0 {
            out.push(']');
        }
        if rng.below(3) == 0 {
            out.push_str(rng.pick(&["*", "?", ""]));
        }
    }
    out.push_str(rng.pick(&OUTSIDE));
    out
}

/// One candidate path, drawn from the same alphabet so classes can match.
fn path(rng: &mut Rng) -> String {
    const CHARS: [&str; 12] = ["a", "b", "c", "z", "0", "-", "!", "^", "[", "\\", "]", "/"];
    let mut out = String::new();
    if rng.below(2) == 0 {
        out.push_str("src/");
    }
    for _ in 0..rng.below(6) {
        out.push_str(rng.pick(&CHARS));
    }
    out
}

#[test]
fn fnmatch_matches_cpython_on_bracket_heavy_patterns() {
    if std::env::var("DS_SKILLS_SKIP_PYTHON_DIFF").as_deref() == Ok("1") {
        eprintln!("fnmatch_fuzz: DS_SKILLS_SKIP_PYTHON_DIFF=1, skipping the CPython comparison");
        return;
    }
    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fnmatch_oracle.py");
    let fixture = std::env::temp_dir().join(format!("ds-fnmatch-fuzz-{}.tsv", std::process::id()));
    let mut pairs: Vec<(String, String)> = Vec::with_capacity(SEEDS.len() * PAIRS_PER_SEED);
    for seed in SEEDS {
        let mut rng = Rng(seed);
        for _ in 0..PAIRS_PER_SEED {
            let (glob, candidate) = (pattern(&mut rng), path(&mut rng));
            // The fixture is line- and tab-delimited.
            assert!(!glob.contains('\t') && !glob.contains('\n'));
            assert!(!candidate.contains('\t') && !candidate.contains('\n'));
            pairs.push((glob, candidate));
        }
    }
    let mut text = String::new();
    for (glob, candidate) in &pairs {
        text.push_str(glob);
        text.push('\t');
        text.push_str(candidate);
        text.push('\n');
    }
    std::fs::write(&fixture, &text).expect("fixture");

    let python = Command::new("python3")
        .args(["-B", "-I"])
        .arg(&oracle)
        .arg(&fixture)
        .stdin(Stdio::null())
        .output();
    let _ = std::fs::remove_file(&fixture);
    let output = match python {
        Ok(output) => output,
        Err(error) => panic!("python3 is required for the fnmatch differential: {error}"),
    };
    assert!(
        output.status.success(),
        "fnmatch_oracle.py failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answers: Vec<&str> = std::str::from_utf8(&output.stdout)
        .expect("utf-8 oracle output")
        .lines()
        .collect();
    assert_eq!(answers.len(), pairs.len(), "one answer per pair");

    let mut mismatches: Vec<String> = Vec::new();
    for ((glob, candidate), answer) in pairs.iter().zip(answers) {
        let got = fnmatch_case(candidate, glob);
        if got != (answer == "1") && mismatches.len() < 20 {
            mismatches.push(format!(
                "{glob:?} vs {candidate:?}: python={answer} rust={}",
                if got { "1" } else { "0" }
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} pairs differ from fnmatch.fnmatchcase:\n{}",
        mismatches.len(),
        pairs.len(),
        mismatches.join("\n")
    );
    let mut out = std::io::stderr().lock();
    let _ = writeln!(
        out,
        "fnmatch_fuzz: {} pairs over {} seeds agree with CPython",
        pairs.len(),
        SEEDS.len()
    );
}
