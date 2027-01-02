#!/usr/bin/env bash
# Deterministic cross-platform host-pressure gate with hysteresis for ds-orchestrator.
set -euo pipefail
export LC_ALL=C

active_local=""; prev_state=""; state_file=""; mock_json="${HOST_PRESSURE_MOCK_JSON:-}"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --active-local) active_local="${2:?missing --active-local}"; shift 2 ;;
    --prev-state) prev_state="${2:?missing --prev-state}"; shift 2 ;;
    --state-file) state_file="${2:?missing --state-file}"; shift 2 ;;
    --mock-json) mock_json="${2:?missing --mock-json}"; shift 2 ;;
    *) printf 'unknown option: %s\n' "$1" >&2; exit 2 ;;
  esac
done

json_field() {
  [ -n "$mock_json" ] || return 0
  printf '%s' "$mock_json" | awk -v k="\"$1\"[[:space:]]*:" '{
    if (!match($0, k)) next
    s = substr($0, RSTART + RLENGTH); sub(/^[[:space:]]*/, "", s)
    if (substr(s, 1, 1) == "\"") { s = substr(s, 2); sub(/".*$/, "", s); print s; exit }
    else { sub(/[^0-9.-].*$/, "", s); print s; exit }
  }'
}

pick_val() {
  if [ -n "$1" ]; then printf '%s' "$1"
  elif [ -n "$2" ]; then printf '%s' "$2"
  else json_field "$3"
  fi
}

active_local=$(pick_val "$active_local" "${HOST_PRESSURE_MOCK_ACTIVE_LOCAL:-}" active_local)
prev_state=$(pick_val "$prev_state" "${HOST_PRESSURE_MOCK_PREV_STATE:-}" prev_state)
load_ratio=$(pick_val "" "${HOST_PRESSURE_MOCK_LOAD_RATIO:-}" load_ratio)
load_1m=$(pick_val "" "${HOST_PRESSURE_MOCK_LOAD_1M:-}" load_1m)
ncpu=$(pick_val "" "${HOST_PRESSURE_MOCK_NCPU:-}" ncpu)
mem_free_pct=$(pick_val "" "${HOST_PRESSURE_MOCK_MEM_FREE_PCT:-}" mem_free_pct)
swap_used_mb=$(pick_val "" "${HOST_PRESSURE_MOCK_SWAP_USED_MB:-}" swap_used_mb)
thermal_limit=$(pick_val "" "${HOST_PRESSURE_MOCK_THERMAL_LIMIT:-}" thermal_limit)
heavy_procs=$(pick_val "" "${HOST_PRESSURE_MOCK_HEAVY_PROCS:-}" heavy_procs)
ram_gb=$(pick_val "" "${HOST_PRESSURE_MOCK_RAM_GB:-}" ram_gb)
disk_free_gb=$(pick_val "" "${HOST_PRESSURE_MOCK_DISK_FREE_GB:-}" disk_free_gb); disk_busy_pct=$(pick_val "" "${HOST_PRESSURE_MOCK_DISK_BUSY_PCT:-}" disk_busy_pct)
disk_queue_len=$(pick_val "" "${HOST_PRESSURE_MOCK_DISK_QUEUE_LEN:-}" disk_queue_len); cpu_pct=$(pick_val "" "${HOST_PRESSURE_MOCK_CPU_PCT:-}" cpu_pct); free_ram_gb=$(pick_val "" "${HOST_PRESSURE_MOCK_FREE_RAM_GB:-}" free_ram_gb)

if [ -z "$prev_state" ] && [ -n "$state_file" ] && [ -r "$state_file" ]; then
  prev_state=$(tr -d '[:space:]' < "$state_file")
fi
prev_state=$(printf '%s' "${prev_state:-GREEN}" | tr '[:lower:]' '[:upper:]')
active_local="${active_local:-0}"
os_name=$(uname -s 2>/dev/null || printf 'unknown')

need_probe=0
for v in "$mem_free_pct" "$swap_used_mb" "$thermal_limit" "$ram_gb" "$disk_free_gb"; do [ -z "$v" ] && need_probe=1; done
if [ -z "$load_ratio" ] && { [ -z "$load_1m" ] || [ -z "$ncpu" ]; }; then need_probe=1; fi

if [ "$need_probe" -eq 1 ]; then
  case "$os_name" in
    Darwin)
      [ -z "$ncpu" ] && ncpu=$(sysctl -n hw.ncpu 2>/dev/null || printf '4')
      [ -z "$ram_gb" ] && ram_gb=$(sysctl -n hw.memsize 2>/dev/null | awk '{printf "%d", ($1/1073741824)+0.5}' || true)
      [ -z "$load_1m" ] && load_1m=$(sysctl -n vm.loadavg 2>/dev/null | awk '{gsub(/[{}]/,""); print $1}' || true)
      if [ -z "$mem_free_pct" ]; then
        mem_free_pct=$(memory_pressure -Q 2>/dev/null | awk -F: '/percentage/ {gsub(/[^0-9]/,"",$2); print $2; exit}' || true)
        if [ -z "$mem_free_pct" ]; then
          mem_bytes=$(sysctl -n hw.memsize 2>/dev/null || printf '0')
          mem_free_pct=$(vm_stat 2>/dev/null | awk -v tot="$mem_bytes" '
            /page size of/ { match($0, /[0-9]+/); ps=substr($0, RSTART, RLENGTH)+0 }
            /Pages (free|inactive|speculative):/ { gsub(/\./,"",$NF); p+=$NF+0 }
            END { if (tot>0 && ps>0) printf "%d", (p*ps*100)/tot; else print 50 }' || true)
        fi
      fi
      if [ -z "$swap_used_mb" ]; then
        swap_used_mb=$(sysctl -n vm.swapusage 2>/dev/null | awk '{
          for (i=1; i<=NF; i++) if ($i=="used") {
            v=$(i+2); u=substr(v,length(v),1); n=substr(v,1,length(v)-1)+0
            if (u=="G") printf "%d", n*1024; else if (u=="K") printf "%d", n/1024; else printf "%d", n
          }}' || true)
      fi
      if [ -z "$thermal_limit" ]; then
        thermal_limit=$(pmset -g therm 2>/dev/null | awk -F= '/CPU_Speed_Limit/ {gsub(/[^0-9]/,"",$2); print $2; exit}' || true)
      fi
      [ -z "$disk_free_gb" ] && disk_free_gb=$(df -Pk . 2>/dev/null | awk 'NR==2{printf "%.1f", $4/1048576}' || true)
      ;;
    Linux)
      [ -z "$ncpu" ] && ncpu=$(nproc 2>/dev/null || grep -c '^processor' /proc/cpuinfo 2>/dev/null || printf '4')
      if [ -z "$load_1m" ] && [ -r /proc/loadavg ]; then load_1m=$(awk '{print $1}' /proc/loadavg); fi
      if [ -r /proc/meminfo ]; then
        read -r _ram _free _swap <<EOF
$(awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2;ha=1} /^MemFree:/{f=$2} /^SwapTotal:/{st=$2} /^SwapFree:/{sf=$2}
  END { av=(ha?a:f); printf "%d %d %d", (t>0?(t/1048576)+0.5:16), (t>0?(av*100)/t:50), ((st-sf)>0?(st-sf)/1024:0) }' /proc/meminfo)
EOF
        [ -z "$ram_gb" ] && ram_gb="$_ram"
        [ -z "$mem_free_pct" ] && mem_free_pct="$_free"
        [ -z "$swap_used_mb" ] && swap_used_mb="$_swap"
      fi
      [ -z "$disk_free_gb" ] && disk_free_gb=$(df -Pk . 2>/dev/null | awk 'NR==2{printf "%.1f", $4/1048576}' || true)
      ;;
    MINGW*|MSYS*|CYGWIN*)
      [ -z "$ncpu" ] && ncpu="${NUMBER_OF_PROCESSORS:-4}"
      if command -v powershell.exe >/dev/null 2>&1; then
        ps_out=$(powershell.exe -NoProfile -Command '$o=Get-CimInstance Win32_OperatingSystem;$c=(Get-CimInstance Win32_Processor|Measure-Object -Property LoadPercentage -Average).Average;$q=(Get-CimInstance Win32_PerfFormattedData_PerfOS_System -ErrorAction SilentlyContinue).ProcessorQueueLength;$p=(Get-CimInstance Win32_PageFileUsage|Measure-Object -Property CurrentUsage -Sum).Sum;$dr=Get-PSDrive C -ErrorAction SilentlyContinue;$df=if($dr){[math]::Round($dr.Free/1GB,1)}else{-1};$io=Get-CimInstance Win32_PerfFormattedData_PerfDisk_LogicalDisk -ErrorAction SilentlyContinue|Where-Object{$_.Name -eq "C:"}|Select-Object -First 1;$db=if($io){[int]$io.PercentDiskTime}else{-1};$dq=if($io){[int]$io.CurrentDiskQueueLength}else{-1};$n=[int]$env:NUMBER_OF_PROCESSORS;if($n -le 0){$n=4};$r=[math]::Round($o.TotalVisibleMemorySize/1048576);$fr=[math]::Round($o.FreePhysicalMemory/1048576,1);$f=if($o.TotalVisibleMemorySize -gt 0){[math]::Floor(($o.FreePhysicalMemory*100)/$o.TotalVisibleMemorySize)}else{50};$cp=if($null -ne $c){[int][math]::Round($c)}else{-1};$l=if($null -ne $c){[math]::Round(($c/100.0)+(([double]$q)/$n),2)}else{0.25};$s=if($null -ne $p){[int]$p}else{0};$hp=0;if("'"$heavy_procs"'" -eq ""){$pat="(^|[/\\ \t])(workerd|vitest|playwright|chromium|cargo|rustc|vite|esbuild|lighthouse|tsc|svelte-check)(\.exe|\.cmd|\.js)?([ \t]|$)|--headless";$hp=(Get-CimInstance Win32_Process|Where-Object{($_.Name+" "+$_.CommandLine) -match $pat -and ($_.CommandLine -notmatch "host-pressure")}|Measure-Object).Count};Write-Output "$r $f $l $s $hp $df $db $dq $cp $fr"' 2>/dev/null | tr -d '\r' | tail -n 1 || true)
        if [ -n "$ps_out" ]; then
          read -r _ram _free _lr _sw _hp _df _db _dq _cp _fr <<EOF
$ps_out
EOF
          [ -z "$ram_gb" ] && ram_gb="$_ram"
          [ -z "$mem_free_pct" ] && mem_free_pct="$_free"
          if [ -z "$load_ratio" ] && [ -z "$load_1m" ]; then load_ratio="$_lr"; fi
          [ -z "$swap_used_mb" ] && swap_used_mb="$_sw"
          [ -z "$heavy_procs" ] && heavy_procs="${_hp:-0}"
          [ -z "$disk_free_gb" ] && disk_free_gb="${_df:--1}"; [ -z "$disk_busy_pct" ] && disk_busy_pct="${_db:--1}"
          [ -z "$disk_queue_len" ] && disk_queue_len="${_dq:--1}"; [ -z "$cpu_pct" ] && cpu_pct="${_cp:--1}"; [ -z "$free_ram_gb" ] && free_ram_gb="${_fr:--1}"
        fi
      fi
      ;;
  esac
fi

if [ -z "$heavy_procs" ]; then
  pat='(^|[/[:space:]])(workerd|vitest|playwright|chromium|cargo|rustc|vite|esbuild|lighthouse|tsc|svelte-check)(\.js)?([[:space:]]|$)|--headless'
  heavy_procs=$( (ps -eo comm=,args= 2>/dev/null || true) | awk -v p="$pat" '{l=tolower($0)} l ~ p && l !~ /host-pressure|awk/ {c++} END{print c+0}')
fi

ram_gb="${ram_gb:-16}"; mem_free_pct="${mem_free_pct:-50}"; swap_used_mb="${swap_used_mb:-0}"
thermal_limit="${thermal_limit:-100}"; heavy_procs="${heavy_procs:-0}"
disk_free_gb="${disk_free_gb:--1}"; disk_busy_pct="${disk_busy_pct:--1}"; disk_queue_len="${disk_queue_len:--1}"
cpu_pct="${cpu_pct:--1}"; free_ram_gb="${free_ram_gb:--1}"
if [ -z "$load_ratio" ]; then
  load_ratio=$(awk -v l="${load_1m:-0}" -v n="${ncpu:-4}" 'BEGIN{l+=0; n+=0; if (n<=0) n=4; printf "%.2f", l/n}')
fi

result=$(awk -v lr="$load_ratio" -v mf="$mem_free_pct" -v sw="$swap_used_mb" \
  -v th="$thermal_limit" -v hp="$heavy_procs" -v al="$active_local" -v rg="$ram_gb" \
  -v df="$disk_free_gb" -v db="$disk_busy_pct" -v dq="$disk_queue_len" -v cp="$cpu_pct" -v fr="$free_ram_gb" -v prev="$prev_state" '
  function add(r) { reasons = (reasons == "" ? "\"" r "\"" : reasons ",\"" r "\"") }
  BEGIN {
    lr+=0; mf+=0; sw+=0; th+=0; hp+=0; al+=0; rg+=0; df+=0; db+=0; dq+=0; cp+=0; fr+=0; reasons=""; red=0; yel=0
    if (fr < 0 && rg > 0 && mf >= 0) fr = (rg * mf) / 100.0
    dio=(db<0 && dq<0 ? "UNKNOWN" : (db>=85 || dq>=5 ? "RED" : (db>=65 || dq>=3 ? "YELLOW" : "GREEN")))
    dpr=(df>=0 && df<30 ? "true" : "false"); dfl=(df>=0 && df<15 ? "true" : "false")
    if (lr >= 1.15 || cp >= 85) { red=1; add(cp>=85 ? "cpu_pct>=85" : "load_ratio>=1.15") }
    if (mf < 15 || (fr>=0 && fr<4 && rg>=16)) { red=1; add(mf<15 ? "mem_free_pct<15" : "free_ram_gb<4") }
    if (sw >= 6144) { red=1; add("swap_used_mb>=6144") }
    if (th < 75)    { red=1; add("thermal_limit<75") }
    if (al >= 4)    { red=1; add("active_local>=4") }
    if (dfl=="true"){ red=1; add("disk_free_gb<15") }
    if (dio=="RED") { red=1; add("disk_io_saturated") }
    if (lr >= 0.70) { yel=1; if (!red) add("load_ratio>=0.70") }
    if (mf < 25)    { yel=1; if (!red) add("mem_free_pct<25") }
    if (sw >= 2048) { yel=1; if (!red) add("swap_used_mb>=2048") }
    if (th < 90)    { yel=1; if (!red) add("thermal_limit<90") }
    if (rg <= 16 && al >= 2) { yel=1; if (!red) add("ram<=16gb_active_local>=2") }
    if (rg > 16 && al >= 3)  { yel=1; if (!red) add("ram>16gb_active_local>=3") }
    if (hp >= 4)    { yel=1; if (!red) add("heavy_procs>=4") }
    if (dio=="YELLOW") { yel=1; if (!red) add("disk_io_elevated") }
    if (red) { state="RED" }
    else if (prev == "RED") {
      if (lr <= 0.90 && mf >= 20 && sw < 4096 && th >= 80) { state="YELLOW"; if (reasons == "") add("recovered_from_red") }
      else { state="RED"; reasons=""; add("hysteresis_hold_red") }
    } else if (yel) { state="YELLOW" }
    else if (prev == "YELLOW") {
      if (lr <= 0.55 && mf >= 30 && sw < 1536 && hp <= 2 && th >= 95) { state="GREEN" }
      else { state="YELLOW"; add("hysteresis_hold_yellow") }
    } else { state="GREEN" }
    action = (state == "RED" ? "freeze_local" : (state == "YELLOW" ? "offload_remote" : "balanced"))
    printf "{\"state\":\"%s\",\"action\":\"%s\",\"load_ratio\":%.2f,\"cpu_pct\":%d,\"mem_free_pct\":%d,\"free_ram_gb\":%.1f,\"swap_used_mb\":%d,\"thermal_limit\":%d,\"heavy_procs\":%d,\"active_local\":%d,\"ram_gb\":%d,\"disk_free_gb\":%.1f,\"disk_busy_pct\":%d,\"disk_queue_len\":%d,\"disk_io_state\":\"%s\",\"disk_prune_required\":%s,\"disk_floor_blocked\":%s,\"reasons\":[%s]}\n", \
      state, action, lr, cp, mf, fr, sw, th, hp, al, rg, df, db, dq, dio, dpr, dfl, reasons
  }')

if [ -n "$state_file" ]; then
  mkdir -p "$(dirname "$state_file")"
  new_state=$(printf '%s' "$result" | awk -F'"' '{print $4}')
  tmp_file="${state_file}.tmp.$$"
  printf '%s\n' "$new_state" > "$tmp_file" && mv -f "$tmp_file" "$state_file"
fi
printf '%s\n' "$result"
