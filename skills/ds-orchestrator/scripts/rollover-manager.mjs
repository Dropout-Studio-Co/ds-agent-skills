#!/usr/bin/env node
// Zero-touch lossless ORCHESTRATOR thread rollover engine (zero deps).
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";

const MAX_BYTES = 512 * 1024, MAX_DATE_MS = 8.64e15, SHA256_RE = /^[0-9a-f]{64}$/;
const RANKS = Object.assign(Object.create(null), { P0: 0, P1: 1, P2: 2, P3: 3 });
const ROLLOVER_STATUSES = new Set(["active", "draining", "handing_off", "rolled_over"]), SETTLE_MODES = new Set(["audit-and-finish", "audit-only"]);
const DOMAIN_KEYS = ["active_decisions_and_constraints", "active_child_threads_local_and_multi_device", "pending_callbacks", "git_worktrees_and_diffs", "active_temp_artifact_leases", "queued_prompts_and_priority_order", "settle_gates"];
const STATE_KEYS = new Set(["schema_version", "generation", "updated_at", "last_rollover_at", "rollover_status", "owner_thread_id", "state_checksum", "archived_threads", "circuit_breaker", "rollover_history", ...DOMAIN_KEYS]);
const OPEN_RO = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0) | (fs.constants.O_NONBLOCK || 0);
const fail = (m, c = 2) => { process.stderr.write(`${m}\n`); process.exit(c); };
const emit = (o, c = 0) => { process.stdout.write(`${JSON.stringify(o)}\n`); process.exit(c); };
const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v), isNonEmpty = (v) => typeof v === "string" && v.trim().length > 0;
const parseNum = (raw, lbl) => { if (typeof raw !== "string" || !raw.trim()) fail(`invalid ${lbl}`); const n = Number(raw); if (!Number.isFinite(n) || n < 0) fail(`invalid ${lbl}`); return n; };
const parseIntMin = (raw, min, lbl) => { const n = Number(raw); if (!Number.isInteger(n) || n < min) fail(`invalid ${lbl}`); return n; };
const pidAlive = (p) => { try { process.kill(p, 0); return true; } catch (e) { if (e.code === "ESRCH") return false; if (e.code === "EPERM") return true; throw e; } };
const canon = (v) => Array.isArray(v) ? v.map(canon) : isObj(v) ? Object.fromEntries(Object.keys(v).sort().map((k) => [k, canon(v[k])])) : v;
const payloadChecksum = (s) => crypto.createHash("sha256").update(JSON.stringify(canon(Object.fromEntries(DOMAIN_KEYS.map((k) => [k, s[k]]))))).digest("hex");
function parseArgs(argv) {
  const cmd = argv[0]; if (!cmd || cmd.startsWith("-")) fail("usage: rollover-manager.mjs <validate|check-trigger|lock-acquire|lock-release|checkpoint|queue-prompt|build-handoff|verify-parity|commit|abort> ...");
  const opts = Object.create(null);
  for (let i = 1; i < argv.length; i += 2) { if (!argv[i].startsWith("--") || i + 1 >= argv.length) fail(`invalid option: ${argv[i]}`); opts[argv[i].slice(2)] = argv[i + 1]; }
  return { cmd, opts };
}
function parseMs(val, lbl) {
  if (val === undefined) return Date.now();
  if (typeof val !== "number" && typeof val !== "string") fail(`invalid timestamp: ${lbl}`);
  const s = typeof val === "string" ? val.trim() : val; if (s === "") fail(`invalid timestamp: ${lbl}`);
  const ms = typeof s === "number" ? s : /^-?\d+$/.test(s) ? Number(s) : Date.parse(s);
  if (!Number.isFinite(ms) || Math.abs(ms) > MAX_DATE_MS) fail(`invalid timestamp: ${lbl}`);
  return ms;
}
function readSafeJsonStrict(filePath, lbl = "file") {
  if (!filePath) throw new Error(`missing ${lbl} path`);
  if (filePath === "-") {
    const chunks = [], buf = Buffer.allocUnsafe(16384); let total = 0;
    for (;;) { const n = fs.readSync(0, buf, 0, buf.length, null); if (n <= 0) break; total += n; if (total > MAX_BYTES) throw new Error(`${lbl} exceeds 512 KiB`); chunks.push(Buffer.from(buf.subarray(0, n))); }
    return JSON.parse(Buffer.concat(chunks, total).toString("utf8"));
  }
  let fd;
  try {
    const lst = fs.lstatSync(filePath);
    if (lst.isSymbolicLink() || !lst.isFile() || lst.size > MAX_BYTES) throw new Error(`${lbl} must be regular non-symlink <= 512 KiB`);
    fd = fs.openSync(filePath, OPEN_RO); const st = fs.fstatSync(fd);
    if (!st.isFile() || st.size > MAX_BYTES) throw new Error(`${lbl} must be regular file <= 512 KiB`);
    return JSON.parse(fs.readFileSync(fd, "utf8"));
  } finally { if (fd !== undefined) try { fs.closeSync(fd); } catch {} }
}
const readSafeJson = (p, l = "file") => { try { return readSafeJsonStrict(p, l); } catch (e) { fail(`cannot read ${l}: ${e.message}`); } };
function writeAtomicJson(filePath, data) {
  const payload = `${JSON.stringify(data, null, 2)}\n`;
  if (Buffer.byteLength(payload, "utf8") > MAX_BYTES) fail("serialized state exceeds 512 KiB");
  try { if (fs.lstatSync(filePath).isSymbolicLink()) fail("refusing symlink target"); } catch (e) { if (e.code !== "ENOENT") fail(`cannot stat target: ${e.message}`); }
  fs.mkdirSync(path.dirname(path.resolve(filePath)), { recursive: true });
  const tmp = path.join(path.dirname(filePath), `.${path.basename(filePath)}.tmp.${process.pid}.${crypto.randomBytes(6).toString("hex")}`);
  try { fs.writeFileSync(tmp, payload, { encoding: "utf8", mode: 0o600, flag: "wx" }); fs.renameSync(tmp, filePath); }
  catch (e) { try { fs.unlinkSync(tmp); } catch {} fail(`atomic write failed: ${e.message}`); }
}
function validateState(s, requireChecksum = true) {
  if (!isObj(s) || s.schema_version !== 1 || !isNonEmpty(s.owner_thread_id) || !isNonEmpty(s.updated_at) || !ROLLOVER_STATUSES.has(s.rollover_status)) fail("invalid rollover state header");
  if (!Number.isInteger(s.generation) || s.generation < 0) fail("invalid generation");
  for (const k of DOMAIN_KEYS.slice(0, 6)) if (!Array.isArray(s[k])) fail(`missing array field: ${k}`);
  const g = s.settle_gates;
  if (!isObj(g) || !SETTLE_MODES.has(g.mode) || g.parent_auto_settle !== false || !Array.isArray(g.pending_children) || !Array.isArray(g.deferrals) || !Number.isInteger(g.compounding_signals_count) || g.compounding_signals_count < 0) fail("invalid settle_gates");
  if (s.circuit_breaker !== undefined) { const mr = s.circuit_breaker?.max_retries ?? 2; if (!Number.isInteger(mr) || mr < 1 || mr > 2) fail("circuit_breaker.max_retries must be 1..2"); }
  if (requireChecksum && (!isNonEmpty(s.state_checksum) || !SHA256_RE.test(s.state_checksum))) fail("invalid state_checksum");
  const expected = payloadChecksum(s); return { expected, checksumMatch: s.state_checksum === expected };
}
const isLockStale = (cur, nowMs) => !isObj(cur) || !isNonEmpty(cur.owner_thread_id) || !cur.lease_expires_at || nowMs > parseMs(cur.lease_expires_at, "lease") || !Number.isInteger(cur.pid) || cur.pid < 1 || !pidAlive(cur.pid);
function acquireLock(lockPath, owner, leaseSec, gen, pid, nowMs) {
  if (!lockPath || !isNonEmpty(owner)) fail("lock-acquire requires --lock and --owner");
  fs.mkdirSync(path.dirname(path.resolve(lockPath)), { recursive: true });
  const rec = { owner_thread_id: owner, pid, generation: gen, acquired_at: new Date(nowMs).toISOString(), lease_expires_at: new Date(nowMs + leaseSec * 1000).toISOString() }, reclaimPath = `${lockPath}.reclaim`;
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const fd = fs.openSync(lockPath, fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_WRONLY, 0o600);
      try { fs.writeFileSync(fd, `${JSON.stringify(rec)}\n`, "utf8"); } finally { fs.closeSync(fd); }
      return { ok: true, lock: rec };
    } catch (e) {
      if (e.code !== "EEXIST") fail(`lock-acquire failed: ${e.message}`);
      let cur; try { cur = readSafeJsonStrict(lockPath, "lock"); } catch { cur = null; }
      if (!isLockStale(cur, nowMs)) return cur.owner_thread_id === owner ? { ok: true, lock: cur, reentrant: true } : { ok: false, reason: "lock_held", holder: cur };
      let rfd;
      try { rfd = fs.openSync(reclaimPath, fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_WRONLY, 0o600); try { if (isLockStale(readSafeJsonStrict(lockPath, "lock"), nowMs)) fs.unlinkSync(lockPath); } catch { try { fs.unlinkSync(lockPath); } catch {} } }
      catch { return { ok: false, reason: "lock_contention" }; }
      finally { if (rfd !== undefined) { try { fs.closeSync(rfd); } catch {} try { fs.unlinkSync(reclaimPath); } catch {} } }
    }
  }
  return { ok: false, reason: "lock_contention" };
}
function assertLockHeld(lockPath, owner, nowMs) {
  let lk; try { lk = readSafeJsonStrict(lockPath, "lock"); } catch { emit({ ok: false, reason: "lock_unreadable" }, 1); }
  if (isLockStale(lk, nowMs) || lk.owner_thread_id !== owner) emit({ ok: false, reason: "lock_owner_or_lease_invalid", holder: lk?.owner_thread_id || null }, 1);
}
function releaseLock(lockPath, owner) {
  if (!lockPath || !isNonEmpty(owner)) fail("lock-release requires --lock and --owner");
  try { fs.lstatSync(lockPath); } catch (e) { if (e.code === "ENOENT") return { ok: true, released: false }; fail(`cannot stat lock: ${e.message}`); }
  const cur = readSafeJson(lockPath, "lock");
  if (cur.owner_thread_id !== owner) return { ok: false, reason: "owner_mismatch", holder: cur.owner_thread_id };
  fs.unlinkSync(lockPath); return { ok: true, released: true };
}
function checkTrigger(opts) {
  const active = parseNum(opts["active-tokens"], "--active-tokens"), win = parseNum(opts["context-window"], "--context-window");
  if (win <= 0) fail("--context-window must be > 0");
  const compactions = parseNum(opts.compactions ?? "0", "--compactions"), inFlight = parseNum(opts["in-flight-children"] ?? "0", "--in-flight-children"), nowMs = parseMs(opts.now, "--now"), ratio = active / win, reasons = [], ignored = [];
  if (active >= 250000) reasons.push(active >= 300000 ? "active_tokens>=300k" : "active_tokens>=250k");
  if (ratio >= 0.25) reasons.push(ratio >= 0.30 ? "context_ratio>=30%" : "context_ratio>=25%");
  if (compactions >= 2) reasons.push("compactions>=2");
  if (opts["cumulative-tokens"] !== undefined) ignored.push("cumulative_tokens");
  if (opts["elapsed-sec"] !== undefined) ignored.push("wall_clock_time");
  let blocked_by = null;
  if (opts.state && fs.existsSync(opts.state)) {
    const s = readSafeJson(opts.state, "state"), cb = s.circuit_breaker || {};
    if (s.last_rollover_at && (nowMs - parseMs(s.last_rollover_at, "last_rollover_at")) < (cb.min_cooldown_sec ?? 600) * 1000) blocked_by = "rollover_cooldown";
    const recent = (s.rollover_history || []).filter((h) => h.event === "commit" && (nowMs - parseMs(h.at, "hist")) < 3600000).length;
    if (!blocked_by && recent >= (cb.max_generations_per_hour ?? 4)) blocked_by = "rollover_loop_cap";
  }
  const triggered = reasons.length > 0, urgent = active >= 300000 || ratio >= 0.30 || compactions >= 2, should_rollover = triggered && !blocked_by;
  const timing = !should_rollover ? "none" : inFlight === 0 ? "immediate" : urgent ? "drain_old_thread" : "wait_wave_boundary";
  emit({ ok: true, should_rollover, preserve_warm_cache: !triggered, blocked_by, timing, active_tokens: active, context_window: win, context_ratio: Number(ratio.toFixed(4)), compactions, reasons, ignored_signals: ignored });
}
function buildHandoff(opts) {
  const s = readSafeJson(opts.state, "state"), { checksumMatch } = validateState(s);
  if (!checksumMatch) emit({ ok: false, reason: "state_checksum_mismatch" }, 1);
  const cap = parseNum(opts["cap-tokens"] ?? "15000", "--cap-tokens");
  if (cap <= 0 || cap > 15000) fail("--cap-tokens must be 1..15000");
  const rawRefs = opts["raw-log-refs"] ? opts["raw-log-refs"].split(",").map((x) => x.trim()).filter(Boolean) : [];
  const base = { schema_version: 1, generation: s.generation, owner_thread_id: s.owner_thread_id, state_checksum: s.state_checksum, rollover_boundary: { preserve_temp_artifact_leases: true, skip_full_settlement_cleanup: true, skip_full_compounding_pass: true }, raw_log_refs: rawRefs, ...Object.fromEntries(DOMAIN_KEYS.map((k) => [k, structuredClone(s[k])])) };
  const tokens = Math.ceil(Buffer.byteLength(JSON.stringify(base), "utf8") / 4);
  if (tokens > cap) emit({ ok: false, reason: "handoff_cap_exceeded", estimated_tokens: tokens, cap_tokens: cap }, 1);
  emit({ ok: true, estimated_tokens: tokens, cap_tokens: cap, state_checksum: s.state_checksum, handoff_payload: base });
}

const { cmd, opts } = parseArgs(process.argv.slice(2));
if (cmd === "check-trigger") checkTrigger(opts);
else if (cmd === "lock-acquire") { const r = acquireLock(opts.lock, opts.owner, parseNum(opts["lease-sec"] ?? "120", "--lease-sec"), parseIntMin(opts.generation ?? 0, 0, "--generation"), parseIntMin(opts.pid ?? process.ppid, 1, "--pid"), parseMs(opts.now, "--now")); emit(r, r.ok ? 0 : 1); }
else if (cmd === "lock-release") { const r = releaseLock(opts.lock, opts.owner); emit(r, r.ok ? 0 : 1); }
else if (cmd === "validate") { const s = readSafeJson(opts.state, "state"), { expected, checksumMatch } = validateState(s); emit({ ok: checksumMatch, owner_thread_id: s.owner_thread_id, generation: s.generation, state_checksum: s.state_checksum, expected_checksum: expected }, checksumMatch ? 0 : 1); }
else if (cmd === "checkpoint") {
  if (!opts.state) fail("missing --state");
  const nowMs = parseMs(opts.now, "--now"), nowIso = new Date(nowMs).toISOString(), inp = readSafeJson(opts.input || "-", "input");
  if (!isObj(inp)) fail("checkpoint input must be a JSON object");
  if (opts.lock) assertLockHeld(opts.lock, opts.owner || inp.owner_thread_id, nowMs);
  const filtered = Object.fromEntries(Object.entries(inp).filter(([k]) => STATE_KEYS.has(k)));
  const s = { schema_version: 1, generation: 0, rollover_status: "active", archived_threads: [], rollover_history: [], last_rollover_at: null, circuit_breaker: { max_retries: 2, attempt_count: 0, last_error: null, min_cooldown_sec: 600, max_generations_per_hour: 4 }, ...filtered, updated_at: nowIso };
  validateState(s, false); s.state_checksum = payloadChecksum(s); writeAtomicJson(opts.state, s);
  emit({ ok: true, owner_thread_id: s.owner_thread_id, generation: s.generation, state_checksum: s.state_checksum });
} else if (cmd === "queue-prompt") {
  const s = readSafeJson(opts.state, "state"), { checksumMatch } = validateState(s);
  if (!checksumMatch) emit({ ok: false, reason: "state_checksum_mismatch" }, 1);
  if (!isNonEmpty(opts["prompt-id"]) || !Object.hasOwn(RANKS, opts.priority || "") || !isNonEmpty(opts.summary)) fail("queue-prompt requires --prompt-id, --priority, --summary");
  const nowIso = new Date(parseMs(opts.now, "--now")).toISOString();
  s.queued_prompts_and_priority_order.push({ prompt_id: opts["prompt-id"], priority: opts.priority, enqueued_at: nowIso, summary: opts.summary, target_project_id: opts.project || null, arrived_during_handoff: opts["during-handoff"] === "true" || s.rollover_status === "handing_off", routed_to_thread_id: null });
  s.queued_prompts_and_priority_order.sort((a, b) => RANKS[a.priority] - RANKS[b.priority] || parseMs(a.enqueued_at, "eq") - parseMs(b.enqueued_at, "eq") || a.prompt_id.localeCompare(b.prompt_id));
  s.updated_at = nowIso; s.state_checksum = payloadChecksum(s); writeAtomicJson(opts.state, s);
  emit({ ok: true, queued_count: s.queued_prompts_and_priority_order.length, state_checksum: s.state_checksum });
} else if (cmd === "build-handoff") buildHandoff(opts);
else if (cmd === "verify-parity") {
  const a = readSafeJson(opts["old-state"], "old-state"), b = readSafeJson(opts["new-state"], "new-state"), va = validateState(a), vb = validateState(b), diffs = [];
  if (!va.checksumMatch) diffs.push({ domain: "old.state_checksum", reason: "checksum_mismatch" });
  if (!vb.checksumMatch) diffs.push({ domain: "new.state_checksum", reason: "checksum_mismatch" });
  for (const k of DOMAIN_KEYS) if (JSON.stringify(canon(a[k])) !== JSON.stringify(canon(b[k]))) diffs.push({ domain: k, old_count: Array.isArray(a[k]) ? a[k].length : 1, new_count: Array.isArray(b[k]) ? b[k].length : 1 });
  emit({ ok: !diffs.length, parity: !diffs.length ? "exact" : "mismatch", old_checksum: va.expected, new_checksum: vb.expected, diffs }, diffs.length ? 1 : 0);
} else if (cmd === "commit") {
  const s = readSafeJson(opts.state, "state"), { checksumMatch } = validateState(s), nowMs = parseMs(opts.now, "--now");
  if (!checksumMatch) emit({ ok: false, reason: "state_checksum_mismatch" }, 1);
  if (!isNonEmpty(opts["old-owner"]) || !isNonEmpty(opts["new-owner"])) fail("commit requires --old-owner and --new-owner");
  if (opts["old-owner"] === opts["new-owner"]) fail("self-rollover refused");
  if (s.owner_thread_id !== opts["old-owner"]) emit({ ok: false, reason: "owner_thread_mismatch", current_owner: s.owner_thread_id }, 1);
  if (opts.lock) assertLockHeld(opts.lock, opts["old-owner"], nowMs);
  const nowIso = new Date(nowMs).toISOString(), prevGen = s.generation, archivedTitle = `ORCHESTRATOR [ARCHIVED ${nowIso}]`, routed = [];
  s.archived_threads = [...(s.archived_threads || []).slice(-99), { thread_id: opts["old-owner"], archived_title: archivedTitle, archived_at: nowIso, generation: prevGen, fallback_read_only: true }];
  s.owner_thread_id = opts["new-owner"]; s.generation = prevGen + 1; s.rollover_status = "active"; s.last_rollover_at = nowIso; s.updated_at = nowIso;
  for (const q of s.queued_prompts_and_priority_order) if (q.arrived_during_handoff && !q.routed_to_thread_id) { q.routed_to_thread_id = opts["new-owner"]; routed.push(q.prompt_id); }
  s.circuit_breaker = { max_retries: 2, min_cooldown_sec: 600, max_generations_per_hour: 4, ...(s.circuit_breaker || {}), attempt_count: 0, last_error: null };
  s.rollover_history = [...(s.rollover_history || []).slice(-199), { event: "commit", at: nowIso, from_thread: opts["old-owner"], to_thread: opts["new-owner"], generation: s.generation }];
  s.state_checksum = payloadChecksum(s); writeAtomicJson(opts.state, s);
  const rel = opts.lock ? releaseLock(opts.lock, opts["old-owner"]) : { ok: true, released: false };
  emit({ ok: true, generation: s.generation, new_owner: s.owner_thread_id, state_checksum: s.state_checksum, routed_prompts: routed, lock_released: rel.released, t3_actions: { rename_old: { threadId: opts["old-owner"], action: "rename", title: archivedTitle }, unpin_old: { threadId: opts["old-owner"], action: "unpin" }, archive_old: { threadId: opts["old-owner"], action: "archive" }, old_mode: "silent_read_only_drain", rename_new: { threadId: opts["new-owner"], action: "rename", title: "ORCHESTRATOR" }, pin_new: { threadId: opts["new-owner"], action: "pin" } } });
} else if (cmd === "abort") {
  const s = readSafeJson(opts.state, "state"), { checksumMatch } = validateState(s), nowMs = parseMs(opts.now, "--now");
  if (!checksumMatch) emit({ ok: false, reason: "state_checksum_mismatch" }, 1);
  if (!isNonEmpty(opts["old-owner"]) || !isNonEmpty(opts.reason)) fail("abort requires --old-owner and --reason");
  if (s.owner_thread_id !== opts["old-owner"]) emit({ ok: false, reason: "owner_thread_mismatch", current_owner: s.owner_thread_id }, 1);
  if (opts.lock) assertLockHeld(opts.lock, opts["old-owner"], nowMs);
  const nowIso = new Date(nowMs).toISOString(), cb = { max_retries: 2, attempt_count: 0, min_cooldown_sec: 600, max_generations_per_hour: 4, ...(s.circuit_breaker || {}) };
  if (!Number.isInteger(cb.max_retries) || cb.max_retries < 1 || cb.max_retries > 2) fail("circuit_breaker.max_retries must be 1..2");
  cb.attempt_count += 1; cb.last_error = opts.reason; s.circuit_breaker = cb; s.updated_at = nowIso;
  const tripped = cb.attempt_count >= cb.max_retries;
  if (tripped) { s.owner_thread_id = opts["old-owner"]; s.rollover_status = "active"; }
  s.rollover_history = [...(s.rollover_history || []).slice(-199), { event: tripped ? "circuit_breaker_abort" : "retry", at: nowIso, from_thread: opts["old-owner"], zombie_thread: opts["zombie-thread"] || null, attempt: cb.attempt_count, reason: opts.reason }];
  s.state_checksum = payloadChecksum(s); writeAtomicJson(opts.state, s);
  const rel = tripped && opts.lock ? releaseLock(opts.lock, opts["old-owner"]) : { ok: true, released: false };
  emit({ ok: true, action: tripped ? "circuit_breaker_abort" : "retry", attempt_count: cb.attempt_count, max_retries: cb.max_retries, remaining_retries: Math.max(0, cb.max_retries - cb.attempt_count), old_owner_kept_active: tripped, cleanup_zombie_thread: opts["zombie-thread"] || null, lock_released: rel.released });
} else fail(`unknown subcommand: ${cmd}`);
