#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";

const PRE_PRUNE_GB = 30, FLOOR_GB = 15, LOCAL_CAP = 2, BASE_CAP = 2, MAX_CAP = 3;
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

function median(ns) {
  const s = ns.filter((n) => typeof n === "number" && Number.isFinite(n)).sort((a, b) => a - b);
  if (!s.length) return 0;
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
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

function evaluateCap(metrics, hostId) {
  const runs = (metrics.runs || []).filter((r) => r.host_id === hostId && (r.task_class || "bulk_backend") === "bulk_backend");
  const basePre = median(runs.filter((r) => Number(r.concurrent_writers || 1) === 1 && r.pre_push_test_sec > 0).map((r) => Number(r.pre_push_test_sec)));
  const recent = runs.filter((r) => Number(r.concurrent_writers || 1) >= 2).slice(-5);
  const regressed = recent.some((r) => Boolean(r.io_failure) || Number(r.disk_busy_pct ?? -1) >= 85 || Number(r.disk_queue_len ?? -1) > 4 || (basePre > 0 && Number(r.pre_push_test_sec || 0) > basePre * 1.25));
  const verified = recent.filter((r) => {
    const b = Number(r.disk_busy_pct ?? -1), q = Number(r.disk_queue_len ?? -1);
    return b >= 0 && q >= 0 && !r.io_failure && r.passed_first_pass && b < 80 && q <= 2 && (basePre <= 0 || Number(r.pre_push_test_sec || 0) <= basePre * 1.25);
  });
  const promoted = !regressed && verified.length >= 3;
  return {
    host_id: hostId, effective_max_writers: promoted ? MAX_CAP : BASE_CAP, promotion_eligible: promoted,
    verified_multi_writer_runs: verified.length, baseline_pre_push_sec: basePre || null,
    reason: regressed ? "io_or_prepush_regression_hold_2" : promoted ? "verified_multi_writer_io_ok_promote_3" : "need_3_verified_multi_writer_runs",
    segmented_stats: segmentStats(metrics.runs || [], hostId),
  };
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
    const df = Number(r.disk_free_gb ?? -1), pruneReq = df >= 0 && df < PRE_PRUNE_GB;
    if (df >= 0 && df < FLOOR_GB) { skipped.push({ id: r.id, reason: "disk_floor_blocked", prune_required: true }); continue; }
    if (String(r.disk_io_state || "GREEN").toUpperCase() === "RED") { skipped.push({ id: r.id, reason: "disk_io_red" }); continue; }
    const cap = evaluateCap(metrics, r.id).effective_max_writers;
    if (Number(r.active_writers || 0) >= cap) { skipped.push({ id: r.id, reason: "remote_writer_cap_reached", cap }); continue; }
    return { selected_host: r.id, fallback_used: false, task_class: taskClass, effective_max_writers: cap, prune_required: pruneReq, action: pruneReq ? "prune_then_dispatch" : "dispatch", skipped };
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
  console.log(JSON.stringify(evaluateCap(m, run.host_id)));
} else if (cmd === "evaluate-cap") {
  console.log(JSON.stringify(evaluateCap(loadMetrics(mf), arg(rest, "--host"))));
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
