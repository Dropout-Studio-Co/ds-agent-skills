# Zero-Touch Lossless `ORCHESTRATOR` Thread Rollover

Reference for `ds-orchestrator`: deterministic, lossless, zero-touch parent thread rollover enforced by [`../scripts/rollover-manager.mjs`](../scripts/rollover-manager.mjs) and [`rollover-state-schema.json`](rollover-state-schema.json). Return to [`../SKILL.md`](../SKILL.md) for the parent lifecycle, [`t3-primitives-and-templates.md`](t3-primitives-and-templates.md) for T3 Code MCP primitives, and [`integration-and-verification.md`](integration-and-verification.md) for the final settle gate.

## 1. Exact Trigger Rules (Cache-Preserving, No Wall-Clock Triggers)

Run `scripts/rollover-manager.mjs check-trigger --active-tokens <N> --context-window <N> --compactions <N> --in-flight-children <N> --state <file>` at wave boundaries and before heavy dispatches:

- **Trigger thresholds:** rollover triggers automatically when **active context length** reaches **`250K–300K` active context tokens** (`>= 250000` normal, `>= 300000` urgent) OR **`25%–30%` of the active model window** (`>= 0.25` normal, `>= 0.30` urgent) OR **compaction count `>= 2`**.
- **Forbidden triggers:** never trigger on wall-clock elapsed time or cumulative total thread tokens (`ignored_signals`).
- **Warm prompt cache protection:** below `250K` active tokens, `< 25%` window ratio, and `< 2` compactions, return `should_rollover: false` (`preserve_warm_cache: true`) to avoid destroying warm prompt caches.
- **Rollover-loop prevention:** enforce `min_cooldown_sec` (default `600s`) since `last_rollover_at` and `max_generations_per_hour` (default `4`) via the durable `generation` counter and `rollover_history`.
- **Wave-boundary timing:** when `in_flight_children > 0` and thresholds are in the normal band (`250K–299K` / `25%–29%` / `< 2` compactions), wait for the wave boundary (`timing: "wait_wave_boundary"`); at urgent thresholds (`>= 300K` / `>= 30%` / `>= 2` compactions), roll over immediately while holding the old thread in silent read-only drain mode (`timing: "drain_old_thread"`).

## 2. Continuous Durable State (9 Required Fields + SHA-256)

Checkpoint continuously after every wave, prompt queue change, child launch/settle, callback registration, or lease update—never wait until rollover time—via `scripts/rollover-manager.mjs checkpoint --state <file> --input <json|-> --lock <lockfile> --owner <threadId>`:

1. `owner_thread_id` — active parent `ORCHESTRATOR` thread ID.
2. `state_checksum` — deterministic lowercase 64-hex SHA-256 over canonical sorted-keys JSON of the 7 domain fields below.
3. `active_decisions_and_constraints` — active engineering decisions, constraints, and rationale.
4. `active_child_threads_local_and_multi_device` — every local and linked-device child (`thread_id`, `title`, `environment_id`, `project_id`, `branch`, `worktree_path`, `status`, `priority`, `client_request_id`, `base_sha`, `head_sha`).
5. `pending_callbacks` — in-flight callbacks and notification hooks (`callback_id`, `source_thread_id`, `environment_id`, `kind`, `status`, `payload_ref`).
6. `git_worktrees_and_diffs` — active worktrees, frozen bases, heads, dirty flags, `diff_ref`, and `verified_sha`.
7. `active_temp_artifact_leases` — leased temporary/scratch artifacts owned by active children (`lease_id`, `owner_thread_id`, `environment_id`, `path`, `purpose`).
8. `queued_prompts_and_priority_order` — queued user/work prompts ordered `P0`→`P3`, including prompts that arrived mid-handoff (`arrived_during_handoff`, `routed_to_thread_id`).
9. `settle_gates` — active settle mode, pending children, deferrals, compounding signal count, and `parent_auto_settle: false`.

All state writes use `0600` temp-file + atomic `rename`, reject symlinks and files `> 512 KiB`, and keep raw logs on disk.

## 3. Atomic Single-Writer Lock & Mid-Handoff Prompt Queue

- **Single-writer lock:** acquire `<state-dir>/rollover.lock` via `scripts/rollover-manager.mjs lock-acquire --lock <file> --owner <oldThreadId> --lease-sec 120` (OS atomic `O_CREAT | O_EXCL`). Stale locks with dead PIDs or expired leases recover automatically; live locks held by another owner fail closed (exit `1`) to prevent split-brain writes.
- **Mid-handoff prompt routing:** while `rollover_status == "handing_off"`, record any incoming prompt with `scripts/rollover-manager.mjs queue-prompt --state <file> --during-handoff true ...`. On `commit`, every mid-handoff prompt is marked with `routed_to_thread_id: <newOwner>` and forwarded automatically to the new `ORCHESTRATOR` via `t3_thread_send` (`clientRequestId`).

## 4. Anti-Bloat Handoff (`<= 15K` Tokens) & 1-to-1 Parity Gate

1. **Build compact handoff:** run `scripts/rollover-manager.mjs build-handoff --state <file> --cap-tokens 15000 --raw-log-refs <paths>`. The handoff strips stale chatter, keeps raw logs on disk as `raw_log_refs`, enforces the `<= 15000` token cap (failing closed without mutating canonical domain fields if the payload exceeds cap), and includes `state_checksum` + `rollover_boundary`.
2. **Launch successor:** launch the new parent thread via `t3_thread_launch` (`clientRequestId`, temporary bootstrap title, passing the compact handoff payload). Never kill or orphan running local or multi-device child threads.
3. **Verify 1-to-1 parity before cutover:** the new thread reconstructs its durable state snapshot and runs `scripts/rollover-manager.mjs verify-parity --old-state <old.json> --new-state <new.json>`. Parity requires exact SHA-256 `state_checksum` equality and exact 1-to-1 item equality across all 7 domain fields. Any mismatch exits `1` with domain diffs and blocks cutover.

## 5. Atomic Commit, T3 Thread Naming/Pinning & Silent Drain Fallback

Only after `verify-parity` exits `0`, run `scripts/rollover-manager.mjs commit --state <file> --lock <lockfile> --old-owner <oldId> --new-owner <newId>` and apply the emitted `t3_actions`:

1. Rename the retired thread via `t3_thread_update({ threadId: <oldId>, action: "rename", title: "ORCHESTRATOR [ARCHIVED <timestamp>]", clientRequestId })`.
2. Unpin and archive (never delete) the retired thread via `t3_thread_organize({ threadId: <oldId>, action: "unpin" })` and `t3_thread_organize({ threadId: <oldId>, action: "archive" })`, switching it immediately into **silent read-only drain mode** as an automatic read-only fallback until any in-flight child callbacks flush into durable state.
3. Claim the pinned top slot on the successor via `t3_thread_update({ threadId: <newId>, action: "rename", title: "ORCHESTRATOR", clientRequestId })` and `t3_thread_organize({ threadId: <newId>, action: "pin" })`.
4. Forward any `routed_prompts` collected mid-handoff to `<newId>` via `t3_thread_send` (`clientRequestId`).

## 6. Mid-Rollover Circuit Breaker (`<= 2` Retries)

On any API error, quota exhaustion, or parity mismatch during rollover, run `scripts/rollover-manager.mjs abort --state <file> --lock <lockfile> --old-owner <oldId> --reason <reason> --zombie-thread <zombieId>`:

- **Attempt 1 (`< 2`):** archive/clean up any half-primed zombie thread (`t3_thread_organize({ threadId: <zombieId>, action: "archive" })`) and retry once (`action: "retry"`).
- **Attempt 2 (`>= 2`):** trip the breaker (`action: "circuit_breaker_abort"`), archive any zombie thread, release the rollover lock, restore `rollover_status: "active"`, and keep the old `ORCHESTRATOR` thread active with zero state loss.

## 7. Rollover vs. Final Settlement Boundary

Rollover is **continuity**, not settlement:

- **Preserve leased temp artifacts:** keep every path listed in `active_temp_artifact_leases` intact across rollover; pass `--rollover-state <file>` (or `ORCHESTRATOR_ROLLOVER_STATE`) to scratch-cleanup tools so active child artifacts are never swept.
- **Skip premature settlement work:** during rollover, skip full-settlement cleanup, skip child worktree teardown, and skip slow full-settlement §11 compounding synthesis (those run only at real final settlement).
