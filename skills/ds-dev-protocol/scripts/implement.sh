#!/usr/bin/env bash
# implement.sh - run one ds-dev-protocol implementer round from the last logged plan. The ordered implementer routes
# (provider, model, effort, account, cost cap) come from routing.json at runtime (`ds-skills routing impl-tsv`): the
# primary runs first, then each fallback only when a route is unavailable; a new round retries the primary.
# It runs through `opencode run --standalone`, the documented mechanical runner (no OS sandbox): the role limits in
# opencode/opencode.json, the OPENCODE_DISABLE_* pins, process reaping, the cost check and one bounded delimiter-leak
# auto-resume all apply. Every attempt is logged to EVID/impl.log.
set -uo pipefail
usage() { cat <<'EOF'
usage: EVID=<dir> implement.sh <low|medium|high> --bootstrap <cmd|none> [--step NAME] [--notes FILE]
       EVID=<dir> implement.sh --audit <low|medium|high> --bootstrap <cmd|none> [--base REF] [--notes FILE]
       EVID=<dir> implement.sh --discard --bootstrap <cmd|none>   (reset a worktree a killed run left behind)
       EVID=<dir> implement.sh --check                             (validate that EVID/impl.log uses the pinned implementer route)
  run from the root of a clean, linked task worktree; the brief comes from the last plan gate.sh logged in EVID
  the ordered implementer routes, models, effort, account and cost cap come from routing.json; fallback only on unavailable
  a route that exceeds its max_cost_usd or whose spend cannot be verified halts with exit 3 and never falls back
  env: IMPL_DEADLINE (seconds for one round: the probe, the main run and its one resume; default 3600)
exit: 0 done (conductor reads the diff, then re-runs the bootstrap), 1 failed round, 2 usage or precondition (no model call),
      3 all implementer routes unavailable, a route exceeded max_cost_usd, or spend could not be verified (no fallback; log blocked external and stop; zero reviewer calls),
      4 round cap (3 per step and plan), 5 escalate (EVID/escalation-<tag>.md),
      6 worktree processes survived (the worktree is tainted: read, run or commit nothing from it; remove it, use a new path)
EOF
}
die() { printf 'implement.sh: %s\n' "$*" >&2; exit 2; }
SKILL=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P); . "$SKILL/scripts/ds-skills.sh"
# py pins the resolved ds-skills binary: a mid-round replacement is refused before it executes.
# hash_line is the absolute system hasher resolved before the round; no PATH lookup mid-round.
hash_line() { case ${HASHBIN##*/} in shasum) "$HASHBIN" -a 256 "$1" ;; *) "$HASHBIN" "$1" ;; esac; }
py() { if [ -n "${PINSHA:-}" ]; then local line sha; line=$(hash_line "$PINBIN" 2>/dev/null); sha=${line%%[[:space:]]*}; if [ "$sha" != "$PINSHA" ]; then TAINT=1; printf 'implement.sh: ds-skills binary changed during run: %s\n' "$PINBIN" >&2; exit 6; fi; DS_SKILLS_BIN=$PINBIN ds_skills implement --skill-dir "$SKILL" "$@"; else ds_skills implement --skill-dir "$SKILL" "$@"; fi; }
# main runs only after bash has parsed the whole file, so an edit to this file during a run cannot change what runs.
main() {
if [ "${1:-}" = --help ]; then usage; exit 0; fi
[ -n "${EVID:-}" ] || die "EVID is unset"
[ -d "$EVID" ] || die "EVID is not a directory: $EVID"
EVID=$(cd "$EVID" && pwd -P)
if [ "${1:-}" = --check ]; then [ $# -eq 1 ] || die "--check takes no other arguments"; if py check "$EVID"; then exit 0; else exit 1; fi; fi
mode=run; tier=-; boot=""; hasboot=0; step=main; notes=-; audit_base=""; extra_notes=""
if [ "${1:-}" = --discard ]; then mode=discard; shift
elif [ "${1:-}" = --audit ]; then mode=audit; step=pre-gate-audit; shift; [ $# -ge 1 ] || { usage >&2; exit 2; }; tier=$1; shift; case $tier in low|medium|high) ;; *) die "bad tier: $tier" ;; esac
else [ $# -ge 1 ] || { usage >&2; exit 2; }; tier=$1; shift; case $tier in low|medium|high) ;; *) die "bad tier: $tier" ;; esac; fi
while [ $# -gt 0 ]; do case $1 in
  --bootstrap) shift; [ $# -gt 0 ] && [ -n "$1" ] || die "--bootstrap needs a command or none"; boot=$1; hasboot=1 ;;
  --step) [ "$mode" != audit ] || die "--step cannot be used with --audit"; shift; [ $# -gt 0 ] || die "--step needs a name"; step=$1 ;;
  --base) shift; [ "$mode" = audit ] && [ $# -gt 0 ] && [ -n "$1" ] || die "--base needs a ref and applies only to --audit"; audit_base=$1 ;;
  --notes) shift; { [ "$mode" = run ] || [ "$mode" = audit ]; } && [ $# -gt 0 ] || die "--notes needs a file"; [ -f "$1" ] || die "missing notes file: $1"; notes=$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1"); extra_notes=$notes ;;
  *) die "unknown argument: $1" ;; esac; shift; done
[ "$hasboot" = 1 ] || die "--bootstrap <cmd|none> is required (the repo's setup command, from its AGENTS.md/CLAUDE.md/README)"
printf '%s' "$step" | grep -Eq '^[A-Za-z0-9._-]+$' || die "bad step name: $step"
case ${IMPL_DEADLINE:-3600} in ''|*[!0-9]*|0) die "IMPL_DEADLINE must be whole seconds above 0" ;; esac; DEADLINE=${IMPL_DEADLINE:-3600}
# TMO is the timeout handed to each model call; T0 starts the round clock the resume's remaining budget is measured from.
TMO=$DEADLINE; T0=$SECONDS
command -v timeout >/dev/null 2>&1 || die "timeout(1) is not on PATH; it bounds every model call (macOS: brew install coreutils, then link gtimeout as timeout)"
WT=$(git rev-parse --show-toplevel 2>/dev/null) || die "not inside a git worktree"; WT=$(cd "$WT" && pwd -P)
[ "$(pwd -P)" = "$WT" ] || die "run from the worktree root: $WT"
GD=$(git rev-parse --path-format=absolute --git-dir) && GC=$(git rev-parse --path-format=absolute --git-common-dir) || die "cannot read git dirs"
GD=$(cd "$GD" && pwd -P); GC=$(cd "$GC" && pwd -P); [ "$GD" != "$GC" ] || die "not a linked worktree (create one with git worktree add --detach)"
H=$(cd "$HOME" && pwd -P); EVROOT=$H/.local/state/dev-evidence
inside() { case $1 in "$2"|"$2"/*) return 0 ;; esac; return 1; }
if inside "$H" "$WT" || inside "$WT" "$EVROOT" || inside "$EVROOT" "$WT"; then die "refusing worktree $WT: it is HOME or its ancestor, or overlaps the evidence root"; fi
# reap: stop every process whose cwd is in the worktree or under it; fails closed (exit 6).
RT=""; RM=""; RE=""; TAINT=0; BASE=""; PINBIN=""; PINSHA=""; HASHBIN=""; PGID=""; SENTINEL=""
reap() { REAPED=$(cd / && py reap "$WT" "$$" ${PGID:+--pgid} ${PGID:+"$PGID"} ${SENTINEL:+--sentinel} ${SENTINEL:+"$SENTINEL"}); }
tainted() { TAINT=1; local why=${1:-worktree processes survived: $REAPED}; [ -n "${1:-}$REAPED" ] || why="the process reaper could not confirm the worktree is clear (see the reason above)"; if [ -n "$RT" ]; then py row "$EVID" "$step" "${round:-0}" "${ps:-}" "$tier" "$RT" "$RM" "$RE" failed "$why" "${SID:--}" 0 0 0
  else py row "$EVID" "$step" 0 "" "" "" "" "" discarded "$why" "" 0 0 0; fi
  printf 'implement.sh: %s. The worktree %s is tainted: read, run, bootstrap or commit nothing from it; from the main checkout run git worktree remove --force %s, never reuse that path, and continue in a fresh worktree.\n' "$why" "$WT" "$WT" >&2; exit 6; }
bootstrap() { [ "$boot" = none ] && return 0; (cd "$WT" && bash -c "$boot") >> "$EVID/impl-bootstrap.log" 2>&1 && return 0
  printf 'implement.sh: bootstrap failed (see %s); the worktree is reset but not set up\n' "$EVID/impl-bootstrap.log" >&2; return 1; }
discard() { reap || tainted; rm -rf "$WT/.impl"
  if [ -z "$BASE" ]; then git -C "$WT" reset --hard -q || tainted "reset failed"; git -C "$WT" clean -ffdxq; bootstrap; return; fi
  git -C "$WT" reset --hard -q || tainted "restore to BASE failed"
  git -C "$WT" checkout -q -f --detach "$BASE" || tainted "restore to BASE failed"; git -C "$WT" clean -ffdxq
  [ "$(git -C "$WT" rev-parse HEAD)" = "$BASE" ] && [ -z "$(git -C "$WT" status --porcelain --untracked-files=all)" ] || tainted "restore to BASE failed"
  bootstrap; }
if [ "$mode" = discard ]; then discard; brc=$?; py row "$EVID" "$step" 0 "" "" "" "" "" discarded "--discard" "" 0 0 0
  printf 'implement.sh: worktree reset to HEAD\n'; exit $((brc ? 1 : 0)); fi
# Routing comes from routing.json at runtime; every route and its opencode/opencode.json are validated before the start row.
routing_tsv=$(ds_skills routing --skill-dir "$SKILL" impl-tsv) || die "invalid routing.json: run ds-skills routing --skill-dir $SKILL check"
ROUTES=(); OCCFGS=()
while IFS= read -r line; do [ -n "$line" ] || continue; ROUTES+=("$line"); done <<< "$routing_tsv"
[ ${#ROUTES[@]} -gt 0 ] || die "invalid routing.json: impl-tsv printed no implementer route"
for line in "${ROUTES[@]}"; do
  IFS=$'\t' read -r r_rt _ r_m _ r_e r_pin _ r_mc <<< "$line"
  [ -n "$r_rt" ] && [ -n "$r_m" ] && [ -n "$r_pin" ] && [ -n "$r_mc" ] || die "invalid routing.json: impl-tsv printed an incomplete implementer route"
  OCCFG=$(ds_skills routing --skill-dir "$SKILL" opencode-config "$r_rt") || die "invalid opencode/opencode.json for route $r_rt"
  [ -n "$OCCFG" ] || die "invalid opencode/opencode.json: the config is empty"
  OCCFGS+=("$OCCFG")
done
RT=""; RM=""; RE=""; DSM=""; PINNED=""; MAXCOST=""; OCCFG=""
[ -z "$(git status --porcelain --untracked-files=all)" ] || die "worktree is not clean; commit or discard changes first"
[ ! -e "$WT/.impl" ] && [ ! -L "$WT/.impl" ] || die "$WT/.impl exists; run implement.sh --discard first"
# laststart exits 0 (a trailing start), 1 (none) or anything else (the helper failed); only 1 may pass.
lst=$(py laststart "$EVID"); lrc=$?
if [ "$lrc" = 0 ]; then die "the last impl.log row is start: a run was killed; run implement.sh --discard --bootstrap <cmd|none> first"; fi
[ "$lrc" = 1 ] || die "cannot read $EVID/impl.log (laststart exit $lrc): the round cannot be confirmed safe to start"
pinfo=$(py plan "$EVID" "$step" "$tier") || die "no logged planner plan in $EVID/gates.log or valid brief-low.json (run gate.sh plan first)"
IFS=$'\t' read -r pf ps round counted <<< "$pinfo"
case ${round}${counted} in ''|*[!0-9]*) die "impl.log plan lookup printed no round numbers; refusing to guess the round"; esac
[ -n "$pf" ] && [ -n "$ps" ] || die "impl.log plan lookup printed no plan file; refusing to guess the brief"
if [ "$counted" -ge 3 ]; then printf 'implement.sh: 3 rounds for step %s on this plan; re-plan through gate.sh plan\n' "$step" >&2; exit 4; fi
tag=$step-r$round-${ps:0:8}; BASE=$(git rev-parse HEAD)
if [ "$mode" = audit ]; then audit_notes=$EVID/audit-notes-$step.md; audit_args=(audit-notes --evid "$EVID" --worktree "$WT" --out "$audit_notes")
  [ -z "$audit_base" ] || audit_args+=(--base "$audit_base"); [ -z "$extra_notes" ] || audit_args+=(--notes "$extra_notes")
  py "${audit_args[@]}" || die "cannot build audit notes"; notes=$audit_notes; fi
# Trusted state stays in this process and EVID; the brief and its result live under .impl/ in the worktree.
py row "$EVID" "$step" "$round" "$ps" "$tier" "" "" "" start "" "" 0 0 0 || die "cannot append the start row to $EVID/impl.log"
RUN=$(mktemp -d "${TMPDIR:-/tmp}/implement.XXXXXX"); RUN=$(cd "$RUN" && pwd -P); mkdir -p "$RUN/x"; SENTINEL=$RUN/reap-sentinel; : > "$SENTINEL"
# Pin the resolved ds-skills binary for this round; py() refuses a mid-round replacement before it executes.
if [ -n "${DS_SKILLS_BIN:-}" ]; then PINBIN=$DS_SKILLS_BIN
elif PINBIN=$(command -v ds-skills 2>/dev/null); then :
else PINBIN=${HOME:-/nonexistent}/.cargo/bin/ds-skills; fi
if [ -x /usr/bin/shasum ]; then HASHBIN=/usr/bin/shasum
elif [ -x /usr/bin/sha256sum ]; then HASHBIN=/usr/bin/sha256sum
elif [ -x /bin/sha256sum ]; then HASHBIN=/bin/sha256sum
elif HASHBIN=$(command -v shasum 2>/dev/null); then :
elif HASHBIN=$(command -v sha256sum 2>/dev/null); then :
else die "cannot pin the ds-skills binary: no sha256 tool"; fi
line=$(hash_line "$PINBIN" 2>/dev/null); PINSHA=${line%%[[:space:]]*}; [ -n "$PINSHA" ] || die "cannot pin the ds-skills binary: $PINBIN"
trap 'rm -rf "$RUN"; [ "$TAINT" = 1 ] || rm -rf "$WT/.impl"' EXIT; trap 'trap - INT TERM HUP; reap || tainted; printf "implement.sh: interrupted; run implement.sh --discard next\n" >&2; exit 130' INT TERM HUP
brief=$EVID/impl-$tag-brief.md; err=$EVID/impl-$tag.err; : > "$err"; py brief "$SKILL/implementer-brief.md" "$pf" "$WT" "$notes" "$brief" || die "cannot build the brief"
mkimpl() { [ ! -L "$WT/.impl" ] && [ ! -L "$WT/.impl/brief.md" ] && mkdir -p "$WT/.impl" && cp "$brief" "$WT/.impl/brief.md" || die "cannot prepare $WT/.impl/brief.md"; }
patch_out() { { git status --porcelain --untracked-files=all; git diff --binary "$BASE"; } > "$EVID/impl-$tag-$1-discarded.patch" 2>/dev/null; }
# The OpenCode config pinning env is the role-limit and routing pin; the child inherits the caller's XDG and TMPDIR values.
oc() { exec env OPENCODE_CONFIG_DIR="$SKILL/opencode" OPENCODE_CONFIG_CONTENT="$OCCFG" OPENCODE_DISABLE_CLAUDE_CODE=1 \
    OPENCODE_DISABLE_FREE_MODELS=1 timeout -k 30 "$TMO" "$@"; }
# ds NAME AGENT MSG [ARGS]: one opencode run in the worktree, exported and classified. Sets KIND (ok|unavailable|timeout), WHY, SID, TIN, TOUT, COST.
ds() { local name=$1 agent=$2 msg=$3 evf=$EVID/impl-$tag-${EP}$1.events rc; shift 3; KIND=unavailable; SID=-; TIN=0; TOUT=0; COST=0
  if ! command -v opencode >/dev/null 2>&1; then WHY="opencode not on PATH"; return; fi
  (cd "$WT" && oc opencode run --standalone --archived --agent "$agent" --model "$PINNED" --format json \
    --title "$(basename "$EVID")-$step-r$round-$name" "$@" "$msg" < /dev/null > "$evf" 2>> "$err") 9<"$SENTINEL" & PGID=$!; wait $!; rc=$?; reap || tainted; PGID=""
  if [ "$rc" = 124 ] || [ "$rc" = 137 ]; then KIND=timeout; WHY="timeout after ${TMO}s"; return; fi
  SID=$(py sid "$evf"); SID=${SID:--}; local ex=$EVID/impl-$tag-${EP}$name-export.json; : > "$ex"
  [ "$SID" = - ] || { (cd "$RUN/x" && oc opencode session export --standalone "$SID") 9<"$SENTINEL" > "$ex" 2>> "$err" & PGID=$!; wait $!; reap || tainted; PGID=""; }
  # dsclass decides the round, so only a clean exit with a known kind and integer input
  # tokens is accepted. A failed or unparseable helper is `unavailable` (exit 3 with no fallback), never an empty KIND that a later test reads as a pass.
  local cls; cls=$(py dsclass "$ex" "$evf" "$SID" "$RT"); rc=$?
  if [ "$rc" != 0 ]; then KIND=unavailable; WHY="dsclass failed (exit $rc)"; return; fi
  KIND=unavailable; IFS=$'\t' read -r KIND WHY TIN TOUT COST <<< "$cls"
  case $KIND in ok) ;; unavailable|timeout) return ;; *) KIND=unavailable; WHY="dsclass printed no kind"; return ;; esac
  case ${TIN:-} in ''|*[!0-9]*) KIND=unavailable; WHY="dsclass printed no input tokens"; TIN=0; TOUT=0; COST=0 ;; esac; }
# outcome ROUTE MODEL EFFORT FORCED: AC13 checks on a verified-model run; done keeps the changes, anything else is saved and discarded.
# A `final` that fails or prints nothing is never `done`: the round fails and the worktree is discarded.
outcome() { local st why fo rc; fo=$(cd / && py final "$EVID" "$WT" "$pf" "$tag" "$step" "$round" "$ps" "$tier" "$1" "$2" "$3" "$SID" "$TIN" "$TOUT" "$COST" "$4" "$BASE"); rc=$?
  st=failed; IFS=$'\t' read -r st why <<< "$fo"
  [ "$rc" = 0 ] || { st=failed; why="final failed (exit $rc)"; }
  printf 'implement %s round %s route=%s status=%s reason=%s\n' "$step" "$round" "$1" "$st" "$why"
  case $st in
    done) rm -rf "$WT/.impl"; git clean -ffdXq
      printf 'implement.sh: done. Conductor: read the full diff (git status; git diff HEAD) before running anything from it, then re-run the bootstrap.\n'; exit 0 ;;
    escalate) patch_out "$1"; discard; printf 'implement.sh: escalated; read %s\n' "$EVID/escalation-$tag.md"; exit 5 ;;
    *) patch_out "$1"; discard; exit 1 ;; esac; }
unavail() { py row "$EVID" "$step" "$round" "$ps" "$tier" "$1" "$2" "$3" unavailable "$WHY" "$SID" "$TIN" "$TOUT" "$COST" || die "cannot append unavailable row to $EVID/impl.log"
  printf 'implement %s round %s route=%s unavailable: %s\n' "$step" "$round" "$1" "$WHY" >&2; }
cost_halt() { unavail "$RT" "$DSM" "$RE"; [ "${1:-}" = patch ] && { patch_out "$RT"; discard; }; printf 'implement.sh: route %s hit its cost cap of %s USD or left its spend unverified (%s); no fallback after a cost cap\n' "$RT" "$MAXCOST" "$WHY" >&2; exit 3; }
# Stop detection: the implementer owes .impl/result.json; a `<|tool_calls_cbegin|>` prompt delimiter in THIS turn's own
# assistant text means the model leaked a tool-call start token and the turn terminated early instead of working. Only the
# current turn's events file is read: the cumulative session export still holds an earlier turn's leak on a resume, and a
# tool output or a file the run read can quote the literal string.
resdone() { [ -f "$WT/.impl/result.json" ] && [ ! -L "$WT/.impl/result.json" ]; }
samehead() { [ "$(git -C "$WT" rev-parse HEAD)" = "$BASE" ]; }
# Only a clean `leak` run that printed exactly `-` means "no leak": a failed helper, an
# empty answer or any other text counts as a leak, so the turn is never accepted on it.
leaked() { local out rc; out=$(py leak "$EVID/impl-$tag-${EP}$1.events"); rc=$?; [ "$rc" = 0 ] && [ "$out" = - ] && return 1; return 0; }
TRIED=""
for idx in "${!ROUTES[@]}"; do
  IFS=$'\t' read -r RT _ DSM _ RE PINNED _ MAXCOST <<< "${ROUTES[$idx]}"
  RM=$DSM; OCCFG=${OCCFGS[$idx]}; T0=$SECONDS; TMO=$DEADLINE
  if [ "$idx" = 0 ]; then EP=""; else EP="$RT-"; fi
  [ ! -L "$WT/.impl" ] && [ -f "$WT/.impl/brief.md" ] && [ ! -L "$WT/.impl/brief.md" ] || mkimpl
  ds probe implementer-probe "Reply with OK only."
  if [ "$KIND" != ok ]; then [ "$KIND" != timeout ] || WHY="probe $WHY"; case $WHY in cost:*|dsclass\ *) cost_halt ;; esac; unavail "$RT" "$DSM" "$RE"
    TRIED="${TRIED:+$TRIED, }$PINNED"; continue; fi
  ds main implementer "Implement the attached brief exactly. Write .impl/result.json last, then stop." -f "$WT/.impl/brief.md"
  if [ "$KIND" = timeout ]; then outcome "$RT" "$DSM" "$RE" "$WHY"; fi
  if [ "$KIND" = unavailable ]; then case $WHY in cost:*|dsclass\ *) cost_halt patch ;; esac; fi
  if [ "$KIND" = ok ]; then LE=0; leaked main && LE=1; LK=$LE; resdone || LK=1
    # ONE bounded auto-resume per route, only while HEAD is intact, the deadline has time left, the session exists
    # and the run stayed under the 250K input-token ceiling. A second stop fails the round and counts as one strike.
    if [ "$LK" = 1 ] && samehead; then RSN="premature turn termination"; [ "$LE" = 0 ] || RSN="tool-call delimiter leak"
      REM=$((DEADLINE - (SECONDS - T0)))
      if [ "$SID" != - ] && [ "$TIN" -lt 250000 ] && [ "$REM" -gt 0 ]; then
        TMO=$REM; ds resume implementer "Resume and finish the brief. Write .impl/result.json last, then stop." --session "$SID"; TMO=$DEADLINE
        # The resume's own classification decides: unavailable logs unavailable and moves to the next route;
        # a timeout keeps its reason, and anything unparseable is unavailable.
        if [ "$KIND" = unavailable ]; then case $WHY in cost:*|dsclass\ *) cost_halt patch ;; esac; unavail "$RT" "$DSM" "$RE"; TRIED="${TRIED:+$TRIED, }$PINNED"
          patch_out "$RT"; discard || { [ $((idx + 1)) -lt ${#ROUTES[@]} ] && exit 1; }; continue; fi
        if [ "$KIND" = timeout ]; then outcome "$RT" "$DSM" "$RE" "$WHY"; fi
        if [ "$KIND" = ok ] && resdone && ! leaked resume; then outcome "$RT" "$DSM" "$RE" -; fi
        if [ "$LE" = 1 ] || leaked resume; then RSN="tool-call delimiter leak"; else RSN="premature turn termination"; fi
      fi
      outcome "$RT" "$DSM" "$RE" "$RSN"
    fi
    outcome "$RT" "$DSM" "$RE" -
  fi
  unavail "$RT" "$DSM" "$RE"; TRIED="${TRIED:+$TRIED, }$PINNED"
  patch_out "$RT"; discard || { [ $((idx + 1)) -lt ${#ROUTES[@]} ] && exit 1; }
done
printf 'implement.sh: all implementer routes are unavailable (%s); log blocked external in PROGRESS.md, finish unaffected work, stop\n' "$TRIED" >&2; exit 3
}
main "$@"; exit $?
