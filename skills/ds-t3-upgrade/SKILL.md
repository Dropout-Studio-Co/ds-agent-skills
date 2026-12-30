---
name: ds-t3-upgrade
description: Safely upgrade T3 Code across all linked machines (macOS, Windows, Linux) only when every machine is 100% idle. Use when asked to upgrade/update T3 Code, check for T3 Code updates, or enable/run automatic idle-only T3 Code upgrades.
---

# ds-t3-upgrade

Upgrade T3 Code (Nightly or Stable, matching each machine's installed channel) across the local host and all linked T3 Code environments **only when zero active work is running anywhere**.

## Hard Invariants (Fail-Closed)

1. **Zero interruption outranks upgrading.** Never cancel, steer, interrupt, or restart any active thread, subagent, or build. If *anything* is running or cannot be verified idle, abort immediately.
2. **Fleet-wide idle gate runs twice.** Verify 100% idle **before** downloading (Gate 1) and **again immediately before** triggering any restart (Gate 2 — blocks races if new work starts mid-download).
3. **Never touch an unreachable machine.** If any linked environment in `t3_environment_links` is unreachable or errors, abort the fleet upgrade (do not assume it is idle) unless the user explicitly scoped the run to specific reachable machines.
4. **No-op when current.** Never restart a machine whose installed T3 Code version already matches the latest release for its channel.
5. **Verify before swap.** Verify SHA-256 against the release `SHA256SUMS` before stopping T3 Code. On macOS, back up the existing `.app` bundle and auto-restore if relaunch fails.
6. **Remote machines first, local host last.** Restarting the local host terminates this turn; always finish and verify remote machines before triggering the detached local updater.
7. **No home paths or secrets in logs/files.** Resolve `$HOME`, `$env:USERPROFILE`, `$env:LOCALAPPDATA`, and `t3_environment_links` dynamically at runtime.

## Modes

- **Upgrade (`upgrade` / default):** Run Gate 1 → version check → download & verify → Gate 2 → upgrade remote machines → detached upgrade local machine.
- **Dry run (`--dry-run` / `check`):** Run Gate 1 + version check across all machines and report idle status + available versions without downloading or restarting.
- **Auto mode (`--auto`):** Used by recurring scheduled checks. Runs the full `upgrade` flow, but if *any* thread is active, *any* machine is unreachable, or *all* machines are already current, exit immediately with a 1-line no-op status and touch nothing.
- **Schedule setup (`enable-auto` / `disable-auto`):** Create, inspect, or disable a recurring T3 Code `schedule_task` that runs `--auto` in a fresh session.

## Workflow

### Step 1 — Discover fleet and run Idle Gate 1 (fail-closed)

1. Call `t3_environment_links` to list the local environment and every linked remote environment.
2. If any linked environment is not `reachable` (or lacks `full-access` when upgrading), abort and report which machine is unreachable.
3. On **every** environment (local + each linked machine), call `t3_thread_list` with:
   - `allProjects: true`
   - `includeSubagents: true`
   - `statuses: ["preparing", "queued", "starting", "running", "waiting"]`
   - Paginate through `nextCursor` until `null`.
4. Filter out **only** the single current thread running `ds-t3-upgrade`.
5. **Completion criterion:** Every environment returned `nextCursor: null` with zero other active threads/subagents. If **any** active thread remains, **ABORT immediately** and list the active thread links (do not download, delegate, or restart anything).

### Step 2 — Check installed vs. latest release per machine

Read [`references/platform-installers.md`](references/platform-installers.md) for OS-specific version/channel paths and GitHub release asset rules.

1. Read each machine's installed version, OS, CPU architecture, and update channel (`nightly` vs `latest` from `app-update.yml`).
   - Inspect remote machines read-only via `delegate_task` (`role: "research"`, targeting that `environmentId`).
2. Query the latest GitHub release for that channel from `pingdotgg/t3code` (preferring the channel manifest such as `nightly-mac.yml` / `nightly.yml` or the GitHub Releases API) and fetch `SHA256SUMS`.
3. Compare installed version against latest release version on every machine:
   - If **every** machine is already on the latest version, stop and report `up-to-date` (no restart).
   - In `--dry-run` / `check` mode, report the idle check result + version diff per machine and stop.

### Step 3 — Pre-stage and verify installers (no restarts yet)

1. For each machine needing an upgrade, download the matching OS + arch artifact and `SHA256SUMS` to a temporary directory and verify the SHA-256 digest.
2. If any download or checksum verification fails, delete temp files and abort that machine without restarting anything.

### Step 4 — Run Idle Gate 2 (TOCTOU double-check before any restart)

1. Re-run the exact `t3_thread_list` active-status check from Step 1 across **every** environment (`allProjects: true`, `includeSubagents: true`, paginated to `nextCursor: null`).
2. Exclude **only** this thread (and any finished/active helper child owned solely by this upgrade run).
3. If **any** new active thread or subagent appeared while downloading, **ABORT immediately**, clean up temp files, and leave every machine running untouched.

### Step 5 — Upgrade remote machines first, then local host last

Follow [`references/platform-installers.md`](references/platform-installers.md) for each OS:

1. **Remote machines (one at a time):**
   - Launch the detached OS updater on the remote machine (per-user silent `/S` NSIS on Windows; `scripts/upgrade-macos.sh` on macOS).
   - Wait for the remote machine to disconnect and return `reachable` in `t3_environment_links`, then verify its reported version matches the target release.
   - If a remote machine fails to return within 120 seconds, stop and report — do **not** proceed to restart the local host until the failure is surfaced.
2. **Local host (last):**
   - Run one final local `t3_thread_list` active check right before spawning the detached updater.
   - Spawn the detached updater with a 4-second delay so this turn can finish and deliver the final report cleanly before T3 Code quits, swaps, and relaunches.
   - On macOS, invoke `scripts/upgrade-macos.sh` via `nohup ... </dev/null >/tmp/ds-t3-upgrade.log 2>&1 &`.

### Step 6 — Automatic idle-upgrade schedule (`enable-auto` / `disable-auto`)

When the user asks to enable automatic idle-only upgrades:

1. Call `list_scheduled_tasks` to avoid duplicating an existing T3 upgrade schedule.
2. Call `schedule_task` with:
   - `title`: `"Auto-upgrade T3 Code when idle"`
   - `schedule`: `{ "type": "interval", "everyMs": 14400000 }` (every 4 hours, or user-specified cadence)
   - `freshSession: true`, `bindToCurrentThread: false`, `enabled: true`
   - `prompt`: `"Run ds-t3-upgrade in --auto mode. Strictly verify zero active threads across all linked machines before downloading and again before restarting; no-op immediately if anything is active, unreachable, or already up to date."`
3. When asked to pause or disable auto-upgrades, call `schedule_task` with `enabled: false` (or `delete_scheduled_task` if removal is requested).

## Output Contract

Report concisely:
- **Gate status:** idle confirmed (or aborted with active thread links).
- **Per-machine table:** machine, OS/arch, previous version → target version, action (`upgraded`, `up-to-date`, `skipped`, `aborted`, `restarting-now`).
- **Rollback/log path** if a detached local restart was triggered (`/tmp/ds-t3-upgrade.log` on macOS/Linux, `%TEMP%\ds-t3-upgrade.log` on Windows).
