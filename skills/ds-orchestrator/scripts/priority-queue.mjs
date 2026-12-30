#!/usr/bin/env node
// Deterministic preemptive priority scheduler & checkpoint manager (zero deps).
import fs from "node:fs";
import path from "node:path";
import process from "node:process";

const MAX_BYTES = 512 * 1024;
const RANKS = { P0: 0, P1: 1, P2: 2, P3: 3 };
const NAMES = ["P0", "P1", "P2", "P3"];
const STATUSES = new Set(["queued", "running", "paused_by_preemption", "completed", "blocked"]);
const SHA_RE = /^[0-9a-f]{40}$/;

const fail = (msg, code = 2) => { process.stderr.write(`${msg}\n`); process.exit(code); };
const emit = (obj, code = 0) => { process.stdout.write(`${JSON.stringify(obj)}\n`); process.exit(code); };

function parseArgs(argv) {
  const cmd = argv[0];
  if (!cmd || cmd.startsWith("-")) fail("usage: priority-queue.mjs <validate|plan|checkpoint|resume> --state <file> ...");
  const opts = {};
  for (let i = 1; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || i + 1 >= argv.length) fail(`invalid option: ${argv[i]}`);
    opts[argv[i].slice(2)] = argv[i + 1];
  }
  return { cmd, opts };
}

function parseMs(val, label) {
  const ms = typeof val === "number" ? val : /^\d+$/.test(String(val)) ? Number(val) : Date.parse(String(val));
  if (!Number.isFinite(ms)) fail(`invalid timestamp for ${label}`);
  return ms;
}

function readSafeJson(filePath) {
  if (!filePath) fail("missing --state");
  let st;
  try { st = fs.lstatSync(filePath); } catch (e) { fail(`cannot stat state: ${e.message}`); }
  if (st.isSymbolicLink() || !st.isFile() || st.size > MAX_BYTES) fail("state must be regular non-symlink <= 512 KiB");
  try { return JSON.parse(fs.readFileSync(filePath, "utf8")); } catch (e) { fail(`invalid JSON: ${e.message}`); }
}

function writeAtomicJson(filePath, data) {
  try { if (fs.lstatSync(filePath).isSymbolicLink()) fail("refusing symlink state target"); } catch {}
  const tmp = path.join(path.dirname(filePath), `.${path.basename(filePath)}.tmp.${process.pid}.${Date.now()}`);
  fs.writeFileSync(tmp, `${JSON.stringify(data, null, 2)}\n`, { encoding: "utf8", mode: 0o600 });
  fs.renameSync(tmp, filePath);
}

function derivePriority(t) {
  if (t.priority !== undefined) return t.priority in RANKS ? t.priority : fail(`invalid priority: ${t.priority}`);
  const s = t.context_signals || {};
  if (s.production_incident || s.launch_blocker || s.revenue_impact) return "P0";
  if (s.user_facing_bug || s.feature_value === "high") return "P1";
  return s.polish_only ? "P3" : "P2";
}

function validateState(s) {
  if (!s || typeof s !== "object" || s.schema_version !== 1 || !Array.isArray(s.tasks)) fail("invalid state schema");
  const c = { max_slots: 3, min_run_sec: 180, grace_progress_pct: 90, cooldown_sec: 300, age_boost_sec: 3600, ...(s.config || {}) };
  if (!Number.isInteger(c.max_slots) || c.max_slots < 1 || c.max_slots > 6) fail("max_slots must be 1..6");
  if (c.grace_progress_pct < 0 || c.grace_progress_pct > 100 || c.min_run_sec < 0 || c.cooldown_sec < 0 || c.age_boost_sec < 0) fail("invalid config bounds");
  const byId = new Map();
  for (const t of s.tasks) {
    if (!t || typeof t.id !== "string" || !t.id || typeof t.project_id !== "string" || !t.project_id) fail("task missing id/project_id");
    if (byId.has(t.id) || !STATUSES.has(t.status)) fail(`duplicate id or invalid status: ${t.id}`);
    derivePriority(t);
    parseMs(t.enqueued_at, `${t.id}.enqueued_at`);
    if (t.started_at) parseMs(t.started_at, `${t.id}.started_at`);
    const pct = t.progress_pct ?? 0;
    if (typeof pct !== "number" || pct < 0 || pct > 100) fail(`invalid progress_pct: ${t.id}`);
    for (const k of ["depends_on", "holds_locks", "needs_locks"]) if (t[k] !== undefined && !Array.isArray(t[k])) fail(`${t.id}.${k} must be array`);
    if (t.status === "paused_by_preemption" && (!t.checkpoint || typeof t.checkpoint !== "object")) fail(`${t.id} missing checkpoint`);
    if (t.checkpoint) {
      for (const f of ["branch", "worktree", "head_sha", "next_step", "saved_at", "preempted_by"]) if (typeof t.checkpoint[f] !== "string" || !t.checkpoint[f]) fail(`${t.id}.checkpoint.${f} required`);
      if (!SHA_RE.test(t.checkpoint.head_sha)) fail(`${t.id}.checkpoint.head_sha invalid 40-hex`);
    }
    byId.set(t.id, t);
  }
  const color = new Map();
  const dfs = (id) => {
    color.set(id, 1);
    for (const d of (byId.get(id)?.depends_on || [])) {
      if (!byId.has(d)) continue;
      if (color.get(d) === 1) fail(`dependency cycle: ${id} -> ${d}`);
      if (!color.get(d)) dfs(d);
    }
    color.set(id, 2);
  };
  for (const id of byId.keys()) if (!color.get(id)) dfs(id);
  return { config: c, byId };
}

function runPlan(s, opts) {
  const { config, byId } = validateState(s);
  const nowMs = opts.now ? parseMs(opts.now, "--now") : Date.now();
  const maxSlots = opts.slots ? Number(opts.slots) : config.max_slots;
  const minRun = opts["min-run"] ? Number(opts["min-run"]) : config.min_run_sec;
  const gracePct = opts["grace-pct"] ? Number(opts["grace-pct"]) : config.grace_progress_pct;
  if (!Number.isInteger(maxSlots) || maxSlots < 1 || maxSlots > 6) fail("invalid --slots");

  const base = new Map(), eff = new Map(), boostReason = new Map();
  for (const t of s.tasks) { const r = RANKS[derivePriority(t)]; base.set(t.id, r); eff.set(t.id, r); }
  for (let changed = true; changed;) {
    changed = false;
    for (const t of s.tasks) {
      if (t.status === "completed") continue;
      const tr = eff.get(t.id);
      for (const d of (t.depends_on || [])) {
        const dep = byId.get(d);
        if (dep && dep.status !== "completed" && tr < eff.get(d)) { eff.set(d, tr); boostReason.set(d, `depends_on:${t.id}`); changed = true; }
      }
      for (const lk of (t.needs_locks || [])) for (const h of s.tasks) {
        if (h.id !== t.id && (h.status === "running" || h.status === "paused_by_preemption") && (h.holds_locks || []).includes(lk) && tr < eff.get(h.id)) {
          eff.set(h.id, tr); boostReason.set(h.id, `holds_lock:${lk}:for:${t.id}`); changed = true;
        }
      }
    }
  }
  const inheritance_boosts = s.tasks.filter((t) => eff.get(t.id) < base.get(t.id))
    .map((t) => ({ task_id: t.id, from: NAMES[base.get(t.id)], to: NAMES[eff.get(t.id)], reason: boostReason.get(t.id) }));

  const running = s.tasks.filter((t) => t.status === "running");
  const activeLocks = new Map();
  for (const r of running) for (const lk of (r.holds_locks || [])) activeLocks.set(lk, r.id);
  const rankForOrder = (t) => {
    const r = eff.get(t.id);
    return config.age_boost_sec > 0 && r > 1 && (nowMs - parseMs(t.enqueued_at, "eq")) / 1000 >= config.age_boost_sec ? r - 1 : r;
  };
  const ready = s.tasks.filter((t) => (t.status === "queued" || t.status === "paused_by_preemption") &&
    (t.depends_on || []).every((d) => !byId.has(d) || byId.get(d).status === "completed"))
    .sort((a, b) => rankForOrder(a) - rankForOrder(b) || (a.status === "paused_by_preemption" ? 0 : 1) - (b.status === "paused_by_preemption" ? 0 : 1) ||
      parseMs(a.enqueued_at, "a") - parseMs(b.enqueued_at, "b") || a.id.localeCompare(b.id));

  const dispatch = [], remaining = [], claimedLocks = new Set(activeLocks.keys());
  let freeSlots = Math.max(0, maxSlots - running.length);
  for (const t of ready) {
    if (freeSlots > 0 && !(t.needs_locks || []).some((lk) => claimedLocks.has(lk))) {
      dispatch.push(t.id); freeSlots--;
      for (const lk of [...(t.holds_locks || []), ...(t.needs_locks || [])]) claimedLocks.add(lk);
    } else remaining.push(t);
  }

  const eligible = [], heldMap = new Map();
  for (const r of running) {
    const elapsed = r.started_at ? Math.max(0, (nowMs - parseMs(r.started_at, "st")) / 1000) : minRun;
    if ((r.progress_pct ?? 0) >= gracePct) heldMap.set(r.id, { task_id: r.id, reason: "near_completion_grace", retry_after_sec: null });
    else if ((r.preempt_count || 0) > 0 && elapsed < config.cooldown_sec) heldMap.set(r.id, { task_id: r.id, reason: "post_resume_cooldown", retry_after_sec: Math.ceil(config.cooldown_sec - elapsed) });
    else if (elapsed < minRun) heldMap.set(r.id, { task_id: r.id, reason: "min_run_window", retry_after_sec: Math.ceil(minRun - elapsed) });
    else eligible.push(r);
  }
  eligible.sort((a, b) => eff.get(b.id) - eff.get(a.id) || (a.progress_pct ?? 0) - (b.progress_pct ?? 0) ||
    parseMs(b.started_at || b.enqueued_at, "b") - parseMs(a.started_at || a.enqueued_at, "a") || b.id.localeCompare(a.id));

  const preemptions = [], dispatch_after_preempt = [], used = new Set(), held_by_hysteresis = [];
  for (const c of remaining) {
    const cr = eff.get(c.id);
    const victim = eligible.find((v) => !used.has(v.id) && cr < eff.get(v.id) &&
      !(c.needs_locks || []).some((lk) => activeLocks.has(lk) && activeLocks.get(lk) !== v.id));
    if (victim) {
      used.add(victim.id);
      preemptions.push({ victim_id: victim.id, challenger_id: c.id, victim_priority: NAMES[eff.get(victim.id)], challenger_priority: NAMES[cr] });
      dispatch_after_preempt.push(c.id);
    } else for (const [id, info] of heldMap) if (cr < eff.get(id) && !held_by_hysteresis.some((h) => h.task_id === id)) held_by_hysteresis.push({ ...info, challenger_id: c.id });
  }
  const effective_priorities = Object.fromEntries(s.tasks.map((t) => [t.id, NAMES[eff.get(t.id)]]));
  emit({ ok: true, now: new Date(nowMs).toISOString(), max_slots: maxSlots, running_count: running.length, free_slots: Math.max(0, maxSlots - running.length), effective_priorities, inheritance_boosts, dispatch, preemptions, dispatch_after_preempt, held_by_hysteresis });
}

const { cmd, opts } = parseArgs(process.argv.slice(2));
const state = readSafeJson(opts.state);
if (cmd === "validate") { validateState(state); emit({ ok: true, tasks: state.tasks.length }); }
else if (cmd === "plan") runPlan(state, opts);
else if (cmd === "checkpoint") {
  const { byId } = validateState(state);
  const t = byId.get(opts.id);
  if (!t || t.status !== "running") fail("checkpoint requires a running task --id");
  for (const k of ["branch", "worktree", "sha", "next-step", "preempted-by"]) if (!opts[k]) fail(`missing --${k}`);
  if (!SHA_RE.test(opts.sha)) fail("invalid 40-hex --sha");
  const nowIso = new Date(opts.now ? parseMs(opts.now, "--now") : Date.now()).toISOString();
  t.status = "paused_by_preemption"; t.preempt_count = (t.preempt_count || 0) + 1; t.last_preempted_at = nowIso;
  t.checkpoint = { branch: opts.branch, worktree: opts.worktree, head_sha: opts.sha, next_step: opts["next-step"], saved_at: nowIso, preempted_by: opts["preempted-by"] };
  state.history = [...(state.history || []).slice(-199), { event: "checkpoint", task_id: t.id, at: nowIso, preempted_by: opts["preempted-by"] }];
  writeAtomicJson(opts.state, state);
  emit({ ok: true, id: t.id, status: t.status, checkpoint: t.checkpoint });
} else if (cmd === "resume") {
  const { byId } = validateState(state);
  const t = byId.get(opts.id);
  if (!t || t.status !== "paused_by_preemption" || !t.checkpoint) fail("resume requires paused_by_preemption task with checkpoint");
  const nowIso = new Date(opts.now ? parseMs(opts.now, "--now") : Date.now()).toISOString();
  const checkpoint = { ...t.checkpoint };
  t.status = "running"; t.started_at = nowIso;
  state.history = [...(state.history || []).slice(-199), { event: "resume", task_id: t.id, at: nowIso }];
  writeAtomicJson(opts.state, state);
  emit({ ok: true, id: t.id, status: t.status, started_at: nowIso, checkpoint });
} else fail(`unknown subcommand: ${cmd}`);
