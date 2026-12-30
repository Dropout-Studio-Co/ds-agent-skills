#!/usr/bin/env bash
# implement.sh - run one ds-dev-protocol implementer round from the last logged plan. Routes come from
# routing.json (`ds-skills routing impl-tsv`): primary first, fallback only on unavailable. Logs to EVID/impl.log.
set -uo pipefail
usage() { cat <<'EOF'
usage: EVID=<dir> implement.sh <low|medium|high> --bootstrap <cmd|none> [--step NAME] [--notes FILE] [--ignore-cooldowns] [--detach]
       EVID=<dir> implement.sh --audit <low|medium|high> --bootstrap <cmd|none> [--base REF] [--notes FILE] [--ignore-cooldowns] [--detach]
       EVID=<dir> implement.sh --discard --bootstrap <cmd|none>   (reset a worktree a killed run left behind)
       EVID=<dir> implement.sh --record-child <low|medium|high> --child-thread <id> --parent-thread <id> [--step NAME] [--route ROUTE]
       EVID=<dir> implement.sh --check                             (validate EVID/impl.log uses pinned implementer routes)
       EVID=<dir> implement.sh --status                            (read-only status from EVID/impl.pid)
       EVID=<dir> implement.sh --attach                            (read-only wait and outcome replay)
  env: IMPL_DEADLINE (seconds per round: probe, main and resume; default 3600), DS_SKILLS_IGNORE_COOLDOWNS=1
exit: 0 done, 1 failed round, 2 usage/precondition/duplicate (no model call),
      3 all implementer routes unavailable/cooldown, cost cap hit, or spend unverified (no fallback),
      4 round cap (3 per step and plan), 5 escalate (EVID/escalation-<tag>.md),
      6 worktree processes survived (the worktree is tainted: read, run or commit nothing from it; remove it, use a new path)
EOF
}
die() { printf 'implement.sh: %s\n' "$*" >&2; exit 2; }
SELF=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)/$(basename "${BASH_SOURCE[0]}")
SKILL=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P); . "$SKILL/scripts/ds-skills.sh"
hash_line() { case ${HASHBIN##*/} in shasum) "$HASHBIN" -a 256 "$1" ;; *) "$HASHBIN" "$1" ;; esac; }
py() { if [ -n "${PINSHA:-}" ]; then local line sha; line=$(hash_line "$PINBIN" 2>/dev/null); sha=${line%%[[:space:]]*}; if [ "$sha" != "$PINSHA" ]; then TAINT=1; printf 'implement.sh: ds-skills binary changed during run: %s\n' "$PINBIN" >&2; exit 6; fi; DS_SKILLS_BIN=$PINBIN ds_skills implement --skill-dir "$SKILL" "$@"; else ds_skills implement --skill-dir "$SKILL" "$@"; fi; }
main() {
[ "${IMPL_DETACHED:-0}" != 1 ] || trap '' HUP
if [ "${1:-}" = --help ]; then usage; exit 0; fi
[ -n "${EVID:-}" ] || die "EVID is unset"; [ -d "$EVID" ] || die "EVID is not a directory: $EVID"
EVID=$(cd "$EVID" && pwd -P)
if [ "${1:-}" = --check ]; then [ $# -eq 1 ] || die "--check takes no other arguments"; py check "$EVID" && exit 0 || exit 1; fi
if [ "${1:-}" = --status ]; then [ $# -eq 1 ] || die "--status takes no other arguments"; cd / || exit 2; st=$(py pidfile status "$EVID"); rc=$?; printf '%s\n' "$st"; case $rc in 0|3) exit 0 ;; 1) exit 1 ;; *) exit 2 ;; esac; fi
if [ "${1:-}" = --attach ]; then [ $# -eq 1 ] || die "--attach takes no other arguments"; cd / || exit 2; st=$(py pidfile status "$EVID"); rc=$?; [ "$rc" != 2 ] || die "invalid impl.pid: $st"; if [ "$rc" = 0 ]; then IFS=$'\t' read -r _ apid _ <<< "$st"; while kill -0 "$apid" 2>/dev/null; do sleep 1; done; fi; py pidfile outcome "$EVID"; exit $?; fi
if [ "${1:-}" = --record-child ]; then shift; py record-child "$EVID" "$@"; exit $?; fi
mode=run; tier=-; boot=""; hasboot=0; step=main; notes=-; audit_base=""; extra_notes=""; detach=0; ignore_cd=0; child_args=()
if [ "${1:-}" = --discard ]; then mode=discard; child_args+=("$1"); shift
elif [ "${1:-}" = --audit ]; then mode=audit; step=pre-gate-audit; child_args+=("$1"); shift; [ $# -ge 1 ] || { usage >&2; exit 2; }; tier=$1; child_args+=("$1"); shift; case $tier in low|medium|high) ;; *) die "bad tier: $tier" ;; esac
else [ $# -ge 1 ] || { usage >&2; exit 2; }; tier=$1; child_args+=("$1"); shift; case $tier in low|medium|high) ;; *) die "bad tier: $tier" ;; esac; fi
while [ $# -gt 0 ]; do case $1 in
  --bootstrap) shift; [ $# -gt 0 ] && [ -n "$1" ] || die "--bootstrap needs a command or none"; boot=$1; hasboot=1; child_args+=(--bootstrap "$1") ;;
  --step) [ "$mode" != audit ] || die "--step cannot be used with --audit"; shift; [ $# -gt 0 ] || die "--step needs a name"; step=$1; child_args+=(--step "$1") ;;
  --base) shift; [ "$mode" = audit ] && [ $# -gt 0 ] && [ -n "$1" ] || die "--base needs a ref and applies only to --audit"; audit_base=$1; child_args+=(--base "$1") ;;
  --notes) shift; { [ "$mode" = run ] || [ "$mode" = audit ]; } && [ $# -gt 0 ] || die "--notes needs a file"; [ -f "$1" ] || die "missing notes file: $1"; notes=$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1"); extra_notes=$notes; child_args+=(--notes "$notes") ;;
  --detach) [ "$mode" != discard ] || die "--detach cannot be used with --discard"; detach=1 ;;
  --ignore-cooldowns) { [ "$mode" = run ] || [ "$mode" = audit ]; } || die "--ignore-cooldowns applies only to run and --audit"; ignore_cd=1; child_args+=(--ignore-cooldowns) ;;
  *) die "unknown argument: $1" ;; esac; shift; done
[ "$hasboot" = 1 ] || die "--bootstrap <cmd|none> is required (the repo's setup command, from its AGENTS.md/CLAUDE.md/README)"
printf '%s' "$step" | grep -Eq '^[A-Za-z0-9._-]+$' || die "bad step name: $step"
case ${IMPL_DEADLINE:-3600} in ''|*[!0-9]*|0) die "IMPL_DEADLINE must be whole seconds above 0" ;; esac; DEADLINE=${IMPL_DEADLINE:-3600}
TMO=$DEADLINE; T0=$SECONDS
command -v timeout >/dev/null 2>&1 || die "timeout(1) is not on PATH; it bounds every model call (macOS: brew install coreutils, then link gtimeout as timeout)"
WT=$(git rev-parse --show-toplevel 2>/dev/null) || die "not inside a git worktree"; WT=$(cd "$WT" && pwd -P)
[ "$(pwd -P)" = "$WT" ] || die "run from the worktree root: $WT"
GD=$(git rev-parse --path-format=absolute --git-dir) && GC=$(git rev-parse --path-format=absolute --git-common-dir) || die "cannot read git dirs"
GD=$(cd "$GD" && pwd -P); GC=$(cd "$GC" && pwd -P); [ "$GD" != "$GC" ] || die "not a linked worktree (create one with git worktree add --detach)"
H=$(cd "$HOME" && pwd -P); EVROOT=$H/.local/state/dev-evidence
inside() { case $1 in "$2"|"$2"/*) return 0 ;; esac; return 1; }
if inside "$H" "$WT" || inside "$WT" "$EVROOT" || inside "$EVROOT" "$WT"; then die "refusing worktree $WT: it is HOME or its ancestor, or overlaps the evidence root"; fi
mypgid=$(ps -o pgid= -p $$ 2>/dev/null | tr -d '[:space:]'); case $mypgid in ''|*[!0-9]*|0) mypgid=$$ ;; esac
TAINT=0; clr_pid() { local crc=0; [ ! -f "$EVID/impl.pid" ] || py pidfile clear "$EVID" --if-pid "$$" >/dev/null || crc=$?; [ "$crc" != 6 ] || TAINT=1; return $crc; }
ha=(); [ "${IMPL_DETACHED:-0}" = 1 ] && [ -n "${IMPL_HANDOFF_PID:-}" ] && ha=(--handoff-pid "$IMPL_HANDOFF_PID")
py pidfile write "$EVID" "$$" "$mypgid" "$step" 0 "$WT" "${IMPL_DETACHED_LOG:--}" ${ha[@]+"${ha[@]}"} || die "another implement.sh run is active or cannot write $EVID/impl.pid"; unset IMPL_HANDOFF_PID; trap 'rc=$?; [ "$TAINT" = 1 ] || clr_pid >/dev/null 2>&1; exit $rc' EXIT
RT=""; RM=""; RE=""; BASE=""; PINBIN=""; PINSHA=""; HASHBIN=""; PGID=""; SENTINEL=""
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
if [ "$mode" = discard ]; then discard; brc=$?; py pidfile clear "$EVID" >/dev/null || die "cannot clear impl.pid"; py row "$EVID" "$step" 0 "" "" "" "" "" discarded "--discard" "" 0 0 0; printf 'implement.sh: worktree reset to HEAD\n'; exit $((brc ? 1 : 0)); fi
routing_tsv=$(ds_skills routing --skill-dir "$SKILL" impl-tsv) || die "invalid routing.json: run ds-skills routing --skill-dir $SKILL check"
ROUTES=(); OCCFGS=(); HAS_T3_FB=0
while IFS= read -r line; do [ -n "$line" ] || continue; IFS=$'\t' read -r r_rt _ r_m r_mid r_e r_pin _ r_mc <<< "$line"
  [ -n "$r_rt" ] && [ -n "$r_m" ] && [ -n "$r_pin" ] && [ -n "$r_mc" ] || die "invalid routing.json: impl-tsv printed an incomplete implementer route"
  if [ "$r_m" != "$r_mid" ]; then OCCFG=$(ds_skills routing --skill-dir "$SKILL" opencode-config "$r_rt") || die "invalid opencode/opencode.json for route $r_rt"; [ -n "$OCCFG" ] || die "invalid opencode/opencode.json: the config is empty"; ROUTES+=("$line"); OCCFGS+=("$OCCFG")
  else HAS_T3_FB=1; fi
done <<< "$routing_tsv"
[ ${#ROUTES[@]} -gt 0 ] || die "invalid routing.json: impl-tsv printed no implementer route"
RT=""; RM=""; RE=""; DSM=""; PINNED=""; MAXCOST=""; OCCFG=""
[ -z "$(git status --porcelain --untracked-files=all)" ] || die "worktree is not clean; commit or discard changes first"
[ ! -e "$WT/.impl" ] && [ ! -L "$WT/.impl" ] || die "$WT/.impl exists; run implement.sh --discard first"
lst=$(py laststart "$EVID"); lrc=$?
if [ "$lrc" = 0 ]; then die "the last impl.log row is start: a run was killed; run implement.sh --discard --bootstrap <cmd|none> first"; fi
[ "$lrc" = 1 ] || die "cannot read $EVID/impl.log (laststart exit $lrc): the round cannot be confirmed safe to start"
pinfo=$(py plan "$EVID" "$step" "$tier") || die "no logged planner plan in $EVID/gates.log or valid brief-low.json (run gate.sh plan first)"
IFS=$'\t' read -r pf ps round counted <<< "$pinfo"
case ${round}${counted} in ''|*[!0-9]*) die "impl.log plan lookup printed no round numbers; refusing to guess the round"; esac
[ -n "$pf" ] && [ -n "$ps" ] || die "impl.log plan lookup printed no plan file; refusing to guess the brief"
if [ "$counted" -ge 3 ]; then printf 'implement.sh: 3 rounds for step %s on this plan; re-plan through gate.sh plan\n' "$step" >&2; exit 4; fi
if [ "$detach" = 1 ]; then dlog=$EVID/impl-detached.log; [ ! -L "$dlog" ] && { [ ! -e "$dlog" ] || [ -f "$dlog" ]; } || die "detached log is not a regular file: $dlog"; (umask 077; : > "$dlog") && chmod 600 "$dlog" || die "cannot create $dlog"
  if command -v setsid >/dev/null 2>&1; then env IMPL_DETACHED=1 IMPL_DETACHED_LOG="$dlog" IMPL_HANDOFF_PID="$$" setsid bash "$SELF" "${child_args[@]}" </dev/null >>"$dlog" 2>&1 &
  elif command -v perl >/dev/null 2>&1; then env IMPL_DETACHED=1 IMPL_DETACHED_LOG="$dlog" IMPL_HANDOFF_PID="$$" perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' -- bash "$SELF" "${child_args[@]}" </dev/null >>"$dlog" 2>&1 &
  else env IMPL_DETACHED=1 IMPL_DETACHED_LOG="$dlog" IMPL_HANDOFF_PID="$$" nohup bash "$SELF" "${child_args[@]}" </dev/null >>"$dlog" 2>&1 & fi
  dpid=$!; i=0; while [ "$i" -lt 20 ]; do
    if st=$(py pidfile status "$EVID" 2>/dev/null); then IFS=$'\t' read -r _ rpid _ <<< "$st"; [ "$rpid" != "$dpid" ] || { printf 'pid=%s log=%s\n' "$dpid" "$dlog"; exit 0; }; fi
    kill -0 "$dpid" 2>/dev/null || { clr_pid >/dev/null 2>&1; printf 'implement.sh: detached child %s exited before claiming %s/impl.pid (see %s)\n' "$dpid" "$EVID" "$dlog" >&2; exit 2; }
    sleep 0.1; i=$((i + 1)); done
  printf 'implement.sh: timed out waiting for %s/impl.pid\n' "$EVID" >&2; exit 1; fi
tag=$step-r$round-${ps:0:8}; BASE=$(git rev-parse HEAD)
if [ "$mode" = audit ]; then audit_notes=$EVID/audit-notes-$step.md; audit_args=(audit-notes --evid "$EVID" --worktree "$WT" --out "$audit_notes"); [ -z "$audit_base" ] || audit_args+=(--base "$audit_base"); [ -z "$extra_notes" ] || audit_args+=(--notes "$extra_notes"); py "${audit_args[@]}" || die "cannot build audit notes"; notes=$audit_notes; fi
py row "$EVID" "$step" "$round" "$ps" "$tier" "" "" "" start "" "" 0 0 0 || die "cannot append the start row to $EVID/impl.log"
py pidfile write "$EVID" "$$" "$mypgid" "$step" "$round" "$WT" "${IMPL_DETACHED_LOG:--}" || die "cannot write $EVID/impl.pid"
RUN=$(mktemp -d "${TMPDIR:-/tmp}/implement.XXXXXX"); RUN=$(cd "$RUN" && pwd -P); mkdir -p "$RUN/x"; SENTINEL=$RUN/reap-sentinel; : > "$SENTINEL"
if [ -n "${DS_SKILLS_BIN:-}" ]; then PINBIN=$DS_SKILLS_BIN; elif PINBIN=$(command -v ds-skills 2>/dev/null); then :; else PINBIN=${HOME:-/nonexistent}/.cargo/bin/ds-skills; fi
pdir=$(dirname "$PINBIN"); if [ -d "$pdir" ]; then pabs=$(cd "$pdir" && pwd -P)/$(basename "$PINBIN"); else pabs=$PINBIN; fi
if [ -f "$PINBIN" ] && inside "$pabs" "$WT"; then cp "$PINBIN" "$RUN/ds-skills" && chmod 700 "$RUN/ds-skills" || die "cannot copy ds-skills binary out of worktree: $PINBIN"; PINBIN=$RUN/ds-skills; fi
if [ -x /usr/bin/shasum ]; then HASHBIN=/usr/bin/shasum; elif [ -x /usr/bin/sha256sum ]; then HASHBIN=/usr/bin/sha256sum; elif [ -x /bin/sha256sum ]; then HASHBIN=/bin/sha256sum; elif HASHBIN=$(command -v shasum 2>/dev/null); then :; elif HASHBIN=$(command -v sha256sum 2>/dev/null); then :; else die "cannot pin the ds-skills binary: no sha256 tool"; fi
line=$(hash_line "$PINBIN" 2>/dev/null); PINSHA=${line%%[[:space:]]*}; [ -n "$PINSHA" ] || die "cannot pin the ds-skills binary: $PINBIN"
trap 'rc=$?; [ "$TAINT" = 1 ] || { rm -rf "$WT/.impl"; clr_pid >/dev/null 2>&1; }; rm -rf "$RUN"; exit $rc' EXIT
if [ "${IMPL_DETACHED:-0}" = 1 ]; then trap '' HUP; trap 'trap - INT TERM; reap || tainted; printf "implement.sh: interrupted; run implement.sh --discard next\n" >&2; exit 130' INT TERM
else trap 'trap - INT TERM HUP; reap || tainted; printf "implement.sh: interrupted; run implement.sh --discard next\n" >&2; exit 130' INT TERM HUP; fi
brief=$EVID/impl-$tag-brief.md; err=$EVID/impl-$tag.err; : > "$err"; py brief "$SKILL/implementer-brief.md" "$pf" "$WT" "$notes" "$brief" || die "cannot build the brief"
mkimpl() { [ ! -L "$WT/.impl" ] && [ ! -L "$WT/.impl/brief.md" ] && mkdir -p "$WT/.impl" && cp "$brief" "$WT/.impl/brief.md" || die "cannot prepare $WT/.impl/brief.md"; }
patch_out() { { git status --porcelain --untracked-files=all; git diff --binary "$BASE"; } > "$EVID/impl-$tag-$1-discarded.patch" 2>/dev/null; }
oc() { exec env OPENCODE_CONFIG_DIR="$SKILL/opencode" OPENCODE_CONFIG_CONTENT="$OCCFG" OPENCODE_DISABLE_CLAUDE_CODE=1 \
    OPENCODE_DISABLE_FREE_MODELS=1 timeout -k 30 "$TMO" "$@"; }
ds() { local name=$1 agent=$2 msg=$3 evf=$EVID/impl-$tag-${EP}$1.events rc; shift 3; KIND=unavailable; SID=-; TIN=0; TOUT=0; COST=0
  if ! command -v opencode >/dev/null 2>&1; then WHY="opencode not on PATH"; return; fi
  (cd "$WT" && oc opencode run --standalone --archived --agent "$agent" --model "$PINNED" --format json \
    --title "$(basename "$EVID")-$step-r$round-$name" "$@" "$msg" < /dev/null > "$evf" 2>> "$err") 9<"$SENTINEL" & PGID=$!; wait $!; rc=$?; reap || tainted; PGID=""
  if [ "$rc" = 124 ] || [ "$rc" = 137 ]; then KIND=timeout; WHY="timeout after ${TMO}s"; return; fi
  SID=$(py sid "$evf"); src=$?; [ "$src" != 6 ] || { TAINT=1; exit 6; }; SID=${SID:--}; local ex=$EVID/impl-$tag-${EP}$name-export.json; : > "$ex"
  [ "$SID" = - ] || { (cd "$RUN/x" && oc opencode session export --standalone "$SID") 9<"$SENTINEL" > "$ex" 2>> "$err" & PGID=$!; wait $!; reap || tainted; PGID=""; }
  local cls; cls=$(py dsclass "$ex" "$evf" "$SID" "$RT"); rc=$?
  if [ "$rc" != 0 ]; then [ "$rc" != 6 ] || { TAINT=1; exit 6; }; KIND=unavailable; WHY="dsclass failed (exit $rc)"; return; fi
  KIND=unavailable; IFS=$'\t' read -r KIND WHY TIN TOUT COST <<< "$cls"
  case $KIND in ok) ;; unavailable|timeout) return ;; *) KIND=unavailable; WHY="dsclass printed no kind"; return ;; esac
  case ${TIN:-} in ''|*[!0-9]*) KIND=unavailable; WHY="dsclass printed no input tokens"; TIN=0; TOUT=0; COST=0 ;; esac; }
outcome() { local st why fo rc; fo=$(cd / && py final "$EVID" "$WT" "$pf" "$tag" "$step" "$round" "$ps" "$tier" "$1" "$2" "$3" "$SID" "$TIN" "$TOUT" "$COST" "$4" "$BASE"); rc=$?
  [ "$rc" != 6 ] || { TAINT=1; exit 6; }; st=failed; IFS=$'\t' read -r st why <<< "$fo"; [ "$rc" = 0 ] || { st=failed; why="final failed (exit $rc)"; }
  printf 'implement %s round %s route=%s status=%s reason=%s\n' "$step" "$round" "$1" "$st" "$why"
  case $st in
    done) rm -rf "$WT/.impl"; git clean -ffdXq; clr_pid || exit $?
      printf 'implement.sh: done. Conductor: read the full diff (git status; git diff HEAD) before running anything from it, then re-run the bootstrap.\n'; exit 0 ;;
    escalate) patch_out "$1"; discard; clr_pid || exit $?; printf 'implement.sh: escalated; read %s\n' "$EVID/escalation-$tag.md"; exit 5 ;;
    *) patch_out "$1"; discard; clr_pid || exit $?; exit 1 ;; esac; }
unavail() { py row "$EVID" "$step" "$round" "$ps" "$tier" "$1" "$2" "$3" unavailable "$WHY" "$SID" "$TIN" "$TOUT" "$COST" || die "cannot append unavailable row to $EVID/impl.log"
  printf 'implement %s round %s route=%s unavailable: %s\n' "$step" "$round" "$1" "$WHY" >&2; }
record_cd() { local cdres crc=0; cdres=$(py cooldown set "impl:$RT" "$WHY" --if-quota) || crc=$?
  [ "$crc" != 6 ] || { TAINT=1; exit 6; }; [ "$crc" = 0 ] || cdres=""; [ -n "$cdres" ] && TRIED="${TRIED:+$TRIED, }$PINNED (reset $cdres)" || TRIED="${TRIED:+$TRIED, }$PINNED"; }
cost_halt() { unavail "$RT" "$DSM" "$RE"; [ "${1:-}" = patch ] && { patch_out "$RT"; discard; }; clr_pid || exit $?; printf 'implement.sh: route %s hit its cost cap of %s USD or left its spend unverified (%s); no fallback after a cost cap\n' "$RT" "$MAXCOST" "$WHY" >&2; exit 3; }
resdone() { [ -f "$WT/.impl/result.json" ] && [ ! -L "$WT/.impl/result.json" ]; }
samehead() { [ "$(git -C "$WT" rev-parse HEAD)" = "$BASE" ]; }
leaked() { local out rc; out=$(py leak "$EVID/impl-$tag-${EP}$1.events"); rc=$?; [ "$rc" != 6 ] || { TAINT=1; exit 6; }; [ "$rc" = 0 ] && [ "$out" = - ] && return 1; return 0; }
pool() { command -v python3 >/dev/null 2>&1 && python3 -B "$SKILL/scripts/opencode-account-pool.py" "$@"; }
try_google_retry() { [ "$idx" -gt 0 ] || return 1; local cls; cls=$(pool classify-error "$WHY" 2>/dev/null) || return 1
  if [ "$cls" = burst-429 ] && [ "$BURST" = 0 ]; then BURST=1; sleep "${IMPL_BURST_BACKOFF:-2}"; return 0; fi
  if [ "$cls" = quota-exhausted ] && [ "$ROT" -lt 10 ] && pool rotate-google --reason "$WHY" >/dev/null 2>&1; then ROT=$((ROT + 1)); return 0; fi; return 1; }
TRIED=""
for idx in "${!ROUTES[@]}"; do
  IFS=$'\t' read -r RT _ DSM _ RE PINNED _ MAXCOST <<< "${ROUTES[$idx]}"
  RM=$DSM; OCCFG=${OCCFGS[$idx]}; T0=$SECONDS; TMO=$DEADLINE; BURST=0; ROT=0
  if [ "$idx" = 0 ]; then EP=""; else EP="$RT-"; fi
  if [ "$ignore_cd" = 0 ]; then cdrc=0; cdout=$(py cooldown check "impl:$RT") || cdrc=$?
    [ "$cdrc" != 6 ] || { TAINT=1; exit 6; }
    if [ "$cdrc" = 1 ]; then IFS=$'\t' read -r cd_reset cd_why <<< "$cdout"
      WHY="cooldown until ${cd_reset:-unknown}: ${cd_why:-quota}"; SID=-; TIN=0; TOUT=0; COST=0
      unavail "$RT" "$DSM" "$RE"; TRIED="${TRIED:+$TRIED, }$PINNED (reset ${cd_reset:-unknown})"; continue; fi
    [ "$cdrc" = 0 ] || die "cooldown check failed: $cdout"; fi
  if [ "$idx" = 0 ]; then grc=0; ginfo=$(pool go-usage 2>/dev/null) || grc=$?
    if [ "$grc" = 3 ]; then WHY="go-usage: ${ginfo:-rate-limited}"; SID=-; TIN=0; TOUT=0; COST=0; unavail "$RT" "$DSM" "$RE"; record_cd; continue; fi; fi
  while :; do
  [ ! -L "$WT/.impl" ] && [ -f "$WT/.impl/brief.md" ] && [ ! -L "$WT/.impl/brief.md" ] || mkimpl
  ds probe implementer-probe "Reply with OK only."
  if [ "$KIND" != ok ]; then [ "$KIND" != timeout ] || WHY="probe $WHY"; case $WHY in cost:*|dsclass\ *) cost_halt ;; esac
    if try_google_retry; then continue; fi; unavail "$RT" "$DSM" "$RE"; record_cd; break; fi
  ds main implementer "Implement the attached brief exactly. Write .impl/result.json last, then stop." -f "$WT/.impl/brief.md"
  if [ "$KIND" = timeout ]; then outcome "$RT" "$DSM" "$RE" "$WHY"; fi
  if [ "$KIND" = unavailable ]; then case $WHY in cost:*|dsclass\ *) cost_halt patch ;; esac; fi
  if [ "$KIND" = ok ]; then LE=0; leaked main && LE=1; LK=$LE; resdone || LK=1
    if [ "$LK" = 1 ] && samehead; then RSN="premature turn termination"; [ "$LE" = 0 ] || RSN="tool-call delimiter leak"
      REM=$((DEADLINE - (SECONDS - T0)))
      if [ "$SID" != - ] && [ "$TIN" -lt 250000 ] && [ "$REM" -gt 0 ]; then
        TMO=$REM; ds resume implementer "Resume and finish the brief. Write .impl/result.json last, then stop." --session "$SID"; TMO=$DEADLINE
        if [ "$KIND" = unavailable ]; then case $WHY in cost:*|dsclass\ *) cost_halt patch ;; esac
          if try_google_retry; then patch_out "$RT"; discard || exit 1; continue; fi; unavail "$RT" "$DSM" "$RE"; record_cd
          patch_out "$RT"; discard || { [ $((idx + 1)) -lt ${#ROUTES[@]} ] && exit 1; }; break; fi
        if [ "$KIND" = timeout ]; then outcome "$RT" "$DSM" "$RE" "$WHY"; fi
        if [ "$KIND" = ok ] && resdone && ! leaked resume; then outcome "$RT" "$DSM" "$RE" -; fi
        if [ "$LE" = 1 ] || leaked resume; then RSN="tool-call delimiter leak"; else RSN="premature turn termination"; fi
      fi
      outcome "$RT" "$DSM" "$RE" "$RSN"
    fi
    outcome "$RT" "$DSM" "$RE" -
  fi
  if try_google_retry; then patch_out "$RT"; discard || exit 1; continue; fi
  unavail "$RT" "$DSM" "$RE"; record_cd; patch_out "$RT"; discard || { [ $((idx + 1)) -lt ${#ROUTES[@]} ] && exit 1; }; break
  done
done
if [ "$HAS_T3_FB" = 1 ]; then printf '%s\n' "$BASE" > "$EVID/impl-$tag-base.sha"; py fallback-handoff "$EVID" "$step" "$round" "$tier" "$brief" || true; fi
printf 'implement.sh: all implementer routes are unavailable (%s); log blocked external in PROGRESS.md, finish unaffected work, stop\n' "$TRIED" >&2; exit 3
}
main "$@"
exit $?
