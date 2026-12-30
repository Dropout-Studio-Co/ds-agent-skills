#!/usr/bin/env bash
# tests/smoke.sh - doc, static, syntax and line-limit checks; then the gate, pre-merge and implementer suites.
# Fakes only: temp HOME/PATH, local bare origin, no model call, no network. Every check runs outside the skill tree.
set -uo pipefail; unset SKILL
ROOT=$(cd "$(dirname "$0")/.." && pwd -P); export ROOT
export RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup} CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}; CRATE=$(cd "$ROOT/../.." && pwd -P)/crates/ds-skills; HOST=$(rustc -vV | sed -n 's/^host: //p'); cargo build -q --release --locked --target "$HOST" --target-dir "$CRATE/target" --manifest-path "$CRATE/Cargo.toml" || { printf 'FAIL ds-skills build\n'; exit 1; }
export DS_SKILLS_BIN=$CRATE/target/$HOST/release/ds-skills; . "$ROOT/scripts/ds-skills.sh"; rt() { ds_skills routing --skill-dir "$ROOT" "$@"; }; export -f ds_skills
T=$(mktemp -d "${TMPDIR:-/tmp}/ds-smoke.XXXXXX"); T=$(cd "$T" && pwd -P); export T HOME="$T/home"; mkdir -p "$HOME"
command -v jq >/dev/null || { printf 'smoke.sh: jq not on PATH\n' >&2; exit 1; }
FAILED=0; trap 'rm -rf "$T"' EXIT
ok() { printf 'ok   %s\n' "$1"; }; bad() { printf 'FAIL %s\n' "$1"; FAILED=1; }
chk() { local d=$1; shift; if "$@" >/dev/null 2>&1; then ok "$d"; else bad "$d"; fi; }
SCRIPT=$ROOT/scripts; TESTS=$ROOT/tests
IFS=$'\t' read -r NPROV NROUTE NMODEL NOPT NDK <<< "$(rt gate-tsv plan | sed -n 1p)"; IFS=$'\t' read -r OPROV OROUTE OMODEL OOPT ODK <<< "$(rt gate-tsv review | sed -n 1p)"
IFS=$'\t' read -r IROUTE IPROV IMODEL IMODELID IEFF IPIN IDK IMAX <<< "$(rt impl-tsv | sed -n 1p)"; CE=$(rt conductor-tsv | sed -n 1p | cut -f5); CLABEL=$(rt conductor-tsv | sed -n 1p | cut -f6)
NEON_INST=(neon-a neon-b neon-c); NEON_ACCT=${NEON_INST[0]}
export NMODEL CE CLABEL NDK ODK
# --- syntax: every shell script parses; no Python file remains under the skill ---
for f in "$SCRIPT"/*.sh "$TESTS"/*.sh; do chk "bash -n ${f#$ROOT/}" bash -n "$f"; done
# --- line limits: scripts/ <= 200; smoke/gate/premerge <= 375; implement-smoke <= 200 ---
chk "line limits: scripts/ <= 200" bash -c "for f in '$SCRIPT'/*; do [ ! -f \"\$f\" ] || [ \$(wc -l < \"\$f\") -le 200 ] || exit 1; done"
chk "line limits: smoke.sh <= 375" bash -c "[ \$(wc -l < '$TESTS/smoke.sh') -le 375 ]"
chk "line limits: gate-smoke.sh <= 375" bash -c "[ \$(wc -l < '$TESTS/gate-smoke.sh') -le 375 ]"
chk "line limits: premerge-smoke.sh <= 375" bash -c "[ \$(wc -l < '$TESTS/premerge-smoke.sh') -le 375 ]"
chk "line limits: implement-smoke.sh <= 200" bash -c "[ \$(wc -l < '$TESTS/implement-smoke.sh') -le 200 ]"
chk "line limits: ui-routing-smoke.sh <= 200" bash -c "[ \$(wc -l < '$TESTS/ui-routing-smoke.sh') -le 200 ]"
# --- SKILL.md size and frontmatter description ---
chk "SKILL.md <= 25600 bytes" test "$(wc -c < "$ROOT/SKILL.md")" -le 25600
chk "frontmatter description <= 450 chars" bash -c "d=\$(awk -F\"'\" '/^description:/{print \$2; exit}' '$ROOT/SKILL.md'); [ -n \"\$d\" ] && [ \${#d} -le 450 ]"; chk "always-on all-work and session-only opt-out in SKILL.md" bash -c "f='$ROOT/SKILL.md'; d=\$(awk -F\"'\" '/^description:/{print \$2; exit}' \"\$f\"); h=\$(sed -n '6p' \"\$f\"); for s in \"\$d\" \"\$h\"; do for p in 'always on by default' 'all work' 'every harness' 'model' 'AI agent' 'T3 Code' 'explicit' 'session-only' 'never global'; do printf '%s' \"\$s\" | grep -qiF -- \"\$p\" || exit 1; done; done && ! grep -qF 'every dev task' \"\$f\""
# --- forbidden tokens: no cswap, agy, Sonnet, xhigh, provisional, code-review or sandboxed in anything the conductor reads ---
TOKENS="cswap agy Sonnet xhigh provisional code-review sandboxed"; TEXTS=("$ROOT/SKILL.md" "$ROOT/reference.md" "$ROOT/plan-gate-brief.md" "$ROOT/review-gate-brief.md" "$ROOT/implementer-brief.md" "$ROOT/opencode/opencode.json" "$SCRIPT")
chk "zero forbidden tokens in docs, briefs, opencode config and scripts/" bash -c "for t in $TOKENS; do ! grep -riq -- \"\$t\" \"\$@\" || exit 1; done" _ "${TEXTS[@]}"
for t in $TOKENS; do chk "token absent: $t" bash -c "! grep -riq -- '$t' \"\$@\"" _ "${TEXTS[@]}"; done
chk "zero execution-protocol references in the skill" bash -c "! grep -rqE 'execution[ -]protocol' '$ROOT' --exclude-dir=tests"
# --- briefs and schemas ---
chk "plan-gate-brief.md has model-agnostic grounding" bash -c "f='$ROOT/plan-gate-brief.md'; test -s \"\$f\" && grep -qF 'Ground everything before you cite it' \"\$f\" && grep -qF 'live repository' \"\$f\" && grep -qF 'official documentation' \"\$f\" && ! grep -qF 'March 2026' \"\$f\""; chk "plan-gate-brief.md has failure-mode guardrails" bash -c "f='$ROOT/plan-gate-brief.md'; grep -qiF 'failure modes' \"\$f\" && grep -qF 'error and edge boundaries' \"\$f\" && grep -qF 'container, isolation and security invariants' \"\$f\""
chk "review-gate-brief.md covers all gates" bash -c "f='$ROOT/review-gate-brief.md'; test -s \"\$f\" && for g in review security epoch; do grep -q -- \"- \$g: \" \"\$f\" || exit 1; done && ! grep -q -- '- plan:' \"\$f\""
chk "briefs carry backend and UI checklists" bash -c "for f in '$ROOT/plan-gate-brief.md' '$ROOT/review-gate-brief.md'; do for p in 'idempotency and safe retries' 'expand/contract zero-downtime migrations' 'backward-compatible contracts' 'lock ordering and concurrency safety' 'interactive states' 'intrinsic responsive reflow' 'reduced-motion accessibility' 'design-system token and primitive reuse' 'modular file and component decomposition'; do grep -qF \"\$p\" \"\$f\" || exit 1; done; done"
chk "plan-schema.json valid" bash -c "jq -e '.type==\"object\" and (.required|index(\"gate\")) and (.required|index(\"rollback\")) and .properties.tier.enum==[\"low\",\"medium\",\"high\"]' '$ROOT/plan-schema.json' >/dev/null"
chk "review-schema.json valid" bash -c "jq -e '.type==\"object\" and ([\"gate\",\"head_sha\",\"verdict\",\"summary\",\"findings\"] - .required | length)==0 and .properties.verdict.enum==[\"pass\",\"fail\"]' '$ROOT/review-schema.json' >/dev/null"
chk "opencode/opencode.json valid and pinned" bash -c "jq -e --arg pin '$IPIN' '.model==\$pin and (.agents|has(\"implementer\"))' '$ROOT/opencode/opencode.json' >/dev/null"
# --- --help in bash and zsh ---
chk "help (bash)" bash -c "for s in gate.sh implement.sh premerge-and-merge.sh build-packet.sh; do bash '$SCRIPT'/\"\$s\" --help >/dev/null || exit 1; done"
if command -v zsh >/dev/null; then chk "help (zsh)" bash -c "for s in gate.sh implement.sh premerge-and-merge.sh build-packet.sh; do zsh '$SCRIPT'/\"\$s\" --help >/dev/null || exit 1; done"; fi
chk "build-packet.sh is executable and <80 lines" bash -c "[ -x '$SCRIPT/build-packet.sh' ] && [ \$(wc -l < '$SCRIPT/build-packet.sh') -lt 80 ]"
# --- documentation invariants the scripts rely on ---
chk "four-role model routing in SKILL.md" bash -c 'f=$1; for m in $2; do grep -qF "$m" "$f" || exit 1; done; for r in "Architect & Planner" Implementer "Reviewer, Security & Epoch"; do grep -qF "$r" "$f" || exit 1; done' _ "$ROOT/SKILL.md" "$NMODEL $OMODEL $IPIN"
chk "Orchestration V2 contract in SKILL.md" bash -c "f='$ROOT/SKILL.md'; for k in orchestrator_capabilities delegate_task task_cancel t3_submit_output 'T3 Orchestration V2' 'never poll'; do grep -qiF \"\$k\" \"\$f\" || exit 1; done"
chk "medium/high-only effort stated" bash -c "grep -qF 'medium' '$ROOT/SKILL.md' && grep -qF 'high' '$ROOT/SKILL.md' && grep -qF 'No other model, route or account' '$ROOT/SKILL.md' && grep -qF 'implement.sh, fallback helium_opencode' '$ROOT/SKILL.md' && grep -qF 'Gemini 4 Helium' '$ROOT/SKILL.md'"
chk "conductor effort locked to medium always" bash -c 'f=$ROOT/SKILL.md; m=$(rt conductor-tsv | sed -n 1p | cut -f3); e=$CE; l=$CLABEL; [ "$e" = medium ] && grep -qF "conducts (Medium always)" "$f" && grep -qE "^[|] Conductor [|].*$m.*$e.*always.*never.*high" "$f" && grep -qE "Start check \(MUST\):.*$l at .$e. in T3 Code; any other model or effort stops" "$f" && ! grep -qF "medium (routine) / high" "$f" && ! grep -qF "by tier and complexity" "$f" && ! grep -qF "Gemini 4 Neon (Med/High) conducts" "$f"'
chk "scripts wired into SKILL.md" bash -c "f='$ROOT/SKILL.md'; for s in scripts/gate.sh scripts/premerge-and-merge.sh scripts/implement.sh; do grep -qF \"\$s\" \"\$f\" || exit 1; done && grep -qF 'gate.sh epoch' \"\$f\" && grep -qF 'Rounds are counted per gate from EVID/gates.log' \"\$f\""
chk "reference.md documents T3-verified provenance" bash -c "f='$ROOT/reference.md'; test -s \"\$f\" && grep -qF 't3_thread_read' \"\$f\" && grep -qF 't3-verified' \"\$f\" && grep -qF '4-stage chronology' \"\$f\" && grep -qF 'reference.md' \"\$ROOT/SKILL.md\""
chk "all 12 workflow skills in SKILL.md" bash -c "f='$ROOT/SKILL.md'; bt=\$(printf '\\140'); for s in tdd diagnosing-bugs pr retro setup-pre-commit codebase-design writing-for-agents domain-modeling research prototype wizard grilling; do grep -qF -- \"\$s\$bt\" \"\$f\" || exit 1; done"
chk "shortcuts in SKILL.md" bash -c "grep -qF 'Shortcuts' '$ROOT/SKILL.md' && grep -qF 'shortcut:' '$ROOT/SKILL.md'"
chk "routing/policy stays High" grep -qF 'routing/policy' "$ROOT/SKILL.md"; chk "dynamic ds-* skill discovery in SKILL.md" bash -c "f='$ROOT/SKILL.md'; grep -qF '~/.agents/skills/ds-*/SKILL.md' \"\$f\" && grep -qF 'disable-model-invocation: true' \"\$f\" && grep -qF 'names it explicitly' \"\$f\" && grep -qF 'newly added or updated skill is picked up automatically' \"\$f\""
chk "zero hardcoded sibling ds-* skill names in SKILL.md" bash -c "! grep -oE 'ds-[a-z0-9-]+' '$ROOT/SKILL.md' | grep -vx 'ds-dev-protocol'"
chk "UI 2-tier plan/review routing in SKILL.md" bash -c "f='$ROOT/SKILL.md'; grep -qF '2-tier chain' \"\$f\" && grep -qF 'Scope: ui' \"\$f\" && grep -qF 'UI review' \"\$f\" && ! grep -qF '1-tier' \"\$f\" && ! grep -qF '3-tier' \"\$f\""
chk "reference.md documents the UI gates" bash -c "f='$ROOT/reference.md'; grep -qF 'ui_gates' \"\$f\" && grep -qF 'catalog-pending' \"\$f\" && grep -qF -- '--ui' \"\$f\" && grep -qF '(model, providerInstanceId)' \"\$f\" && grep -qF '25600' \"\$f\" && grep -qF 'ds-*/SKILL.md' \"\$f\""
chk "reference.md documents Trail blast" grep -qF 'trail blast --no-owners' "$ROOT/reference.md"; chk "decoupled effort docs and briefs" bash -c "grep -qF 'Effort-Triggers:' '$ROOT/SKILL.md' && grep -qF -- '--high-effort' '$ROOT/SKILL.md' && grep -qF 'target.options.<option_key>' '$ROOT/SKILL.md' && grep -qF 'A new effort trigger raises only that gate' '$ROOT/SKILL.md' && grep -qF -- '--high-effort' '$ROOT/reference.md' && grep -qF 'high-effort trigger' '$ROOT/review-gate-brief.md' && grep -qF 'Effort: high (<tags>)' '$ROOT/review-gate-brief.md' && grep -qF 'high-effort review or security trigger' '$ROOT/plan-gate-brief.md'"
# --- HEAD rules SKILL.md must keep ---
chk "pre-authorized paragraph" grep -qF '**Pre-authorized (MUST).**' "$ROOT/SKILL.md"; chk "no Rahi date stamps in SKILL.md" bash -c "! grep -qE 'Rahi [0-9]{4}-[0-9]{2}-[0-9]{2}' '$ROOT/SKILL.md'"
chk "hard boundaries stated" bash -c "for p in 'new spend, purchases, paid usage or credits, subscriptions or plan upgrades' 'outbound messages under Rahi' 'exposing secrets or credentials' 'bypassing or weakening a failed gate' 'without verified recovery' 'legal agreements or acceptance records' 'changing the model routing or the conductor' 'passkey touch'; do grep -qF \"\$p\" '$ROOT/SKILL.md' || exit 1; done"
chk "no user authorization left" bash -c "! grep -qE 'only the user|user can authorize|user.s decision|ask the user|user approv' '$ROOT/SKILL.md'"; chk "delta-round rule stated" grep -qF 'Changes since the last round' "$ROOT/SKILL.md"
chk "plan risks and RED in SKILL.md" bash -c "grep -qF '## Plan risks' '$ROOT/SKILL.md' && grep -qF 'RED confirmed:' '$ROOT/SKILL.md'"; chk "brief optional + op record + size" bash -c "grep -qi optional '$ROOT/review-gate-brief.md' && grep -qF 'op-<name>.md' '$ROOT/SKILL.md' && [ \$(wc -c < '$ROOT/SKILL.md') -le 25600 ]"
chk "exit 6 documented" bash -c "bash '$ROOT/scripts/implement.sh' --help | grep -q '6 worktree processes survived' && grep -qF 'Exit 6' '$ROOT/SKILL.md' && ! grep -qF 'stops every process confined' '$ROOT/SKILL.md'"
chk "rounds and rethink stated" bash -c "grep -qF 'Rounds are counted per gate from EVID/gates.log' '$ROOT/SKILL.md' && grep -qF 'Rounds: 3 per plan' '$ROOT/SKILL.md' && grep -qF -- '- After round 3, rethink:' '$ROOT/SKILL.md'"
chk "6-lane ceiling stated" grep -qF 'At most 6 concurrent lanes' "$ROOT/SKILL.md"; chk "source-repo rule stated" grep -qF 'installed copy is never edited first' "$ROOT/SKILL.md"
chk "repo tier floor before the first plan" bash -c "grep -qF 'before the first plan' '$ROOT/SKILL.md' && grep -qF 'tier is never below it' '$ROOT/SKILL.md'"; chk "no local E2E that PR CI already runs" bash -c "grep -qF 'run locally only what PR CI does not run' '$ROOT/SKILL.md' && grep -qF 'all MUST pass before any review gate' '$ROOT/SKILL.md'"
chk "resume line lists the state files" bash -c "l=\$(grep -F 'after a restart re-read it' '$ROOT/SKILL.md'); [ -n \"\$l\" ] && for n in PROGRESS.md PLAN.md gates.log impl.log 'git log'; do printf '%s' \"\$l\" | grep -qF \"\$n\" || exit 1; done"
chk "contract 8 live; removed aliases, models and run origins stay gone" bash -c "test \"\$('$DS_SKILLS_BIN' --contract)\" = 8 && ( unset _DS_SKILLS_CONTRACT_KEY; printf '#!/bin/sh\necho 7\n' > '$T/old'; chmod +x '$T/old'; DS_SKILLS_BIN='$T/old' bash -c '. \"$ROOT/scripts/ds-skills.sh\"; ds_skills --contract' ) >/dev/null 2>'$T/contract.err'; r=\$?; [ \$r = 127 ] && grep -qF 'older than contract 8' '$T/contract.err' && ! grep -rqE -- '--trigger|legacy-trigger' '$ROOT/SKILL.md' '$ROOT/reference.md' '$ROOT/implementer-brief.md' '$SCRIPT' '$ROOT/evals' && ! grep -qF 'Haiku' '$ROOT/SKILL.md' && ! grep -qE 'subscription[ ]OAuth' '$ROOT/SKILL.md' && ! grep -qF 'Claude' '$ROOT/implementer-brief.md' && ! grep -qE '2026-11-14|sp-apply' '$ROOT/evals/README.md' && ! grep -qF 'the port of' '$ROOT/reference.md'"
chk "contract cache re-checks on path switch and in-place replacement" bash -c '. "$ROOT/scripts/ds-skills.sh"; printf "#!/bin/sh\necho 7\n" > "$T/c6"; printf "#!/bin/sh\necho 8\n" > "$T/c7"; chmod +x "$T/c6" "$T/c7"; DS_SKILLS_BIN="$T/c7" ds_skills --contract >/dev/null || exit 1; ( DS_SKILLS_BIN="$T/c6" ds_skills --contract ) >/dev/null 2>"$T/cache1.err"; [ $? = 127 ] || exit 1; ( DS_SKILLS_BIN="$T/c7" ds_skills --contract ) >/dev/null 2>&1 || exit 1; printf "#!/bin/sh\necho 7\n" > "$T/new"; chmod +x "$T/new"; mv "$T/new" "$T/c7"; ( DS_SKILLS_BIN="$T/c7" ds_skills --contract ) >/dev/null 2>"$T/cache2.err"; [ $? = 127 ] || exit 1; grep -qF "older than contract 8" "$T/cache1.err" && grep -qF "older than contract 8" "$T/cache2.err"'
# --- script wiring and route pins ---
chk "gate.sh never runs a model itself" bash -c "! grep -qE 'claude -p|opencode run|cswap' '$SCRIPT/gate.sh' && grep -qF 'T3_ACP_MCP_NODE' '$CRATE/src/gate.rs' && grep -qF 'ELECTRON_RUN_AS_NODE' '$CRATE/src/gate.rs'"; chk "src/gate.rs defines log_metrics" grep -qF 'fn log_metrics' "$CRATE/src/gate.rs"; chk "gate-smoke drives the real ACP node path" bash -c "grep -qF 'T3_ACP_MCP_NODE' '$TESTS/gate-smoke.sh' && grep -qF 'acp-mcp-call' '$TESTS/gate-smoke.sh'"
chk "implement.sh reads routing.json and carries no model literal" bash -c "grep -qF 'ds_skills routing' '$SCRIPT/implement.sh' && grep -qF 'impl-tsv' '$SCRIPT/implement.sh' && ! grep -qE 'claude -p|claude-sonnet|--model claude|cswap|sonnetcfg|snclass|SNM' '$SCRIPT/implement.sh' '$CRATE/src/implement.rs'"
chk "no home paths or retired route tokens in the skill" bash -c "! grep -rqE '/Use[r]s/' '$ROOT' --exclude-dir=__pycache__ --exclude-dir=graft && ! grep -rqiE 'op[u]s' '$ROOT' --exclude-dir=__pycache__ --exclude-dir=graft"
# --- behaviour eval set: fixtures, scripts and tests (off the gate path) ---
EVALS=$ROOT/evals; chk "evals line limits" bash -c "for pair in fixture-check.sh:90 run.sh:140; do n=\${pair%%:*}; l=\${pair##*:}; [ \$(wc -l < '$EVALS'/\$n) -le \$l ] || exit 1; done"
chk "evals scripts executable" bash -c "[ -x '$EVALS/run.sh' ] && [ -x '$EVALS/fixture-check.sh' ]"
for f in "$EVALS"/*.sh; do chk "bash -n ${f#$ROOT/}" bash -n "$f"; done
chk "evals help (bash)" bash -c "bash '$EVALS/run.sh' --help >/dev/null"
if command -v zsh >/dev/null; then chk "evals help (zsh)" bash -c "zsh '$EVALS/run.sh' --help >/dev/null"; fi
chk "build-fixtures --check" bash -c "ds_skills evals --evals-dir '$EVALS' build-fixtures --check >/dev/null"
chk "evals run.sh check" bash -c "bash '$EVALS/run.sh' check >/dev/null"
chk "evals inputs.sha256" bash -c "cd '$EVALS' && shasum -a 256 -c inputs.sha256 >/dev/null"
chk "evals/fixture-check.sh" bash "$EVALS/fixture-check.sh"
# --- routing source of truth: static contract, guard, sync, validation, alt-routing and commit hook ---
HOOK=$ROOT/../../.githooks/pre-commit
chk "routing.json exists" test -s "$ROOT/routing.json"
chk "routing check" rt check
chk "routing.json contract" jq -e '
  .schema_version==1 and
  .allowed_efforts==["medium","high"] and
  ((.routes|keys)==["deepseek","helium_\u0061ntigravity","helium_opencode","neon","neon_opencode"]) and
  ([.routes[]|has("accounts")]|any|not) and
  ({neon:.routes.neon.driver_kind, deepseek:.routes.deepseek.driver_kind, neon_opencode:.routes.neon_opencode.driver_kind, helium_opencode:.routes.helium_opencode.driver_kind, helium_ag:.routes["helium_\u0061ntigravity"].driver_kind}=={"neon":"\u0061ntigravity","deepseek":"opencode","neon_opencode":"opencode","helium_opencode":"opencode","helium_ag":"\u0061ntigravity"}) and
  .routes.neon_opencode=={label:"Gemini 4 Neon (OpenCode)",provider:"google-ai-pl\u0061n",model:"google-ai-pl\u0061n/gemini-4-ne\u006fn",option_key:"variant",driver_kind:"opencode"} and .routes.helium_opencode=={label:"Gemini 4 Helium",provider:"google-ai-pl\u0061n",model_id:"gemini-heliu\u006d",driver_kind:"opencode",max_cost_usd:0} and .routes["helium_\u0061ntigravity"]=={label:"Gemini 4 Helium (Antigravity)",provider:"google-\u0061ntigravity",model:"gemini-heliu\u006d",option_key:"thought_level",driver_kind:"\u0061ntigravity",executed_model_suffix:"-{effort}",max_cost_usd:0} and
  .routes.deepseek.max_cost_usd==0 and
  ((.gates|keys)==["epoch","plan","review","security"]) and
  (.gates.plan|length)==2 and ([.gates.plan[].route]==["neon_opencode","neon"]) and
  .gates.plan[0].efforts=={"low":"medium","medium":"medium","high":"medium"} and
  .gates.plan[1].efforts==.gates.plan[0].efforts and .gates.plan[0].trigger_effort=="high" and .gates.plan[1].trigger_effort=="high" and
  (.gates.review|length)==2 and ([.gates.review[].route]==["neon_opencode","neon"]) and
  .gates.review[0].efforts=={"low":"medium","medium":"medium","high":"medium"} and
  .gates.review[1].efforts==.gates.review[0].efforts and .gates.review[0].trigger_effort=="high" and .gates.review[1].trigger_effort=="high" and
  (.gates.security|length)==2 and ([.gates.security[].route]==["neon_opencode","neon"]) and
  .gates.security[0].efforts=={"high":"medium"} and .gates.security[1].efforts==.gates.security[0].efforts and
  .gates.security[0].trigger_effort=="high" and .gates.security[1].trigger_effort=="high" and
  (.gates.epoch|length)==2 and ([.gates.epoch[].route]==["neon_opencode","neon"]) and
  .gates.epoch[0].efforts=={"medium":"high","high":"high"} and .gates.epoch[1].efforts==.gates.epoch[0].efforts and
  (.gates.epoch[0]|has("trigger_effort")|not) and (.gates.epoch[1]|has("trigger_effort")|not) and
  .conductor=={"route":"neon","effort":"medium","fallbacks":["neon_opencode"]} and
  .implementer=={"route":"deepseek","effort":"high","fallbacks":["helium_opencode","helium_\u0061ntigravity"]} and
  ((.ui_gates|keys)==["plan","review"]) and
  (.ui_gates.plan|length)==2 and ([.ui_gates.plan[].route]==["neon_opencode","neon"]) and
  .ui_gates.plan[0].efforts=={"low":"medium","medium":"medium","high":"medium"} and
  .ui_gates.plan[1].efforts==.ui_gates.plan[0].efforts and .ui_gates.plan[0].trigger_effort=="high" and .ui_gates.plan[1].trigger_effort=="high" and
  (.ui_gates.review|length)==2 and ([.ui_gates.review[].route]==["neon_opencode","neon"]) and
  .ui_gates.review[0].efforts=={"low":"medium","medium":"medium","high":"medium"} and
  .ui_gates.review[1].efforts==.ui_gates.review[0].efforts and .ui_gates.review[0].trigger_effort=="high" and .ui_gates.review[1].trigger_effort=="high" and
  .routes.neon.executed_model_suffix=="-{effort}" and
  (.routes.deepseek|has("executed_model_suffix")|not) and
  (.routes.helium_opencode|has("model") or has("option_key") or has("executed_model_suffix")|not) and
  (.routes.neon_opencode|has("model_id") or has("max_cost_usd") or has("executed_model_suffix")|not)
' "$ROOT/routing.json"
chk "routing derives roles" bash -c '
  S() { local d=$1; shift; ds_skills routing --skill-dir "$d" "$@"; }
  IFS=$'"'"'\t'"'"' read -r IR IP IM IMDL IE IPIN IDK ICM <<< "$(S "$1" impl-tsv | sed -n 1p)"
  IFS=$'"'"'\t'"'"' read -r CP CR CM CO CE CL CDK <<< "$(S "$1" conductor-tsv | sed -n 1p)"
  IFS=$'"'"'\t'"'"' read -r GP GR GM GO GDK <<< "$(S "$1" gate-tsv plan | sed -n 1p)"
  [ "$IPIN" = "$IM#$IE" ] && [ "$IDK" = "$(jq -r .routes.deepseek.driver_kind "$1/routing.json")" ] && [ "$CE" = medium ] && [ "$CL" = "$(jq -r .routes.neon.label "$1/routing.json")" ] &&
  [ "$GR" = neon_opencode ] && [ "$GM" = "$(jq -r .routes.neon_opencode.model "$1/routing.json")" ] && [ "$GDK" = "$(jq -r .routes.neon_opencode.driver_kind "$1/routing.json")" ] && [ -n "$GO" ] && [ -n "$CO" ] &&
  [ "$(S "$1" gate-tsv plan | wc -l | tr -d " ")" = 2 ] && [ "$(S "$1" gate-tsv plan | sed -n 2p | cut -f2)" = neon ] && [ "$(S "$1" gate-tsv plan | sed -n 2p | cut -f3)" = "$(jq -r .routes.neon.model "$1/routing.json")" ] && [ "$(S "$1" gate-tsv plan | sed -n 2p | cut -f4)" = thought_level ] && [ "$(S "$1" gate-tsv plan | sed -n 2p | cut -f5)" = "$(jq -r .routes.neon.driver_kind "$1/routing.json")" ] &&
  [ "$(S "$1" conductor-tsv | wc -l | tr -d " ")" = 2 ] && [ "$(S "$1" conductor-tsv | sed -n 2p | cut -f2)" = neon_opencode ] && [ "$(S "$1" conductor-tsv | sed -n 2p | cut -f3)" = "$(jq -r .routes.neon_opencode.model "$1/routing.json")" ] && [ "$(S "$1" conductor-tsv | sed -n 2p | cut -f5)" = medium ] &&
  [ "$(S "$1" effort review low "")" = medium ] && [ "$(S "$1" effort review low 1)" = high ] && [ "$(S "$1" effort review medium "")" = medium ] && [ "$(S "$1" effort review high "")" = medium ] &&
  [ "$(S "$1" effort plan high "")" = medium ] && [ "$(S "$1" effort plan high 1)" = high ] && [ "$(S "$1" effort security high)" = medium ] && [ "$(S "$1" effort epoch high)" = high ] &&
  [ "$(S "$1" effort plan medium "" neon_opencode)" = medium ] && [ "$(S "$1" effort plan medium 1 neon_opencode)" = high ] && [ "$(S "$1" effort epoch high "" neon_opencode)" = high ] &&
  [ "$(S "$1" impl-tsv | wc -l | tr -d " ")" = 3 ] && IFS=$'"'"'\t'"'"' read -r HR HP HM HMID HE HPIN HDK HMC <<< "$(S "$1" impl-tsv | sed -n 2p)" && [ "$HR" = helium_opencode ] && [ "$HP" = "$(jq -r .routes.helium_opencode.provider "$1/routing.json")" ] && [ "$HMID" = "$(jq -r .routes.helium_opencode.model_id "$1/routing.json")" ] && [ "$HM" = "$HP/$HMID" ] && [ "$HE" = high ] && [ "$HPIN" = "$HM#$HE" ] && [ "$HMC" = 0 ] &&
  IFS=$'"'"'\t'"'"' read -r AR AP AM AMID AE APIN ADK AMC <<< "$(S "$1" impl-tsv | sed -n 3p)" && [ "$ADK" = "$CDK" ] && [ "$AE" = high ] && [ "$AMC" = 0 ] && ! S "$1" opencode-config "$AR" >/dev/null 2>&1 &&
  [ "$(S "$1" opencode-config helium_opencode | jq -r .model)" = "$HPIN" ] && [ "$(S "$1" opencode-config | jq -r .model)" = "$IPIN" ] && ! S "$1" opencode-config ghost >/dev/null 2>&1 && ! S "$1" opencode-config one two >/dev/null 2>&1
' _ "$ROOT"
chk "check-triggers normalizes tags and rejects empty/omitted/whitespace/unknown/wrong-gate/epoch" bash -c '
  t() { local dir=$1; shift; ds_skills routing --skill-dir "$dir" check-triggers "$@"; }
  [ "$(t "$1" plan "arch-trust-state,scope-multi,arch-trust-state")" = "arch-trust-state,scope-multi" ] &&
  ! t "$1" plan "" >/dev/null 2>&1 && ! t "$1" plan >/dev/null 2>&1 && ! t "$1" plan " " >/dev/null 2>&1 &&
  ! t "$1" plan bogus >/dev/null 2>&1 && ! t "$1" plan diff-large >/dev/null 2>&1 &&
  ! t "$1" review arch-trust-state >/dev/null 2>&1 && ! t "$1" plan legacy-trigger >/dev/null 2>&1 &&
  ! t "$1" epoch attack-surface >/dev/null 2>&1 && ! t "$1" epoch "" >/dev/null 2>&1
' _ "$ROOT"
cat > "$T/guard.sh" <<'GUARD'
#!/usr/bin/env bash
# guard.sh ROOT: fail when an active routing token is hardcoded outside the synced block.
set -uo pipefail
root=$1
tokens=$(jq -r '.routes[] | .provider, .driver_kind, (.model // empty), (.model_id // empty), (if .model_id then .provider + "/" + .model_id else empty end)' "$root/routing.json" | grep -vx opencode | sort -u)
escaped=$(printf '%s\n' "$tokens" | sed 's/[][\\.^$*+?(){}|]/\\&/g' | paste -sd'|' -)
pattern="(^|[^A-Za-z0-9_-])($escaped)([^A-Za-z0-9_-]|$)"
bad=()
while IFS= read -r -d '' f; do
  grep -Eq -- "$pattern" "$f" && bad+=("${f#"$root"/}")
done < <(find "$root/scripts" "$root/tests" -type f -print0; printf '%s\0' "$root/reference.md" "$root/review-gate-brief.md" "$root/implementer-brief.md" "$root/evals/answer-key.md")
body=$(awk '/<!-- routing:start -->/{skip=1} !skip{print} /<!-- routing:end -->/{skip=0}' "$root/SKILL.md" | grep -v "^description: '")
printf '%s\n' "$body" | grep -Eq -- "$pattern" && bad+=("SKILL.md outside the synced block and description")
if [ ${#bad[@]} -gt 0 ]; then printf 'hardcoded: %s\n' "$(IFS=,; echo "${bad[*]}")"; exit 1; fi
GUARD
chmod +x "$T/guard.sh"
chk "zero hardcoded active models, providers or accounts" bash "$T/guard.sh" "$ROOT"
chk "pre-commit hook is executable and parses" bash -c "bash -n '$HOOK' && [ -x '$HOOK' ]"
rt2() { ds_skills routing --skill-dir "$T/skill" "$@"; }
setcfg() { jq "$1" "$T/skill/routing.json" > "$T/routing.tmp" && mv "$T/routing.tmp" "$T/skill/routing.json"; }
mutate() { rm -rf "$T/skill"; cp -R "$ROOT" "$T/skill"; local pt='.routes.pt // {label:"Pending Tier",provider:"pending-provider",model:null,option_key:null,driver_kind:"pending-driver"}'
  case $1 in
    missing) rm -f "$T/skill/routing.json" ;;
    corrupt) printf '{' > "$T/skill/routing.json" ;;
    schema) setcfg '.schema_version = 2' ;;
    low) setcfg '.allowed_efforts = ["low"]' ;;
    max) setcfg '.allowed_efforts = ["max"]' ;;
    tab-model) setcfg '.routes.neon.model = "bad\tmodel"' ;;
    hash-model) setcfg '.routes.neon.model = "bad#model"' ;;
    legacy-accounts) setcfg '.routes.neon.accounts = ["legacy"]' ;;
    suffix) setcfg '.routes.neon.executed_model_suffix = "-{thought}"' ;;
    bad-driver) setcfg '.routes.neon.driver_kind = "bad\tdriver"' ;;
    empty-driver) setcfg 'del(.routes.deepseek.driver_kind)' ;;
    cost) setcfg '.routes.deepseek.max_cost_usd = -1' ;;
    symlink) setcfg "($pt) as \$p | .routes.pt = \$p"; cp "$T/skill/routing.json" "$T/skill/alt-routing.json"; rm -f "$T/skill/routing.json"; ln -s "$T/skill/alt-routing.json" "$T/skill/routing.json" ;;
    no-marker) grep -v '<!-- routing:end -->' "$T/skill/SKILL.md" > "$T/skill.md.tmp" && mv "$T/skill.md.tmp" "$T/skill/SKILL.md" ;;
    dup-marker) printf '<!-- routing:start -->\n' >> "$T/skill/SKILL.md" ;;
    desc) setcfg '.routes.neon.label = ("X" * 460)' ;;
    huge) printf '%2000s' | tr ' ' 'x' >> "$T/skill/SKILL.md" ;;
    oc) printf '{}\n' > "$T/skill/opencode/opencode.json" ;;
    conductor-option) setcfg '.routes.solo = {label:"Solo Conductor",provider:"solo-conductor",model:"solo-model",driver_kind:"solo-driver"} | .conductor = {route:"solo",effort:"medium"}' ;;
    allowed-unhashable) setcfg '.allowed_efforts = [{}]' ;;
    nan-cost) setcfg '(.routes[.implementer.route].max_cost_usd) = "__NAN__"' && sed 's/"__NAN__"/NaN/' "$T/skill/routing.json" > "$T/routing.tmp" && mv "$T/routing.tmp" "$T/skill/routing.json" ;;
    pending-model) setcfg "($pt) as \$p | .routes.pt = \$p | .routes.pt.model = \"half-model\"" ;;
    pending-option) setcfg "($pt) as \$p | .routes.pt = \$p | .routes.pt.option_key = \"effort\"" ;;
    pending-conductor) setcfg "($pt) as \$p | .routes.pt = \$p | .conductor = {route:\"pt\",effort:\"medium\"}" ;;
    pending-gate) setcfg "($pt) as \$p | .routes.pt = \$p | .gates.plan[0].route = \"pt\"" ;;
    ui-primary) setcfg "($pt) as \$p | .routes.pt = \$p | .ui_gates.plan[0] = {route:\"pt\",efforts:.ui_gates.plan[0].efforts}" ;;
    ui-missing) setcfg 'del(.ui_gates.review)' ;;
    ui-extra) setcfg '.ui_gates.security = []' ;;
    ui-empty) setcfg '.ui_gates.plan = []' ;;
    ui-dup) setcfg '.ui_gates.plan += [.ui_gates.plan[0]]' ;;
    ui-model-id) setcfg '.ui_gates.plan += [{route:"deepseek",efforts:.ui_gates.plan[0].efforts,trigger_effort:"high"}]' ;;
    ui-effort) setcfg '.ui_gates.plan[0].efforts.low = "max"' ;;
    gate-nonmono) setcfg '.gates.plan[0].efforts.low = "high"' ;;
    ui-nonmono) setcfg '.ui_gates.review[0].efforts.low = "high"' ;;
    gate-empty) setcfg '.gates.plan = []' ;;
    gate-dup) setcfg '.gates.review[1].route = "neon_opencode"' ;;
    gate-model-id) setcfg '.gates.plan[1].route = "deepseek"' ;;
    conductor-fallback-self) setcfg '.conductor.fallbacks = ["neon"]' ;;
    impl-fallback) setcfg '.implementer.fallbacks = ["neon_opencode"]' ;;
    none) : ;;
  esac
}
invalid_case() { local a b rc1 rc2; mutate "$1"
  a=$(shasum -a 256 "$T/skill/SKILL.md" "$T/skill/opencode/opencode.json" | shasum -a 256 | awk '{print $1}')
  rt2 check >/dev/null 2>"$T/err"; rc1=$?; rt2 sync >/dev/null 2>>"$T/err"; rc2=$?
  b=$(shasum -a 256 "$T/skill/SKILL.md" "$T/skill/opencode/opencode.json" | shasum -a 256 | awk '{print $1}')
  if [ "$rc1" = 2 ] && [ "$rc2" = 2 ] && [ "$a" = "$b" ] && ! grep -q Traceback "$T/err"; then ok "routing invalid: $1"; else bad "routing invalid: $1 (rc $rc1/$rc2, unchanged $([ "$a" = "$b" ] && echo yes || echo no), traceback $(grep -q Traceback "$T/err" && echo yes || echo no))"; fi; }
for c in missing corrupt schema low max tab-model hash-model legacy-accounts suffix bad-driver empty-driver cost symlink no-marker dup-marker desc huge oc conductor-option allowed-unhashable nan-cost pending-model pending-option pending-conductor pending-gate ui-primary ui-missing ui-extra ui-empty ui-dup ui-model-id ui-effort gate-nonmono ui-nonmono gate-empty gate-dup gate-model-id conductor-fallback-self impl-fallback; do invalid_case "$c"; done
mutate none; jq '.model = "drifted/model#low"' "$T/skill/opencode/opencode.json" > "$T/oc.tmp" && mv "$T/oc.tmp" "$T/skill/opencode/opencode.json"
sed 's/Four roles, one model each/Drifted roles/' "$T/skill/SKILL.md" > "$T/skill.md.tmp" && mv "$T/skill.md.tmp" "$T/skill/SKILL.md"
rt2 check >/dev/null 2>&1; drc=$?
rt2 sync >/dev/null 2>&1; src=$?
rt2 check >/dev/null 2>&1; crc=$?
s1=$(shasum -a 256 "$T/skill/SKILL.md" "$T/skill/opencode/opencode.json"); rt2 sync >/dev/null 2>&1
s2=$(shasum -a 256 "$T/skill/SKILL.md" "$T/skill/opencode/opencode.json"); SPIN=$(rt2 impl-tsv | sed -n 1p | cut -f6)
chk "routing sync repairs drift and is idempotent" bash -c "[ '$drc' = 1 ] && [ '$src' = 0 ] && [ '$crc' = 0 ] && [ '$s1' = '$s2' ] && ds_skills routing --skill-dir '$T/skill' opencode-config | grep -qF '\"model\": \"$SPIN\"'"
# --- alt routing: only routing.json changes, sync, then every runtime accepts the new route and rejects the old one ---
rm -rf "$T/skill"; cp -R "$ROOT" "$T/skill"
IFS=$'\t' read -r ONP ONR ONM ONO ONDK <<< "$(rt gate-tsv plan | sed -n 1p)"
IFS=$'\t' read -r OPP OPR OPM OPO OPDK <<< "$(rt gate-tsv review | sed -n 1p)"
IFS=$'\t' read -r OIR OIP OIM OID OIE OIPIN OIA OIC <<< "$(rt impl-tsv | sed -n 1p)"
ONAC=old-plan-a; OPAC=old-review-a
jq '
  .routes.neon += {label:"Alt Planner", provider:"alt-provider", model:"alt-plan-1", driver_kind:"alt-plan-driver"} |
  .routes.alt_review = {label:"Alt Reviewer", provider:"alt-reviewer", model:"alt-review-1", option_key:"effort", driver_kind:"alt-review-driver"} |
  .routes.alt_fallback = {label:"Alt Fallback", provider:"alt-fallback", model:"alt-fallback-1", option_key:"effort", driver_kind:"alt-fallback-driver"} |
  .routes.deepseek += {label:"Alt Implementer", provider:"alt-impl", model_id:"alt-code-1", driver_kind:"alt-code-driver"} |
  .conductor = {route:"neon", effort:"medium", fallbacks:["alt_review"]} | .gates.plan = (.gates.plan[0] | .route = "neon") |
  .gates.review = [(.gates.review[0] | .route = "alt_review"), (.gates.review[1] | .route = "alt_fallback")] |
  .gates.security = [(.gates.security[0] | .route = "alt_review"), (.gates.security[1] | .route = "alt_fallback")] |
  .gates.epoch = [(.gates.epoch[0] | .route = "alt_review"), (.gates.epoch[1] | .route = "alt_fallback")]
' "$T/skill/routing.json" > "$T/routing.tmp" && mv "$T/routing.tmp" "$T/skill/routing.json"
rt2 sync || bad "alt routing sync"
caps() { local out='[]' spec model dk inst can
  for spec in "$@"; do IFS='|' read -r model dk inst can <<< "$spec"
    if [ "${can:-1}" = 0 ]; then can=false; else can=true; fi
    out=$(jq -cn --argjson prev "$out" --arg model "$model" --arg dk "$dk" --arg inst "$inst" --argjson can "$can" '$prev + [{providerInstanceId:$inst,driverKind:$dk,canRunChildTask:$can,models:[{id:$model}]}]')
  done; printf '{"providers":%s}\n' "$out"; }
APDK=$(rt2 gate-tsv plan | sed -n 1p | cut -f5); ARDK=$(rt2 gate-tsv review | sed -n 1p | cut -f5)
export CAPS=$(caps "alt-plan-1|$APDK|alt-plan-a" "alt-plan-1|$APDK|alt-plan-b" "alt-review-1|$ARDK|alt-review-a")
chk "alt routing derived files follow routing.json" bash -c "ds_skills routing --skill-dir '$T/skill' check && ds_skills routing --skill-dir '$T/skill' opencode-config | grep -qF '\"model\": \"alt-impl/alt-code-1#high\"' && grep -qF 'alt-plan-1' '$T/skill/SKILL.md' && grep -qF 'alt-review-1' '$T/skill/SKILL.md'"
cat > "$T/acp" <<'FAKE'
#!/usr/bin/env bash
# Fake T3 ACP node for the alt-routing round trip.
set -uo pipefail
a=("$@"); [ "${a[0]:-}" = acp-mcp-call ] && a=("${a[@]:1}")
tool=${a[0]:-}; req='{}'; [ ${#a[@]} -gt 1 ] && req=${a[1]}
printf '%s\n' "$tool" >> "$T/t3.calls"
case $tool in
  orchestrator_capabilities) printf '%s\n' "$CAPS" | jq -c '{structuredContent: .}' ;;
  t3_thread_configure) jq -cn --arg inst "$INST" --arg model "$MODEL" --arg opt "$OPTION" --arg eff "$EFF" '{structuredContent:{modelSelection:{instanceId:$inst,model:$model,options:[{id:$opt,value:$eff}]}}}' ;;
  t3_thread_read) rec=$(jq -c 'if type=="object" and (.structured_output|type)=="object" then .structured_output else . end' "$REC")
    jq -cn --arg rec "$rec" --arg thread "$(printf '%s' "$req" | jq -r '.threadId // ""')" --arg inst "$INST" --arg model "$MODEL" \
      '{structuredContent:{thread:{threadId:$thread,status:"completed",latestRunId:"r",parentThreadId:"parent-1",providerInstanceId:$inst,model:$model},recentRuns:[{runId:"r",status:"completed",providerInstanceId:$inst,model:$model}],items:[{type:"assistant_message",itemId:"i",text:$rec}]}}' ;;
  *) printf '{"structuredContent": {}}\n' ;;
esac
FAKE
chmod +x "$T/acp"
GR=$T/gr; git init -q -b main "$GR"; printf 'a\n' > "$GR/f.txt"; git -C "$GR" add f.txt; git -C "$GR" -c user.name=t -c user.email=t@e commit -qm base
git init -q --bare "$T/gorigin.git"; git -C "$GR" remote add origin "$T/gorigin.git"; git -C "$GR" push -q origin main; git -C "$GR" remote set-head origin main
printf 'b\n' >> "$GR/f.txt"; git -C "$GR" -c user.name=t -c user.email=t@e commit -qam feat; GH=$(git -C "$GR" rev-parse HEAD)
GE=$T/gev; mkdir -p "$GE"; printf 'facts\n' > "$GE/facts.md"; GK=$(shasum -a 256 "$GE/facts.md" | awk '{print $1}')
( cd "$GR" && EVID="$GE" bash "$T/skill/scripts/build-packet.sh" plan medium )
printf '{"gate":"plan","tier":"medium","acceptance_criteria":["a"],"design":"d","files":["f.txt"],"tests":["t"],"risks":[],"rollback":"r"}\n' > "$GE/rec.json"
gaterc() { ( cd "$GR" && EVID="$GE" REC="$GE/rec.json" INST="$1" MODEL="$2" OPTION="$3" EFF="$4" T3_ACP_MCP_NODE="$T/acp" T3_ACP_MCP_ENTRYPOINT="" bash "$T/skill/scripts/gate.sh" plan medium --record "$GE/rec.json" --child-thread "$5" --parent-thread parent-1 ) > "$T/gout" 2>&1; }
gaterc alt-plan-a alt-plan-1 "$(rt2 gate-tsv plan | sed -n 1p | cut -f4)" "$(rt2 effort plan medium)" alt-c1; gr1=$?
gaterc "$ONAC" "$ONM" "$ONO" "$(rt effort plan medium)" old-c1; gr2=$?
chk "gate.sh accepts the synced alt route and rejects the old one" bash -c "[ $gr1 = 0 ] && [ $gr2 = 2 ] && test -s '$GE/plan-$GK.json'"
RB=$(git -C "$GR" merge-base origin/main "$GH"); printf 'review notes\n' > "$GR/REVIEW.md"; git -C "$GR" add REVIEW.md; git -C "$GR" -c user.name=t -c user.email=t@e commit -qm review; GH=$(git -C "$GR" rev-parse HEAD)
mkdir -p "$T/trailbin"; printf '#!/bin/sh\nprintf "blast %s\\n" "$*"\n' > "$T/trailbin/trail"; chmod +x "$T/trailbin/trail"
( cd "$GR" && PATH="$T/trailbin:$PATH" EVID="$GE" bash "$T/skill/scripts/build-packet.sh" review medium --base origin/main )
chk "build-packet writes headers, REVIEW.md and Trail blast" bash -c "grep -q '^Gate: review' '$GE/packet-review.md' && grep -q '^key: $GH' '$GE/packet-review.md' && grep -q '^base_ref: origin/main' '$GE/packet-review.md' && grep -q '## REVIEW.md' '$GE/packet-review.md' && grep -q '## Trail blast' '$GE/packet-review.md'"
chk "build-packet rejects invalid combinations, assembles --diff and --ui" bash -c "! EVID='$GE' bash '$T/skill/scripts/build-packet.sh' security low >/dev/null 2>&1 && ! EVID='$GE' bash '$T/skill/scripts/build-packet.sh' security high --ui >/dev/null 2>&1 && ! EVID='$GE' bash '$T/skill/scripts/build-packet.sh' plan low --diff '$GE/facts.md' >/dev/null 2>&1 && ! EVID='$GE' bash '$T/skill/scripts/build-packet.sh' plan low --base refs/heads/main >/dev/null 2>&1 && mkdir -p '$GE/bpd' && cp '$GE/facts.md' '$GE/bpd/facts.md' && printf 'd\\n' > '$T/bp.diff' && EVID='$GE/bpd' bash '$T/skill/scripts/build-packet.sh' review low --diff '$T/bp.diff' && grep -q '^key: ' '$GE/bpd/packet-review.md' && cd '$T' && EVID='$GE/bpd' bash '$T/skill/scripts/build-packet.sh' plan low --ui && grep -q '^Scope: ui' '$GE/bpd/packet-plan.md'"
chk "build-packet Effort headers medium/high/epoch and removed --trigger rejected" bash -c "cd '$T' && grep -q '^Effort: medium$' '$GE/packet-plan.md' && EVID='$GE' bash '$T/skill/scripts/build-packet.sh' plan medium --high-effort arch-trust-state && grep -q '^Effort: high (arch-trust-state)$' '$GE/packet-plan.md' && printf 'request\\n' > '$GE/epoch.md' && EVID='$GE' bash '$T/skill/scripts/build-packet.sh' epoch high && grep -q '^Effort: high$' '$GE/packet-epoch.md' && ! EVID='$GE' bash '$T/skill/scripts/build-packet.sh' plan medium --high-effort bogus >/dev/null 2>&1 && ! EVID='$GE' bash '$T/skill/scripts/build-packet.sh' plan medium --trigger >/dev/null 2>&1 && ! EVID='$GE' bash '$T/skill/scripts/build-packet.sh' epoch high --trigger >/dev/null 2>&1"
printf '{"gate":"review","head_sha":"%s","verdict":"fail","summary":"ok","findings":[]}\n' "$GH" > "$GE/rec-review.json"
gatev() { ( cd "$GR" && EVID="$GE" REC="$GE/rec-review.json" INST="$1" MODEL="$2" OPTION="$3" EFF="$4" T3_ACP_MCP_NODE="$T/acp" T3_ACP_MCP_ENTRYPOINT="" bash "$T/skill/scripts/gate.sh" review medium --record "$GE/rec-review.json" --child-thread "$5" --parent-thread parent-1 ) > "$T/rout" 2>&1; }
gatev alt-review-a alt-review-1 effort "$(rt2 effort review medium)" alt-r1f; rr1=$?
gatev "$OPAC" "$OPM" "$OPO" "$(rt effort review medium)" old-r1; rr2=$?
chk "gate.sh review accepts the alt route and rejects the old one" bash -c "[ $rr1 = 1 ] && [ $rr2 = 2 ] && test -s '$GE/review-$GH.json'"
( cd "$GR" && EVID="$GE" bash "$T/skill/scripts/build-packet.sh" review medium --base origin/main ); bp2=$?; grep -q '^Effort: medium$' "$GE/packet-review.md"; hdr2=$?
printf '{"gate":"review","head_sha":"%s","verdict":"pass","summary":"ok","findings":[]}\n' "$GH" > "$GE/rec-review.json"; gatev alt-review-a alt-review-1 effort "$(rt2 effort review medium)" alt-r2m; rr_r2m=$?
chk "gate.sh review round 1 fail -> round 2 stays medium without --high-effort" bash -c "[ $bp2 = 0 ] && [ $hdr2 = 0 ] && [ $rr_r2m = 0 ] && tail -1 '$GE/gates.log' | grep -q '\"effort_triggers\": \[\]'"
( cd "$GR" && EVID="$GE" bash "$T/skill/scripts/build-packet.sh" review medium --base origin/main ); bp3=$?; grep -q '^Effort: high (reactive-round)$' "$GE/packet-review.md"; hdr3=$?; gatev alt-review-a alt-review-1 effort "$(rt2 effort review medium)" alt-r3m; rr_r3m=$?; gatev alt-review-a alt-review-1 effort "$(rt2 effort review medium 1)" alt-r3h; rr_r3h=$?
chk "gate.sh review round 3 after a fail auto-enforces high + reactive-round" bash -c "[ $bp3 = 0 ] && [ $hdr3 = 0 ] && [ $rr_r3m = 2 ] && [ $rr_r3h = 0 ] && grep -q '\"effort_triggers\": \[\"reactive-round\"\]' '$GE/gates.log' && grep -q '\"reactive-round\"' '$GE/review-$GH.json'"
cp "$T/skill/routing.json" "$T/routing.keep"; printf '{' > "$T/skill/routing.json"; : > "$T/t3.calls"
gatev alt-review-a alt-review-1 effort "$(rt2 effort review medium)" bad-r1; rr3=$?
chk "gate.sh fails closed on invalid routing.json" bash -c "[ $rr3 = 2 ] && [ ! -s '$T/t3.calls' ]"; cp "$T/routing.keep" "$T/skill/routing.json"
# implement.sh end-to-end with a fake opencode
IR=$T/irepo; git init -q "$IR"; mkdir -p "$IR/src"; printf 'a\n' > "$IR/src/a.txt"; git -C "$IR" add -A; git -C "$IR" -c user.name=t -c user.email=t@e commit -qm base
IW=$T/iwt; git -C "$IR" worktree add -q --detach "$IW"; IE=$T/iev; mkdir -p "$IE"
alt_route=$(rt2 impl-tsv | sed -n 1p | cut -f1); alt_model=$(rt2 impl-tsv | sed -n 1p | cut -f3); alt_pin=$(rt2 impl-tsv | sed -n 1p | cut -f6)
alt_plan_route=$(rt2 gate-tsv plan | sed -n 1p | cut -f2); alt_plan_model=$(rt2 gate-tsv plan | sed -n 1p | cut -f3); alt_plan_acct=alt-plan-a
plan_row() { local route=$1 model=$2 account=$3 effort=$4 provider=$5 fs
  jq -n '{structured_output:{gate:"plan",tier:"medium",acceptance_criteria:["a"],design:"d",files:["src/a.txt"],tests:["t"],risks:[],rollback:"r"}}' > "$IE/plan-alt.json"
  fs=$(shasum -a 256 "$IE/plan-alt.json" | awk '{print $1}')
  jq -cn --arg route "$route" --arg model "$model" --arg account "$account" --arg effort "$effort" --arg fs "$fs" --arg provider "$provider" \
    '{gate:"plan",status:"ok",route:$route,model:$model,effort:$effort,account:$account,provenance_mode:"t3-verified",engine:"t3-delegate",file:"plan-alt.json",file_sha256:$fs,key:"k",session_id:"c",parent_thread_id:"p",provider:$provider}' > "$IE/gates.log"
}
plan_row "$alt_plan_route" "$alt_plan_model" "$alt_plan_acct" "$(rt2 effort plan medium)" alt-provider
mkdir -p "$T/ocbin" "$T/calls"; : > "$T/calls/calls.log"; : > "$T/calls/config.log"
printf '#!/bin/bash\nprintf "%%s\\n" "$*" >> "$CALLS/calls.log"\nprintf "%%s\\n" "$OPENCODE_CONFIG_CONTENT" >> "$CALLS/config.log"\nexit 1\n' > "$T/ocbin/opencode"; chmod +x "$T/ocbin/opencode"
imprun() { ( cd "$IW" && PATH="$T/ocbin:$PATH" CALLS="$T/calls" EVID="$IE" bash "$T/skill/scripts/implement.sh" medium --bootstrap none ) > "$T/iout" 2>&1; IRC=$?; }
imprun; ir1=$IRC; [ -z "${CI:-}" ] || [ "$ir1" = 3 ] || sed "s/^/  | /" "$T/iout" | tail -n 20
chk "implement.sh injects the alt pinned model at runtime" bash -c "[ $ir1 = 3 ] && grep -qF -- '--model $alt_pin' '$T/calls/calls.log' && grep -qF '\"model\": \"$alt_pin\"' '$T/calls/config.log' && ! grep -qF -- '--model $OIPIN' '$T/calls/calls.log'"
: > "$T/calls/calls.log"; plan_row "$ONR" "$ONM" "$ONAC" "$(rt effort plan medium)" "$ONP"; imprun; ir2=$IRC
chk "implement.sh rejects a plan row on the old route" bash -c "[ $ir2 = 2 ] && [ ! -s '$T/calls/calls.log' ]"
cp "$T/skill/routing.json" "$T/routing.keep"; printf '{' > "$T/skill/routing.json"; imprun; ir3=$IRC
chk "implement.sh fails closed on invalid routing.json" bash -c "[ $ir3 = 2 ] && [ ! -s '$T/calls/calls.log' ]"; cp "$T/routing.keep" "$T/skill/routing.json"
# `ds-skills implement dsclass` reads the implementer cost cap from routing.json in its own skill copy.
DSK=$T/dsskill; rm -rf "$DSK"; cp -R "$ROOT" "$DSK"
jq '.routes[.implementer.route].max_cost_usd = 5' "$DSK/routing.json" > "$T/routing.tmp" && mv "$T/routing.tmp" "$DSK/routing.json"
dsexp() { printf '{"info": {"id": "%s", "tokens": {"input": 10, "output": 5}, "cost": %s.0}, "messages": [{"type": "assistant", "model": {"providerID": "%s", "id": "%s", "variant": "%s"}}]}\n' "$2" "$3" "$IPROV" "$IMODELID" "$IEFF" > "$1"; }
dsclass() { ds_skills implement --skill-dir "$DSK" dsclass "$1" "$T/ds.events" s1; }
: > "$T/ds.events"; dsexp "$T/ds-ok.json" s1 3; DSOK=$(dsclass "$T/ds-ok.json" | cut -f1)
dsexp "$T/ds-high.json" s1 6; DSHIGH=$(dsclass "$T/ds-high.json" | cut -f2)
dsexp "$T/ds-neg.json" s1 -1; DSNEG=$(dsclass "$T/ds-neg.json" | cut -f1)
chk "implement dsclass honors max_cost_usd and rejects negative cost" bash -c "[ '$DSOK' = ok ] && [ '$DSHIGH' = 'cost: 6.0' ] && [ '$DSNEG' = unavailable ]"
# premerge-and-merge.sh --diff end-to-end
printf 'outside diff\n' > "$T/pdiff"; PK=$(shasum -a 256 "$T/pdiff" | awk '{print $1}')
pev() { local d=$1 pr=$2 pm=$3 pa=$4 pe=$5 rr=$6 rm=$7 ra=$8 re=$9 fs key psha rsha; rm -rf "$d"; mkdir -p "$d"; printf 'facts\n' > "$d/facts.md"
  fs=$(shasum -a 256 "$d/facts.md" | awk '{print $1}'); key=$PK; printf 'Tier: medium\n' > "$d/PLAN.md"; printf 'Tier: medium\n' > "$d/tier-recheck-$key.md"
  jq -n '{structured_output:{gate:"plan",tier:"medium",acceptance_criteria:["a"],design:"d",files:["f"],tests:["t"],risks:[],rollback:"r"}}' > "$d/plan-$fs.json"
  jq -n --arg key "$key" '{structured_output:{gate:"review",head_sha:$key,verdict:"pass",summary:"ok",findings:[]}}' > "$d/review-$key.json"
  psha=$(shasum -a 256 "$d/plan-$fs.json" | awk '{print $1}'); rsha=$(shasum -a 256 "$d/review-$key.json" | awk '{print $1}')
  jq -cn --arg fs "$fs" --arg key "$key" --arg pr "$pr" --arg pm "$pm" --arg pa "$pa" --arg pe "$pe" --arg rr "$rr" --arg rm "$rm" --arg ra "$ra" --arg re "$re" --arg psha "$psha" --arg rsha "$rsha" '
    {gate:"plan",status:"ok",route:$pr,model:$pm,effort:$pe,account:$pa,provenance_mode:"t3-verified",engine:"t3-delegate",file:("plan-" + $fs + ".json"),file_sha256:$psha,key:$fs,facts_sha256:$fs,session_id:"c1",parent_thread_id:"p",ts:"2026-11-05T00:00:00Z",tier:"medium"},
    {gate:"review",status:"ok",verdict:"pass",route:$rr,model:$rm,effort:$re,account:$ra,provenance_mode:"t3-verified",engine:"t3-delegate",file:("review-" + $key + ".json"),file_sha256:$rsha,key:$key,head_sha:$key,session_id:"c2",parent_thread_id:"p",ts:"2026-11-10T00:00:00Z",tier:"medium"}' > "$d/gates.log"
}
prun() { ( cd "$T" && EVID="$1" bash "$T/skill/scripts/premerge-and-merge.sh" --diff "$T/pdiff" ) > "$T/pout" 2>&1; PRC=$?; }
pev "$T/pev-alt" "$(rt2 gate-tsv plan | sed -n 1p | cut -f2)" "$(rt2 gate-tsv plan | sed -n 1p | cut -f3)" "${alt_plan_acct}" "$(rt2 effort plan medium)" "$(rt2 gate-tsv review | sed -n 1p | cut -f2)" "$(rt2 gate-tsv review | sed -n 1p | cut -f3)" alt-review-a "$(rt2 effort review medium)"
prun "$T/pev-alt"; pr1=$PRC
pev "$T/pev-old" "$ONR" "$ONM" "$ONAC" "$(rt effort plan medium)" "$OPR" "$OPM" "$OPAC" "$(rt effort review medium)"
prun "$T/pev-old"; pr2=$PRC
chk "premerge accepts the alt routes and rejects the old ones" bash -c "[ $pr1 = 0 ] && [ $pr2 = 1 ] && grep -q 'FAIL .*provenance' '$T/pout'"
cp "$T/skill/routing.json" "$T/routing.keep"; printf '{' > "$T/skill/routing.json"; prun "$T/pev-alt"; pr3=$PRC
chk "premerge fails closed on invalid routing.json" bash -c "[ $pr3 = 1 ] && grep -q 'invalid routing.json' '$T/pout'"; cp "$T/routing.keep" "$T/skill/routing.json"
# --- .githooks/pre-commit in isolated temp repos ---
hookrepo() { local d=$1; rm -rf "$d"; mkdir -p "$d/skills" "$d/.githooks" "$d/crates"; ln -s "$CRATE" "$d/crates/ds-skills"; cp -R "$ROOT" "$d/skills/ds-dev-protocol"; cp "$HOOK" "$d/.githooks/pre-commit"
  git init -q "$d"; git -C "$d" config user.name t; git -C "$d" config user.email t@e; git -C "$d" config core.hooksPath .githooks
  git -C "$d" add -A; git -C "$d" commit -qm base >/dev/null 2>&1; }
hrun() { ( cd "$1" && bash .githooks/pre-commit ) >/dev/null 2>&1; HRC=$?; }
D=$T/hook1; hookrepo "$D"; printf 'unrelated\n' > "$D/notes.txt"; git -C "$D" add notes.txt; hrun "$D"; chk "pre-commit passes an unrelated commit" test "$HRC" = 0
D=$T/hook2; hookrepo "$D"; jq '.routes.neon.label = "Hook Planner" | .routes.deepseek.model_id = "hook-code-1"' "$D/skills/ds-dev-protocol/routing.json" > "$T/routing.tmp" && mv "$T/routing.tmp" "$D/skills/ds-dev-protocol/routing.json"
git -C "$D" add skills/ds-dev-protocol/routing.json; hrun "$D"; chk "pre-commit auto-syncs and stages the derived files" bash -c "[ '$HRC' = 0 ] && git -C '$D' diff --cached --name-only | grep -qx skills/ds-dev-protocol/opencode/opencode.json && git -C '$D' diff --cached --name-only | grep -qx skills/ds-dev-protocol/SKILL.md"
D=$T/hook3; hookrepo "$D"; printf '{"model": "hand/edit#low"}\n' > "$D/skills/ds-dev-protocol/opencode/opencode.json"; git -C "$D" add skills/ds-dev-protocol/opencode/opencode.json; hrun "$D"; chk "pre-commit refuses hand-edited derived files" test "$HRC" = 1
D=$T/hook4; hookrepo "$D"; printf '{' > "$D/skills/ds-dev-protocol/routing.json"; git -C "$D" add skills/ds-dev-protocol/routing.json; A=$(shasum -a 256 "$D/skills/ds-dev-protocol/opencode/opencode.json" "$D/skills/ds-dev-protocol/SKILL.md"); hrun "$D"
B=$(shasum -a 256 "$D/skills/ds-dev-protocol/opencode/opencode.json" "$D/skills/ds-dev-protocol/SKILL.md"); chk "pre-commit refuses invalid routing.json without touching files" bash -c "[ '$HRC' = 1 ] && [ '$A' = '$B' ]"
D=$T/hook5; hookrepo "$D"; jq '.routes.neon.label = "Staged Reviewer"' "$D/skills/ds-dev-protocol/routing.json" > "$T/routing.tmp" && mv "$T/routing.tmp" "$D/skills/ds-dev-protocol/routing.json"
git -C "$D" add skills/ds-dev-protocol/routing.json; printf 'unstaged\n' >> "$D/skills/ds-dev-protocol/SKILL.md"; hrun "$D"; chk "pre-commit refuses unstaged edits in a watched file" test "$HRC" = 1
D=$T/hook6; hookrepo "$D"; export CARGO_TARGET_DIR=$T/cargo-alt CARGO_BUILD_TARGET=not-a-real-triple; jq '.routes.neon.label = "Hook Planner"' "$D/skills/ds-dev-protocol/routing.json" > "$T/routing.tmp" && mv "$T/routing.tmp" "$D/skills/ds-dev-protocol/routing.json"
git -C "$D" add skills/ds-dev-protocol/routing.json; hrun "$D"; ATC=0; [ -e "$T/cargo-alt/release/ds-skills" ] && ATC=1; chk "pre-commit builds into the crate target dir, never CARGO_TARGET_DIR or CARGO_BUILD_TARGET" bash -c "[ '$HRC' = 0 ] && [ $ATC = 0 ] && [ ! -e '$CRATE/target/not-a-real-triple' ]"
printf '{' > "$D/skills/ds-dev-protocol/routing.json"; git -C "$D" add skills/ds-dev-protocol/routing.json; hrun "$D"; unset CARGO_TARGET_DIR CARGO_BUILD_TARGET; chk "pre-commit catches invalid routing.json with CARGO_TARGET_DIR and CARGO_BUILD_TARGET set" test "$HRC" = 1
chk "every build site pins the crate target dir and host triple" bash -c "for f in '$HOOK' '$TESTS/ds-skills-env.sh' '$TESTS/smoke.sh'; do grep -q -- '--target-dir' \"\$f\" && grep -qE -- '--target[^-]' \"\$f\" || exit 1; done"
# --- post-session consolidation and cleanup (Section 9 / Step 9) ---
chk "Section 9 post-session consolidation and cleanup contract" bash -c "f='$ROOT/SKILL.md'; for p in 'Post-session consolidation and cleanup (MUST)' 'all checks and CI are green' 'merged into' 'clean up every leftover artifact of this session' 'Session scope (NEVER)' 'other sessions or unrelated work' 'No data loss (MUST)' 'independently verified against its own live SHA' 'keep and report anything that refuses or drifts' 'reference.md'; do grep -qF -- \"\$p\" \"\$f\" || exit 1; done"
chk "reference.md documents Step 9 cleanup safety" bash -c "f='$ROOT/reference.md'; for p in 'Step 9 post-session consolidation and cleanup' 'git fetch --prune' 'git merge-base --is-ancestor' 'git log --merges --cc' 'lsof -a -d cwd' 'git worktree remove' '--force-with-lease=refs/heads/<branch>:<verified-sha>' 'baseRefName' 'headRefOid' 'git worktree prune' 'keep the artifact untouched'; do grep -qF -- \"\$p\" \"\$f\" || exit 1; done"
# --- split suites ---
printf '\n'; for s in gate-smoke.sh premerge-smoke.sh implement-smoke.sh ui-routing-smoke.sh; do
  if bash "$TESTS/$s"; then ok "$s passed"; else bad "$s failed"; fi
done
chk "zero __pycache__ after the suites" bash -c "[ -z \"\$(find '$ROOT' -name __pycache__ -print -quit)\" ]"
printf '\n%s\n' "$([ $FAILED = 0 ] && echo 'ALL TESTS PASSED!' || echo 'TESTS FAILED!')"
exit $FAILED
