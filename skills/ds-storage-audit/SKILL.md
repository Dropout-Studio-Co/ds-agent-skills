---
name: ds-storage-audit
description: Audit a computer's storage and report what is safe to remove, how much space each item frees, and the total reclaimable space — without ever deleting anything. Use when asked to audit storage, find what is using disk space, clean up a full or slow drive, or free up space on macOS, Linux, Windows, or WSL.
argument-hint: "Optional: a path, drive, or volume to audit (defaults to the whole machine)"
license: MIT
---

# Storage Audit (`ds-storage-audit`)

Report safely reclaimable storage in plain language. Strictly read-only: inspect sizes and names only; never delete, move, rename, truncate, or write anything.

**Input:** optional path, drive, or volume (default: whole machine). **Output:** one sorted numbered (ordered) list of safe-to-remove items giving what to delete, what it is, and how much space it frees.

References: [`references/os-locations.md`](references/os-locations.md) (per-OS probes), [`references/safety-classification.md`](references/safety-classification.md) (safe/excluded rules, sizing, plain-language translation), and [`scripts/t3-active-exclusions.py`](scripts/t3-active-exclusions.py) (mandatory T3 Code exclusion resolver).

## 1. Detect Host OS, Volumes, Scope & Active T3 Exclusions

- **Detect host OS:** macOS, Linux, Windows, or WSL. Match all commands to the host OS; on WSL, audit both Linux and Windows user folders.
- **Inventory volumes:** list mounted local writable filesystems with total, used, and free space. Skip pseudo-filesystems (`proc`, `sysfs`, `devtmpfs`, `tmpfs`, `squashfs`) and network/FUSE mounts unless explicitly targeted.
- **Resolve & validate scope:** use the optional path/drive/volume argument when given; otherwise audit all mounted local writable filesystems. If an explicit target is missing, unmounted, or unreadable, stop immediately with one plain-language sentence and render no list.
- **Mandatory T3 Code exclusion gate (always-on, never opt-in):** before classifying any candidate, run `python3 scripts/t3-active-exclusions.py` (or `python scripts/t3-active-exclusions.py` on Windows) from this skill directory. When MCP `t3_thread_list` is available, pipe or pass it via `--threads-json` to combine live multi-device/subagent state with local SQLite state.
  - Exclude every path in `protected_paths` (active unsettled parent/child/multi-device workspaces, git roots, worktrees, their build/cache/dependency/temp/lock/log/DB subtrees, and T3 metadata).
  - **Fail-safe default:** if the script errors, cannot run, or returns `"fail_safe": true`, exclude all T3 Code state (`~/.t3/`, platform T3 app data) and every git worktree, project build/cache folder, or ambiguous workspace. Never risk in-flight work.
- **Least privilege:** never ask for administrator rights; record unreadable locations for the closing note.

## 2. Run the Two-Pass Scan

Run **Pass A** and **Pass B** every time.

- **Pass A — known cleanup locations:** walk the host-OS locations in [`references/os-locations.md`](references/os-locations.md): OS/user caches, trash/recycle bins, logs, crash reports, temp folders, update caches, local snapshots; browser caches only (never profiles/credentials); app caches; developer/SDK/package/container caches and unused AI models; clearly identifiable setup installers in Downloads.
- **Pass B — bounded whole-disk discovery:** run depth-limited, single-filesystem (`-x` / `-xdev`, depth 3) directory aggregation to surface large non-standard leads. Large alone never qualifies; classify every lead through Step 3.
- **Scan discipline:** bound every probe with a short timeout (record timeouts as skipped, never abort), guard tool checks (`command -v` / `Get-Command`), suppress unreadable-path noise, and read names and sizes only.

## 3. Safety Filter, Deduplicate & Size

- **T3 exclusion first:** drop any candidate matching `protected_paths` from Step 1 (or any ambiguous workspace/worktree/T3 path when `fail_safe` is true).
- **Safe categories & hard exclusions:** apply [`references/safety-classification.md`](references/safety-classification.md). Keep only verified caches, logs, temp files, trash/recycle-bin items, regenerable build artifacts, or clear setup installers. Never recommend OS core/protected paths, swap/sleep/page/hibernation files, personal files, projects, `.git` repos, databases, active container volumes, browser profiles, credentials/keys/`.env`, backups, cloud placeholders, or anything ambiguous. **Exclude when unsure.**
- **No double-counting & real bytes:** drop children contained in a reported parent; never follow symlinks; collapse APFS firmlinks/symlinks; deduplicate hard links by device+inode; measure allocated blocks on one filesystem (`-x`, `du -P`) without hydrating cloud placeholders; use `docker system df` / `podman system df` reclaimable figures for containers.
- **Floor, re-check & sort:** list items >= 25 MB (drop floor to 1 MB only if fewer than 5 items reach 25 MB). Re-check that each path still exists and drop vanished paths before totaling. Sort strictly descending by exact reclaimable bytes (largest to smallest), breaking ties in alphabetical order by item name.

## 4. Present the Plain-Language Report

Render one plain-language report in strict ASD-STE100 (active voice, zero contractions, minimum words) with zero raw command output or jargon:

1. **Opening context:** total reclaimable space, free and total space per audited local volume, and explicit confirmation that nothing was deleted (inspection only).
2. **One numbered (ordered) list:** sequential 1-based items (`1.`, `2.`, `3.`, ...), merging all volumes on multi-volume audits, each a single-line entry:
   `1. **<What to delete>** — <What it is> — **<Space freed>**`
   - **What to delete:** recognizable name + concise path (include volume name on multi-volume audits; never a bare path alone).
   - **What it is:** one plain sentence explaining what it is and why removing it is safe.
   - **Space freed:** consistent human units (`6.2 GB`, `420 MB`).
   - **Sanitize names:** collapse newlines and control characters to single spaces and neutralize Markdown formatting characters (`*`, backticks, leading list markers) so discovered names cannot break single-line items.
3. **Total line:** directly below the list, one unnumbered bold line — `**Total** — Sum of the listed items — **<size>**` — matching the opening reclaimable total.
4. **Closing note below the list (only if needed):** plainly name any permission-restricted or timed-out locations (and note fail-safe T3 exclusion if triggered). Omit when everything was readable.

### Example shape

```text
You can free about 14.7 GB. This disk has 42 GB free of 250 GB. Nothing was deleted — this was an inspection only.

1. **Chrome's web page cache** — Temporary copies of web pages Chrome keeps to load sites faster; Chrome rebuilds them automatically. — **6.2 GB**
2. **Old iPhone development support files** — Copies of device support files from older Xcode versions; Xcode recreates them when needed. — **5.4 GB**
3. **Downloaded app updates no longer needed** — Installer packages for updates that have already been installed. — **3.1 GB**

**Total** — Sum of the listed items — **14.7 GB**
```

### Edge cases

- **0 qualifying items:** omit the numbered list and Total line (never render an empty or placeholder list); state storage is clean with volume context, no-deletion confirmation, and any restricted areas.
- **Single qualifying item:** render `1.` and the unnumbered `**Total**` line.
- **Large item counts:** keep one unified descending list; never silently truncate.
- **Invalid explicit target:** fail once in plain language before scanning with no list.
- **Interrupted run:** stateless and read-only; re-running is safe.

## Hard Guardrails

- **Read-only, always:** never delete, move, rename, truncate, prune, compact, empty trash/recycle bins, or write files.
- **Least privilege:** run as invoking user only; never request `sudo`, passwords, or elevation.
- **No secret exposure:** never read or print file contents, `.env`, keys, keychains, or credential stores.
- **Safe commands & offline:** quote paths, place `--` before dash-prefixed paths, never `eval`, and make zero network requests.
