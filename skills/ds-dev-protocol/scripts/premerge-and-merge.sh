#!/usr/bin/env bash
# premerge-and-merge.sh - ds-dev-protocol pre-merge checks, PR body block and squash merge.
set -euo pipefail
usage() { cat <<'EOF'
usage: EVID=<dir> premerge-and-merge.sh <PR-number> [--no-ci]   (repo mode: checks, PR body block, squash merge;
         --no-ci only for a repo with no CI at all: no workflows and no checks reported)
       EVID=<dir> premerge-and-merge.sh --preflight [--base REF]  (read-only pre-PR checks: no gh, no gates.log writes)
       EVID=<dir> premerge-and-merge.sh --diff FILE   (outside mode: checks only, no gh)
exit: 0 all checks passed (and merged in repo mode), 1 a check failed (nothing merged), 2 usage
EOF
}
die() { printf 'premerge: %s\n' "$*" >&2; exit 2; }
if [ "${1:-}" = --help ]; then usage; exit 0; fi
[ -n "${EVID:-}" ] || die "EVID is unset"
[ -d "$EVID" ] || die "EVID is not a directory: $EVID"
SKILL=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd); . "$SKILL/scripts/ds-skills.sh"
py() { ds_skills premerge --skill-dir "$SKILL" "$@"; }
mode=repo; pr=""; difffile=""; key=""; base=""
if [ "${1:-}" = --diff ]; then mode=diff; [ $# -eq 2 ] || { usage >&2; exit 2; }; difffile=$2
  [ -f "$difffile" ] || die "missing diff file: $difffile"; key=$(shasum -a 256 "$difffile" | awk '{print $1}')
elif [ "${1:-}" = --preflight ]; then mode=preflight; shift
  while [ $# -gt 0 ]; do case $1 in
    --base) [ $# -ge 2 ] && [ -n "$2" ] || die "--base needs a value"; [ -z "$base" ] || die "duplicate --base"; base=${2#origin/}; shift ;;
    *) usage >&2; exit 2 ;;
  esac; shift; done
  git rev-parse --git-dir >/dev/null 2>&1 || die "not a git worktree"; key=$(git rev-parse HEAD)
  if [ -z "$base" ]; then
    base=$(git symbolic-ref -q --short refs/remotes/origin/HEAD 2>/dev/null || printf 'origin/main')
    base=${base#origin/}
  fi
  case $base in ''|-*|*$'\n'*|*$'\r'*|/*|*/|*..*|*//*|*.lock*|.*|*/.*|*.|*./*) die "invalid --base: $base" ;; esac
  printf '%s\n' "$base" | grep -Eq '^[A-Za-z0-9._/-]+$' || die "invalid --base: $base"
else case ${1:-} in ''|*[!0-9]*) usage >&2; exit 2 ;; esac; pr=$1; noci=0
  if [ "${2:-}" = --no-ci ] && [ $# -eq 2 ]; then noci=1; elif [ $# -ne 1 ]; then usage >&2; exit 2; fi
  git rev-parse --git-dir >/dev/null 2>&1 || die "not a git worktree"; key=$(git rev-parse HEAD); fi
TMP=$(mktemp -d "${TMPDIR:-/tmp}/premerge.XXXXXX"); trap 'rm -rf "$TMP"' EXIT; out=$EVID/premerge-$key.txt; [ "$mode" != preflight ] || out=$TMP/preflight.txt; : > "$out"; FAILED=0
pass_() { printf 'PASS %s\n' "$1" | tee -a "$out"; }
fail_() { printf 'FAIL %s\n' "$1" | tee -a "$out"; FAILED=1; }
logrow() { printf '{"ts": "%s", "engine": "", "provenance_mode": "", "gate": "%s", "tier": "%s", "round": 0, "key": "%s", "route": "", "model": "", "effort": "", "session_id": "", "parent_thread_id": "", "account": "", "driver_kind": "", "input_tokens": 0, "output_tokens": 0, "cost_usd": 0, "verdict": "", "status": "%s", "reason": "%s", "file": "", "file_sha256": "", "provider": "", "task_id": "%s"}\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$2" "${final:-}" "$3" "$1" "$4" "$(basename "$EVID")" >> "$EVID/gates.log"; }
prune_old_evid() {
  local evid_real evid_root d st n=0 home_real=""
  evid_real=$(CDPATH= cd -P -- "$EVID" >/dev/null 2>&1 && pwd -P) || return 0
  evid_root=$(dirname "$evid_real")
  if [ -n "${HOME:-}" ]; then home_real=$(CDPATH= cd -P -- "${HOME%/}" >/dev/null 2>&1 && pwd -P) || home_real=${HOME%/}; fi
  case "$evid_root" in ""|/|/tmp|/private/tmp|/var/tmp|/private/var/tmp|"${HOME:-}"|"${HOME:+${HOME%/}}"|"${home_real:-}") return 0 ;; esac
  for d in "$evid_root"/*; do
    [ -L "$d" ] && continue
    [ -d "$d" ] || continue
    [ "$d" = "$evid_real" ] && continue
    [ -e "$d/.git" ] && continue
    [ -L "$d/PROGRESS.md" ] && continue
    [ -f "$d/PROGRESS.md" ] || continue
    if st=$(grep '^STATUS:' "$d/PROGRESS.md" 2>/dev/null | tail -n 1); then :; else continue; fi
    case $st in 'STATUS: done'|'STATUS: done '*) ;; *) continue ;; esac
    [ -n "$(find "$d" -maxdepth 0 -mtime +14 2>/dev/null)" ] || continue
    [ -n "$(find "$d/PROGRESS.md" -maxdepth 0 -mtime +14 2>/dev/null)" ] || continue
    if rm -rf "$d" 2>/dev/null; then n=$((n + 1)); fi
  done
  printf 'INFO pruned %s completed EVID dir(s) >14d\n' "$n" >> "$out"
  return 0
}
prhead=""; prstate=""; base_ok=1
if [ "$mode" = repo ]; then
  if git diff --quiet HEAD; then pass_ "clean tracked tree at $key"; else fail_ "tracked tree is dirty"; fi
  prinfo=$(gh pr view "$pr" --json headRefOid,baseRefName,state 2>>"$out") || prinfo=""
  read -r prhead base prstate <<< "$(printf '%s' "$prinfo" | py pr-fields)"
  if [ -n "$base" ]; then git fetch -q origin "$base" 2>>"$out" || fail_ "cannot fetch origin/$base"; else fail_ "cannot read PR base"; fi
elif [ "$mode" = preflight ]; then
  if [ -z "$(git status --porcelain --untracked-files=all)" ]; then pass_ "clean tree at $key"; else fail_ "working tree is dirty or has untracked files"; fi
  if git rev-parse --verify --quiet "refs/remotes/origin/$base^{commit}" >/dev/null; then pass_ "resolved origin/$base"; else fail_ "cannot resolve origin/$base"; base_ok=0; fi
fi
recheck=$EVID/tier-recheck-$key.md; if [ -s "$recheck" ]; then pass_ "found $(basename "$recheck")"; else fail_ "missing tier-recheck-$key.md"; fi
# The tier helper decides the audit level. A failed or empty answer is a failed check,
# never an empty tier that the evidence check would then have to guess about.
if tout=$(py tiers "$EVID/PLAN.md" "$recheck"); then :; else trc=$?; fail_ "tier re-check helper failed (exit $trc)"; tout=""; fi
read -r final rt pt lower <<< "$tout"
if [ -z "$final" ]; then fail_ "tier re-check helper printed no final tier"; final=none; fi
if [ "$final" = none ]; then fail_ "PLAN.md and the tier re-check each need a Tier line (re-check: $rt, PLAN.md: $pt)"; else pass_ "final tier $final"; fi
if [ "$lower" = 1 ]; then fail_ "tier re-check ($rt) is lower than PLAN.md ($pt)"; else pass_ "tier re-check not below PLAN.md"; fi
if [ "$final" != none ] && [ "$base_ok" = 1 ]; then
  evmode=$mode; evargs=("$EVID" "$key" "$final" "$base")
  if [ "$mode" = preflight ]; then evmode=repo; evargs+=("$evmode" "--no-log-carry"); else evargs+=("$evmode"); fi
  evout=$(py evidence "${evargs[@]}") || { printf 'premerge: evidence check crashed; nothing merged\n' >&2; exit 1; }
  [ -n "$evout" ] || fail_ "evidence check printed no result"
  while IFS= read -r line; do case $line in
    "PASS "*) pass_ "${line#PASS }" ;;
    "FAIL "*) fail_ "${line#FAIL }" ;;
    *) if [ -n "$line" ]; then printf '%s\n' "$line" | tee -a "$out"; fi ;;
  esac; done <<< "$evout"
fi
if bash "$(dirname "${BASH_SOURCE[0]}")/implement.sh" --check >>"$out" 2>&1; then pass_ "implementer log: pinned routes only"; else fail_ "implementer log has an off-route row"; fi
if [ "$mode" = preflight ]; then
  top=$(git rev-parse --show-toplevel 2>/dev/null)
  if [ -n "$top" ] && [ -f "$top/scripts/release/cli.mjs" ] && [ ! -L "$top/scripts/release/cli.mjs" ]; then
    if [ "$base_ok" = 1 ] && tlog=$(git log --format=%B "origin/$base..HEAD" 2>/dev/null); then
      if printf '%s' "$tlog" | grep -Eiq '^(Release|Release-Note|Changelog):'; then
        printf 'INFO release-trailer: trailer present on origin/%s..HEAD\n' "$base" | tee -a "$out"
      else
        printf 'INFO release-trailer: scripts/release/cli.mjs present; add release trailer before merge\n' | tee -a "$out"
      fi
    else
      printf 'INFO release-trailer: scripts/release/cli.mjs present; verify release trailer before merge\n' | tee -a "$out"
    fi
  fi
  [ "$FAILED" = 0 ] || { printf 'premerge: preflight checks failed\n' >&2; exit 1; }
  printf 'premerge: preflight passed at %s\n' "$key"; exit 0
fi
[ "$FAILED" = 0 ] || { printf 'premerge: checks failed; nothing merged\n' >&2; exit 1; }
if [ "$mode" = diff ]; then printf 'premerge: checks passed; wrote premerge-%s.txt\n' "$key"; exit 0; fi
if [ "$prstate" = OPEN ] && [ "$prhead" = "$key" ]; then pass_ "PR $pr is OPEN at $key"; else fail_ "PR $pr is not OPEN at $key (head $prhead)"; fi
if [ "$FAILED" = 0 ]; then ck=0; ckout=$(gh pr checks "$pr" 2>&1) || ck=$?
  if [ "$ck" = 0 ]; then pass_ "gh pr checks green"; elif [ "$noci" = 1 ] && [ "$(printf '%s\n' "$ckout" | grep -c .)" = 1 ] && printf '%s' "$ckout" | grep -Eq "^no checks reported on the '.*' branch$" && [ ! -d "$(git rev-parse --show-toplevel)/.github/workflows" ] && [ -z "$(git ls-tree --full-tree "origin/$base" .github/workflows 2>/dev/null)" ]; then pass_ "CI: none (--no-ci)"; else printf '%s\n' "$ckout" >> "$out"; fail_ "gh pr checks not green (exit $ck)"; fi; fi
[ "$FAILED" = 0 ] || exit 1
body=$(gh pr view "$pr" --json body 2>/dev/null | py pr-body)
printf '%s' "$body" > "$TMP/body.md"
py body-block "$TMP/body.md" "$out" "$key" "$TMP/newbody.md"
if gh pr edit "$pr" --body-file "$TMP/newbody.md" 2>>"$out"; then pass_ "PR body updated with premerge block"; else fail_ "gh pr edit failed"; exit 1; fi
if gh pr view "$pr" --json body 2>/dev/null | py body-has-key "$key"; then pass_ "PR body block contains $key"; else fail_ "PR body block missing $key"; exit 1; fi
if gh pr merge "$pr" --squash --match-head-commit "$key" 2>>"$out"; then pass_ "merged PR $pr at $key"; logrow merged "" "$key" "squash merge"; prune_old_evid; else fail_ "gh pr merge failed"; exit 1; fi
exit 0
