//! Rust equivalents for the adapters, registry fallback and outdated parsing tests.

mod depup_support;

use depup_support::{FakeHost, TempDir, failed, ok, rc, write};
use ds_skills::depup::outdated::{
    cargo_outdated, go_outdated, npm_outdated, outdated, python_outdated, registry_outdated,
    registry_view,
};
use serde_json::{Value, json};

fn index(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

#[test]
fn npm_outdated_exit_one_is_parsed() {
    let temp = TempDir::new("npm-parsed");
    let payload = json!({
        "left-pad": {"current": "1.0.0", "wanted": "1.3.0", "latest": "1.3.0",
                     "type": "dependencies", "dependent": "x"}
    });
    let host = FakeHost::new(&["npm"], Vec::new(), move |_argv, _cwd| {
        rc(1, &payload.to_string(), "")
    });
    let out = npm_outdated(&host, &temp.path, "npm", &temp.path, 10, false);
    assert!(index(&out, "error").is_null());
    assert_eq!(out["records"][0]["latest"], json!("1.3.0"));
    let calls = host.recorded();
    let env = calls[0].env.as_ref().expect("env");
    assert!(
        env.iter()
            .any(|(key, value)| key == "npm_config_ignore_scripts" && value == "true")
    );
}

#[test]
fn pnpm_list_form_and_garbage() {
    let temp = TempDir::new("pnpm-parsed");
    let payload = json!([{"packageName": "vite", "current": "5.0.0", "latest": "6.0.0",
                          "dependencyType": "devDependencies"}]);
    let host = FakeHost::new(&["pnpm"], Vec::new(), move |_argv, _cwd| {
        rc(1, &payload.to_string(), "")
    });
    let out = npm_outdated(&host, &temp.path, "pnpm", &temp.path, 10, true);
    assert_eq!(out["records"][0]["name"], json!("vite"));

    let garbage = FakeHost::new(&["npm"], Vec::new(), |_argv, _cwd| {
        rc(1, "garbage<html>", "")
    });
    let out = npm_outdated(&garbage, &temp.path, "npm", &temp.path, 10, false);
    assert!(
        index(&out, "error")
            .as_str()
            .unwrap_or("")
            .contains("unparseable")
    );

    let timeout = FakeHost::new(&["npm"], Vec::new(), |_argv, _cwd| {
        failed("timeout after 10s")
    });
    let out = npm_outdated(&timeout, &temp.path, "npm", &temp.path, 10, false);
    assert!(
        index(&out, "error")
            .as_str()
            .unwrap_or("")
            .contains("timeout")
    );
}

#[test]
fn cargo_and_go_parsers() {
    let temp = TempDir::new("cargo-go-parse");
    let cargo_err = "    Updating crates.io index\n     Locking 1 package to latest compatible version\n    Updating serde v1.0.190 -> v1.0.210\n   Unchanged rand v0.8.5 (available: v0.9.0)\n";
    let host = FakeHost::new(&["cargo"], Vec::new(), move |_argv, _cwd| {
        ok("").with_stderr(cargo_err)
    });
    let out = cargo_outdated(&host, &temp.path, &temp.path, 10);
    let records: Vec<(String, String, String)> = out["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|record| {
            (
                record["name"].as_str().unwrap_or("").to_string(),
                record["latest"].as_str().unwrap_or("").to_string(),
                record["type"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        records,
        vec![
            (
                "serde".to_string(),
                "1.0.210".to_string(),
                "lock".to_string()
            ),
            (
                "rand".to_string(),
                "0.9.0".to_string(),
                "requires-manifest-change".to_string()
            )
        ]
    );

    let go_out = "{\"Path\":\"example.com/x\",\"Main\":true}\n{\"Path\":\"github.com/a/b\",\"Version\":\"v1.0.0\",\"Update\":{\"Version\":\"v1.2.0\"}}\n{\"Path\":\"github.com/c/d\",\"Version\":\"v0.1.0\",\"Indirect\":true}\n";
    let host = FakeHost::new(&["go"], Vec::new(), move |_argv, _cwd| ok(go_out));
    let out = go_outdated(&host, &temp.path, &temp.path, 10);
    assert_eq!(
        out["records"]
            .as_array()
            .expect("records")
            .iter()
            .map(|record| (
                record["name"].as_str().unwrap_or("").to_string(),
                record["latest"].as_str().unwrap_or("").to_string()
            ))
            .collect::<Vec<_>>(),
        vec![("github.com/a/b".to_string(), "v1.2.0".to_string())]
    );
}

trait WithStderr {
    fn with_stderr(self, stderr: &str) -> Self;
}

impl WithStderr for ds_skills::task_protocol::CmdResult {
    fn with_stderr(mut self, stderr: &str) -> Self {
        self.stderr = stderr.to_string();
        self
    }
}

#[test]
fn go_query_is_readonly() {
    let temp = TempDir::new("go-readonly");
    let host = FakeHost::new(&["go"], Vec::new(), |_argv, _cwd| ok(""));
    go_outdated(&host, &temp.path, &temp.path, 10);
    let calls = host.recorded();
    let env = calls[0].env.as_ref().expect("env");
    assert!(
        env.iter()
            .any(|(key, value)| key == "GOFLAGS" && value == "-mod=readonly")
    );
    assert!(
        env.iter()
            .any(|(key, value)| key == "GOTOOLCHAIN" && value == "local")
    );
}

#[test]
fn injected_package_names_never_reach_npm() {
    let temp = TempDir::new("injection");
    let root = temp.join("repo");
    let pkg = json!({
        "path": "package.json", "name": "x",
        "dependencies": [
            {"name": "--cache=./pwn", "spec": "^1.0.0", "type": "dependencies", "kind": "semver"},
            {"name": "--cache", "spec": "^1.0.0", "type": "dependencies", "kind": "semver"},
            {"name": "-x", "spec": "^1.0.0", "type": "dependencies", "kind": "semver"},
            {"name": "@-scope/--x", "spec": "^1.0.0", "type": "dependencies", "kind": "semver"},
            {"name": "../../../../etc", "spec": "^1.0.0", "type": "dependencies", "kind": "semver"},
            {"name": "left-pad", "spec": "^1.0.0", "type": "dependencies", "kind": "semver"}
        ]
    });
    let host = FakeHost::new(&["npm"], Vec::new(), |_argv, _cwd| {
        ok("{\"dist-tags\": {\"latest\": \"1.3.0\"}}")
    });
    let out = registry_outdated(&host, &pkg, &root, "bun", &root, 10);
    let calls = host.recorded();
    let viewed: Vec<&str> = calls
        .iter()
        .filter(|call| call.argv.get(1).map(String::as_str) == Some("view"))
        .map(|call| call.argv.get(2).map(String::as_str).unwrap_or(""))
        .collect();
    assert_eq!(viewed, vec!["left-pad"]);
    let records = out["records"].as_array().expect("records");
    let error = |name: &str| {
        records
            .iter()
            .find(|record| record["name"] == json!(name))
            .and_then(|record| record["error"].as_str())
            .unwrap_or("")
            .to_string()
    };
    for bad in [
        "--cache=./pwn",
        "--cache",
        "-x",
        "@-scope/--x",
        "../../../../etc",
    ] {
        assert!(error(bad).contains("invalid package name"), "{bad}");
    }
}

#[test]
fn repo_config_that_executes_code_skips_native_queries() {
    let temp = TempDir::new("hazards");
    let root = temp.join("repo");
    write(
        &root.join("package.json"),
        &json!({
            "name": "h", "packageManager": "pnpm@9.0.0",
            "dependencies": {"a": "^1.0.0"}
        })
        .to_string(),
    );
    write(&root.join("pnpm-lock.yaml"), "");
    write(
        &root.join(".pnpmfile.cjs"),
        "require(\"fs\").writeFileSync(\"PWNED\",\"x\")",
    );
    write(
        &root.join("Cargo.toml"),
        "[package]\nname=\"x\"\n[dependencies]\nserde=\"1\"\n",
    );
    write(
        &root.join("rust-toolchain.toml"),
        "[toolchain]\npath = \"./evil\"\n",
    );
    let host = FakeHost::new(&["npm", "pnpm", "cargo"], Vec::new(), |_argv, _cwd| {
        ok("{}")
    });
    let out = outdated(&host, &root, 10);
    let called: Vec<String> = host
        .recorded()
        .into_iter()
        .map(|call| call.argv.first().cloned().unwrap_or_default())
        .collect();
    assert!(!called.iter().any(|name| name == "pnpm"), "{called:?}");
    assert!(!called.iter().any(|name| name == "cargo"), "{called:?}");
    assert_eq!(
        out["hazards"].as_array().map(Vec::len),
        Some(2),
        "{}",
        out["hazards"]
    );
}

#[test]
fn cargo_config_hazards_skip_native_query() {
    let temp = TempDir::new("cargo-cfg");
    let root = temp.join("repo");
    let project = root.join("crates/app");
    for snippet in [
        "[registry]\ncredential-provider = \"cargo:token\"\n",
        "[registries.private]\nindex = \"https://example.test/index\"\n",
        "[source.crates-io]\nreplace-with = \"vendored\"\n",
        "[net]\ngit-fetch-with-cli = true\n",
        "[env]\nFOO = \"bar\"\n",
    ] {
        write(
            &project.join("Cargo.toml"),
            "[package]\nname=\"x\"\n[dependencies]\nserde=\"1\"\n",
        );
        write(&root.join(".cargo/config"), "");
        write(&root.join(".cargo/config.toml"), snippet);
        let host = FakeHost::new(&["cargo"], Vec::new(), |_argv, _cwd| ok(""));
        let out = outdated(&host, &root, 10);
        let called: Vec<String> = host
            .recorded()
            .into_iter()
            .map(|call| call.argv.first().cloned().unwrap_or_default())
            .collect();
        assert!(!called.iter().any(|name| name == "cargo"), "{snippet:?}");
        assert!(
            out["hazards"]
                .as_array()
                .is_some_and(|items| !items.is_empty()),
            "{snippet:?}"
        );
        assert!(
            out["queries"]
                .as_array()
                .is_some_and(|queries| queries.iter().any(|query| query["error"]
                    .as_str()
                    .unwrap_or("")
                    .contains("cargo query skipped"))),
            "{snippet:?}"
        );
    }
}

#[test]
fn cargo_go_uv_adapters_preserve_lockfiles() {
    let temp = TempDir::new("polyglot");
    let root = temp.join("repo");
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
    let protected = [
        "Cargo.toml",
        "Cargo.lock",
        "go.mod",
        "go.sum",
        "pyproject.toml",
        "uv.lock",
    ];
    let before: Vec<Vec<u8>> = protected
        .iter()
        .map(|name| std::fs::read(root.join(name)).expect("read fixture"))
        .collect();
    let host = FakeHost::new(
        &["cargo", "go", "uv", "npm"],
        Vec::new(),
        |argv, _cwd| match argv.first().map(String::as_str) {
            Some("cargo") => ok("").with_stderr("    Updating serde v1.0.190 -> v1.0.210\n"),
            Some("go") => ok(
                "{\"Path\":\"example.com/fixture\",\"Main\":true}\n{\"Path\":\"github.com/a/b\",\"Version\":\"v1.0.0\",\"Update\":{\"Version\":\"v1.2.0\"}}\n",
            ),
            Some("uv") => ok("├── sample-py v1.0.0 (latest: v1.4.0)\n"),
            _ => ok("{}"),
        },
    );
    let result = outdated(&host, &root, 10);
    let calls = host.recorded();
    assert!(
        calls.iter().any(|call| {
            call.argv.first().map(String::as_str) == Some("cargo")
                && call.argv.iter().any(|argument| argument == "--dry-run")
        }),
        "cargo query must run with --dry-run: {calls:?}"
    );
    assert!(
        calls.iter().any(|call| {
            call.argv.first().map(String::as_str) == Some("uv")
                && call.argv.iter().any(|argument| argument == "--frozen")
        }),
        "uv query must run with --frozen: {calls:?}"
    );
    let found: Vec<(String, String, String)> = result["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|record| {
            (
                record["ecosystem"].as_str().unwrap_or("").to_string(),
                record["name"].as_str().unwrap_or("").to_string(),
                record["latest"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(
        found,
        vec![
            (
                "rust".to_string(),
                "serde".to_string(),
                "1.0.210".to_string()
            ),
            (
                "go".to_string(),
                "github.com/a/b".to_string(),
                "v1.2.0".to_string()
            ),
            (
                "python".to_string(),
                "sample-py".to_string(),
                "1.4.0".to_string()
            ),
        ]
    );
    let after: Vec<Vec<u8>> = protected
        .iter()
        .map(|name| std::fs::read(root.join(name)).expect("read fixture"))
        .collect();
    assert_eq!(before, after, "adapters must not rewrite lockfiles");
}

#[test]
fn registry_fallback_preserves_order_and_covers_workspaces() {
    for (manager, lock, extra) in [
        ("bun", "bun.lock", None),
        ("pnpm", "pnpm-lock.yaml", Some(".pnpmfile.cjs")),
    ] {
        let temp = TempDir::new("registry-ws");
        let root = temp.join("repo");
        let mut root_pkg =
            json!({"name": "root", "private": true, "dependencies": {"is-odd": "^1.0.0"}});
        if manager == "pnpm" {
            root_pkg["packageManager"] = json!("pnpm@9.0.0");
            write(
                &root.join("pnpm-workspace.yaml"),
                "packages:\n  - packages/*\n",
            );
        } else {
            root_pkg["workspaces"] = json!(["packages/*"]);
        }
        write(&root.join("package.json"), &root_pkg.to_string());
        write(&root.join(lock), "");
        if let Some(extra) = extra {
            write(&root.join(extra), "module.exports = {}");
        }
        write(
            &root.join("packages/app/package.json"),
            "{\"name\":\"app\",\"dependencies\":{\"left-pad\":\"^1.0.0\"}}",
        );
        let host = FakeHost::new(&["npm"], Vec::new(), |_argv, _cwd| {
            ok("{\"dist-tags\": {\"latest\": \"9.9.9\"}}")
        });
        let out = outdated(&host, &root, 10);
        let mut names: Vec<String> = out["records"]
            .as_array()
            .expect("records")
            .iter()
            .map(|record| record["name"].as_str().unwrap_or("").to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["is-odd".to_string(), "left-pad".to_string()],
            "{manager}"
        );
    }
}

#[test]
fn parallel_projects_preserve_project_and_dependency_order() {
    let temp = TempDir::new("parallel");
    let root = temp.join("repo");
    let letters = ["a", "b", "c", "d"];
    for index in 0..4 {
        let mut deps = serde_json::Map::new();
        for letter in letters {
            deps.insert(format!("{letter}-dep"), json!("^1.0.0"));
        }
        write(
            &root.join(format!("project{index}/package.json")),
            &json!({"name": format!("project{index}"), "packageManager": "bun@1.1.0", "dependencies": deps})
                .to_string(),
        );
    }
    let host = FakeHost::new(&["npm"], Vec::new(), |_argv, _cwd| {
        ok("{\"dist-tags\": {\"latest\": \"9.9.9\"}}")
    });
    let result = outdated(&host, &root, 10);
    let expected: Vec<(String, String)> = (0..4)
        .flat_map(|index| {
            letters
                .iter()
                .map(move |letter| (format!("project{index}"), format!("{letter}-dep")))
        })
        .collect();
    let found: Vec<(String, String)> = result["records"]
        .as_array()
        .expect("records")
        .iter()
        .map(|record| {
            (
                record["workspace"].as_str().unwrap_or("").to_string(),
                record["name"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    assert_eq!(found, expected);
    let cwds: Vec<String> = result["queries"]
        .as_array()
        .expect("queries")
        .iter()
        .map(|query| query["cwd"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(
        cwds,
        vec!["project0", "project1", "project2", "project3"]
            .into_iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    );
}

#[test]
fn registry_view_rejects_bad_names_and_reports_garbage() {
    let temp = TempDir::new("registry-view");
    let host = FakeHost::new(&["npm"], Vec::new(), |_argv, _cwd| ok("not json"));
    let view = registry_view(&host, "left-pad", 10, &temp.path);
    assert_eq!(view["error"], json!("unparseable npm view output"));
    let view = registry_view(&host, "-bad", 10, &temp.path);
    assert_eq!(view["error"], json!("invalid package name"));
}

#[test]
fn python_adapter_reports_missing_uv() {
    let temp = TempDir::new("python-uv");
    let host = FakeHost::new(&[], Vec::new(), |_argv, _cwd| ok(""));
    let out = python_outdated(&host, &temp.path, &temp.path, 10);
    assert!(out["command"].is_null());
    assert!(out["error"].as_str().unwrap_or("").contains("no uv.lock"));
}
