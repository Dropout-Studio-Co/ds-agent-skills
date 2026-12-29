#!/usr/bin/env python3
"""Deterministic, read-only T3 Code active-thread exclusion resolver for ds-storage-audit.

Discovers active, unsettled T3 Code threads (parent, child, and multi-device) from local
T3 Code state and/or an optional MCP t3_thread_list JSON handoff, and emits deterministic
JSON listing every workspace, git worktree, branch, cache pattern, and T3 metadata path
that must be excluded from storage cleanup recommendations.

Fails safe: if T3 Code state is missing, unreadable, corrupt, or ambiguous, emits
`fail_safe: true` and protects all T3 Code state plus any ambiguous workspaces.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sqlite3
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

SCHEMA_VERSION = 1

NON_TERMINAL_STATUSES = frozenset({
    "active",
    "in_progress",
    "pending",
    "preparing",
    "queued",
    "running",
    "starting",
    "waiting",
})

TERMINAL_STATUSES = frozenset({
    "cancelled",
    "completed",
    "failed",
    "idle",
    "interrupted",
    "rolled_back",
})

WORKSPACE_CACHE_PATTERNS = (
    "*.lock",
    "*.log",
    "*.sqlite",
    "*.sqlite-journal",
    "*.sqlite-shm",
    "*.sqlite-wal",
    ".env*",
    ".git",
    ".next",
    ".nuxt",
    ".pytest_cache",
    ".svelte-kit",
    ".turbo",
    ".venv",
    ".vite",
    ".wrangler",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "target",
)

_WIN_DRIVE_RE = re.compile(r"^([A-Za-z]):(?:[/\\](.*))?$")


def is_windows_path(path_str: str) -> bool:
    s = path_str.strip()
    return bool(
        _WIN_DRIVE_RE.match(s)
        or s.startswith("\\\\")
        or s.startswith("//")
        or s.startswith("\\\\?\\")
    )


def is_absolute_normalized(norm_path: str) -> bool:
    return bool(norm_path) and (norm_path.startswith("/") or is_windows_path(norm_path))


def normalize_path(raw: str) -> str:
    """Normalize a POSIX or Windows path lexically to forward-slash canonical form."""
    s = raw.strip()
    if not s:
        return ""
    if s.startswith("\\\\?\\UNC\\") or s.startswith("//?/UNC/"):
        s = "//" + s[8:]
    elif s.startswith("\\\\?\\") or s.startswith("//?/"):
        s = s[4:]

    m = _WIN_DRIVE_RE.match(s)
    if m:
        drive = m.group(1).upper()
        rest = (m.group(2) or "").replace("\\", "/")
        parts = _collapse_segments(rest.split("/"), absolute=True)
        return f"{drive}:/" + "/".join(parts)

    if s.startswith("\\\\") or s.startswith("//"):
        rest = s.replace("\\", "/").lstrip("/")
        parts = _collapse_segments(rest.split("/"), absolute=True)
        return "//" + "/".join(parts)

    if s.startswith("/"):
        parts = _collapse_segments(s.split("/"), absolute=True)
        return "/" + "/".join(parts)

    parts = _collapse_segments(s.replace("\\", "/").split("/"), absolute=False)
    return "/".join(parts) or "."


def _collapse_segments(raw_parts: list[str], absolute: bool) -> list[str]:
    out: list[str] = []
    for part in raw_parts:
        if not part or part == ".":
            continue
        if part == "..":
            if out and out[-1] != "..":
                out.pop()
            elif not absolute:
                out.append("..")
        else:
            out.append(part)
    return out


def _compare_key(norm_path: str) -> str:
    if is_windows_path(norm_path) or sys.platform == "darwin":
        return norm_path.lower()
    return norm_path


def _add_protected(target_set: set[str], raw_path: str) -> None:
    """Insert normalized lexical path and, if existing on disk, its normalized realpath."""
    norm = normalize_path(raw_path)
    if not norm:
        return
    target_set.add(norm)
    try:
        if raw_path and os.path.exists(raw_path):
            real = normalize_path(os.path.realpath(raw_path))
            if real:
                target_set.add(real)
    except OSError:
        pass


def is_path_protected(candidate: str, protected_paths: list[str]) -> tuple[bool, str | None]:
    """Return (True, matching_protected_path) if candidate equals or sits inside a protected path."""
    candidates: list[str] = []
    norm_cand = normalize_path(candidate)
    if norm_cand:
        candidates.append(norm_cand)
    try:
        if candidate and os.path.exists(candidate):
            real = normalize_path(os.path.realpath(candidate))
            if real and real not in candidates:
                candidates.append(real)
    except OSError:
        pass

    for cand in candidates:
        cand_key = _compare_key(cand)
        for prot in protected_paths:
            prot_norm = normalize_path(prot)
            if not prot_norm:
                continue
            prot_key = _compare_key(prot_norm)
            if cand_key == prot_key:
                return True, prot_norm
            prefix = prot_key if prot_key.endswith("/") else prot_key + "/"
            if cand_key.startswith(prefix):
                return True, prot_norm
    return False, None


def default_t3_dir() -> Path:
    for env_key in ("T3_DATA_DIR", "T3_HOME"):
        val = os.environ.get(env_key, "").strip()
        if val:
            return Path(val).expanduser()
    return Path.home() / ".t3"


def discover_platform_t3_dirs() -> list[str]:
    """Discover OS-specific T3 Code desktop app data/cache directories that exist."""
    home = Path.home()
    candidates: list[Path] = []
    if sys.platform == "darwin":
        candidates.extend([
            home / "Library" / "Application Support" / "t3code-v2",
            home / "Library" / "Application Support" / "T3 Code",
            home / "Library" / "Caches" / "t3code-v2",
            home / "Library" / "Caches" / "T3 Code",
        ])
    elif sys.platform == "win32":
        appdata = os.environ.get("APPDATA", "")
        localappdata = os.environ.get("LOCALAPPDATA", "")
        if appdata:
            candidates.extend([
                Path(appdata) / "t3code-v2",
                Path(appdata) / "t3code",
                Path(appdata) / "T3 Code",
            ])
        if localappdata:
            candidates.extend([
                Path(localappdata) / "t3code-v2",
                Path(localappdata) / "t3code-updater",
                Path(localappdata) / "T3 Code",
            ])
    else:
        xdg_config = Path(os.environ.get("XDG_CONFIG_HOME") or (home / ".config"))
        xdg_data = Path(os.environ.get("XDG_DATA_HOME") or (home / ".local" / "share"))
        xdg_cache = Path(os.environ.get("XDG_CACHE_HOME") or (home / ".cache"))
        candidates.extend([
            xdg_config / "t3code-v2",
            xdg_data / "t3code-v2",
            xdg_cache / "t3code-v2",
        ])
    found: set[str] = set()
    for p in candidates:
        if p.exists():
            _add_protected(found, str(p))
    return sorted(found)


def find_sqlite_db(t3_dir: Path) -> Path | None:
    for rel in (
        Path("userdata") / "statev2.sqlite",
        Path("statev2.sqlite"),
        Path("userdata") / "state.sqlite",
        Path("state.sqlite"),
    ):
        candidate = t3_dir / rel
        if candidate.is_file():
            return candidate
    return None


def _parse_iso_ts(value: Any) -> datetime | None:
    if not value or not isinstance(value, str):
        return None
    s = value.strip()
    if s.endswith("Z") or s.endswith("z"):
        s = s[:-1] + "+00:00"
    try:
        dt = datetime.fromisoformat(s)
        return dt if dt.tzinfo is not None else dt.replace(tzinfo=timezone.utc)
    except ValueError:
        return None


def _is_settled(settled_at: Any, settled_override: Any, unsettled_at: Any) -> bool:
    if str(settled_override or "").strip().lower() == "unsettled":
        return False
    if not settled_at:
        return False
    if unsettled_at:
        dt_settled = _parse_iso_ts(settled_at)
        dt_unsettled = _parse_iso_ts(unsettled_at)
        if dt_settled is not None and dt_unsettled is not None:
            if dt_unsettled > dt_settled:
                return False
        elif str(unsettled_at) > str(settled_at):
            return False
    return True


def _load_sqlite_state(
    db_path: Path,
    fail_safe_reasons: list[str],
) -> tuple[dict[str, dict[str, Any]], dict[str, dict[str, Any]], list[tuple[str, str]], set[str]]:
    """Read projects, threads, parent->child edges, and active-table thread IDs read-only."""
    projects: dict[str, dict[str, Any]] = {}
    threads: dict[str, dict[str, Any]] = {}
    edges: list[tuple[str, str]] = []
    active_signal_ids: set[str] = set()

    try:
        uri = f"{db_path.resolve().as_uri()}?mode=ro"
        conn = sqlite3.connect(uri, uri=True, timeout=2.0)
        conn.row_factory = sqlite3.Row
    except (sqlite3.Error, OSError, ValueError) as exc:
        fail_safe_reasons.append(f"unreadable T3 state database ({db_path.name}): {exc}")
        return projects, threads, edges, active_signal_ids

    try:
        cur = conn.cursor()
        tables = {
            r[0]
            for r in cur.execute(
                "SELECT name FROM sqlite_master WHERE type='table'"
            ).fetchall()
        }
        has_thread_table = (
            "orchestration_v2_projection_threads" in tables
            or "projection_threads" in tables
        )
        if not has_thread_table:
            fail_safe_reasons.append("T3 state database missing thread projection tables")
            return projects, threads, edges, active_signal_ids

        if "projection_projects" in tables:
            cols = {
                r[1] for r in cur.execute("PRAGMA table_info(projection_projects)").fetchall()
            }
            tracked_expr = (
                "tracked_folders_json" if "tracked_folders_json" in cols else "'[]'"
            )
            for row in cur.execute(
                f"SELECT project_id, title, workspace_root, {tracked_expr} AS tracked_folders_json "
                "FROM projection_projects"
            ):
                tracked: list[str] = []
                try:
                    raw_tracked = json.loads(row["tracked_folders_json"] or "[]")
                    if isinstance(raw_tracked, list):
                        for item in raw_tracked:
                            if isinstance(item, str) and item.strip():
                                tracked.append(normalize_path(item))
                            elif isinstance(item, dict) and isinstance(item.get("path"), str):
                                tracked.append(normalize_path(item["path"]))
                except json.JSONDecodeError:
                    fail_safe_reasons.append(
                        f"corrupt tracked_folders_json for project {row['project_id']}"
                    )
                projects[row["project_id"]] = {
                    "project_id": row["project_id"],
                    "title": row["title"],
                    "workspace_root": normalize_path(row["workspace_root"] or ""),
                    "tracked_folders": sorted(set(tracked)),
                }

        active_run_threads: set[str] = set()
        if "orchestration_v2_projection_runs" in tables:
            for row in cur.execute(
                "SELECT thread_id, status, completed_at FROM orchestration_v2_projection_runs"
            ):
                status = str(row["status"] or "").lower()
                if status in NON_TERMINAL_STATUSES or (
                    row["completed_at"] is None and status not in TERMINAL_STATUSES
                ):
                    active_run_threads.add(row["thread_id"])

        active_subagent_threads: set[str] = set()
        if "orchestration_v2_projection_subagents" in tables:
            for row in cur.execute(
                "SELECT thread_id, child_thread_id, status FROM orchestration_v2_projection_subagents"
            ):
                parent_id = row["thread_id"]
                child_id = row["child_thread_id"]
                if parent_id and child_id:
                    edges.append((parent_id, child_id))
                status = str(row["status"] or "").lower()
                if status in NON_TERMINAL_STATUSES:
                    if parent_id:
                        active_subagent_threads.add(parent_id)
                    if child_id:
                        active_subagent_threads.add(child_id)

        active_runtime_threads: set[str] = set()
        if "provider_session_runtime" in tables:
            for row in cur.execute("SELECT thread_id, status FROM provider_session_runtime"):
                if str(row["status"] or "").lower() in NON_TERMINAL_STATUSES:
                    active_runtime_threads.add(row["thread_id"])

        pending_settle: set[str] = set()
        if "pending_settle_scripts" in tables:
            for row in cur.execute("SELECT thread_id FROM pending_settle_scripts"):
                pending_settle.add(row["thread_id"])

        active_signal_ids = (
            active_run_threads | active_subagent_threads | active_runtime_threads | pending_settle
        )

        def _runtime_reasons(tid: str) -> list[str]:
            out: list[str] = []
            if tid in active_run_threads:
                out.append("active_run")
            if tid in active_subagent_threads:
                out.append("active_subagent")
            if tid in active_runtime_threads:
                out.append("active_runtime")
            if tid in pending_settle:
                out.append("pending_settle")
            return out

        if "orchestration_v2_projection_threads" in tables:
            for row in cur.execute(
                "SELECT thread_id, project_id, title, archived_at, deleted_at, payload_json "
                "FROM orchestration_v2_projection_threads"
            ):
                tid = row["thread_id"]
                try:
                    payload = json.loads(row["payload_json"])
                    if not isinstance(payload, dict):
                        raise ValueError("payload_json is not a JSON object")
                except (json.JSONDecodeError, ValueError) as exc:
                    fail_safe_reasons.append(f"corrupt thread payload for {tid}: {exc}")
                    payload = {}

                archived = bool(row["archived_at"] or payload.get("archivedAt"))
                deleted = bool(row["deleted_at"] or payload.get("deletedAt"))
                lineage = payload.get("lineage") if isinstance(payload.get("lineage"), dict) else {}
                parent_id = lineage.get("parentThreadId") or payload.get("parentThreadId")
                root_id = lineage.get("rootThreadId") or payload.get("rootThreadId")
                if parent_id:
                    edges.append((parent_id, tid))
                if root_id and root_id != tid:
                    edges.append((root_id, tid))

                reasons = _runtime_reasons(tid)
                if not archived and not deleted and not _is_settled(
                    payload.get("settledAt"),
                    payload.get("settledOverride"),
                    payload.get("unsettledAt"),
                ):
                    reasons.append("unsettled")

                threads[tid] = {
                    "thread_id": tid,
                    "project_id": row["project_id"] or payload.get("projectId"),
                    "title": row["title"] or payload.get("title") or "",
                    "branch": payload.get("branch"),
                    "worktree_path": normalize_path(payload.get("worktreePath") or ""),
                    "workspace_root": "",
                    "parent_thread_id": parent_id,
                    "root_thread_id": root_id,
                    "delegated_from": payload.get("delegatedFrom"),
                    "reasons": reasons,
                }

        if "projection_threads" in tables:
            cols = {
                r[1] for r in cur.execute("PRAGMA table_info(projection_threads)").fetchall()
            }
            opt_cols = [
                c
                for c in (
                    "branch",
                    "worktree_path",
                    "archived_at",
                    "deleted_at",
                    "settled_at",
                    "settled_override",
                    "unsettled_at",
                )
                if c in cols
            ]
            select_sql = ", ".join(["thread_id", "project_id", "title"] + opt_cols)
            for row in cur.execute(f"SELECT {select_sql} FROM projection_threads"):
                tid = row["thread_id"]
                if tid in threads:
                    continue
                archived = bool(row["archived_at"]) if "archived_at" in opt_cols else False
                deleted = bool(row["deleted_at"]) if "deleted_at" in opt_cols else False
                settled_at = row["settled_at"] if "settled_at" in opt_cols else None
                settled_override = (
                    row["settled_override"] if "settled_override" in opt_cols else None
                )
                unsettled_at = row["unsettled_at"] if "unsettled_at" in opt_cols else None
                reasons = _runtime_reasons(tid)
                if not archived and not deleted and not _is_settled(
                    settled_at, settled_override, unsettled_at
                ):
                    reasons.append("unsettled")
                threads[tid] = {
                    "thread_id": tid,
                    "project_id": row["project_id"],
                    "title": row["title"] or "",
                    "branch": row["branch"] if "branch" in opt_cols else None,
                    "worktree_path": normalize_path(
                        (row["worktree_path"] if "worktree_path" in opt_cols else None) or ""
                    ),
                    "workspace_root": "",
                    "parent_thread_id": None,
                    "root_thread_id": None,
                    "delegated_from": None,
                    "reasons": reasons,
                }
    except sqlite3.Error as exc:
        fail_safe_reasons.append(f"corrupt or unreadable T3 SQLite state: {exc}")
    finally:
        conn.close()

    return projects, threads, edges, active_signal_ids


def _load_threads_json(
    source: str,
    projects: dict[str, dict[str, Any]],
    threads: dict[str, dict[str, Any]],
    edges: list[tuple[str, str]],
    fail_safe_reasons: list[str],
) -> None:
    """Merge threads (and optional projects) from an MCP t3_thread_list JSON file or stdin."""
    try:
        raw_text = sys.stdin.read() if source == "-" else Path(source).read_text(encoding="utf-8")
        data = json.loads(raw_text)
    except (OSError, json.JSONDecodeError) as exc:
        fail_safe_reasons.append(f"unreadable or invalid threads JSON ({source}): {exc}")
        return

    if isinstance(data, list):
        thread_list = data
        project_list = []
    elif isinstance(data, dict) and isinstance(data.get("threads"), list):
        thread_list = data["threads"]
        project_list = data.get("projects") if isinstance(data.get("projects"), list) else []
    else:
        fail_safe_reasons.append("threads JSON must be a list or an object with a 'threads' list")
        return

    for proj in project_list:
        if not isinstance(proj, dict):
            continue
        pid = proj.get("projectId") or proj.get("project_id") or proj.get("id")
        if not pid:
            continue
        root = normalize_path(proj.get("workspaceRoot") or proj.get("workspace_root") or "")
        existing = projects.get(
            pid, {"project_id": pid, "title": "", "workspace_root": "", "tracked_folders": []}
        )
        if root:
            existing["workspace_root"] = root
        if proj.get("title"):
            existing["title"] = proj["title"]
        projects[pid] = existing

    for entry in thread_list:
        if not isinstance(entry, dict):
            fail_safe_reasons.append("malformed non-object entry in threads JSON")
            continue
        tid = entry.get("threadId") or entry.get("thread_id") or entry.get("id")
        if not tid:
            fail_safe_reasons.append("thread entry missing threadId in threads JSON")
            continue

        archived = bool(entry.get("archivedAt") or entry.get("archived_at") or entry.get("archived"))
        deleted = bool(entry.get("deletedAt") or entry.get("deleted_at"))
        status = str(entry.get("status") or "").lower()
        pending_tasks = entry.get("pendingBackgroundTasks") or []
        if not isinstance(pending_tasks, list):
            pending_tasks = []

        lineage = entry.get("lineage") if isinstance(entry.get("lineage"), dict) else {}
        parent_id = (
            entry.get("parentThreadId")
            or entry.get("parent_thread_id")
            or lineage.get("parentThreadId")
            or lineage.get("parent_thread_id")
        )
        root_id = (
            entry.get("rootThreadId")
            or entry.get("root_thread_id")
            or lineage.get("rootThreadId")
            or lineage.get("root_thread_id")
        )
        delegated_from = entry.get("delegatedFrom") or entry.get("delegated_from")

        if parent_id:
            edges.append((parent_id, tid))
        if root_id and root_id != tid:
            edges.append((root_id, tid))
        for task in pending_tasks:
            if isinstance(task, dict) and task.get("childThreadId"):
                edges.append((tid, task["childThreadId"]))

        reasons: list[str] = []
        if status in NON_TERMINAL_STATUSES:
            reasons.append(f"status:{status}")
        if pending_tasks:
            reasons.append("pending_background_tasks")
        if not archived and not deleted and not _is_settled(
            entry.get("settledAt") or entry.get("settled_at"),
            entry.get("settledOverride") or entry.get("settled_override"),
            entry.get("unsettledAt") or entry.get("unsettled_at"),
        ):
            reasons.append("unsettled")

        wt = normalize_path(entry.get("worktreePath") or entry.get("worktree_path") or "")
        ws = normalize_path(entry.get("workspaceRoot") or entry.get("workspace_root") or "")

        if tid in threads:
            merged = threads[tid]
            merged["reasons"] = sorted(set(merged["reasons"] + reasons))
            if wt and not merged["worktree_path"]:
                merged["worktree_path"] = wt
            if ws and not merged["workspace_root"]:
                merged["workspace_root"] = ws
            if not merged["project_id"] and (entry.get("projectId") or entry.get("project_id")):
                merged["project_id"] = entry.get("projectId") or entry.get("project_id")
            if not merged["branch"] and entry.get("branch"):
                merged["branch"] = entry.get("branch")
            if not merged["parent_thread_id"] and parent_id:
                merged["parent_thread_id"] = parent_id
            if not merged["root_thread_id"] and root_id:
                merged["root_thread_id"] = root_id
            if not merged["delegated_from"] and delegated_from:
                merged["delegated_from"] = delegated_from
        else:
            threads[tid] = {
                "thread_id": tid,
                "project_id": entry.get("projectId") or entry.get("project_id"),
                "title": entry.get("title") or "",
                "branch": entry.get("branch"),
                "worktree_path": wt,
                "workspace_root": ws,
                "parent_thread_id": parent_id,
                "root_thread_id": root_id,
                "delegated_from": delegated_from,
                "reasons": sorted(set(reasons)),
            }


def _gitdir_fallback_main_root(path_str: str) -> str | None:
    """Pure-Python fallback: resolve main repo root from a linked worktree's .git file."""
    git_marker = Path(path_str) / ".git"
    if git_marker.is_dir():
        return normalize_path(path_str)
    if not git_marker.is_file():
        return None
    try:
        text = git_marker.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return None
    if not text.lower().startswith("gitdir:"):
        return None
    raw_gitdir = text.split(":", 1)[1].strip()
    gitdir_path = Path(raw_gitdir)
    if not gitdir_path.is_absolute():
        gitdir_path = (Path(path_str) / gitdir_path).resolve()
    # Linked worktree gitdir lives at <main_repo>/.git/worktrees/<slug>
    if gitdir_path.parent.name == "worktrees" and gitdir_path.parent.parent.name == ".git":
        return normalize_path(str(gitdir_path.parent.parent.parent))
    commondir_file = gitdir_path / "commondir"
    if commondir_file.is_file():
        try:
            common_rel = commondir_file.read_text(encoding="utf-8", errors="replace").strip()
            common_path = (gitdir_path / common_rel).resolve()
            if common_path.name == ".git":
                return normalize_path(str(common_path.parent))
        except OSError:
            pass
    return None


def _git_worktree_info(path_str: str) -> tuple[str | None, list[tuple[str, str | None]], bool]:
    """Return (main_repo_root, [(worktree_path, branch_name), ...], probe_failed)."""
    if not path_str or not os.path.isdir(path_str):
        return None, [], False
    has_git = (Path(path_str) / ".git").exists()
    kwargs: dict[str, Any] = {
        "capture_output": True,
        "text": True,
        "encoding": "utf-8",
        "errors": "replace",
        "timeout": 5,
        "check": False,
    }
    if sys.platform == "win32":
        kwargs["creationflags"] = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    try:
        proc = subprocess.run(
            ["git", "-C", path_str, "worktree", "list", "--porcelain"],
            **kwargs,
        )
    except (OSError, subprocess.SubprocessError):
        fallback_root = _gitdir_fallback_main_root(path_str) if has_git else None
        return fallback_root, [], has_git and fallback_root is None
    if proc.returncode != 0:
        fallback_root = _gitdir_fallback_main_root(path_str) if has_git else None
        return fallback_root, [], has_git and fallback_root is None

    entries: list[tuple[str, str | None]] = []
    cur_wt: str | None = None
    cur_branch: str | None = None
    for line in proc.stdout.splitlines():
        if line.startswith("worktree "):
            if cur_wt is not None:
                entries.append((cur_wt, cur_branch))
            cur_wt = normalize_path(line[len("worktree "):])
            cur_branch = None
        elif line.startswith("branch "):
            ref = line[len("branch "):].strip()
            cur_branch = ref[len("refs/heads/"):] if ref.startswith("refs/heads/") else ref
        elif not line.strip():
            if cur_wt is not None:
                entries.append((cur_wt, cur_branch))
                cur_wt = None
                cur_branch = None
    if cur_wt is not None:
        entries.append((cur_wt, cur_branch))

    main_root = entries[0][0] if entries else None
    return main_root, entries, False


def resolve_exclusions(
    t3_dir: Path | None = None,
    threads_json: str | None = None,
    use_git: bool = True,
    check_paths: list[str] | None = None,
) -> dict[str, Any]:
    explicit_t3_dir = t3_dir is not None
    resolved_t3_dir = t3_dir if explicit_t3_dir else default_t3_dir()
    t3_dir_norm = normalize_path(str(resolved_t3_dir))
    fail_safe_reasons: list[str] = []

    projects: dict[str, dict[str, Any]] = {}
    threads: dict[str, dict[str, Any]] = {}
    edges: list[tuple[str, str]] = []
    active_signal_ids: set[str] = set()

    db_path = find_sqlite_db(resolved_t3_dir)
    if db_path is not None:
        projects, threads, edges, active_signal_ids = _load_sqlite_state(
            db_path, fail_safe_reasons
        )
    elif threads_json is None:
        fail_safe_reasons.append(f"T3 state database not found under {t3_dir_norm}")

    if threads_json is not None:
        _load_threads_json(threads_json, projects, threads, edges, fail_safe_reasons)

    for orphan_tid in sorted(active_signal_ids - set(threads.keys())):
        fail_safe_reasons.append(
            f"active runtime/run/subagent row for {orphan_tid} has no matching thread record"
        )

    # Propagate active status across parent/child lineage.
    neighbors: dict[str, set[str]] = {}
    for parent_id, child_id in edges:
        neighbors.setdefault(parent_id, set()).add(child_id)
        neighbors.setdefault(child_id, set()).add(parent_id)

    active_ids: set[str] = {tid for tid, t in threads.items() if t["reasons"]}
    queue = list(active_ids)
    while queue:
        cur = queue.pop()
        for nbr in neighbors.get(cur, ()):
            if nbr not in active_ids and nbr in threads:
                active_ids.add(nbr)
                threads[nbr]["reasons"] = sorted(
                    set(threads[nbr]["reasons"] + ["active_lineage"])
                )
                queue.append(nbr)

    protected_workspaces: set[str] = set()
    protected_worktrees: set[str] = set()
    protected_git_roots: set[str] = set()
    protected_branches: set[str] = set()
    protected_t3_paths: set[str] = set()
    active_thread_records: list[dict[str, Any]] = []

    for tid in sorted(active_ids):
        t = threads[tid]
        proj = projects.get(t["project_id"] or "")
        ws_root = t["workspace_root"] or (proj["workspace_root"] if proj else "")
        wt_path = t["worktree_path"]

        if wt_path and not is_absolute_normalized(wt_path) and ws_root and is_absolute_normalized(ws_root):
            wt_path = normalize_path(f"{ws_root}/{wt_path}")

        if ws_root and not is_absolute_normalized(ws_root):
            fail_safe_reasons.append(f"active thread {tid} has non-absolute workspace_root: {ws_root}")
        if wt_path and not is_absolute_normalized(wt_path):
            fail_safe_reasons.append(f"active thread {tid} has non-absolute worktree_path: {wt_path}")

        if ws_root:
            _add_protected(protected_workspaces, ws_root)
        if proj:
            for folder in proj.get("tracked_folders", []):
                if folder:
                    _add_protected(protected_workspaces, folder)
        if wt_path:
            _add_protected(protected_worktrees, wt_path)
            _add_protected(protected_workspaces, wt_path)
        if t.get("branch"):
            protected_branches.add(str(t["branch"]))

        if not ws_root and not wt_path:
            fail_safe_reasons.append(f"active thread {tid} has no resolvable workspace path")

        if use_git:
            for probe_path in [p for p in (wt_path, ws_root) if p]:
                main_root, wt_entries, probe_failed = _git_worktree_info(probe_path)
                if probe_failed and not ws_root:
                    fail_safe_reasons.append(
                        f"git worktree resolution failed for active worktree {probe_path}"
                    )
                if main_root:
                    _add_protected(protected_git_roots, main_root)
                    _add_protected(protected_workspaces, main_root)
                for entry_path, entry_branch in wt_entries:
                    if wt_path and _compare_key(entry_path) == _compare_key(wt_path):
                        _add_protected(protected_worktrees, entry_path)
                        if entry_branch:
                            protected_branches.add(entry_branch)
                    elif t.get("branch") and entry_branch == t["branch"]:
                        _add_protected(protected_worktrees, entry_path)
                        _add_protected(protected_workspaces, entry_path)
                        protected_branches.add(entry_branch)

        active_thread_records.append({
            "branch": t.get("branch"),
            "delegated_from": t.get("delegated_from"),
            "parent_thread_id": t.get("parent_thread_id"),
            "project_id": t.get("project_id"),
            "reasons": sorted(set(t["reasons"])),
            "root_thread_id": t.get("root_thread_id"),
            "thread_id": tid,
            "title": t.get("title") or "",
            "workspace_root": ws_root or None,
            "worktree_path": wt_path or None,
        })

    fail_safe = bool(fail_safe_reasons)
    platform_t3_dirs = [] if explicit_t3_dir else discover_platform_t3_dirs()

    if fail_safe:
        _add_protected(protected_t3_paths, str(resolved_t3_dir))
        for sub in ("userdata", "worktrees", "scratch", "runtime", "workflows", "caches"):
            _add_protected(protected_t3_paths, str(resolved_t3_dir / sub))
        protected_t3_paths.update(platform_t3_dirs)
        for proj in projects.values():
            if proj.get("workspace_root"):
                _add_protected(protected_workspaces, proj["workspace_root"])
            for folder in proj.get("tracked_folders", []):
                if folder:
                    _add_protected(protected_workspaces, folder)
    elif active_thread_records:
        for sub in ("userdata", "runtime", "workflows", "caches"):
            _add_protected(protected_t3_paths, str(resolved_t3_dir / sub))
        protected_t3_paths.update(platform_t3_dirs)

    protected_paths = sorted(
        protected_workspaces | protected_worktrees | protected_git_roots | protected_t3_paths
    )

    result: dict[str, Any] = {
        "active_threads": active_thread_records,
        "fail_safe": fail_safe,
        "fail_safe_reasons": sorted(set(fail_safe_reasons)),
        "protected_branches": sorted(protected_branches),
        "protected_git_roots": sorted(protected_git_roots),
        "protected_paths": protected_paths,
        "protected_t3_paths": sorted(protected_t3_paths),
        "protected_workspace_cache_patterns": list(WORKSPACE_CACHE_PATTERNS),
        "protected_workspaces": sorted(protected_workspaces),
        "protected_worktrees": sorted(protected_worktrees),
        "schema_version": SCHEMA_VERSION,
        "sources": {
            "sqlite_db": normalize_path(str(db_path)) if db_path else None,
            "threads_json": (
                "-"
                if threads_json == "-"
                else (normalize_path(threads_json) if threads_json else None)
            ),
        },
        "t3_dir": t3_dir_norm,
    }

    if check_paths:
        checks = []
        for raw_candidate in check_paths:
            excluded, matched = is_path_protected(raw_candidate, protected_paths)
            checks.append({
                "excluded": excluded,
                "matched_rule": matched,
                "path": normalize_path(raw_candidate),
            })
        result["checked_paths"] = checks

    return result


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Emit deterministic JSON exclusions for active, unsettled T3 Code threads."
    )
    parser.add_argument(
        "--t3-dir",
        type=Path,
        default=None,
        help="Override T3 Code data directory (defaults to $T3_DATA_DIR, $T3_HOME, or ~/.t3).",
    )
    parser.add_argument(
        "--threads-json",
        default=None,
        help="Optional path to t3_thread_list JSON output (or '-' for stdin).",
    )
    parser.add_argument(
        "--no-git",
        action="store_true",
        help="Skip probing git worktree list --porcelain on resolved workspaces.",
    )
    parser.add_argument(
        "--check-path",
        action="append",
        default=[],
        help="Check whether a candidate path is excluded (repeatable).",
    )
    args = parser.parse_args(argv)
    result = resolve_exclusions(
        t3_dir=args.t3_dir,
        threads_json=args.threads_json,
        use_git=not args.no_git,
        check_paths=args.check_path or None,
    )
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
