//! Composite conductor helpers: `verify`, `gate-prep` and `cleanup`.
//!
//! Each command chains the existing crate primitives into one fail-closed call
//! so a conductor cannot skip a stage: direct child execution with a streamed
//! log, the packet/preflight/dispatch chain, and safe Step 9 cleanup.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::task_protocol::realpath;

fn take_value(
    argv: &[String],
    index: &mut usize,
    name: &str,
    inline: &Option<String>,
) -> Result<String, String> {
    if let Some(value) = inline {
        if value.is_empty() {
            return Err(format!("{name} must not be empty"));
        }
        return Ok(value.clone());
    }
    let Some(value) = argv.get(*index + 1) else {
        return Err(format!("{name} needs a value"));
    };
    if value.is_empty() {
        return Err(format!("{name} must not be empty"));
    }
    *index += 1;
    Ok(value.clone())
}

fn store_once(slot: &mut Option<String>, name: &str, value: String) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate {name}"));
    }
    *slot = Some(value);
    Ok(())
}

fn split_flag(argument: &str) -> (String, Option<String>) {
    match argument.split_once('=') {
        Some((name, value)) => (name.to_string(), Some(value.to_string())),
        None => (argument.to_string(), None),
    }
}

// ---------------------------------------------------------------------------
// verify
// ---------------------------------------------------------------------------

fn verify_usage() {
    println!(
        "usage: ds-skills verify --evid <EVID> --step <NAME> [--tail <N>] -- <CMD...>\n\
         Runs CMD directly without a shell, streams stdout+stderr to EVID/verify-<NAME>.log,\n\
         prints the exit code with a compact tail/error summary, and returns the child code."
    );
}

pub fn verify_cli(argv: &[String]) -> u8 {
    let separator = argv.iter().position(|argument| argument == "--");
    let flag_slice = match separator {
        Some(position) => &argv[..position],
        None => argv,
    };
    if flag_slice
        .iter()
        .any(|flag| flag == "--help" || flag == "-h")
    {
        verify_usage();
        return 0;
    }
    let Some(separator) = separator else {
        eprintln!("verify: missing -- before the command");
        return 2;
    };
    let flags = &argv[..separator];
    let command = &argv[separator + 1..];
    if command.is_empty() {
        eprintln!("verify: a command is required after --");
        return 2;
    }
    let mut evid: Option<String> = None;
    let mut step: Option<String> = None;
    let mut tail: Option<usize> = None;
    let mut index = 0usize;
    while index < flags.len() {
        let argument = flags[index].clone();
        let (name, inline) = split_flag(&argument);
        match name.as_str() {
            "--evid" => {
                let value = match take_value(flags, &mut index, &name, &inline) {
                    Ok(value) => value,
                    Err(problem) => {
                        eprintln!("verify: {problem}");
                        return 2;
                    }
                };
                if let Err(problem) = store_once(&mut evid, &name, value) {
                    eprintln!("verify: {problem}");
                    return 2;
                }
            }
            "--step" => {
                let value = match take_value(flags, &mut index, &name, &inline) {
                    Ok(value) => value,
                    Err(problem) => {
                        eprintln!("verify: {problem}");
                        return 2;
                    }
                };
                if let Err(problem) = store_once(&mut step, &name, value) {
                    eprintln!("verify: {problem}");
                    return 2;
                }
            }
            "--tail" => {
                if tail.is_some() {
                    eprintln!("verify: duplicate --tail");
                    return 2;
                }
                let value = match take_value(flags, &mut index, &name, &inline) {
                    Ok(value) => value,
                    Err(problem) => {
                        eprintln!("verify: {problem}");
                        return 2;
                    }
                };
                match value.parse::<usize>() {
                    Ok(number) if number <= 500 => tail = Some(number),
                    _ => {
                        eprintln!("verify: --tail must be an integer from 0 to 500");
                        return 2;
                    }
                }
            }
            other => {
                eprintln!("verify: unrecognized argument: {other}");
                return 2;
            }
        }
        index += 1;
    }
    let Some(evid_raw) = evid else {
        eprintln!("verify: --evid is required");
        return 2;
    };
    let Some(step) = step else {
        eprintln!("verify: --step is required");
        return 2;
    };
    if step == "." || step == ".." {
        eprintln!("verify: --step must not be . or ..");
        return 2;
    }
    if step.is_empty()
        || !step
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        eprintln!("verify: --step must match [A-Za-z0-9._-]+");
        return 2;
    }
    let evid_path = PathBuf::from(&evid_raw);
    if !evid_path.is_dir() {
        eprintln!("verify: --evid must name an existing directory");
        return 2;
    }
    let log_path = evid_path.join(format!("verify-{step}.log"));
    if let Ok(meta) = fs::symlink_metadata(&log_path) {
        let kind = meta.file_type();
        if kind.is_symlink() || !kind.is_file() {
            eprintln!(
                "verify: log target {} is a symlink or not a regular file",
                log_path.display()
            );
            return 2;
        }
    }
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (temp_path, file) = loop {
        let name = format!(
            ".verify-{step}.{}.{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let path = evid_path.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                eprintln!("verify: cannot create temp log: {error}");
                return 2;
            }
        }
    };
    let error_file = match file.try_clone() {
        Ok(handle) => handle,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            eprintln!("verify: cannot clone temp log: {error}");
            return 2;
        }
    };
    let mut child = match Command::new(&command[0])
        .args(&command[1..])
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(error_file))
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return match error.kind() {
                std::io::ErrorKind::NotFound => {
                    eprintln!("verify: command not found: {}", command[0]);
                    127
                }
                std::io::ErrorKind::PermissionDenied => {
                    eprintln!("verify: permission denied: {}", command[0]);
                    126
                }
                _ => {
                    eprintln!("verify: cannot spawn {}: {error}", command[0]);
                    2
                }
            };
        }
    };
    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            eprintln!("verify: wait failed: {error}");
            return 2;
        }
    };
    if let Ok(meta) = fs::symlink_metadata(&log_path) {
        let kind = meta.file_type();
        if kind.is_symlink() || !kind.is_file() {
            let _ = fs::remove_file(&temp_path);
            eprintln!(
                "verify: log target {} was tampered with",
                log_path.display()
            );
            return 2;
        }
    }
    if let Err(error) = fs::rename(&temp_path, &log_path) {
        let _ = fs::remove_file(&temp_path);
        eprintln!("verify: cannot write {}: {error}", log_path.display());
        return 2;
    }
    let exit_code: i32 = match status.code() {
        Some(code) => code,
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                128 + status.signal().unwrap_or(0)
            }
            #[cfg(not(unix))]
            {
                1
            }
        }
    };
    let mut total_bytes = 0usize;
    let mut newlines = 0usize;
    let mut last_byte = 0u8;
    let mut window: Vec<u8> = Vec::new();
    if let Ok(mut log) = fs::File::open(&log_path) {
        let mut buffer = [0u8; 65536];
        loop {
            match log.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => {
                    total_bytes += count;
                    let chunk = &buffer[..count];
                    newlines += chunk.iter().filter(|byte| **byte == b'\n').count();
                    last_byte = chunk[count - 1];
                    window.extend_from_slice(chunk);
                    if window.len() > 65536 {
                        let excess = window.len() - 65536;
                        window.drain(..excess);
                    }
                }
                Err(_) => break,
            }
        }
    }
    let line_count = if total_bytes == 0 {
        0
    } else if last_byte == b'\n' {
        newlines
    } else {
        newlines + 1
    };
    println!(
        "verify {step}: exit {exit_code} ({line_count} lines, {total_bytes} bytes) log={}",
        log_path.display()
    );
    let window_text = String::from_utf8_lossy(&window);
    let lines: Vec<&str> = window_text.lines().collect();
    if exit_code != 0 {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut printed = 0usize;
        for line in &lines {
            let lower = line.to_ascii_lowercase();
            if !(lower.contains("error") || lower.contains("fail") || lower.contains("panic")) {
                continue;
            }
            let candidate = line.trim_end().to_string();
            if candidate.is_empty() || !seen.insert(candidate.clone()) {
                continue;
            }
            println!("{candidate}");
            printed += 1;
            if printed >= 10 {
                break;
            }
        }
    }
    let tail_lines = tail.unwrap_or(if exit_code == 0 { 5 } else { 20 });
    let start = lines.len().saturating_sub(tail_lines);
    for line in &lines[start..] {
        println!("{line}");
    }
    u8::try_from(exit_code).unwrap_or(1)
}

// ---------------------------------------------------------------------------
// gate-prep
// ---------------------------------------------------------------------------

pub fn gate_prep_cli(argv: &[String]) -> u8 {
    macro_rules! fail {
        ($($arg:tt)*) => {{
            eprintln!("gate-prep: {}", format!($($arg)*));
            return 2;
        }};
    }
    let mut skill_dir: Option<String> = None;
    let mut evid: Option<String> = None;
    let mut gate: Option<String> = None;
    let mut tier: Option<String> = None;
    let mut high_effort: Option<String> = None;
    let mut base: Option<String> = None;
    let mut diff: Option<String> = None;
    let mut delta_from: Option<String> = None;
    let mut parent_instance: Option<String> = None;
    let mut slot: Option<String> = None;
    let mut caps_file: Option<String> = None;
    let mut ui = false;
    let mut delta = false;
    let mut index = 0usize;
    while index < argv.len() {
        let argument = argv[index].clone();
        if !argument.starts_with('-') {
            if gate.is_none() {
                gate = Some(argument);
            } else if tier.is_none() {
                tier = Some(argument);
            } else {
                fail!("unrecognized argument: {argument}");
            }
            index += 1;
            continue;
        }
        let (name, inline) = split_flag(&argument);
        match name.as_str() {
            "--ui" => {
                if inline.is_some() {
                    fail!("--ui does not take a value");
                }
                if ui {
                    fail!("duplicate --ui");
                }
                ui = true;
            }
            "--delta" => {
                if inline.is_some() {
                    fail!("--delta does not take a value");
                }
                if delta {
                    fail!("duplicate --delta");
                }
                delta = true;
            }
            "--skill-dir" | "--evid" | "--high-effort" | "--base" | "--diff" | "--delta-from"
            | "--parent-instance" | "--slot" | "--caps-file" => {
                let value = match take_value(argv, &mut index, &name, &inline) {
                    Ok(value) => value,
                    Err(problem) => fail!("{problem}"),
                };
                let slot_ref = match name.as_str() {
                    "--skill-dir" => &mut skill_dir,
                    "--evid" => &mut evid,
                    "--high-effort" => &mut high_effort,
                    "--base" => &mut base,
                    "--diff" => &mut diff,
                    "--delta-from" => &mut delta_from,
                    "--parent-instance" => &mut parent_instance,
                    "--slot" => &mut slot,
                    _ => &mut caps_file,
                };
                if let Err(problem) = store_once(slot_ref, &name, value) {
                    fail!("{problem}");
                }
            }
            other => fail!("unrecognized argument: {other}"),
        }
        index += 1;
    }
    let Some(skill_raw) = skill_dir else {
        fail!("--skill-dir is required");
    };
    let Some(evid_raw) = evid else {
        fail!("--evid is required");
    };
    let Some(gate_raw) = gate else {
        fail!("gate is required");
    };
    let Some(tier_raw) = tier else {
        fail!("tier is required");
    };
    let skill_path = PathBuf::from(&skill_raw);
    if !skill_path.is_dir() {
        fail!("--skill-dir must name an existing directory");
    }
    let evid_path = PathBuf::from(&evid_raw);
    if !evid_path.is_dir() {
        fail!("--evid must name an existing directory");
    }
    if !matches!(gate_raw.as_str(), "plan" | "review" | "security" | "epoch") {
        fail!("bad gate: {gate_raw}");
    }
    if !matches!(tier_raw.as_str(), "low" | "medium" | "high") {
        fail!("bad tier: {tier_raw}");
    }
    if ui && !matches!(gate_raw.as_str(), "plan" | "review") {
        fail!("--ui is valid on plan and review only");
    }
    if gate_raw == "security" && tier_raw != "high" {
        fail!("security gate requires tier high");
    }
    if (gate_raw == "security" || gate_raw == "epoch") && tier_raw == "low" {
        fail!("low tier is not valid with {gate_raw}");
    }
    if delta && delta_from.is_some() {
        fail!("--delta and --delta-from are mutually exclusive");
    }
    if (delta || delta_from.is_some()) && !matches!(gate_raw.as_str(), "review" | "security") {
        fail!("--delta and --delta-from are valid on review and security only");
    }
    if (delta || delta_from.is_some()) && diff.is_some() {
        fail!("--delta requires git mode; no --diff");
    }
    if matches!(gate_raw.as_str(), "plan" | "epoch") && (diff.is_some() || base.is_some()) {
        fail!("{gate_raw} reads facts/epoch; no --diff or --base");
    }
    let slot_number = match &slot {
        Some(raw) => match raw.parse::<usize>() {
            Ok(value) => Some(value),
            Err(_) => fail!("invalid --slot: {raw}"),
        },
        None => None,
    };
    let in_git = Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .output()
        .is_ok_and(|output| output.status.success());
    if in_git && (matches!(gate_raw.as_str(), "plan" | "epoch") || diff.is_none()) {
        match Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=all"])
            .output()
        {
            Ok(output) if output.status.success() => {
                if !String::from_utf8_lossy(&output.stdout).trim().is_empty() {
                    fail!("worktree is dirty or has untracked files");
                }
            }
            _ => fail!("cannot check git status"),
        }
    }
    let mut build_args: Vec<String> = vec![
        "build-packet".into(),
        "--evid".into(),
        evid_raw.clone(),
        gate_raw.clone(),
        tier_raw.clone(),
    ];
    if let Some(value) = &high_effort {
        build_args.extend(["--high-effort".into(), value.clone()]);
    }
    if ui {
        build_args.push("--ui".into());
    }
    if let Some(value) = &base {
        build_args.extend(["--base".into(), value.clone()]);
    }
    if let Some(value) = &diff {
        build_args.extend(["--diff".into(), value.clone()]);
    }
    if delta {
        build_args.push("--delta".into());
    }
    if let Some(value) = &delta_from {
        build_args.extend(["--delta-from".into(), value.clone()]);
    }
    let build_code = crate::gate::cli(&skill_path, &build_args);
    if build_code != 0 {
        return build_code;
    }
    let gate_sh = skill_path.join("scripts/gate.sh");
    if !fs::symlink_metadata(&gate_sh).is_ok_and(|meta| meta.file_type().is_file()) {
        fail!("{} is not a regular file", gate_sh.display());
    }
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(_) => match std::env::var_os("DS_SKILLS_BIN") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => fail!("cannot resolve the ds-skills binary"),
        },
    };
    let mut preflight = Command::new("bash");
    preflight
        .arg(&gate_sh)
        .arg(&gate_raw)
        .arg(&tier_raw)
        .arg("--preflight");
    if let Some(value) = &high_effort {
        preflight.arg("--high-effort").arg(value);
    }
    if ui {
        preflight.arg("--ui");
    }
    if let Some(value) = &base {
        preflight.arg("--base").arg(value);
    }
    if let Some(value) = &diff {
        preflight.arg("--diff").arg(value);
    }
    preflight
        .env("EVID", &evid_raw)
        .env("SKILL", &skill_path)
        .env("DS_SKILLS_BIN", &executable);
    let preflight_output = match preflight.output() {
        Ok(output) => output,
        Err(error) => fail!("cannot run gate.sh --preflight: {error}"),
    };
    if !preflight_output.status.success() {
        let stderr = String::from_utf8_lossy(&preflight_output.stderr);
        if !stderr.is_empty() {
            eprint!("{stderr}");
            if !stderr.ends_with('\n') {
                eprintln!();
            }
        }
        return preflight_output
            .status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(2);
    }
    let mut dispatch_args: Vec<String> = vec![
        "dispatch-args".into(),
        "--evid".into(),
        evid_raw.clone(),
        "--gate".into(),
        gate_raw.clone(),
        "--tier".into(),
        tier_raw.clone(),
    ];
    if let Some(value) = &high_effort {
        dispatch_args.extend(["--high-effort".into(), value.clone()]);
    }
    if ui {
        dispatch_args.push("--ui".into());
    }
    if let Some(value) = &parent_instance {
        dispatch_args.extend(["--parent-instance".into(), value.clone()]);
    }
    if let Some(value) = slot_number {
        dispatch_args.extend(["--slot".into(), value.to_string()]);
    }
    if let Some(value) = &caps_file {
        dispatch_args.extend(["--caps-file".into(), value.clone()]);
    }
    crate::gate::cli(&skill_path, &dispatch_args)
}

// ---------------------------------------------------------------------------
// cleanup
// ---------------------------------------------------------------------------

fn path_within_or_equal(root: &Path, path: &Path) -> bool {
    if path == root {
        return true;
    }
    let mut prefix = root.as_os_str().as_encoded_bytes().to_vec();
    prefix.push(b'/');
    path.as_os_str().as_encoded_bytes().starts_with(&prefix)
}

fn sensitive_ignored(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name == ".env" || (name.starts_with(".env.") && name != ".env.example") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".jks",
        ".keystore",
        ".sqlite",
        ".sqlite3",
        ".db",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

fn allowed_cache_ignored(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name == ".DS_Store" || name.ends_with(".pyc") {
        return true;
    }
    if path == "graft/.cache"
        || path.starts_with("graft/.cache/")
        || path.contains("/graft/.cache/")
    {
        return true;
    }
    let dirs = [
        "node_modules",
        "target",
        ".venv",
        "__pycache__",
        ".pytest_cache",
        ".turbo",
        ".next",
        ".svelte-kit",
        ".cache",
        "dist",
        "build",
        ".gradle",
    ];
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() < 2 {
        return false;
    }
    segments[..segments.len() - 1]
        .iter()
        .any(|segment| dirs.contains(segment))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Proof {
    Ancestor,
    Cherry,
}

fn merge_proof(main_root: &Path, remote_base: &str, sha: &str) -> Option<Proof> {
    let ancestor = Command::new("git")
        .arg("-C")
        .arg(main_root)
        .args(["merge-base", "--is-ancestor", sha, remote_base])
        .output();
    if ancestor.is_ok_and(|output| output.status.success()) {
        return Some(Proof::Ancestor);
    }
    let cherry = Command::new("git")
        .arg("-C")
        .arg(main_root)
        .args(["cherry", remote_base, sha])
        .output()
        .ok()?;
    if !cherry.status.success() {
        return None;
    }
    let has_plus = String::from_utf8_lossy(&cherry.stdout)
        .lines()
        .any(|line| line.starts_with('+'));
    if has_plus {
        return None;
    }
    let merges = Command::new("git")
        .arg("-C")
        .arg(main_root)
        .args([
            "log",
            "--merges",
            "--cc",
            "--format=",
            "-p",
            &format!("{remote_base}..{sha}"),
            "--",
        ])
        .output()
        .ok()?;
    if merges.status.success() && merges.stdout.is_empty() {
        Some(Proof::Cherry)
    } else {
        None
    }
}

fn git_cwd(args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

pub fn cleanup_cli(argv: &[String]) -> u8 {
    macro_rules! fail {
        ($code:expr, $($arg:tt)*) => {{
            eprintln!("cleanup: {}", format!($($arg)*));
            return $code;
        }};
    }
    let mut worktree: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut base: Option<String> = None;
    let mut index = 0usize;
    while index < argv.len() {
        let argument = argv[index].clone();
        let (name, inline) = split_flag(&argument);
        let slot = match name.as_str() {
            "--worktree" => &mut worktree,
            "--branch" => &mut branch,
            "--base" => &mut base,
            other => fail!(2, "unrecognized argument: {other}"),
        };
        let value = match take_value(argv, &mut index, &name, &inline) {
            Ok(value) => value,
            Err(problem) => fail!(2, "{problem}"),
        };
        if let Err(problem) = store_once(slot, &name, value) {
            fail!(2, "{problem}");
        }
        index += 1;
    }
    let Some(worktree_raw) = worktree else {
        fail!(2, "--worktree is required");
    };
    let Some(branch_raw) = branch else {
        fail!(2, "--branch is required");
    };
    if branch_raw.starts_with('-') {
        fail!(2, "--branch must not start with -");
    }
    let ref_check = Command::new("git")
        .args(["check-ref-format", "--branch", &branch_raw])
        .output();
    if !ref_check.is_ok_and(|output| output.status.success()) {
        fail!(2, "invalid branch name: {branch_raw}");
    }
    let cwd = match std::env::current_dir() {
        Ok(path) => path,
        Err(error) => fail!(2, "cannot read current directory: {error}"),
    };
    let top = match git_cwd(&["rev-parse", "--path-format=absolute", "--show-toplevel"]) {
        Ok(value) if !value.is_empty() => value,
        _ => fail!(2, "not inside a git repository"),
    };
    let git_dir = match git_cwd(&["rev-parse", "--path-format=absolute", "--git-dir"]) {
        Ok(value) if !value.is_empty() => value,
        _ => fail!(2, "cannot resolve the git dir"),
    };
    let common_dir = match git_cwd(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) {
        Ok(value) if !value.is_empty() => value,
        _ => fail!(2, "cannot resolve the git common dir"),
    };
    let cwd_real = realpath(&cwd);
    let repo_real = realpath(Path::new(&top));
    let git_dir_real = realpath(Path::new(&git_dir));
    let common_real = realpath(Path::new(&common_dir));
    let main_root = if git_dir_real == common_real {
        repo_real.clone()
    } else {
        common_real
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| repo_real.clone())
    };
    let wt_real = realpath(Path::new(&worktree_raw));
    let home_raw = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let home_real = realpath(&home_raw);
    if path_within_or_equal(&wt_real, &cwd_real) {
        fail!(2, "current directory is the worktree or inside it");
    }
    if wt_real == main_root || wt_real == repo_real {
        fail!(2, "the target is the main checkout");
    }
    if path_within_or_equal(&wt_real, &home_real) {
        fail!(2, "the target is HOME or an ancestor of HOME");
    }
    let (default_name, remote_base) = match &base {
        Some(raw) => {
            let name = raw.strip_prefix("origin/").unwrap_or(raw);
            if name.is_empty()
                || name.starts_with('-')
                || name.contains("..")
                || name.contains("//")
                || name.ends_with('/')
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
            {
                fail!(2, "invalid --base: {raw}");
            }
            (name.to_string(), format!("origin/{name}"))
        }
        None => {
            let detected = Command::new("git")
                .arg("-C")
                .arg(&main_root)
                .args(["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"])
                .output();
            let remote = detected
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                .filter(|value| value.starts_with("origin/") && value.len() > "origin/".len())
                .unwrap_or_else(|| "origin/main".to_string());
            let name = remote.strip_prefix("origin/").unwrap_or("main").to_string();
            (name, remote)
        }
    };
    if branch_raw == default_name {
        fail!(2, "refusing to clean the default branch {default_name}");
    }
    let fetch = Command::new("git")
        .arg("-C")
        .arg(&main_root)
        .args(["fetch", "--prune"])
        .output();
    if !fetch.is_ok_and(|output| output.status.success()) {
        fail!(1, "git fetch --prune failed");
    }
    let remote_commit = Command::new("git")
        .arg("-C")
        .arg(&main_root)
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{remote_base}^{{commit}}"),
        ])
        .output();
    if !remote_commit.is_ok_and(|output| output.status.success()) {
        fail!(1, "{remote_base} does not resolve to a commit");
    }
    let list_output = Command::new("git")
        .arg("-C")
        .arg(&main_root)
        .args(["worktree", "list", "--porcelain"])
        .output();
    let list_text = match list_output {
        Ok(output) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
        _ => fail!(1, "cannot list registered worktrees"),
    };
    let mut registered_path: Option<String> = None;
    for line in list_text.lines() {
        if let Some(path) = line.strip_prefix("worktree ")
            && realpath(Path::new(path)) == wt_real
        {
            registered_path = Some(path.to_string());
        }
    }
    let registered = registered_path.is_some();
    let disk_exists = fs::symlink_metadata(Path::new(&worktree_raw)).is_ok()
        || fs::symlink_metadata(&wt_real).is_ok();
    let mut wt_sha: Option<String> = None;
    if disk_exists {
        let wt_git = Path::new(&worktree_raw);
        let common = Command::new("git")
            .arg("-C")
            .arg(wt_git)
            .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .output();
        let common_value = match common {
            Ok(output) if output.status.success() => {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            }
            _ => fail!(2, "target worktree is not a git worktree"),
        };
        if realpath(Path::new(&common_value)) != common_real {
            fail!(2, "target worktree belongs to a different repository");
        }
        let status = Command::new("git")
            .arg("-C")
            .arg(wt_git)
            .args(["status", "--porcelain", "--untracked-files=all"])
            .output();
        match status {
            Ok(output) if output.status.success() => {
                if !String::from_utf8_lossy(&output.stdout).trim().is_empty() {
                    fail!(1, "worktree has uncommitted or untracked files");
                }
            }
            _ => fail!(1, "cannot check worktree status"),
        }
        let symbolic = Command::new("git")
            .arg("-C")
            .arg(wt_git)
            .args(["symbolic-ref", "-q", "--short", "HEAD"])
            .output();
        if let Ok(output) = symbolic
            && output.status.success()
        {
            let current = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !current.is_empty() && current != branch_raw {
                fail!(1, "worktree is on branch {current}, not {branch_raw}");
            }
        }
        match crate::implement::live_worktree_pids(&wt_real) {
            Ok(pids) if pids.is_empty() => {}
            Ok(pids) => {
                let list: Vec<String> = pids.into_iter().collect();
                fail!(1, "live processes inside the worktree: {}", list.join(","));
            }
            Err(problem) => fail!(1, "cannot confirm the worktree is clear: {problem}"),
        }
        let ignored = Command::new("git")
            .arg("-C")
            .arg(wt_git)
            .args([
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ])
            .output();
        let ignored_bytes = match ignored {
            Ok(output) if output.status.success() => output.stdout,
            _ => fail!(1, "cannot list ignored files"),
        };
        for raw in ignored_bytes.split(|byte| *byte == 0) {
            if raw.is_empty() {
                continue;
            }
            let path = String::from_utf8_lossy(raw).into_owned();
            if sensitive_ignored(&path) || !allowed_cache_ignored(&path) {
                fail!(1, "ignored non-cache or sensitive file in worktree: {path}");
            }
        }
        let head = Command::new("git")
            .arg("-C")
            .arg(wt_git)
            .args(["rev-parse", "HEAD"])
            .output();
        let sha = match head {
            Ok(output) if output.status.success() => {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            }
            _ => fail!(1, "cannot resolve the worktree HEAD"),
        };
        if merge_proof(&main_root, &remote_base, &sha).is_none() {
            fail!(1, "worktree HEAD {sha} has unmerged work");
        }
        wt_sha = Some(sha);
    } else if !registered {
        // Already absent: counted as removed below.
    }
    let branch_ref = format!("refs/heads/{branch_raw}");
    let branch_lookup = Command::new("git")
        .arg("-C")
        .arg(&main_root)
        .args(["rev-parse", "--verify", "--quiet", &branch_ref])
        .output();
    let branch_sha = match branch_lookup {
        Ok(output) if output.status.success() => {
            let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if value.is_empty() { None } else { Some(value) }
        }
        _ => None,
    };
    let mut branch_proof: Option<Proof> = None;
    if let Some(sha) = &branch_sha {
        match merge_proof(&main_root, &remote_base, sha) {
            Some(proof) => branch_proof = Some(proof),
            None => fail!(1, "branch {branch_raw} at {sha} has unmerged work"),
        }
    }
    if disk_exists {
        let wt_git = Path::new(&worktree_raw);
        let head_now = Command::new("git")
            .arg("-C")
            .arg(wt_git)
            .args(["rev-parse", "HEAD"])
            .output();
        let current = match head_now {
            Ok(output) if output.status.success() => {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            }
            _ => fail!(1, "cannot re-verify the worktree HEAD"),
        };
        if Some(current) != wt_sha {
            fail!(1, "worktree HEAD drifted before removal");
        }
        let remove_arg = registered_path
            .clone()
            .unwrap_or_else(|| worktree_raw.clone());
        let remove = Command::new("git")
            .arg("-C")
            .arg(&main_root)
            .args(["worktree", "remove", &remove_arg])
            .output();
        if !remove.is_ok_and(|output| output.status.success()) {
            fail!(1, "git worktree remove failed");
        }
        let prune = Command::new("git")
            .arg("-C")
            .arg(&main_root)
            .args(["worktree", "prune"])
            .output();
        if !prune.is_ok_and(|output| output.status.success()) {
            fail!(1, "git worktree prune failed");
        }
        println!("cleaned worktree {worktree_raw}");
    } else {
        let prune = Command::new("git")
            .arg("-C")
            .arg(&main_root)
            .args(["worktree", "prune"])
            .output();
        if !prune.is_ok_and(|output| output.status.success()) {
            fail!(1, "git worktree prune failed");
        }
        println!("skip worktree (already removed)");
    }
    if let Some(sha) = &branch_sha {
        let live = Command::new("git")
            .arg("-C")
            .arg(&main_root)
            .args(["rev-parse", "--verify", &branch_ref])
            .output();
        let live_sha = match live {
            Ok(output) if output.status.success() => {
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            }
            _ => fail!(1, "cannot re-verify branch {branch_raw}"),
        };
        if &live_sha != sha {
            fail!(1, "branch {branch_raw} drifted before deletion");
        }
        let delete = Command::new("git")
            .arg("-C")
            .arg(&main_root)
            .args(["branch", "-d", &branch_raw])
            .output();
        if !delete.is_ok_and(|output| output.status.success()) {
            if branch_proof != Some(Proof::Cherry) {
                fail!(1, "git branch -d refused {branch_raw}");
            }
            let live_again = Command::new("git")
                .arg("-C")
                .arg(&main_root)
                .args(["rev-parse", "--verify", &branch_ref])
                .output();
            let live_now = match live_again {
                Ok(output) if output.status.success() => {
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                }
                _ => fail!(1, "cannot re-verify branch {branch_raw} after refusal"),
            };
            if &live_now != sha {
                fail!(1, "branch {branch_raw} drifted before forced deletion");
            }
            let force = Command::new("git")
                .arg("-C")
                .arg(&main_root)
                .args(["branch", "-D", &branch_raw])
                .output();
            if !force.is_ok_and(|output| output.status.success()) {
                fail!(1, "git branch -D refused {branch_raw}");
            }
        }
        println!("cleaned branch {branch_raw}");
    } else {
        println!("skip branch (already deleted)");
    }
    0
}
