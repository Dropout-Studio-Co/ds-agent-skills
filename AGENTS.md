# ds-agent-skills — notes for agents

Repository of Dropout Studio AI-agent skills (the `ds-*` skills plus the `dropout-studio-admin`
naming exception). Each directory under `skills/` is an installable Agent Skill; this repository is
the source of truth, and `~/.agents/skills/<name>` is kept in sync with `main` automatically (see
[Automatic sync](#automatic-sync)).

`crates/ds-agent-docs/` holds the Rust CLI that performs the `ds-agent-docs` audit and session
collection (`audit`, `collect`). It lives outside `skills/` so `agent-skills-sync` stays text-only and
under its 5 MB limit.

## Commands

```sh
cargo test --manifest-path crates/ds-agent-docs/Cargo.toml --locked  # Rust CLI tests
cargo clippy --manifest-path crates/ds-agent-docs/Cargo.toml --all-targets -- -D warnings  # Rust lint gate
cargo fmt --manifest-path crates/ds-agent-docs/Cargo.toml --all --check  # Rust formatting gate
cargo install --locked --path crates/ds-agent-docs  # install the ds-agent-docs CLI from this checkout
cargo test --manifest-path crates/ds-skills/Cargo.toml --locked  # ds-skills CLI tests (pure Rust)
cargo clippy --manifest-path crates/ds-skills/Cargo.toml --all-targets -- -D warnings  # ds-skills lint gate
cargo fmt --manifest-path crates/ds-skills/Cargo.toml --all --check  # ds-skills formatting gate
cargo install --locked --path crates/ds-skills  # install the ds-skills CLI from this checkout
bash skills/ds-dev-protocol/tests/smoke.sh  # ds-dev-protocol smoke tests (fake CLIs)
ds-skills routing --skill-dir skills/ds-dev-protocol check  # routing.json vs its derived files: 0 in sync, 1 drifted
ds-skills routing --skill-dir skills/ds-dev-protocol sync   # rewrite opencode/opencode.json + the SKILL.md routing block
ds-skills verify --evid EVID --step NAME [--tail N] -- CMD...  # stream CMD stdout+stderr to EVID/verify-NAME.log and return its exit code
ds-skills gate-prep --skill-dir SKILL --evid EVID GATE TIER [flags]  # chain clean-tree, gate build-packet, gate.sh --preflight and gate dispatch-args
ds-skills cleanup --worktree PATH --branch BRANCH [--base DEFAULT]  # safe Step 9 worktree and branch cleanup
ds-skills implement --skill-dir SKILL sanity WORKTREE BASE  # local hard/warn sanity scan over added lines
ds-skills implement --skill-dir SKILL audit-notes --evid EVID --worktree WT --out OUT  # bounded pre-gate audit notes
EVID=<dir> skills/ds-dev-protocol/scripts/implement.sh --audit <low|medium|high> --bootstrap <cmd|none> [--base REF] [--notes FILE]  # pre-gate audit round
git config core.hooksPath .githooks  # once per clone: the pre-commit hook keeps routing.json and its derived files staged
diff -rq -x __pycache__ -x graft skills/<name> ~/.agents/skills/<name>  # drift check: must print nothing
rsync -a --exclude '__pycache__/' --exclude 'graft/.cache/' skills/<name>/ ~/.agents/skills/<name>/  # sync one skill
~/.agents/bin/agent-skills-sync --dry-run  # sync: show what the next run would do, change nothing
```

The Rust CLI in `crates/ds-agent-docs/` runs a read-only cross-agent instruction and documentation
audit (`audit --repo R [--scope P]`) and collects and redacts session evidence (`collect`); it is what
`skills/ds-agent-docs/SKILL.md` invokes.

Run the drift check from an up-to-date `main` before starting a change to a skill: it must print
nothing (any difference is local drift; bring it into the repository first). After the change is
merged, sync from the merged `main` with the rsync, then run the drift check again: it must print
nothing. A file deleted in the repository is removed from the installed copy by hand before that
final check. Files the sync never copies (for example `.agent-skills-sync` or `.DS_Store`) can show
up as `Only in ~/.agents/skills/<name>` and are expected; any other difference is drift.

## Automatic sync

- A LaunchAgent labelled `com.beyourahi.agent-skills-sync` starts the watcher
  `~/.agents/bin/agent-skills-watch` at login. The watcher runs `~/.agents/bin/agent-skills-sync` at
  start, on every change under `~/.agents/skills`, and when the network comes back; it can also be
  run by hand. There is no schedule. The sync keeps `~/.agents/skills` and `main` in step in both
  directions.
- Managed skills are every `skills/<name>` on `main`, plus a new real folder in `~/.agents/skills`
  that holds a `SKILL.md` whose frontmatter `name` equals the folder name, an empty
  `.agent-skills-sync` marker, and no entry in `~/.agents/.skill-lock.json`. Symlinked entries are
  ignored.
- Local edits, additions and deletions are committed and pushed straight to `main`, with the
  subjects `chore(sync): update <name> from local copy`, `feat(sync): add <name>` and
  `chore(sync): remove <name>`. A local change is pushed at once, with no wait. A whole-skill
  deletion is committed after an immediate confirmation pass that still finds the folder missing.
- Changes merged on `main` are installed in the local copy when that copy is unchanged since the
  last sync. They arrive at login, on the next local change, when the network comes back, or at once
  with `~/.agents/bin/agent-skills-sync`. A skill changed on both sides is held, with no write either
  way and one macOS notification, until both sides match. A skill removed from `main` is retired locally: the folder
  is kept and the skill is no longer synced.
- Never synced: `__pycache__/`, `*.pyc`, `.pytest_cache/`, any `graft/` folder, `.DS_Store`,
  `.agent-skills-sync`, `.git/`, `.local-state/`, `*.log`, `.env` and `.env.*` except
  `.env.example`, `.dev.vars`, and editor temp files (`*~`, `*.swp`, `*.swo`, `*.swx`, `*.tmp`,
  `.#*`, `4913`, `*___jb_tmp___*`, `*___jb_old___*`).
- A change that holds a home path, a token-like string, or a file over 5 MB is held and not pushed.
- State and logs live in `~/.local/state/agent-skills-sync/`: `runs.jsonl`, `state.json`,
  `launchd.log` and the sync's own clone in `repo/`.
- For agents: change a skill in this repository through a PR and never edit
  `~/.agents/skills/<name>` directly, because the sync pushes such an edit to `main` without
  review. After the merge, run `~/.agents/bin/agent-skills-sync` (or the rsync above) to install
  the change at once; otherwise it arrives on the next trigger listed above.

## Layout

```text
skills/ds-consolidate/    SKILL.md, task-profile.json (plan/review prompt profiles)
skills/ds-deps-upgrade/           SKILL.md, README.md, references/ (ecosystems.md, fresh-context-tasks.md,
                          javascript.md, parallelism.md, report-schema.md, safety.md,
                          verification.md, workflow.md)
skills/ds-dev-protocol/       SKILL.md, routing.json, reference.md, review-gate-brief.md, plan-gate-brief.md,
                          implementer-brief.md, plan-schema.json, review-schema.json, opencode/,
                          scripts/ (gate.sh, implement.sh, ds-skills.sh, build-packet.sh,
                          premerge-and-merge.sh, opencode-account-pool.py),
                          evals/ (fixtures/, fixture-check.sh, run.sh,
                          rubric.json, answer-key.md, keys.txt, inputs.sha256, README.md),
                          tests/ (smoke.sh, gate-smoke.sh, implement-smoke.sh, premerge-smoke.sh,
                          ui-routing-smoke.sh, ds-skills-env.sh, test_opencode_account_pool.py)
skills/ds-responsive/     SKILL.md, references/ (platforms.md)
skills/ds-handoff/         SKILL.md
skills/ds-agent-docs/           SKILL.md, references/ (audit-rubric.md, agent-surfaces.md)
skills/ds-mind-palace/         SKILL.md, references/ (discovery-sources.md, curation-rubric.md)
skills/ds-ui-overhaul/             SKILL.md, task-profile.json, references/ (platforms.md, parallel-work.md)
skills/ds-media-cleanup/           SKILL.md, references/ (naming-and-jargon.md)
skills/ds-storage-audit/           SKILL.md, references/ (os-locations.md, safety-classification.md),
                          scripts/ (t3-active-exclusions.py), tests/ (test_t3_active_exclusions.py)
skills/ds-orchestrator/            SKILL.md, scripts/ (host-pressure.sh, device-router.mjs, priority-queue.mjs, conflict-guard.mjs,
                          rollover-hook.mjs, rollover-manager.mjs),
                          references/ (t3-primitives-and-templates.md, integration-and-verification.md,
                          compounding-intelligence.md, priority-queue-schema.json,
                          rollover-state-schema.json, thread-rollover.md)
skills/ds-settle-check/            SKILL.md
skills/dropout-studio-admin/       SKILL.md, references/ (connection-and-auth.md,
                          tools-and-resources.md, playbooks.md)
crates/ds-agent-docs/             Cargo.toml, Cargo.lock, src/ (main.rs, lib.rs, audit/, collect/,
                          git.rs, redact.rs, repo.rs)
crates/ds-skills/                Cargo.toml, Cargo.lock, src/ (main.rs, lib.rs, pyjson.rs, pytext.rs,
                          pyargparse.rs, wordtable.rs, routing.rs, task_protocol.rs, review_task.rs,
                          depup.rs, depup/, gate.rs, implement.rs, premerge.rs, evals.rs,
                          conductor.rs, cooldown.rs),
                          tests/ (pyjson_tests.rs, evals_tests.rs,
                          skill_contracts.rs, orchestrator_scheduler_tests.rs, orchestrator_rollover_tests.rs, orchestrator_device_router_tests.rs, task_protocol_tests.rs, review_task_tests.rs,
                          helium_antigravity_tests.rs, protocol_12_upgrades_tests.rs,
                          neon_quota_levers_tests.rs, neon_quota_levers_v2_gate_tests.rs,
                          neon_quota_levers_v2_conductor_tests.rs, fixtures/,
                          depup_support/, depup_*.rs)
```

`.githooks/pre-commit` (executable 0755) builds `crates/ds-skills` and keeps `routing.json`, its derived
`opencode/opencode.json` and `SKILL.md` regions, and the routing port staged together; enable it once per clone with
`git config core.hooksPath .githooks`.

## Invariants

- `ds-skills review-task` (`crates/ds-skills/src/review_task.rs`) is a standalone Rust subcommand
  that resolves `<skills_root>/<skill>/task-profile.json` by skill folder name, where `<skills_root>`
  is `AGENT_TASK_SKILLS_DIR`, the repository's `skills/`, or `~/.agents/skills`; `ds-consolidate` and
  `ds-ui-overhaul` keep their folder names under `skills/` (and `~/.agents/skills/`) because their
  profiles are found that way. No other skill loads `task-profile.json`.
- `SKILL.md` frontmatter keeps `name` (matching the `ds-*` folder name) and `description`;
  `dropout-studio-admin` is the only skill folder and frontmatter `name` that does not match the
  `ds-*` pattern (explicit naming exception; its `name` still equals its folder name);
  `ds-deps-upgrade` also declares `allowed-tools`, `license` and `disable-model-invocation`.
- Skills under `skills/` are text-only (Markdown, JSON, POSIX shell, zero-dependency Node ESM `.mjs`, and Python). `crates/ds-agent-docs/` and
  `crates/ds-skills/` are the explicit exceptions: each is one Rust crate per directory with its own
  `Cargo.toml`, `Cargo.lock` and dependencies, and they stay outside `skills/` so the text-only skill
  sync never carries build output.
- `skills/ds-dev-protocol/routing.json` (`schema_version` 1) is the only place a model route, provider, option
  key, driver kind, cost cap, tier/trigger effort or UI gate chain is defined; live instances come only from
  T3 Code's `orchestrator_capabilities`. `ds-skills routing` (`crates/ds-skills/src/routing.rs`) validates it,
  fails closed, and renders the `model` field of `opencode/opencode.json`
  plus the frontmatter `description` and the single `<!-- routing:start -->..<!-- routing:end -->` block of
  `SKILL.md`. `scripts/ds-skills.sh` resolves the binary for the shell runners. The runtime helpers are
  Rust too: the runners call `ds-skills gate|implement|premerge`
  (`crates/ds-skills/src/{gate,implement,premerge}.rs`), plus Contract 8 composite conductors
  `ds-skills verify|gate-prep|cleanup` (`crates/ds-skills/src/conductor.rs`), `ds-skills gate
  dispatch-args|build-packet`, `ds-skills implement audit-notes` and `ds-skills implement sanity`,
  `gate.sh --from-child` and
  `implement.sh --audit`. Contract 8 (`CONTRACT = 8`) keeps `routing.json`, `Cargo.toml` and
  `Cargo.lock` unchanged across these additions.
  Never hand-edit those derived regions or hardcode a model, instance or driver kind in a runtime script: change
  `routing.json`, then run `ds-skills routing --skill-dir skills/ds-dev-protocol sync`.
  `.githooks/pre-commit` (0755) enforces the same sync and is enabled with `git config core.hooksPath .githooks`.
- Scripts keep their executable bit (`ds-dev-protocol` `scripts/gate.sh`, `scripts/build-packet.sh`,
  `scripts/premerge-and-merge.sh`, `scripts/implement.sh`, `evals/run.sh`, `evals/fixture-check.sh`,
  `tests/smoke.sh`, `tests/gate-smoke.sh`, `tests/implement-smoke.sh`, `tests/premerge-smoke.sh` and
  `tests/ui-routing-smoke.sh`, plus `ds-orchestrator` `scripts/host-pressure.sh`, `scripts/priority-queue.mjs`, `scripts/conflict-guard.mjs`, and `scripts/rollover-manager.mjs`); the sourced `scripts/ds-skills.sh` resolver stays non-executable, and
  `tests/ds-skills-env.sh` is sourced too.

## Always

- Run the `ds-skills` tests after touching any `task-profile.json`; they validate the `ds-consolidate`
  and `ds-ui-overhaul` profiles.
- Run `cargo test --locked`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --all --check` after touching
  `crates/ds-agent-docs`.
- Run `cargo test --locked`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --all --check` after touching
  `crates/ds-skills`.
- Run `bash skills/ds-dev-protocol/tests/smoke.sh` after touching `ds-dev-protocol` scripts or tests.
- Keep documentation accurate to the code: file names, commands and flags.

## Never

- Commit `__pycache__/`, `graft/.cache/`, run state, transcripts, secrets or home-directory paths.
- Rename or move a skill folder without updating all sibling references and tests, or link whole
  skills directories into a harness root.
- Add a dependency, a package manifest, or a build step under `skills/` (`crates/ds-agent-docs/` and
  `crates/ds-skills/` are the explicit exceptions: one Rust crate per directory, each keeping its own Cargo
  manifest, dependencies and release build).
