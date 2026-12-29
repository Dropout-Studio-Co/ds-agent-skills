#!/usr/bin/env python3
"""Fixture and unit tests for skills/ds-storage-audit/scripts/t3-active-exclusions.py."""

from __future__ import annotations

import importlib.util
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "scripts" / "t3-active-exclusions.py"


def load_module():
    spec = importlib.util.spec_from_file_location("t3_active_exclusions", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


MOD = load_module()


def init_fixture_db(
    db_path: Path,
    projects: list[dict],
    threads: list[dict],
    runs: list[dict] | None = None,
    subagents: list[dict] | None = None,
    pending_settle: list[str] | None = None,
    legacy_threads: list[dict] | None = None,
    wal_mode: bool = False,
) -> None:
    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(db_path))
    cur = conn.cursor()
    if wal_mode:
        cur.execute("PRAGMA journal_mode=WAL")
    cur.executescript(
        """
        CREATE TABLE projection_projects (
            project_id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            workspace_root TEXT NOT NULL,
            tracked_folders_json TEXT NOT NULL DEFAULT '[]'
        );
        CREATE TABLE orchestration_v2_projection_threads (
            thread_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            title TEXT NOT NULL,
            archived_at TEXT,
            deleted_at TEXT,
            payload_json TEXT NOT NULL
        );
        CREATE TABLE projection_threads (
            thread_id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL,
            title TEXT NOT NULL,
            branch TEXT,
            worktree_path TEXT,
            archived_at TEXT,
            deleted_at TEXT,
            settled_at TEXT,
            settled_override TEXT,
            unsettled_at TEXT
        );
        CREATE TABLE orchestration_v2_projection_runs (
            run_id TEXT PRIMARY KEY,
            thread_id TEXT NOT NULL,
            status TEXT NOT NULL,
            completed_at TEXT
        );
        CREATE TABLE orchestration_v2_projection_subagents (
            subagent_id TEXT PRIMARY KEY,
            thread_id TEXT NOT NULL,
            child_thread_id TEXT,
            status TEXT NOT NULL
        );
        CREATE TABLE pending_settle_scripts (
            thread_id TEXT PRIMARY KEY,
            settled_at TEXT NOT NULL
        );
        """
    )
    for p in projects:
        cur.execute(
            "INSERT INTO projection_projects (project_id, title, workspace_root, tracked_folders_json) VALUES (?, ?, ?, ?)",
            (p["project_id"], p["title"], p["workspace_root"], json.dumps(p.get("tracked_folders", []))),
        )
    for t in threads:
        payload_str = t["payload"] if isinstance(t["payload"], str) else json.dumps(t["payload"])
        cur.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, archived_at, deleted_at, payload_json) VALUES (?, ?, ?, ?, ?, ?)",
            (
                t["thread_id"],
                t["project_id"],
                t["title"],
                t.get("archived_at"),
                t.get("deleted_at"),
                payload_str,
            ),
        )
    for lt in legacy_threads or []:
        cur.execute(
            "INSERT INTO projection_threads (thread_id, project_id, title, branch, worktree_path, archived_at, deleted_at, settled_at, settled_override, unsettled_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                lt["thread_id"],
                lt["project_id"],
                lt["title"],
                lt.get("branch"),
                lt.get("worktree_path"),
                lt.get("archived_at"),
                lt.get("deleted_at"),
                lt.get("settled_at"),
                lt.get("settled_override"),
                lt.get("unsettled_at"),
            ),
        )
    for r in runs or []:
        cur.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, status, completed_at) VALUES (?, ?, ?, ?)",
            (r["run_id"], r["thread_id"], r["status"], r.get("completed_at")),
        )
    for s in subagents or []:
        cur.execute(
            "INSERT INTO orchestration_v2_projection_subagents (subagent_id, thread_id, child_thread_id, status) VALUES (?, ?, ?, ?)",
            (s["subagent_id"], s["thread_id"], s.get("child_thread_id"), s["status"]),
        )
    for ps in pending_settle or []:
        cur.execute(
            "INSERT INTO pending_settle_scripts (thread_id, settled_at) VALUES (?, ?)",
            (ps, "2026-12-29T10:00:00Z"),
        )
    conn.commit()
    conn.close()


class TestT3ActiveExclusions(unittest.TestCase):
    def test_active_unsettled_excludes_workspace_worktree_caches_and_t3_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            t3_dir = root / ".t3"
            repo_dir = root / "work" / "alpha"
            wt_active = t3_dir / "worktrees" / "alpha" / "feat-live"
            wt_child = t3_dir / "worktrees" / "alpha" / "child-sub"
            repo_dir.mkdir(parents=True)
            wt_active.mkdir(parents=True)
            wt_child.mkdir(parents=True)

            init_fixture_db(
                t3_dir / "userdata" / "statev2.sqlite",
                projects=[
                    {"project_id": "proj-1", "title": "alpha", "workspace_root": str(repo_dir)},
                ],
                threads=[
                    {
                        "thread_id": "t-parent",
                        "project_id": "proj-1",
                        "title": "Active parent",
                        "payload": {
                            "settledAt": None,
                            "settledOverride": None,
                            "worktreePath": str(wt_active),
                            "branch": "feat/live",
                            "delegatedFrom": {"environmentId": "env-remote", "threadId": "remote-1"},
                        },
                    },
                    {
                        "thread_id": "t-child",
                        "project_id": "proj-1",
                        "title": "Child subagent",
                        "payload": {
                            "settledAt": "2026-12-29T10:00:00Z",
                            "settledOverride": "settled",
                            "worktreePath": str(wt_child),
                            "branch": "feat/child",
                            "lineage": {"parentThreadId": "t-parent", "rootThreadId": "t-parent"},
                        },
                    },
                ],
                subagents=[
                    {"subagent_id": "sub-1", "thread_id": "t-parent", "child_thread_id": "t-child", "status": "running"}
                ],
            )

            res = MOD.resolve_exclusions(
                t3_dir=t3_dir,
                use_git=False,
                check_paths=[
                    str(wt_active / "node_modules"),
                    str(wt_active / "target" / "debug"),
                    str(wt_child / ".svelte-kit"),
                    str(repo_dir / ".git"),
                    str(t3_dir / "userdata" / "statev2.sqlite"),
                    str(root / "work" / "unrelated-cache"),
                ],
            )

            self.assertFalse(res["fail_safe"])
            self.assertEqual([t["thread_id"] for t in res["active_threads"]], ["t-child", "t-parent"])
            self.assertIn("feat/live", res["protected_branches"])
            self.assertIn("node_modules", res["protected_workspace_cache_patterns"])
            self.assertIn("target", res["protected_workspace_cache_patterns"])
            self.assertIn(".svelte-kit", res["protected_workspace_cache_patterns"])
            self.assertIn(".wrangler", res["protected_workspace_cache_patterns"])
            # Explicit --t3-dir must not leak host platform T3 app dirs.
            for p in res["protected_t3_paths"]:
                self.assertTrue(
                    MOD.is_path_protected(p, [str(t3_dir)])[0],
                    f"unexpected host path leaked into explicit t3_dir run: {p}",
                )

            checks = {c["path"]: c["excluded"] for c in res["checked_paths"]}
            self.assertTrue(checks[MOD.normalize_path(str(wt_active / "node_modules"))])
            self.assertTrue(checks[MOD.normalize_path(str(wt_active / "target" / "debug"))])
            self.assertTrue(checks[MOD.normalize_path(str(wt_child / ".svelte-kit"))])
            self.assertTrue(checks[MOD.normalize_path(str(repo_dir / ".git"))])
            self.assertTrue(checks[MOD.normalize_path(str(t3_dir / "userdata" / "statev2.sqlite"))])
            self.assertFalse(checks[MOD.normalize_path(str(root / "work" / "unrelated-cache"))])

    def test_settled_only_threads_allowed_unless_sharing_active_workspace(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            t3_dir = root / ".t3"
            repo_settled = root / "work" / "done-repo"
            repo_shared = root / "work" / "shared-repo"
            wt_settled_own = t3_dir / "worktrees" / "done-repo" / "old-wt"
            wt_settled_sibling = t3_dir / "worktrees" / "shared-repo" / "old-sibling"
            wt_active_shared = t3_dir / "worktrees" / "shared-repo" / "live-wt"

            init_fixture_db(
                t3_dir / "userdata" / "statev2.sqlite",
                projects=[
                    {"project_id": "p-done", "title": "done", "workspace_root": str(repo_settled)},
                    {"project_id": "p-shared", "title": "shared", "workspace_root": str(repo_shared)},
                ],
                threads=[
                    {
                        "thread_id": "t-done",
                        "project_id": "p-done",
                        "title": "Done",
                        "payload": {
                            "settledAt": "2026-12-28T10:00:00Z",
                            "settledOverride": "settled",
                            "worktreePath": str(wt_settled_own),
                            "branch": "feat/old",
                        },
                    },
                    {
                        "thread_id": "t-settled-on-shared-root",
                        "project_id": "p-shared",
                        "title": "Settled on shared root",
                        "payload": {
                            "settledAt": "2026-12-28T10:00:00Z",
                            "settledOverride": "settled",
                            "worktreePath": str(wt_settled_sibling),
                            "branch": "feat/old-sibling",
                        },
                    },
                    {
                        "thread_id": "t-active-on-shared",
                        "project_id": "p-shared",
                        "title": "Active on shared",
                        "payload": {
                            "settledAt": None,
                            "settledOverride": None,
                            "worktreePath": str(wt_active_shared),
                            "branch": "feat/live-shared",
                        },
                    },
                ],
            )

            res = MOD.resolve_exclusions(
                t3_dir=t3_dir,
                use_git=False,
                check_paths=[
                    str(repo_settled),
                    str(wt_settled_own),
                    str(wt_settled_sibling),
                    str(repo_shared),
                    str(wt_active_shared),
                ],
            )

            self.assertFalse(res["fail_safe"])
            self.assertEqual([t["thread_id"] for t in res["active_threads"]], ["t-active-on-shared"])
            checks = {c["path"]: c["excluded"] for c in res["checked_paths"]}
            self.assertFalse(checks[MOD.normalize_path(str(repo_settled))])
            self.assertFalse(checks[MOD.normalize_path(str(wt_settled_own))])
            self.assertFalse(checks[MOD.normalize_path(str(wt_settled_sibling))])
            self.assertTrue(checks[MOD.normalize_path(str(repo_shared))])
            self.assertTrue(checks[MOD.normalize_path(str(wt_active_shared))])

    def test_settlement_overrides_timestamps_archives_legacy_and_runtime_signals(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            t3_dir = root / ".t3"
            ws = root / "work" / "proj"
            ws.mkdir(parents=True)
            init_fixture_db(
                t3_dir / "userdata" / "statev2.sqlite",
                projects=[{"project_id": "p1", "title": "proj", "workspace_root": str(ws)}],
                threads=[
                    {
                        "thread_id": "t-override-unsettled",
                        "project_id": "p1",
                        "title": "Override unsettled",
                        "payload": {
                            "settledAt": "2026-12-29T10:00:00Z",
                            "settledOverride": "UNSETTLED",
                        },
                    },
                    {
                        "thread_id": "t-reopened-offset",
                        "project_id": "p1",
                        "title": "Unsettled later across timezone offset",
                        "payload": {
                            "settledAt": "2026-12-29T10:00:00Z",
                            "unsettledAt": "2026-12-29T16:05:00+06:00",
                        },
                    },
                    {
                        "thread_id": "t-archived-idle",
                        "project_id": "p1",
                        "title": "Archived idle",
                        "archived_at": "2026-12-29T10:00:00Z",
                        "payload": {"settledAt": None},
                    },
                    {
                        "thread_id": "t-archived-running",
                        "project_id": "p1",
                        "title": "Archived but still running",
                        "archived_at": "2026-12-29T10:00:00Z",
                        "payload": {"settledAt": "2026-12-29T10:00:00Z"},
                    },
                    {
                        "thread_id": "t-pending-settle",
                        "project_id": "p1",
                        "title": "Pending settle script",
                        "payload": {"settledAt": "2026-12-29T10:00:00Z", "settledOverride": "settled"},
                    },
                ],
                legacy_threads=[
                    {
                        "thread_id": "t-legacy-active",
                        "project_id": "p1",
                        "title": "Legacy unsettled",
                        "settled_at": None,
                    },
                ],
                runs=[
                    {"run_id": "r1", "thread_id": "t-archived-running", "status": "running"},
                ],
                pending_settle=["t-pending-settle"],
            )
            res = MOD.resolve_exclusions(t3_dir=t3_dir, use_git=False)
            self.assertFalse(res["fail_safe"])
            active_ids = [t["thread_id"] for t in res["active_threads"]]
            self.assertEqual(
                active_ids,
                [
                    "t-archived-running",
                    "t-legacy-active",
                    "t-override-unsettled",
                    "t-pending-settle",
                    "t-reopened-offset",
                ],
            )
            self.assertNotIn("t-archived-idle", active_ids)

    def test_missing_corrupt_orphan_and_relative_paths_fail_safe(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            missing_dir = root / "missing-t3"
            res_missing = MOD.resolve_exclusions(t3_dir=missing_dir, use_git=False)
            self.assertTrue(res_missing["fail_safe"])
            self.assertTrue(res_missing["fail_safe_reasons"])
            self.assertIn(MOD.normalize_path(str(missing_dir)), res_missing["protected_paths"])

            corrupt_dir = root / "corrupt-t3"
            bad_db = corrupt_dir / "userdata" / "statev2.sqlite"
            bad_db.parent.mkdir(parents=True)
            bad_db.write_bytes(b"not a valid sqlite database")
            res_corrupt = MOD.resolve_exclusions(t3_dir=corrupt_dir, use_git=False)
            self.assertTrue(res_corrupt["fail_safe"])
            self.assertIn(MOD.normalize_path(str(corrupt_dir)), res_corrupt["protected_paths"])

            # Corrupt payload_json + orphan active run in SQLite.
            bad_payload_dir = root / "bad-payload-t3"
            init_fixture_db(
                bad_payload_dir / "userdata" / "statev2.sqlite",
                projects=[],
                threads=[{"thread_id": "t-bad", "project_id": "p1", "title": "Bad", "payload": "{not json"}],
                runs=[{"run_id": "r-orphan", "thread_id": "t-ghost", "status": "running"}],
            )
            res_bad_payload = MOD.resolve_exclusions(t3_dir=bad_payload_dir, use_git=False)
            self.assertTrue(res_bad_payload["fail_safe"])
            self.assertTrue(any("corrupt thread payload" in r for r in res_bad_payload["fail_safe_reasons"]))
            self.assertTrue(any("t-ghost" in r for r in res_bad_payload["fail_safe_reasons"]))

            # Ambiguous active thread & relative workspace in threads_json.
            ambiguous_json = root / "threads.json"
            ambiguous_json.write_text(
                json.dumps({
                    "threads": [
                        {"threadId": "t-ambig", "status": "running", "settledAt": None},
                        {"threadId": "t-rel", "status": "running", "settledAt": None, "workspaceRoot": "relative/repo"},
                    ]
                }),
                encoding="utf-8",
            )
            res_ambig = MOD.resolve_exclusions(
                t3_dir=missing_dir,
                threads_json=str(ambiguous_json),
                use_git=False,
            )
            self.assertTrue(res_ambig["fail_safe"])
            self.assertTrue(any("no resolvable workspace" in r for r in res_ambig["fail_safe_reasons"]))
            self.assertTrue(any("non-absolute workspace_root" in r for r in res_ambig["fail_safe_reasons"]))

            # Corrupt threads JSON file.
            corrupt_json = root / "corrupt.json"
            corrupt_json.write_text("{broken", encoding="utf-8")
            res_corrupt_json = MOD.resolve_exclusions(
                t3_dir=missing_dir,
                threads_json=str(corrupt_json),
                use_git=False,
            )
            self.assertTrue(res_corrupt_json["fail_safe"])

    def test_wal_mode_concurrent_reader_and_spaces_in_db_path(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            t3_dir = root / "t3 with spaces"
            db_path = t3_dir / "userdata" / "statev2.sqlite"
            ws = root / "project folder"
            ws.mkdir(parents=True)
            init_fixture_db(
                db_path,
                projects=[{"project_id": "p1", "title": "p", "workspace_root": str(ws)}],
                threads=[{"thread_id": "t1", "project_id": "p1", "title": "live", "payload": {"settledAt": None}}],
                wal_mode=True,
            )
            # Hold an open writer connection while reading read-only.
            writer = sqlite3.connect(str(db_path))
            try:
                res = MOD.resolve_exclusions(t3_dir=t3_dir, use_git=False)
                self.assertFalse(res["fail_safe"])
                self.assertEqual([t["thread_id"] for t in res["active_threads"]], ["t1"])
            finally:
                writer.close()

    def test_git_worktree_resolution_and_gitdir_fallback(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            main_repo = root / "repo-main"
            wt_dir = root / "repo-wt"
            t3_dir = root / ".t3"
            main_repo.mkdir()
            subprocess.run(["git", "init", "-b", "main", str(main_repo)], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(main_repo), "config", "user.email", "test@example.com"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(main_repo), "config", "user.name", "Test"], check=True, capture_output=True)
            (main_repo / "README.md").write_text("hi\n", encoding="utf-8")
            subprocess.run(["git", "-C", str(main_repo), "add", "README.md"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(main_repo), "commit", "-m", "init"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(main_repo), "worktree", "add", "-b", "feat/wt", str(wt_dir)], check=True, capture_output=True)

            threads_json = root / "threads.json"
            threads_json.write_text(
                json.dumps({
                    "threads": [{
                        "threadId": "t-wt",
                        "status": "running",
                        "settledAt": None,
                        "worktreePath": str(wt_dir),
                        "branch": "feat/wt",
                        "lineage": {"parentThreadId": "t-root", "rootThreadId": "t-root"},
                        "delegated_from": {"environmentId": "env-a", "threadId": "remote-a"},
                    }]
                }),
                encoding="utf-8",
            )
            res = MOD.resolve_exclusions(t3_dir=t3_dir, threads_json=str(threads_json), use_git=True)
            self.assertFalse(res["fail_safe"])
            excluded_main, _ = MOD.is_path_protected(str(main_repo), res["protected_paths"])
            excluded_wt, _ = MOD.is_path_protected(str(wt_dir / "dist"), res["protected_paths"])
            self.assertTrue(excluded_main)
            self.assertTrue(excluded_wt)
            self.assertIn("feat/wt", res["protected_branches"])
            self.assertEqual(res["active_threads"][0]["parent_thread_id"], "t-root")
            self.assertEqual(res["active_threads"][0]["delegated_from"]["environmentId"], "env-a")

            # Verify pure-Python .git fallback recovers main_repo even if git binary fails.
            with mock.patch.object(MOD.subprocess, "run", side_effect=OSError("git missing")):
                res_fallback = MOD.resolve_exclusions(
                    t3_dir=t3_dir, threads_json=str(threads_json), use_git=True
                )
            self.assertFalse(res_fallback["fail_safe"])
            self.assertTrue(MOD.is_path_protected(str(main_repo), res_fallback["protected_paths"])[0])

    def test_symlinked_workspace_protects_realpath_candidate(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            real_ws = root / "real-workspace"
            link_ws = root / "link-workspace"
            real_ws.mkdir()
            try:
                os.symlink(real_ws, link_ws, target_is_directory=True)
            except OSError:
                # Fallback: verify _add_protected inserts realpath via mock when OS disallows symlinks.
                target_set: set[str] = set()
                with mock.patch.object(MOD.os.path, "exists", return_value=True), mock.patch.object(
                    MOD.os.path, "realpath", return_value="/private/var/work/app"
                ):
                    MOD._add_protected(target_set, "/var/work/app")
                self.assertIn("/var/work/app", target_set)
                self.assertIn("/private/var/work/app", target_set)
                self.assertTrue(MOD.is_path_protected("/private/var/work/app/dist", sorted(target_set))[0])
                return

            t3_dir = root / ".t3"
            init_fixture_db(
                t3_dir / "userdata" / "statev2.sqlite",
                projects=[{"project_id": "p1", "title": "sym", "workspace_root": str(link_ws)}],
                threads=[{"thread_id": "t1", "project_id": "p1", "title": "live", "payload": {"settledAt": None}}],
            )
            res = MOD.resolve_exclusions(t3_dir=t3_dir, use_git=False)
            self.assertFalse(res["fail_safe"])
            self.assertTrue(MOD.is_path_protected(str(real_ws / "node_modules"), res["protected_paths"])[0])

    def test_cross_platform_posix_windows_and_unc_path_normalization(self) -> None:
        self.assertEqual(MOD.normalize_path(r"\\?\c:\work\repo\..\repo\sub\\"), "C:/work/repo/sub")
        self.assertEqual(MOD.normalize_path("c:/Work/Repo/"), "C:/Work/Repo")
        self.assertEqual(MOD.normalize_path(r"\\server\share\repo\sub\\"), "//server/share/repo/sub")
        self.assertEqual(MOD.normalize_path(r"\\?\UNC\server\share\repo"), "//server/share/repo")
        self.assertEqual(MOD.normalize_path("/opt/work//repo/./sub/../dist/"), "/opt/work/repo/dist")
        self.assertEqual(MOD.normalize_path("/"), "/")
        self.assertEqual(MOD.normalize_path("C:\\"), "C:/")

        protected = ["C:/Work/App", "//server/share/proj", "/opt/work/app"]
        self.assertTrue(MOD.is_path_protected(r"c:\work\app\node_modules", protected)[0])
        self.assertFalse(MOD.is_path_protected(r"c:\work\app-other\node_modules", protected)[0])
        self.assertTrue(MOD.is_path_protected(r"\\SERVER\share\proj\target", protected)[0])
        self.assertTrue(MOD.is_path_protected("/opt/work/app/target/release", protected)[0])
        self.assertFalse(MOD.is_path_protected("/opt/work/app2/target", protected)[0])

    def test_cli_invocation_and_stdin_handoff(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            t3_dir = root / ".t3"
            ws = root / "repo"
            ws.mkdir()
            init_fixture_db(t3_dir / "userdata" / "statev2.sqlite", projects=[], threads=[])
            stdin_payload = json.dumps({
                "threads": [{"threadId": "t-stdin", "status": "running", "settledAt": None, "workspaceRoot": str(ws)}]
            })
            proc = subprocess.run(
                [sys.executable, str(SCRIPT_PATH), "--t3-dir", str(t3_dir), "--threads-json", "-", "--no-git"],
                input=stdin_payload,
                capture_output=True,
                text=True,
                check=True,
            )
            payload = json.loads(proc.stdout)
            self.assertEqual(payload["schema_version"], 1)
            self.assertFalse(payload["fail_safe"])
            self.assertEqual(payload["sources"]["threads_json"], "-")
            self.assertEqual([t["thread_id"] for t in payload["active_threads"]], ["t-stdin"])


if __name__ == "__main__":
    unittest.main()
