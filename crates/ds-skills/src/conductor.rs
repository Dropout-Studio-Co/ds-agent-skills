//! Composite conductor helpers: `verify`, `gate-prep` and `cleanup`.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::task_protocol::realpath;

type Fail = (u8, String);

macro_rules! guard {
    ($cond:expr, $code:expr, $msg:expr) => {
        if !$cond {
            return bad($code, $msg);
        }
    };
}

fn bad<T>(code: u8, message: impl Into<String>) -> Result<T, Fail> {
    Err((code, message.into()))
}

fn need<T>(value: Option<T>, code: u8, message: &str) -> Result<T, Fail> {
    value.ok_or_else(|| (code, message.to_string()))
}

fn take_value(
    argv: &[String],
    index: &mut usize,
    name: &str,
    inline: &Option<String>,
) -> Result<String, Fail> {
    if let Some(value) = inline {
        guard!(!value.is_empty(), 2, format!("empty {name}"));
        return Ok(value.clone());
    }
    let Some(value) = argv.get(*index + 1) else {
        return bad(2, format!("{name} needs a value"));
    };
    guard!(!value.is_empty(), 2, format!("empty {name}"));
    *index += 1;
    Ok(value.clone())
}

fn store_once(slot: &mut Option<String>, name: &str, value: String) -> Result<(), Fail> {
    guard!(slot.is_none(), 2, format!("dup {name}"));
    *slot = Some(value);
    Ok(())
}

fn split_flag(argument: &str) -> (String, Option<String>) {
    match argument.split_once('=') {
        Some((name, value)) => (name.to_string(), Some(value.to_string())),
        None => (argument.to_string(), None),
    }
}

fn verify_usage() {
    println!("usage: ds-skills verify --evid <EVID> --step <NAME> [--tail <N>] -- <CMD...>");
}

pub fn verify_cli(argv: &[String]) -> u8 {
    match verify_run(argv) {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("verify: {message}");
            code
        }
    }
}

fn verify_run(argv: &[String]) -> Result<u8, Fail> {
    let sep = argv.iter().position(|argument| argument == "--");
    let flags = match sep {
        Some(position) => &argv[..position],
        None => argv,
    };
    let (mut ev, mut st, mut tl) = (None, None, None);
    let mut i = 0usize;
    while i < flags.len() {
        let arg = flags[i].clone();
        if arg == "--help" || arg == "-h" {
            verify_usage();
            return Ok(0);
        }
        let (name, inline) = split_flag(&arg);
        let known = matches!(name.as_str(), "--evid" | "--step" | "--tail");
        guard!(known, 2, format!("unknown arg {name}"));
        let value = take_value(flags, &mut i, &name, &inline)?;
        match name.as_str() {
            "--evid" => store_once(&mut ev, &name, value)?,
            "--step" => store_once(&mut st, &name, value)?,
            _ => {
                guard!(tl.is_none(), 2, "dup --tail");
                match value.parse::<usize>() {
                    Ok(number) if number <= 500 => tl = Some(number),
                    _ => return bad(2, "bad --tail"),
                }
            }
        }
        i += 1;
    }
    let sep = need(sep, 2, "missing --")?;
    let command = &argv[sep + 1..];
    guard!(!command.is_empty(), 2, "no command");
    let evid_raw = need(ev, 2, "--evid required")?;
    let step = need(st, 2, "--step required")?;
    guard!(step != "." && step != "..", 2, "bad step");
    let step_ok = !step.is_empty()
        && step
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    guard!(step_ok, 2, "bad step");
    let evid_path = PathBuf::from(&evid_raw);
    guard!(evid_path.is_dir(), 2, "bad --evid");
    let log_path = evid_path.join(format!("verify-{step}.log"));
    let check_target = |verb: &str| -> Result<(), Fail> {
        if let Ok(meta) = fs::symlink_metadata(&log_path) {
            let kind = meta.file_type();
            let good = !kind.is_symlink() && kind.is_file();
            guard!(good, 2, format!("bad log target ({verb})"));
        }
        Ok(())
    };
    check_target("before")?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (temp, file) = loop {
        let path = evid_path.join(format!(
            ".verify-{step}.{}.{}.tmp",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => break (path, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return bad(2, format!("temp log: {error}")),
        }
    };
    let clone = |file: &fs::File| -> Result<fs::File, Fail> {
        file.try_clone().map_err(|error| {
            let _ = fs::remove_file(&temp);
            (2, format!("clone log: {error}"))
        })
    };
    let mut reader = clone(&file)?;
    let err_file = clone(&file)?;
    let mut child = match Command::new(&command[0])
        .args(&command[1..])
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(err_file))
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Ok(match error.kind() {
                std::io::ErrorKind::NotFound => {
                    eprintln!("verify: not found: {}", command[0]);
                    127
                }
                std::io::ErrorKind::PermissionDenied => {
                    eprintln!("verify: permission denied: {}", command[0]);
                    126
                }
                _ => {
                    eprintln!("verify: spawn {}: {error}", command[0]);
                    2
                }
            });
        }
    };
    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return bad(2, format!("wait: {error}"));
        }
    };
    if let Err(problem) = check_target("tampered") {
        let _ = fs::remove_file(&temp);
        return Err(problem);
    }
    if let Err(error) = fs::rename(&temp, &log_path) {
        let _ = fs::remove_file(&temp);
        return bad(2, format!("write log: {error}"));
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
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|error| (2, format!("read log: {error}")))?;
    let (mut total_bytes, mut newlines, mut last_byte) = (0usize, 0usize, 0u8);
    let mut window: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 65536];
    loop {
        match reader.read(&mut buffer) {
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
            Err(error) => return bad(2, format!("read log: {error}")),
        }
    }
    let line_count = if total_bytes == 0 || last_byte == b'\n' {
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
        for line in lines.iter().filter(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains("error") || lower.contains("fail") || lower.contains("panic")
        }) {
            let candidate = line.trim_end().to_string();
            if candidate.is_empty() || !seen.insert(candidate.clone()) {
                continue;
            }
            println!("{candidate}");
            if seen.len() >= 10 {
                break;
            }
        }
    }
    let tail_lines = tl.unwrap_or(if exit_code == 0 { 5 } else { 20 });
    let start = lines.len().saturating_sub(tail_lines);
    for line in &lines[start..] {
        println!("{line}");
    }
    Ok(u8::try_from(exit_code).unwrap_or(1))
}

fn gate_prep_usage() {
    println!(
        "usage: ds-skills gate-prep --skill-dir <SKILL> --evid <EVID> <gate> <tier> [--high-effort <tags>] [--ui] [--base <ref>] [--diff <file>] [--outside-repo] [--ignore-cooldowns] [--delta|--delta-from <sha>] [--parent-instance <id>] [--slot N] [--caps-file <json>]"
    );
}

pub fn gate_prep_cli(argv: &[String]) -> u8 {
    match gate_prep_run(argv) {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("gate-prep: {message}");
            code
        }
    }
}

fn gate_prep_run(argv: &[String]) -> Result<u8, Fail> {
    let (mut skill_dir, mut ev, mut gate, mut tier) = (None, None, None, None);
    let (mut high, mut base, mut diff, mut dfrom): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = (None, None, None, None);
    let (mut parent, mut slot, mut caps) = (None, None, None);
    let (mut ui, mut delta, mut outside_repo, mut ignore_cooldowns) = (false, false, false, false);
    let mut i = 0usize;
    while i < argv.len() {
        let arg = argv[i].clone();
        if arg == "--help" || arg == "-h" {
            gate_prep_usage();
            return Ok(0);
        }
        if !arg.starts_with('-') {
            if gate.is_none() {
                gate = Some(arg);
            } else if tier.is_none() {
                tier = Some(arg);
            } else {
                return bad(2, format!("unknown arg {arg}"));
            }
            i += 1;
            continue;
        }
        let (name, inline) = split_flag(&arg);
        match name.as_str() {
            "--ui" | "--delta" | "--outside-repo" | "--ignore-cooldowns" => {
                guard!(inline.is_none(), 2, format!("value {name}"));
                let slot = match name.as_str() {
                    "--ui" => &mut ui,
                    "--delta" => &mut delta,
                    "--outside-repo" => &mut outside_repo,
                    _ => &mut ignore_cooldowns,
                };
                guard!(!*slot, 2, format!("dup {name}"));
                *slot = true;
            }
            "--high-effort" => {
                let value = take_value(argv, &mut i, &name, &inline)?;
                match &mut high {
                    Some(existing) => {
                        existing.push(',');
                        existing.push_str(&value);
                    }
                    None => high = Some(value),
                }
            }
            "--skill-dir" | "--evid" | "--base" | "--diff" | "--delta-from"
            | "--parent-instance" | "--slot" | "--caps-file" => {
                let value = take_value(argv, &mut i, &name, &inline)?;
                let slot_ref = match name.as_str() {
                    "--skill-dir" => &mut skill_dir,
                    "--evid" => &mut ev,
                    "--base" => &mut base,
                    "--diff" => &mut diff,
                    "--delta-from" => &mut dfrom,
                    "--parent-instance" => &mut parent,
                    "--slot" => &mut slot,
                    _ => &mut caps,
                };
                store_once(slot_ref, &name, value)?;
            }
            other => return bad(2, format!("unknown arg {other}")),
        }
        i += 1;
    }
    let skill_raw = need(skill_dir, 2, "--skill-dir required")?;
    let evid_raw = need(ev, 2, "--evid required")?;
    let gate_raw = need(gate, 2, "gate required")?;
    let tier_raw = need(tier, 2, "tier required")?;
    let skill_path = PathBuf::from(&skill_raw);
    guard!(skill_path.is_dir(), 2, "bad --skill-dir");
    let evid_path = PathBuf::from(&evid_raw);
    guard!(evid_path.is_dir(), 2, "bad --evid");
    let gate_ok = matches!(gate_raw.as_str(), "plan" | "review" | "security" | "epoch");
    guard!(gate_ok, 2, "bad gate");
    let tier_ok = matches!(tier_raw.as_str(), "low" | "medium" | "high");
    guard!(tier_ok, 2, "bad tier");
    let ui_ok = !ui || matches!(gate_raw.as_str(), "plan" | "review");
    guard!(ui_ok, 2, "bad --ui");
    let sec_ok = gate_raw != "security" || tier_raw == "high";
    guard!(sec_ok, 2, "security needs high");
    let low_bad = matches!(gate_raw.as_str(), "security" | "epoch") && tier_raw == "low";
    guard!(!low_bad, 2, "bad low tier");
    guard!(!delta || dfrom.is_none(), 2, "delta exclusive");
    let has_delta = delta || dfrom.is_some();
    let delta_gate = !has_delta || matches!(gate_raw.as_str(), "review" | "security");
    guard!(delta_gate, 2, "bad delta gate");
    guard!(!has_delta || diff.is_none(), 2, "delta needs git");
    let pe = matches!(gate_raw.as_str(), "plan" | "epoch");
    let pe_ok = !pe || (diff.is_none() && base.is_none());
    guard!(pe_ok, 2, "bad plan/epoch flag");
    guard!(
        !outside_repo || (!pe && diff.is_some()),
        2,
        "--outside-repo requires --diff on review/security"
    );
    let slot_number = match &slot {
        Some(raw) => match raw.parse::<usize>() {
            Ok(value) => Some(value),
            Err(_) => return bad(2, format!("bad --slot {raw}")),
        },
        None => None,
    };
    let in_git = git_ok(Path::new("."), &["rev-parse", "--git-dir"]);
    guard!(
        !in_git
            || !matches!(gate_raw.as_str(), "review" | "security")
            || diff.is_none()
            || outside_repo,
        2,
        "--diff inside a git worktree is disallowed for review/security; omit --diff or pass --outside-repo"
    );
    if in_git && (matches!(gate_raw.as_str(), "plan" | "epoch") || diff.is_none()) {
        let Some(output) = git_out(
            Path::new("."),
            &["status", "--porcelain", "--untracked-files=all"],
        ) else {
            return bad(2, "git status failed");
        };
        guard!(output.status.success(), 2, "git status failed");
        let clean = String::from_utf8_lossy(&output.stdout).trim().is_empty();
        guard!(clean, 2, "dirty tree");
    }
    let gate_sh = skill_path.join("scripts/gate.sh");
    let gate_ok = fs::symlink_metadata(&gate_sh).is_ok_and(|m| m.file_type().is_file());
    guard!(gate_ok, 2, "gate.sh not regular");
    let mut build_args: Vec<String> = vec![
        "build-packet".into(),
        "--evid".into(),
        evid_raw.clone(),
        gate_raw.clone(),
        tier_raw.clone(),
    ];
    let mut preflight = Command::new("bash");
    preflight
        .arg(&gate_sh)
        .arg(&gate_raw)
        .arg(&tier_raw)
        .arg("--preflight");
    if let Some(value) = &high {
        build_args.extend(["--high-effort".into(), value.clone()]);
        preflight.arg("--high-effort").arg(value);
    }
    if ui {
        build_args.push("--ui".into());
        preflight.arg("--ui");
    }
    if let Some(value) = &base {
        build_args.extend(["--base".into(), value.clone()]);
        preflight.arg("--base").arg(value);
    }
    if let Some(value) = &diff {
        build_args.extend(["--diff".into(), value.clone()]);
        preflight.arg("--diff").arg(value);
    }
    if outside_repo {
        preflight.arg("--outside-repo");
    }
    if delta {
        build_args.push("--delta".into());
    }
    if let Some(value) = &dfrom {
        build_args.extend(["--delta-from".into(), value.clone()]);
    }
    let build_code = crate::gate::cli(&skill_path, &build_args);
    guard!(build_code == 0, build_code, "build-packet failed");
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(_) => match std::env::var_os("DS_SKILLS_BIN") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => return bad(2, "no ds-skills binary"),
        },
    };
    preflight
        .env("EVID", &evid_raw)
        .env("SKILL", &skill_path)
        .env("DS_SKILLS_BIN", &executable);
    let preflight_output = preflight
        .output()
        .map_err(|error| (2, format!("preflight: {error}")))?;
    if !preflight_output.status.success() {
        let stderr = String::from_utf8_lossy(&preflight_output.stderr);
        if !stderr.is_empty() {
            eprint!("{stderr}");
            if !stderr.ends_with('\n') {
                eprintln!();
            }
        }
        return Ok(preflight_output
            .status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(2));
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
    if let Some(value) = &high {
        dispatch_args.extend(["--high-effort".into(), value.clone()]);
    }
    if ui {
        dispatch_args.push("--ui".into());
    }
    if ignore_cooldowns {
        dispatch_args.push("--ignore-cooldowns".into());
    }
    if let Some(value) = &parent {
        dispatch_args.extend(["--parent-instance".into(), value.clone()]);
    }
    if let Some(value) = slot_number {
        dispatch_args.extend(["--slot".into(), value.to_string()]);
    }
    if let Some(value) = &caps {
        dispatch_args.extend(["--caps-file".into(), value.clone()]);
    }
    Ok(crate::gate::cli(&skill_path, &dispatch_args))
}

fn cleanup_usage() {
    println!("usage: ds-skills cleanup --worktree <PATH> --branch <BRANCH> [--base <DEFAULT>]");
}

fn sensitive_ignored(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if lower == ".env" || (lower.starts_with(".env.") && lower != ".env.example") {
        return true;
    }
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
    segments.len() > 1
        && segments[..segments.len() - 1]
            .iter()
            .any(|segment| dirs.contains(segment))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Proof {
    Ancestor,
    Cherry,
}

fn git_out(dir: &Path, args: &[&str]) -> Option<Output> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()
}

fn git_bytes(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = git_out(dir, args)?;
    if output.status.success() {
        Some(output.stdout)
    } else {
        None
    }
}

fn git_text(dir: &Path, args: &[&str]) -> Option<String> {
    Some(
        String::from_utf8_lossy(&git_bytes(dir, args)?)
            .trim()
            .to_string(),
    )
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    git_out(dir, args).is_some_and(|output| output.status.success())
}

fn merge_proof(main_root: &Path, remote_base: &str, sha: &str) -> Option<Proof> {
    if git_ok(
        main_root,
        &["merge-base", "--is-ancestor", sha, remote_base],
    ) {
        return Some(Proof::Ancestor);
    }
    let cherry = git_bytes(main_root, &["cherry", remote_base, sha])?;
    if String::from_utf8_lossy(&cherry)
        .lines()
        .any(|line| line.starts_with('+'))
    {
        return None;
    }
    let range = format!("{remote_base}..{sha}");
    let merges = git_bytes(
        main_root,
        &["log", "--merges", "--cc", "--format=", "-p", &range, "--"],
    )?;
    merges.is_empty().then_some(Proof::Cherry)
}

pub fn cleanup_cli(argv: &[String]) -> u8 {
    match cleanup_run(argv) {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("cleanup: {message}");
            code
        }
    }
}

fn cleanup_run(argv: &[String]) -> Result<u8, Fail> {
    let (mut wt, mut br, mut base) = (None, None, None);
    let mut i = 0usize;
    while i < argv.len() {
        let arg = argv[i].clone();
        if arg == "--help" || arg == "-h" {
            cleanup_usage();
            return Ok(0);
        }
        let (name, inline) = split_flag(&arg);
        let slot = match name.as_str() {
            "--worktree" => &mut wt,
            "--branch" => &mut br,
            "--base" => &mut base,
            other => return bad(2, format!("unknown arg {other}")),
        };
        let value = take_value(argv, &mut i, &name, &inline)?;
        store_once(slot, &name, value)?;
        i += 1;
    }
    let wt_raw = need(wt, 2, "--worktree required")?;
    let branch_raw = need(br, 2, "--branch required")?;
    guard!(!branch_raw.starts_with('-'), 2, "bad branch");
    let ref_ok = git_ok(
        Path::new("."),
        &["check-ref-format", "--branch", &branch_raw],
    );
    guard!(ref_ok, 2, "bad branch");
    let cwd = std::env::current_dir().map_err(|e| (2, format!("cwd: {e}")))?;
    let rev = |flag: &str| {
        git_text(
            Path::new("."),
            &["rev-parse", "--path-format=absolute", flag],
        )
    };
    let top = need(
        rev("--show-toplevel").filter(|v| !v.is_empty()),
        2,
        "not a git repo",
    )?;
    let git_dir = need(rev("--git-dir").filter(|v| !v.is_empty()), 2, "no git dir")?;
    let common_dir = need(
        rev("--git-common-dir").filter(|v| !v.is_empty()),
        2,
        "no common dir",
    )?;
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
    let wt_real = realpath(Path::new(&wt_raw));
    let home = realpath(
        &std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/")),
    );
    guard!(!cwd_real.starts_with(&wt_real), 2, "cwd in worktree");
    let not_main = wt_real != main_root && wt_real != repo_real;
    guard!(not_main, 2, "main checkout");
    guard!(!home.starts_with(&wt_real), 2, "HOME or ancestor");
    let origin_head = git_text(
        &main_root,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    )
    .and_then(|value| value.strip_prefix("origin/").map(str::to_string))
    .filter(|name| !name.is_empty());
    let (default_name, remote_base) = match &base {
        Some(raw) => {
            let name = raw.strip_prefix("origin/").unwrap_or(raw);
            let valid = !name.is_empty()
                && name != "HEAD"
                && !name.starts_with('-')
                && !name.starts_with('/')
                && !name.contains("..")
                && !name.contains("//")
                && !name.ends_with('/')
                && !name.ends_with(".lock")
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
            guard!(valid, 2, format!("bad --base {raw}"));
            (name.to_string(), format!("origin/{name}"))
        }
        None => {
            let name = origin_head.clone().unwrap_or_else(|| "main".to_string());
            (name.clone(), format!("origin/{name}"))
        }
    };
    let is_default = branch_raw == default_name
        || origin_head.as_deref() == Some(branch_raw.as_str())
        || (origin_head.is_none() && matches!(branch_raw.as_str(), "main" | "master"));
    guard!(!is_default, 2, "default branch");
    guard!(git_ok(&main_root, &["fetch", "--prune"]), 1, "fetch failed");
    let base_commit = format!("{remote_base}^{{commit}}");
    let base_ok = git_ok(
        &main_root,
        &["rev-parse", "--verify", "--end-of-options", &base_commit],
    );
    guard!(base_ok, 1, "base unresolved");
    let list_text = need(
        git_text(&main_root, &["worktree", "list", "--porcelain"]),
        1,
        "worktree list failed",
    )?;
    let mut registered_path: Option<String> = None;
    for line in list_text.lines() {
        if let Some(path) = line.strip_prefix("worktree ")
            && realpath(Path::new(path)) == wt_real
        {
            registered_path = Some(path.to_string());
        }
    }
    let registered = registered_path.is_some();
    let disk_exists =
        fs::symlink_metadata(Path::new(&wt_raw)).is_ok() || fs::symlink_metadata(&wt_real).is_ok();
    let mut wt_sha: Option<String> = None;
    if disk_exists {
        guard!(registered, 2, "not registered");
        let wt_git = Path::new(&wt_raw);
        let wt_rev = |flag: &str| git_text(wt_git, &["rev-parse", "--path-format=absolute", flag]);
        let common = need(wt_rev("--git-common-dir"), 2, "not a worktree")?;
        let same_common = realpath(Path::new(&common)) == common_real;
        guard!(same_common, 2, "foreign repo");
        let toplevel = need(wt_rev("--show-toplevel"), 2, "not a worktree")?;
        let at_root = realpath(Path::new(&toplevel)) == wt_real;
        guard!(at_root, 2, "not worktree root");
        let wt_git_dir = need(wt_rev("--git-dir"), 2, "not a worktree")?;
        let linked = realpath(Path::new(&wt_git_dir)) != common_real;
        guard!(linked, 2, "not linked");
        match git_bytes(wt_git, &["status", "--porcelain", "--untracked-files=all"]) {
            Some(bytes) if bytes.iter().all(|byte| byte.is_ascii_whitespace()) => {}
            Some(_) => return bad(1, "dirty worktree"),
            None => return bad(1, "status failed"),
        }
        if let Some(current) = git_text(wt_git, &["symbolic-ref", "-q", "--short", "HEAD"])
            && !current.is_empty()
            && current != branch_raw
        {
            return bad(1, format!("on branch {current}"));
        }
        match crate::implement::live_worktree_pids(&wt_real) {
            Ok(pids) if pids.is_empty() => {}
            Ok(pids) => {
                let list: Vec<String> = pids.into_iter().collect();
                return bad(1, format!("live pids {}", list.join(",")));
            }
            Err(problem) => return bad(1, format!("lsof: {problem}")),
        }
        let ignored = need(
            git_bytes(
                wt_git,
                &[
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "-z",
                ],
            ),
            1,
            "ls-files failed",
        )?;
        for raw in ignored.split(|byte| *byte == 0) {
            if raw.is_empty() {
                continue;
            }
            let Ok(path) = std::str::from_utf8(raw) else {
                return bad(1, "non-UTF-8 ignored path");
            };
            let ok = !sensitive_ignored(path) && allowed_cache_ignored(path);
            guard!(ok, 1, format!("ignored file {path}"));
        }
        let sha = need(
            git_text(wt_git, &["rev-parse", "HEAD"]).filter(|value| !value.is_empty()),
            1,
            "no HEAD",
        )?;
        let merged = merge_proof(&main_root, &remote_base, &sha).is_some();
        guard!(merged, 1, "unmerged");
        wt_sha = Some(sha);
    }
    let branch_ref = format!("refs/heads/{branch_raw}");
    let branch_sha = git_text(
        &main_root,
        &["rev-parse", "--verify", "--quiet", &branch_ref],
    )
    .filter(|value| !value.is_empty());
    let mut branch_proof: Option<Proof> = None;
    if let Some(sha) = &branch_sha {
        match merge_proof(&main_root, &remote_base, sha) {
            Some(proof) => branch_proof = Some(proof),
            None => return bad(1, format!("unmerged branch {sha}")),
        }
    }
    if disk_exists {
        let wt_git = Path::new(&wt_raw);
        let current = need(
            git_text(wt_git, &["rev-parse", "HEAD"]),
            1,
            "HEAD unreadable",
        )?;
        guard!(Some(current) == wt_sha, 1, "HEAD drifted");
        let remove_arg = registered_path.unwrap_or_else(|| wt_raw.clone());
        let removed = git_ok(&main_root, &["worktree", "remove", "--", &remove_arg]);
        guard!(removed, 1, "remove failed");
        let pruned = git_ok(&main_root, &["worktree", "prune"]);
        guard!(pruned, 1, "prune failed");
        println!("cleaned worktree {wt_raw}");
    } else {
        let pruned = git_ok(&main_root, &["worktree", "prune"]);
        guard!(pruned, 1, "prune failed");
        println!("skip worktree (already removed)");
    }
    if let Some(sha) = &branch_sha {
        let live = need(
            git_text(&main_root, &["rev-parse", "--verify", &branch_ref]),
            1,
            "branch unreadable",
        )?;
        guard!(&live == sha, 1, "branch drifted");
        if !git_ok(&main_root, &["branch", "-d", "--", &branch_raw]) {
            guard!(branch_proof == Some(Proof::Cherry), 1, "branch -d refused");
            let live_now = need(
                git_text(&main_root, &["rev-parse", "--verify", &branch_ref]),
                1,
                "branch unreadable",
            )?;
            guard!(&live_now == sha, 1, "branch drifted");
            let forced = git_ok(&main_root, &["branch", "-D", "--", &branch_raw]);
            guard!(forced, 1, "branch -D refused");
        }
        println!("cleaned branch {branch_raw}");
    } else {
        println!("skip branch (already deleted)");
    }
    Ok(0)
}
