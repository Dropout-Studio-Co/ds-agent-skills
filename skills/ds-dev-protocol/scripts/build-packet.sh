#!/usr/bin/env bash
# build-packet.sh - thin wrapper around `ds-skills gate build-packet` (no model, no network).
set -euo pipefail
if [ "${1:-}" = --help ]; then cat <<'EOF'
usage: EVID=<dir> build-packet.sh <plan|review|security|epoch> <low|medium|high> [--high-effort <tags>] [--ui] [--base REF] [--diff FILE] [--delta | --delta-from SHA]
  plan/epoch: body EVID/facts.md or EVID/epoch.md
  review/security: git diff against origin/<base> (default origin/HEAD or origin/main), or --diff FILE
  delta: bind delta_from prior findings and delta diff to the full merge-base..HEAD packet
  writes EVID/packet-<gate>.md; gate.sh binds its key, Gate:, Tier:, Effort:, merge-base, HEAD and exact source
EOF
exit 0; fi
die() { printf 'build-packet: %s\n' "$*" >&2; exit 2; }
[ -n "${EVID:-}" ] && [ -d "$EVID" ] || die "EVID must name an existing directory"
[ $# -ge 2 ] || die "usage: EVID=<dir> build-packet.sh <gate> <tier> [options]"
SKILL=${SKILL:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}; . "$SKILL/scripts/ds-skills.sh"
if out=$(ds_skills gate --skill-dir "$SKILL" build-packet --evid "$EVID" "$@" 2>&1); then rc=0; else rc=$?; fi
if [ "$rc" = 127 ]; then die "$out"; fi
[ -z "$out" ] || printf '%s\n' "$out" >&2
exit "$rc"
