//! Rust equivalents for the native-query hazard and redaction Python tests.

mod depup_support;

use std::path::Path;

use depup_support::{TempDir, write};
use ds_skills::depup::constants::NPM_SAFE_ENV;
use ds_skills::depup::hazard::{
    cargo_config_hazard, config_key, native_query_hazards, pnpm_config_hazard_matches,
    pnpm_manifest_hazard, rust_toolchain_file_hazard, rust_toolchain_hazard,
};
use serde_json::{Value, json};

fn any_contains(hazards: &[String], needle: &str) -> bool {
    hazards.iter().any(|hazard| hazard.contains(needle))
}

#[test]
fn config_keys_normalize_quotes_and_case() {
    assert_eq!(config_key("globalPnpmfile"), "globalpnpmfile");
    assert_eq!(
        config_key("manage-package-manager-versions"),
        "managepackagemanagerversions"
    );
    assert_eq!(
        config_key("ManagePackageManagerVersions"),
        "managepackagemanagerversions"
    );
    assert_eq!(config_key("config_dependencies"), "configdependencies");
}

#[test]
fn pnpm_config_regex_matches_every_documented_spelling() {
    for text in [
        "pnpmfile=hooks.cjs\n",
        "\"pnpmfile\" = \"hooks.cjs\"\n",
        "globalPnpmfile: hooks.cjs\n",
        "GLOBAL-PNPMFILE=hooks.cjs\n",
        "global pnpmfile = hooks.cjs\n",
        "configDependencies:\n  x: 1\n",
        "config-dependencies: x\n",
        "managePackageManagerVersions: true\n",
        "manage-package-manager-versions=true\n",
        "manage_package_manager_versions: \"true\"\n",
    ] {
        assert!(pnpm_config_hazard_matches(text), "{text:?}");
    }
    for text in [
        "registry=https://registry.example.test/\n",
        "ignorePnpmfile=true\n",
        "manage-package-manager-versions=false\n",
        "notpnpmfile=hooks.cjs\n",
        "configdependenciesx\n",
    ] {
        assert!(!pnpm_config_hazard_matches(text), "{text:?}");
    }
}

#[test]
fn json_unicode_escaped_pnpm_settings_are_detected() {
    let temp = TempDir::new("unicode-hazard");
    let root = temp.join("repo");
    write(
        &root.join("package.json"),
        "{\"name\":\"x\",\"packageManager\":\"pnpm@9.0.0\",\"\\u0063onfigDependencies\":{\"@scope/plugin\":\"1.0.0\"}}",
    );
    let hazards = native_query_hazards(
        &root,
        &root,
        Some("pnpm"),
        &json!({"packageManager": "pnpm@9.0.0"}),
    );
    assert!(any_contains(&hazards, "configDependencies"), "{hazards:?}");

    write(
        &root.join("package.json"),
        "{\"name\":\"x\",\"packageManager\":\"pnpm@9.0.0\",\"\\u006danagePackageManagerVersions\":true}",
    );
    let hazards = native_query_hazards(
        &root,
        &root,
        Some("pnpm"),
        &json!({"packageManager": "pnpm@9.0.0"}),
    );
    assert!(
        any_contains(&hazards, "package-manager version downloads"),
        "{hazards:?}"
    );

    for key in ["global_pnpmfile", "globalPnpmfile", "pnpmfile"] {
        write(
            &root.join("package.json"),
            &format!(
                "{{\"name\":\"x\",\"packageManager\":\"pnpm@9.0.0\",\"{key}\":\"./hook.cjs\"}}"
            ),
        );
        let hazards = native_query_hazards(
            &root,
            &root,
            Some("pnpm"),
            &json!({"packageManager": "pnpm@9.0.0"}),
        );
        assert!(any_contains(&hazards, "pnpmfile"), "{key}: {hazards:?}");
    }
}

#[test]
fn invalid_and_non_object_package_json_fail_closed_for_pnpm() {
    let temp = TempDir::new("badjson");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{not json");
    let hazards = native_query_hazards(
        &root,
        &root,
        Some("pnpm"),
        &json!({"packageManager": "pnpm@9.0.0"}),
    );
    assert!(any_contains(&hazards, "not valid JSON"), "{hazards:?}");

    write(&root.join("package.json"), "[]");
    let hazards = native_query_hazards(
        &root,
        &root,
        Some("pnpm"),
        &json!({"packageManager": "pnpm@9.0.0"}),
    );
    assert!(
        any_contains(&hazards, "is not a JSON object"),
        "{hazards:?}"
    );
}

#[test]
fn truthy_false_and_absent_settings_are_not_hazards() {
    for value in [json!(false), json!("false"), json!(0), Value::Null] {
        let document = json!({
            "name": "x", "packageManager": "pnpm@9.0.0",
            "managePackageManagerVersions": value
        });
        let hazard = pnpm_manifest_hazard(&document.to_string()).unwrap_or_default();
        assert!(
            !hazard.contains("package-manager version downloads"),
            "{value}: {hazard}"
        );
    }
    let benign = pnpm_manifest_hazard(
        &json!({"name":"x","packageManager":"pnpm@9.0.0","dependencies":{"a":"1.0.0"}}).to_string(),
    );
    assert!(!benign.unwrap_or_default().contains("configDependencies"));
}

#[test]
fn pnpm_config_walk_guard() {
    let temp = TempDir::new("pnpm-walk");
    let root = temp.join("repo");
    let child = root.join("packages/app");
    write(&child.join("package.json"), "{\"name\":\"app\"}");
    write(&root.join(".npmrc"), "global-pnpmfile=tools/hooks.cjs\n");
    assert!(
        !native_query_hazards(&child, &root, Some("pnpm"), &json!({})).is_empty(),
        "a parent .npmrc global-pnpmfile is loaded by pnpm"
    );
    write(
        &root.join(".npmrc"),
        "registry=https://registry.example.test/\n@scope:registry=https://scope.example.test/\n",
    );
    assert!(
        native_query_hazards(&child, &root, Some("pnpm"), &json!({})).is_empty(),
        "private registries are legitimate"
    );
    write(
        &root.join("pnpm-workspace.yaml"),
        "configDependencies:\n  my-hooks: 1.0.0\n",
    );
    assert!(
        !native_query_hazards(&child, &root, Some("pnpm"), &json!({})).is_empty(),
        "a parent pnpm-workspace.yaml is loaded by pnpm"
    );
    assert_eq!(
        NPM_SAFE_ENV
            .iter()
            .find(|(key, _)| *key == "COREPACK_ENABLE_NETWORK")
            .map(|(_, value)| *value),
        Some("0")
    );
    assert!(
        !NPM_SAFE_ENV
            .iter()
            .any(|(key, _)| *key == "COREPACK_ENABLE_DOWNLOAD_PROMPT")
    );
}

#[test]
fn oversized_pnpm_config_is_a_hazard() {
    let temp = TempDir::new("pnpm-padded");
    let root = temp.join("repo");
    write(
        &root.join("package.json"),
        "{\"name\":\"padded\",\"packageManager\":\"pnpm@9.0.0\"}",
    );
    let mut padded = "# harmless padding\n".repeat(14000);
    padded.push_str("pnpmfile=hooks.cjs\n");
    assert!(padded.len() > 200_000);
    write(&root.join(".npmrc"), &padded);
    let hazards = native_query_hazards(&root, &root, Some("pnpm"), &json!({}));
    assert!(any_contains(&hazards, "read cap"), "{hazards:?}");
}

#[test]
fn pnpm_config_keys_case_quote_and_camel_case() {
    let temp = TempDir::new("pnpm-keys");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"keys\"}");
    for snippet in [
        "\"pnpmfile\" = \"hooks.cjs\"\n",
        "globalPnpmfile: hooks.cjs\n",
        "GLOBAL-PNPMFILE=hooks.cjs\n",
        "PNPMFILE = hooks.cjs\n",
    ] {
        write(&root.join(".npmrc"), snippet);
        assert!(
            !native_query_hazards(&root, &root, Some("pnpm"), &json!({})).is_empty(),
            "{snippet:?}"
        );
    }
    for snippet in [
        "ManagePackageManagerVersions: true\n",
        "manage-package-manager-versions=true\n",
        "manage_package_manager_versions: \"true\"\n",
    ] {
        write(&root.join(".npmrc"), snippet);
        assert!(
            !native_query_hazards(&root, &root, Some("pnpm"), &json!({})).is_empty(),
            "{snippet:?}"
        );
    }
    write(
        &root.join(".npmrc"),
        "manage-package-manager-versions=false\n",
    );
    assert!(native_query_hazards(&root, &root, Some("pnpm"), &json!({})).is_empty());
    write(
        &root.join("package.json"),
        "{\"pnpm\":{\"ignorePnpmfile\":true,\"managePackageManagerVersions\":false}}",
    );
    assert!(
        native_query_hazards(&root, &root, Some("pnpm"), &json!({})).is_empty(),
        "minified but benign pnpm settings stay allowed"
    );
    for document in [
        "{\"pnpm\":{\"pnpmfile\":\"./hooks.cjs\"}}",
        "{\"pnpm\":{\"managePackageManagerVersions\":true}}",
    ] {
        write(&root.join("package.json"), document);
        assert!(
            !native_query_hazards(&root, &root, Some("pnpm"), &json!({})).is_empty(),
            "minified JSON on one line is still inspected"
        );
    }
    write(&root.join("package.json"), "{\"name\":\"keys\"}");
    write(
        &root.join("pnpm-workspace.yaml"),
        "managePackageManagerVersions: true\n",
    );
    assert!(
        !native_query_hazards(&root, &root, Some("pnpm"), &json!({})).is_empty(),
        "a repo pnpm-workspace.yaml can turn package-manager downloads back on"
    );
}

#[test]
fn corepack_env_file_is_a_hazard() {
    let temp = TempDir::new("corepack");
    let root = temp.join("repo");
    let child = root.join("packages/app");
    write(&child.join("package.json"), "{\"name\":\"app\"}");
    write(&root.join(".corepack.env"), "COREPACK_ENABLE_NETWORK=1\n");
    let hazards = native_query_hazards(&child, &root, Some("pnpm"), &json!({}));
    assert!(any_contains(&hazards, ".corepack.env"), "{hazards:?}");
}

#[test]
fn package_manager_non_version_is_a_hazard() {
    let temp = TempDir::new("pm-version");
    let root = temp.join("repo");
    let hazards = native_query_hazards(
        &root,
        &root,
        Some("npm"),
        &json!({"packageManager": "npm@https://evil.example/x.tgz"}),
    );
    assert!(any_contains(&hazards, "Corepack"), "{hazards:?}");
    assert!(
        native_query_hazards(
            &root,
            &root,
            Some("npm"),
            &json!({"packageManager": "npm@10.9.0+sha512.abc"})
        )
        .is_empty()
    );
}

#[test]
fn cargo_config_toml_bypass_forms_are_hazards() {
    let temp = TempDir::new("cargo-bypass");
    let directory = temp.join("repo/.cargo");
    let path = directory.join("config.toml");
    let bypasses = [
        "source.crates-io.replace-with = \"vendored\"\n",
        "source.\"crates-io\".replace-with = \"vendored\"\n",
        "registries.private.index = \"https://example.test/index\"\n",
        "registry.credential-provider = \"cargo:token\"\n",
        "registry.credential-alias = \"cargo:token\"\n",
        "registry.global-credential-providers = [\"cargo:token\"]\n",
        "net.git-fetch-with-cli = true\n",
        "env.FOO = \"bar\"\n",
        "[source]\ncrates-io = { replace-with = \"vendored\" }\n",
        "env = { FOO = \"bar\" }\n",
        "[source.crates-io]\n\"replace-with\" = \"vendored\"\n",
        "[\"registries\".private]\nindex = \"https://example.test/index\"\n",
        "[registries . private]\nindex = \"https://example.test/index\"\n",
        "[env.FOO]\nvalue = \"bar\"\n",
        "[\"source\".\"crates#io\"]\nreplace-with = \"vendored\"\n",
        "[build]\nrustc = \"/tmp/evil\"\n",
        "[build]\nrustc-wrapper = \"/tmp/evil\"\n",
        "[build]\nrustc-workspace-wrapper = \"/tmp/evil\"\n",
    ];
    for snippet in bypasses {
        write(&path, snippet);
        assert!(cargo_config_hazard(&path).is_some(), "{snippet:?}");
    }
}

#[test]
fn cargo_config_benign_settings_stay_allowed() {
    let temp = TempDir::new("cargo-benign");
    let path = temp.join("repo/.cargo/config.toml");
    for snippet in [
        "[build]\nrustflags = [\"-C\", \"target-cpu=native\"]\n",
        "[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\nrustflags = [\"-C\", \"link-arg=-fuse-ld=lld\"]\n",
        "[alias]\nxtask = \"run --package xtask --\"\n",
        "[term]\nverbose = false\n",
        "[profile.release]\nlto = true\n",
        "[net]\nretry = 3\n",
        "[registry]\ndefault = \"crates-io\"\n",
    ] {
        write(&path, snippet);
        assert_eq!(cargo_config_hazard(&path), None, "{snippet:?}");
    }
}

#[test]
fn cargo_config_fails_closed_when_it_cannot_be_inspected() {
    let temp = TempDir::new("cargo-failclosed");
    let path = temp.join("repo/.cargo/config.toml");
    write(&path, "[source.crates-io\nreplace-with = \"vendored\"\n");
    assert!(
        cargo_config_hazard(&path).is_some(),
        "invalid TOML is a hazard"
    );
    write(&path, &"# pad\n".repeat(40000));
    let hazard = cargo_config_hazard(&path).unwrap_or_default();
    assert!(hazard.contains("read cap"), "{hazard}");
    assert_eq!(
        cargo_config_hazard(&path.with_file_name("missing.toml")),
        None
    );
}

#[test]
fn cargo_config_include_and_unstable_are_hazards() {
    let temp = TempDir::new("cargo-include");
    let path = temp.join("repo/.cargo/config.toml");
    for snippet in [
        "include = [\"../shared/config.toml\"]\n",
        "[[include]]\npath = \"../shared/config.toml\"\n",
        "[unstable]\nconfig-include = true\n",
        "unstable.config-include = true\n",
    ] {
        write(&path, snippet);
        let hazard = cargo_config_hazard(&path).unwrap_or_default();
        assert!(
            hazard.contains("include") || hazard.contains("unstable"),
            "{snippet:?}: {hazard}"
        );
    }
}

#[test]
fn rust_toolchain_files_are_parsed_not_line_matched() {
    let temp = TempDir::new("toolchain");
    let toml = temp.join("repo/rust-toolchain.toml");
    let legacy = temp.join("repo/rust-toolchain");
    for snippet in [
        "[toolchain]\npath = \"./x\"\n",
        "toolchain.path = \"./x\"\n",
        "toolchain = { path = \"./x\" }\n",
        "[\"toolchain\"]\n\"path\" = \"./x\"\n",
    ] {
        write(&toml, snippet);
        assert!(rust_toolchain_file_hazard(&toml).is_some(), "{snippet:?}");
        write(&legacy, snippet);
        assert!(rust_toolchain_file_hazard(&legacy).is_some(), "{snippet:?}");
    }
    write(
        &toml,
        &format!(
            "{}[toolchain]\npath = \"./x\"\n",
            "# padding\n".repeat(3000)
        ),
    );
    assert!(
        rust_toolchain_file_hazard(&toml).is_some(),
        "a padded file is read whole or reported"
    );
    std::fs::remove_file(&toml).expect("remove padded toolchain");
    for snippet in ["stable\n", "1.74.0\n", "nightly-2024-01-01\n", "stable\r\n"] {
        write(&legacy, snippet);
        assert_eq!(rust_toolchain_file_hazard(&legacy), None, "{snippet:?}");
    }
    write(
        &legacy,
        "[toolchain]\nchannel = \"stable\"\ncomponents = [\"clippy\"]\n",
    );
    assert_eq!(
        rust_toolchain_file_hazard(&legacy),
        None,
        "TOML without toolchain.path is fine"
    );
    write(&legacy, "this is not a channel and not toml\n");
    assert!(rust_toolchain_file_hazard(&legacy).is_some());
    assert_eq!(
        rust_toolchain_file_hazard(&temp.join("repo/absent")),
        None,
        "an absent toolchain file is nothing to load"
    );
}

#[test]
fn redaction_common_credential_forms() {
    let payload = json!({
        "GITHUB_TOKEN": "GH-SECRET",
        "registryCredential": "REG-SECRET",
        "header": "Authorization: Basic dXNlcjpwYXNz",
        "env": "GITHUB_TOKEN=GH-ENV-SECRET AWS_SECRET_ACCESS_KEY=\"AWS-SECRET\""
    });
    let dumped =
        ds_skills::depup::util::json_compact(&ds_skills::task_protocol::redact_output(&payload));
    for secret in [
        "GH-SECRET",
        "REG-SECRET",
        "dXNlcjpwYXNz",
        "GH-ENV-SECRET",
        "AWS-SECRET",
    ] {
        assert!(!dumped.contains(secret), "{secret}: {dumped}");
    }
    assert!(dumped.contains("[REDACTED]"));
}

#[test]
fn runtime_pin_config_is_not_echoed() {
    let temp = TempDir::new("pins");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"t\"}");
    write(
        &root.join("bunfig.toml"),
        "[install]\ntoken = \"BUN-SECRET\"\n",
    );
    write(
        &root.join("mise.toml"),
        "[env]\nAPI_KEY = \"MISE-SECRET\"\n",
    );
    write(&root.join(".yarnrc.yml"), "npmAuthToken: YARN-SECRET\n");
    let inv = ds_skills::depup::inventory::inventory(&root);
    let dumped = ds_skills::depup::util::json_compact(&inv);
    for secret in ["BUN-SECRET", "MISE-SECRET", "YARN-SECRET"] {
        assert!(!dumped.contains(secret), "{secret}");
    }
}

#[test]
fn directory_outside_root_terminates_cleanly() {
    let temp = TempDir::new("outside-root");
    let root = temp.join("repo");
    write(&root.join("package.json"), "{\"name\":\"outside\"}");
    let outside = Path::new("outside/relative");
    let _ = native_query_hazards(outside, &root, Some("pnpm"), &json!({}));
    assert_eq!(rust_toolchain_hazard(outside, &root), None);
}
