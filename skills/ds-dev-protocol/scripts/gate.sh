#!/usr/bin/env bash
# gate.sh - record one ds-dev-protocol gate round with T3-verified provenance.
set -euo pipefail
usage() { cat <<'EOF'
usage: EVID=<dir> gate.sh <plan|review|security|epoch> <low|medium|high>
         --record <json-file> --child-thread <id> --parent-thread <id>
         [--high-effort <tags>] [--ui] [--diff FILE] [--outside-repo] [--base REF]
       EVID=<dir> gate.sh <plan|review|security|epoch> <low|medium|high> --from-child --child-thread <id> --parent-thread <id> [--high-effort <tags>] [--ui] [--diff FILE] [--outside-repo] [--base REF]
       EVID=<dir> gate.sh <plan|review|security|epoch> <low|medium|high> --preflight [--high-effort <tags>] [--ui] [--diff FILE] [--outside-repo] [--base REF]
  --preflight: local preconditions only (clean tree, base ref, merge-base, non-empty diff,
               agent-config guard, binary-as-text guard, packet binding); no --record, no T3 call, no gates.log row
  --from-child: read the verified child output from t3_thread_read, atomically write EVID/raw-<gate>-<key>.json,
                and validate it with the same provenance and schema rules as --record (no --record, no --preflight)
  plan: key = sha256(EVID/facts.md); base effort medium on every tier, high on --high-effort
  review: key = HEAD or sha256(--diff FILE); base effort medium on every tier, high on --high-effort
  security: key = HEAD or sha256(--diff FILE); high tier only; base effort medium, high on --high-effort
  epoch: key = sha256(EVID/epoch.md); after a round-cap block; effort high always; max 2 authorized per EVID
  --high-effort: comma-separated allowlisted tags
  --ui: plan and review only; requires 'Scope: ui' in the packet and uses the UI tier chain
exit: 0 pass (or valid plan), 1 verdict fail, 2 usage/precondition/provenance/tree mismatch, 3 blocked, 4 round cap
EOF
}
die() { printf 'gate.sh: %s\n' "$*" >&2; exit 2; }
sha() { shasum -a 256 "$1" | awk '{print $1}'; }
if [ "${1:-}" = --help ]; then usage; exit 0; fi
[ -n "${EVID:-}" ] && [ -d "$EVID" ] || die "EVID must name an existing directory"
[ $# -ge 2 ] || { usage >&2; exit 2; }
SKILL=${SKILL:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}
. "$SKILL/scripts/ds-skills.sh"
gate=$1; tier=$2; shift 2
key=""
refuse() { [ "$preflight" = 0 ] || die "$*"; ( ds_skills gate --skill-dir "$SKILL" --log-invalid --evid "$EVID" --gate "$gate" --tier "$tier" --key "${key:-}" --ui "${ui:-0}" --high-effort "${high_effort:-}" --effort "${effort:-}" --child-thread "${child:-}" --parent-thread "${parent:-}" --reason "$*" ) >/dev/null 2>&1 || true; die "$*"; }
record=""; child=""; parent=""; ui=0; diff=""; base=""; preflight=0; from_child=0; outside_repo=0; effort=""; high_effort=""
while [ $# -gt 0 ]; do case $1 in
  --record|--child-thread|--parent-thread|--diff|--base)
    [ $# -ge 2 ] && [ -n "$2" ] || die "$1 needs a value"
    case $1 in --record) record=$2 ;; --child-thread) child=$2 ;; --parent-thread) parent=$2 ;; --diff) diff=$2 ;; --base) base=$2 ;; esac
    shift ;;
  --high-effort)
    [ $# -ge 2 ] && [ -n "$2" ] || die "--high-effort needs a value"
    high_effort=${high_effort:+$high_effort,}$2
    shift ;;
  --ui) ui=1 ;;
  --preflight) preflight=1 ;;
  --from-child) from_child=1 ;;
  --outside-repo) outside_repo=1 ;;
  *) die "unknown argument: $1" ;;
esac; shift; done
case $gate in plan|review|security|epoch) ;; *) die "bad gate: $gate" ;; esac
case $tier in low|medium|high) ;; *) die "bad tier: $tier" ;; esac
if [ "$ui" = 1 ] && { [ "$gate" = security ] || [ "$gate" = epoch ]; }; then die "--ui is valid on plan and review only"; fi
if [ "$from_child" = 1 ] && [ "$preflight" = 1 ]; then die "--from-child is not valid with --preflight"; fi
if [ "$from_child" = 1 ] && [ -n "$record" ]; then die "--from-child is not valid with --record"; fi
if [ "$preflight" = 1 ]; then
  [ -z "$record" ] || die "--preflight is not valid with --record"
else
  if [ "$from_child" = 0 ]; then
    [ -n "$record" ] || die "--record is required"
    [ -f "$record" ] || die "missing record file: $record"
    if printf '%s' "$(basename "$record")" | grep -Eq '^(plan|review|security|epoch)-.*\.json$'; then die "--record must not be a gate output file: $(basename "$record")"; fi
  fi
  [ -n "$child" ] || die "--child-thread is required"
  [ -n "$parent" ] || die "--parent-thread is required"
fi
if [ "$tier" = low ] && { [ "$gate" = security ] || [ "$gate" = epoch ]; }; then die "low tier is not valid with $gate"; fi
if [ "$gate" = security ] && [ "$tier" != high ]; then die "security gate requires tier high"; fi
if [ "$gate" = plan ] && [ -n "$diff${base:-}" ]; then die "plan reads EVID/facts.md; no --diff or --base"; fi
if [ "$gate" = epoch ] && [ -n "$diff${base:-}" ]; then die "epoch reads EVID/epoch.md; no --diff or --base"; fi
if [ "$outside_repo" = 1 ]; then
  if [ "$gate" = plan ] || [ "$gate" = epoch ]; then die "--outside-repo is valid on review and security only"; fi
  [ -n "$diff" ] || die "--outside-repo requires --diff"
fi
if [ -n "$high_effort" ]; then
  if ctout=$(ds_skills routing --skill-dir "$SKILL" check-triggers "$gate" "$high_effort" 2>&1); then :; else rc=$?; if [ "$rc" = 127 ]; then die "$ctout"; fi; die "invalid --high-effort tags: $high_effort"; fi
fi
etrig=0; [ -z "$high_effort" ] || etrig=1; cmd=effort; [ "$ui" = 0 ] || cmd=ui-effort
# The verified effort is a precondition: a helper that fails (any exit but 127, handled
# above) or prints no tier is a refusal, never an empty expected effort that the later
# checks compare against an unverified value.
if effout=$(ds_skills routing --skill-dir "$SKILL" "$cmd" "$gate" "$tier" "$etrig" 2>&1); then effort=$effout; else rc=$?; if [ "$rc" = 127 ]; then die "$effout"; fi; refuse "routing $cmd gave no verified effort (exit $rc)"; fi
case $effort in low|medium|high) ;; *) refuse "routing $cmd printed no verified tier effort: ${effort:-<empty>}" ;; esac
repo=0; git rev-parse --git-dir >/dev/null 2>&1 && repo=1 || true
if [ "$repo" = 1 ] && [ -n "$diff" ] && [ "$outside_repo" = 0 ] && { [ "$gate" = review ] || [ "$gate" = security ]; }; then
  refuse "--diff inside a git worktree is disallowed for $gate; omit --diff or pass --outside-repo"
fi
reponame=outside; head=""; base_ref=""; mb=""; dsha=""; repocheck=0
tmpd=$(mktemp -d "${TMPDIR:-/tmp}/gate.XXXXXX"); trap 'rm -rf "$tmpd"' EXIT; want=$tmpd/source
if [ "$gate" = plan ]; then
  [ -s "$EVID/facts.md" ] || die "missing $EVID/facts.md"; key=$(sha "$EVID/facts.md"); cp "$EVID/facts.md" "$want"
elif [ "$gate" = epoch ]; then
  [ -s "$EVID/epoch.md" ] || die "missing $EVID/epoch.md"; key=$(sha "$EVID/epoch.md"); cp "$EVID/epoch.md" "$want"
elif [ -n "$diff" ]; then
  [ -f "$diff" ] || die "missing diff file: $diff"; key=$(sha "$diff"); cp "$diff" "$want"
else
  [ "$repo" = 1 ] || die "not a git worktree"
  key=$(git rev-parse HEAD)
  base_ref=${base:-$(git symbolic-ref -q --short refs/remotes/origin/HEAD || echo origin/main)}
  printf '%s' "$base_ref" | grep -Eq '^origin/[A-Za-z0-9._/-]+$' || refuse "--base must be an origin/<branch> ref: $base_ref"
  mb=$(git merge-base "$base_ref" HEAD) || refuse "no merge-base with $base_ref"
  git diff --no-color "$mb" HEAD > "$want"; [ -s "$want" ] || refuse "empty diff against $base_ref"
  dsha=$(git diff --no-color --full-index "$mb" HEAD | shasum -a 256 | awk '{print $1}')
  git -c core.quotePath=false diff --name-only -z "$mb" HEAD | tr '\0' '\n' > "$tmpd/names"
  if grep -Eiq '(^|/)(opencode\.jsonc?$|\.opencode/|\.claude/|\.agents/|AGENTS\.md$|CLAUDE\.md$)' "$tmpd/names"; then
    [ "$tier" = low ] && refuse "agent config changed: tier must be at least medium"
  fi
  ds_skills gate --skill-dir "$SKILL" binary-check "$mb" || refuse "a text file reads as 'Binary files differ' (.gitattributes -diff/binary); drop the attribute before gating"
fi
if { [ "$gate" = plan ] || [ "$gate" = epoch ]; } && [ "$repo" = 1 ]; then repocheck=1; fi
if { [ "$gate" = review ] || [ "$gate" = security ]; } && [ -z "$diff" ]; then repocheck=1; fi
if [ "$repocheck" = 1 ]; then
  reponame=$(basename "$(git rev-parse --show-toplevel)")
  head=$(git rev-parse HEAD)
  if [ "$gate" = review ] || [ "$gate" = security ]; then head=$key; fi
  [ -z "$(git status --porcelain --untracked-files=all)" ] || refuse "worktree is dirty or has untracked files; a gate must run on a clean tree"
fi
packet=$EVID/packet-$gate.md
[ -s "$packet" ] || refuse "missing $packet"
pkt_reason="packet must bind the key, 'Gate: $gate', 'Tier: $tier', the merge-base, the HEAD and the exact gate source"
[ "$ui" = 1 ] && pkt_reason="$pkt_reason plus 'Scope: ui'"
ds_skills gate --skill-dir "$SKILL" packet-check "$packet" "$gate" "$key" "$want" "$mb" "$tier" "$head" "$ui" "$EVID" "$dsha" || refuse "$pkt_reason"
if ! eff_reason=$(ds_skills gate --skill-dir "$SKILL" effort-check "$EVID" "$packet" "$gate" "$tier" "$key" "$want" "$ui" "$high_effort" 2>&1); then
  refuse "${eff_reason:-packet Effort header check failed}"
fi
[ "$preflight" = 0 ] || exit 0
fsha=""
if [ -f "$EVID/facts.md" ]; then fsha=$(sha "$EVID/facts.md"); fi
rc=0
if [ "$from_child" = 1 ]; then
  gout=$(ds_skills gate --skill-dir "$SKILL" --evid "$EVID" --gate "$gate" --tier "$tier" \
    --from-child --child-thread "$child" --parent-thread "$parent" --ui "$ui" --high-effort "$high_effort" \
    --key "$key" --expected-head "$head" --facts-sha "$fsha" --base-ref "$base_ref" --base-sha "$mb" --source "$want" \
    --diff-sha "$dsha" --repo "$reponame" --skill "$SKILL" --effort "$effort") || rc=$?
else
  gout=$(ds_skills gate --skill-dir "$SKILL" --evid "$EVID" --gate "$gate" --tier "$tier" \
    --record "$record" --child-thread "$child" --parent-thread "$parent" --ui "$ui" --high-effort "$high_effort" \
    --key "$key" --expected-head "$head" --facts-sha "$fsha" --base-ref "$base_ref" --base-sha "$mb" --source "$want" \
    --diff-sha "$dsha" --repo "$reponame" --skill "$SKILL" --effort "$effort") || rc=$?
fi
[ -z "$gout" ] || printf '%s\n' "$gout"
# A helper that exits 0 must also report the verified row it wrote; an empty or
# unrelated answer is a refusal, never a pass.
if [ "$rc" = 0 ]; then case $gout in "$gate $key "*) ;; *) printf 'gate.sh: the gate helper reported success without a verified %s row for %s\n' "$gate" "$key" >&2; rc=2 ;; esac; fi
exit "$rc"
