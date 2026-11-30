//! Bump/risk classification of outdated records.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::util::{array, get, get_str, object, opt_text, opt_value, text, truthy};
use crate::task_protocol::{PY_DOLLAR, py_icase_pattern, py_word_class};

static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    // Python's `\d`/`\w` and its `re.I` folding, spelled out: the crate's `\w`
    // also accepts combining marks and join controls, which CPython does not.
    Regex::new(&format!(
        r"^({d}+)(?:\.({d}+))?(?:\.({d}+))?(?:[-.]?((?:{icase})[{w}.]*))?",
        d = "\\d",
        icase = py_icase_pattern("alpha|beta|rc|pre|preview|dev|next|canary|nightly|a|b|c"),
        w = py_word_class(),
    ))
    .expect("valid regex")
});

/// Package families, in the order `depup.py` tries them.
///
/// Python's `$` also matches before one final newline, so every entry anchors
/// on [`PY_DOLLAR`] rather than a bare `$`.
static FAMILIES: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    let pattern = |body: &str| Regex::new(&format!("^{body}{PY_DOLLAR}")).expect("valid regex");
    vec![
        (
            "react",
            pattern(r"(react|react-dom|react-is|scheduler|@types/react(-dom)?)"),
        ),
        (
            "svelte",
            pattern(r"(svelte|svelte-check|@sveltejs/.+|svelte-.+|@types/svelte)"),
        ),
        (
            "typescript",
            pattern(
                r"(typescript|@typescript-eslint/.+|typescript-eslint|ts-node|tsx|@types/node)",
            ),
        ),
        (
            "eslint",
            pattern(r"(eslint|@eslint/.+|eslint-(plugin|config)-.+)"),
        ),
        (
            "vite",
            pattern(r"(vite|vitest|@vitest/.+|@vitejs/.+|vite-plugin-.+)"),
        ),
        ("babel", pattern(r"(@babel/.+|babel-.+)")),
        (
            "jest",
            pattern(r"(jest|ts-jest|babel-jest|@jest/.+|jest-.+|@types/jest)"),
        ),
        ("next", pattern(r"(next|eslint-config-next|@next/.+)")),
        ("vue", pattern(r"(vue|@vue/.+|vue-.+)")),
        ("angular", pattern(r"@angular(-devkit)?/.+")),
        (
            "tailwind",
            pattern(r"(tailwindcss|@tailwindcss/.+|prettier-plugin-tailwindcss)"),
        ),
    ]
});
///
/// `int()` is unbounded and accepts any Unicode decimal digit, so the value is
/// kept as normalised ASCII digits rather than a fixed-width integer and
/// compared by magnitude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Number(String);

impl Number {
    /// `int(digits)`, `digits` being a run of Python `\d` characters.
    pub fn parse(digits: &str) -> Number {
        let mut out = String::with_capacity(digits.len());
        for letter in digits.chars() {
            // Python's `int()` reads a Unicode decimal digit as its value.
            let digit = crate::task_protocol::py_decimal_value(letter)
                .and_then(|value| char::from_digit(value, 10))
                .unwrap_or(letter);
            out.push(digit);
        }
        let trimmed = out.trim_start_matches('0');
        Number(if trimmed.is_empty() {
            "0".to_string()
        } else {
            trimmed.to_string()
        })
    }
}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0
            .len()
            .cmp(&other.0.len())
            .then_with(|| self.0.cmp(&other.0))
    }
}

/// Semantic version pieces: `(major, minor, patch, prerelease)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: Number,
    pub minor: Number,
    pub patch: Number,
    pub prerelease: String,
}

/// `depup.parse_version`.
pub fn parse_version(value: Option<&Value>) -> Option<Version> {
    let value = value?.as_str()?;
    let stripped = crate::task_protocol::py_strip(value).trim_start_matches(|letter: char| {
        matches!(letter, '^' | '~' | '=' | '<' | '>' | '!' | 'v' | ' ')
    });
    let mut text =
        crate::task_protocol::py_strip(stripped.split("||").next().unwrap_or("")).to_string();
    text = text.trim_start_matches('v').to_string();
    let text = text.split('+').next().unwrap_or("").to_string();
    let captures = VERSION_RE.captures(&text)?;
    let number = |index: usize| -> Number {
        captures
            .get(index)
            .map(|m| Number::parse(m.as_str()))
            .unwrap_or(Number("0".to_string()))
    };
    let major = number(1);
    let minor = number(2);
    let patch = number(3);
    let mut pre = captures
        .get(4)
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    if pre.is_empty()
        && let Some(index) = text.find('-')
    {
        pre = text[index + 1..].to_string();
    }
    Some(Version {
        major,
        minor,
        patch,
        prerelease: pre,
    })
}

/// `depup.family_of`.
pub fn family_of(name: Option<&str>) -> Option<String> {
    let name = name.unwrap_or("");
    for (family, pattern) in FAMILIES.iter() {
        if pattern.is_match(name) {
            return Some((*family).to_string());
        }
    }
    if name.starts_with('@')
        && let Some((scope, _)) = name.split_once('/')
    {
        return Some(scope.to_string());
    }
    None
}

/// `depup.classify_record`.
pub fn classify_record(record: &Value) -> Value {
    let current_source = [
        get(record, "current"),
        get(record, "declared"),
        get(record, "spec"),
    ]
    .into_iter()
    .flatten()
    .find(|value| truthy(value))
    .cloned()
    .unwrap_or(Value::Null);
    let current = parse_version(Some(&current_source));
    let target = parse_version(get(record, "latest"));
    let mut flags: Vec<Value> = Vec::new();
    if get(record, "deprecated").is_some_and(truthy) {
        flags.push(text("deprecated"));
    }
    if get(record, "error").is_some_and(truthy) {
        flags.push(text("lookup-error"));
    }
    let (bump, mut risk): (&str, &str) = match (&current, &target) {
        (Some(current), Some(target)) => {
            if current.major == target.major
                && current.minor == target.minor
                && current.patch == target.patch
            {
                if current.prerelease == target.prerelease {
                    ("none", "none")
                } else {
                    ("prerelease", "high")
                }
            } else if (&target.major, &target.minor, &target.patch)
                < (&current.major, &current.minor, &current.patch)
            {
                flags.push(text("latest-is-lower"));
                ("downgrade", "high")
            } else if target.major != current.major {
                ("major", "high")
            } else if target.major.0 == "0" && target.minor != current.minor {
                flags.push(text("zerover-minor-is-breaking"));
                ("major", "high")
            } else if target.major.0 == "0"
                && target.minor.0 == "0"
                && target.patch != current.patch
            {
                flags.push(text("zerover-patch-is-breaking"));
                ("major", "high")
            } else if target.minor != current.minor {
                ("minor", "medium")
            } else if target.patch != current.patch {
                ("patch", "low")
            } else {
                ("prerelease", "high")
            }
        }
        _ => {
            flags.push(text("unparseable-version"));
            ("unknown", "high")
        }
    };
    if let Some(target) = &target
        && !target.prerelease.is_empty()
    {
        flags.push(text("prerelease-target"));
        risk = "high";
    }
    if get_str(record, "ecosystem") == Some("go") && bump == "major" {
        flags.push(text("go-major-needs-module-path-change"));
    }
    if matches!(
        get_str(record, "type"),
        Some("peerDependencies") | Some("peer")
    ) {
        flags.push(text("peer-range-change-affects-consumers"));
    }
    if get(record, "deprecated").is_some_and(truthy) && matches!(risk, "none" | "low") {
        risk = "medium";
    }
    let deprecated = get(record, "deprecated").is_some_and(truthy);
    let lookup_error = flags
        .iter()
        .any(|flag| flag.as_str() == Some("lookup-error"));
    let category = if bump == "none" && !deprecated {
        "current"
    } else if deprecated {
        "deprecated"
    } else if lookup_error {
        "blocked"
    } else {
        "outdated"
    };

    let mut out = match record {
        Value::Object(map) => map.clone(),
        other => {
            let mut map = Map::new();
            map.insert("value".to_string(), other.clone());
            map
        }
    };
    out.insert("bump".to_string(), text(bump));
    out.insert("risk".to_string(), text(risk));
    out.insert("category".to_string(), text(category));
    out.insert("flags".to_string(), array(flags));
    out.insert(
        "family".to_string(),
        opt_text(family_of(get_str(record, "name")).as_deref()),
    );
    Value::Object(out)
}

/// `depup.classify`.
pub fn classify(records: &[Value]) -> Value {
    let mut classified: Vec<Value> = records
        .iter()
        .filter(|record| record.is_object())
        .map(classify_record)
        .collect();
    let order = |risk: &str| -> u8 {
        match risk {
            "high" => 0,
            "medium" => 1,
            "low" => 2,
            "none" => 3,
            _ => 9,
        }
    };
    classified.sort_by(|left, right| {
        let left_key = (
            order(get_str(left, "risk").unwrap_or("")),
            get_str(left, "family").unwrap_or("").to_string(),
            get_str(left, "name").unwrap_or("").to_string(),
        );
        let right_key = (
            order(get_str(right, "risk").unwrap_or("")),
            get_str(right, "family").unwrap_or("").to_string(),
            get_str(right, "name").unwrap_or("").to_string(),
        );
        left_key.cmp(&right_key)
    });

    let mut families: Map<String, Value> = Map::new();
    for record in &classified {
        let family = get_str(record, "family").unwrap_or("");
        let bump = get_str(record, "bump").unwrap_or("");
        if !family.is_empty() && bump != "none" {
            let entry = families
                .entry(family.to_string())
                .or_insert_with(|| array(Vec::new()));
            if let Value::Array(items) = entry {
                items.push(opt_value(get(record, "name")));
            }
        }
    }
    let mut family_output = Map::new();
    for (family, names) in families {
        let Value::Array(names) = names else {
            continue;
        };
        let mut unique: BTreeSet<String> = BTreeSet::new();
        for name in names {
            if let Value::String(name) = name {
                unique.insert(name);
            }
        }
        if unique.len() > 1 {
            family_output.insert(family, array(unique.into_iter().map(text).collect()));
        }
    }

    let mut counts: Map<String, Value> = Map::new();
    for record in &classified {
        let bump = get_str(record, "bump").unwrap_or("").to_string();
        let current = counts.get(&bump).and_then(Value::as_u64).unwrap_or(0);
        counts.insert(bump, Value::from(current + 1));
    }

    object(vec![
        ("records", array(classified)),
        ("families", Value::Object(family_output)),
        ("counts", Value::Object(counts)),
    ])
}
