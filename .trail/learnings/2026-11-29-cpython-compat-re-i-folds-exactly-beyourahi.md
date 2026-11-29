---
title: "CPython compat: re.I folds exactly four non-ASCII chars, and $ matches before one newline"
author: Beyourahi
date: 2026-11-29
branch: rust/w2-protocol
cost: { minutes: 40 }
id: l-f3a25003
scope: repo
status: active
src: agent
touches:
  - crates/ds-skills/src/pytext.rs
  - crates/ds-skills/src/implement.rs
  - crates/ds-skills/src/premerge.rs
  - skills/ds-dev-protocol/scripts/premerge_lib.py
---

`crates/ds-skills/src/pytext.rs` (`ignore_case`), `crates/ds-skills/src/implement.rs` (`is_agent_config`, the fnmatch class matcher) and `crates/ds-skills/src/premerge.rs` (`tier_lines`) depend on three CPython details that were probed, not guessed, because the guesses were wrong:

- `re.IGNORECASE` is neither `str.lower()` nor `str.casefold()`. Brute-forcing every code point against `re.fullmatch(letter, char, re.I)` under 3.15.2 gives exactly four non-ASCII folds onto ASCII: U+0130 (İ) and U+0131 (ı) onto `i`, U+017F (ſ) onto `s`, U+212A (KELVIN) onto `k`. `str.lower()` expands İ to `i` + U+0307, so `skills/ds-dev-protocol/scripts/premerge_lib.py`'s tier parser lowercases the *matched text* and then raises KeyError on it; the port must refuse the same way.
- `re`'s `$` matches just before one trailing newline, so the CFG pattern `AGENTS\.md$` in `implement_lib.py` matches a path ending `AGENTS.md\n`; a plain `==` comparison loses that.
- `\b` and `\s` in `str` patterns are Unicode (`str.isalnum()` / `str.isspace`), so byte-level ASCII scans disagree at `é`, NBSP and U+3000.

`implement_lib.py`'s reaper: on macOS `ps -p <dead pid>` and `ps -p <pid too large>` both exit 1, while `ps -p <alive>,<dead>` exits 0. Hence the port fails hard when `ps` cannot report the parent chain, and ignores a non-zero `ps -o pid=,stat=` listing. `fnmatch._translate` was the other trap: only `!` negates (`^` is a member), a `]` right after `[`/`[!` is a member, and `[a--z]` collapses to `{z}`.
