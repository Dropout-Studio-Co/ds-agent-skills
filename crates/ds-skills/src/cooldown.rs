//! Atomic `0600` quota cooldown ledger with symlink refusal, locking and auto-expiry.
//!
//! Path: `$XDG_STATE_HOME/ds-skills/quota-cooldowns.json`, falling back to
//! `$HOME/.local/state/ds-skills/quota-cooldowns.json`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::pyjson::{self, DumpOpts};
use crate::pytext;

const SCHEMA_VERSION: i64 = 1;
const MAX_LEDGER_BYTES: u64 = 256 * 1024;
const MIN_COOLDOWN_SECS: i64 = 60;
const MAX_COOLDOWN_SECS: i64 = 86_400;
const DEFAULT_COOLDOWN_SECS: i64 = 900;
const LOCK_WAIT_MS: u64 = 2_000;
const LOCK_POLL_MS: u64 = 20;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// One active cooldown record stored under `entries[key]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooldownEntry {
    pub reset_at: String,
    pub reason: String,
    pub recorded_at: String,
}

/// Resolve the cooldown ledger path from `XDG_STATE_HOME` or `HOME`.
pub fn ledger_path() -> Result<PathBuf, String> {
    let base = match std::env::var_os("XDG_STATE_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => match std::env::var_os("HOME") {
            Some(home) if !home.is_empty() => PathBuf::from(home).join(".local").join("state"),
            _ => {
                return Err(
                    "cannot resolve cooldown ledger path: XDG_STATE_HOME and HOME are unset"
                        .to_string(),
                );
            }
        },
    };
    Ok(base.join("ds-skills").join("quota-cooldowns.json"))
}

/// Whether cooldown reads are bypassed via explicit flag or `DS_SKILLS_IGNORE_COOLDOWNS=1`.
pub fn is_ignored(flag: bool) -> bool {
    flag || std::env::var("DS_SKILLS_IGNORE_COOLDOWNS").is_ok_and(|value| value == "1")
}

/// Current UTC Unix epoch seconds.
pub fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Format UTC epoch seconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_timestamp(epoch: i64) -> String {
    let days = epoch.div_euclid(86_400);
    let secs_of_day = epoch.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = days_to_civil(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Reverse of civil-to-days (Howard Hinnant's algorithm).
fn days_to_civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Collapse whitespace (removing tabs/newlines) and cap at 200 characters.
pub fn sanitize_reason(reason: &str) -> String {
    let collapsed = pytext::py_split(reason).join(" ");
    let clipped: String = collapsed.chars().take(200).collect();
    if clipped.is_empty() {
        "quota".to_string()
    } else {
        clipped
    }
}

/// Return true when `reason` indicates a quota/rate-limit error (never cost cap or auth).
pub fn is_quota_reason(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    if lower.starts_with("cost:")
        || lower.starts_with("dsclass ")
        || lower.contains("provider.auth")
    {
        return false;
    }
    if [
        "provider.go-limit",
        "usage_limit",
        "usage limit",
        "rate_limit",
        "rate limit",
        "quota",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
    {
        return true;
    }
    has_standalone_429(&lower)
}

fn has_standalone_429(text: &str) -> bool {
    let bytes = text.as_bytes();
    text.match_indices("429").any(|(index, _)| {
        let before = index.checked_sub(1).map(|pos| bytes[pos]).unwrap_or(b' ');
        let after = bytes.get(index + 3).copied().unwrap_or(b' ');
        !before.is_ascii_alphanumeric()
            && before != b'.'
            && !after.is_ascii_alphanumeric()
            && after != b'.'
    })
}

/// Build the canonical cooldown key for a gate instance.
pub fn gate_key(driver_kind: &str, model: &str, instance: &str) -> String {
    format!("gate:{driver_kind}:{model}:{instance}")
}

/// Validate a cooldown key (`impl:<route>` or `gate:<driver_kind>:<model>:<instance>`).
pub fn validate_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("cooldown key must not be empty".to_string());
    }
    if key.len() > 256 {
        return Err("cooldown key is too long".to_string());
    }
    if key.bytes().any(|byte| byte <= 0x20 || byte == 0x7f) {
        return Err(format!("invalid cooldown key: {key:?}"));
    }
    Ok(())
}

/// Parse an ISO `reset_at` or `retry-after` seconds hint from error text, clamped to `60..=86400s`.
pub fn parse_reset_from_text(text: &str, now: i64) -> String {
    if let Some(secs) = extract_iso_reset(text, now) {
        let clamped = (secs - now).clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS);
        return format_timestamp(now + clamped);
    }
    if let Some(delta) = extract_retry_after_secs(text) {
        let clamped = delta.clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS);
        return format_timestamp(now + clamped);
    }
    format_timestamp(now + DEFAULT_COOLDOWN_SECS)
}

fn extract_iso_reset(text: &str, now: i64) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    for start in 0..=bytes.len() - 20 {
        let slice = &bytes[start..start + 20];
        if slice[4] == b'-'
            && slice[7] == b'-'
            && (slice[10] == b'T' || slice[10] == b't')
            && slice[13] == b':'
            && slice[16] == b':'
            && (slice[19] == b'Z' || slice[19] == b'z')
            && let Ok(candidate) = std::str::from_utf8(slice)
            && let Some(epoch) = pytext::parse_timestamp(candidate)
            && epoch > now
        {
            return Some(epoch);
        }
    }
    None
}

fn extract_retry_after_secs(text: &str) -> Option<i64> {
    let lower = text.to_ascii_lowercase();
    for needle in ["retry-after", "retry_after", "retry after"] {
        let mut offset = 0usize;
        while let Some(found) = lower[offset..].find(needle) {
            let mut pos = offset + found + needle.len();
            let rest = &lower[pos..];
            let trimmed = rest.trim_start_matches([':', '=', ' ', '\t']);
            let consumed = rest.len() - trimmed.len();
            pos += consumed;
            let digits: String = lower[pos..]
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if !digits.is_empty()
                && let Ok(value) = digits.parse::<i64>()
                && value > 0
            {
                return Some(value);
            }
            offset += found + needle.len();
        }
    }
    None
}

fn check_no_symlink_dir(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!("cooldown directory {} is a symlink", dir.display()));
            }
            if !meta.file_type().is_dir() {
                return Err(format!(
                    "cooldown directory {} is not a directory",
                    dir.display()
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot inspect {}: {error}", dir.display())),
    }
}

fn enforce_dir_0700(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|error| {
            format!("cannot set 0700 permissions on {}: {error}", dir.display())
        })?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn ensure_dir_0700(dir: &Path) -> Result<(), String> {
    check_no_symlink_dir(dir)?;
    if dir.exists() {
        return enforce_dir_0700(dir);
    }
    if let Some(parent) = dir.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        builder.mode(0o700);
    }
    match builder.create(dir) {
        Ok(()) => enforce_dir_0700(dir),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            check_no_symlink_dir(dir)?;
            enforce_dir_0700(dir)
        }
        Err(error) => Err(format!("cannot create {}: {error}", dir.display())),
    }
}

fn check_no_symlink_file(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!("cooldown ledger {} is a symlink", path.display()));
            }
            if !meta.file_type().is_file() {
                return Err(format!(
                    "cooldown ledger {} is not a regular file",
                    path.display()
                ));
            }
            Ok(Some(meta))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot inspect {}: {error}", path.display())),
    }
}

/// Guard for an OS kernel advisory file lock (`File::try_lock`).
///
/// Dropping the inner file handle releases the lock atomically without unlinking
/// the lock file, avoiding stale-lock unlink/reclaim TOCTOU races.
pub struct LockGuard {
    _file: fs::File,
}

fn remove_legacy_lock_dir(lock_path: &Path) -> Result<(), String> {
    let parent = lock_path
        .parent()
        .ok_or_else(|| format!("lock {} has no parent", lock_path.display()))?;
    let name = lock_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("lock");
    let aside = parent.join(format!(
        ".{name}.legacy.{}.{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    match fs::rename(lock_path, &aside) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&aside);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot replace legacy lock directory {}: {error}",
            lock_path.display()
        )),
    }
}

fn open_lock_file(lock_path: &Path, label: &str) -> Result<fs::File, String> {
    match fs::symlink_metadata(lock_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("{label} lock {} is a symlink", lock_path.display()));
        }
        Ok(meta) if meta.file_type().is_dir() => {
            remove_legacy_lock_dir(lock_path)?;
        }
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(format!(
                "{label} lock {} is not a regular file",
                lock_path.display()
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "cannot inspect {label} lock {}: {error}",
                lock_path.display()
            ));
        }
    }
    let mut open = OpenOptions::new();
    open.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        open.mode(0o600);
    }
    let file = open
        .open(lock_path)
        .map_err(|error| format!("cannot open {label} lock {}: {error}", lock_path.display()))?;
    let path_meta = fs::symlink_metadata(lock_path).map_err(|error| {
        format!(
            "cannot inspect {label} lock {}: {error}",
            lock_path.display()
        )
    })?;
    if path_meta.file_type().is_symlink() || !path_meta.file_type().is_file() {
        return Err(format!(
            "{label} lock {} is not a regular file",
            lock_path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let file_meta = file.metadata().map_err(|error| {
            format!(
                "cannot inspect {label} lock handle {}: {error}",
                lock_path.display()
            )
        })?;
        if file_meta.dev() != path_meta.dev() || file_meta.ino() != path_meta.ino() {
            return Err(format!(
                "{label} lock {} changed during open",
                lock_path.display()
            ));
        }
        let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// Acquire an OS kernel advisory file lock (`File::try_lock`) with `0600` mode
/// on Unix, symlink refusal, and legacy lock-directory migration.
pub fn acquire_dir_lock(lock_path: &Path, label: &str) -> Result<LockGuard, String> {
    acquire_file_lock_with_timeout(lock_path, label, Duration::from_millis(LOCK_WAIT_MS))
}

fn acquire_file_lock_with_timeout(
    lock_path: &Path,
    label: &str,
    timeout: Duration,
) -> Result<LockGuard, String> {
    let deadline = Instant::now() + timeout;
    let file = open_lock_file(lock_path, label)?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(LockGuard { _file: file }),
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "timed out waiting for {label} lock {}",
                        lock_path.display()
                    ));
                }
                std::thread::sleep(Duration::from_millis(LOCK_POLL_MS));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(format!(
                    "cannot acquire {label} lock {}: {error}",
                    lock_path.display()
                ));
            }
        }
    }
}

fn acquire_lock(ledger: &Path) -> Result<LockGuard, String> {
    let parent = ledger
        .parent()
        .ok_or_else(|| format!("cooldown ledger {} has no parent", ledger.display()))?;
    ensure_dir_0700(parent)?;
    acquire_dir_lock(&parent.join("quota-cooldowns.lock"), "cooldown")
}

fn load_entries(path: &Path, now: i64) -> Result<BTreeMap<String, CooldownEntry>, String> {
    if let Some(parent) = path.parent() {
        check_no_symlink_dir(parent)?;
    }
    let Some(meta) = check_no_symlink_file(path)? else {
        return Ok(BTreeMap::new());
    };
    if meta.len() > MAX_LEDGER_BYTES {
        eprintln!(
            "cooldown: {} exceeds {} bytes; ignoring corrupt/oversized ledger",
            path.display(),
            MAX_LEDGER_BYTES
        );
        return Ok(BTreeMap::new());
    }
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("cooldown: cannot read {}: {error}", path.display());
            return Ok(BTreeMap::new());
        }
    };
    let mut bytes = Vec::new();
    if let Err(error) = file.take(MAX_LEDGER_BYTES + 1).read_to_end(&mut bytes) {
        eprintln!("cooldown: cannot read {}: {error}", path.display());
        return Ok(BTreeMap::new());
    }
    if bytes.len() as u64 > MAX_LEDGER_BYTES {
        eprintln!(
            "cooldown: {} exceeds {} bytes; ignoring corrupt/oversized ledger",
            path.display(),
            MAX_LEDGER_BYTES
        );
        return Ok(BTreeMap::new());
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        eprintln!(
            "cooldown: {} is not valid UTF-8; treating as empty",
            path.display()
        );
        return Ok(BTreeMap::new());
    };
    let Some(Value::Object(root)) = pytext::loads(text) else {
        eprintln!(
            "cooldown: {} is corrupt JSON; treating as empty",
            path.display()
        );
        return Ok(BTreeMap::new());
    };
    if root.get("schema_version").and_then(Value::as_i64) != Some(SCHEMA_VERSION) {
        eprintln!(
            "cooldown: {} has unsupported schema_version; treating as empty",
            path.display()
        );
        return Ok(BTreeMap::new());
    }
    let Some(Value::Object(raw_entries)) = root.get("entries") else {
        return Ok(BTreeMap::new());
    };
    let mut active = BTreeMap::new();
    for (key, value) in raw_entries {
        let Some(obj) = value.as_object() else {
            continue;
        };
        let Some(reset_at) = obj.get("reset_at").and_then(Value::as_str) else {
            continue;
        };
        let Some(reset_epoch) = pytext::parse_timestamp(reset_at) else {
            continue;
        };
        if reset_epoch <= now {
            continue;
        }
        let reason = obj
            .get("reason")
            .and_then(Value::as_str)
            .map(sanitize_reason)
            .unwrap_or_else(|| "quota".to_string());
        let recorded_at = obj
            .get("recorded_at")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        active.insert(
            key.clone(),
            CooldownEntry {
                reset_at: reset_at.to_string(),
                reason,
                recorded_at,
            },
        );
    }
    Ok(active)
}

fn write_entries_atomic(
    path: &Path,
    entries: &BTreeMap<String, CooldownEntry>,
) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("cooldown ledger {} has no parent", path.display()))?;
    ensure_dir_0700(parent)?;
    let _ = check_no_symlink_file(path)?;
    let mut raw_entries = Map::new();
    for (key, entry) in entries {
        let mut obj = Map::new();
        obj.insert("reset_at".into(), Value::String(entry.reset_at.clone()));
        obj.insert("reason".into(), Value::String(entry.reason.clone()));
        obj.insert(
            "recorded_at".into(),
            Value::String(entry.recorded_at.clone()),
        );
        raw_entries.insert(key.clone(), Value::Object(obj));
    }
    let mut root = Map::new();
    root.insert("schema_version".into(), Value::from(SCHEMA_VERSION));
    root.insert("entries".into(), Value::Object(raw_entries));
    let rendered = format!(
        "{}\n",
        pyjson::dumps(
            &Value::Object(root),
            &DumpOpts {
                indent: Some(2),
                sort_keys: true,
                ..DumpOpts::default()
            }
        )
    );
    let pid = std::process::id();
    for _ in 0..128 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".quota-cooldowns.{pid}.{seq}.tmp"));
        let mut open = OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            open.mode(0o600);
        }
        let mut file = match open.open(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create {}: {error}", temp.display())),
        };
        let written = file
            .write_all(rendered.as_bytes())
            .and_then(|()| file.flush())
            .map_err(|error| format!("cannot write {}: {error}", temp.display()));
        drop(file);
        if let Err(problem) = written {
            let _ = fs::remove_file(&temp);
            return Err(problem);
        }
        if let Err(error) = check_no_symlink_file(path) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        if let Err(error) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            return Err(format!("cannot replace {}: {error}", path.display()));
        }
        return Ok(());
    }
    Err(format!(
        "cannot create temporary file next to {}",
        path.display()
    ))
}

/// Check whether `key` is currently in cooldown.
pub fn check(key: &str, ignore_flag: bool) -> Result<Option<CooldownEntry>, String> {
    validate_key(key)?;
    if is_ignored(ignore_flag) {
        return Ok(None);
    }
    let path = ledger_path()?;
    let entries = load_entries(&path, now_epoch())?;
    Ok(entries.get(key).cloned())
}

/// Record a cooldown entry for `key` at an explicit path (useful for unit tests).
pub fn set_at(
    path: &Path,
    key: &str,
    reason: &str,
    hint_text: Option<&str>,
    duration_secs: Option<i64>,
    now: i64,
) -> Result<CooldownEntry, String> {
    validate_key(key)?;
    let _guard = acquire_lock(path)?;
    let mut entries = load_entries(path, now)?;
    let reset_at = match duration_secs {
        Some(secs) => format_timestamp(now + secs.clamp(MIN_COOLDOWN_SECS, MAX_COOLDOWN_SECS)),
        None => parse_reset_from_text(hint_text.unwrap_or(reason), now),
    };
    let entry = CooldownEntry {
        reset_at,
        reason: sanitize_reason(reason),
        recorded_at: format_timestamp(now),
    };
    entries.insert(key.to_string(), entry.clone());
    write_entries_atomic(path, &entries)?;
    Ok(entry)
}

/// Record a cooldown entry for `key` in the configured ledger.
pub fn set(
    key: &str,
    reason: &str,
    hint_text: Option<&str>,
    duration_secs: Option<i64>,
) -> Result<CooldownEntry, String> {
    let path = ledger_path()?;
    set_at(&path, key, reason, hint_text, duration_secs, now_epoch())
}

/// Best-effort cooldown recording for runtime paths whose audit log is primary.
pub fn set_best_effort(key: &str, reason: &str, hint_text: Option<&str>) {
    if let Err(problem) = set(key, reason, hint_text, None) {
        eprintln!("cooldown: failed to record {key}: {problem}");
    }
}

/// Clear one entry (or all entries if `key` is `None`).
pub fn clear(key: Option<&str>) -> Result<(), String> {
    if let Some(target) = key {
        validate_key(target)?;
    }
    let path = ledger_path()?;
    let _guard = acquire_lock(&path)?;
    match key {
        Some(target) => {
            let mut entries = load_entries(&path, now_epoch())?;
            entries.remove(target);
            write_entries_atomic(&path, &entries)?;
        }
        None => {
            if check_no_symlink_file(&path)?.is_some() {
                fs::remove_file(&path)
                    .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp {
        path: PathBuf,
    }

    impl Temp {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "ds-cooldown-unit-{}-{tag}-{}",
                std::process::id(),
                TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("temp dir");
            Self { path }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn roundtrips_timestamp_formatting_and_parsing() {
        for epoch in [0i64, 1_700_000_000, 1_767_225_600, 1_798_502_400] {
            let iso = format_timestamp(epoch);
            assert_eq!(pytext::parse_timestamp(&iso), Some(epoch), "{iso}");
        }
    }

    #[test]
    fn parses_iso_and_retry_after_and_clamps_bounds() {
        let now = pytext::parse_timestamp("2026-12-29T12:00:00Z").unwrap();
        assert_eq!(
            parse_reset_from_text("quota exceeded; reset at 2026-12-29T12:30:00Z", now),
            "2026-12-29T12:30:00Z"
        );
        assert_eq!(
            parse_reset_from_text("Retry-After: 120", now),
            "2026-12-29T12:02:00Z"
        );
        // Clamp below minimum (60s) and above maximum (86400s).
        assert_eq!(
            parse_reset_from_text("retry-after: 5", now),
            "2026-12-29T12:01:00Z"
        );
        assert_eq!(
            parse_reset_from_text("retry-after: 999999", now),
            "2026-12-30T12:00:00Z"
        );
        // Default 900s.
        assert_eq!(
            parse_reset_from_text("provider.go-limit", now),
            "2026-12-29T12:15:00Z"
        );
    }

    #[test]
    fn quota_reason_excludes_cost_and_auth() {
        assert!(is_quota_reason("provider.go-limit"));
        assert!(is_quota_reason("usage_limit"));
        assert!(is_quota_reason("HTTP 429 Too Many Requests"));
        assert!(is_quota_reason("rate limit exceeded"));
        assert!(!is_quota_reason("cost: 0.01"));
        assert!(!is_quota_reason("dsclass failed (exit 1)"));
        assert!(!is_quota_reason("provider.auth: bad key"));
        assert!(!is_quota_reason("model mismatch 1429"));
    }

    #[test]
    fn atomic_0600_write_auto_expiry_and_corrupt_recovery() {
        let t = Temp::new("rw");
        let ledger = t.path.join("ds-skills/quota-cooldowns.json");
        let now = pytext::parse_timestamp("2026-12-29T12:00:00Z").unwrap();
        let entry = set_at(
            &ledger,
            "impl:deepseek",
            "provider.go-limit",
            None,
            Some(120),
            now,
        )
        .expect("set");
        assert_eq!(entry.reset_at, "2026-12-29T12:02:00Z");
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&ledger).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Active at now + 60, expired at now + 120.
        assert!(
            load_entries(&ledger, now + 60)
                .unwrap()
                .contains_key("impl:deepseek")
        );
        assert!(load_entries(&ledger, now + 120).unwrap().is_empty());
        // Corrupt JSON recovers safely to empty.
        fs::write(&ledger, "{not json").unwrap();
        assert!(load_entries(&ledger, now).unwrap().is_empty());
        // Oversized (>256 KiB) recovers safely to empty.
        let big = vec![b'x'; MAX_LEDGER_BYTES as usize + 1];
        fs::write(&ledger, big).unwrap();
        assert!(load_entries(&ledger, now).unwrap().is_empty());
    }

    #[test]
    fn refuses_symlink_ledger_and_reclaims_stale_pid_lock() {
        let t = Temp::new("sym");
        let dir = t.path.join("ds-skills");
        fs::create_dir_all(&dir).unwrap();
        let target = t.path.join("target.json");
        fs::write(&target, "{\"schema_version\":1,\"entries\":{}}\n").unwrap();
        let ledger = dir.join("quota-cooldowns.json");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &ledger).unwrap();
            assert!(load_entries(&ledger, now_epoch()).is_err());
            fs::remove_file(&ledger).unwrap();
        }

        let lock = dir.join("quota-cooldowns.lock");
        // Symlink lock file is refused.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, &lock).unwrap();
            assert!(acquire_dir_lock(&lock, "cooldown").is_err());
            fs::remove_file(&lock).unwrap();
        }

        // Legacy lock directory is replaced cleanly by a regular 0600 lock file.
        fs::create_dir_all(&lock).unwrap();
        fs::write(lock.join("pid"), "999999\n").unwrap();
        let entry = set_at(
            &ledger,
            "impl:deepseek",
            "usage_limit",
            None,
            Some(300),
            now_epoch(),
        )
        .expect("legacy lock directory migrated");
        assert!(!entry.reset_at.is_empty());
        assert!(lock.is_file());
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn advisory_file_lock_contends_and_tightens_dir_mode() {
        let t = Temp::new("lockown");
        let dir = t.path.join("ds-skills");
        fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        ensure_dir_0700(&dir).unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let lock = dir.join("quota-cooldowns.lock");
        let guard = acquire_dir_lock(&lock, "cooldown").unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Second acquisition times out while the first guard holds the OS lock.
        let err = acquire_file_lock_with_timeout(&lock, "cooldown", Duration::from_millis(60))
            .err()
            .expect("second lock must block");
        assert!(err.contains("timed out"), "{err}");

        // A waiting thread acquires only after the guard is dropped.
        let lock_clone = lock.clone();
        let acquired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let acquired_clone = std::sync::Arc::clone(&acquired);
        let waiter = std::thread::spawn(move || {
            let _second = acquire_dir_lock(&lock_clone, "cooldown").expect("waiter acquires");
            acquired_clone.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !acquired.load(Ordering::SeqCst),
            "waiter must not acquire while guard is held"
        );
        drop(guard);
        waiter.join().unwrap();
        assert!(acquired.load(Ordering::SeqCst));
        // Dropping the guard preserves the lock file (no unlink TOCTOU).
        assert!(lock.is_file());
    }
}
