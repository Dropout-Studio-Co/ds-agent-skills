#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";

const PRE_PRUNE_GB = 30, FLOOR_GB = 15, LOCAL_CAP = 2, REMOTE_MIN = 1, REMOTE_MAX = 4, UNKNOWN_CAP = 2;
const CPU_CEIL = 85, RAM_FLOOR_GB = 4, DEFAULT_COOLDOWN_SEC = 15;
const UI_RE = /\b(ui|browser|playwright|visual|lighthouse|screenshot|css|a11y|responsive|frontend)\b/i;
const arg = (a, f, d = "") => { const i = a.indexOf(f); return i >= 0 && i + 1 < a.length ? a[i + 1] : d; };
const readJson = (r) => !r ? {} : (r.trim()[0] === "{" || r.trim()[0] === "[" ? JSON.parse(r) : JSON.parse(fs.readFileSync(r, "utf8")));

function atomicWrite(p, data) {
  fs.mkdirSync(path.dirname(p), { recursive: true });
  const t = `${p}.tmp.${process.pid}.${Date.now()}`;
  fs.writeFileSync(t, JSON.stringify(data, null, 2) + "\n", "utf8");
  fs.renameSync(t, p);
}

function loadMetrics(p) {
  if (!p || !fs.existsSync(p)) return { schema_version: 1, runs: [] };
  try { const d = JSON.parse(fs.readFileSync(p, "utf8")); return { schema_version: 1, runs: Array.isArray(d.runs) ? d.runs : [] }; }
  catch { return { schema_version: 1, runs: [] }; }
}

function segmentStats(runs, hostId) {
  const out = {};
  for (const r of runs.filter((x) => !hostId || x.host_id === hostId)) {
    const tc = r.task_class || "bulk_backend", k = `${r.host_id}:${tc}`;
    const b = (out[k] ||= { host_id: r.host_id, task_class: tc, count: 0, passed: 0, dur: 0, retries: 0 });
    b.count += 1; if (r.passed_first_pass) b.passed += 1;
    b.dur += Number(r.duration_sec || 0); b.retries += Number(r.retries || 0);
  }
  return Object.fromEntries(Object.entries(out).map(([k, b]) => [k, {
    host_id: b.host_id, task_class: b.task_class, count: b.count,
    first_pass_rate: Number((b.passed / b.count).toFixed(3)),
    avg_duration_sec: Number((b.dur / b.count).toFixed(1)),
    avg_retries: Number((b.retries / b.count).toFixed(2)),
  }]));
}

function evaluateDynamicCap(host, metrics) {
  const active = Number(host.active_writers || 0);
  const cpu = host.cpu_pct === undefined || host.cpu_pct === null ? -1 : Number(host.cpu_pct);
  const ram = host.free_ram_gb === undefined || host.free_ram_gb === null ? -1 : Number(host.free_ram_gb);
  const df = host.disk_free_gb === undefined || host.disk_free_gb === null ? -1 : Number(host.disk_free_gb);
  const dio = String(host.disk_io_state || "UNKNOWN").toUpperCase();
  const cooldown = Number(host.admission_cooldown_sec ?? DEFAULT_COOLDOWN_SEC);
  const sinceLaunch = host.seconds_since_last_launch === undefined ? 999 : Number(host.seconds_since_last_launch);
  const pruneReq = df >= 0 && df < PRE_PRUNE_GB;

  if (df >= 0 && df < FLOOR_GB) return { cap: 0, backpressure: true, prune_required: true, reason: "disk_floor_blocked" };
  if (dio === "RED") return { cap: 0, backpressure: true, prune_required: pruneReq, reason: "disk_io_red" };
  if (cpu >= CPU_CEIL) return { cap: 0, backpressure: true, prune_required: pruneReq, reason: "cpu_ceiling_breached" };
  if (ram >= 0 && ram < RAM_FLOOR_GB) return { cap: 0, backpressure: true, prune_required: pruneReq, reason: "free_ram_floor_breached" };

  const telemetryUnknown = cpu < 0 || ram < 0 || df < 0 || dio === "UNKNOWN";
  if (telemetryUnknown) {
    return { cap: UNKNOWN_CAP, backpressure: active >= UNKNOWN_CAP, prune_required: pruneReq, reason: "unknown_telemetry_failsafe_2" };
  }

  const recent = (metrics.runs || []).filter((x) => x.host_id === host.id).slice(-3);
  const ioReg = recent.some((x) => Boolean(x.io_failure));
  if (ioReg || dio === "YELLOW" || cpu >= 70 || ram < 6) {
    const cap = Math.max(REMOTE_MIN, Math.min(2, active));
    return { cap: Math.max(2, cap), backpressure: active >= 2, prune_required: pruneReq, reason: ioReg ? "recent_io_failure_hold_2" : "pressure_caution_hold_2" };
  }
  if (active >= 2 && sinceLaunch < cooldown) {
    return { cap: active, backpressure: true, prune_required: pruneReq, reason: "admission_hysteresis_hold" };
  }
  const nextCap = Math.min(REMOTE_MAX, Math.max(REMOTE_MIN, active + 1));
  return { cap: REMOTE_MAX, target_admit: nextCap, backpressure: active >= REMOTE_MAX, prune_required: pruneReq, reason: "dynamic_pressure_green_scale_up" };
}

function classifyTask(input) {
  if (input.task_class === "ui_browser" || input.task_class === "bulk_backend") return input.task_class;
  const text = Array.isArray(input.task_hints) ? input.task_hints.join(" ") : String(input.task_hints || "");
  return UI_RE.test(text) ? "ui_browser" : "bulk_backend";
}

function selectHost(input, metrics) {
  const taskClass = classifyTask(input);
  const local = input.local_host || { id: "local", active_writers: 0, pressure_state: "GREEN" };
  const localCap = Math.min(Number(local.max_writers || LOCAL_CAP), LOCAL_CAP);
  const localAvail = local.pressure_state !== "RED" && Number(local.active_writers || 0) < localCap;
  const skipped = [];
  if (taskClass === "ui_browser") {
    return {
      selected_host: localAvail ? local.id : null, fallback_used: false, task_class: taskClass,
      effective_max_writers: localCap, prune_required: false, action: localAvail ? "dispatch" : "queue",
      skipped: localAvail ? [] : [{ id: local.id, reason: local.pressure_state === "RED" ? "local_pressure_red" : "local_writer_cap_reached" }],
    };
  }
  for (const r of input.remote_hosts || []) {
    if (!r.reachable) { skipped.push({ id: r.id, reason: "unreachable" }); continue; }
    const ev = evaluateDynamicCap(r, metrics);
    if (ev.backpressure || Number(r.active_writers || 0) >= ev.cap) {
      skipped.push({ id: r.id, reason: ev.reason, cap: ev.cap, prune_required: ev.prune_required });
      continue;
    }
    return {
      selected_host: r.id, fallback_used: false, task_class: taskClass,
      effective_max_writers: ev.cap, scale_reason: ev.reason, prune_required: ev.prune_required,
      action: ev.prune_required ? "prune_then_dispatch" : "dispatch", skipped,
    };
  }
  return {
    selected_host: localAvail ? local.id : null, fallback_used: true, task_class: taskClass,
    effective_max_writers: localCap, prune_required: skipped.some((s) => s.prune_required),
    action: localAvail ? "dispatch" : "queue",
    skipped: localAvail ? skipped : [...skipped, { id: local.id, reason: local.pressure_state === "RED" ? "local_pressure_red" : "local_writer_cap_reached" }],
  };
}

function acquireLock(lockFile, staleSec) {
  fs.mkdirSync(path.dirname(lockFile), { recursive: true });
  const create = () => { const fd = fs.openSync(lockFile, "wx"); fs.writeFileSync(fd, JSON.stringify({ pid: process.pid, ts: Date.now() }) + "\n"); fs.closeSync(fd); return true; };
  try { return create(); } catch (e) {
    if (e.code !== "EEXIST") throw e;
    try {
      const info = JSON.parse(fs.readFileSync(lockFile, "utf8"));
      if ((Date.now() - Number(info.ts || 0)) / 1000 >= staleSec) { fs.unlinkSync(lockFile); return create(); }
    } catch { fs.unlinkSync(lockFile); return create(); }
    return false;
  }
}

function prunePlan(input, lockFile, staleSec) {
  if (lockFile && !acquireLock(lockFile, staleSec)) return { lock_acquired: false, pruned_candidates: [], skipped_protected: [], reason: "prune_lock_busy" };
  const prot = new Set((input.protected_worktrees || []).map((p) => path.normalize(String(p)).toLowerCase()));
  const pruned = [], skipped = [];
  for (const wt of input.worktrees || []) {
    const norm = path.normalize(String(wt.path || "")).toLowerCase();
    if (!norm || prot.has(norm) || wt.active) { skipped.push({ path: wt.path, reason: "active_or_protected" }); continue; }
    if (wt.dirty) { skipped.push({ path: wt.path, reason: "dirty_uncommitted" }); continue; }
    if (!wt.merged) { skipped.push({ path: wt.path, reason: "unmerged_branch" }); continue; }
    pruned.push(wt.path);
  }
  return { lock_acquired: true, pruned_candidates: pruned, skipped_protected: skipped };
}

function checkShell(osName, cmd) {
  if (!/^win/i.test(osName || "")) return { safe: true, os: osName, hazards: [], recommendation: "ok" };
  const hazards = [];
  if (/(^|[^&])&&([^&]|$)/.test(cmd)) hazards.push("powershell_5_1_unsupported_and_and");
  if (/(^|[^|])\|\|([^|]|$)/.test(cmd)) hazards.push("powershell_5_1_unsupported_or_or");
  if (/(^|[;\s])export\s+[A-Za-z_][A-Za-z0-9_]*=/.test(cmd)) hazards.push("posix_export_syntax");
  if (/\brm\s+-rf\b/.test(cmd)) hazards.push("posix_rm_rf_alias_hazard");
  return { safe: hazards.length === 0, os: osName, hazards, recommendation: hazards.length ? "Use Git Bash or separate PowerShell statements with $LASTEXITCODE checks." : "ok" };
}

const [cmd, ...rest] = process.argv.slice(2);
const mf = arg(rest, "--metrics-file");
if (cmd === "select-host") {
  console.log(JSON.stringify(selectHost(readJson(arg(rest, "--input")), loadMetrics(mf))));
} else if (cmd === "record-run") {
  if (!mf) { console.error("missing --metrics-file"); process.exit(2); }
  const run = readJson(arg(rest, "--json")), m = loadMetrics(mf);
  m.runs.push({ ...run, ts: run.ts || new Date().toISOString() });
  atomicWrite(mf, m);
  console.log(JSON.stringify({ host_id: run.host_id, segmented_stats: segmentStats(m.runs, run.host_id) }));
} else if (cmd === "evaluate-cap") {
  const host = readJson(arg(rest, "--host-json") || JSON.stringify({ id: arg(rest, "--host") }));
  console.log(JSON.stringify({ host_id: host.id, ...evaluateDynamicCap(host, loadMetrics(mf)), segmented_stats: segmentStats(loadMetrics(mf).runs, host.id) }));
} else if (cmd === "prune-plan") {
  console.log(JSON.stringify(prunePlan(readJson(arg(rest, "--input")), arg(rest, "--lock-file"), Number(arg(rest, "--stale-lock-sec", "600")))));
} else if (cmd === "prune-unlock") {
  const lf = arg(rest, "--lock-file"); if (lf && fs.existsSync(lf)) fs.unlinkSync(lf);
  console.log(JSON.stringify({ unlocked: true }));
} else if (cmd === "check-shell") {
  console.log(JSON.stringify(checkShell(arg(rest, "--os", "win32"), arg(rest, "--cmd"))));
} else {
  console.error("usage: device-router.mjs <select-host|record-run|evaluate-cap|prune-plan|prune-unlock|check-shell>");
  process.exit(2);
}
