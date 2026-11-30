//! Constants mirrored from `depup.py`.

/// Journal schema version.
pub const SCHEMA_VERSION: i64 = 1;

/// Directories never walked during inventory.
pub const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    ".pnpm-store",
    "vendor",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".tox",
    ".next",
    ".svelte-kit",
    ".turbo",
    ".cache",
    "Pods",
    ".build",
    "bin",
    "obj",
    ".gradle",
    ".yarn",
    ".output",
    "coverage",
    ".wrangler",
    ".vercel",
    ".terraform",
    ".dependency-upgrade",
    ".ds-deps-upgrade",
    "DerivedData",
    ".dart_tool",
];

/// Stop after this many files during one inventory walk.
pub const MAX_WALK_FILES: usize = 200_000;

/// A repo config is read whole or reported, never truncated.
pub const CONFIG_READ_CAP: usize = 200_000;

/// Step statuses, in reporting order.
pub const STEP_STATUSES: &[&str] = &["pending", "running", "done", "failed", "skipped", "blocked"];

/// Report statuses.
pub const REPORT_STATUSES: &[&str] = &["PLAN", "PASS", "PARTIAL", "BLOCKED", "FAIL"];

/// Upgrade PASS needs these journal steps done.
pub const REQUIRED_PASS_STEPS: &[&str] = &["baseline", "verify", "review"];

/// Environment for every npm/pnpm query: no scripts, no self-download, no network.
pub const NPM_SAFE_ENV: &[(&str, &str)] = &[
    ("npm_config_ignore_scripts", "true"),
    ("npm_config_update_notifier", "false"),
    ("npm_config_fund", "false"),
    ("npm_config_audit", "false"),
    ("NO_UPDATE_NOTIFIER", "1"),
    ("npm_config_ignore_pnpmfile", "true"),
    ("pnpm_config_ignore_pnpmfile", "true"),
    ("npm_config_manage_package_manager_versions", "false"),
    ("pnpm_config_manage_package_manager_versions", "false"),
    ("COREPACK_ENABLE_NETWORK", "0"),
    ("CI", "1"),
];

/// JavaScript lockfiles and the manager each implies.
pub const JS_LOCKFILES: &[(&str, &str)] = &[
    ("package-lock.json", "npm"),
    ("npm-shrinkwrap.json", "npm"),
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
];

/// package.json dependency blocks, in reporting order.
pub const DEP_FIELDS: &[&str] = &[
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];

/// Lifecycle scripts that run on install.
pub const LIFECYCLE: &[&str] = &[
    "preinstall",
    "install",
    "postinstall",
    "prepare",
    "prepublish",
];

/// Ecosystem manifest/lockfile detection.
pub const ECOSYSTEM_FILES: &[(&str, &str, &str)] = &[
    ("Cargo.toml", "rust", "manifest"),
    ("Cargo.lock", "rust", "lockfile"),
    ("pyproject.toml", "python", "manifest"),
    ("uv.lock", "python", "lockfile"),
    ("poetry.lock", "python", "lockfile"),
    ("Pipfile", "python", "manifest"),
    ("Pipfile.lock", "python", "lockfile"),
    ("setup.py", "python", "manifest"),
    ("setup.cfg", "python", "manifest"),
    ("pdm.lock", "python", "lockfile"),
    ("go.mod", "go", "manifest"),
    ("go.sum", "go", "lockfile"),
    ("go.work", "go", "workspace"),
    ("pom.xml", "java-maven", "manifest"),
    ("build.gradle", "java-gradle", "manifest"),
    ("build.gradle.kts", "java-gradle", "manifest"),
    ("settings.gradle", "java-gradle", "workspace"),
    ("settings.gradle.kts", "java-gradle", "workspace"),
    ("libs.versions.toml", "java-gradle", "catalog"),
    ("gradle.lockfile", "java-gradle", "lockfile"),
    ("Gemfile", "ruby", "manifest"),
    ("Gemfile.lock", "ruby", "lockfile"),
    ("composer.json", "php", "manifest"),
    ("composer.lock", "php", "lockfile"),
    ("Directory.Packages.props", "dotnet", "manifest"),
    ("packages.lock.json", "dotnet", "lockfile"),
    ("global.json", "dotnet", "runtime-pin"),
    ("Package.swift", "swift", "manifest"),
    ("Package.resolved", "swift", "lockfile"),
    ("Podfile", "cocoapods", "manifest"),
    ("Podfile.lock", "cocoapods", "lockfile"),
    ("pubspec.yaml", "dart", "manifest"),
    ("pubspec.lock", "dart", "lockfile"),
    ("mix.exs", "elixir", "manifest"),
    ("mix.lock", "elixir", "lockfile"),
    ("deno.json", "deno", "manifest"),
    ("deno.jsonc", "deno", "manifest"),
    ("deno.lock", "deno", "lockfile"),
];

/// Runtime pin files reported by inventory.
pub const RUNTIME_PINS: &[&str] = &[
    ".nvmrc",
    ".node-version",
    ".tool-versions",
    ".python-version",
    "rust-toolchain",
    "rust-toolchain.toml",
    "mise.toml",
    ".mise.toml",
    ".ruby-version",
    ".java-version",
    ".go-version",
    ".bun-version",
    ".npmrc",
    ".yarnrc.yml",
    ".yarnrc",
    "bunfig.toml",
];

/// Pin files whose content is safe to echo (plain versions only).
pub const ECHO_SAFE_PINS: &[&str] = &[
    ".nvmrc",
    ".node-version",
    ".tool-versions",
    ".python-version",
    "rust-toolchain",
    "rust-toolchain.toml",
    ".ruby-version",
    ".java-version",
    ".go-version",
    ".bun-version",
];

/// Ecosystem support levels.
pub const SUPPORT: &[(&str, &str)] = &[
    ("javascript", "full"),
    ("rust", "adapter"),
    ("go", "adapter"),
    ("python", "adapter"),
    ("java-maven", "advisory"),
    ("java-gradle", "advisory"),
    ("ruby", "advisory"),
    ("php", "advisory"),
    ("dotnet", "advisory"),
    ("swift", "advisory"),
    ("cocoapods", "advisory"),
    ("dart", "advisory"),
    ("elixir", "advisory"),
    ("deno", "advisory"),
];

/// Local config files never copied into the owned worktree.
pub const LOCAL_CONFIG_NAMES: &[&str] = &[
    ".env",
    ".env.local",
    ".env.development",
    ".env.development.local",
    ".env.test",
    ".env.test.local",
    ".dev.vars",
    ".npmrc",
    ".yarnrc.yml",
    "local.properties",
];

/// Tool names probed by `capabilities`, in order.
pub const CAPABILITY_TOOLS: &[&str] = &[
    "git", "node", "npm", "pnpm", "yarn", "bun", "deno", "cargo", "rustc", "go", "uv", "python3",
    "pip3", "poetry", "mvn", "gradle", "ruby", "bundle", "composer", "php", "dotnet", "swift",
];
