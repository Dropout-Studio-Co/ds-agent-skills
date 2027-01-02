#!/usr/bin/env node
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";

const STATE_DIR = process.env.DS_ORCHESTRATOR_STATE_DIR || path.join(os.homedir(), ".local", "state", "ds-orchestrator");
const STATE_PATH = path.join(STATE_DIR, "state.json");
const COMPACTIONS_PATH = path.join(STATE_DIR, "compactions.json");
const MANAGER_PATH = process.env.DS_ROLLOVER_MANAGER || path.join(os.homedir(), ".agents", "skills", "ds-orchestrator", "scripts", "rollover-manager.mjs");

function readJson(filePath) {
  try {
    if (!fs.existsSync(filePath)) return null;
    const st = fs.lstatSync(filePath);
    if (st.isSymbolicLink() || !st.isFile() || st.size > 524288) return null;
    return JSON.parse(fs.readFileSync(filePath, "utf8"));
  } catch {
    return null;
  }
}

function writeAtomicJson(filePath, data) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.tmp.${process.pid}`;
  fs.writeFileSync(tmp, `${JSON.stringify(data, null, 2)}\n`, { mode: 0o600 });
  fs.renameSync(tmp, filePath);
}

try {
  const state = readJson(STATE_PATH);
  if (!state || state.rollover_status !== "active" || !state.owner_thread_id) process.exit(0);
  if (!fs.existsSync(MANAGER_PATH)) process.exit(0);

  const owner = state.owner_thread_id;
  const counts = readJson(COMPACTIONS_PATH) || {};
  const nextCount = (Number.isInteger(counts[owner]) ? counts[owner] : 0) + 1;
  counts[owner] = nextCount;
  if (process.env.DS_ROLLOVER_HOOK_DRY_RUN !== "1") writeAtomicJson(COMPACTIONS_PATH, counts);

  const children = Array.isArray(state.active_child_threads_local_and_multi_device) ? state.active_child_threads_local_and_multi_device : [];
  const inFlight = children.filter((c) => ["preparing", "queued", "starting", "running", "waiting"].includes(String(c.status || "").toLowerCase())).length;

  const raw = execFileSync(process.execPath, [
    MANAGER_PATH,
    "check-trigger",
    "--state", STATE_PATH,
    "--active-tokens", "0",
    "--context-window", "1000000",
    "--compactions", String(nextCount),
    "--in-flight-children", String(inFlight),
  ], { encoding: "utf8", timeout: 5000 });

  const verdict = JSON.parse(raw);
  if (verdict.ok && verdict.should_rollover) {
    process.stdout.write(
      `[ORCHESTRATOR ROLLOVER TRIGGERED] owner=${owner} compactions=${nextCount} in_flight_children=${inFlight} timing=${verdict.timing} state=${STATE_PATH} — Run zero-touch rollover protocol (lock-acquire -> build-handoff -> t3_thread_launch -> verify-parity -> commit) without killing active children or wiping temp leases.\n`
    );
  }
} catch {
  process.exit(0);
}
process.exit(0);
