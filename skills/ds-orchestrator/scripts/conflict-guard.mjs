#!/usr/bin/env node
// Deterministic pre-dispatch, resume/cleanup, merge-order & marker guard (zero deps).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";

const MAX_BYTES = 512 * 1024;
const SHA_RE = /^[0-9a-f]{40}$/;
const RANKS = { P0: 0, P1: 1, P2: 2, P3: 3 };
const MARKER_RE = /^(<{7}|={7}|>{7})(\s|$)/;
const HOTSPOTS = [
  /(^|\/)(package-lock\.json|pnpm-lock\.yaml|yarn\.lock|bun\.lockb?|Cargo\.lock|poetry\.lock|uv\.lock|go\.sum)$/,
  /(^|\/)migrations\/|(^|\/)_journal\.json$/,
  /(^|\/)(routes|schema)\.[^/]+$|\.sql$/,
  /\.(generated|gen)\.[^/]+$/,
  /^(package\.json|tsconfig[^/]*\.json|Cargo\.toml|pyproject\.toml|t3\.json|wrangler\.[^/]+|\.github\/workflows\/.+)$/,
];
const fail = (msg, code = 2) => { process.stderr.write(`${msg}\n`); process.exit(code); };
const emit = (obj, code = 0) => { process.stdout.write(`${JSON.stringify(obj)}\n`); process.exit(code); };
const overlap = (a, b) => a === b || a.startsWith(`${b}/`) || b.startsWith(`${a}/`);
const isHotspot = (p, extra) => HOTSPOTS.some((re) => re.test(p)) || extra.some((e) => overlap(p, e));
const pidAlive = (pid) => { try { process.kill(pid, 0); return true; } catch (e) { return e.code === "EPERM"; } };

function parseArgs(argv) {
  const cmd = argv[0];
  if (!cmd || cmd.startsWith("-")) fail("usage: conflict-guard.mjs <check-dispatch|check-resume|merge-order|scan-markers> ...");
  const opts = {};
  for (let i = 1; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || i + 1 >= argv.length) fail(`invalid option: ${argv[i]}`);
    opts[argv[i].slice(2)] = argv[i + 1];
  }
  return { cmd, opts };
}

function readManifest(p) {
  if (!p) fail("missing --manifest");
  let raw;
  if (p === "-") { raw = fs.readFileSync(0, "utf8"); if (Buffer.byteLength(raw) > MAX_BYTES) fail("manifest exceeds 512 KiB"); }
  else {
    let st; try { st = fs.lstatSync(p); } catch (e) { fail(`cannot stat manifest: ${e.message}`); }
    if (st.isSymbolicLink() || !st.isFile() || st.size > MAX_BYTES) fail("manifest must be regular non-symlink <= 512 KiB");
    raw = fs.readFileSync(p, "utf8");
  }
  let data; try { data = JSON.parse(raw); } catch (e) { fail(`invalid manifest JSON: ${e.message}`); }
  if (!data || !Array.isArray(data.workstreams)) fail("manifest requires workstreams[]");
  return data;
}

function normPath(raw) {
  if (typeof raw !== "string" || !raw.trim()) fail("empty path in manifest");
  const s = raw.replace(/\\/g, "/").replace(/^(\.\/)+/, "").replace(/\/+/g, "/");
  if (!s || s.startsWith("/") || /^[a-zA-Z]:/.test(s) || s.split("/").includes("..")) fail(`unsafe path: ${raw}`);
  return s.replace(/\/$/, "");
}

function git(wt, args, allowFail = false) {
  try { return execFileSync("git", ["-C", wt, ...args], { encoding: "utf8", shell: false, stdio: ["ignore", "pipe", "pipe"] }); }
  catch (e) { if (allowFail) return null; fail(`git ${args[0]} failed: ${(e.stderr || e.message).toString().trim()}`); }
}

function checkDispatch(manifest) {
  const extra = (manifest.hotspots || []).map(normPath);
  const byProj = new Map(), byDev = new Map();
  const write_overlaps = [], hotspot_conflicts = [], serialize_recommended = [], env_collisions = [], sync_hazards = [];
  for (const w of manifest.workstreams) {
    if (!w.id || !w.project_id) fail("workstream requires id and project_id");
    w._paths = (w.write_paths || []).map(normPath);
    w._hot = w._paths.filter((p) => isHotspot(p, extra));
    w._deps = new Set(w.depends_on || []);
    const dev = w.device_id || "local";
    (byProj.get(w.project_id) || byProj.set(w.project_id, []).get(w.project_id)).push(w);
    (byDev.get(dev) || byDev.set(dev, []).get(dev)).push(w);
  }
  const addSer = (a, b, reason) => { if (!serialize_recommended.some((s) => s.pair[0] === a && s.pair[1] === b && s.reason === reason)) serialize_recommended.push({ pair: [a, b], reason }); };
  for (const [proj, list] of byProj) {
    const baseShas = new Set(list.map((w) => w.base_sha).filter(Boolean));
    for (const w of list) if ((w.device_id || "local") !== "local") {
      if (w.pushed_to_origin !== true) sync_hazards.push({ id: w.id, project_id: proj, kind: "base_not_pushed_to_origin" });
      if (baseShas.size > 1 || !w.base_sha) sync_hazards.push({ id: w.id, project_id: proj, kind: "base_sha_mismatch" });
    }
    for (let i = 0; i < list.length; i++) for (let j = i + 1; j < list.length; j++) {
      const a = list[i], b = list[j];
      if (a._deps.has(b.id) || b._deps.has(a.id)) continue;
      for (const pa of a._paths) for (const pb of b._paths) if (overlap(pa, pb)) { write_overlaps.push({ pair: [a.id, b.id], paths: [pa, pb] }); addSer(a.id, b.id, "write_path_overlap"); }
      for (const ha of a._hot) for (const hb of b._hot) if (overlap(ha, hb)) { hotspot_conflicts.push({ pair: [a.id, b.id], hotspot: ha }); addSer(a.id, b.id, "shared_hotspot"); }
    }
  }
  for (const [dev, list] of byDev) {
    const ports = new Map(), dbs = new Map(), scratches = [];
    for (const w of list) {
      if (w.port !== undefined) { if (ports.has(w.port)) env_collisions.push({ device_id: dev, kind: "duplicate_port", value: w.port, pair: [ports.get(w.port), w.id] }); else ports.set(w.port, w.id); }
      if (w.db) { if (dbs.has(w.db)) env_collisions.push({ device_id: dev, kind: "duplicate_db", value: w.db, pair: [dbs.get(w.db), w.id] }); else dbs.set(w.db, w.id); }
      if (w.scratch_dir) {
        const sc = normPath(w.scratch_dir);
        for (const prev of scratches) if (overlap(prev.sc, sc)) env_collisions.push({ device_id: dev, kind: "overlapping_scratch_dir", value: sc, pair: [prev.id, w.id] });
        scratches.push({ id: w.id, sc });
      }
    }
  }
  const ok = !write_overlaps.length && !hotspot_conflicts.length && !env_collisions.length && !sync_hazards.length;
  emit({ ok, write_overlaps, hotspot_conflicts, serialize_recommended, env_collisions, sync_hazards }, ok ? 0 : 1);
}

function checkResume(opts) {
  const wt = opts.worktree, base = opts.base;
  if (!wt || !base) fail("check-resume requires --worktree and --base");
  if (git(wt, ["rev-parse", "--is-inside-work-tree"]).trim() !== "true") fail("not a git worktree");
  const head = git(wt, ["rev-parse", "HEAD"]).trim();
  const [behind, ahead] = git(wt, ["rev-list", "--left-right", "--count", `${base}...HEAD`]).trim().split(/\s+/).map(Number);
  const hazards = [];
  if (behind > 0) hazards.push({ kind: "stale_base_drift", behind, base });
  if (opts["expected-sha"]) {
    if (!SHA_RE.test(opts["expected-sha"])) fail("invalid 40-hex --expected-sha");
    if (head !== opts["expected-sha"]) hazards.push({ kind: "sha_mismatch", expected: opts["expected-sha"], actual: head });
  }
  const status = git(wt, ["status", "--porcelain", "--untracked-files=all"]);
  if (status.trim()) hazards.push({ kind: "dirty_worktree", files: status.trim().split("\n").length });
  for (const marker of ["MERGE_HEAD", "rebase-merge", "rebase-apply", "index.lock"]) {
    if (fs.existsSync(path.resolve(wt, git(wt, ["rev-parse", "--git-path", marker]).trim()))) hazards.push({ kind: "interrupted_git_op", marker });
  }
  if (opts["lock-file"] && fs.existsSync(opts["lock-file"])) {
    if (fs.lstatSync(opts["lock-file"]).isSymbolicLink()) fail("symlink --lock-file refused");
    const pid = Number(fs.readFileSync(opts["lock-file"], "utf8").trim());
    hazards.push(Number.isInteger(pid) && pid > 0 ? { kind: pidAlive(pid) ? "active_lock_held" : "orphaned_lock", pid, file: opts["lock-file"] } : { kind: "orphaned_lock", file: opts["lock-file"] });
  }
  const active_sibling_pids = [];
  if (opts["sibling-pids"]) {
    for (const raw of opts["sibling-pids"].split(",").filter(Boolean)) {
      const pid = Number(raw.trim());
      if (!Number.isInteger(pid) || pid <= 0) fail(`invalid sibling pid: ${raw}`);
      if (pidAlive(pid)) active_sibling_pids.push(pid);
    }
    if (active_sibling_pids.length) hazards.push({ kind: "active_sibling_pids", pids: active_sibling_pids });
  }
  const cleanup_safe = active_sibling_pids.length === 0 && !hazards.some((h) => h.kind === "active_lock_held");
  emit({ ok: hazards.length === 0, head, behind, ahead, cleanup_safe, active_sibling_pids, hazards }, hazards.length === 0 ? 0 : 1);
}

function mergeOrder(manifest) {
  const ws = manifest.workstreams, extra = (manifest.hotspots || []).map(normPath);
  const byId = new Map(), indeg = new Map(), adj = new Map(), preflight_blocks = [];
  for (const w of ws) {
    if (!w.id || byId.has(w.id)) fail(`invalid or duplicate id: ${w.id}`);
    w._paths = (w.write_paths || []).map(normPath);
    w._hot = w._paths.filter((p) => isHotspot(p, extra)).length;
    w._rank = RANKS[w.priority || "P2"] ?? fail(`invalid priority: ${w.priority}`);
    byId.set(w.id, w); indeg.set(w.id, 0); adj.set(w.id, []);
    if (!SHA_RE.test(w.head_sha || "") || w.verified_sha !== w.head_sha) preflight_blocks.push({ id: w.id, reason: "unverified_or_mismatched_sha" });
  }
  for (const w of ws) for (const d of (w.depends_on || [])) {
    if (!byId.has(d)) fail(`unknown dependency: ${d}`);
    adj.get(d).push(w.id); indeg.set(w.id, indeg.get(w.id) + 1);
  }
  const cmp = (a, b) => a._rank - b._rank || a._hot - b._hot || a._paths.length - b._paths.length || a.id.localeCompare(b.id);
  const ready = ws.filter((w) => indeg.get(w.id) === 0).sort(cmp), order = [];
  while (ready.length) {
    const cur = ready.shift(); order.push(cur.id);
    for (const nxt of adj.get(cur.id)) { indeg.set(nxt, indeg.get(nxt) - 1); if (indeg.get(nxt) === 0) { ready.push(byId.get(nxt)); ready.sort(cmp); } }
  }
  if (order.length !== ws.length) fail("dependency cycle detected in merge-order");
  emit({ ok: preflight_blocks.length === 0, order, preflight_blocks }, preflight_blocks.length === 0 ? 0 : 1);
}

function scanMarkers(opts) {
  const wt = opts.worktree, base = opts.base || "HEAD";
  if (!wt) fail("scan-markers requires --worktree");
  if (git(wt, ["rev-parse", "--is-inside-work-tree"]).trim() !== "true") fail("not a git worktree");
  const head = git(wt, ["rev-parse", "HEAD"]).trim();
  const hazards = [], conflict_markers = [];
  if (opts["verified-sha"]) {
    if (!SHA_RE.test(opts["verified-sha"])) fail("invalid 40-hex --verified-sha");
    if (head !== opts["verified-sha"]) hazards.push({ kind: "sha_mismatch", expected: opts["verified-sha"], actual: head });
  }
  if (git(wt, ["diff", "--check", base], true) === null) hazards.push({ kind: "git_diff_check_failed" });
  const numstat = git(wt, ["diff", "--numstat", base]).trim();
  for (const line of numstat ? numstat.split("\n") : []) {
    const [a, d, rel] = line.split("\t");
    if (a === "-" && d === "-") continue;
    const full = path.join(wt, rel);
    if (!fs.existsSync(full) || fs.lstatSync(full).isSymbolicLink()) continue;
    fs.readFileSync(full, "utf8").split(/\r?\n/).forEach((ln, idx) => { if (MARKER_RE.test(ln)) conflict_markers.push({ file: rel, line: idx + 1 }); });
  }
  const ok = hazards.length === 0 && conflict_markers.length === 0;
  emit({ ok, head, conflict_markers, hazards }, ok ? 0 : 1);
}

const { cmd, opts } = parseArgs(process.argv.slice(2));
if (cmd === "check-dispatch") checkDispatch(readManifest(opts.manifest));
else if (cmd === "check-resume") checkResume(opts);
else if (cmd === "merge-order") mergeOrder(readManifest(opts.manifest));
else if (cmd === "scan-markers") scanMarkers(opts);
else fail(`unknown subcommand: ${cmd}`);
