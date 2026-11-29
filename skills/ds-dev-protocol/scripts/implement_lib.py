# implement_lib.py - helpers for scripts/implement.sh (run as: python3 -I implement_lib.py <command> ...); stdlib only.
import fnmatch, hashlib, json, os, re, shutil, stat, subprocess, sys, time
sys.dont_write_bytecode = True; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import routing_lib as routing
try: RCFG = routing.load(); IMP = routing.implementer(RCFG)
except ValueError as problem: sys.stderr.write("implement_lib.py: invalid routing.json: %s\n" % problem); sys.exit(2)
a = sys.argv[1:]; cmd = a[0]
DS, DSID, PROV = IMP["model"], IMP["model_id"], {"provider": IMP["provider"], "driver_kind": IMP["driver_kind"], "account": IMP["driver_kind"]}  # the implementer route: no model fallback.
FIELDS = ("step", "round", "plan_sha256", "tier", "route", "model", "effort", "status", "reason", "session_id", "files", "input_tokens", "output_tokens", "cost_usd")
LOCKS = {"bun.lock", "bun.lockb", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "Cargo.lock", "poetry.lock", "uv.lock", "go.sum"}
CFG = re.compile(r"(^|/)(opencode\.jsonc?$|\.opencode/|\.claude/|\.agents/|AGENTS\.md$|CLAUDE\.md$)", re.I)
TEST = re.compile(r"(^|/)(tests?|__tests__|spec)/|\.(test|spec)\.[^/]+$|(^|/)test_[^/]+\.py$|_test\.[^/]+$")
SKIP = re.compile(r"\.skip\(|\bxit\(|\bxdescribe\(|\bit\.todo\b|\btest\.todo\b|@pytest\.mark\.skip|@Disabled\b|\bt\.Skip\(")
def rows(p):
    out = []
    for l in (open(p, errors="replace") if os.path.exists(p) else []):
        if not l.strip(): continue
        try: out.append(json.loads(l))
        except Exception: out.append(None)
    return out
def sha(f): return hashlib.sha256(open(f, "rb").read()).hexdigest()
def one(s): return " ".join(str(s).split())[:300]
def num(x):
    try: return float(x or 0)
    except Exception: return 0.0
def logrow(ev, **d):
    r = {"ts": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
    for k in FIELDS: r[k] = d.get(k, [] if k == "files" else "")
    for k in ("round", "input_tokens", "output_tokens"): r[k] = int(num(r[k]))
    r.update(PROV); r["cost_usd"] = num(r["cost_usd"]); open(os.path.join(ev, "impl.log"), "a").write(json.dumps(r) + "\n")
def plan(pf):
    o = json.load(open(pf)); o = o.get("structured_output", o) if isinstance(o, dict) else {}
    return o if isinstance(o, dict) else {}
if cmd == "check":  # Only the DeepSeek implementer route exists: model, effort high and cost 0 on every row; empty-route start/discarded rows are bookkeeping.
    bad = []
    for i, d in enumerate(rows(os.path.join(a[1], "impl.log"))):
        if not isinstance(d, dict): bad.append("impl.log line %d: not JSON" % (i + 1)); continue
        r, s = d.get("route"), d.get("status")
        if s in ("start", "discarded") and r in ("", None): continue
        if r != IMP["route"]: bad.append("impl.log line %d: route %r is not the %s implementer route" % (i + 1, r, IMP["route"])); continue
        if d.get("model") != DS or d.get("effort") != IMP["effort"]: bad.append("impl.log line %d: %s row is not %s %s" % (i + 1, IMP["route"], DS, IMP["effort"]))
        cost = num(d.get("cost_usd"))
        if cost > IMP["max_cost_usd"] or cost < 0: bad.append("impl.log line %d: cost_usd %s is outside 0..%s" % (i + 1, d.get("cost_usd"), IMP["max_cost_usd"]))
    print("\n".join(bad) or "impl.log routes ok"); sys.exit(1 if bad else 0)
if cmd == "laststart":
    r = [d for d in rows(os.path.join(a[1], "impl.log"))]
    sys.exit(0 if r and isinstance(r[-1], dict) and r[-1].get("status") == "start" else 1)
if cmd == "plan":  # Only a T3-verified plan counts: route, model, effort, ui flag, provenance and engine are checked before the file hash.
    ev, step = a[1:3]; pl = [d for d in rows(os.path.join(ev, "gates.log")) if isinstance(d, dict) and d.get("gate") == "plan" and d.get("status") == "ok"]
    if not pl: sys.exit(1)
    p = pl[-1]; ui = p.get("ui", False); acct = p.get("account")
    if not isinstance(ui, bool) or not isinstance(acct, str) or not acct.strip() or any(ch.isspace() or ord(ch) < 32 for ch in acct): sys.exit(1)
    hit = next((c for c in routing.gate_contracts(RCFG, "plan", ui=ui) if c[1] == p.get("route") and c[2] == p.get("model")), None)
    allowed = set().union(*(routing.allowed_efforts_for(RCFG, "plan", t, ui=ui, route=hit[1]) for t in routing.TIERS["plan"])) if hit else set()
    if not hit or p.get("effort") not in allowed or p.get("provenance_mode") != "t3-verified" or p.get("engine") != "t3-delegate" or ("driver_kind" in p and p.get("driver_kind") != hit[4]): sys.exit(1)
    f = os.path.join(ev, os.path.basename(str(p.get("file") or "-")))
    if not os.path.isfile(f) or sha(f) != p.get("file_sha256"): sys.exit(1)
    try: plan(f)
    except Exception: sys.exit(1)
    ps = sha(f); n = len([d for d in rows(os.path.join(ev, "impl.log")) if isinstance(d, dict) and d.get("step") == step and d.get("plan_sha256") == ps and d.get("status") in ("done", "failed", "escalate")])
    print("\t".join([f, ps, str(n + 1), str(n)])); sys.exit()
if cmd == "brief":
    tpl, pf, wt, notes, out = a[1:6]; o = plan(pf); L = lambda xs: "\n".join("- " + str(x) for x in (xs or []))
    t = open(tpl).read().replace("{WORKTREE}", wt).replace("{RESULT}", os.path.join(wt, ".impl/result.json")).replace("{ESCALATION}", os.path.join(wt, ".impl/escalation.md"))
    t += "\n## Worktree\n%s (follow its AGENTS.md/CLAUDE.md)\n\n## Acceptance criteria\n%s\n\n## Design\n%s\n\n## Files (the only paths you may change)\n%s\n\n## Tests (one at a time: write it, see it fail, make it pass)\n%s\n" % (
        wt, L(o.get("acceptance_criteria")), o.get("design", ""), L(o.get("files")), L(o.get("tests")))
    # The installed tdd skill (a sibling of this skill's folder) is the reference for writing the Tests.
    td = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(tpl))), "tdd")
    if os.path.isfile(os.path.join(td, "SKILL.md")):
        t += "\n## tdd skill (reference for writing the Tests; the rules above, the plan and the notes win; the plan's Tests are the agreed seams: never ask, use no other skill)\n"
        for n in ("SKILL.md", "tests.md", "mocking.md"):
            f = os.path.join(td, n)
            if os.path.isfile(f): t += "\n### %s\n%s\n" % (n, re.sub(r"\A---\n.*?\n---\n", "", open(f, errors="replace").read(), count=1, flags=re.S))
    if notes != "-": t += "\n## Notes from the conductor\n" + open(notes, errors="replace").read() + "\n"
    open(out, "w").write(t); sys.exit()
if cmd == "sid":
    for l in (open(a[1], errors="replace") if os.path.exists(a[1]) else []):
        try: s = json.loads(l).get("sessionID")
        except Exception: s = None
        if isinstance(s, str) and re.fullmatch(r"[A-Za-z0-9_-]+", s): print(s); break
    sys.exit()
if cmd == "dsclass":  # dsclass EXPORT EVENTS SID: ok, or unavailable with the reason (AC11). Prints kind, reason, input, output, cost.
    ex, evf, sid = a[1:4]
    try: d = json.load(open(ex))
    except Exception: d = {}
    d = d if isinstance(d, dict) else {}; info = d.get("info") if isinstance(d.get("info"), dict) else {}
    ms = [m for m in d.get("messages") or [] if isinstance(m, dict) and m.get("type") == "assistant"]
    mo = lambda m: m.get("model") if isinstance(m.get("model"), dict) else {}
    obs = sorted(set("%s/%s#%s" % (mo(m).get("providerID"), mo(m).get("id"), mo(m).get("variant")) for m in ms))
    errs = [str(m["error"].get("type", "")) for m in ms if isinstance(m.get("error"), dict)]
    steps = []
    for l in (open(evf, errors="replace") if os.path.exists(evf) else []):
        try: e = json.loads(l)
        except RecursionError: raise
        except Exception: continue
        if isinstance(e, dict) and e.get("type") == "step_finish" and isinstance(e.get("part"), dict): steps.append(num(e["part"].get("cost")))
    tk = info.get("tokens") if isinstance(info.get("tokens"), dict) else {}; cost = max([num(info.get("cost"))] + steps)
    why = ("no session" if sid == "-" else "export is not this session" if info.get("id") != sid else "no assistant message" if not ms
           else "model " + ",".join(obs) if obs != ["%s/%s#%s" % (IMP["provider"], IMP["model_id"], IMP["effort"])]
           else "provider error: " + ",".join(e for e in errs if e.startswith("provider.")) if any(e.startswith("provider.") for e in errs)
           else "cost: %s" % cost if cost > IMP["max_cost_usd"] or cost < 0 else "")
    print("\t".join(["unavailable" if why else "ok", one(why) or "-", str(int(num(tk.get("input")))), str(int(num(tk.get("output")))), str(cost)])); sys.exit()
if cmd == "leak":
    # leak EVENTS: the `<|tool_calls_cbegin|>` delimiter in THIS turn's assistant text means the model leaked a tool-call start
    # token and the turn terminated early (Table 5.2). Only this turn's events and only their text parts count: the cumulative
    # export keeps an earlier turn's leak on a resume, and a tool output or a file the run read can quote the literal string.
    hit = False
    for l in (open(a[1], errors="replace") if os.path.exists(a[1]) else []):
        try: e = json.loads(l)
        except RecursionError: raise
        except Exception: continue
        if not isinstance(e, dict) or e.get("type") != "text": continue
        p = e.get("part") if isinstance(e.get("part"), dict) else {}
        if "<|tool_calls_cbegin|>" in str(p.get("text") or e.get("text") or ""): hit = True
    print("leak" if hit else "-"); sys.exit()
if cmd == "row":
    ev = a[1]; logrow(ev, **dict(zip([f for f in FIELDS if f != "files"], a[2:]))); sys.exit()
if cmd in ("pids", "reap"):
    # pids WT PID: this user's processes whose cwd is WT or under it, minus PID and its ancestors. reap: TERM the targets, wait 3 s,
    # SIGSTOP until no unstopped target is left (at most 20 passes), SIGKILL, rescan. Exit 1 with the survivors' PIDs, or a stderr
    # reason when lsof/ps cannot list them; either way tainted.
    import signal; wt, me = os.path.realpath(a[1]), a[2]; keep = set(); p = me
    while p and p not in keep and p != "0":
        keep.add(p); r = subprocess.run(["ps", "-o", "ppid=", "-p", p], capture_output=True, text=True); p = r.stdout.strip()
        if r.returncode: sys.stderr.write("implement_lib.py: %s: ps cannot report the parent chain (exit %s): the worktree cannot be confirmed clear\n" % (cmd, r.returncode)); sys.exit(1)
    def targets():
        try: r = subprocess.run(["lsof", "-a", "-u", str(os.getuid()), "-d", "cwd", "-Fpn"], capture_output=True, text=True, errors="replace")
        except OSError as problem: sys.stderr.write("implement_lib.py: %s: cannot run lsof (%s): the worktree cannot be confirmed clear\n" % (cmd, problem)); sys.exit(1)
        if r.returncode: sys.stderr.write("implement_lib.py: %s: lsof cannot list processes (exit %s): the worktree cannot be confirmed clear\n" % (cmd, r.returncode)); sys.exit(1)
        pid = None; out = set()
        for l in r.stdout.splitlines():
            if l.startswith("p"): pid = l[1:]
            elif l.startswith("n") and pid and pid not in keep and (l[1:] == wt or l[1:].startswith(wt + "/")): out.add(pid)
        return out
    def sig(qs, s):
        for q in qs:
            try: os.kill(int(q), s)
            except OSError: pass
    t = targets()
    if cmd == "pids": print(" ".join(sorted(t))); sys.exit()
    if not t: sys.exit()
    sig(t, signal.SIGTERM); time.sleep(3); capped = True
    for _ in range(20):
        t = targets(); st = subprocess.run(["ps", "-o", "pid=,stat=", "-p", ",".join(t)], capture_output=True, text=True).stdout.split("\n") if t else []
        un = [q for q in t if not any(l.split()[:1] == [q] and "T" in l.split()[1] for l in st if len(l.split()) > 1)]
        if not un: capped = False; break
        sig(un, signal.SIGSTOP)
    sig(targets(), signal.SIGKILL); time.sleep(0.5); left = targets()
    if left or capped: print(" ".join(sorted(left)) or "pass cap"); sys.exit(1)
    sys.exit()
if cmd == "final":
    # final EVID WT PF TAG STEP ROUND PS TIER ROUTE MODEL EFFORT SID IN OUT COST FORCED BASE: AC13 outcome checks; logs the row, prints status and reason.
    ev, wt, pf, tag, step, rnd, ps, tier, route, model, effort, sid, tin, tout, cost, forced, base = a[1:18]
    git = lambda *x: subprocess.run(("git", "-C", wt) + x, capture_output=True).stdout.decode("utf-8", "surrogateescape")
    allow = [f[2:] if f.startswith("./") else f for f in (str(x) for x in plan(pf).get("files") or [])]
    def okp(p):
        if p.startswith(".github/") or CFG.search(p): return p in allow
        return any(p == f or (f.endswith("/") and p.startswith(f)) or fnmatch.fnmatchcase(p, f) for f in allow)
    ch = [(e[:2], e[3:]) for e in git("status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all").split("\0") if len(e) > 3 and not e[3:].startswith(".impl/")]
    def deps(t):
        if not t: return set()
        try: j = json.loads(t)
        except Exception: return None
        return set((s, k) for s in ("dependencies", "devDependencies", "peerDependencies", "optionalDependencies") for k in (j.get(s) or {}) if isinstance(j.get(s), dict)) if isinstance(j, dict) else set()
    def added(x, p):
        if x == "??": return open(os.path.join(wt, p), errors="replace").read() if reg(os.path.join(wt, p)) else ""
        return "\n".join(l[1:] for l in git("diff", "-U0", "HEAD", "--", p).splitlines() if l.startswith("+") and not l.startswith("+++"))
    imp = os.path.join(wt, ".impl"); rp, ep = os.path.join(imp, "result.json"), os.path.join(imp, "escalation.md"); res = None
    reg = lambda f: stat.S_ISREG(os.lstat(f).st_mode) if os.path.lexists(f) else None
    why = "" if forced == "-" else forced
    if not why and git("rev-parse", "HEAD").strip() != base: why = "HEAD moved: the implementer changed git history"
    if not why and (os.path.islink(imp) or not os.path.isdir(imp) or reg(rp) is False or reg(ep) is False): why = ".impl is not a real dir, or result.json/escalation.md is not a regular file"
    if not why:
        try: res = json.load(open(rp)) if reg(rp) else None
        except Exception: res = None
        if not isinstance(res, dict) or res.get("status") not in ("done", "escalate"): why = "missing or invalid .impl/result.json"
    out = [p for x, p in ch if not okp(p) or p.endswith("/")]
    if not why and out: why = "scope: outside the plan's files: " + ",".join(out[:10])
    if not why and [p for x, p in ch if os.path.basename(p) in LOCKS]: why = "lockfile changed: " + ",".join(p for x, p in ch if os.path.basename(p) in LOCKS)
    for x, p in ([] if why else ch):
        if os.path.basename(p) == "package.json" and "D" not in x:
            if not reg(os.path.join(wt, p)): why = "package.json is not a regular file: " + p; break
            cur = deps(open(os.path.join(wt, p), errors="replace").read()); old = deps(git("show", "HEAD:" + p)) if x != "??" else set()
            if cur is None or old is None: why = "package.json is not parseable: " + p; break
            new = sorted(k for s, k in cur - old)
            if new: why = "new dependency: " + ",".join(new); break
    if not why and [p for x, p in ch if "D" in x and TEST.search(p)]: why = "deleted test: " + ",".join(p for x, p in ch if "D" in x and TEST.search(p))
    if not why and [p for x, p in ch if "D" not in x and TEST.search(p) and SKIP.search(added(x, p))]: why = "skip marker added in a test file"
    if not why and res.get("status") == "escalate" and not reg(ep): why = "escalate without .impl/escalation.md"
    # not_checked is the implementer's list of what it could not verify; it is carried into EVID beside tests_run.
    nc = res.get("not_checked", []) if isinstance(res, dict) else []
    if not why and not isinstance(nc, list): why = "not_checked in .impl/result.json is not a list"
    st = "failed" if why else res["status"]; rd, ed = os.path.join(ev, "impl-%s-result.json" % tag), os.path.join(ev, "escalation-%s.md" % tag)
    for f, d in ((rp, rd), (ep, ed)): reg(f) and shutil.copyfile(f, d)
    files = sorted(p for x, p in ch); tests = res.get("tests_run", []) if isinstance(res, dict) else []
    rec = dict(zip(FIELDS, (step, rnd, ps, tier, route, model, effort, st, why, sid, files, tin, tout, cost)))
    json.dump(dict(rec, **PROV, tests_run=tests, not_checked=nc if isinstance(nc, list) else [], escalation=ed if os.path.isfile(ed) else ""),
              open(os.path.join(ev, "impl-%s.json" % tag), "w"), indent=1)
    logrow(ev, **rec); print("%s\t%s" % (st, one(why) or "-")); sys.exit()
sys.exit("implement_lib.py: unknown command " + cmd)
