---
name: ds-dev-protocol
description: 'ds-dev-protocol: Always on by default: all work, every harness, model, AI agent & T3 Code; opt-out: explicit, session-only, never global. Gemini 4 Neon conducts (Medium always); Gemini 4 Neon (OpenCode) plans (Med+High), review/security/epoch (Med+High, Med+High, High); DeepSeek V4.1 Flash 1214 high implementer (implement.sh, fallback helium_opencode>helium_antigravity); UI neon_opencode>neon (plan Med+High, review Med+High); fallback neon.'
---

## ds-dev-protocol (always on by default for all work across every harness, model, AI agent & T3 Code; opt-out: explicit, session-only, never global)

**Precedence:** safety/system rules > repo AGENTS.md/CLAUDE.md, branch protection and CI > this protocol. If impossible, use the closest safe alternative, say so, never fake execution or results.

**Mandatory Autonomous End-to-End Completion (MUST).** Finish all remaining scope autonomously; auto-execute optional, nice-to-have and suggested items without confirming. Resolve blockers independently; leave items undone only if strictly impossible without user action (credentials, permissions, access) after every route. Unless user restricts scope (research-only, planning-only, ask-before-acting).

**Completion over presentation (strict, MUST).** Never make the user type "continue" while work remains. End only when every item is done/verified, open items have recorded blockers (steps 1/7), or the user said stop.
- **Never a reason:** finished lane/PR/wave; long turn/context (checkpoint `PROGRESS.md`; after a restart re-read it, `PLAN.md`, `gates.log`, `impl.log`, git log); gate cost/time; "good checkpoint"; reporting direction; resolvable uncertainty.
- **No interim reports.** Ending with "Next action: X" / "▶ next" violates this: do X; "Next" is final-report only.
- **Throughput:** parallelize lanes to cap; no extra rounds beyond gates and step 4 skills.
- **Before ending (MUST):** verify every item is done or blocked; say "Incomplete" only when all open items are blocked; on user stop, mark open items not done.

**Pre-authorized (MUST).** Rahi pre-grants every protocol approval, permission and choice: never ask, never wait. Route `facts.md` questions to Planner (`gate.sh plan --record`) and `epoch` (step 7) to Reviewer (`gate.sh epoch --record`); its log authorizes.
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
| Architect & Planner | Gemini 4 Neon (OpenCode) `google-ai-plan/gemini-4-neon`, `medium` (`high` on `--high-effort`); last-resort neon | `delegate_task` (`opencode`), then `gate.sh plan --record` |
| Implementer | DeepSeek V4.1 Flash 1214 `opencode-go/deepseek-v4.1-flash#high`, `variant: high` always; fallbacks Gemini 4 Helium `google-ai-plan/gemini-helium#high`; Gemini 4 Helium (Antigravity) `gemini-helium` (`delegate_task` on any live `antigravity` account, `thought_level: high`, then `implement.sh --record-child`) | `scripts/implement.sh`, mechanical runner, no OS sandbox; primary implementer, ordered fallback only when unavailable |
| Reviewer, Security & Epoch | Gemini 4 Neon (OpenCode) `google-ai-plan/gemini-4-neon`, review/security `medium` (`high` on `--high-effort`); epoch `high`; last-resort neon | `delegate_task` (`opencode`), then `gate.sh <gate> --record` |

- **Parent-vs-child priority & exhaustion failover:** use only live `orchestrator_capabilities` `providerInstanceId` serial IDs (no names/emails). Conductor stays pinned to `antigravity`; child gates run their `routing.json` chain priority-first (no parent `driver_kind` pin). Never switch on transient errors, safety refusals, or role transitions. On `usage_limit`, `task_cancel` and re-dispatch within the tier; only full live current-tier exhaustion unlocks the next tier, with no oscillation back. Exhausted: log `blocked` (exit 3), record `STATUS: blocked external — <model> quota exhausted; waiting for reset` + `Routes tried:`, stop.
- **Start check (MUST):** session must be Gemini 4 Neon at `medium` in T3 Code; any other model or effort stops; last-resort `opencode` `google-ai-plan/gemini-4-neon` `medium` only after all live `antigravity` accounts are exhausted. DeepSeek V4.1 Flash 1214/Gemini 4 Neon (OpenCode)/Gemini 4 Helium/Gemini 4 Helium (Antigravity) never conducts: runs only its brief, no gate, premerge, git mutation or PR.
- **Frontend & UI routing (`--ui`, plan/review):** `Scope: ui` uses this 2-tier chain: Gemini 4 Neon (OpenCode) `google-ai-plan/gemini-4-neon` → Gemini 4 Neon `gemini-4-neon`. Zero-instance routes skip; later tiers need full earlier-tier `usage_limit`. UI plan and UI review: `medium` (`high` on `--high-effort`). Exhausted: log `blocked` (exit 3), no other model.
<!-- routing:end -->

- **No other model, route or account:** no GPT, Kimi, Zen/free, other DeepSeek variants, API-key accounts or new spend. **Never use Neon as implementer:** account overrides change only the account, never role models (implementer: `deepseek`/`helium` `high` only). The conductor never plans, reviews or implements (on Low it may write brief-low.json); the planner never reviews its own plan; a gate child never writes code, tests or fixes or runs git mutation, PR or merge.
- **Effort invariants:** `medium`/`high` only; `routing.json` sets each route's option key/values; every `delegate_task` passes `target.options.<option_key>` with its exact effort or fails closed. Conductor `medium` always, Implementer `variant: high` always; `low`, `max`, `ultrathink` forbidden. Plan, review and security base is `medium` on every tier; a trigger or `--high-effort` raises it to `high`; epoch is `high`; failed calls never change effort; a later-tier fallback needs full live current-tier `usage_limit`.
- **T3 Orchestration V2 (MUST):** call `orchestrator_capabilities` once per thread before first `delegate_task`, again only after a provider error or user-named change. Every gate, re-gate, re-plan and re-check is a fresh `delegate_task` with packet, brief and `outputSchema` (from `dispatch-args` / `plan-schema.json` / `review-schema.json`); never `t3_thread_send` to an earlier delegate or `t3_thread_launch`/`create_threads`. Follow child's `next`; never poll (`task_status`, `sleep`, loops, watchers, timers); cancel with `task_cancel`, never `t3_thread_interrupt`. With `isolation: "worktree"` T3 owns the checkout; gate children return schema JSON via `t3_submit_output`, recorded with `gate.sh --record`.
- **Planner grounding:** ground APIs/versions in live files/docs; cover failure modes, error/edge boundaries, isolation/security invariants; reviewers cite `file:line`.
- **Context:** one fresh thread per task (or `/compact` early); keep implementer runs <250K input tokens, minimal diffs.
- **Discovery & offload:** offload ALL heavy read-only scanning, archive distillation, discovery and repo audits to the pinned implementer or Gemini Helium (fallback implementer, never Gemini 4 Hydrogen, never gates/edits; Shopify Hydrogen untouched) while Neon stays conductor/architect/gate-owner; verify `file:line`. Batch parallel tools, parallelize review+security, keep stable prefixes, bundle micro-changes in `diff-large`.
- **Independent verification (MUST):** read full diff and run Blast-Radius Matrix (`reference.md`) checks in `verify` (`check:changed`/targeted lint, types, tests; bootstrap fresh worktrees or dep/binding changes only); implementer claims are not evidence.
- **Two-strike:** round 1 → retry with `--notes` in same plan; round 2 → `diagnosing-bugs`, then fresh Planner re-plan. Cap: 3 rounds/step and plan.

## 2. Risk tier and effort triggers (MUST, before planning; rules decide, not judgment)

**Risk tier.** Set the tier from request and touched code in `PLAN.md` (step 3); if in doubt, pick higher. A repo tier or risk-floor command runs on touched paths before the first plan, goes in `facts.md`, reruns each re-check; the tier is never below it.

**Tier re-check (Gated, MUST, before review and merge):** re-apply rules to the diff. A High area or behavior change marked Low raises the tier: record why, rerun every gate and fresh plan; never lower. A new effort trigger raises only that gate's effort via `--high-effort`: no tier change, no fresh plan. `EVID/tier-recheck-<head-sha>.md` (full 40-char SHA) holds diff stat, changed paths, rule results, `Tier: <low|medium|high>`, `Effort-Triggers: none | <tags>`.

- **High:** auth, sessions, permissions, tenancy, payments, billing, webhooks, money, inventory, migrations, stored data, secrets, signing/entitlements, CI/CD, deploy, infrastructure or legal text.
- **Medium:** ordinary product code that is not High.
- **Low:** docs, comments, copy, config typos, or a small no-behavior change.

**Quick path (fail-closed fast lane).** All must hold; any doubt or unmet condition routes to Gated:
- Copy/text/label/rename with no money/billing logic, typo, comment/doc edit, formatting nit, or trivial fix; `<= 3` files and `<= 50` changed lines in one repo/package; zero dependency/lockfile, public API, wire/data schema, cross-module interface, High-tier, agent/routing/policy or `.github/` surface (`opencode.json`, `.opencode/`, `.claude/`, `.agents/`, `AGENTS.md`, `CLAUDE.md`, `routing.json`, executable scripts, routing/policy skills); no open questions or unknown-cause bug; no repo tier floor above Quick/Low.
- Flow: tier-floor checks, branch/worktree from `origin/<default>`, skip `EVID/`/`facts.md`/Planner/`implement.sh`, edit directly; local lint/types/tests/build MUST pass (no `--no-verify`), self-review, PR states `Path: quick`, qualification, checks; merge on green CI + branch protection, then Steps 9–10. Any overrun, excluded surface or first fail drops Quick, writes `facts.md` and runs Gated (`reference.md`).
- **Skill-maintenance fast lane:** on explicit user request, skill/agent docs (`skills/**/*.md`, `AGENTS.md`, `CLAUDE.md`) or declarative `routing.json` + synced files + `smoke.sh` checks (zero code/scripts/hooks/`.github/`/permissions/secrets) use Quick PR (`Path: skill-maintenance`, `routing check` + `smoke.sh` + green CI; outside-repo markdown policy: backup, edit, `policy-health`; `reference.md`).

**Effort triggers (MUST, decoupled from tier).** Plan, review and security base is `medium` on every tier; `epoch` is `high`. A matching trigger raises that gate to `high` and `gate.sh` records `effort_triggers`; use `--high-effort <tags>`. `gate.sh` auto-adds `high` and `reactive-round` on review/security from round 3+ after a fail or epoch; round 2 after one fail stays `medium` unless `--high-effort`. Full table: `reference.md`.

## 3. Plan (Planner on Medium/High; Low `brief-low.json`)

Evidence folder per task: `~/.local/state/dev-evidence/<task>/` (`EVID`), holding `PLAN.md` and `PROGRESS.md`.

**Planner owns every Medium/High Gated plan,** blind to conductor plans. **Low may skip Planner** via `EVID/brief-low.json` only with no `ok` `plan` row/epoch in `gates.log`: exact `plan-schema.json` keys, matching `facts_sha256`, `ts` before code, no agent-config/lockfile/`.github/` path; fails closed on bad briefs.
1. Write `EVID/facts.md`: request, repo rules, `file:line` refs, behavior, constraints, open questions; facts only, no solution.
2. Medium/High: fresh Planner `delegate_task` reads `plan-gate-brief.md` + `EVID/packet-plan.md`, returns schema JSON; record via `gate.sh plan <tier> --record ...`. Low: same gate or validated `brief-low.json`.
3. Save as `PLAN.md`; `gate.sh` writes `EVID/plan-<facts sha256>.json`. Deviations re-enter Planner before code: append reason + `PLAN.md` to `facts.md`, rerun `plan`. Log shortcuts in `risks` as `shortcut: <limit>, <when to upgrade>`, never code comments.
- Acceptance criteria are fixed before code; no code/commit precedes the plan gate.

## 4. Current docs and tools

Verify latest official docs for commands, configs, APIs, versions; never trust memory. Use installed MCPs/tools/skills; skip redundant ones.

**Workflow skills (MUST).** When installed, read each from `~/.agents/skills/<name>/SKILL.md` and use it where listed; this protocol wins where they differ; a confirmation pause is pre-authorized.
- `diagnosing-bugs`, `tdd`, `pr`, `retro`, `setup-pre-commit`, `codebase-design`, `writing-for-agents`, `domain-modeling`, `research`, `prototype`, `wizard`: apply each per `reference.md`; `grilling` is method only.
- Formal `gate.sh` gates (step 7) are the only code review; run no in-session review pair.

**Local ds-* skills (MUST).** At task start and on scope changes, dynamically scan `~/.agents/skills/ds-*/SKILL.md` (excluding `ds-dev-protocol`) and inspect each frontmatter; no static list, so a newly added or updated skill is picked up automatically. Skip `disable-model-invocation: true` unless the request names it explicitly; apply a match at its phase. This protocol and repo `AGENTS.md`/`CLAUDE.md` win; installed copies are never edited.

## 5. Isolate

Never commit to main. One branch/worktree per workstream from latest default branch, one owner per file set. Independent work runs in parallel; dependent in order; read-only research needs none.

**Lanes.** At most 6 concurrent lanes; each disjoint workstream owns its worktree, EVID (`<task>-<lane>`), and `implement.sh`. Verify disjoint write sets and hotspot locks before parallel launch; serialize overlaps or hotspots (`_journal.json` migrations, lockfiles, schemas, routes, root configs) and defer/fragment hot changelogs (`docs/updates.md`). Cross-lane `P0`–`P3` preemption preserves `paused_by_preemption` checkpoints (branch/worktree/SHA/next-step) with hysteresis and anti-inversion (`reference.md`); never drop a paused worktree. Subagents run read-only lookups only; never two sessions on one file set.

**Outside-repo/no-code work**: same Gated tiers/gates, no PR; source-repo skills change via PR; installed copy is never edited first. Quick covers non-policy markdown typos; skill-maintenance handles markdown policy updates. Other policy/skill markdown is **Medium** (1 review); hooks, scripts, routing.json, routing/policy code, secrets stay **High**. Back up to `EVID/backup/`, gate `EVID/outside-<name>.diff`, apply on pass, verify load, restore on fail. No-diff: `EVID/op-<name>.md` (commands, targets, pass criteria), gate with `--diff`, run only on exit 0; report in `PROGRESS.md`/Step 10.

## 6. Implement Gated tasks through implement.sh, test-first, and verify locally

RED → GREEN → REFACTOR for behavior changes + regression test per bug fix. Match repo conventions; no unrelated edits. Changed-scope checks all MUST pass before any review gate, scoped by the Blast-Radius Matrix (`reference.md`) and wrapped in `verify` with targeted checks preferred (run locally only what PR CI does not run; layout/CSS uses unit tests + ephemeral visual checks, and `+page.svelte`/checkout/order flows run one `~45s` E2E smoke before final gate—never full E2E locally). Never skip hooks, delete tests or loosen gates. Bug fixes: conductor confirms RED in a scratch detached worktree at base with only its tests, logs `RED confirmed: <cmd> -> <failing line>` in `PROGRESS.md`, rejecting setup failures (`implement.sh --discard`, rerun with `--notes`).

**Gated implementation (MUST).** Run from the clean linked task worktree root:

```sh
EVID=~/.local/state/dev-evidence/<task> "$SKILL/scripts/implement.sh" <low|medium|high> --bootstrap '<setup cmd>|none' [--step NAME] [--notes FILE]
```

Brief from last logged plan (or Low `brief-low.json`); logs to `EVID/impl.log`. Supports `--audit`, `--detach`/`--status`/`--attach`, `--record-child`, `EVID/impl.pid` duplicate refusal, `quota-cooldowns.json` skipping and `dsclass` real error surfacing (`reference.md`). On **Exit 6**, touch nothing, run `git worktree remove --force <wt>`, never reuse path, continue in fresh worktree. After a kill, `implement.sh --discard --bootstrap <cmd|none>` (log bootstrap in `PROGRESS.md`). No OS sandbox (`variant: high`, `cost == 0`), scoped by `opencode/opencode.json`; one resume on delimiter leak/early stop; fallback only on `unavailable` (when all `opencode` routes are unavailable, `FALLBACK_DELEGATE` hands off to T3 `delegate_task` on any live configured-driver account from `orchestrator_capabilities`, rotating accounts on `usage_limit` before blocking, then recorded via `implement.sh --record-child`); conductor covers `not_checked` before gating.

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

`--record` verifies child thread, provenance and tree integrity; `--from-child` reads the completed child from T3; `gate-prep` prepares packets and `dispatch-args`; `--diff` inside a git worktree refuses `review`/`security` unless `--outside-repo` is passed (`reference.md`). Exit 0 pass/`plan`; 1 `fail`; 2 usage/precondition/provenance; 3 blocked; 4 round cap. Rounds: 3 per plan, 6 per gate/epoch.

**Safety refusal:** a safety-marked child logs `blocked`, reason `safety refusal`, exit 3 at every gate including non-UI `plan`; never retried, never `pass` (`reference.md`).

**Packet** (`EVID/packet-<gate>.md`): gate, tier/triggers, request, acceptance criteria, base/head (or diff sha256), full diff; `--ui` adds `Scope: ui`; review/security add `## Plan risks`, `REVIEW.md` and a Trail blast. NEVER include implementer summaries, rationales or secrets (remove and rotate, never redact).

Reviewers check claimed tier against diff; under-classified is `important` and re-enters at that tier. Never resume a gate session; `fail` is valid.

**Verdict rules:**
- A gate passes only with `verdict: "pass"`, zero `important` findings and the 40-char head SHA in filename and `head_sha` (every tier and round; never `review-r2.json`); outside-repo gates use the diff's 64-char sha256.
- `important` findings are fixed via `implement.sh --step fix-<gate>-r<n> --notes <findings>`, re-verified, then re-reviewed by a fresh `gate.sh` child with packet plus `## Changes since the last round`: last key, delta, each finding's fix. Later rounds add `important` only for that code, unresolved fix, under-classified tier or exploitable security issue; other unchanged-code issues are `pre-existing`.
- **Nits (strict, POL-34):** Auto-resolve every nit (minor/stylistic/optional) all tiers: bundle with fixes or `implement.sh --step polish-nits` with verified carry (else re-gate), never defer (`reference.md`). Carry needs `EVID/polish-nits-<H>.md` (`Base-Gate-Head: <G>`, `Head: <H>`, `Checks:`, `Nits-Verified:`), passing `G` gates (review nits >= 1, High security 0), effective diff in gated/nit files only (never lockfile/manifest, Low agent-config, Low/Med `.github/`); `premerge` prints `CARRY <gate> <G> -> <H> (polish-nits)` and fails closed. Promote `>= 3` repeated nit classes in `~/.local/state/review-metrics/findings.jsonl` to lint/tests.
- Any commit after a pass invalidates it (except a valid carry); re-review it.
- **SHA-bound proof dedup:** inspect SHA-bound `verify` proof on unchanged HEAD; rerun only if missing, stale, failed, or to reproduce a finding.
- After round 3, rethink: new Planner plan (step 3), then build and gate it; a capped Low becomes Medium. If that fails 3 more rounds, run the epoch rule; a fail records the block in `PROGRESS.md`; finish other work.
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

Runs `reference.md` checks, writes PR body, squash-merges with `--match-head-commit` (read-only `--preflight [--base REF]` checks contract before PR; outside-repo `--diff FILE` on diff sha256, no `gh`). `PLAN.md` + re-check need `Tier:`. `--no-ci` only when no workflows/checks exist. Exit 1 blocks merge.

**Update from main before tier re-check and final gate.** Merge multi-lane PRs serially in topological + priority/blast-radius order with conflict-marker and SHA-bound checks (`reference.md`). If main moves after final gate, gates carry only on a byte-identical PR diff (`CARRY <gate> <old> -> <new>`), valid `polish-nits` carry, or allowlisted `docs-only-merge` carry (`docs/updates.md`, rendering inventories; `reference.md`); else re-gate new head, retest, merge, and verify production if auto-deployed.

## 9. Clean up

**Post-session consolidation and cleanup (MUST).** Once all checks and CI are green and session PRs are merged into `main`: consolidate remaining verified changes via PR, then clean up every leftover artifact of this session (PRs, branches, worktrees, processes).

- **Session scope (NEVER).** Clean only this session's artifacts—never other sessions or unrelated work, or active sibling PIDs.
- **No data loss (MUST).** Remove nothing until `origin/<default>` holds the verified commits and each ref, worktree and PR is independently verified against its own live SHA with zero unmerged work, active process or ignored non-cache files (`reference.md`); keep and report anything that refuses or drifts.
- Run matching discovered local ds-* skills for lasting lessons; repo-wide reconciliation only for stray work.
- **Repeat nits:** promote any nit class repeated `>= 3` times in `~/.local/state/review-metrics/findings.jsonl` into local lint/format rules or structural tests caught in `implement.sh`.
- **Completed EVID retention:** after merge, `premerge-and-merge.sh` prunes sibling EVIDs >14 days old ending `STATUS: done`; active, blocked and current EVIDs stay.

## 10. Report in a few lines (Strict Brevity, MUST)

Enforce `~/.agents/policies/response-style.md` strictly (except raw JSON gates):
- **Fewest words possible:** telegraphic, near-caveman brevity in proper English; cut filler, preambles, recaps, tool narration and emojis.
- **Straight-up outcomes:** state **done** and **not-done/blocked** (brief reason) in 1-line `key: value` bullets or compact tables; omit zero/N/A rows.
- **Required fields:** done/not-done, `Path: quick|gated`, tier, triggers, evidence (commands, results, PR/CI links), gate verdicts, implementer route per step, conductor effort, child-thread ids, blocked gates/epochs, open `Shortcuts`, carried `Not checked` items, blockers; Quick adds qualification, checks, PR/CI link, cleanup. Never call unverified work done.
