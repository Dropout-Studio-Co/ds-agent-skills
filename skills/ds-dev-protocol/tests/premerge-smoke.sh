#!/usr/bin/env bash
# tests/premerge-smoke.sh - fakes-only tests for scripts/premerge-and-merge.sh and the ds-skills premerge port.
# Temp HOME/PATH, fake gh, local bare origin; no network.
set -uo pipefail; unset SKILL
ROOT=$(cd "$(dirname "$0")/.." && pwd -P); PM=$ROOT/scripts/premerge-and-merge.sh
. "$(dirname "$0")/ds-skills-env.sh"; rt() { ds_skills routing --skill-dir "$ROOT" "$@"; }
IFS=$'\t' read -r NP NR NM NO NDK <<< "$(rt gate-tsv plan | sed -n 1p)"; IFS=$'\t' read -r OP OR OM OO ODK <<< "$(rt gate-tsv review | sed -n 1p)"
IFS=$'\t' read -r IR IP IM ID IE IPIN IDK ICM <<< "$(rt impl-tsv | sed -n 1p)"; NEON_ACCT=neon-a; REV_ACCT=neon-a
export NR NM NEON_ACCT NDK OR OM REV_ACCT ODK IR IM IE
T=$(mktemp -d "${TMPDIR:-/tmp}/premerge-smoke.XXXXXX"); T=$(cd "$T" && pwd -P)
export T HOME="$T/home" XDG_STATE_HOME="$T/state" PATH="$T/bin:$PATH"
mkdir -p "$HOME" "$XDG_STATE_HOME" "$T/bin"; command -v jq >/dev/null || { printf 'premerge-smoke.sh: jq not on PATH\n' >&2; exit 1; }; : > "$T/body.txt"; : > "$T/gh.head"; FAILED=0
trap 'rm -rf "$T"' EXIT
ok() { printf 'ok   premerge: %s\n' "$1"; }; bad() { printf 'FAIL premerge: %s\n' "$1"; FAILED=1; }
chk() { local d=$1; shift; if "$@" >/dev/null 2>&1; then ok "$d"; else bad "$d"; fi; }
cat > "$T/bin/gh" <<'FAKE'
#!/usr/bin/env bash
printf 'gh %s\n' "$*" >> "$T/calls.log"
case "$1 $2" in
  "pr checks") [ -n "${FAKE_CHECKS_MSG:-}" ] && echo "$FAKE_CHECKS_MSG"; exit "${FAKE_CHECKS_EXIT:-0}" ;;
  "pr merge") exit 0 ;;
  "pr edit") while [ $# -gt 0 ]; do [ "$1" = --body-file ] && cp "$2" "$T/body.txt"; shift; done; exit 0 ;;
  "pr view") head=$(cat "$T/gh.head" 2>/dev/null | tr -d '\n'); body=$(cat "$T/body.txt" 2>/dev/null); jq -n --arg head "$head" --arg body "$body" --arg state "${FAKE_PR_STATE:-OPEN}" '{headRefOid:$head,baseRefName:"main",state:$state,body:$body}' ;;
esac
FAKE
chmod +x "$T/bin/gh"
unset GIT_CONFIG_GLOBAL GIT_CONFIG_SYSTEM; export GIT_CONFIG_NOSYSTEM=1
git config --global user.email smoke@example.com; git config --global user.name Smoke; git config --global init.defaultBranch main
R=$T/repo; git init -q --bare "$T/origin.git"; git init -q "$R"; printf 'a\n' > "$R/f.txt"; git -C "$R" add f.txt
GIT_AUTHOR_DATE=2026-10-01T00:00:00Z GIT_COMMITTER_DATE=2026-10-01T00:00:00Z git -C "$R" commit -qm base
git -C "$R" remote add origin "$T/origin.git"; git -C "$R" push -q origin main; git -C "$R" remote set-head origin main
printf 'feat\n' > "$R/g.txt"; git -C "$R" add g.txt
GIT_AUTHOR_DATE=2026-11-20T00:00:00Z GIT_COMMITTER_DATE=2026-11-20T00:00:00Z git -C "$R" commit -qm feat
H=$(git -C "$R" rev-parse HEAD); B=$(git -C "$R" merge-base origin/main "$H"); TS=2026-11-11T00:00:00Z
new_ev() { E=$T/$1; rm -rf "$E"; mkdir -p "$E"; }
# gf EV GATE KEY [VERDICT] [FINDINGS] [TIER] [NONCE]: write a gate.sh-shaped JSON file and print its basename.
# NONCE changes the file bytes only, so a re-plan can overwrite plan-<key>.json with different provenance.
gf() { local ev=$1 gate=$2 key=$3 verdict=${4:-pass} findings=${5:-[]} tier=${6:-medium} nonce=${7:-} name="$2-$3.json"
  if [ "$gate" = plan ]; then jq -n --arg tier "$tier" --arg nonce "$nonce" '{structured_output:{gate:"plan",tier:$tier,acceptance_criteria:["a"],design:"d",files:["g.txt"],tests:["t"],risks:[],rollback:"r"},provenance:(if $nonce=="" then {} else {nonce:$nonce} end)}' > "$ev/$name"
  else jq -n --arg gate "$gate" --arg key "$key" --arg verdict "$verdict" --argjson findings "$findings" --arg nonce "$nonce" '{structured_output:{gate:$gate,head_sha:$key,verdict:$verdict,summary:"ok",findings:$findings},provenance:(if $nonce=="" then {} else {nonce:$nonce} end)}' > "$ev/$name"; fi
  printf '%s\n' "$name"; }
json_or_string() { jq -cn --arg v "$1" '$v | try fromjson catch $v'; }
# row EV GATE KEY TIER STATUS VERDICT FILE [k=v ...]: append a T3-verified row with the gate's route/effort defaults.
# Every row gets its own child session_id and a shared non-empty parent_thread_id (a child thread is never reused).
RS=0
row() { local a=("$@") n; n=$((RS + 1)); RS=$n; local ev=${a[0]} gate=${a[1]} key=${a[2]} tier=${a[3]} status=${a[4]} verdict=${a[5]} fname=${a[6]} effort route model account dk fsha row kv k v parsed
  effort=$(rt effort "$gate" "$tier")
  if [ "$gate" = plan ]; then route=$NR; model=$NM; account=$NEON_ACCT; dk=$NDK; else route=$OR; model=$OM; account=$REV_ACCT; dk=$ODK; fi
  fsha=""; [ -n "$fname" ] && [ -f "$ev/$fname" ] && fsha=$(shasum -a 256 "$ev/$fname" | awk '{print $1}')
  row=$(jq -cn --arg gate "$gate" --arg key "$key" --arg tier "$tier" --arg status "$status" --arg verdict "$verdict" --arg route "$route" --arg model "$model" --arg effort "$effort" --arg account "$account" --arg dk "$dk" --arg fname "$fname" --arg fsha "$fsha" --arg sid "child-$n" \
    '{ts:"2026-11-11T00:00:00Z",gate:$gate,tier:$tier,round:1,key:$key,base_ref:"",base_sha:"",diff_sha256:"",head_sha:$key,facts_sha256:"",route:$route,model:$model,effort:$effort,session_id:$sid,parent_thread_id:"parent-1",account:$account,driver_kind:$dk,input_tokens:0,output_tokens:0,cost_usd:0,verdict:$verdict,status:$status,reason:"",file:$fname,file_sha256:$fsha,engine:"t3-delegate",provenance_mode:"t3-verified"}')
  for kv in "${a[@]:7}"; do k=${kv%%=*}; v=${kv#*=}; parsed=$(json_or_string "$v")
    row=$(printf '%s' "$row" | jq -c --arg k "$k" --argjson v "$parsed" '.[$k]=$v'); done
  printf '%s\n' "$row" >> "$ev/gates.log"; }
rowb() { local ev=$1 gate=$2 key=$3 tier=$4 status=$5 verdict=$6 file=$7 bs ds; shift 7; bs=$(git -C "$R" merge-base origin/main "$key"); ds=$(git -C "$R" diff --no-color --full-index "$bs" "$key" | shasum -a 256 | awk '{print $1}')
  row "$ev" "$gate" "$key" "$tier" "$status" "$verdict" "$file" "base_ref=origin/main" "base_sha=$bs" "diff_sha256=$ds" "$@"; }
setrow() { local p=$E/gates.log gate=$1 field=$2 value=$3 parsed; parsed=$(json_or_string "$value")
  jq -c --arg gate "$gate" --arg k "$field" --argjson v "$parsed" 'if .gate==$gate then .[$k]=$v else . end' "$p" > "$p.tmp" && mv "$p.tmp" "$p"; }
delrows() { local p=$E/gates.log gate=$1
  jq -c --arg gate "$gate" 'select(.gate!=$gate)' "$p" > "$p.tmp" && mv "$p.tmp" "$p"; }
nodk() { local p=$E/gates.log
  jq -c 'del(.driver_kind)' "$p" > "$p.tmp" && mv "$p.tmp" "$p"; }
# base_ev EV TIER KEY: facts, PLAN/tier re-check, plan row and review (plus security on High), all T3-verified.
base_ev() { E=$T/$1; rm -rf "$E"; mkdir -p "$E"; local fs fname
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: %s\n' "$2" > "$E/PLAN.md"; printf 'Tier: %s\n' "$2" > "$E/tier-recheck-$3.md"
  fname=$(gf "$E" plan "$fs" pass '[]' "$2"); row "$E" plan "$fs" "$2" ok pass "$fname" "facts_sha256=$fs"
  fname=$(gf "$E" review "$3" pass '[]' "$2"); rowb "$E" review "$3" "$2" ok pass "$fname"
  if [ "$2" = high ]; then fname=$(gf "$E" security "$3" pass '[]' high); rowb "$E" security "$3" high ok pass "$fname"; fi; }
pm_reset() { : > "$T/body.txt"; echo "$H" > "$T/gh.head"; : > "$T/calls.log"; }
pmrun() { local e=$1 d=$2; shift 2; ( cd "$d" && EVID="$e" bash "$PM" "$@" >"$T/pm.out" 2>&1 ); PRC=$?; }
merged() { ! grep -qE 'pr (edit|merge)' "$T/calls.log"; }
# --- happy paths: Low, Medium, High, --diff, --no-ci
for tier in low medium high; do base_ev "happy-$tier" "$tier" "$H"; pm_reset; pmrun "$E" "$R" 1
  chk "happy $tier exit0+merge+block" bash -c "[ $PRC = 0 ] && grep -q 'pr merge 1 --squash --match-head-commit $H' '$T/calls.log' && ! grep -qE -- '--admin|--auto|--delete-branch' '$T/calls.log' && grep -q '<!-- premerge:start -->' '$T/body.txt' && grep -q '$H' '$T/body.txt' && ! grep -q effort_triggers '$E/gates.log'"
  chk "happy $tier wrote txt + merged row" bash -c "test -s '$E/premerge-$H.txt' && grep -q '\"status\": \"merged\"' '$E/gates.log'"; done
base_ev happy-medium medium "$H"; pm_reset; export FAKE_CHECKS_EXIT=1 FAKE_CHECKS_MSG="no checks reported on the 'b' branch"; pmrun "$E" "$R" 1 --no-ci
chk "--no-ci passes on a repo with no CI" bash -c "[ $PRC = 0 ] && grep -q 'CI: none (--no-ci)' '$T/body.txt'"; unset FAKE_CHECKS_EXIT FAKE_CHECKS_MSG
printf 'outside diff\n' > "$T/out.diff"; OK=$(shasum -a 256 "$T/out.diff" | awk '{print $1}'); new_ev outside
printf 'facts\n' > "$E/facts.md"; FS=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); printf 'Tier: low\n' > "$E/PLAN.md"; printf 'Tier: low\n' > "$E/tier-recheck-$OK.md"
f=$(gf "$E" plan "$FS" pass '[]' low); row "$E" plan "$FS" low ok pass "$f" "facts_sha256=$FS"
f=$(gf "$E" review "$OK" pass '[]' low); row "$E" review "$OK" low ok pass "$f"
: > "$T/calls.log"; pmrun "$E" "$R" --diff "$T/out.diff"
chk "--diff exit0 and no gh" bash -c "[ $PRC = 0 ] && [ ! -s '$T/calls.log' ] && test -s '$E/premerge-$OK.txt'"
base_ev r-legacy medium "$H"; nodk; pm_reset; pmrun "$E" "$R" 1
chk "legacy gates.log rows without driver_kind still pass" test "$PRC" = 0
base_ev r-white medium "$H"; setrow plan account '"  "'; pm_reset; pmrun "$E" "$R" 1
chk "refuse:whitespace-only account" bash -c "[ $PRC = 1 ] && grep -q 'account is missing or invalid' '$T/pm.out'"
# --- tier floor: PLAN.md and the re-check each need a Tier line; headings parse; lower fails
base_ev t-heading high "$H"; printf '# PLAN (x) - Tier: High\n' > "$E/PLAN.md"; printf 'Tier: High\n' > "$E/tier-recheck-$H.md"; pm_reset; pmrun "$E" "$R" 1
chk "Tier: High in a heading parses" test "$PRC" = 0
base_ev t-noplan medium "$H"; printf '# PLAN\n' > "$E/PLAN.md"; pm_reset; pmrun "$E" "$R" 1
chk "PLAN.md without a Tier line fails" bash -c "[ $PRC = 1 ] && grep -q 'each need a Tier line' '$T/pm.out'"
base_ev t-norecheck medium "$H"; printf '# recheck\n' > "$E/tier-recheck-$H.md"; pm_reset; pmrun "$E" "$R" 1
chk "tier re-check without a Tier line fails" bash -c "[ $PRC = 1 ] && grep -q 'each need a Tier line' '$T/pm.out'"
base_ev t-lowrecheck medium "$H"; printf 'Tier: low\n' > "$E/tier-recheck-$H.md"; pm_reset; pmrun "$E" "$R" 1
chk "lower re-check tier fails" bash -c "[ $PRC = 1 ] && grep -q 'lower than PLAN.md' '$T/pm.out'"
# --- rejections: facts and every provenance field, all tiers
refuse() { local n=$1 tier=$2 mut=$3 want=$4; base_ev "r-$n" "$tier" "$H"; pm_reset; eval "$mut"; pmrun "$E" "$R" 1
  chk "refuse:$n" bash -c "[ $PRC = 1 ] && grep -q '$want' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"; }
for tier in low medium high; do refuse "facts-$tier" "$tier" 'printf x >> "$E/facts.md"' 'does not match plan.facts_sha256'; done
for spec in 'route=wrong-route' 'model=wrong-model' 'account=""' 'driver_kind=wrong-driver' 'driver_kind=""' 'session_id=parent-1' 'effort=low' 'effort=max' 'effort=""'; do
  refuse "plan-${spec%%=*}" medium "setrow plan ${spec%%=*} ${spec#*=}" 'plan provenance'; done
refuse plan-high-effort high 'setrow plan effort max' 'plan provenance'
for spec in 'route=deepseek-low' 'model=wrong-model' 'account=""' 'driver_kind=wrong-driver' 'driver_kind=""' 'session_id=parent-1' 'effort=low' 'effort=max'; do
  refuse "review-${spec%%=*}" medium "setrow review ${spec%%=*} ${spec#*=}" 'review provenance'; done
for spec in 'route=fallback' 'provenance_mode=provisional' 'effort=low' 'effort=max' 'model=gemini-4-pro'; do
  refuse "security-${spec%%=*}" high "setrow security ${spec%%=*} ${spec#*=}" 'security provenance'; done
refuse plan-after-code medium 'setrow plan ts 2026-12-02T00:00:00Z' 'code before plan'
refuse plan-after-code-low low 'setrow plan ts 2026-12-02T00:00:00Z' 'code before plan'
refuse plan-after-code-high high 'setrow plan ts 2026-12-02T00:00:00Z' 'code before plan'
chk "plan-after-code says code before plan" grep -q 'code before plan' "$T/pm.out"
# forged EV: bare, provisional and stale HEAD-era plan rows dated before code must never set the chronology start.
forged_ev() { E=$T/$1; rm -rf "$E"; mkdir -p "$E"; local fs f
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: medium\n' > "$E/PLAN.md"; printf 'Tier: medium\n' > "$E/tier-recheck-$H.md"
  f=$(gf "$E" plan "$fs" pass '[]' medium)
  row "$E" plan "$fs" medium ok pass "" "ts=2026-10-01T00:00:00Z" "engine=" "head_sha=0000000000000000000000000000000000000000"
  row "$E" plan "$fs" medium ok pass "" "ts=2026-10-02T00:00:00Z" "provenance_mode=provisional"
  row "$E" plan "$fs" medium ok pass "plan-old.json" "ts=2026-10-03T00:00:00Z"
  row "$E" plan "$fs" medium ok pass "$f" "facts_sha256=$fs" "ts=2026-11-21T00:00:00Z"
  f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f" "ts=2026-11-22T00:00:00Z"; }
forged_ev r-forged-plan; pm_reset; pmrun "$E" "$R" 1
chk "refuse:unverified/HEAD-era plan rows never set the chronology" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
base_ev r-code-after medium "$H"; pm_reset
printf '{"ts":"2026-11-11T00:00:00Z","step":"s","status":"start"}\n{"ts":"2026-11-20T00:00:00Z","step":"s","status":"done","route":"deepseek"}\n' > "$E/impl.log"
pmrun "$E" "$R" 1; chk "refuse:code-after-review" bash -c "[ $PRC = 1 ] && grep -q 'code after the gate' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
base_ev r-nosec high "$H"; delrows security; rm -f "$E"/security-*.json; pm_reset; pmrun "$E" "$R" 1
chk "refuse:missing security on High" bash -c "[ $PRC = 1 ] && grep -q 'missing passing security' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
base_ev r-baseref medium "$H"; setrow review base_ref origin/other; pm_reset; pmrun "$E" "$R" 1
chk "refuse:wrong base_ref binding" bash -c "[ $PRC = 1 ] && grep -q 'bound to a partial or different diff' '$T/pm.out'"; base_ev r-lowtier medium "$H"; setrow review tier low; pm_reset; pmrun "$E" "$R" 1
chk "refuse:gate tier below the task tier" bash -c "[ $PRC = 1 ] && grep -q 'row tier' '$T/pm.out'"
# --- child-thread identity: duplicate session_id and empty parent_thread_id are refused ---
base_ev r-dupses medium "$H"; PSID=$(head -1 "$E/gates.log" | jq -r '.session_id')
setrow review session_id "$PSID"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:duplicate session_id" bash -c "[ $PRC = 1 ] && grep -q 'reuses the child session' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
base_ev r-emptypar medium "$H"; setrow review parent_thread_id ""; pm_reset; pmrun "$E" "$R" 1
chk "refuse:empty parent_thread_id" bash -c "[ $PRC = 1 ] && grep -q 'is not a child thread run' '$T/pm.out'"
# --- a later fail at the same head beats an earlier pass on that head ---
base_ev r-flip medium "$H"; f=$(gf "$E" review "$H" fail '[]' medium); rowb "$E" review "$H" medium ok fail "$f"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:later fail after an earlier pass on HEAD" bash -c "[ $PRC = 1 ] && grep -q 'is missing, failing, or has an important finding' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
# --- rounds and last-status: 3 since plan, 6 total, a blocked gate never merges ---
base_ev r-rounds3 medium "$H"; for i in 1 2 3; do f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f"; done; pm_reset; pmrun "$E" "$R" 1
chk "refuse:4 ok rounds since the plan" bash -c "[ $PRC = 1 ] && grep -q 'too many ok rounds' '$T/pm.out'"
base_ev r-rounds6 medium "$H"; for i in 1 2 3 4 5 6; do f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f"; done; pm_reset; pmrun "$E" "$R" 1
chk "refuse:7 ok rounds total" bash -c "[ $PRC = 1 ] && grep -q 'too many ok rounds' '$T/pm.out'"
base_ev r-blocked medium "$H"; row "$E" review "$H" medium blocked "" ""; pm_reset; pmrun "$E" "$R" 1
chk "refuse:last status blocked" bash -c "[ $PRC = 1 ] && grep -q 'blocked gate is logged' '$T/pm.out'"
# --- re-plan and epoch: chronology uses the first plan, so later plans still merge ---
replan_ev() { E=$T/$1; rm -rf "$E"; mkdir -p "$E"; local fs f t
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: medium\n' > "$E/PLAN.md"; printf 'Tier: medium\n' > "$E/tier-recheck-$H.md"
  f=$(gf "$E" plan "$fs" pass '[]' medium); row "$E" plan "$fs" medium ok pass "$f" "facts_sha256=$fs" "ts=2026-11-05T00:00:00Z"
  printf '{"ts": "2026-11-20T12:00:00Z", "route": "%s", "model": "%s", "effort": "%s", "status": "done", "step": "s", "round": 1}\n' "$IR" "$IM" "$IE" > "$E/impl.log"
  for t in 21 22 23; do f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f" "ts=2026-11-${t}T00:00:00Z"; done
  f=$(gf "$E" plan "$fs" pass '[]' medium replan); row "$E" plan "$fs" medium ok pass "$f" "facts_sha256=$fs" "ts=2026-11-24T00:00:00Z"
  f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f" "ts=2026-11-25T00:00:00Z"; }
replan_ev r-replan
chk "re-plan overwrote plan-<key>.json (plan 1 sha is stale)" bash -c "jq -s -e '[.[]|select(.gate==\"plan\")] | length==2 and .[0].file_sha256 != .[1].file_sha256' '$E/gates.log' >/dev/null"
pm_reset; pmrun "$E" "$R" 1
chk "re-plan after 3 rounds passes code before plan" bash -c "[ $PRC = 0 ] && ! grep -q 'code before plan' '$T/pm.out'"
epoch_replan() { E=$T/$1; rm -rf "$E"; mkdir -p "$E"; local fs f
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: high\n' > "$E/PLAN.md"; printf 'Tier: high\n' > "$E/tier-recheck-$H.md"
  f=$(gf "$E" plan "$fs" pass '[]' high); row "$E" plan "$fs" high ok pass "$f" "facts_sha256=$fs" "ts=2026-11-05T00:00:00Z"
  printf '{"ts": "2026-11-20T12:00:00Z", "route": "%s", "model": "%s", "effort": "%s", "status": "done", "step": "s", "round": 1}\n' "$IR" "$IM" "$IE" > "$E/impl.log"
  f=$(gf "$E" epoch a pass '[]' high); row "$E" epoch a high ok pass "$f" "ts=2026-11-21T00:00:00Z"
  f=$(gf "$E" plan "$fs" pass '[]' high replan); row "$E" plan "$fs" high ok pass "$f" "facts_sha256=$fs" "ts=2026-11-22T00:00:00Z"
  f=$(gf "$E" review "$H" pass '[]' high); rowb "$E" review "$H" high ok pass "$f" "ts=2026-11-23T00:00:00Z" "effort=high"
  f=$(gf "$E" security "$H" pass '[]' high); rowb "$E" security "$H" high ok pass "$f" "ts=2026-11-24T00:00:00Z" "effort=high"; }
epoch_replan r-epochreplan; pm_reset; pmrun "$E" "$R" 1
chk "post-epoch re-plan passes code before plan" bash -c "[ $PRC = 0 ] && ! grep -q 'code before plan' '$T/pm.out'"
# --- decoupled effort: medium default, high trigger effort, reactive rounds and effort_triggers ---
trig_case() { base_ev "$1" high "$H"; setrow plan effort high; setrow plan effort_triggers '["arch-trust-state"]'; setrow review effort high; setrow review effort_triggers '["diff-large"]'; setrow security effort high; setrow security effort_triggers '["attack-surface"]'; }
trig_case r-trig; pm_reset; pmrun "$E" "$R" 1; chk "high effort with allowlisted effort_triggers passes plan/review/security" test "$PRC" = 0
base_ev rv-react-m medium "$H"; f=$(gf "$E" review "$H" fail '[]' medium); rowb "$E" review "$H" medium ok fail "$f"; f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:post-fail review round at medium" bash -c "[ $PRC = 1 ] && grep -q 'reactive effort' '$T/pm.out'"
base_ev rv-react-h medium "$H"; f=$(gf "$E" review "$H" fail '[]' medium); rowb "$E" review "$H" medium ok fail "$f"; f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f" "effort=high"; pm_reset; pmrun "$E" "$R" 1
chk "post-fail review round at high passes" test "$PRC" = 0
base_ev sec-react-m high "$H"; f=$(gf "$E" security "$H" fail '[]' high); rowb "$E" security "$H" high ok fail "$f"; f=$(gf "$E" security "$H" pass '[]' high); rowb "$E" security "$H" high ok pass "$f"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:post-fail security round at medium" bash -c "[ $PRC = 1 ] && grep -q 'reactive effort' '$T/pm.out'"
base_ev sec-react-h high "$H"; f=$(gf "$E" security "$H" fail '[]' high); rowb "$E" security "$H" high ok fail "$f"; f=$(gf "$E" security "$H" pass '[]' high); rowb "$E" security "$H" high ok pass "$f" "effort=high"; pm_reset; pmrun "$E" "$R" 1
chk "post-fail security round at high passes" test "$PRC" = 0; base_ev r2-react medium "$H"; delrows review; f=$(gf "$E" review "$H" fail '[]' medium); rowb "$E" review "$H" medium ok fail "$f"; f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f"; pm_reset; pmrun "$E" "$R" 1
chk "post-fail review round 2 stays medium" test "$PRC" = 0; new_ev lbrief; printf 'facts\n' > "$E/facts.md"; FS=$(shasum -a 256 "$E/facts.md" | awk '{print $1}'); printf '{"structured_output":{"gate":"plan","tier":"low","acceptance_criteria":["a"],"design":"d","files":["g.txt"],"tests":["t"],"risks":[],"rollback":"r"},"facts_sha256":"%s","ts":"2026-11-01T00:00:00Z"}\n' "$FS" > "$E/brief-low.json"; printf 'Tier: low\n' > "$E/PLAN.md"; printf 'Tier: low\n' > "$E/tier-recheck-$H.md"; f=$(gf "$E" review "$H" pass '[]' low); rowb "$E" review "$H" low ok pass "$f"; pm_reset; pmrun "$E" "$R" 1; chk "low tier passes via brief-low.json without a plan row" bash -c "[ $PRC = 0 ] && grep -q 'low-tier conductor brief ok (brief-low.json)' '$T/pm.out'"
epoch_replan r-ep-med; f=$(gf "$E" review "$H" pass '[]' high); rowb "$E" review "$H" high ok pass "$f"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:post-epoch review at medium" bash -c "[ $PRC = 1 ] && grep -q 'reactive effort' '$T/pm.out'"
base_ev r-ep-medium high "$H"; f=$(gf "$E" epoch a pass '[]' high); row "$E" epoch a high ok pass "$f" "effort=medium"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:epoch at medium effort" bash -c "[ $PRC = 1 ] && grep -q 'epoch effort does not match its tier' '$T/pm.out'"
base_ev r-et-shape medium "$H"; setrow review effort_triggers '"nope"'; pm_reset; pmrun "$E" "$R" 1
chk "refuse:malformed effort_triggers" bash -c "[ $PRC = 1 ] && grep -q 'effort_triggers is malformed' '$T/pm.out'"
base_ev r-et-tag medium "$H"; setrow plan effort_triggers '["diff-large"]'; pm_reset; pmrun "$E" "$R" 1
chk "refuse:wrong-gate effort trigger tag" bash -c "[ $PRC = 1 ] && grep -q 'effort_triggers is malformed' '$T/pm.out'"
base_ev r-et-legacy medium "$H"; setrow review effort_triggers '["legacy-trigger"]'; setrow review effort high; pm_reset; pmrun "$E" "$R" 1
chk "refuse:removed legacy-trigger tag" bash -c "[ $PRC = 1 ] && grep -q 'effort_triggers is malformed' '$T/pm.out'"
base_ev r-et-mix medium "$H"; setrow review effort_triggers '["diff-large"]'; pm_reset; pmrun "$E" "$R" 1
chk "refuse:effort_triggers need the trigger effort" bash -c "[ $PRC = 1 ] && grep -q 'require the trigger effort' '$T/pm.out'"
# --- a file-less ok plan row with full T3 provenance never sets the chronology start ---
fileless_ev() { E=$T/$1; rm -rf "$E"; mkdir -p "$E"; local fs f
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: medium\n' > "$E/PLAN.md"; printf 'Tier: medium\n' > "$E/tier-recheck-$H.md"
  row "$E" plan "$fs" medium ok pass "" "ts=2026-10-01T00:00:00Z"
  f=$(gf "$E" plan "$fs" pass '[]' medium); row "$E" plan "$fs" medium ok pass "$f" "facts_sha256=$fs" "ts=2026-11-21T00:00:00Z"
  f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f" "ts=2026-11-22T00:00:00Z"; }
fileless_ev r-fileless; pm_reset; pmrun "$E" "$R" 1
chk "refuse:file-less T3-verified plan row never sets the chronology" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
# --- PR state and CI: head mismatch, failing checks, --no-ci three ways ---
base_ev r-headneq medium "$H"; pm_reset; echo deadbeef > "$T/gh.head"; pmrun "$E" "$R" 1
chk "refuse:PR head mismatch" bash -c "[ $PRC = 1 ] && grep -q 'is not OPEN at' '$T/pm.out' && ! grep -qE 'pr (edit|merge)' '$T/calls.log'"
base_ev r-checksfail medium "$H"; pm_reset; export FAKE_CHECKS_EXIT=1 FAKE_CHECKS_MSG="ci failed"; pmrun "$E" "$R" 1; unset FAKE_CHECKS_EXIT FAKE_CHECKS_MSG
chk "refuse:gh pr checks failing" bash -c "[ $PRC = 1 ] && grep -q 'gh pr checks not green' '$T/pm.out' && ! grep -qE 'pr (edit|merge)' '$T/calls.log'"
base_ev r-nociml medium "$H"; pm_reset; ML=$(printf "ci failed\nno checks reported on the 'b' branch"); export FAKE_CHECKS_EXIT=1 FAKE_CHECKS_MSG="$ML"; pmrun "$E" "$R" 1 --no-ci; unset FAKE_CHECKS_EXIT FAKE_CHECKS_MSG
chk "refuse:--no-ci multi-line message" bash -c "[ $PRC = 1 ] && ! grep -qE 'pr (edit|merge)' '$T/calls.log'"
O=$T/ci; git clone -q "$T/origin.git" "$O"; mkdir -p "$O/.github/workflows"; echo x > "$O/.github/workflows/ci.yml"; git -C "$O" add -A; git -C "$O" commit -qm ci; git -C "$O" push -q origin main
base_ev r-nocisub medium "$H"; mkdir -p "$R/sub"; pm_reset; export FAKE_CHECKS_EXIT=1 FAKE_CHECKS_MSG="no checks reported on the 'b' branch"; pmrun "$E" "$R/sub" 1 --no-ci; unset FAKE_CHECKS_EXIT FAKE_CHECKS_MSG
chk "refuse:--no-ci from a subdir sees origin workflows" bash -c "[ $PRC = 1 ] && ! grep -qE 'pr (edit|merge)' '$T/calls.log'"
git -C "$O" rm -rq .github; git -C "$O" commit -qm noci; git -C "$O" push -q origin main; rm -rf "$O"
base_ev r-nociwf medium "$H"; mkdir -p "$R/.github/workflows"; pm_reset; export FAKE_CHECKS_EXIT=1 FAKE_CHECKS_MSG="no checks reported"; pmrun "$E" "$R" 1 --no-ci; unset FAKE_CHECKS_EXIT FAKE_CHECKS_MSG
chk "refuse:--no-ci in a worktree with workflows" bash -c "[ $PRC = 1 ] && ! grep -qE 'pr (edit|merge)' '$T/calls.log'"; rm -rf "$R/.github"
# --- raised from Low: pass with the logged Low plan+review, fail without the Low review
R0=$R H0=$H; R=$T/raised; git clone -q "$T/origin.git" "$R"; printf 'r\n' > "$R/pr.txt"; git -C "$R" add pr.txt
GIT_AUTHOR_DATE=2026-11-01T00:00:00Z GIT_COMMITTER_DATE=2026-11-01T00:00:00Z git -C "$R" commit -qm pr
H=$(git -C "$R" rev-parse HEAD)
raised() { local n=$1 drop=${2:-}; E=$T/$n; rm -rf "$E"; mkdir -p "$E"; local fs f
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: medium\n' > "$E/PLAN.md"; printf 'Tier: medium\n' > "$E/tier-recheck-$H.md"
  # realistic chronology: low_plan <= first_code (2026-11-01) <= low_review <= raised_plan <= raised_review
  row "$E" plan "$fs" low ok pass "" "ts=2026-10-30T00:00:00Z"; row "$E" review "$H" low ok pass "" "ts=2026-11-02T00:00:00Z"
  [ "$drop" = lowreview ] && delrows review && row "$E" review "$H" low ok pass "" "ts=2026-11-15T00:00:00Z"
  f=$(gf "$E" plan "$fs" pass '[]' medium); row "$E" plan "$fs" medium ok pass "$f" "facts_sha256=$fs" "ts=2026-11-05T00:00:00Z"
  f=$(gf "$E" review "$H" pass '[]' medium); rowb "$E" review "$H" medium ok pass "$f" "ts=2026-11-10T00:00:00Z"; }
# lowts EV TS: move only the Low review row (a pre-code Low review is not a valid raised-from-Low excuse).
lowts() { local p=$E/gates.log ts=$1
  jq -c --arg ts "$ts" 'if .gate=="review" and .tier=="low" then .ts=$ts else . end' "$p" > "$p.tmp" && mv "$p.tmp" "$p"
}
# barelow EV: forge bare Low rows (no T3 provenance); they must not excuse the chronology.
barelow() { local p=$E/gates.log
  jq -c 'if .tier=="low" then .engine="" | .provenance_mode="" | .route="" | .model="" | .account="" else . end' "$p" > "$p.tmp" && mv "$p.tmp" "$p"
}
# bareplan EV: clear only the Low plan's provenance, keeping a valid refusal.
bareplan() { local p=$E/gates.log
  jq -c 'if .gate=="plan" and .tier=="low" then .engine="" | .provenance_mode="" | .route="" | .model="" | .account="" else . end' "$p" > "$p.tmp" && mv "$p.tmp" "$p"
}
# droplowplan EV: remove the Low plan row so only the raised plan remains.
droplowplan() { local p=$E/gates.log
  jq -c 'select(.gate!="plan" or .tier!="low")' "$p" > "$p.tmp" && mv "$p.tmp" "$p"
}
# refusal EV [k=v ...]: append the row gate.sh logs when an agent-config change forces the tier up from Low.
AGENTCFG='agent config changed: tier must be at least medium'
refusal() { local ev=$1 n; shift; n=$((RS + 1)); RS=$n; local row kv k v parsed
  row=$(jq -cn --arg sid "child-$n" --arg reason "$AGENTCFG" --arg key "$H" \
    '{ts:"2026-11-03T00:00:00Z",engine:"t3-delegate",provenance_mode:"",gate:"review",tier:"low",round:1,key:$key,base_ref:"",base_sha:"",diff_sha256:"",head_sha:$key,facts_sha256:"",route:"",model:"",effort:"",session_id:$sid,parent_thread_id:"parent-1",account:"",driver_kind:"",input_tokens:0,output_tokens:0,cost_usd:0,verdict:"",status:"invalid",reason:$reason,file:"",file_sha256:""}')
  for kv in "$@"; do k=${kv%%=*}; v=${kv#*=}; parsed=$(json_or_string "$v")
    row=$(printf '%s' "$row" | jq -c --arg k "$k" --argjson v "$parsed" '.[$k]=$v'); done
  printf '%s\n' "$row" >> "$ev/gates.log"; }
# agentref EV TIER [k=v ...]: a Low->TIER raise excused by the gate.sh agent-config Low review refusal.
agentref() { local n=$1 target=$2; shift 2; E=$T/$n; rm -rf "$E"; mkdir -p "$E"; local fs f
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: %s\n' "$target" > "$E/PLAN.md"; printf 'Tier: %s\n' "$target" > "$E/tier-recheck-$H.md"
  row "$E" plan "$fs" low ok pass "" "ts=2026-10-30T00:00:00Z"
  refusal "$E" "$@"
  f=$(gf "$E" plan "$fs" pass '[]' "$target"); row "$E" plan "$fs" "$target" ok pass "$f" "facts_sha256=$fs" "ts=2026-11-05T00:00:00Z"
  f=$(gf "$E" review "$H" pass '[]' "$target"); rowb "$E" review "$H" "$target" ok pass "$f" "ts=2026-11-10T00:00:00Z"
  if [ "$target" = high ]; then f=$(gf "$E" security "$H" pass '[]' high); rowb "$E" security "$H" high ok pass "$f" "ts=2026-11-10T00:00:00Z"; fi; }
raised raised-ok; pm_reset; pmrun "$E" "$R" 1
chk "raised-from-Low passes" bash -c "[ $PRC = 0 ] && grep -q 'raised from Low' '$T/pm.out'"
raised raised-no lowreview; pm_reset; pmrun "$E" "$R" 1
chk "raised-from-Low without the Low review fails" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out'"
raised raised-pre; lowts 2026-10-31T00:00:00Z; pm_reset; pmrun "$E" "$R" 1
chk "refuse:pre-code Low review" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
raised raised-forged; barelow; pm_reset; pmrun "$E" "$R" 1
chk "refuse:forged bare Low rows" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out'"
# agent-config refusal substitutes for the Low review only when every identity field holds.
agentref raised-agent-medium medium; pm_reset; pmrun "$E" "$R" 1
chk "raised-from-Low agent-config refusal (Medium) passes" bash -c "[ $PRC = 0 ] && grep -q 'raised from Low' '$T/pm.out'"
agentref raised-agent-high high; pm_reset; pmrun "$E" "$R" 1
chk "raised-from-Low agent-config refusal (High) passes" bash -c "[ $PRC = 0 ] && grep -q 'raised from Low' '$T/pm.out'"
agentref raised-agent-reason medium reason=unrelated; pm_reset; pmrun "$E" "$R" 1
chk "refuse:agent-config refusal with an unrelated invalid reason" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
agentref raised-agent-pre medium ts=2026-10-31T00:00:00Z; pm_reset; pmrun "$E" "$R" 1
chk "refuse:pre-code agent-config refusal" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
agentref raised-agent-post medium ts=2026-11-06T00:00:00Z; pm_reset; pmrun "$E" "$R" 1
chk "refuse:post-raised-plan agent-config refusal" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
for spec in 'engine=""' 'key=""' 'session_id=""' 'parent_thread_id=""' 'session_id=parent-1'; do
  agentref "raised-agent-forged-${spec%%=*}" medium "$spec"; pm_reset; pmrun "$E" "$R" 1
  chk "refuse:forged bare agent-config refusal ($spec)" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out'"; done
agentref raised-agent-bareplan medium; bareplan; pm_reset; pmrun "$E" "$R" 1
chk "refuse:agent-config refusal with a bare Low plan" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out'"
agentref raised-agent-noplan medium; droplowplan; pm_reset; pmrun "$E" "$R" 1
chk "refuse:agent-config refusal without a Low plan" bash -c "[ $PRC = 1 ] && grep -q 'code before plan' '$T/pm.out'"
R=$R0 H=$H0
# --- epoch integrity: denied, ceiling, missing fresh plan, missing file
epoch_case() { base_ev "$1" high "$H"; local f
  f=$(gf "$E" epoch a pass '[]' high); row "$E" epoch a high ok pass "$f"
  f=$(gf "$E" epoch b fail '[]' high); row "$E" epoch b high ok fail "$f"; }
epoch_case r-denied; pm_reset; pmrun "$E" "$R" 1
chk "refuse:denied epoch" bash -c "[ $PRC = 1 ] && grep -q 'denied epoch' '$T/pm.out'"
base_ev r-ceiling high "$H"; for k in a b c; do f=$(gf "$E" epoch "$k" pass '[]' high); row "$E" epoch "$k" high ok pass "$f"; done
pm_reset; pmrun "$E" "$R" 1; chk "refuse:epoch ceiling over 2" bash -c "[ $PRC = 1 ] && grep -q 'max 2 per task' '$T/pm.out'"
base_ev r-epfail high "$H"; f=$(gf "$E" epoch a fail '[]' high); row "$E" epoch a high ok pass "$f"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:epoch record verdict fail despite a pass row" bash -c "[ $PRC = 1 ] && grep -q 'epoch record is missing, failing, or has an important finding' '$T/pm.out'"
base_ev r-epimp high "$H"; f=$(gf "$E" epoch b pass '[{"severity":"important","location":"x:1","failure_scenario":"s","evidence":"e"}]' high); row "$E" epoch b high ok pass "$f"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:epoch record with an important finding" bash -c "[ $PRC = 1 ] && grep -q 'epoch record is missing, failing, or has an important finding' '$T/pm.out'"
E=$T/r-noresh; rm -rf "$E"; mkdir -p "$E"; printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
printf 'Tier: high\n' > "$E/PLAN.md"; printf 'Tier: high\n' > "$E/tier-recheck-$H.md"
f=$(gf "$E" plan "$fs" pass '[]' high); row "$E" plan "$fs" high ok pass "$f" "facts_sha256=$fs"
f=$(gf "$E" epoch a pass '[]' high); row "$E" epoch a high ok pass "$f"
f=$(gf "$E" review "$H" pass '[]' high); rowb "$E" review "$H" high ok pass "$f"
f=$(gf "$E" security "$H" pass '[]' high); rowb "$E" security "$H" high ok pass "$f"
pm_reset; pmrun "$E" "$R" 1; chk "refuse:missing fresh plan after epoch" bash -c "[ $PRC = 1 ] && grep -q 'predates the epoch reset' '$T/pm.out'"
epoch_replan r-oc; jq -c --arg r "$(rt gate-tsv plan | sed -n 2p | cut -f2)" --arg m "$(rt gate-tsv plan | sed -n 2p | cut -f3)" --arg dk "$(rt gate-tsv plan | sed -n 2p | cut -f5)" '.route=$r | .model=$m | .driver_kind=$dk' "$E/gates.log" > "$E/g.tmp" && mv "$E/g.tmp" "$E/gates.log"; pm_reset; pmrun "$E" "$R" 1; chk "premerge accepts neon_opencode provenance on plan/review/security/epoch" test "$PRC" = 0
jq -c '.driver_kind="foreign-driver"' "$E/gates.log" > "$E/g.tmp" && mv "$E/g.tmp" "$E/gates.log"; pm_reset; pmrun "$E" "$R" 1; chk "premerge rejects neon_opencode with driver_kind mismatch" bash -c "[ $PRC = 1 ] && grep -q 'provenance' '$T/pm.out'"
# --- stray gate JSON and off-route / legacy impl rows
base_ev r-stray medium "$H"; printf '{}' > "$E/plan-other.json"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:stray gate JSON" bash -c "[ $PRC = 1 ] && grep -q 'not written by gate.sh: plan-other.json' '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
base_ev r-straycopy medium "$H"; cp "$E/review-$H.json" "$E/review-copy.json"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:gate file copied under a different basename" bash -c "[ $PRC = 1 ] && grep -q 'not written by gate.sh: review-copy.json' '$T/pm.out'"
base_ev r-impl medium "$H"; printf '{"route": "sonnet", "model": "claude-sonnet-5-5", "effort": "high", "status": "done"}\n' > "$E/impl.log"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:off-route impl.log" bash -c "[ $PRC = 1 ] && grep -q 'FAIL implementer log has an off-route row' '$T/pm.out'"
base_ev r-badts medium "$H"; printf '{"ts": "not-a-date", "route": "%s", "model": "%s", "effort": "%s", "status": "done", "step": "s", "round": 1}\n' "$IR" "$IM" "$IE" > "$E/impl.log"; pm_reset; pmrun "$E" "$R" 1
chk "refuse:unparseable done ts in impl.log" bash -c "[ $PRC = 1 ] && grep -q 'done implementation row has no parseable ts' '$T/pm.out'"
base_ev r-fallback medium "$H"; setrow review route provisional; pm_reset; pmrun "$E" "$R" 1
chk "refuse:legacy fallback/provisional route" bash -c "[ $PRC = 1 ] && grep -q 'review provenance' '$T/pm.out'"
# --- carry-forward: identical PR diff at a newer head carries; any diff change never does
advance_main() { git -C "$T/other" fetch -q origin main; git -C "$T/other" reset -q --hard origin/main; printf 'm\n' > "$T/other/$1"
  git -C "$T/other" add "$1"; git -C "$T/other" commit -qm "main $1"; git -C "$T/other" push -q origin main; }
git clone -q "$T/origin.git" "$T/other"
carry_case() { local n=$1 kind=${2:-} D=$T/$1 br=origin/main bs ds f fs x h; rm -rf "$D"; git clone -q "$T/origin.git" "$D"; printf 'pr\n' > "$D/pr.txt"
  git -C "$D" add pr.txt; git -C "$D" commit -qm pr; x=$(git -C "$D" rev-parse HEAD)
  if [ "$kind" = partial ]; then printf 'p0\n' > "$D/p0.txt"; git -C "$D" add p0.txt; git -C "$D" commit -qm p0; git -C "$D" update-ref refs/remotes/origin/tmp HEAD; br=origin/tmp; fi
  [ "$kind" = bin ] && printf 'a\000b' > "$D/bin.dat" && git -C "$D" add bin.dat && git -C "$D" commit -qm bin
  advance_main "$n.txt"; git -C "$D" fetch -q origin main; git -C "$D" merge -q -m merge origin/main
  h=$(git -C "$D" rev-parse HEAD); E=$T/$n-ev; rm -rf "$E"; mkdir -p "$E"
  printf 'facts\n' > "$E/facts.md"; fs=$(shasum -a 256 "$E/facts.md" | awk '{print $1}')
  printf 'Tier: medium\n' > "$E/PLAN.md"; printf 'Tier: medium\n' > "$E/tier-recheck-$h.md"
  f=$(gf "$E" plan "$fs" pass '[]' medium); row "$E" plan "$fs" medium ok pass "$f" "facts_sha256=$fs"
  bs=$(git -C "$D" merge-base "$br" "$x"); ds=$(git -C "$D" diff --no-color --full-index "$bs" "$x" | shasum -a 256 | awk '{print $1}')
  f=$(gf "$E" review "$x" pass '[]' medium); row "$E" review "$x" medium ok pass "$f" "base_ref=$br" "base_sha=$bs" "diff_sha256=$ds"
  CASE_E=$E CASE_D=$D CASE_X=$x CASE_H=$h; }
carry_case carry; : > "$T/calls.log"; echo "$CASE_H" > "$T/gh.head"; pmrun "$CASE_E" "$CASE_D" 1
chk "carry exits 0, prints CARRY, logs carry" bash -c "[ $PRC = 0 ] && grep -q 'CARRY review $CASE_X -> $CASE_H' '$T/pm.out' && grep -q '\"status\": \"carry\"' '$CASE_E/gates.log' && [ ! -e '$CASE_E/review-$CASE_H.json' ]"
carry_case carry-change; D=$CASE_D; printf 'changed\n' > "$D/pr.txt"; git -C "$D" commit -qam ch; h=$(git -C "$D" rev-parse HEAD)
printf 'Tier: medium\n' > "$CASE_E/tier-recheck-$h.md"; echo "$h" > "$T/gh.head"; : > "$T/calls.log"; pmrun "$CASE_E" "$D" 1
chk "carry refused after a content change" bash -c "[ $PRC = 1 ] && ! grep -q CARRY '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
carry_case carry-ws; D=$CASE_D; printf 'pr  \n' > "$D/pr.txt"; git -C "$D" commit -qam ws; h=$(git -C "$D" rev-parse HEAD)
printf 'Tier: medium\n' > "$CASE_E/tier-recheck-$h.md"; echo "$h" > "$T/gh.head"; : > "$T/calls.log"; pmrun "$CASE_E" "$D" 1
chk "carry refused after a whitespace-only change" bash -c "[ $PRC = 1 ] && ! grep -q CARRY '$T/pm.out'"
carry_case carry-bin bin; D=$CASE_D; printf 'a\000c' > "$D/bin.dat"; git -C "$D" commit -qam bin; h=$(git -C "$D" rev-parse HEAD)
printf 'Tier: medium\n' > "$CASE_E/tier-recheck-$h.md"; echo "$h" > "$T/gh.head"; : > "$T/calls.log"; pmrun "$CASE_E" "$D" 1
chk "carry refused after a binary change" bash -c "[ $PRC = 1 ] && ! grep -q CARRY '$T/pm.out'"
carry_case carry-part partial; : > "$T/calls.log"; echo "$CASE_H" > "$T/gh.head"; pmrun "$CASE_E" "$CASE_D" 1
chk "carry refused for a partial-base source" bash -c "[ $PRC = 1 ] && ! grep -q CARRY '$T/pm.out' && [ \$(grep -cE 'pr (edit|merge)' '$T/calls.log') = 0 ]"
carry_case carry-fail; f=$(gf "$CASE_E" review "$CASE_X" fail '[]' medium); sh=$(shasum -a 256 "$CASE_E/$f" | awk '{print $1}')
setrow review verdict fail; setrow review file_sha256 "$sh"; echo "$CASE_H" > "$T/gh.head"; : > "$T/calls.log"; pmrun "$CASE_E" "$CASE_D" 1
chk "fail on the same diff blocks carry" bash -c "[ $PRC = 1 ] && grep -q 'failed on this exact diff' '$T/pm.out' && ! grep -q CARRY '$T/pm.out'"
# --- EVID pruning: prunes only >14d STATUS: done siblings, never current/active/symlink ---
base_ev prune/cur medium "$H"; PR=$T/prune; mkdir -p "$PR/old-done" "$PR/new-done" "$PR/old-prog" "$PR/old-block" "$PR/old-noprog" "$PR/old-linkprog" "$PR/old-freshprog" "$PR/old-superseded" "$PR/old-git/.git" "$T/prune-target"
printf 'STATUS: done\n' > "$PR/old-done/PROGRESS.md"; printf 'STATUS: done\n' > "$PR/new-done/PROGRESS.md"; printf 'STATUS: done\n' > "$PR/cur/PROGRESS.md"
printf 'STATUS: in-progress\n' > "$PR/old-prog/PROGRESS.md"; printf 'STATUS: blocked external - wait\n' > "$PR/old-block/PROGRESS.md"; printf 'STATUS: done\n' > "$T/prune-target/PROGRESS.md"
printf 'STATUS: done\n' > "$PR/old-freshprog/PROGRESS.md"; printf 'STATUS: done\nSTATUS: in-progress\n' > "$PR/old-superseded/PROGRESS.md"; printf 'STATUS: done\n' > "$PR/old-git/PROGRESS.md"; ln -s "$T/prune-target/PROGRESS.md" "$PR/old-linkprog/PROGRESS.md"
ln -s "$T/prune-target" "$PR/link-done"; : > "$PR/cur/premerge-$H.txt"
touch -t 202501010000 "$PR/old-done" "$PR/old-done/PROGRESS.md" "$PR/old-prog" "$PR/old-prog/PROGRESS.md" "$PR/old-block" "$PR/old-block/PROGRESS.md" "$PR/old-noprog" "$PR/old-linkprog" "$PR/old-freshprog" "$PR/old-superseded" "$PR/old-superseded/PROGRESS.md" "$PR/old-git" "$PR/old-git/PROGRESS.md" "$PR/cur" "$PR/cur/PROGRESS.md" "$T/prune-target" "$T/prune-target/PROGRESS.md"
touch -h -t 202501010000 "$PR/old-linkprog/PROGRESS.md" "$PR/link-done"
pm_reset; pmrun "$E" "$R" 1
chk "prune: >14d STATUS: done sibling removed and logged; active/new/symlink/current kept" bash -c "[ $PRC = 0 ] && [ ! -e '$PR/old-done' ] && grep -qF 'INFO pruned 1 completed EVID dir(s) >14d' '$E/premerge-$H.txt' && [ -f '$PR/new-done/PROGRESS.md' ] && [ -f '$PR/old-prog/PROGRESS.md' ] && [ -f '$PR/old-block/PROGRESS.md' ] && [ -d '$PR/old-noprog' ] && [ -L '$PR/link-done' ] && [ -f '$T/prune-target/PROGRESS.md' ] && [ -f '$PR/cur/PROGRESS.md' ] && [ -L '$PR/old-linkprog/PROGRESS.md' ] && [ -f '$PR/old-freshprog/PROGRESS.md' ] && [ -f '$PR/old-superseded/PROGRESS.md' ] && [ -f '$PR/old-git/PROGRESS.md' ] && [ -d '$PR/old-git/.git' ]"
base_ev prune-fail/cur medium "$H"; PF=$T/prune-fail; mkdir -p "$PF/old-done"; printf 'STATUS: done\n' > "$PF/old-done/PROGRESS.md"; touch -t 202501010000 "$PF/old-done" "$PF/old-done/PROGRESS.md"
pm_reset; echo deadbeef > "$T/gh.head"; pmrun "$E" "$R" 1
chk "prune: failed premerge keeps completed sibling" bash -c "[ $PRC = 1 ] && [ -f '$PF/old-done/PROGRESS.md' ]"
printf '\n%s\n' "$([ $FAILED = 0 ] && echo 'PRE-MERGE TESTS PASSED' || echo 'PRE-MERGE TESTS FAILED')"
exit $FAILED
