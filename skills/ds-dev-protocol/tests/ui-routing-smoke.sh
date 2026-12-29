#!/usr/bin/env bash
set -uo pipefail; unset SKILL; ROOT=$(cd "$(dirname "$0")/.." && pwd -P); GATE=$ROOT/scripts/gate.sh
. "$(dirname "$0")/ds-skills-env.sh"; rt() { ds_skills routing --skill-dir "$ROOT" "$@"; }
T=$(mktemp -d "${TMPDIR:-/tmp}/ui-smoke.XXXXXX"); T=$(cd "$T" && pwd -P); FAILED=0; command -v jq >/dev/null || { printf 'ui-routing-smoke.sh: jq not on PATH\n' >&2; exit 1; }
export T HOME="$T/home" XDG_STATE_HOME="$T/state" PATH="$T/bin:$PATH"; mkdir -p "$HOME" "$XDG_STATE_HOME" "$T/bin"; trap 'rm -rf "$T"' EXIT
ok() { printf 'ok   ui: %s\n' "$1"; }; bad() { printf 'FAIL ui: %s\n' "$1"; FAILED=1; [ -z "${CI:-}" ] || [ ! -f "$T/out" ] || sed 's/^/  | /' "$T/out" | tail -n 20; }
chk() { local d=$1; shift; if "$@" >/dev/null 2>&1; then ok "$d"; else bad "$d"; fi; }
IFS=$'\t' read -r P1PROV P1ROUTE P1MODEL P1OPT P1DK <<< "$(rt ui-gate-tsv plan | sed -n 1p)"
IFS=$'\t' read -r R1PROV R1ROUTE R1MODEL R1OPT R1DK <<< "$(rt ui-gate-tsv review | sed -n 1p)"
P1_ALL=(neon-a neon-b); R1_ALL=("${P1_ALL[@]}"); IFS=$'\t' read -r P2PROV P2ROUTE P2MODEL P2OPT P2DK <<< "$(rt ui-gate-tsv plan | sed -n 2p)"; chk "exactly two active plan UI tiers" test "$(rt ui-gate-tsv plan | wc -l | tr -d ' ')" = 2
IFS=$'\t' read -r IPROV IROUTE IMODEL IMODELID IEFF IPIN IACCT IMAX <<< "$(rt impl-tsv | sed -n 1p)"
caps() { local out='[]' spec model dk inst can
  for spec in "$@"; do IFS='|' read -r model dk inst can <<< "$spec"
    if [ -n "$can" ] && [ "$can" = 0 ]; then can=false; else can=true; fi
    out=$(jq -cn --argjson prev "$out" --arg model "$model" --arg dk "$dk" --arg inst "$inst" --argjson can "$can" '$prev + [{providerInstanceId:$inst,driverKind:$dk,canRunChildTask:$can,models:[{id:$model}]}]')
  done; printf '{"providers":%s}\n' "$out"; }
export CAPS=$(caps "$P1MODEL|$P1DK|${P1_ALL[0]}" "$P1MODEL|$P1DK|${P1_ALL[1]}" "$R1MODEL|$R1DK|${R1_ALL[0]}" "$R1MODEL|$R1DK|${R1_ALL[1]}")
cat > "$T/bin/acp" <<'FAKE'
#!/usr/bin/env bash
set -uo pipefail
a=("$@"); [ "${a[0]:-}" = acp-mcp-call ] && a=("${a[@]:1}")
tool=${a[0]:-}; req='{}'; [ ${#a[@]} -gt 1 ] && req=${a[1]}
printf '%s\n' "$tool" >> "$T/t3.calls"
record() { [ -n "${REC:-}" ] || { printf 'null'; return; }; jq -c 'if type=="object" and (.structured_output|type)=="object" then .structured_output else . end' "$REC"; }
emit() { jq -cn --argjson content "$1" '{structuredContent:$content,isError:false}'; }
case $tool in
  orchestrator_capabilities) printf '%s\n' "${FAKE_CAPS:-${CAPS:-}}" | jq -c '{structuredContent: .}' ;;
  t3_thread_configure) emit "$(jq -cn --arg inst "${INST:-}" --arg model "${MODEL:-}" --arg opt "${OPTION:-}" --arg eff "${EFF:-}" '{modelSelection:{instanceId:$inst,model:$model,options:[{id:$opt,value:$eff}]}}')" ;;
  t3_thread_read)
    rec=$(record)
    th=$(jq -cn --arg thread "$(printf '%s' "$req" | jq -r '.threadId // "c"')" --arg status "${STATUS:-completed}" --arg inst "${INST:-}" --arg model "${MODEL:-}" --arg parent "${PARENT:-p1}" '{threadId:$thread,status:$status,latestRunId:"run-1",parentThreadId:$parent,providerInstanceId:$inst,model:$model}')
    [ -z "${ERR:-}" ] || th=$(printf '%s' "$th" | jq -c --argjson err "$ERR" '. + $err')
    run=$(jq -cn --arg inst "${RUN_INST:-${INST:-}}" --arg model "${RUN_MODEL:-${MODEL:-}}" '{runId:"run-1",status:"completed",providerInstanceId:$inst,model:$model}')
    [ -z "${EXECUTED:-}" ] || run=$(printf '%s' "$run" | jq -c --arg x "$EXECUTED" '.executedModel=$x')
    items='[]'; [ "$rec" = null ] || items=$(jq -cn --arg rec "$rec" '[{type:"assistant_message",itemId:"i",text:$rec}]')
    emit "$(jq -cn --argjson thread "$th" --argjson run "$run" --argjson items "$items" '{thread:$thread,recentRuns:[$run],items:$items}')" ;;
  *) emit '{}' ;;
esac
FAKE
chmod +x "$T/bin/acp"; export T3_ACP_MCP_NODE="$T/bin/acp" T3_ACP_MCP_ENTRYPOINT=""
unset GIT_CONFIG_GLOBAL GIT_CONFIG_SYSTEM; export GIT_CONFIG_NOSYSTEM=1
git config --global user.email smoke@example.com; git config --global user.name Smoke; git config --global init.defaultBranch main
R=$T/repo; git init -q --bare "$T/origin.git"; git init -q "$R"; printf 'a\n' > "$R/f.txt"; git -C "$R" add f.txt; git -C "$R" commit -qm base
git -C "$R" remote add origin "$T/origin.git"; git -C "$R" push -q origin main; git -C "$R" remote set-head origin main
printf 'feat\n' > "$R/g.txt"; git -C "$R" add g.txt; git -C "$R" commit -qm feat
H=$(git -C "$R" rev-parse HEAD); B=$(git -C "$R" merge-base origin/main "$H"); N=1
setc() { export MODEL=$1 INST=$2 OPTION=$3 EFF=$4; }
fresh() { rm -f "$XDG_STATE_HOME/ds-skills/quota-cooldowns.json"; : > "$T/t3.calls"; export REC=""; unset ERR EXECUTED RUN_INST RUN_MODEL STATUS PARENT FAKE_CAPS; }
mk_ev() { E=$T/$1; rm -rf "$E"; mkdir -p "$E"; fresh; }
pkt() { local g=$1 key=$2 base=${3:-}; { printf 'Gate: %s\nkey: %s\nhead: %s\nTier: low\nTier: medium\nTier: high\nScope: ui\n' "$g" "$key" "$H"
  [ -z "$base" ] || printf 'base: %s\n' "$base"; if [ "$g" = plan ]; then cat "$E/facts.md"; else git -C "$R" diff --no-color "$base" HEAD; fi; } > "$E/packet-$g.md"; }
rec_plan() { printf '{"gate":"plan","tier":"%s","acceptance_criteria":["a"],"design":"d","files":["f"],"tests":["t"],"risks":[],"rollback":"r"}\n' "$1" > "$E/rec.json"; export REC=$E/rec.json; }
rec_review() { printf '{"gate":"%s","head_sha":"%s","verdict":"pass","summary":"ok","findings":[]}\n' "$1" "$2" > "$E/rec.json"; export REC=$E/rec.json; }
run() { ( cd "$R" && EVID="$E" bash "$GATE" "$@" >"$T/out" 2>&1 ); RC=$?; }
gcase() { local n=$1 want=$2 g=$3 tier=$4 model=$5 inst=$6 opt=$7 eff=$8 trig=${9:-}; local extra=(); [ -z "$trig" ] || extra=(--high-effort "$trig"); setc "$model" "$inst" "$opt" "$eff"
  run "$g" "$tier" --ui ${extra[@]+"${extra[@]}"} --record "$E/rec.json" --child-thread "c$N" --parent-thread p1; N=$((N + 1))
  if [ "$want" = 0 ]; then chk "$n" bash -c "[ $RC = 0 ] && tail -1 '$E/gates.log' | grep -q '\"ui\": true'"; else chk "$n" bash -c "[ $RC = $want ] && tail -1 '$E/gates.log' | grep -qE 'child (model|effort|account)|observed|expected'"; fi; }
factev() { mk_ev "$1"; printf 'facts\n' > "$E/facts.md"; K=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); pkt plan "$K"; }
rvev() { mk_ev "$1"; pkt review "$H" "$B"; }
factev u-plan-low; rec_plan low; gcase "ui plan low accepts Neon medium" 0 plan low "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan low '' "$P1ROUTE")"
fresh; rec_plan low; gcase "ui plan low rejects Neon low" 2 plan low "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" low
factev u-plan-med; rec_plan medium; gcase "ui plan medium accepts Neon medium" 0 plan medium "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"
fresh; rec_plan medium; gcase "ui plan medium --high-effort accepts Neon high" 0 plan medium "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium 1 "$P1ROUTE")" scope-multi
fresh; rec_plan medium; gcase "ui plan medium --high-effort rejects Neon medium" 2 plan medium "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")" scope-multi
factev u-plan-high; rec_plan high; gcase "ui plan high accepts Neon medium" 0 plan high "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan high '' "$P1ROUTE")"
fresh; rec_plan high; gcase "ui plan high rejects Neon high without --high-effort" 2 plan high "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" high
for t in low medium high; do rvev "u-rv-$t"; rec_review review "$H"; gcase "ui review $t accepts Neon $(rt ui-effort review "$t" '' "$R1ROUTE")" 0 review "$t" "$R1MODEL" "${R1_ALL[0]}" "$R1OPT" "$(rt ui-effort review "$t" '' "$R1ROUTE")"; done
for spec in low:high medium:high high:high; do rvev "u-rvx-${spec%%:*}"; rec_review review "$H"; gcase "ui review ${spec%%:*} rejects Neon ${spec##*:}" 2 review "${spec%%:*}" "$R1MODEL" "${R1_ALL[0]}" "$R1OPT" "${spec##*:}"; done
seedrow() { local p=$E/gates.log spec gate verdict i=0
  [ -f "$p" ] || : > "$p"
  for spec in "$@"; do gate=${spec%%:*}; verdict=${spec##*:}
    jq -cn --arg gate "$gate" --arg verdict "$verdict" --arg sid "seed-$i-$spec" '{gate:$gate,status:"ok",verdict:$verdict,session_id:$sid,parent_thread_id:"p"}' >> "$p"
    i=$((i+1)); done; }
rvev u-rv-react; rec_review review "$H"; seedrow plan:pass review:fail review:pass; setc "$R1MODEL" "${R1_ALL[0]}" "$R1OPT" high; run review medium --ui --record "$E/rec.json" --child-thread rr --parent-thread p1
chk "ui review round 3 after a fail auto-enforces high + reactive-round" bash -c "[ $RC = 0 ] && tail -1 '$E/gates.log' | grep -q '\"effort\": \"high\"' && tail -1 '$E/gates.log' | grep -q 'reactive-round'"
fresh; run security high --ui; chk "security rejects --ui with zero T3 calls" bash -c "[ $RC = 2 ] && [ ! -s '$T/t3.calls' ]"
fresh; run epoch high --ui; chk "epoch rejects --ui with zero T3 calls" bash -c "[ $RC = 2 ] && [ ! -s '$T/t3.calls' ]"
mk_ev u-noscope; printf 'facts\n' > "$E/facts.md"; K=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
{ printf 'Gate: plan\nkey: %s\nhead: %s\nTier: medium\n' "$K" "$H"; cat "$E/facts.md"; } > "$E/packet-plan.md"; rec_plan medium
setc "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread ns --parent-thread p1; chk "packet without Scope: ui exits 2 with zero T3 calls" bash -c "[ $RC = 2 ] && [ ! -s '$T/t3.calls' ]"
factev u-down; rec_plan medium; setc gemini-4-pro "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread d1 --parent-thread p1; chk "ui silent model downgrade exits 2" test "$RC" = 2
fresh; setc "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; export EXECUTED=gemini-4-pro; run plan medium --ui --record "$E/rec.json" --child-thread d2 --parent-thread p1; chk "ui recentRuns downgrade exits 2" test "$RC" = 2
rvev u-cyber; rec_review review "$H"; setc "$R1MODEL" "${R1_ALL[0]}" "$R1OPT" high; export ERR='{"stop_reason": "refusal"}'; run review medium --ui --record "$E/rec.json" --child-thread cy --parent-thread p1
chk "ui safety refusal exit3 blocked" bash -c "[ $RC = 3 ] && tail -1 '$E/gates.log' | grep -q '\"reason\": \"safety refusal\"' && ! ls '$E'/review-*.json 2>/dev/null"
factev u-cyber-plan; rec_plan medium; setc "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; export ERR='{"stop_reason": "refusal"}'; run plan medium --ui --record "$E/rec.json" --child-thread cyp --parent-thread p1
chk "ui plan safety refusal exit3 blocked" bash -c "[ $RC = 3 ] && tail -1 '$E/gates.log' | grep -q '\"reason\": \"safety refusal\"' && ! ls '$E'/plan-*.json 2>/dev/null"
factev u-anti; rec_plan low; export FAKE_CAPS=$(caps "$P1MODEL|other-driver|ui-other-a"); setc "$P1MODEL" ui-other-a "$P1OPT" "$(rt ui-effort plan low '' "$P1ROUTE")"; run plan low --ui --record "$E/rec.json" --child-thread ant --parent-thread p1; chk "ui plan rejects Neon on another driver_kind" bash -c "[ $RC = 2 ] && grep -q 'not a live' '$E/gates.log'"
fresh; rec_plan low; setc "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan low '' "$P1ROUTE")"; export FAKE_CAPS=$(caps "$P1MODEL|$P1DK|${P1_ALL[0]}|0"); run plan low --ui --record "$E/rec.json" --child-thread dis --parent-thread p1; chk "ui plan rejects a disabled instance" bash -c "[ $RC = 2 ] && grep -q 'not a live' '$E/gates.log'"
factev u-fo; rec_plan medium; export ERR='{"error":"usage_limit"}'
setc "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread f1 --parent-thread p1; f1=$RC; cp "$T/out" "$T/f1"
setc "$P1MODEL" "${P1_ALL[1]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread f2 --parent-thread p1; f2=$RC
chk "primary-tier failover Neon instance -> blocked" bash -c "[ $f1 = 2 ] && [ $f2 = 3 ] && grep -q '${P1_ALL[1]}' '$T/f1' && tail -1 '$E/gates.log' | grep -q '\"status\": \"blocked\"' && tail -1 '$E/gates.log' | grep -q 'quota exhausted on every live instance'"
factev u-zero; rec_plan medium; export ERR='{"error":"usage_limit"}'; export FAKE_CAPS=$(caps "other-model|other-driver|other-a")
setc "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread z0 --parent-thread p1
chk "zero live instances for the primary UI tier block exit 3" bash -c "[ $RC = 3 ] && tail -1 '$E/gates.log' | grep -q '\"status\": \"blocked\"' && ! grep -q 'other-a' '$T/out'"
factev u-2pre; rec_plan medium; export FAKE_CAPS=$(caps "$P1MODEL|$P1DK|${P1_ALL[0]}" "$P1MODEL|$P1DK|${P1_ALL[1]}" "$P2MODEL|$P2DK|oc-a"); setc "$P2MODEL" oc-a "$P2OPT" "$(rt ui-effort plan medium '' "$P2ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread p2pre --parent-thread p1
chk "premature neon_opencode UI fallback rejected last-resort only exit 2" bash -c "[ $RC = 2 ] && tail -1 '$E/gates.log' | grep -q 'last-resort only' && ! ls '$E'/plan-*.json 2>/dev/null"
factev u-2fo; rec_plan medium; export FAKE_CAPS=$(caps "$P1MODEL|$P1DK|${P1_ALL[0]}" "$P1MODEL|$P1DK|${P1_ALL[1]}" "$P2MODEL|$P2DK|oc-a"); export ERR='{"error":"usage_limit"}'
setc "$P1MODEL" "${P1_ALL[0]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread f20 --parent-thread p1; r1=$RC; cp "$T/out" "$T/f2o1"
setc "$P1MODEL" "${P1_ALL[1]}" "$P1OPT" "$(rt ui-effort plan medium '' "$P1ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread f21 --parent-thread p1; r2=$RC; cp "$T/out" "$T/f2o2"
chk "2-tier UI failover neon -> neon_opencode" bash -c "[ $r1 = 2 ] && [ $r2 = 2 ] && grep -q '${P1_ALL[1]}' '$T/f2o1' && grep -q 'oc-a' '$T/f2o2' && grep -q '$P2MODEL' '$T/f2o2'"
unset ERR; setc "$P2MODEL" oc-a "$P2OPT" "$(rt ui-effort plan medium '' "$P2ROUTE")"; run plan medium --ui --record "$E/rec.json" --child-thread f22 --parent-thread p1; chk "2-tier UI fallback accepted after primary exhaustion exit 0" bash -c "[ $RC = 0 ] && ls '$E'/plan-*.json >/dev/null 2>&1 && tail -1 '$E/gates.log' | grep -q '\"route\": \"$P2ROUTE\"'"
factev u-2bl; rec_plan medium; export FAKE_CAPS=$(caps "$P1MODEL|$P1DK|${P1_ALL[0]}" "$P1MODEL|$P1DK|${P1_ALL[1]}" "$P2MODEL|$P2DK|oc-a"); export ERR='{"error":"usage_limit"}'
for spec in "${P1_ALL[0]}|$P1MODEL|$P1OPT|$P1ROUTE|u2a" "${P1_ALL[1]}|$P1MODEL|$P1OPT|$P1ROUTE|u2b" "oc-a|$P2MODEL|$P2OPT|$P2ROUTE|u2c"; do IFS='|' read -r inst model opt route tag <<< "$spec"; setc "$model" "$inst" "$opt" "$(rt ui-effort plan medium '' "$route")"; run plan medium --ui --record "$E/rec.json" --child-thread "$tag" --parent-thread p1; done
chk "2-tier UI failover neon -> neon_opencode -> blocked exit 3" bash -c "[ $RC = 3 ] && tail -1 '$E/gates.log' | grep -q '\"status\": \"blocked\"' && tail -1 '$E/gates.log' | grep -q '$P2MODEL quota exhausted on every live instance' && ! ls '$E'/plan-*.json 2>/dev/null"

ALT=$T/alt; cp -R "$ROOT" "$ALT"
jq '.routes.ap = {label:"Alt Primary",provider:"alt-primary-provider",model:"alt-primary-1",option_key:"effort",driver_kind:"alt-primary"}
  | .routes.am = {label:"Alt Mid",provider:"alt-mid-provider",model:"alt-mid-1",option_key:"effort",driver_kind:"alt-shared"}
  | .routes.neon.driver_kind = "alt-shared"
  | .ui_gates.plan = [{route:"ap",efforts:{low:"medium",medium:"medium",high:"medium"},trigger_effort:"high"},{route:"am",efforts:{low:"medium",medium:"medium",high:"medium"},trigger_effort:"high"},{route:"neon",efforts:{low:"medium",medium:"medium",high:"medium"},trigger_effort:"high"}]
  | .ui_gates.review = .ui_gates.plan' "$ALT/routing.json" > "$T/alt-routing.tmp" && mv "$T/alt-routing.tmp" "$ALT/routing.json"
ds_skills routing --skill-dir "$ALT" sync || bad "alt ui routing sync"
A1=$(ds_skills routing --skill-dir "$ALT" ui-gate-tsv plan | sed -n 1p); A2=$(ds_skills routing --skill-dir "$ALT" ui-gate-tsv plan | sed -n 2p); A3=$(ds_skills routing --skill-dir "$ALT" ui-gate-tsv plan | sed -n 3p)
IFS=$'\t' read -r A1P A1R A1M A1O A1DK <<< "$A1"; IFS=$'\t' read -r A2P A2R A2M A2O A2DK <<< "$A2"; IFS=$'\t' read -r A3P A3R A3M A3O A3DK <<< "$A3"
A1L=(alt-primary-a alt-primary-b); A2L=(alt-mid-a alt-mid-b); A3L=(alt-neon-a alt-neon-b); chk "alt tiers are distinct models; the two shared-driver tiers share a driver kind" bash -c "[ '$A1M' != '$A2M' ] && [ '$A2M' != '$A3M' ] && [ '$A2DK' = '$A3DK' ] && [ '$A1DK' != '$A2DK' ]"
mk_ev u-alt; printf 'facts\n' > "$E/facts.md"; K=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); pkt plan "$K"; rec_plan medium; export ERR='{"error":"usage_limit"}'
export CAPS=$(caps "$A1M|$A1DK|${A1L[0]}" "$A1M|$A1DK|${A1L[1]}" "$A2M|$A2DK|${A2L[0]}" "$A2M|$A2DK|${A2L[1]}" "$A3M|$A3DK|${A3L[0]}" "$A3M|$A3DK|${A3L[1]}")
runalt() { ( cd "$R" && EVID="$E" bash "$ALT/scripts/gate.sh" "$@" >"$T/out" 2>&1 ); RC=$?; }
AE1=$(ds_skills routing --skill-dir "$ALT" ui-effort plan medium '' "$A1R"); AE2=$(ds_skills routing --skill-dir "$ALT" ui-effort plan medium '' "$A2R"); AE3=$(ds_skills routing --skill-dir "$ALT" ui-effort plan medium '' "$A3R")
AM=("$A1M" "$A1M" "$A2M" "$A2M" "$A3M" "$A3M"); AA=("${A1L[0]}" "${A1L[1]}" "${A2L[0]}" "${A2L[1]}" "${A3L[0]}" "${A3L[1]}")
AO=("$A1O" "$A1O" "$A2O" "$A2O" "$A3O" "$A3O"); AE=("$AE1" "$AE1" "$AE2" "$AE2" "$AE3" "$AE3")
for i in 0 1 2 3 4 5; do setc "${AM[$i]}" "${AA[$i]}" "${AO[$i]}" "${AE[$i]}"; runalt plan medium --ui --record "$E/rec.json" --child-thread "a$i" --parent-thread p1
  if [ "$i" -lt 5 ]; then chk "alt failover step $((i+1)) -> $((i+2))" bash -c "[ $RC = 2 ] && grep -q '${AA[$((i+1))]}' '$T/out' && grep -q '${AM[$((i+1))]}' '$T/out'"
  else chk "alt failover all six (model, account) pairs then blocked" bash -c "[ $RC = 3 ] && tail -1 '$E/gates.log' | grep -q '\"status\": \"blocked\"'"; fi; done
mk_ev u-skip; printf 'facts\n' > "$E/facts.md"; K=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); pkt plan "$K"; rec_plan low; export FAKE_CAPS=$(caps "$A3M|$A3DK|${A3L[0]}" "$A3M|$A3DK|${A3L[1]}")
setc "$A3M" "${A3L[0]}" "$A3O" "$(ds_skills routing --skill-dir "$ALT" ui-effort plan low '' "$A3R")"; runalt plan low --ui --record "$E/rec.json" --child-thread sk --parent-thread p1; chk "zero-instance primary tiers are skipped" test "$RC" = 0
mk_ev u-zfo; printf 'facts\n' > "$E/facts.md"; K=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); pkt plan "$K"; rec_plan medium; export ERR='{"error":"usage_limit"}' FAKE_CAPS=$(caps "$A3M|$A3DK|${A3L[0]}" "$A3M|$A3DK|${A3L[1]}")
setc "$A3M" "${A3L[0]}" "$A3O" "$AE3"; runalt plan medium --ui --record "$E/rec.json" --child-thread z1 --parent-thread p1; z1=$RC; cp "$T/out" "$T/z1"
setc "$A3M" "${A3L[1]}" "$A3O" "$AE3"; runalt plan medium --ui --record "$E/rec.json" --child-thread z2 --parent-thread p1; chk "zero-instance tiers never join failover" bash -c "[ $z1 = 2 ] && [ $RC = 3 ] && grep -q '${A3L[1]}' '$T/z1' && ! grep -q '${A1L[0]}' '$T/out' && ! grep -q '${A2L[0]}' '$T/out'"
mk_ev u-nonui; printf 'facts\n' > "$E/facts.md"; K=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); pkt plan "$K"; rec_plan medium; setc "$A1M" "${A1L[0]}" "$A1O" "$AE1"; runalt plan medium --record "$E/rec.json" --child-thread nu --parent-thread p1; chk "non-UI plan rejects a UI-only route" test "$RC" = 2
mk_ev u-suffix; printf 'facts\n' > "$E/facts.md"; K=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); pkt plan "$K"; rec_plan medium; setc "$A2M" "${A2L[0]}" "$A2O" "$AE2"; export EXECUTED="$A2M-$AE2"; runalt plan medium --ui --record "$E/rec.json" --child-thread sf --parent-thread p1
chk "a suffixed executedModel on a non-suffix route exits 2" bash -c "[ $RC = 2 ] && tail -1 '$E/gates.log' | grep -q 'executed model is'"
IR=$T/irepo; git init -q "$IR"; mkdir -p "$IR/src"; printf 'a\n' > "$IR/src/a.txt"; git -C "$IR" add -A; git -C "$IR" -c user.name=t -c user.email=t@e commit -qm base
IW=$T/iwt; git -C "$IR" worktree add -q --detach "$IW"; IE=$T/iev; mkdir -p "$IE" "$T/ocbin" "$T/calls"; : > "$T/calls/calls.log"
printf '#!/bin/bash\nprintf "%%s\\n" "$*" >> "$CALLS/calls.log"\nprintf "%%s\\n" "$OPENCODE_CONFIG_CONTENT" >> "$CALLS/config.log"\nexit 1\n' > "$T/ocbin/opencode"; chmod +x "$T/ocbin/opencode"
mkplan() { local ui=$1 route=$2 model=$3 account=$4 effort=$5 target=$IE/plan-ui.json fs row
  jq -n '{structured_output:{gate:"plan",tier:"medium",acceptance_criteria:["a"],design:"d",files:["src/a.txt"],tests:["t"],risks:[],rollback:"r"}}' > "$target"
  fs=$(shasum -a 256 "$target" | awk '{print $1}')
  row=$(jq -cn --arg route "$route" --arg model "$model" --arg effort "$effort" --arg account "$account" --arg fs "$fs" '{gate:"plan",status:"ok",route:$route,model:$model,effort:$effort,account:$account,provenance_mode:"t3-verified",engine:"t3-delegate",file:"plan-ui.json",file_sha256:$fs,key:"k",session_id:"c",parent_thread_id:"p"}')
  if [ "$ui" != - ]; then row=$(printf '%s' "$row" | jq -c --argjson ui "$ui" '.ui=$ui'); fi
  printf '%s\n' "$row" > "$IE/gates.log"
}
im() { ( cd "$IW" && PATH="$T/ocbin:$PATH" CALLS="$T/calls" EVID="$IE" bash "$ROOT/scripts/implement.sh" medium --bootstrap none >"$T/iout" 2>&1 ); IRC=$?; }
implcase() { local n=$1 want=$2; shift 2; git -C "$IW" reset -q --hard; git -C "$IW" clean -qffdx; rm -rf "$IE"; mkdir -p "$IE"; : > "$T/calls/calls.log"; mkplan "$@"; im
  if [ "$want" = accept ]; then chk "$n" bash -c "[ $IRC = 3 ] && grep -qF -- '--model $IPIN' '$T/calls/calls.log' && grep -qF '\"model\": \"$IPIN\"' '$T/calls/config.log'"; else chk "$n" bash -c "[ $IRC = 2 ] && [ ! -s '$T/calls/calls.log' ]"; fi; }
implcase "implement accepts ui=true Neon medium plan" accept true "$P1ROUTE" "$P1MODEL" "${P1_ALL[0]}" "$(rt ui-effort plan medium '' "$P1ROUTE")"
implcase "implement rejects ui=true Neon low plan" reject true "$P1ROUTE" "$P1MODEL" "${P1_ALL[0]}" low
implcase "implement rejects ui=true unknown route" reject true ghost ghost-model ghost-account high
implcase "implement rejects non-boolean ui" reject '"yes"' "$P1ROUTE" "$P1MODEL" "${P1_ALL[0]}" "$(rt ui-effort plan medium '' "$P1ROUTE")"
implcase "implement rejects a non-UI deepseek plan" reject - deepseek deepseek-model deepseek-account high
printf 'outside diff\n' > "$T/pdiff"; PK=$(shasum -a 256 "$T/pdiff" | awk '{print $1}')
pm_write() { local ev=$1 cfg=$2 gate=$3 k=$4 route=$5 ui=$6 eff=$7 tier2=$8 body=$9; shift 9
  local name="$gate-$k.json" model dk acct fs row extra
  model=$(jq -r --arg r "$route" '.routes[$r] | .model // .model_id' "$cfg")
  dk=$(jq -r --arg r "$route" '.routes[$r].driver_kind' "$cfg")
  case $route in am) acct=alt-mid-a ;; neon) acct=neon-a ;; deepseek) acct=deepseek-a ;; *) acct=fallback-a ;; esac
  jq -n --argjson body "$body" '{structured_output:$body,provenance:{}}' > "$ev/$name"
  fs=$(shasum -a 256 "$ev/$name" | awk '{print $1}')
  row=$(jq -cn --arg gate "$gate" --arg k "$k" --arg route "$route" --arg model "$model" --arg eff "$eff" --arg acct "$acct" --arg dk "$dk" --arg tier "$tier2" --arg name "$name" --arg fs "$fs" \
    '{ts:"2026-11-11T00:00:00Z",gate:$gate,status:"ok",verdict:"pass",route:$route,model:$model,effort:$eff,account:$acct,driver_kind:$dk,tier:$tier,key:$k,head_sha:$k,session_id:("c-" + $gate),parent_thread_id:"p",engine:"t3-delegate",provenance_mode:"t3-verified",file:$name,file_sha256:$fs}')
  if [ "$ui" != absent ]; then row=$(printf '%s' "$row" | jq -c --argjson ui "$ui" '.ui=$ui'); fi
  for extra in "$@"; do row=$(printf '%s' "$row" | jq -c --arg k "${extra%%=*}" --arg v "${extra#*=}" '.[$k]=$v'); done
  printf '%s\n' "$row" >> "$ev/gates.log"
}
pm_ev() { local ev=$T/$1 tier=$2 cfg=$3 pr=$4 pu=$5 pe=$6 ptier=$7 rr=$8 ru=$9 re=${10} extra=${11} fs eroute eeff eui key=$PK
  rm -rf "$ev"; mkdir -p "$ev"
  printf 'facts\n' > "$ev/facts.md"; fs=$(shasum -a 256 "$ev/facts.md" | awk '{print $1}')
  printf 'Tier: %s\n' "$tier" > "$ev/PLAN.md"; printf 'Tier: %s\n' "$tier" > "$ev/tier-recheck-$key.md"
  : > "$ev/gates.log"
  if [[ $extra == *epoch* ]]; then
    eroute=$(jq -r '(.gates.epoch | if type=="array" then .[0] else . end).route' "$cfg")
    if jq -e --arg t "$tier" '(.gates.epoch | if type=="array" then .[0] else . end).efforts | has($t)' "$cfg" >/dev/null; then eeff=$(jq -r --arg t "$tier" '(.gates.epoch | if type=="array" then .[0] else . end).efforts[$t]' "$cfg"); else eeff=$(jq -r '(.gates.epoch | if type=="array" then .[0] else . end).efforts.high' "$cfg"); fi
    eui=false; [[ $extra == *ui-epoch* ]] && eui=true
    pm_write "$ev" "$cfg" epoch e "$eroute" "$eui" "$eeff" "$tier" "$(jq -cn --arg key "$key" '{gate:"epoch",head_sha:$key,verdict:"pass",summary:"ok",findings:[]}')"
  fi
  pm_write "$ev" "$cfg" plan "$fs" "$pr" "$pu" "$pe" "$ptier" "$(jq -cn --arg tier "$ptier" '{gate:"plan",tier:$tier,acceptance_criteria:["a"],design:"d",files:["f"],tests:["t"],risks:[],rollback:"r"}')" "facts_sha256=$fs"
  pm_write "$ev" "$cfg" review "$key" "$rr" "$ru" "$re" "$tier" "$(jq -cn --arg key "$key" '{gate:"review",head_sha:$key,verdict:"pass",summary:"ok",findings:[]}')"
  if [[ $extra == *security* ]]; then
    local sroute seff sui=false
    sroute=$(jq -r '(.gates.security | if type=="array" then .[0] else . end).route' "$cfg"); seff=$(jq -r '(.gates.security | if type=="array" then .[0] else . end).efforts.high' "$cfg")
    [[ $extra == *ui-sec* ]] && sui=true
    pm_write "$ev" "$cfg" security "$key" "$sroute" "$sui" "$seff" "$tier" "$(jq -cn --arg key "$key" '{gate:"security",head_sha:$key,verdict:"pass",summary:"ok",findings:[]}')"
  fi
}
pmrun() { ( cd "$T" && EVID="$T/$1" bash "$2" --diff "$T/pdiff" >"$T/pout" 2>&1 ); PRC=$?; }
pmc() { local n=$1 w=$2 s=$3; shift 3; pm_ev "$n" "$@"; pmrun "$n" "$s"; if [ "$w" = 0 ]; then chk "$n" test "$PRC" = 0; else chk "$n" test "$PRC" = 1; fi; }
PM=$ROOT/scripts/premerge-and-merge.sh; APM=$ALT/scripts/premerge-and-merge.sh; OP_EFF=$(rt ui-effort plan medium '' "$P1ROUTE"); PH=$(rt ui-effort plan high '' "$P1ROUTE"); RV_M=$(rt ui-effort review medium '' "$R1ROUTE"); RV_H=$(rt ui-effort review low '' "$R1ROUTE"); DESC="the primary UI tier"
pmc "premerge accepts ui=true Neon plan/review" 0 "$PM" medium "$ROOT/routing.json" "$P1ROUTE" true "$OP_EFF" medium "$R1ROUTE" true "$RV_M" -
pmc "premerge accepts active am" 0 "$APM" medium "$ALT/routing.json" "$A2R" true "$AE2" medium "$A2R" true "$AE2" -
pmc "premerge rejects ui=true Neon medium plan low" 1 "$PM" medium "$ROOT/routing.json" "$P1ROUTE" true low medium "$R1ROUTE" true "$RV_M" -
pmc "premerge rejects ui=true Neon medium review low" 1 "$PM" medium "$ROOT/routing.json" "$P1ROUTE" true "$OP_EFF" medium "$R1ROUTE" true low -
pmc "premerge rejects ui=true Neon high-tier plan low" 1 "$PM" high "$ROOT/routing.json" "$P1ROUTE" true low high "$R1ROUTE" true "$RV_H" security
pmc "premerge rejects ui=true on security" 1 "$PM" high "$ROOT/routing.json" "$P1ROUTE" true "$PH" high "$R1ROUTE" true "$RV_H" security+ui-sec; chk "premerge security ui failure names the ui flag" grep -q 'security ui flag is not valid' "$T/pout"
pmc "premerge rejects ui=true on epoch" 1 "$PM" high "$ROOT/routing.json" "$P1ROUTE" true "$PH" high "$R1ROUTE" true "$RV_H" security+epoch+ui-epoch; chk "premerge epoch ui failure names the ui flag" grep -q 'epoch ui flag is not valid' "$T/pout"
pmc "premerge rejects non-boolean ui" 1 "$PM" medium "$ROOT/routing.json" "$P1ROUTE" '"yes"' "$OP_EFF" medium "$R1ROUTE" true "$RV_M" -; chk "premerge non-boolean ui failure names the ui flag" grep -q 'plan ui flag is not valid' "$T/pout"
pmc "premerge rejects a non-UI UI-only plan route" 1 "$APM" medium "$ALT/routing.json" "$A1R" absent "$AE1" medium "$A2R" absent "$AE2" -
pmc "premerge rejects a non-UI deepseek review" 1 "$PM" medium "$ROOT/routing.json" "$P1ROUTE" absent "$OP_EFF" medium deepseek absent medium -
pm_ev "pm-ui-dk" medium "$ROOT/routing.json" "$P1ROUTE" true "$OP_EFF" medium "$R1ROUTE" true "$RV_M" -; jq -c --arg dk foreign-driver --arg route "$P1ROUTE" 'if .route==$route then .driver_kind=$dk else . end' "$T/pm-ui-dk/gates.log" > "$T/pm-ui-dk/gates.tmp" && mv "$T/pm-ui-dk/gates.tmp" "$T/pm-ui-dk/gates.log"; pmrun "pm-ui-dk" "$PM"; chk "premerge rejects $DESC on a foreign driver_kind" bash -c "[ $PRC = 1 ] && grep -q 'provenance' '$T/pout'"
printf '\n%s\n' "$([ $FAILED = 0 ] && echo 'UI ROUTING TESTS PASSED' || echo 'UI ROUTING TESTS FAILED')"; exit $FAILED
