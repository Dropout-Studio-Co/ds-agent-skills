#!/usr/bin/env node
// Deterministic preemptive priority scheduler & checkpoint manager (zero deps).
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";

const MAX_BYTES = 512 * 1024, MAX_DATE_MS = 8.64e15;
const RANKS = Object.assign(Object.create(null), { P0: 0, P1: 1, P2: 2, P3: 3 });
const NAMES = ["P0", "P1", "P2", "P3"], SHA_RE = /^[0-9a-f]{40}$/;
const STATUSES = new Set(["queued", "running", "paused_by_preemption", "completed", "blocked"]);
const fail = (m, c = 2) => { process.stderr.write(`${m}\n`); process.exit(c); };
const emit = (o, c = 0) => { process.stdout.write(`${JSON.stringify(o)}\n`); process.exit(c); };
const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
const isFin = (v) => typeof v === "number" && Number.isFinite(v);
const parseNumOpt = (raw, fb, lbl) => { if (raw === undefined) return fb; if (typeof raw !== "string" || !raw.trim()) fail(`invalid ${lbl}`); return Number(raw); };

function parseArgs(argv) {
  const cmd = argv[0];
  if (!cmd || cmd.startsWith("-")) fail("usage: priority-queue.mjs <validate|plan|checkpoint|resume> --state <file> ...");
  const opts = Object.create(null);
  for (let i = 1; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || i + 1 >= argv.length) fail(`invalid option: ${argv[i]}`);
    opts[argv[i].slice(2)] = argv[i + 1];
  }
  return { cmd, opts };
}

function parseMs(val, label) {
  if (typeof val !== "number" && typeof val !== "string") fail(`invalid timestamp for ${label}`);
  if (typeof val === "string" && !val.trim()) fail(`invalid timestamp for ${label}`);
  const ms = typeof val === "number" ? val : /^-?\d+$/.test(val.trim()) ? Number(val.trim()) : Date.parse(val);
  if (!Number.isFinite(ms) || Math.abs(ms) > MAX_DATE_MS) fail(`invalid timestamp for ${label}`);
  return ms;
}

function readSafeJson(filePath) {
  if (!filePath) fail("missing --state");
  let fd;
  try {
    const lst = fs.lstatSync(filePath);
    if (lst.isSymbolicLink() || !lst.isFile() || lst.size > MAX_BYTES) fail("state must be regular non-symlink <= 512 KiB");
    fd = fs.openSync(filePath, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0) | (fs.constants.O_NONBLOCK || 0));
    const st = fs.fstatSync(fd);
    if (!st.isFile() || st.size > MAX_BYTES) fail("state must be regular non-symlink <= 512 KiB");
    return JSON.parse(fs.readFileSync(fd, "utf8"));
  } catch (e) { fail(`cannot read state: ${e.message}`); } finally { if (fd !== undefined) try { fs.closeSync(fd); } catch {} }
}

function writeAtomicJson(filePath, data) {
  const payload = `${JSON.stringify(data, null, 2)}\n`;
  if (Buffer.byteLength(payload, "utf8") > MAX_BYTES) fail("serialized state exceeds 512 KiB");
  try { if (fs.lstatSync(filePath).isSymbolicLink()) fail("refusing symlink state target"); }
  catch (e) { if (e.code !== "ENOENT") fail(`cannot stat target: ${e.message}`); }
  const tmp = path.join(path.dirname(filePath), `.${path.basename(filePath)}.tmp.${process.pid}.${crypto.randomBytes(8).toString("hex")}`);
  try { fs.writeFileSync(tmp, payload, { encoding: "utf8", mode: 0o600, flag: "wx" }); fs.renameSync(tmp, filePath); }
  catch (e) { try { fs.unlinkSync(tmp); } catch {} fail(`atomic write failed: ${e.message}`); }
}

function derivePriority(t) {
  if (t.priority !== undefined) return typeof t.priority === "string" && Object.hasOwn(RANKS, t.priority) ? t.priority : fail(`invalid priority: ${t.priority}`);
  const s = isObj(t.context_signals) ? t.context_signals : {};
  if (s.production_incident || s.launch_blocker || s.revenue_impact) return "P0";
  if (s.user_facing_bug || s.feature_value === "high") return "P1";
  return s.polish_only ? "P3" : "P2";
}

function validateState(s) {
  if (!isObj(s) || s.schema_version !== 1 || !Array.isArray(s.tasks)) fail("invalid state schema");
  if ((s.config !== undefined && !isObj(s.config)) || (s.history !== undefined && !Array.isArray(s.history))) fail("invalid config/history");
  const c = { max_slots: 3, min_run_sec: 180, grace_progress_pct: 90, cooldown_sec: 300, age_boost_sec: 3600, ...(s.config || {}) };
  if (!Number.isInteger(c.max_slots) || c.max_slots < 1 || c.max_slots > 6) fail("max_slots must be 1..6");
  for (const k of ["min_run_sec", "cooldown_sec", "age_boost_sec"]) if (!isFin(c[k]) || c[k] < 0) fail(`invalid config.${k}`);
  if (!isFin(c.grace_progress_pct) || c.grace_progress_pct < 0 || c.grace_progress_pct > 100) fail("invalid config.grace_progress_pct");
  const byId = new Map();
  for (const t of s.tasks) {
    if (!isObj(t) || typeof t.id !== "string" || !t.id || typeof t.project_id !== "string" || !t.project_id || byId.has(t.id) || !STATUSES.has(t.status)) fail(`invalid task: ${t?.id}`);
    derivePriority(t); parseMs(t.enqueued_at, `${t.id}.enqueued_at`);
    if (t.started_at != null) parseMs(t.started_at, `${t.id}.started_at`);
    const pct = t.progress_pct ?? 0;
    if (!isFin(pct) || pct < 0 || pct > 100) fail(`invalid progress_pct: ${t.id}`);
    if (t.preempt_count !== undefined && (!Number.isInteger(t.preempt_count) || t.preempt_count < 0)) fail(`invalid preempt_count: ${t.id}`);
    for (const k of ["depends_on", "holds_locks", "needs_locks"]) if (t[k] !== undefined && !Array.isArray(t[k])) fail(`${t.id}.${k} must be array`);
    if (t.status === "paused_by_preemption" && !isObj(t.checkpoint)) fail(`${t.id} missing checkpoint`);
    if (t.checkpoint != null) {
      if (!isObj(t.checkpoint) || !SHA_RE.test(t.checkpoint.head_sha || "")) fail(`${t.id}.checkpoint invalid`);
      for (const f of ["branch", "worktree", "head_sha", "next_step", "saved_at", "preempted_by"]) if (typeof t.checkpoint[f] !== "string" || !t.checkpoint[f]) fail(`${t.id}.checkpoint.${f} required`);
    }
    byId.set(t.id, t);
  }
  const color = new Map();
  const dfs = (id) => {
    color.set(id, 1);
    for (const d of (byId.get(id)?.depends_on || [])) { if (!byId.has(d)) continue; if (color.get(d) === 1) fail(`dependency cycle: ${id} -> ${d}`); if (!color.get(d)) dfs(d); }
    color.set(id, 2);
  };
  for (const id of byId.keys()) if (!color.get(id)) dfs(id);
  return { config: c, byId };
}

function runPlan(s, opts) {
  const { config, byId } = validateState(s);
  const nowMs = opts.now !== undefined ? parseMs(opts.now, "--now") : Date.now();
  const maxSlots = parseNumOpt(opts.slots, config.max_slots, "--slots");
  const minRun = parseNumOpt(opts["min-run"], config.min_run_sec, "--min-run");
  const gracePct = parseNumOpt(opts["grace-pct"], config.grace_progress_pct, "--grace-pct");
  if (!Number.isInteger(maxSlots) || maxSlots < 1 || maxSlots > 6 || !isFin(minRun) || minRun < 0 || !isFin(gracePct) || gracePct < 0 || gracePct > 100) fail("invalid plan numeric option");

  const base = new Map(), eff = new Map(), boostReason = new Map();
  for (const t of s.tasks) { const r = RANKS[derivePriority(t)]; base.set(t.id, r); eff.set(t.id, r); }
  for (let ch = true; ch;) {
    ch = false;
    for (const t of s.tasks) {
      if (t.status === "completed") continue;
      const tr = eff.get(t.id);
      for (const d of (t.depends_on || [])) { const dep = byId.get(d); if (dep && dep.status !== "completed" && tr < eff.get(d)) { eff.set(d, tr); boostReason.set(d, `depends_on:${t.id}`); ch = true; } }
      for (const lk of (t.needs_locks || [])) for (const h of s.tasks) if (h.id !== t.id && (h.status === "running" || h.status === "paused_by_preemption") && (h.holds_locks || []).includes(lk) && tr < eff.get(h.id)) {
        eff.set(h.id, tr); boostReason.set(h.id, `holds_lock:${lk}:for:${t.id}`); ch = true;
      }
    }
  }
  const inheritance_boosts = s.tasks.filter((t) => eff.get(t.id) < base.get(t.id)).map((t) => ({ task_id: t.id, from: NAMES[base.get(t.id)], to: NAMES[eff.get(t.id)], reason: boostReason.get(t.id) }));
  const running = s.tasks.filter((t) => t.status === "running"), claimedLocks = new Map();
  for (const h of s.tasks) if (h.status === "running" || h.status === "paused_by_preemption") for (const lk of (h.holds_locks || [])) claimedLocks.set(lk, h.id);
  const rankOrd = (t) => { const r = eff.get(t.id); return config.age_boost_sec > 0 && r > 1 && (nowMs - parseMs(t.enqueued_at, "eq")) / 1000 >= config.age_boost_sec ? r - 1 : r; };
  const ready = s.tasks.filter((t) => (t.status === "queued" || t.status === "paused_by_preemption") && (t.depends_on || []).every((d) => !byId.has(d) || byId.get(d).status === "completed"))
    .sort((a, b) => rankOrd(a) - rankOrd(b) || (a.status === "paused_by_preemption" ? 0 : 1) - (b.status === "paused_by_preemption" ? 0 : 1) || parseMs(a.enqueued_at, "a") - parseMs(b.enqueued_at, "b") || a.id.localeCompare(b.id));

  const dispatch = [], remaining = [];
  let freeSlots = Math.max(0, maxSlots - running.length);
  for (const t of ready) {
    if (freeSlots > 0 && !(t.needs_locks || []).some((lk) => claimedLocks.has(lk) && claimedLocks.get(lk) !== t.id)) {
      dispatch.push(t.id); freeSlots--;
      for (const lk of [...(t.holds_locks || []), ...(t.needs_locks || [])]) claimedLocks.set(lk, t.id);
    } else remaining.push(t);
  }

  const eligible = [], heldMap = new Map();
  for (const r of running) {
    const elapsed = r.started_at ? Math.max(0, (nowMs - parseMs(r.started_at, "st")) / 1000) : Math.max(minRun, config.cooldown_sec);
    if ((r.progress_pct ?? 0) >= gracePct) heldMap.set(r.id, { task_id: r.id, reason: "near_completion_grace", retry_after_sec: null });
    else if ((r.preempt_count || 0) > 0 && elapsed < config.cooldown_sec) heldMap.set(r.id, { task_id: r.id, reason: "post_resume_cooldown", retry_after_sec: Math.ceil(config.cooldown_sec - elapsed) });
    else if (elapsed < minRun) heldMap.set(r.id, { task_id: r.id, reason: "min_run_window", retry_after_sec: Math.ceil(minRun - elapsed) });
    else eligible.push(r);
  }
  eligible.sort((a, b) => eff.get(b.id) - eff.get(a.id) || (a.progress_pct ?? 0) - (b.progress_pct ?? 0) || parseMs(b.started_at || b.enqueued_at, "b") - parseMs(a.started_at || a.enqueued_at, "a") || b.id.localeCompare(a.id));

  const preemptions = [], dispatch_after_preempt = [], used = new Set(), held_by_hysteresis = [];
  let excess = Math.max(0, running.length - maxSlots);
  for (const c of remaining) {
    if (freeSlots > 0) continue;
    const cr = eff.get(c.id), cands = eligible.filter((v) => !used.has(v.id) && cr < eff.get(v.id));
    const need = excess + 1;
    const lockOk = (vs) => !(c.needs_locks || []).some((lk) => claimedLocks.has(lk) && claimedLocks.get(lk) !== c.id && !vs.some((v) => claimedLocks.get(lk) === v.id));
    const chosen = cands.length >= need ? cands.slice(0, need) : null;
    if (chosen && lockOk(chosen)) {
      for (const v of chosen) { used.add(v.id); preemptions.push({ victim_id: v.id, challenger_id: c.id, victim_priority: NAMES[eff.get(v.id)], challenger_priority: NAMES[cr] }); }
      excess = 0;
      for (const lk of [...(c.holds_locks || []), ...(c.needs_locks || [])]) claimedLocks.set(lk, c.id);
      dispatch_after_preempt.push(c.id);
    } else if (!(c.needs_locks || []).some((lk) => claimedLocks.has(lk) && claimedLocks.get(lk) !== c.id && !heldMap.has(claimedLocks.get(lk)))) {
      for (const [id, info] of heldMap) if (cr < eff.get(id) && !held_by_hysteresis.some((h) => h.task_id === id)) held_by_hysteresis.push({ ...info, challenger_id: c.id });
    }
  }
  emit({ ok: true, now: new Date(nowMs).toISOString(), max_slots: maxSlots, running_count: running.length, free_slots: Math.max(0, maxSlots - running.length), effective_priorities: Object.fromEntries(s.tasks.map((t) => [t.id, NAMES[eff.get(t.id)]])), inheritance_boosts, dispatch, preemptions, dispatch_after_preempt, held_by_hysteresis });
}

const { cmd, opts } = parseArgs(process.argv.slice(2));
const state = readSafeJson(opts.state);
if (cmd === "validate") { validateState(state); emit({ ok: true, tasks: state.tasks.length }); }
else if (cmd === "plan") runPlan(state, opts);
else if (cmd === "checkpoint") {
  const { byId } = validateState(state), t = byId.get(opts.id);
  if (!t || t.status !== "running") fail("checkpoint requires a running task --id");
  for (const k of ["branch", "worktree", "sha", "next-step", "preempted-by"]) if (!opts[k]) fail(`missing --${k}`);
  if (!SHA_RE.test(opts.sha)) fail("invalid 40-hex --sha");
  const nowIso = new Date(opts.now !== undefined ? parseMs(opts.now, "--now") : Date.now()).toISOString();
  t.status = "paused_by_preemption"; t.preempt_count = (t.preempt_count || 0) + 1; t.last_preempted_at = nowIso;
  t.checkpoint = { branch: opts.branch, worktree: opts.worktree, head_sha: opts.sha, next_step: opts["next-step"], saved_at: nowIso, preempted_by: opts["preempted-by"] };
  state.history = [...(state.history || []).slice(-199), { event: "checkpoint", task_id: t.id, at: nowIso, preempted_by: opts["preempted-by"] }];
  writeAtomicJson(opts.state, state); emit({ ok: true, id: t.id, status: t.status, checkpoint: t.checkpoint });
} else if (cmd === "resume") {
  const { byId } = validateState(state), t = byId.get(opts.id);
  if (!t || t.status !== "paused_by_preemption" || !t.checkpoint) fail("resume requires paused_by_preemption task with checkpoint");
  const nowIso = new Date(opts.now !== undefined ? parseMs(opts.now, "--now") : Date.now()).toISOString(), checkpoint = { ...t.checkpoint };
  t.status = "running"; t.started_at = nowIso;
  state.history = [...(state.history || []).slice(-199), { event: "resume", task_id: t.id, at: nowIso }];
  writeAtomicJson(opts.state, state); emit({ ok: true, id: t.id, status: t.status, started_at: nowIso, checkpoint });
} else fail(`unknown subcommand: ${cmd}`);
