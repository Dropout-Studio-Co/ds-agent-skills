# Mind Palace Curation Rubric

Canonical placement, decision, lesson and index rules for `ds-mind-palace`, plus the checkpoint schema and its atomic-write contract. Return to [`../SKILL.md`](../SKILL.md) for the workflow and [`discovery-sources.md`](discovery-sources.md) for read-only probes.

## 1. Canonical Room Routing

Route each curated fact to exactly one room. Do not duplicate a fact across rooms; a second room points to the canonical entry.

| Room | Owns | Examples |
| --- | --- | --- |
| `now/` | Live state, pending flow and dated decisions | `state.md`, `focus.md`, `goals.md`, `pipeline.md`, `inbox.md`, `handoffs.md`, `conflicts/`, `log-YYYY-MM.md` |
| `now/log-YYYY-MM.md` | Dated, structured decisions | A choice, its evidence, its date and what it supersedes |
| `ventures/` | Products and ventures | Horcrux and Rahi's other product facts |
| `craft/` | Cross-project practice, tooling and inventory | `repo-inventory.md`, `environment.md`, `shell-aliases.md`, `field-notes.md` |
| `design-systems/` | Design-system theory, implementation and audits | Tokens, components, audit findings |
| `business/` | Dropout model, services, pricing and operations | Service definitions, operating rules |
| `clients/` | Client-specific context and communication | Per-client facts and preferences |
| `finance/` | Money facts and forecasts | Figures owned by the Notion three-way sync rules |
| `brand/` | Outward copy, visual direction and voice | Voice rules, visual direction |
| `content/` | Content strategy, pipeline and production | Planning and production notes |
| `playbooks/` | Recurring task execution | Step-by-step playbooks |
| `lessons-learned/` | Durable, reusable lessons | A lesson note plus its row in `_catalog.md` |
| `mistakes/` | Failure evidence and context | What happened, and why |
| `identity/` | Personal values, faith, health, relationships and interests | Personal context |
| `council/` | High-impact decisions and adversarial reasoning | Council records |

Routing rules:

- Per-project code, docs and repository files live in `~/Desktop/projects/` and are never duplicated in the Mind Palace. Project-level product and venture facts go to `ventures/`; cross-project tooling and the repository inventory go to `craft/` (`craft/repo-inventory.md`, `craft/environment.md`); design-system facts go to `design-systems/`; client facts go to `clients/`.
- A pattern proven across repositories belongs in `craft/` with a pointer to each case; a single-repository lesson stays with its venture or client room.
- A pending item starts in `now/inbox.md` or the local inbox and moves to its room once it is resolved and evidenced.
- A contradiction goes to `now/conflicts/` until resolved; the resolution is then a dated decision.
- Finance figures are never invented or hand-normalised: keep them aligned with the Notion three-way sync rules and record only the dated pointer and reconciliation state.
- Use the room's existing structure and heading order; create a room only when no canonical room owns the fact.

## 2. Decision Rules

- Append a structured record to `now/log-YYYY-MM.md` under a dated `## YYYY-MM-DD — <title>` heading, with the marker `<!-- stable-decision-id -->`, then what was decided followed by `- **Why:**`, `- **Rejected:**`, `- **Evidence:**`, `- **Status:**` (`active`, `superseded`, `proposed`, `rejected`, `cancelled`, `unverified` or `contested`), `- **Supersedes:**` only when superseding, and the optional `- **Project:**`.
- Supersede, never rewrite: a later entry says which earlier decision it replaces and why; the earlier entry stays untouched.
- One decision per entry, in the month it was made. Never backdate an entry to hide a gap.
- A decision with no verified evidence is not a decision; leave it in the inbox or a conflict record.

## 3. Lesson Rules

- Record a lesson only when it is durable and evidence-backed: a repeated failure, a proven constraint, or a technique that changed an outcome.
- State the trigger (frontmatter `surface_when`), the directive and the evidence. Keep it short enough to reuse.
- Lesson files match `lessons-learned/[0-9]{3}-<slug>.md` and carry YAML frontmatter with exactly one unique `id: L-NNN`.
- Add or update the matching row in `lessons-learned/_catalog.md` in the same change. The catalog uses the exact columns `| ID | Directive | Surface when… | Tags | Status | ← From |`; each primary row starts with `| [L-NNN]` and links `(./NNN-slug.md)`, where `L-NNN` matches that lesson's frontmatter `id`.
- Never delete a lesson or catalog row to tidy the list; mark it superseded with a dated pointer.
- A lesson that applies across repositories is promoted to `craft/` with the original kept as evidence.

## 4. Index Rules

- Every room's `AGENTS.md` is its authoritative index. When a note is added, renamed, superseded or retired, update that index in the same run.
- `craft/repo-inventory.md` lists every tracked repository and its sweep date; refresh a row only from verified facts.
- `lessons-learned/_catalog.md` must match the lesson notes exactly: no orphan note and no stale row.
- Links stay relative and valid inside the Mind Palace; never link a home-directory path, a secret or an external service that may vanish.
- Validate the staged candidate before publishing: `scripts/validate-mind-palace` checks staged JSON syntax and the `lessons-learned/` id/catalog registry from `git diff --cached`, `scripts/mind-palace-sync validate --staged` adds secret paths and patterns, whitespace, merge markers, binary files and the 512 KiB limit, and both run automatically inside `publish`'s transaction worktree (an unstaged working-tree check inspects only `HEAD`). A broken relative in-repo link, decision index or handoff marker shows up in `scripts/palace health --json`; fix either before publishing.

## 5. Checkpoint Schema

Path: `~/.local/state/mind-palace/curation-checkpoint.json`, file mode `0600`, JSON object:

```json
{
  "schema_version": 1,
  "last_updated_at": "2026-01-31T09:12:44Z",
  "mind_palace_head": "0123456789abcdef0123456789abcdef01234567",
  "mode": "incremental",
  "repos_scanned": ["dropout-studio", "horcrux"],
  "summary": "Reconciled 3 project notes and 1 dated decision.",
  "partial_skips": []
}
```

| Field | Meaning |
| --- | --- |
| `schema_version` | Always the integer `1`; any other value is a recovery case, never silently migrated |
| `last_updated_at` | UTC ISO-8601 high-water mark, set to the pre-discovery `run_started_at` |
| `mind_palace_head` | 40-character SHA verified on `origin/main` at publish time |
| `mode` | `initial`, `incremental` or `targeted` |
| `repos_scanned` | Repository folder names actually covered this run |
| `summary` | One-line plain-language outcome |
| `partial_skips` | Objects with `surface`, `reason` and `material`, one per skipped surface |

Write contract:

- Serialise to a temp file in the same directory, `chmod 600`, parse the JSON back and check `schema_version: 1`, then `mv` it over the final path for one atomic rename.
- Write only after a verified `origin/main` publish, or after a verified clean no-op with zero curation gaps.
- A targeted run reads the checkpoint but preserves its global values; it never advances `last_updated_at`.
- A missing checkpoint is an `initial` run; a corrupt one is preserved as `curation-checkpoint.json.corrupt.<timestamp>` before the baseline is rebuilt; a future-dated one is clamped to the Mind Palace's last verified commit timestamp.
- `--dry-run` reports the exact checkpoint diff and writes nothing, including no temp file and no lock left behind.

## 6. Evidence Standard

Keep an item only when all hold:

1. A named source path, commit or command supports it.
2. The fact is durable and changes a future decision.
3. It is dated and routed to one canonical room.
4. It carries no secret, credential or third-party personal data.
5. Any contradiction is recorded as a conflict or resolved by a dated decision.

Drop anything that fails a check. A smaller, verified Mind Palace beats a larger, uncertain one.
