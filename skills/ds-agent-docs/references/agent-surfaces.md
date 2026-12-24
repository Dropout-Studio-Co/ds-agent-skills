# Cross-Agent Instruction & Config Surfaces

Verified repository-level instruction, rule, skill, and config paths across common AI coding agents. Use this reference to keep `AGENTS.md` as the single source of truth and avoid cross-agent duplication or drift.

## Documented Surface Map

| Agent / Tool | Primary Project Memory | Scoped Rules / Instructions | Skills / Commands / Agents | Notes |
| --- | --- | --- | --- | --- |
| **Cross-agent standard** | `AGENTS.md` (root + nested), `AGENTS.override.md` | `.agents/rules/*.md` | `.agents/skills/<name>/SKILL.md` | Canonical single source of truth across harnesses. |
| **Claude Code** | `CLAUDE.md` (root + nested), `CLAUDE.local.md` | `.claude/rules/**/*.md` (optional `paths:` frontmatter) | `.claude/skills/<name>/SKILL.md`, `.claude/commands/*.md`, `.claude/agents/*.md`, `.claude/output-styles/*.md` | Keep `CLAUDE.md` as a one-line `@AGENTS.md` import (or symlink) with zero duplicated rules. `CLAUDE.local.md` is personal/gitignored. |
| **OpenCode** | `AGENTS.md` (root + nested), falls back to `CLAUDE.md` | — | `.agents/skills/<name>/SKILL.md`, `.claude/skills/<name>/SKILL.md` | Reads `AGENTS.md` natively; no separate adapter file needed. |
| **Codex** | `AGENTS.md` (root + nested), `AGENTS.override.md` | — | `.agents/skills/<name>/SKILL.md`, `.codex/skills/<name>/SKILL.md` | Reads `AGENTS.md` natively; `AGENTS.override.md` overrides in a directory. |
| **Gemini CLI** | `GEMINI.md` (root + nested; configurable via `contextFileName`) | — | `.gemini/skills/<name>/SKILL.md`, `.agents/skills/<name>/SKILL.md` | Keep `GEMINI.md` thin (pointer or `@AGENTS.md` import) if `AGENTS.md` is canonical, or configure Gemini CLI to read `AGENTS.md`. |
| **Cursor** | `.cursor/rules/*.mdc` or `.cursor/rules/*.md` | `globs:` / `alwaysApply:` frontmatter in `.cursor/rules/` | — | `.cursorrules` at repo root is legacy; flag when both `.cursorrules` and `.cursor/rules/` exist. |
| **Windsurf** | `.windsurf/rules/*.md` | Mode/glob frontmatter in `.windsurf/rules/` | — | `.windsurfrules` at repo root is legacy; flag overlap with `.windsurf/rules/`. |
| **Cline** | `.clinerules` or `.clinerules/*.md` | Directory of markdown rule files | — | Keep aligned with `AGENTS.md` rather than duplicating full checklists. |
| **GitHub Copilot** | `.github/copilot-instructions.md` | `.github/instructions/*.instructions.md` (`applyTo:` frontmatter) | — | Keep concise and pointer-driven; avoid duplicating `AGENTS.md` verbatim. |

## Project Documentation Surfaces & Tiers

`ds-agent-docs audit` dynamically discovers all non-gitignored human documentation (`.md`,
`.mdx`, `.rst`, `.adoc`, `README*`) across arbitrary repository layouts while excluding build
outputs, test fixtures (`fixtures/`, `testdata/`, `__snapshots__/`), and issue/PR templates.
Every discovered doc is assigned a `doc_role` and `readonly` flag:

| Role (`doc_role`) | Examples | Audit & Sync Policy |
| --- | --- | --- |
| **`primary`** (`readonly: false`) | Root and nested `README*`, `CONTRIBUTING*`, `ARCHITECTURE*`, `DEVELOPMENT*`, `SECURITY*`, `INSTALL*`, `USAGE*`, `API*`, `TROUBLESHOOTING*`, `DEPLOY*` | Audit ground truth, commands, anchors, env vars, hygiene, and alignment with `AGENTS.md`. Keep current with live code. |
| **`guide`** (`readonly: false`) | Any other active `.md`/`.mdx`/`.rst`/`.adoc` guide across `docs/`, `doc/`, `guides/`, `examples/`, package folders, etc. | Audit links, anchors, commands, hygiene, orphan status (`docs_health.orphaned_docs`), and code-churn staleness (`docs_health.stale_candidates`). |
| **`archival`** (`readonly: true`) | `CHANGELOG*`, `HISTORY*`, `LICENSE*`, `CODE_OF_CONDUCT*`, `archive/`, `adr/`, `rfcs/`, `migrations/`, or any doc with `DO NOT EDIT` / `@generated` markers | Read-only. Report `P1` hygiene leaks or broken links if present, but never rewrite historical or generated prose. |

- **Active learnings:** `.trail/learnings/*.md` with `status: active` (repo-local decision and gotcha records).

## Human Docs vs. Agent Docs Boundary

Keep human documentation and agent instructions complementary rather than duplicated:

- **Human docs (`README*`, guides) own:** project purpose, installation and quickstart, public CLI/API usage, user-facing configuration and env vars, high-level architecture, and contribution/release overview. Never leak agent-internal harness quirks or prompt rules into public `README`s.
- **Agent docs (`AGENTS.md`, rules, skills) own:** agent workflow, exact verification and single-test commands, unwritten invariants and gotchas, forbidden actions, code-navigation pointers, and cross-agent adapter bridges.
- **Shared facts (commands, paths, env vars, supported versions):** must never contradict across human and agent docs. Keep one canonical home and link concisely rather than copy-pasting multi-line blocks.
- **Context budget isolation:** human docs are not always-loaded and do not count toward `context_load.always_loaded_tokens`; track their footprint separately in `docs_health`.

## Single-Source-of-Truth Pattern

When a repository supports multiple agents:

1. Put all shared project rules, commands, architecture pointers, and invariants in **`AGENTS.md`** (root + subtree `AGENTS.md` where needed).
2. Keep agent-specific entry files thin:
   - `CLAUDE.md` → `@AGENTS.md` (first non-comment line) or symlink to `AGENTS.md`.
   - `GEMINI.md` → `@AGENTS.md` (or a short pointer to `AGENTS.md` plus Gemini-only notes if any).
   - `.cursor/rules/`, `.github/copilot-instructions.md`, etc. → concise pointer to `AGENTS.md` plus only tool-specific glob/frontmatter rules.
3. Move large repeatable procedures into **`SKILL.md`** under `.agents/skills/<name>/` (or the repo's configured `skillsDir`) so they load on demand instead of inflating every turn's context window. Skills with `disable-model-invocation: true` in their frontmatter are user-invoked only and carry zero always-loaded context cost.
4. Keep **personal/local** overrides (`CLAUDE.local.md`, user home configs) separate from committed repository instructions; never write user-global rules into a repo's `AGENTS.md`.
