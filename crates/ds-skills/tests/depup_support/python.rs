//! The Python side of every differential test.
//!
//! The `depup` port is verified against CPython 3.15's `tomllib` and `argparse`,
//! so a differential run on an older interpreter would compare against the
//! wrong reference (3.14 has no TOML 1.1 `tomllib`). Every differential asks
//! for its interpreter through [`python_command`], which fails loudly when it
//! is not 3.15 or newer. `DS_SKILLS_SKIP_PYTHON_DIFF=1` skips the differentials
//! altogether on machines without Python.

use std::process::Command;
use std::sync::LazyLock;

/// True when the caller asked to skip the Python differential.
pub fn skipped() -> bool {
    std::env::var("DS_SKILLS_SKIP_PYTHON_DIFF").ok().as_deref() == Some("1")
}

fn interpreter() -> String {
    std::env::var("DS_SKILLS_PYTHON").unwrap_or_else(|_| "python3".to_string())
}

/// The version check runs once per test binary.
static VERSION: LazyLock<()> = LazyLock::new(|| {
    if skipped() {
        return;
    }
    let interpreter = interpreter();
    let output = Command::new(&interpreter)
        .args([
            "-I",
            "-c",
            "import sys; print('%d.%d' % sys.version_info[:2])",
        ])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => panic!(
            "the differential tests need CPython 3.15 (TOML 1.1) but `{interpreter}` could not \
             run: {error}. Install Python 3.15 or set DS_SKILLS_SKIP_PYTHON_DIFF=1 to skip."
        ),
    };
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let parts: Vec<u32> = version
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    let supported = parts.len() >= 2 && (parts[0] > 3 || (parts[0] == 3 && parts[1] >= 15));
    if !output.status.success() || !supported {
        panic!(
            "the differential tests need CPython 3.15 or newer because `depup.py` parses TOML 1.1 \
             with its `tomllib`; `{interpreter}` reported {version:?}. Install Python 3.15 or set \
             DS_SKILLS_SKIP_PYTHON_DIFF=1 to skip."
        );
    }
});

/// A `python3` command, after asserting the interpreter is 3.15 or newer.
pub fn python_command() -> Command {
    LazyLock::force(&VERSION);
    Command::new(interpreter())
}

/// Force the version check without starting a command.
pub fn require_supported() {
    LazyLock::force(&VERSION);
}
