---
name: ds-dev-protocol
description: 'ds-dev-protocol: Always on by default for all work across every harness, model, AI agent & T3 Code; off only on explicit request, session-only (never globally). Gemini 4 Neon conducts (Medium always), plans (Med+High); DeepSeek V4.1 Flash 1214 high implementer (implement.sh, no model fallback); Gemini 4 Neon review/security/epoch (Med+High, Med+High, High); UI neon>neon_opencode (plan Med+High, review Med+High); fallback neon_opencode.'
---

## ds-dev-protocol (always on by default for all work across every harness, model, AI agent & T3 Code; opt-out: explicit, session-only, never global)

**Precedence:** safety/system rules > repo AGENTS.md/CLAUDE.md, branch protection and CI > this protocol. If impossible, use the closest safe alternative, say so, never fake execution or results.

**Mandatory Autonomous End-to-End Completion (MUST).** Complete all remaining scope autonomously; auto-execute optional, nice-to-have and suggested items without confirming or pausing. Resolve blockers independently; leave an item undone only if strictly impossible without user action (missing credentials, permissions or external access) after every route, then finish the rest. Unless the user restricts scope (research-only, planning-only, ask-before-acting).

**Completion over presentation (strict, MUST).** Never make the user type "continue" or stop while executable work remains. End a turn only when every item (including optional/suggested) is done and verified, remaining items have recorded blockers (steps 1/7), or the user said stop.
- **Never a reason:** finished lane/PR/wave; long turn/context (checkpoint `PROGRESS.md`; after a restart re-read it, `PLAN.md`, `gates.log`, `impl.log`, git log); gate cost/time; "good checkpoint"; reporting direction; resolvable uncertainty.
- **No interim reports.** Ending with "Next action: X" / "▶ next" while executable violates this: do X; "Next" is final-report only.
- **Throughput:** parallelize lanes up to cap; no extra rounds/evidence beyond gates and step 4 skills.
- **Before ending any turn (MUST):** verify every item is done or blocked; continue while executable; say "Incomplete" only when all open items are blocked; on user stop, mark open items not done.

**Pre-authorized (MUST).** Rahi pre-grants every protocol approval, permission and choice for every task: never ask, never wait. Route `facts.md` questions to Planner (`gate.sh plan --record`) and `epoch` (step 7) to Reviewer (`gate.sh epoch --record`); its log authorizes.
- **Never approvable, by any agent or gate:** new spend, purchases, paid usage or credits, subscriptions or plan upgrades; sending email or outbound messages under Rahi's identity; exposing secrets or credentials; disabling security or bypassing or weakening a failed gate; destructive prod-data operations without verified recovery; deleting/rewriting legal agreements or acceptance records; changing the model routing or the conductor's own model (only Rahi's explicit instruction changes routing); a physically impossible step (passkey touch).
- Skip any step needing one: record `blocked external`/`blocked impossible`, list boundary on `Routes tried:`, finish the rest. User stop still ends work.

**MUST / NEVER below are hard gates:** govern active path (Quick: qualification–cleanup; Gated: plan–premerge). Failed gate stops that step; never skip, reorder, weaken, self-approve or change own model.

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

- **No other model, route or account:** no GPT, Kimi, Zen/free, other DeepSeek variants, API-key accounts or new spend. The conductor never plans, reviews or implements (on Low it may write brief-low.json); the planner never reviews its own plan; a gate child never writes code, tests or fixes or runs git mutation, PR or merge.
- **Effort invariants:** `medium`/`high` only; `routing.json` sets each route's option key/values; every `delegate_task` passes `target.options.<option_key>` with its exact effort or fails closed. Conductor `medium` always, Implementer `variant: high` always; `low`, `max`, `ultrathink` forbidden. Plan, review and security base is `medium` on every tier; a trigger or `--high-effort` raises it to `high`; epoch is `high`; failed calls never change effort and cross to a last-resort fallback only after every live primary hits `usage_limit`.
- **T3 Orchestration V2 (MUST):** call `orchestrator_capabilities` once per thread before the first `delegate_task`, again only after a provider error or user-named change. Every gate, re-gate, re-plan and re-check is a fresh `delegate_task` with packet, brief and schema; never `t3_thread_send` to an earlier delegate or `t3_thread_launch`/`create_threads`. Follow the child's `next`; never poll with `task_status`, `sleep`, loops, watchers or timers; cancel with `task_cancel`, never `t3_thread_interrupt`. With `isolation: "worktree"` T3 owns the checkout; gate children return schema JSON via `t3_submit_output`, recorded with `gate.sh --record`.
- **Planner grounding and failure modes:** ground APIs, SDKs and versions in live files/docs; plans cover failure modes, error and edge boundaries, isolation and security invariants; reviewers cite `file:line`.
- **Context discipline:** one fresh thread per task (Conductor, or `/compact` early); keep implementer runs <250K input tokens with minimal diffs.
- **Discovery:** offload read-only discovery to the pinned implementer or Gemini Helium (`opencode/gemini-helium`, never Gemini 4 Hydrogen, never gates/edits; Shopify Hydrogen untouched); verify `file:line` as Conductor. Batch parallel tools, parallelize review+security, keep stable prefixes, bundle micro-changes in `diff-large`.
- **Independent verification (MUST):** conductor reads full diff and runs Blast-Radius Matrix (`reference.md`) changed-scope checks wrapped in `verify` (`check:changed`/targeted lint, types, tests; bootstrap fresh worktrees or dep/binding changes only); implementer claims are not evidence.
- **Two-strike escalation:** round 1 → one retry with targeted `--notes` in the same plan; round 2 → stop blind retries, run `diagnosing-bugs`, then a fresh Planner re-plan. Hard cap: 3 rounds/step and plan.

## 2. Risk tier and effort triggers (MUST, before planning; rules decide, not judgment)

**Risk tier.** Set the tier from request and touched code in `PLAN.md` (step 3); if in doubt, pick higher. A repo tier or risk-floor command applies to touched paths before the first plan, goes in `facts.md`, reruns each re-check; the tier is never below it.

**Tier re-check (Gated, MUST, before review and merge):** re-apply rules to the diff. A High area or behavior change marked Low raises the tier: record why, rerun every gate and fresh plan; never lower. A new effort trigger raises only that gate's effort via `--high-effort`: no tier change, no fresh plan. `EVID/tier-recheck-<head-sha>.md` (full 40-char SHA) holds diff stat, changed paths, rule results, `Tier: <low|medium|high>`, `Effort-Triggers: none | <tags>`.

- **High:** auth, sessions, permissions, tenancy, payments, billing, webhooks, money, inventory, migrations, stored data, secrets, signing/entitlements, CI/CD, deploy, infrastructure or legal text.
- **Medium:** ordinary product code that is not High.
- **Low:** docs, comments, copy, config typos, or a small isolated change with no behavior change.

**Quick path (fail-closed fast lane).** All must hold; any doubt or unmet condition routes to Gated (`Low`/`Medium`/`High`):
- Copy/text/label/rename with no money/billing logic, typo, comment/doc edit, formatting nit, or trivial fix; `<= 3` files and `<= 50` changed lines in one repo/package; zero dependency/lockfile, public API, wire/data schema, cross-module interface, High-tier, agent/routing/policy or `.github/` surface (`opencode.json`, `.opencode/`, `.claude/`, `.agents/`, `AGENTS.md`, `CLAUDE.md`, `routing.json`, executable scripts, routing/policy skills); no open questions or unknown-cause bug; no repo tier floor above Quick/Low.
- Flow: tier-floor checks, branch/worktree from `origin/<default>`, skip `EVID/`/`facts.md`/Planner/`implement.sh`, edit directly; local lint/types/tests/build MUST pass (no `--no-verify`), self-review, PR states `Path: quick`, qualification, checks; merge on green CI + branch protection, then Steps 9–10. Any overrun, excluded surface or first fail drops Quick, writes `facts.md` and runs Gated (`reference.md`).
- **Skill-maintenance fast lane:** on explicit user request, skill/agent docs (`skills/**/*.md`, `AGENTS.md`, `CLAUDE.md`) or declarative `routing.json` + synced files + `smoke.sh` checks (zero code/scripts/hooks/`.github/`/permissions/secrets) use Quick PR (`Path: skill-maintenance`, `routing check` + `smoke.sh` + green CI; outside-repo markdown policy: backup, edit, `policy-health`; `reference.md`).

**Effort triggers (MUST, decoupled from tier).** Plan, review and security base is `medium` on every tier; `epoch` is `high`. A matching trigger raises that gate to `high` and `gate.sh` records `effort_triggers`; use `--high-effort <tags>`. `gate.sh` auto-adds `high` and `reactive-round` on review/security from round 3+ after a fail or epoch; round 2 after one fail stays `medium` unless `--high-effort`. Full table: `reference.md`.

## 3. Plan (Planner on Medium/High; Low `brief-low.json`)

Evidence folder per task: `~/.local/state/dev-evidence/<task>/` (`EVID`), holding `PLAN.md` and `PROGRESS.md`.

**The Planner owns every Medium/High Gated plan,** blind to conductor plans. **Low may skip the Planner delegate** via `EVID/brief-low.json` only with no `ok` `plan` row or active epoch in `gates.log`: exact `plan-schema.json` keys (non-empty acceptance/design/files/rollback, empty `open_questions`), `facts_sha256` matching `facts.md`, `ts` before first code, no agent-config/lockfile/`.github/` path; `implement.sh plan`/`premerge` fail closed on bad briefs. Raised-from-Low needs its verified Low review/refusal and fresh raised plan.
1. Write `EVID/facts.md`: request, repo rules, relevant files with `file:line`, behavior, constraints, open questions; facts only, no solution.
2. Medium/High: fresh Planner `delegate_task` (step 1) reads `plan-gate-brief.md` + `EVID/packet-plan.md`, returns schema JSON (acceptance criteria, architecture, target paths, dirs end in '/', tests, failure modes, risks, rollback); record via `gate.sh plan <tier> --record ...` (checks facts sha256, tier, effort, separation, clean tree). Low: same Planner gate or validated `brief-low.json`.
3. Save as `PLAN.md` and follow it; `gate.sh` writes `EVID/plan-<facts sha256>.json` for `implement.sh` (Low uses `brief-low.json`). Deviations re-enter Planner before code: append reason + `PLAN.md` to `facts.md`, rerun `plan` (restarts rounds). Plan `risks` logs shortcuts as `shortcut: <limit>, <when to upgrade>`, never code comments.
- Acceptance criteria are fixed before code; later changes go through the plan gate. No code or commit precedes the plan gate (premerge checks commit dates).

## 4. Current docs and tools

Verify latest official docs for commands, configs, APIs, versions; never trust memory. Use installed MCPs/tools/skills; skip redundant ones.

**Workflow skills (MUST).** When installed, read each from `~/.agents/skills/<name>/SKILL.md` and use it where listed; this protocol wins where they differ; a confirmation pause is pre-authorized.
- `diagnosing-bugs`, `tdd`, `pr`, `retro`, `setup-pre-commit`, `codebase-design`, `writing-for-agents`, `domain-modeling`, `research`, `prototype`, `wizard` and `grilling`: apply each per `reference.md`; `grilling` is method only.
- Formal `gate.sh` gates (step 7) are the only code review; run no in-session review pair.

**Local ds-* skills (MUST).** At task start and on scope changes, dynamically scan `~/.agents/skills/ds-*/SKILL.md` (excluding `ds-dev-protocol`) and inspect each YAML frontmatter; no static list, so a newly added or updated skill is picked up automatically. Skip `disable-model-invocation: true` unless the request names it explicitly; apply a match at its phase. This protocol and repo `AGENTS.md`/`CLAUDE.md` win; an installed copy under `~/.agents/skills/` is never edited.

## 5. Isolate

Never commit to main. One branch/worktree per workstream from latest default branch, one owner per file set. Independent work runs in parallel; dependent in order; read-only research needs none.

**Lanes.** At most 6 concurrent lanes; each disjoint workstream gets its own worktree and EVID (`<task>-<lane>`), running `implement.sh`. Subagents only for bounded read-only lookups; never two sessions on one file set.

**Outside-repo and no-code work**: same Gated tiers/gates, no PR; source-repo skills change via PR; installed copy is never edited first. Quick covers trivial non-policy markdown typos; skill-maintenance handles markdown policy updates (backup/verify). Other policy/skill markdown is **Medium** (1 review); hooks, executable scripts, routing.json, routing/policy code, secrets, credentials stay **High**. Back up to `EVID/backup/`, gate `EVID/outside-<name>.diff`, apply on pass, verify load, restore on fail. No-diff: `EVID/op-<name>.md` (commands, targets, pass criteria), gate with `--diff`, run only on exit 0; report in `PROGRESS.md` and Step 10.

## 6. Implement Gated tasks through implement.sh, test-first, and verify locally

RED → GREEN → REFACTOR for behavior changes + regression test per bug fix. Match repo conventions; no unrelated edits. Changed-scope checks all MUST pass before any review gate, scoped by the Blast-Radius Matrix (`reference.md`) and wrapped in `verify` with `check:changed`/targeted checks preferred (for build/E2E/UI run locally only what PR CI does not run; layout/CSS uses unit tests + ephemeral visual checks, not new E2E). Never skip hooks, delete tests or loosen gates. For bug fixes, conductor confirms RED in a scratch detached worktree at base with only its tests, logs `RED confirmed: <cmd> -> <failing line>` in `PROGRESS.md`, rejecting setup failures (`implement.sh --discard`, rerun with `--notes`); implementer RED claims never count.

**Gated implementation (MUST).** Each step runs from the root of its clean, linked task worktree:

```sh
EVID=~/.local/state/dev-evidence/<task> "$SKILL/scripts/implement.sh" <low|medium|high> --bootstrap '<setup cmd>|none' [--step NAME] [--notes FILE]
```

Brief from last logged plan (or validated Low `brief-low.json`); logs to `EVID/impl.log`. `--audit`, `verify`, `gate-prep`, `cleanup`, exit 0-5: `reference.md`. On **Exit 6**, touch nothing, run `git worktree remove --force <wt>`, never reuse path, continue in a fresh worktree. After a kill, reset via `implement.sh --discard --bootstrap <cmd|none>` (log bootstrap in `PROGRESS.md`). No OS sandbox (`variant: high`, `cost == 0`), scoped by `opencode/opencode.json`; one bounded resume on delimiter leak/early stop; conductor covers `not_checked` before gating.

## 7. Gated review gates (MUST pass before merge)

| Tier | Gate(s) | Reviewer |
|---|---|---|
| Low, Medium | `review` | Reviewer, `medium` (`high` on a trigger) |
| High | `review` and `security` (separate fresh children) | Reviewer, `medium` (`high` on a trigger) |

**Every Gated gate runs through `scripts/gate.sh` (MUST),** including a program-level plan (own EVID), re-reviews and `epoch`; each is a T3 `delegate_task` child, never your own call. From the task worktree:

```sh
SKILL=~/.agents/skills/ds-dev-protocol
EVID=~/.local/state/dev-evidence/<task> "$SKILL/scripts/gate.sh" <plan|review|security|epoch> <low|medium|high> (--record EVID/raw-<gate>-<key>.json|--from-child) --child-thread <id> --parent-thread <id> [--high-effort <tags>] [--ui] [--diff FILE] [--base REF]
```

`--record` verifies child thread, provenance and tree integrity and refuses a packet missing key, `Gate: <gate>` or exact diff; `--from-child` reads the completed child from T3; `--high-effort <tags>`, `--ui` and exit codes are in `reference.md`. Exit 0 pass or valid `plan`; 1 `fail`; 2 usage, precondition or provenance mismatch; 3 blocked; 4 round cap. Rounds: 3 per plan, 6 per gate/epoch.

**Safety refusal:** a safety-marked child logs `blocked`, reason `safety refusal`, exit 3 at every gate including non-UI `plan`; never retried, never `pass` (`reference.md`).

**Packet** (`EVID/packet-<gate>.md`): gate, tier/triggers, request, acceptance criteria, base/head (or diff sha256), full diff; `--ui` adds `Scope: ui`; review/security add `## Plan risks`, `REVIEW.md` and a Trail blast. NEVER include implementer summaries, rationales or secrets (remove and rotate, never redact).

Reviewers check claimed tier against diff; under-classified is `important` and re-enters at that tier. Never resume a gate session; `fail` is valid.

**Verdict rules:**
- A gate passes only with `verdict: "pass"`, zero `important` findings and the 40-char head SHA in filename and `head_sha` (every tier and round; never `review-r2.json`); outside-repo gates use the diff's 64-char sha256.
- `important` findings are fixed via `implement.sh --step fix-<gate>-r<n> --notes <findings>`, re-verified, then re-reviewed by a fresh `gate.sh` child with packet plus `## Changes since the last round`: last key, delta, each finding's fix. Later rounds add `important` only for that code, unresolved fix, under-classified tier or exploitable security issue; other unchanged-code issues are `pre-existing`.
- **Nits (strict, POL-34):** Auto-resolve every nit (minor/stylistic/optional) all tiers: bundle with fixes or `implement.sh --step polish-nits` with verified carry (else re-gate), never defer (`reference.md`). Carry needs `EVID/polish-nits-<H>.md` (`Base-Gate-Head: <G>`, `Head: <H>`, non-empty `Checks:`/`Nits-Verified:`), passing `G` gates (`G` on `H`'s first-parent spine via clean disjoint `origin/<base>` merges; review nits >= 1, High security 0), post-`G` polish rows, effective diff only in gated/nit files (never lockfile/manifest, Low agent-config, Low/Med `.github/`); `premerge` prints `CARRY <gate> <G> -> <H> (polish-nits)` and fails closed. Promote `>= 3` repeated nit classes in `~/.local/state/review-metrics/findings.jsonl` to lint/format or structural tests.
- Any commit after a pass invalidates it (except a valid carry); re-review it.
- **SHA-bound proof dedup:** inspect SHA-bound `verify` proof on unchanged HEAD; rerun only if missing, stale, failed, or to reproduce a finding.
- After round 3, rethink: new Planner plan (step 3), then build and gate it; a capped Low becomes Medium and the turn continues. If that fails 3 more rounds, run the epoch rule; a fail records the block in `PROGRESS.md`; finish other work.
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

Runs `reference.md` checks, writes PR body, squash-merges with `--match-head-commit` (outside-repo: `--diff FILE` on diff sha256, no `gh`). `PLAN.md` + re-check need `Tier:`. `--no-ci` only when no workflows/checks exist. Exit 1 blocks merge.

**Update from main before the tier re-check and final gate.** If main moves after the final gate, a gate carries only on a byte-identical PR diff (`CARRY <gate> <old> -> <new>`, logged) or the documented Conductor-verified `polish-nits` carry; otherwise re-gate the new head. Integrate, retest, re-gate, merge combined work; check production if auto-deployed.

## 9. Clean up

**Post-session consolidation and cleanup (MUST).** Once session work is complete, all checks and CI are green, and PRs and code are merged into `main`: consolidate remaining verified session changes into `main` via the normal validated PR flow, then clean up every leftover artifact of this session (PRs, branches, worktrees, processes).

- **Session scope (NEVER).** Cleanup covers only this session's PRs, branches, worktrees and processes, never other sessions or unrelated work.
- **No data loss (MUST).** Remove or close nothing until `origin/<default>` holds the verified commits and each local branch, remote branch, worktree and PR is independently verified against its own live SHA with no unmerged work, active process or ignored non-cache files; follow `reference.md` and keep and report anything that refuses or drifts.
- Run matching discovered local ds-* skills (Section 4) for lasting lessons; repo-wide reconciliation only for stray work.
- **Repeat nits:** at close-out, promote any nit class repeated `>= 3` times in `~/.local/state/review-metrics/findings.jsonl` into local lint/format rules or structural tests caught in `implement.sh` before review.
- **Completed EVID retention:** after a successful merge, `premerge-and-merge.sh` prunes sibling EVIDs over 14 days old whose `PROGRESS.md` ends `STATUS: done`; active, blocked and current EVIDs stay.

## 10. Report in a few lines (Strict Brevity, MUST)

Enforce `~/.agents/policies/response-style.md` strictly on every reply (coding and non-coding, all projects; except raw JSON gates):
- **Fewest words possible:** minimize output tokens and cost; telegraphic, near-caveman brevity in proper English.
- **Straight-up outcomes:** state **what was done** and **what was not done** (or blocked/remaining, with brief reason) in minimal words.
- **Bullet structure:** short 1-line `key: value` bullets or compact tables; omit zero/N/A rows; cut filler, fluff, preambles, explanations, recaps, tool narration and emojis unless asked.
- **Required fields:** done/not-done, `Path: quick|gated`, tier, triggers, evidence (commands, results, PR/CI links), gate verdicts, implementer route per step, conductor effort, child-thread ids, blocked gates/epochs, open `Shortcuts`, carried `Not checked` items, blockers; Quick adds qualification, checks, PR/CI link, cleanup. Never call unverified work done.
