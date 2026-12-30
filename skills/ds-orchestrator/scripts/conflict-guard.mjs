#!/usr/bin/env node
// Deterministic pre-dispatch, resume/cleanup, merge-order & marker guard (zero deps).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";

const MAX_BYTES = 512 * 1024, MAX_PID = 2147483647, SHA_RE = /^[0-9a-f]{40}$/, PID_RE = /^[1-9]\d*$/, CTRL_RE = /[\x00-\x1f\x7f]/;
const RANKS = Object.assign(Object.create(null), { P0: 0, P1: 1, P2: 2, P3: 3 }), MARKER_RE = /^(<{7}|={7}|>{7})(\s|$)/;
const OPEN_FLAGS = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW || 0) | (fs.constants.O_NONBLOCK || 0);
const HOTSPOT_FILES = [
  /(^|\/)(package-lock\.json|pnpm-lock\.yaml|yarn\.lock|bun\.lockb?|Cargo\.lock|poetry\.lock|uv\.lock|go\.sum)$/,
  /(^|\/)(routes|schema)\.[^/]+$|\.sql$/, /\.(generated|gen)\.[^/]+$/,
  /^(package\.json|tsconfig[^/]*\.json|Cargo\.toml|pyproject\.toml|t3\.json|wrangler\.[^/]+)$/,
];
const fail = (m, c = 2) => { process.stderr.write(`${m}\n`); process.exit(c); };
const emit = (o, c = 0) => { process.stdout.write(`${JSON.stringify(o)}\n`); process.exit(c); };
const isObj = (v) => v !== null && typeof v === "object" && !Array.isArray(v);
const overlap = (a, b) => a === "." || b === "." || a === b || a.startsWith(`${b}/`) || b.startsWith(`${a}/`);
const validateRef = (r, l) => { if (typeof r !== "string" || !r || r.startsWith("-") || /\s/.test(r) || CTRL_RE.test(r)) fail(`invalid ${l}: ${r}`); };
const parsePid = (r, l) => { const s = String(r).trim(); if (!PID_RE.test(s) || Number(s) > MAX_PID) fail(`invalid ${l}: ${r}`); return Number(s); };
const pidAlive = (p) => { try { process.kill(p, 0); return true; } catch (e) { if (e.code === "ESRCH") return false; if (e.code === "EPERM") return true; fail(`pid probe failed: ${e.message}`); } };
const git = (wt, args, okFail = false) => { try { return execFileSync("git", ["-C", wt, ...args], { encoding: "utf8", shell: false, stdio: ["ignore", "pipe", "pipe"] }); } catch (e) { if (okFail) return null; fail(`git ${args[0]} failed: ${(e.stderr || e.message).toString().trim()}`); } };

function parseArgs(argv) {
  const cmd = argv[0]; if (!cmd || cmd.startsWith("-")) fail("usage: conflict-guard.mjs <check-dispatch|check-resume|merge-order|scan-markers> ...");
  const opts = Object.create(null);
  for (let i = 1; i < argv.length; i += 2) { if (!argv[i].startsWith("--") || i + 1 >= argv.length) fail(`invalid option: ${argv[i]}`); opts[argv[i].slice(2)] = argv[i + 1]; }
  return { cmd, opts };
}

function readBoundedFile(p, label) {
  let fd;
  try {
    const lst = fs.lstatSync(p);
    if (lst.isSymbolicLink() || !lst.isFile() || lst.size > MAX_BYTES) fail(`${label} must be regular non-symlink <= 512 KiB`);
    fd = fs.openSync(p, OPEN_FLAGS);
    const st = fs.fstatSync(fd); if (!st.isFile() || st.size > MAX_BYTES) fail(`${label} must be regular file <= 512 KiB`);
    return fs.readFileSync(fd, "utf8");
  } catch (e) { fail(`cannot read ${label}: ${e.message}`); } finally { if (fd !== undefined) try { fs.closeSync(fd); } catch {} }
}

function readManifest(p) {
  if (!p) fail("missing --manifest");
  let raw;
  if (p === "-") {
    const chunks = [], buf = Buffer.allocUnsafe(16384); let total = 0;
    for (;;) { const n = fs.readSync(0, buf, 0, buf.length, null); if (n <= 0) break; total += n; if (total > MAX_BYTES) fail("manifest exceeds 512 KiB"); chunks.push(Buffer.from(buf.subarray(0, n))); }
    raw = Buffer.concat(chunks, total).toString("utf8");
  } else raw = readBoundedFile(p, "manifest");
  let data; try { data = JSON.parse(raw); } catch (e) { fail(`invalid manifest JSON: ${e.message}`); }
  if (!isObj(data) || !Array.isArray(data.workstreams) || (data.hotspots !== undefined && !Array.isArray(data.hotspots))) fail("invalid manifest");
  return data;
}

function normPath(raw) {
  if (typeof raw !== "string" || !raw || raw !== raw.trim() || CTRL_RE.test(raw)) fail(`unsafe path: ${raw}`);
  const s = raw.replace(/\\/g, "/"); if (s.startsWith("/") || /^[a-zA-Z]:/.test(s)) fail(`absolute path refused: ${raw}`);
  const parts = [];
  for (const seg of s.split("/")) { if (!seg || seg === ".") continue; if (seg === "..") fail(`path traversal refused: ${raw}`); parts.push(seg); }
  return parts.length ? parts.join("/") : ".";
}

function hotspotKey(p, extra) {
  const mig = p.match(/^(.+\/)?migrations(\/|$)/); if (mig) return `${mig[1] || ""}migrations`;
  if (/(^|\/)_journal\.json$/.test(p)) return p.replace(/\/?_journal\.json$/, "") || "migrations";
  if (/^\.github\/workflows(\/|$)/.test(p)) return ".github/workflows";
  for (const e of extra) if (overlap(p, e)) return `custom:${e}`;
  return HOTSPOT_FILES.some((re) => re.test(p)) ? p : null;
}

function checkDispatch(manifest) {
  const extra = (manifest.hotspots || []).map(normPath), byProj = new Map(), byDev = new Map(), ids = new Set();
  const write_overlaps = [], hotspot_conflicts = [], serialize_recommended = [], env_collisions = [], sync_hazards = [];
  for (const w of manifest.workstreams) {
    if (!isObj(w) || typeof w.id !== "string" || !w.id || typeof w.project_id !== "string" || !w.project_id || ids.has(w.id)) fail(`invalid or duplicate workstream: ${w?.id}`);
    ids.add(w.id);
    for (const k of ["write_paths", "depends_on"]) if (w[k] !== undefined && !Array.isArray(w[k])) fail(`${w.id}.${k} must be array`);
    if (w.device_id !== undefined && (typeof w.device_id !== "string" || !w.device_id || w.device_id !== w.device_id.trim())) fail(`invalid device_id: ${w.id}`);
    if (w.db != null && (typeof w.db !== "string" || !w.db || w.db !== w.db.trim())) fail(`invalid db: ${w.id}`);
    if (w.base_sha != null && (typeof w.base_sha !== "string" || !SHA_RE.test(w.base_sha))) fail(`invalid base_sha: ${w.id}`);
    if (w.port != null && (!Number.isInteger(w.port) || w.port < 1 || w.port > 65535)) fail(`invalid port: ${w.id}`);
    w._paths = (w.write_paths || []).map(normPath); w._hot = [...new Set(w._paths.map((p) => hotspotKey(p, extra)).filter(Boolean))]; w._deps = new Set(w.depends_on || []);
    const dev = w.device_id || "local";
    (byProj.get(w.project_id) || byProj.set(w.project_id, []).get(w.project_id)).push(w);
    (byDev.get(dev) || byDev.set(dev, []).get(dev)).push(w);
  }
  const addSer = (a, b, r) => { if (!serialize_recommended.some((s) => s.pair[0] === a && s.pair[1] === b && s.reason === r)) serialize_recommended.push({ pair: [a, b], reason: r }); };
  for (const [proj, list] of byProj) {
    const baseShas = new Set(list.map((w) => w.base_sha).filter(Boolean));
    for (const w of list) if ((w.device_id || "local") !== "local") {
      if (w.pushed_to_origin !== true) sync_hazards.push({ id: w.id, project_id: proj, kind: "base_not_pushed_to_origin" });
      if (baseShas.size > 1 || !w.base_sha) sync_hazards.push({ id: w.id, project_id: proj, kind: "base_sha_mismatch" });
    }
    for (let i = 0; i < list.length; i++) for (let j = i + 1; j < list.length; j++) {
      const a = list[i], b = list[j]; if (a._deps.has(b.id) || b._deps.has(a.id)) continue;
      for (const pa of a._paths) for (const pb of b._paths) if (overlap(pa, pb)) { write_overlaps.push({ pair: [a.id, b.id], paths: [pa, pb] }); addSer(a.id, b.id, "write_path_overlap"); }
      for (const ha of a._hot) for (const hb of b._hot) if (ha === hb || overlap(ha, hb)) { hotspot_conflicts.push({ pair: [a.id, b.id], hotspot: ha }); addSer(a.id, b.id, "shared_hotspot"); }
    }
  }
  for (const [dev, list] of byDev) {
    const ports = new Map(), dbs = new Map(), scratches = [];
    for (const w of list) {
      if (w.port != null) { if (ports.has(w.port)) env_collisions.push({ device_id: dev, kind: "duplicate_port", value: w.port, pair: [ports.get(w.port), w.id] }); else ports.set(w.port, w.id); }
      if (w.db != null) { if (dbs.has(w.db)) env_collisions.push({ device_id: dev, kind: "duplicate_db", value: w.db, pair: [dbs.get(w.db), w.id] }); else dbs.set(w.db, w.id); }
      if (w.scratch_dir) { const sc = normPath(w.scratch_dir); for (const prev of scratches) if (overlap(prev.sc, sc)) env_collisions.push({ device_id: dev, kind: "overlapping_scratch_dir", value: sc, pair: [prev.id, w.id] }); scratches.push({ id: w.id, sc }); }
    }
  }
  const ok = !write_overlaps.length && !hotspot_conflicts.length && !env_collisions.length && !sync_hazards.length;
  emit({ ok, write_overlaps, hotspot_conflicts, serialize_recommended, env_collisions, sync_hazards }, ok ? 0 : 1);
}

function checkResume(opts) {
  const wt = opts.worktree, base = opts.base; if (!wt || !base) fail("check-resume requires --worktree and --base");
  validateRef(base, "--base"); if (git(wt, ["rev-parse", "--is-inside-work-tree"]).trim() !== "true") fail("not a git worktree");
  const head = git(wt, ["rev-parse", "HEAD"]).trim(), [behind, ahead] = git(wt, ["rev-list", "--left-right", "--count", "--end-of-options", `${base}...HEAD`]).trim().split(/\s+/).map(Number), hazards = [];
  if (behind > 0) hazards.push({ kind: "stale_base_drift", behind, base });
  if (opts["expected-sha"] !== undefined) { if (!SHA_RE.test(opts["expected-sha"])) fail("invalid 40-hex --expected-sha"); if (head !== opts["expected-sha"]) hazards.push({ kind: "sha_mismatch", expected: opts["expected-sha"], actual: head }); }
  const status = git(wt, ["status", "--porcelain", "--untracked-files=all"]);
  if (status.trim()) hazards.push({ kind: "dirty_worktree", files: status.trim().split("\n").length });
  for (const m of ["MERGE_HEAD", "rebase-merge", "rebase-apply", "index.lock"]) if (fs.existsSync(path.resolve(wt, git(wt, ["rev-parse", "--git-path", m]).trim()))) hazards.push({ kind: "interrupted_git_op", marker: m });
  if (opts["lock-file"] !== undefined) {
    if (!opts["lock-file"].trim()) fail("invalid --lock-file");
    let exists = true; try { fs.lstatSync(opts["lock-file"]); } catch (e) { if (e.code === "ENOENT") exists = false; else fail(`cannot stat --lock-file: ${e.message}`); }
    if (exists) {
      const txt = readBoundedFile(opts["lock-file"], "--lock-file").trim();
      hazards.push(!PID_RE.test(txt) || Number(txt) > MAX_PID ? { kind: "orphaned_lock", file: opts["lock-file"] } : { kind: pidAlive(Number(txt)) ? "active_lock_held" : "orphaned_lock", pid: Number(txt), file: opts["lock-file"] });
    }
  }
  const active_sibling_pids = [];
  if (opts["sibling-pids"]) {
    for (const raw of opts["sibling-pids"].split(",").filter(Boolean)) { const pid = parsePid(raw, "sibling pid"); if (pidAlive(pid)) active_sibling_pids.push(pid); }
    if (active_sibling_pids.length) hazards.push({ kind: "active_sibling_pids", pids: active_sibling_pids });
  }
  const unsafe = new Set(["active_sibling_pids", "active_lock_held", "dirty_worktree", "interrupted_git_op"]);
  emit({ ok: !hazards.length, head, behind, ahead, cleanup_safe: !hazards.some((h) => unsafe.has(h.kind)), active_sibling_pids, hazards }, hazards.length ? 1 : 0);
}

function mergeOrder(manifest) {
  const ws = manifest.workstreams, extra = (manifest.hotspots || []).map(normPath), byId = new Map(), indeg = new Map(), adj = new Map(), preflight_blocks = [];
  for (const w of ws) {
    if (!isObj(w) || typeof w.id !== "string" || !w.id || byId.has(w.id)) fail(`invalid or duplicate id: ${w?.id}`);
    for (const k of ["write_paths", "depends_on"]) if (w[k] !== undefined && !Array.isArray(w[k])) fail(`${w.id}.${k} must be array`);
    const pr = w.priority ?? "P2"; if (typeof pr !== "string" || !Object.hasOwn(RANKS, pr)) fail(`invalid priority: ${pr}`);
    w._paths = (w.write_paths || []).map(normPath); w._hot = new Set(w._paths.map((p) => hotspotKey(p, extra)).filter(Boolean)).size; w._rank = RANKS[pr];
    byId.set(w.id, w); indeg.set(w.id, 0); adj.set(w.id, []);
    if (!SHA_RE.test(w.head_sha || "") || w.verified_sha !== w.head_sha) preflight_blocks.push({ id: w.id, reason: "unverified_or_mismatched_sha" });
  }
  for (const w of ws) for (const d of (w.depends_on || [])) { if (!byId.has(d)) fail(`unknown dependency: ${d}`); adj.get(d).push(w.id); indeg.set(w.id, indeg.get(w.id) + 1); }
  const cmp = (a, b) => a._rank - b._rank || a._hot - b._hot || a._paths.length - b._paths.length || a.id.localeCompare(b.id);
  const ready = ws.filter((w) => indeg.get(w.id) === 0).sort(cmp), order = [];
  while (ready.length) { const cur = ready.shift(); order.push(cur.id); for (const nxt of adj.get(cur.id)) { indeg.set(nxt, indeg.get(nxt) - 1); if (indeg.get(nxt) === 0) { ready.push(byId.get(nxt)); ready.sort(cmp); } } }
  if (order.length !== ws.length) fail("dependency cycle detected in merge-order");
  emit({ ok: !preflight_blocks.length, order, preflight_blocks }, preflight_blocks.length ? 1 : 0);
}

function scanMarkers(opts) {
  const wt = opts.worktree, base = opts.base; if (!wt || !base) fail("scan-markers requires --worktree and --base");
  validateRef(base, "--base"); if (git(wt, ["rev-parse", "--is-inside-work-tree"]).trim() !== "true") fail("not a git worktree");
  const top = fs.realpathSync(git(wt, ["rev-parse", "--show-toplevel"]).trim()), head = git(wt, ["rev-parse", "HEAD"]).trim(), hazards = [], conflict_markers = [];
  if (opts["verified-sha"] !== undefined) { if (!SHA_RE.test(opts["verified-sha"])) fail("invalid 40-hex --verified-sha"); if (head !== opts["verified-sha"]) hazards.push({ kind: "sha_mismatch", expected: opts["verified-sha"], actual: head }); }
  if (git(wt, ["diff", "--check", "--end-of-options", base, "--"], true) === null) hazards.push({ kind: "git_diff_check_failed" });
  const raw = git(wt, ["diff", "--numstat", "-z", "--no-renames", "--end-of-options", base, "--"]);
  for (const entry of raw.split("\0").filter(Boolean)) {
    const t1 = entry.indexOf("\t"), t2 = t1 >= 0 ? entry.indexOf("\t", t1 + 1) : -1;
    if (t1 < 0 || t2 < 0) continue;
    const a = entry.slice(0, t1), d = entry.slice(t1 + 1, t2), rel = entry.slice(t2 + 1);
    if (!rel || (a === "-" && d === "-")) continue;
    const full = path.resolve(top, rel); let lst, fd;
    try { lst = fs.lstatSync(full); } catch (e) { if (e.code === "ENOENT") continue; hazards.push({ kind: "file_read_error", file: rel, code: e.code }); continue; }
    if (lst.isSymbolicLink() || !lst.isFile()) continue;
    try {
      const real = fs.realpathSync(full); if (real !== top && !real.startsWith(`${top}${path.sep}`)) fail(`path escapes worktree: ${rel}`);
      fd = fs.openSync(real, OPEN_FLAGS); const st = fs.fstatSync(fd);
      if (!st.isFile()) { hazards.push({ kind: "file_read_error", file: rel, reason: "non_regular_file" }); continue; }
      if (st.size > MAX_BYTES) { hazards.push({ kind: "oversized_file_skipped", file: rel }); continue; }
      fs.readFileSync(fd, "utf8").split(/\r?\n/).forEach((ln, idx) => { if (MARKER_RE.test(ln)) conflict_markers.push({ file: rel, line: idx + 1 }); });
    } catch (e) { hazards.push({ kind: "file_read_error", file: rel, code: e.code || "ERR" }); } finally { if (fd !== undefined) try { fs.closeSync(fd); } catch {} }
  }
  emit({ ok: !hazards.length && !conflict_markers.length, head, conflict_markers, hazards }, !hazards.length && !conflict_markers.length ? 0 : 1);
}

const { cmd, opts } = parseArgs(process.argv.slice(2));
if (cmd === "check-dispatch") checkDispatch(readManifest(opts.manifest));
else if (cmd === "check-resume") checkResume(opts);
else if (cmd === "merge-order") mergeOrder(readManifest(opts.manifest));
else if (cmd === "scan-markers") scanMarkers(opts);
else fail(`unknown subcommand: ${cmd}`);
