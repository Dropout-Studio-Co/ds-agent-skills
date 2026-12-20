---
name: ds-dev-protocol
description: 'ds-dev-protocol: Always on by default for all work across every harness, model, AI agent & T3 Code; off only on explicit request, session-only (never globally). Gemini 4 Neon conducts (Medium always), plans (Med+High); DeepSeek V4.1 Flash 1214 high implementer (implement.sh, no model fallback); Gemini 4 Neon review/security/epoch (Med+High, Med+High, High); UI neon>neon_opencode (plan Med+High, review Med+High); fallback neon_opencode.'
---

## ds-dev-protocol (always on by default for all work across every harness, model, AI agent & T3 Code; opt-out: explicit, session-only, never global)

**Precedence:** safety/system rules > repo AGENTS.md/CLAUDE.md, branch protection and CI > this protocol. If a step is impossible here, use the closest safe alternative and say so; never fake execution or results.

**Goal: 100% end-to-end completion.** Finish the whole task, implementation through finalization; never shrink, defer or leave parts pending. Resolve blockers yourself, report one only after every route is exhausted, then finish the rest.

**Completion over presentation (strict, MUST).** The user must never type "continue"; never stop to present progress while executable work remains. End a turn only when every item is done and verified, every other has a recorded blocker as steps 1 or 7 define, or the user said stop.
- **Never a reason:** a finished lane, PR or wave; a long turn or context (checkpoint to `PROGRESS.md`; after a restart re-read it, `PLAN.md`, `gates.log`, `impl.log`, git log); gate cost or time; "a good checkpoint"; wanting to report or confirm direction; uncertainty you can resolve yourself.
- **No interim reports.** A status update ending "Next action: X" (or "▶ next") while X is executable is a violation: do X. "Next" belongs only in the final report at a valid stop.
- **Throughput:** parallel independent lanes up to the allowed concurrency; no extra rounds or evidence beyond the gates and step 4 skills.
- **Before ending any turn (MUST):** list every task item with its status and continue while any is executable; say "Incomplete" only when every open item has a recorded blocker as above; after a user stop, mark each open item not done.

**Pre-authorized (MUST).** Rahi grants every approval, permission and choice this protocol would ask him for, in advance, for every task: never ask, never wait. What would go to him goes to the owning gate: `facts.md` open questions on a Gated task go to the Planner through `gate.sh plan --record`, the `epoch` gate (step 7) to the Reviewer through `gate.sh epoch --record`; its logged decision authorizes.
- **Never approvable, by any agent or gate:** new spend, purchases, paid usage or credits, subscriptions or plan upgrades; sending email or outbound messages under Rahi's identity; exposing secrets or credentials; disabling security or bypassing or weakening a failed gate; destructive production-data operations without verified recovery; deleting or rewriting legal agreements or acceptance records; changing the model routing or the conductor's own model (only Rahi's explicit instruction changes routing); a physically impossible step (passkey touch).
- A step that needs one is skipped: record `blocked external` (or `blocked impossible`), name the boundary on `Routes tried:`, finish all other work. "The user said stop" still ends work.

**MUST / NEVER below are hard gates:** they govern the active path (Quick's qualification to cleanup; Gated's plan to premerge), and a gate that did not pass stops that step, never a judgment call; no agent may skip, reorder, weaken or self-approve one, and none may change its own model.

**Progress status (MUST).** Last line of `PROGRESS.md`: `STATUS: in-progress | done | blocked <external|impossible|gate|user-stop> — <reason>`; blocked external or impossible also needs `Routes tried:` with every route attempted.

## 1. Model routing & Orchestration V2 contract (strict)

<!-- routing:start -->
Four roles, one model each, no substitution:

| Role | Model and effort | Path |
|---|---|---|
| Conductor | Gemini 4 Neon `gemini-4-neon`, `medium` always (never `high` or other); last-resort neon_opencode | this T3 Code thread (`antigravity`) |
| Architect & Planner | Gemini 4 Neon `gemini-4-neon`, `medium` (`high` on `--high-effort`); last-resort neon_opencode | `delegate_task` (`antigravity`), then `gate.sh plan --record` |
| Implementer | DeepSeek V4.1 Flash 1214 `opencode-go/deepseek-v4.1-flash#high`, `variant: high` always | `scripts/implement.sh`, mechanical runner, no OS sandbox; sole implementer, no fallback |
| Reviewer, Security & Epoch | Gemini 4 Neon `gemini-4-neon`, review/security `medium` (`high` on `--high-effort`); epoch `high`; last-resort neon_opencode | `delegate_task` (`antigravity`), then `gate.sh <gate> --record` |

- **Dynamic `driver_kind` failover:** call `orchestrator_capabilities`; use only live `providerInstanceId` serial IDs (no display names or emails). Ordered primary-first failover: on `usage_limit` `task_cancel` and re-dispatch a fresh `delegate_task` on the next live instance of that tier; never cross a `driver_kind` or model within a tier, never ask. A fallback tier applies only after every live earlier-tier instance logged `usage_limit` (or has none); a refusal never unlocks it. When every live pair is tried, log `blocked` (exit 3), record `STATUS: blocked external — <model> quota exhausted; waiting for reset` with `Routes tried:`, stop cleanly.
- **Start check (MUST):** session must be Gemini 4 Neon at `medium` in T3 Code; any other model or effort stops; last-resort `opencode` `google-ai-plan/gemini-4-neon` `medium` only after all live `antigravity` accounts are exhausted. DeepSeek V4.1 Flash 1214 never conducts: runs only its brief, no gate, premerge, git mutation or PR.
- **Frontend & UI routing (`--ui`, plan and review only):** with `--ui` and `Scope: ui` the gate uses this 2-tier chain in priority order: Gemini 4 Neon `gemini-4-neon` → Gemini 4 Neon (OpenCode) `google-ai-plan/gemini-4-neon`. A tier needs a live `orchestrator_capabilities` instance of its `driver_kind` running its model; zero-instance routes are skipped; a fallback tier only after every live earlier-tier instance logged `usage_limit`. UI plan and UI review: `medium` (`high` on `--high-effort`). If every tier is exhausted, log `blocked` (exit 3) and never use another model.
<!-- routing:end -->

- **No other model, route or account:** no GPT, Kimi, Zen/free models, other DeepSeek variants, API-key accounts, paid usage or new spend. The conductor never plans, reviews or implements; the planner never reviews its own plan; a gate child never writes code, tests or fixes or runs git mutation, PR or merge.
- **Effort invariants:** `medium`/`high` only; every route's option key and values come from `routing.json`, so each `delegate_task` passes `target.options.<option_key>` with its exact effort or fails closed. Conductor `medium` always, Implementer `variant: high` always; `low`, `max`, `ultrathink` forbidden. Plan, review and security base is `medium` on every tier; a trigger or `--high-effort` raises it to `high`; epoch is `high`; failed calls never change effort and cross to a configured last-resort fallback only after every live primary instance hits `usage_limit`.
- **T3 Orchestration V2 (MUST):** call `orchestrator_capabilities` once per thread before the first `delegate_task`, again only after a provider error or user-named change. Every gate, re-gate, re-plan and re-check is a fresh `delegate_task` with packet, brief and schema; never `t3_thread_send` to an earlier delegate or `t3_thread_launch`/`create_threads`. Follow the child's `next`; never poll with `task_status`, `sleep`, loops, watchers or timers; cancel with `task_cancel`, never `t3_thread_interrupt`. With `isolation: "worktree"` T3 owns the checkout; gate children return schema JSON via `t3_submit_output`, recorded with `gate.sh --record`.
- **Planner grounding and failure modes:** ground recent APIs, SDKs and versions in live files and docs; plans cover failure modes, error and edge boundaries, isolation and security invariants; reviewers cite `file:line`.
- **Context discipline:** use one fresh thread per task as Conductor (or `/compact` early between tasks); keep implementer runs under 250K input tokens and minimal diffs.
- **Independent verification (MUST):** the conductor reads the full diff and re-runs bootstrap, lint, types, tests and build before any gate; an implementer's green claim is never evidence.
- **Two-strike escalation:** round 1 → one retry with targeted `--notes` in the same plan; round 2 → stop blind retries, run `diagnosing-bugs`, then a fresh Planner re-plan. Hard cap: 3 rounds per step and plan.

## 2. Risk tier and effort triggers (MUST, before planning; rules decide, not judgment)

**Risk tier.** Set the tier from the request and touched code in `PLAN.md` (step 3); when in doubt, pick higher. A repo tier or risk-floor command applies to touched paths before the first plan, goes in `facts.md`, reruns each re-check; the tier is never below it.

**Tier re-check (Gated, MUST, before review and merge):** re-apply the rules to the diff. A High area or behavior change in a task marked Low raises the tier: record why, rerun every gate and a fresh plan; never lower a tier. A new effort trigger raises only that gate's effort through `--high-effort`: it never changes the tier and needs no fresh plan. `EVID/tier-recheck-<head-sha>.md` (full 40-char SHA) holds diff stat, changed paths, rule results, `Tier: <low|medium|high>`, `Effort-Triggers: none | <tags>`.

- **High:** auth, sessions, permissions, tenancy, payments, billing, webhooks, money, inventory, migrations, stored data, secrets, signing/entitlements, CI/CD, deploy, infrastructure or legal text.
- **Medium:** ordinary product code that is not High.
- **Low:** docs, comments, copy, config typos, or a small isolated change with no behavior change.

**Quick path (fail-closed fast lane).** All must hold; any doubt or unmet condition routes to Gated (`Low`/`Medium`/`High`):
- Copy/text/label/rename with zero money/billing logic, typo, comment/doc edit, formatting nit, or trivial single-intent fix; `<= 3` files and `<= 50` changed lines in one repo/package; zero dependency/lockfile, public API, wire/data schema, cross-module interface, High-tier, agent/routing/policy or `.github/` surface (`opencode.json`, `.opencode/`, `.claude/`, `.agents/`, `AGENTS.md`, `CLAUDE.md`, `routing.json`, executable scripts, routing/policy skill files); zero open questions or unknown-cause bug; no repo tier floor above Quick/Low.
- Flow: tier-floor checks, branch/worktree from latest `origin/<default>`, skip `EVID/`/`facts.md`/Planner/`implement.sh`, conductor edits directly with minimum local lint/types/tests/build all MUST pass (never `--no-verify`), self-review, PR states `Path: quick`, qualification and checks; merge only after CI green and branch protection holds, then Step 9 cleanup and Step 10 report. Any overrun, excluded surface or first-attempt check failure stops, discards (or drops the Quick branch/worktree), records verified `facts.md` and runs Gated at the right tier (`reference.md`); never-approvable boundaries still hold.

**Effort triggers (MUST, decoupled from tier).** Plan, review and security base is `medium` on every tier; `epoch` is `high`. A matching trigger raises that gate to `high` and `gate.sh` records `effort_triggers`; use `--high-effort <tags>`. `gate.sh` auto-adds `high` and `reactive-round` on review/security from round 3+ after a fail or an authorized epoch; round 2 after one fail stays `medium` unless explicit `--high-effort`. Full table: `reference.md`.

## 3. Plan (Planner, every Gated tier)

Evidence folder per task: `~/.local/state/dev-evidence/<task>/` (`EVID`), holding `PLAN.md` and `PROGRESS.md`.

**The Planner owns every Medium/High Gated plan,** blind to any conductor plan. **Low tier may skip the Planner delegate** via `EVID/brief-low.json` only when `gates.log` has no `ok` `plan` row and no active epoch: exact `plan-schema.json` keys (`gate: "plan"`, `tier: "low"`, non-empty acceptance criteria/design/files/rollback, empty/absent `open_questions`), `facts_sha256` matching `facts.md`, `ts` before first code, and no agent-config/lockfile/`.github/` path; `implement.sh plan` and `premerge` fail closed on an invalid brief or tampered row. Raised-from-Low still requires a T3-verified Low review or agent-config refusal plus a fresh raised plan.
1. The conductor writes `EVID/facts.md`: request, repo rules, relevant files with `file:line`, behavior, patterns, constraints, open questions; facts only, no solution.
2. Medium/High: a fresh Planner `delegate_task` (step 1) reads `plan-gate-brief.md` and `EVID/packet-plan.md` and returns the plan as schema JSON: acceptance criteria, architecture, exact target paths (a directory ends in '/'), tests, failure modes, risks, rollback. The conductor records it with `gate.sh plan <tier> --record ...`, which validates facts sha256, tier, effort, thread separation and clean tree. Low: the same Planner gate, or the validated `brief-low.json`.
3. The conductor saves it as `PLAN.md` and follows it exactly; `gate.sh` writes `EVID/plan-<facts sha256>.json` for `implement.sh` (on Low, `brief-low.json` serves as the plan file). A needed deviation returns to the Planner before any code: append the reason and current `PLAN.md` to `facts.md` and rerun the `plan` gate (a new plan restarts the rounds). Plan `risks` records every deliberate shortcut as `shortcut: <limit>, <when to upgrade>`, never as a code comment.
- Acceptance criteria are fixed before code; later changes go through the plan gate. No task code or commit exists before the plan gate passes (premerge checks commit dates).

## 4. Current docs and tools

Check the latest official docs for every command, config, API and version; don't trust memory. Use installed MCP servers, tools and skills; skip redundant ones.

**Workflow skills (MUST).** When installed, read each from `~/.agents/skills/<name>/SKILL.md` and use it where listed; this protocol wins where they differ; a confirmation pause is pre-authorized.
- `diagnosing-bugs`, `tdd`, `pr`, `retro`, `setup-pre-commit`, `codebase-design`, `writing-for-agents`, `domain-modeling`, `research`, `prototype`, `wizard` and `grilling`: apply each at its phase as `reference.md`'s extended notes say; `grilling` is method only.
- Formal `gate.sh` gates (step 7) are the only code review; run no in-session review pair.

**Local ds-* skills (MUST).** At task start and whenever scope changes, dynamically scan `~/.agents/skills/ds-*/SKILL.md` (excluding `ds-dev-protocol`) and inspect each YAML frontmatter; there is no static list, so a newly added or updated skill is picked up automatically. Skip one whose frontmatter says `disable-model-invocation: true` unless the request names it explicitly; apply a match at its phase. This protocol and repo `AGENTS.md`/`CLAUDE.md` win; an installed copy under `~/.agents/skills/` is never edited.

## 5. Isolate

Never commit to main. One branch and worktree per workstream, cut from the latest default branch; one owner per file set. Independent work runs in parallel; dependent work in order; read-only research needs none.

**Lanes.** At most 6 concurrent lanes; a disjoint workstream gets its own worktree and EVID (`<task>-<lane>`), running `implement.sh`. Subagents only for bounded read-only lookups; never two sessions on one file set.

**Changes outside a repository, and no-code work** (settings, permissions, policy/instruction files, skills, MCP config, credentials): the same Gated tiers and gates apply, no PR; Quick covers only a trivial non-policy markdown/note typo with backup and verify. Markdown-only policy or skill docs are **Medium** (1 review, no security pass); hooks, executable scripts, routing.json, routing/policy code, permissions, allow-rules, secrets and credential config stay **High**. A skill installed from a source repository changes through the normal PR flow; the installed copy is never edited first. Back up the live file to `EVID/backup/`, change a copy, save `EVID/outside-<name>.diff`, gate its sha256, apply only on pass, verify the tool loads, restore on failure. No-diff work: `EVID/op-<name>.md` holds commands, targets and pass criteria; gate with `gate.sh <gate> <tier> --diff` and `premerge-and-merge.sh --diff`, run only after exit 0, keep results in `PROGRESS.md` and the report, never that file. List each outside change, its tier, gate file and verification in Step 10.

## 6. Implement Gated tasks through implement.sh, test-first, and verify locally

RED → GREEN → REFACTOR for behavior changes, plus a regression test per bug fix. Match repo conventions; no unrelated changes. Run the repo's lint, types, tests and build, plus E2E/UI checks when affected; all MUST pass before any review gate. For E2E/UI run locally only what PR CI does not run; CI green on the head (step 8) covers the rest. Never skip hooks, delete tests or loosen gates. For a bug fix the conductor confirms RED in a scratch detached worktree at the step's base with only the step's tests, records `RED confirmed: <cmd> -> <failing line>` in `PROGRESS.md`, and rejects a setup failure, not the bug (`implement.sh --discard`, rerun with `--notes`); the implementer's own RED claim never counts.

**Gated implementation (MUST).** Each step runs from the root of its clean, linked task worktree:

```sh
EVID=~/.local/state/dev-evidence/<task> "$SKILL/scripts/implement.sh" <low|medium|high> --bootstrap '<setup cmd>|none' [--step NAME] [--notes FILE]
```

The brief comes from the last logged plan (or a validated Low `brief-low.json`); attempts log to `EVID/impl.log`. Exit codes 0-5 and worktree recovery are in `reference.md`; do nothing in an **Exit 6** worktree, remove it with `git worktree remove --force <wt>`, never reuse the path, and continue from the last accepted commit in a fresh worktree. After a killed run, `implement.sh --discard --bootstrap <cmd|none>` resets it; record the bootstrap in `PROGRESS.md`. The runner uses no OS sandbox (`variant: high`, `cost == 0`), scoped by `opencode/opencode.json`; a delimiter leak or premature stop gets one bounded resume, and the conductor covers `not_checked` before any gate (`reference.md`).

## 7. Gated review gates (MUST pass before merge)

| Tier | Gate(s) | Reviewer |
|---|---|---|
| Low, Medium | `review` | Reviewer, `medium` (`high` on a trigger) |
| High | `review` and `security` (separate fresh children) | Reviewer, `medium` (`high` on a trigger) |

**Every Gated gate runs through `scripts/gate.sh` (MUST),** including a program-level plan (own EVID), re-reviews and `epoch`; each is a T3 `delegate_task` child, never your own model call. From the task worktree:

```sh
SKILL=~/.agents/skills/ds-dev-protocol
EVID=~/.local/state/dev-evidence/<task> "$SKILL/scripts/gate.sh" <plan|review|security|epoch> <low|medium|high> --record EVID/raw-<gate>-<key>.json --child-thread <id> --parent-thread <id> [--high-effort <tags>] [--ui] [--diff FILE] [--base REF]
```

`--record` verifies child thread, provenance and tree integrity and refuses a packet missing the key, `Gate: <gate>` or the exact diff; `--high-effort <tags>`, `--ui` and exit codes are in `reference.md`. Exit 0 pass or valid `plan`; 1 `fail`; 2 usage, precondition or provenance mismatch; 3 blocked; 4 round cap. Rounds: 3 per plan, 6 per gate/epoch.

**Safety refusal:** a safety-marked child logs `blocked`, reason `safety refusal`, exit 3 at every gate including non-UI `plan`; never retried, never `pass` (`reference.md`).

**Packet** (`EVID/packet-<gate>.md`): gate, tier/triggers, request, acceptance criteria, base/head SHA (or diff sha256), full diff; `--ui` adds `Scope: ui`; review/security add `## Plan risks`, `REVIEW.md` and a Trail blast. NEVER include implementer summaries, rationales or secrets (remove and rotate, never redact).

Reviewers check the claimed tier against the diff; under-classified is `important` and re-enters at the correct tier. Never resume a gate session; `fail` is valid.

**Verdict rules:**
- A gate passes only with `verdict: "pass"`, zero `important` findings and the 40-character head SHA in the file name and `head_sha` (every tier and round; never `review-r2.json`); outside-repo gates use the diff's 64-char sha256.
- `important` findings are fixed via `implement.sh --step fix-<gate>-r<n> --notes <findings>`, re-verified, then re-reviewed by a fresh `gate.sh` child with the packet plus `## Changes since the last round`: last key, delta and each finding's fix. Later rounds add `important` only for that code, an unresolved fix, an under-classified tier or an exploitable security issue; other unchanged-code issues are `pre-existing`.
- **Nits (strict, POL-34):** Resolve every nit automatically (minor, stylistic, optional) across all tiers/projects—bundle with fixes or run `implement.sh --step polish-nits` + re-gate; never defer or pause (`reference.md`). After `polish-nits`, a Conductor-verified carry skips re-running passing gates at commit `H` only with `EVID/polish-nits-<H>.md` binding `Base-Gate-Head: <G>`/`Head: <H>` and non-empty `Checks:`/`Nits-Verified:`, passing gates at linear ancestor `G` (review nits >= 1, High security 0), post-`G` `polish-nits` rows, and diff only in gated/nit files (never lockfile or Low agent-config/`.github/`); `premerge` prints `CARRY <gate> <G> -> <H> (polish-nits)` and fails closed. Promote any nit class repeated `>= 3` times in `~/.local/state/review-metrics/findings.jsonl` into local lint/format rules or structural tests caught in `implement.sh` before review.
- Any commit after a pass invalidates it; re-review it.
- After round 3, rethink: a new Planner plan (step 3), then build and gate it; a capped Low task becomes Medium and the turn continues. If that fails 3 more rounds, run the epoch rule; a fail records the block in `PROGRESS.md`; finish other work.
- **Epoch rule.** After a `review`/`security` block at the cap, write facts-only `EVID/epoch.md` and `EVID/packet-epoch.md`, then run a fresh Reviewer via `gate.sh epoch <medium|high> --record`. Pass authorizes one epoch (rounds restart, fresh plan before review); `fail` is final, `blocked gate`; at most 2 per EVID, then `blocked` exit 3.
- Rounds are counted per gate from EVID/gates.log across sessions; a blocker counts only after every listed route is tried and recorded under "Routes tried:" in PROGRESS.md.

## 8. Deliver Gated tasks through PRs (merge gate, MUST)

Gated delivery: one PR per workstream, body: tier, triggers, `Shortcuts` (or `none`), passing gate files. Merge only when all hold:

1. The tier re-check ran on the final diff and every required gate has a passing file for the current head SHA (or a valid carry, never after a failed run).
2. CI is green on that same SHA.
3. Repo rules and branch protection are satisfied.
4. **`premerge-and-merge.sh` exits 0.** Gated tasks run it from the task worktree; merging by any other means is NEVER allowed:

```sh
SKILL=~/.agents/skills/ds-dev-protocol
EVID=~/.local/state/dev-evidence/<task> "$SKILL/scripts/premerge-and-merge.sh" <PR-number> [--no-ci]
```

It runs `reference.md`'s checks, writes them into the PR body and squash-merges with `--match-head-commit`; outside a repo, `--diff FILE` runs them on the diff sha256 without `gh`. `PLAN.md` and the re-check need a `Tier:` line. `--no-ci` only with no CI (no workflows in the worktree or `origin/<base>`, no checks reported). Exit 1 means no merge.

**Update from main before the tier re-check and final gate.** If main moves after the final gate, an earlier gate carries only with a byte-identical PR diff (`CARRY <gate> <old> -> <new>`, logged) or the documented Conductor-verified `polish-nits` carry; otherwise re-gate the new head. Integrate, retest, re-gate and merge combined work; check production if auto-deployed.

## 9. Clean up

**Post-session consolidation and cleanup (MUST).** Once the session's work is complete, all checks and CI are green, and its PRs and code are merged into `main`: consolidate any remaining verified session changes into `main` through the normal validated PR flow, then clean up every leftover artifact of this session (PRs, branches, worktrees, processes).

- **Session scope (NEVER).** Cleanup covers only this session's PRs, branches, worktrees and processes, never other sessions or unrelated work.
- **No data loss (MUST).** Remove or close nothing until `origin/<default>` holds the verified commits and each local branch, remote branch, worktree and PR is independently verified against its own live SHA with no unmerged work, active process or ignored non-cache files; follow `reference.md` and keep and report anything that refuses or drifts.
- Run matching discovered local ds-* skills (Section 4) for lasting lessons; repo-wide reconciliation only for stray work.
- **Repeat nits:** at close-out, promote any nit class repeated `>= 3` times in `~/.local/state/review-metrics/findings.jsonl` into local lint/format rules or structural tests caught in `implement.sh` before review.

## 10. Report in a few lines

Report done work, `Path: quick|gated`, tier, triggers, evidence (commands, results, PR/CI links), gate verdicts, implementer route per step, conductor effort and child-thread ids, blocked gates/epochs, open `Shortcuts`, carried `Not checked` items and blockers; Quick adds qualification, checks, PR/CI link and cleanup. Never call unverified work done.
