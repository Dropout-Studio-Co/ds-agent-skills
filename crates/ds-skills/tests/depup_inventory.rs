//! Rust equivalents for the inventory tests that need Python internals.

mod depup_support;

use depup_support::{TempDir, git_init, js_monorepo, write};
use ds_skills::depup::inventory::{inventory, parse_simple_toml_deps};
use serde_json::Value;

#[test]
fn toml_fallback_dependencies() {
    let text = "[dependencies]\nserde = \"1.0\"\n[dev-dependencies]\ninsta = \"1\"\n";
    let deps = parse_simple_toml_deps(text, &["dependencies", "dev-dependencies"]);
    let names: Vec<&str> = deps.iter().filter_map(|dep| dep["name"].as_str()).collect();
    assert_eq!(names, vec!["serde", "insta"]);
}

#[test]
fn monorepo_kinds_manager_and_secrets() {
    let temp = TempDir::new("inventory-mono");
    let root = temp.join("mono");
    js_monorepo(&root);
    git_init(&root);
    let inventory = inventory(&root);
    assert_eq!(inventory["summary"]["js_projects"], Value::from(3));
    assert_eq!(
        inventory["summary"]["js_managers"],
        serde_json::json!(["npm"])
    );
    let projects = inventory["js_projects"].as_array().expect("projects");
    let app = projects
        .iter()
        .find(|project| project["name"] == serde_json::json!("@mono/app"))
        .expect("app");
    let kind = |name: &str| {
        app["dependencies"]
            .as_array()
            .expect("dependencies")
            .iter()
            .find(|dep| dep["name"] == serde_json::json!(name))
            .and_then(|dep| dep["kind"].as_str())
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(kind("@mono/lib"), "workspace");
    assert_eq!(kind("local-thing"), "path");
    assert_eq!(kind("gitdep"), "git");
    assert_eq!(kind("next-canary"), "prerelease");
    assert_eq!(kind("anything"), "unbounded");
    assert_eq!(kind("aliased"), "alias");
    assert_eq!(kind("react-dom"), "semver");
    let root_project = projects
        .iter()
        .find(|project| project["name"] == serde_json::json!("mono"))
        .expect("root");
    assert_eq!(
        root_project["lifecycle_scripts"],
        serde_json::json!(["postinstall"])
    );
    assert!(root_project["overrides"].get("overrides").is_some());
    assert!(
        inventory["ci"]
            .as_array()
            .expect("ci")
            .contains(&serde_json::json!(".github/workflows/ci.yml"))
    );
    let dumped = ds_skills::depup::util::json_compact(&inventory);
    assert!(!dumped.contains("SECRET-TOKEN-VALUE"));
}

#[test]
fn symlink_escape_is_not_followed() {
    let temp = TempDir::new("inventory-symlink");
    let outside = temp.join("outside");
    write(
        &outside.join("package.json"),
        "{\"name\":\"evil-outside\",\"dependencies\":{\"x\":\"1\"}}",
    );
    write(&outside.join("sub/package.json"), "{\"name\":\"evil-sub\"}");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"inside\"}");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            outside.join("package.json"),
            root.join("linked-package.json"),
        )
        .expect("file symlink");
        std::os::unix::fs::symlink(&outside, root.join("linkdir")).expect("dir symlink");
        std::fs::create_dir_all(root.join("nested")).expect("nested");
        std::os::unix::fs::symlink(
            outside.join("package.json"),
            root.join("nested/package.json"),
        )
        .expect("nested symlink");
    }
    let inventory = inventory(&root);
    let names: Vec<&str> = inventory["js_projects"]
        .as_array()
        .expect("projects")
        .iter()
        .filter_map(|project| project["name"].as_str())
        .collect();
    assert_eq!(names, vec!["inside"]);
    let escapes = inventory["symlinks"]
        .as_array()
        .expect("symlinks")
        .iter()
        .filter(|symlink| symlink["escapes_root"] == Value::Bool(true))
        .count();
    #[cfg(unix)]
    assert_eq!(escapes, 3);
    #[cfg(not(unix))]
    assert_eq!(escapes, 0);
}

#[test]
fn invalid_json_manifest_reported() {
    let temp = TempDir::new("inventory-badjson");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{not json");
    let inventory = inventory(&root);
    assert!(
        inventory["js_projects"][0]["error"]
            .as_str()
            .unwrap_or("")
            .contains("invalid json")
    );
}

#[test]
fn pnpm_catalog_paths_are_not_truncated() {
    let temp = TempDir::new("inventory-catalog");
    let root = temp.join("repo");
    write(
        &root.join("package.json"),
        "{\"name\":\"root\",\"private\":true}",
    );
    write(
        &root.join("pnpm-workspace.yaml"),
        "packages:\n  - packages/catalog\n  - apps/*\ncatalog:\n  react: ^19.0.0\n",
    );
    let inventory = inventory(&root);
    let workspaces = inventory["pnpm_workspaces"].as_array().expect("workspaces");
    assert_eq!(workspaces.len(), 1);
    assert_eq!(
        workspaces[0]["packages"],
        serde_json::json!(["packages/catalog", "apps/*"])
    );
    assert_eq!(workspaces[0]["has_catalog"], Value::Bool(true));
}

#[test]
fn node_modules_are_skipped() {
    let temp = TempDir::new("inventory-nm");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"top\"}");
    write(
        &root.join("node_modules/dep/package.json"),
        "{\"name\":\"dep\"}",
    );
    let inventory = inventory(&root);
    let names: Vec<&str> = inventory["js_projects"]
        .as_array()
        .expect("projects")
        .iter()
        .filter_map(|project| project["name"].as_str())
        .collect();
    assert_eq!(names, vec!["top"]);
}

/// REVIEW-6 (pre-existing): Python's `str.strip()` removes `\x1c`-`\x1f` and
/// Rust's `trim()` does not, so a fallback line led by a record separator was
/// dropped from the port and kept by `depup.py` (`review6/sp.diff`).
#[test]
fn fallback_parser_strips_python_whitespace() {
    // `\x1f` is the one separator `str.splitlines()` does not split on, so it
    // reaches the strip inside a line.
    let text = "[dependencies]\n\x1fserde = \"1\"\n\x1fregex = \"1\"\n\u{1f}tokio = \"1\"\n";
    let deps = parse_simple_toml_deps(text, &["dependencies"]);
    let names: Vec<&str> = deps.iter().filter_map(|dep| dep["name"].as_str()).collect();
    assert_eq!(names, vec!["serde", "regex", "tokio"]);
}

/// The same gap in the key/value regex: Python's `\s` includes `\x1c`-`\x1f`,
/// so a separator between the key and the equals sign still matches.
#[test]
fn fallback_parser_regex_spaces_match_python() {
    let text = "[dependencies]\nserde\x1f=\x1f\"1\"\n";
    let deps = parse_simple_toml_deps(text, &["dependencies"]);
    assert_eq!(deps.len(), 1);
    assert_eq!(deps[0]["name"], serde_json::json!("serde"));
    assert_eq!(deps[0]["spec"], serde_json::json!("\"1\""));
}
