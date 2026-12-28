---
name: ds-settle-check
description: Audit the current thread, workspace, and any linked parent/child threads for unfinished, partial, optional, or unverified work. Autonomously finish everything AI-doable in the current thread, re-verify, and return a short, humanized, plain-English summary of anything still left (or confirm the thread is ready to settle). Trigger when the user invokes /ds-settle-check or asks whether a thread is complete or safe to settle.
argument-hint: "Optional: audit-only (inspect and report without modifying files or running fixes)"
license: MIT
---

# Settle Check (Audit-and-Finish + Cross-Thread Rollup)

Verify whether the current thread and its directly linked parent/child threads are 100% complete. Finish all remaining AI-doable work inside the current thread autonomously, inspect linked threads read-only, re-verify actual state, and give a short, humanized, plain-English summary of anything still left.

## Scope & Mode

- **Default (Audit-and-Finish):** Audit current thread + linked parent/child threads, execute all remaining AI-doable work (including optional items) inside the **current thread only**, re-verify, then output the consolidated remaining list.
- **Override (`audit-only`):** If the user explicitly specifies `audit-only`, inspect and report without modifying files or running fixes.
- **Cross-thread boundary:**
  - Inspect directly linked parent, sibling, and child threads **read-only**—never edit files or execute work belonging to another thread (unless explicitly invoked from the parent orchestrator managing its own child threads).
  - Verify exact thread ID, title, project, and workspace before reading any linked thread. Never fuzzy-match or touch unrelated threads.
  - If no linked threads exist, audit the current thread only. If cross-thread inspection tools are unavailable, note briefly in plain English that linked threads couldn't be checked.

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
6. **Recurring-Schedule & Quota-Retry Hygiene:**
   - Cleanly settle completed one-shot scheduled-task threads (`dirty=[]`, `ahead=0`) and remove their unused worktrees without touching the recurring schedule.
   - Detect old settled threads reopened by T3 quota-reset retries so stale completions are reconciled cleanly rather than mistaken for fresh work.

## Output Format

Write like a clear, helpful human giving a quick status update—natural, complete sentences in everyday English. Keep it short, simplified, easy to scan, and non-overwhelming.

- **Avoid:** Robotic bracket tags (no `[Thread] [Required | Blocked]`), caveman shorthand, technical jargon (skip file paths, commands, and implementation trivia), fluff, or a recap of completed work.
- **If nothing remains anywhere:** Give a short, natural 1–2 sentence confirmation that everything is done and verified, and the thread is safe to settle.
  - *Example:* `Everything across this thread and its linked threads is finished and verified. You're good to settle this thread.`
- **If anything remains (required, optional, or blocked across this thread or linked threads):**
  1. Start with **one short, natural lead-in sentence** giving the verdict at a glance (e.g., `Not quite ready to settle yet—there are 2 things still left:` or `Almost done, just one thing waiting on you:`).
  2. List each remaining item as a **short, plain-English bullet** (1 line where possible). Mention naturally if something is waiting on the user, optional, or lives in a linked thread—no rigid tags.
  3. Only add a **short 1-line closing note** if it clarifies the next step (e.g., `Once that's handled, this thread is ready to settle.`). Skip it if the lead-in already says enough.
  - *Example:*
    ```text
    Not quite ready to settle yet—2 things are still open:

    - **Waiting on you:** Approve the domain transfer email so DNS can switch over.
    - **In the Checkout thread (optional):** Show a confirmation message after a coupon is removed.
    ```
