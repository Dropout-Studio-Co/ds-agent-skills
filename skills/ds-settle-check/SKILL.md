---
name: ds-settle-check
description: Audit the current thread, workspace, and any linked parent/child threads for unfinished, partial, optional, or unverified work. Autonomously finish everything AI-doable in the current thread, re-verify, and return a very short, non-technical consolidated list of remaining items (or a single sentence confirming the thread can be settled). Trigger when the user invokes /ds-settle-check or asks whether a thread is complete or safe to settle.
argument-hint: "Optional: audit-only (inspect and report without modifying files or running fixes)"
license: MIT
---

# Settle Check (Audit-and-Finish + Cross-Thread Rollup)

Verify whether the current thread and its directly linked parent/child threads are 100% complete. Finish all remaining AI-doable work inside the current thread autonomously, inspect linked threads read-only, re-verify actual state, and output only a simple, non-technical list of any remaining items.

## Scope & Mode

- **Default (Audit-and-Finish):** Audit current thread + linked parent/child threads, execute all remaining AI-doable work (including optional items) inside the **current thread only**, re-verify, then output the consolidated remaining list.
- **Override (`audit-only`):** If the user explicitly specifies `audit-only`, inspect and report without modifying files or running fixes.
- **Cross-thread boundary:**
  - Inspect directly linked parent, sibling, and child threads **read-only**—never edit files or execute work belonging to another thread (unless explicitly invoked from the parent orchestrator managing its own child threads).
  - Verify exact thread ID, title, project, and workspace before reading any linked thread. Never fuzzy-match or touch unrelated threads.
  - If no linked threads exist, audit the current thread only. If cross-thread inspection tools are unavailable, include `Cross-thread check unavailable` as one plain bullet.

## Execution Rules

1. **Full Audit (Current Thread + Reality):**
   - Scan the entire thread for explicit requests, follow-ups, partially completed work, missed items, optional/nice-to-have suggestions, and unresolved nits.
   - Verify actual workspace state directly (`git status`, diffs, modified files, tests, builds, typechecks, linters) rather than trusting prior summaries.
2. **Read-Only Linked Thread Audit:**
   - Check directly linked parent and child threads for any open, partial, optional, unverified, or blocked items.
3. **Autonomous Completion (Current Thread Only):**
   - Complete **everything** remaining in the current thread without asking for confirmation or pausing.
   - Automatically execute **all optional, nice-to-have, and previously suggested items** unless explicitly rejected earlier in the thread.
   - Parallelize genuinely independent tasks when safe; otherwise execute sequentially.
   - Leave an item undone **only** if strictly impossible without direct user action (e.g., missing credentials, external permissions, manual approval).
4. **Real Verification:**
   - Re-run relevant checks (tests, typecheck, lint, build, runtime/diff check) after finishing remaining work.
   - Treat anything unverified, half-wired, or broken as remaining.
5. **Zero-Exception Settle Gate:**
   - Settleable **only** when 100% of items (required, optional, and human) across the current thread and all linked parent/child threads are complete and verified.

## Output Format

Keep the response very short, concise, simplified, non-technical, and non-overwhelming. Zero bloat, zero technical jargon, zero recap of completed work, and zero preamble.

- **If nothing remains anywhere:** Output **only** one short plain-English sentence saying nothing remains and the current thread can be settled (e.g., `Nothing remains across this thread or its linked threads—you can safely settle the current thread.`).
- **If anything remains (including optional items, across the current, parent, or child threads):** Output **only** a single straight-up bullet list of all remaining items in simple, plain English—nothing else:
  - `[Thread]` `[Required | Optional | Blocked]` Plain-English description of what remains.
