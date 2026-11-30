//! State roots, run directories, journals and the two lock files.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;
use serde_json::{Map, Value};

use crate::task_protocol::{self, PY_DOLLAR, Refusal};

use super::host;
use super::util::{
    abspath, array, boolean, expanduser, get, get_array, get_str, int, json_compact,
    json_indent_newline, null, object, opt_text, opt_value, path_string, random_hex, relpath, text,
    truthy, uint,
};

/// `SAFE_RUN_ID` from depup.py.
///
/// Python's `$` also matches immediately before one final newline, so the
/// pattern accepts `"id\n"` where Rust's `$` alone would not.
pub static SAFE_RUN_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^[A-Za-z0-9][A-Za-z0-9._-]{{0,80}}{PY_DOLLAR}")).expect("valid regex")
});

/// `SAFE_TASK_ID` (review and plan ids).
pub static SAFE_TASK_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^[A-Za-z0-9][A-Za-z0-9._-]{{0,120}}{PY_DOLLAR}")).expect("valid regex")
});

/// `SAFE_DOMAIN` (worker domains).
pub static SAFE_DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^[a-z0-9][a-z0-9-]{{0,40}}{PY_DOLLAR}")).expect("valid regex")
});

/// `journals` lock is treated as stale after this many seconds.
pub const LOCK_STALE_SECONDS: u64 = 1800;

/// `depup.state_root()`.
pub fn state_root() -> PathBuf {
    state_root_from(
        std::env::var_os("DEPUP_STATE_DIR").as_deref(),
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

/// `depup.state_root()`, with the environment passed in.
///
/// `DEPUP_STATE_DIR` wins; otherwise the platform state directory holds the
/// `ds-deps-upgrade` suffix (`LOCALAPPDATA` on Windows, `XDG_STATE_HOME` or
/// `~/.local/state` elsewhere).
pub fn state_root_from(
    depup_state_dir: Option<&OsStr>,
    xdg_state_home: Option<&OsStr>,
    local_app_data: Option<&OsStr>,
) -> PathBuf {
    if let Some(value) = depup_state_dir.filter(|value| !value.is_empty()) {
        return abspath(&expanduser(&value.to_string_lossy()));
    }
    if cfg!(windows) {
        let base = local_app_data
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| expanduser("~\\AppData\\Local"));
        return base.join("ds-deps-upgrade").join("state");
    }
    let base = xdg_state_home
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| expanduser("~/.local/state"));
    base.join("ds-deps-upgrade")
}

/// `depup.repo_state_dir(root)`.
pub fn repo_state_dir(root: &Path) -> PathBuf {
    state_root().join(task_protocol::repo_key(root))
}

/// `<run_dir>/journal.json`.
pub fn journal_path(run_dir: &Path) -> PathBuf {
    run_dir.join("journal.json")
}

/// Resolve RUN as a journal path, a run directory, or `<repo-key>/<run-id>`.
pub fn run_dir_for(run_ref: &str) -> Result<PathBuf, Refusal> {
    let expanded = expanduser(run_ref);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if expanded.is_file()
        && expanded
            .file_name()
            .is_some_and(|name| name == "journal.json")
    {
        candidates.push(abspath(expanded.parent().unwrap_or(Path::new(""))));
    } else if expanded.is_dir() {
        candidates.push(abspath(&expanded));
    } else {
        let parts: Vec<&str> = run_ref.split('/').collect();
        if parts.len() == 2 && parts.iter().all(|part| SAFE_RUN_ID.is_match(part)) {
            candidates.push(state_root().join(parts[0]).join(parts[1]));
        }
    }
    for candidate in candidates {
        if journal_path(&candidate).is_file() {
            if !task_protocol::within(&state_root(), &candidate) {
                return Err(Refusal::new(format!(
                    "run directory is outside the state root: {}",
                    path_string(&candidate)
                )));
            }
            return Ok(candidate);
        }
    }
    Err(Refusal::new(format!(
        "unknown run: {run_ref} (use the run_dir printed by \"run start\")"
    )))
}

/// `depup.load_journal(run_dir)`.
pub fn load_journal(run_dir: &Path) -> Result<Value, Refusal> {
    let (data, error) = task_protocol::read_json(&journal_path(run_dir));
    match data {
        Some(data) => Ok(data),
        None => Err(Refusal::new(format!(
            "cannot read journal: {}",
            error.unwrap_or_default()
        ))),
    }
}

/// `depup.save_journal(run_dir, journal)`.
pub fn save_journal(run_dir: &Path, journal: &mut Value) -> Result<(), Refusal> {
    if let Some(map) = journal.as_object_mut() {
        map.insert("updated".to_string(), text(task_protocol::now()));
    }
    task_protocol::atomic_write(&journal_path(run_dir), &json_indent_newline(journal))
        .map_err(|error| Refusal::new(error.to_string()))
}

// ------------------------------------------------------------------ locks

/// Create `path` with full content atomically; `AlreadyExists` when it exists.
pub fn exclusive_create(path: &Path, content: &str) -> io::Result<()> {
    let directory = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(".lock-{}", random_hex(16)));
    let write_result = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options.open(&temporary)?;
        handle.write_all(content.as_bytes())?;
        handle.flush()
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    let link_result = fs::hard_link(&temporary, path);
    let _ = fs::remove_file(&temporary);
    link_result
}

/// Serialise read-modify-write of one journal across concurrent helpers.
pub struct JournalLock {
    /// `<run_dir>/journal.lock`.
    pub path: PathBuf,
    /// Attempts before reporting the lock as busy.
    pub attempts: usize,
    /// Unique token so a waiter never releases someone else's lock.
    pub token: String,
}

impl JournalLock {
    /// Build a lock handle for one run directory.
    pub fn new(run_dir: &Path, attempts: usize) -> Self {
        Self {
            path: run_dir.join("journal.lock"),
            attempts,
            token: random_hex(32),
        }
    }

    /// Acquire the lock, reclaiming a stale one.
    pub fn acquire(&self) -> Result<(), Refusal> {
        let payload = json_compact(&object(vec![
            ("token", text(&self.token)),
            ("pid", int(i64::from(std::process::id()))),
            ("at", text(task_protocol::now())),
        ]));
        for _ in 0..self.attempts {
            match exclusive_create(&self.path, &payload) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    match fs::metadata(&self.path).and_then(|metadata| metadata.modified()) {
                        Ok(modified) => {
                            let age = SystemTime::now()
                                .duration_since(modified)
                                .unwrap_or(Duration::ZERO);
                            if age.as_secs() > LOCK_STALE_SECONDS {
                                let _ = fs::remove_file(&self.path);
                                continue;
                            }
                        }
                        Err(_) => continue,
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => return Err(Refusal::new(error.to_string())),
            }
        }
        let age = fs::metadata(&self.path)
            .and_then(|metadata| metadata.modified())
            .map(|modified| {
                SystemTime::now()
                    .duration_since(modified)
                    .unwrap_or(Duration::ZERO)
                    .as_secs()
            })
            .unwrap_or(0);
        Err(Refusal::new(format!(
            "journal is busy (lock {}, held {}s; treated as stale after {}s). Retry; if no other depup.py process is running, the holder was killed and the lock file may be removed.",
            path_string(&self.path),
            age,
            LOCK_STALE_SECONDS
        )))
    }

    /// Remove the lock only when this handle still owns it.
    pub fn release(&self) {
        let (held, _) = task_protocol::read_json(&self.path);
        let owned = held
            .as_ref()
            .and_then(|value| get_str(value, "token"))
            .is_some_and(|token| token == self.token);
        if owned {
            let _ = fs::remove_file(&self.path);
        }
    }

    /// Acquire and return a guard that releases on drop.
    pub fn lock(&self) -> Result<JournalGuard<'_>, Refusal> {
        self.acquire()?;
        Ok(JournalGuard { lock: self })
    }
}

/// Releases its [`JournalLock`] when dropped, like a `with` block.
pub struct JournalGuard<'a> {
    lock: &'a JournalLock,
}

impl Drop for JournalGuard<'_> {
    fn drop(&mut self) {
        self.lock.release();
    }
}

/// One mutating run per repository: the lock serialises mutation.
pub fn acquire_repo_lock(root: &Path, run_id: &str) -> Result<(PathBuf, Option<Value>), Refusal> {
    let lock = repo_state_dir(root).join("mutation.lock");
    if let Some(parent) = lock.parent() {
        fs::create_dir_all(parent).map_err(|error| Refusal::new(error.to_string()))?;
    }
    let payload = json_compact(&object(vec![
        ("run_id", text(run_id)),
        ("host", text(host::hostname())),
        ("created", text(task_protocol::now())),
    ]));
    let mut reclaimed: Option<Value> = None;
    for _ in 0..2 {
        match exclusive_create(&lock, &payload) {
            Ok(()) => return Ok((lock, reclaimed)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let (held, _) = task_protocol::read_json(&lock);
                let held = held.unwrap_or_else(|| Value::Object(Map::new()));
                let holder = get_str(&held, "run_id");
                let holder_dir = holder
                    .filter(|holder| SAFE_RUN_ID.is_match(holder))
                    .map(|holder| repo_state_dir(root).join(holder));
                let journal = holder_dir
                    .as_ref()
                    .map(|directory| load_journal(directory).ok())
                    .unwrap_or(None);
                let state = journal
                    .as_ref()
                    .and_then(|journal| get_str(journal, "status"))
                    .map(ToString::to_string);
                if state.as_deref() == Some("active") || reclaimed.is_some() {
                    return Err(Refusal::new(format!(
                        "repository mutation lock held by run {} (created {}, journal status: {}). Resume it (run status --repo), or finish/roll back that run first.",
                        holder.unwrap_or("None"),
                        get_str(&held, "created").unwrap_or("None"),
                        state.as_deref().unwrap_or("None")
                    )));
                }
                let journal_status = match state.as_deref() {
                    Some(value) if !value.is_empty() => value.to_string(),
                    _ => "missing".to_string(),
                };
                reclaimed = Some(object(vec![
                    ("run_id", opt_text(holder)),
                    ("journal_status", text(journal_status)),
                    ("created", opt_value(get(&held, "created"))),
                ]));
                match fs::remove_file(&lock) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(_) => {}
                }
            }
            Err(error) => return Err(Refusal::new(error.to_string())),
        }
    }
    Err(Refusal::new(
        "repository mutation lock is contended; retry".to_string(),
    ))
}

/// True when `run_id` currently holds the repository mutation lock.
pub fn holds_repo_lock(root: &Path, run_id: &str) -> bool {
    let (held, _) = task_protocol::read_json(&repo_state_dir(root).join("mutation.lock"));
    held.as_ref()
        .and_then(|value| get_str(value, "run_id"))
        .is_some_and(|holder| holder == run_id)
}

/// Release the repository lock when `run_id` holds it.
pub fn release_repo_lock(root: &Path, run_id: &str) -> bool {
    let lock = repo_state_dir(root).join("mutation.lock");
    let (held, _) = task_protocol::read_json(&lock);
    let owned = held
        .as_ref()
        .and_then(|value| get_str(value, "run_id"))
        .is_some_and(|holder| holder == run_id);
    if owned {
        let _ = fs::remove_file(&lock);
        true
    } else {
        false
    }
}

/// Worktrees are only created for active upgrade runs that hold the lock.
pub fn require_active_upgrade(journal: &Value) -> Result<(), Refusal> {
    if get_str(journal, "mode") != Some("upgrade") {
        return Err(Refusal::new(
            "worktrees are only created for upgrade runs; plan runs are read-only".to_string(),
        ));
    }
    let run_id = get_str(journal, "run_id").unwrap_or("");
    let repo_root = get_str(journal, "repo_root").unwrap_or("");
    if get_str(journal, "status") != Some("active")
        || !holds_repo_lock(Path::new(repo_root), run_id)
    {
        return Err(Refusal::new(format!(
            "run {run_id} is not active or no longer holds the repository mutation lock"
        )));
    }
    Ok(())
}

// ------------------------------------------------------------------ run list

/// `depup.list_runs(root)`.
pub fn list_runs(root: &Path) -> Vec<Value> {
    let base = repo_state_dir(root);
    let mut runs: Vec<Value> = Vec::new();
    if let Ok(entries) = fs::read_dir(&base) {
        let mut names: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        for name in names {
            let run_dir = base.join(name);
            if !journal_path(&run_dir).is_file() {
                continue;
            }
            let (journal, _) = task_protocol::read_json(&journal_path(&run_dir));
            if let Some(journal) = journal
                && truthy(&journal)
            {
                runs.push(object(vec![
                    ("run_dir", text(path_string(&run_dir))),
                    ("run_id", opt_value(get(&journal, "run_id"))),
                    ("mode", opt_value(get(&journal, "mode"))),
                    ("status", opt_value(get(&journal, "status"))),
                    ("created", opt_value(get(&journal, "created"))),
                ]));
            }
        }
    }
    runs.sort_by_key(|run| get_str(run, "created").unwrap_or("").to_string());
    runs
}

/// `depup.summarize_journal(run_dir, journal)`.
pub fn summarize_journal(run_dir: &Path, journal: &Value) -> Value {
    let empty: Vec<Value> = Vec::new();
    let steps: &Vec<Value> = get_array(journal, "steps").unwrap_or(&empty);
    let pending: Vec<&Value> = steps
        .iter()
        .filter(|step| {
            matches!(
                get_str(step, "status"),
                Some("pending") | Some("running") | Some("failed") | Some("blocked")
            )
        })
        .collect();

    let mut worktree_state = Value::Null;
    if let Some(worktree) = get_str(journal, "worktree")
        && !worktree.is_empty()
        && Path::new(worktree).is_dir()
    {
        let state = task_protocol::git_state(Path::new(worktree));
        worktree_state = object(vec![
            ("path", text(worktree)),
            ("head", opt_value(get(&state, "head"))),
            ("clean", opt_value(get(&state, "clean"))),
            (
                "dirty",
                array(
                    get_array(&state, "dirty")
                        .map(|entries| {
                            entries
                                .iter()
                                .filter_map(|entry| get_str(entry, "path"))
                                .map(text)
                                .collect()
                        })
                        .unwrap_or_default(),
                ),
            ),
            ("untracked", opt_value(get(&state, "untracked"))),
        ]);
    }

    let mut checkout_changes = Value::Null;
    let repo_root = get_str(journal, "repo_root").unwrap_or("");
    let base_commit = get(journal, "base_commit");
    if !repo_root.is_empty() && Path::new(repo_root).is_dir() && base_commit.is_some_and(truthy) {
        let now_state = task_protocol::git_state(Path::new(repo_root));
        let mut before: BTreeSet<String> = BTreeSet::new();
        for key in ["base_dirty", "base_untracked"] {
            for item in get_array(journal, key).into_iter().flatten() {
                if let Some(value) = item.as_str() {
                    before.insert(value.to_string());
                }
            }
        }
        let mut after: BTreeSet<String> = BTreeSet::new();
        for entry in get_array(&now_state, "dirty").into_iter().flatten() {
            if let Some(value) = get_str(entry, "path") {
                after.insert(value.to_string());
            }
        }
        for item in get_array(&now_state, "untracked").into_iter().flatten() {
            if let Some(value) = item.as_str() {
                after.insert(value.to_string());
            }
        }
        let changed: Vec<Value> = after
            .difference(&before)
            .map(|value| text(value.as_str()))
            .collect();
        checkout_changes = object(vec![
            ("new_or_changed_paths", array(changed)),
            (
                "head_moved",
                boolean(get(&now_state, "head") != base_commit),
            ),
            (
                "note",
                text(
                    "the skill never writes here; report these as changes by other tools or the user",
                ),
            ),
        ]);
    }

    let mut counts = Map::new();
    for status in super::constants::STEP_STATUSES {
        let count = steps
            .iter()
            .filter(|step| get_str(step, "status") == Some(*status))
            .count();
        counts.insert((*status).to_string(), uint(count));
    }

    let completed_dangerous: Vec<Value> = steps
        .iter()
        .filter(|step| {
            get_str(step, "status") == Some("done") && get(step, "dangerous").is_some_and(truthy)
        })
        .filter_map(|step| get_str(step, "id"))
        .map(text)
        .collect();

    let step_summaries: Vec<Value> = steps
        .iter()
        .map(|step| {
            let dangerous = match get(step, "dangerous") {
                Some(value) => value.clone(),
                None => boolean(false),
            };
            object(vec![
                ("id", opt_value(get(step, "id"))),
                ("title", opt_value(get(step, "title"))),
                ("status", opt_value(get(step, "status"))),
                ("dangerous", dangerous),
            ])
        })
        .collect();

    let report_path = run_dir.join("report.json");
    let report = if report_path.exists() {
        text(path_string(&report_path))
    } else {
        null()
    };

    object(vec![
        ("user_checkout_changes_since_start", checkout_changes),
        ("run_dir", text(path_string(run_dir))),
        ("run_id", opt_value(get(journal, "run_id"))),
        ("mode", opt_value(get(journal, "mode"))),
        ("status", opt_value(get(journal, "status"))),
        ("repo_root", opt_value(get(journal, "repo_root"))),
        ("base_commit", opt_value(get(journal, "base_commit"))),
        ("branch", opt_value(get(journal, "branch"))),
        ("worktree", worktree_state),
        (
            "workers",
            match get(journal, "workers") {
                Some(value) => value.clone(),
                None => array(Vec::new()),
            },
        ),
        ("counts", Value::Object(counts)),
        ("completed_dangerous", array(completed_dangerous)),
        (
            "next",
            pending
                .first()
                .map(|step| (*step).clone())
                .unwrap_or(Value::Null),
        ),
        ("steps", array(step_summaries)),
        ("report", report),
    ])
}

/// Small re-export so callers do not import `Map` directly.
pub type JsonMap = Map<String, Value>;

/// `%s` of a relative path used in JSON: kept for readability at call sites.
pub fn relative(path: &Path, root: &Path) -> String {
    relpath(path, root)
}
