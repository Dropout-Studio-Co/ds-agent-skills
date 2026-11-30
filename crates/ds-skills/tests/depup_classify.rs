//! Rust equivalents for the direct `depup.classify_*` Python tests.

mod depup_support;

use ds_skills::depup::classify::{
    Number, Version, classify, classify_record, family_of, parse_version,
};
use serde_json::{Value, json};

fn c(current: Value, latest: Value, extra: Value) -> Value {
    let mut record = json!({"name": "pkg", "current": current, "latest": latest});
    if let (Some(target), Some(source)) = (record.as_object_mut(), extra.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    classify_record(&record)
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or("").to_string()
}

fn flags(value: &Value) -> Vec<String> {
    value["flags"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn semver_bumps() {
    assert_eq!(
        (
            text(&c(json!("1.2.3"), json!("1.2.4"), json!({})), "bump"),
            text(&c(json!("1.2.3"), json!("1.2.4"), json!({})), "risk")
        ),
        ("patch".to_string(), "low".to_string())
    );
    assert_eq!(
        text(&c(json!("1.2.3"), json!("1.3.0"), json!({})), "bump"),
        "minor"
    );
    assert_eq!(
        text(&c(json!("1.2.3"), json!("1.3.0"), json!({})), "risk"),
        "medium"
    );
    assert_eq!(
        text(&c(json!("1.2.3"), json!("2.0.0"), json!({})), "bump"),
        "major"
    );
    assert_eq!(
        text(&c(json!("1.2.3"), json!("2.0.0"), json!({})), "risk"),
        "high"
    );
    assert_eq!(
        text(&c(json!("1.2.3"), json!("1.2.3"), json!({})), "category"),
        "current"
    );
}

#[test]
fn zerover_rules() {
    let record = c(json!("0.3.1"), json!("0.4.0"), json!({}));
    assert_eq!(text(&record, "bump"), "major");
    assert!(flags(&record).contains(&"zerover-minor-is-breaking".to_string()));
    let patch = c(json!("0.0.3"), json!("0.0.4"), json!({}));
    assert!(flags(&patch).contains(&"zerover-patch-is-breaking".to_string()));
    assert_eq!(
        text(&c(json!("0.3.1"), json!("0.3.2"), json!({})), "bump"),
        "patch"
    );
}

#[test]
fn prerelease_downgrade_unknown() {
    let record = c(json!("1.0.0"), json!("2.0.0-beta.1"), json!({}));
    assert_eq!(text(&record, "risk"), "high");
    assert!(flags(&record).contains(&"prerelease-target".to_string()));
    assert_eq!(
        text(&c(json!("3.0.0"), json!("2.9.0"), json!({})), "bump"),
        "downgrade"
    );
    let unknown = c(Value::Null, json!("1.0.0"), json!({}));
    assert_eq!(text(&unknown, "bump"), "unknown");
    assert_eq!(text(&unknown, "risk"), "high");
    assert_eq!(
        text(&c(json!("v1.2.3"), json!("v1.2.4"), json!({})), "bump"),
        "patch"
    );
    assert_eq!(
        text(&c(json!("^1.2.3"), json!("1.9.0"), json!({})), "bump"),
        "minor"
    );
    assert_eq!(
        text(
            &c(json!("1.2.3+build.5"), json!("1.2.3"), json!({})),
            "bump"
        ),
        "none"
    );
}

#[test]
fn deprecated_and_errors() {
    let record = c(json!("1.0.0"), json!("1.0.0"), json!({"deprecated": true}));
    assert_eq!(text(&record, "category"), "deprecated");
    assert_eq!(text(&record, "risk"), "medium");
    let blocked = c(json!("1.0.0"), Value::Null, json!({"error": "E404"}));
    assert_eq!(text(&blocked, "category"), "blocked");
}

#[test]
fn go_major_and_peer() {
    assert!(
        flags(&c(
            json!("v1.9.0"),
            json!("v2.0.0"),
            json!({"ecosystem": "go"})
        ))
        .contains(&"go-major-needs-module-path-change".to_string())
    );
    assert!(
        flags(&c(
            json!("1.0.0"),
            json!("2.0.0"),
            json!({"type": "peerDependencies"})
        ))
        .contains(&"peer-range-change-affects-consumers".to_string())
    );
}

#[test]
fn families_and_sort() {
    let result = classify(&[
        json!({"name": "react", "current": "18.2.0", "latest": "19.0.0"}),
        json!({"name": "react-dom", "current": "18.2.0", "latest": "19.0.0"}),
        json!({"name": "@types/react", "current": "18.2.0", "latest": "19.0.1"}),
        json!({"name": "lodash", "current": "4.17.20", "latest": "4.17.21"}),
        json!({"name": "@sveltejs/kit", "current": "2.0.0", "latest": "2.5.0"}),
        json!({"name": "svelte", "current": "4.2.0", "latest": "5.0.0"}),
    ]);
    assert_eq!(
        result["families"]["react"],
        json!(["@types/react", "react", "react-dom"])
    );
    assert_eq!(
        result["families"]["svelte"],
        json!(["@sveltejs/kit", "svelte"])
    );
    let records = result["records"].as_array().expect("records");
    assert_eq!(records.last().expect("last")["name"], json!("lodash"));
    assert_eq!(result["counts"]["major"], json!(4));
}

#[test]
fn version_parsing_and_families() {
    let version = |major: &str, minor: &str, patch: &str, pre: &str| Version {
        major: Number::parse(major),
        minor: Number::parse(minor),
        patch: Number::parse(patch),
        prerelease: pre.to_string(),
    };
    assert_eq!(
        parse_version(Some(&json!("^1.2.3"))),
        Some(version("1", "2", "3", ""))
    );
    assert_eq!(
        parse_version(Some(&json!(">=2.0.0-rc.1"))),
        Some(version("2", "0", "0", "rc.1"))
    );
    assert_eq!(parse_version(Some(&json!("not a version"))), None);
    // Python `int()`: Unicode decimal digits and no size limit.
    assert_eq!(
        parse_version(Some(&json!("\u{0661}.\u{0662}.\u{0663}"))),
        Some(version("1", "2", "3", ""))
    );
    assert_eq!(
        parse_version(Some(&json!("99999999999999999999.1.0"))),
        Some(version("99999999999999999999", "1", "0", ""))
    );
    assert_eq!(family_of(Some("react-dom")), Some("react".to_string()));
    assert_eq!(family_of(Some("@scope/pkg")), Some("@scope".to_string()));
    assert_eq!(family_of(Some("lodash")), None);
    // Python's `$` also matches before one final newline.
    assert_eq!(family_of(Some("react\n")), Some("react".to_string()));
}
