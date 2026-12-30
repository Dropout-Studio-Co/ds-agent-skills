#!/usr/bin/env python3
"""Deterministic OpenCode quota & multi-account Google AI Ultra pool helper."""
import contextlib, json, os, re, subprocess, sys, time, urllib.error, urllib.request
from datetime import datetime, timezone
from pathlib import Path

GOOGLE_PROVIDER = "Google AI Ultra plan"
GO_USAGE_URL = "https://opencode.ai/inference/go/v1/usage"
DEFAULT_COOLDOWN_S = 3600

def state_dir() -> Path:
    base = os.environ.get("XDG_STATE_HOME", "").strip()
    d = (Path(base) if base else Path.home() / ".local" / "state") / "ds-dev-protocol"
    d.mkdir(parents=True, exist_ok=True); return d

@contextlib.contextmanager
def pool_lock():
    f = open(state_dir() / "google-ai-pool.lock", "a+b")
    try:
        if os.name == "nt": import msvcrt; f.seek(0); msvcrt.locking(f.fileno(), msvcrt.LK_LOCK, 1)
        else: import fcntl; fcntl.flock(f.fileno(), fcntl.LOCK_EX)
        yield
    finally:
        try:
            if os.name == "nt": import msvcrt; f.seek(0); msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
            else: import fcntl; fcntl.flock(f.fileno(), fcntl.LOCK_UN)
        finally: f.close()

def _parse_reset(raw) -> float:
    now = time.time()
    if raw in (None, ""): return now + DEFAULT_COOLDOWN_S
    if isinstance(raw, (int, float)): return raw if raw > 1e9 else now + max(1.0, float(raw))
    s = str(raw).strip()
    if re.fullmatch(r"\d+(\.\d+)?", s): v = float(s); return v if v > 1e9 else now + max(1.0, v)
    try: return datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()
    except ValueError: return now + DEFAULT_COOLDOWN_S

def _atomic_write_json(path: Path, data: dict) -> None:
    tmp = path.parent / f".{path.name}.{os.getpid()}.tmp"
    fd = os.open(str(tmp), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try: os.write(fd, (json.dumps(data, indent=2, sort_keys=True) + "\n").encode("utf-8"))
    finally: os.close(fd)
    os.replace(tmp, path)

def classify_error(text: str) -> str:
    low = (text or "").lower()
    if not low.strip():
        return "other"
    if any(p in low for p in ("google_search", "file_search", "file search", "text-to-speech", "text to speech", "tts", "image generation", "image_generation", "imagen", "unsupported feature", "tool not supported", "feature not supported", "not supported on", "not available for oauth")):
        return "unsupported-feature"
    if any(p in low for p in ("monthly", "weekly", "daily", "rolling window", "usage window", "quota exceeded", "quota exhausted", "usage_limit", "usage limit", "go-limit", "rate-limited", "credit", "allowance", "billing", "plan limit", "exhausted your capacity", "out of quota", "insufficient_quota")):
        return "quota-exhausted"
    if any(p in low for p in ("per minute", "per-minute", "per second", "per-second", "rpm", "tpm", "too many requests", "429", "resource_exhausted", "rate_limit", "rate limit", "retry-after", "retry after", "slow down")):
        return "burst-429"
    return "other"

def _find_go_token() -> str:
    for env in ("OPENCODE_GO_API_KEY", "OPENCODE_API_KEY"):
        if os.environ.get(env, "").strip():
            return os.environ[env].strip()
    ap = Path(os.environ.get("XDG_DATA_HOME") or (Path.home() / ".local" / "share")) / "opencode" / "auth.json"
    try:
        doc = json.loads(ap.read_text(encoding="utf-8"))
        for k, val in (doc.items() if isinstance(doc, dict) else ()):
            if "go" in k.lower() and isinstance(val, dict):
                tok = val.get("key") or val.get("token") or val.get("access") or ""
                if isinstance(tok, str) and tok.strip():
                    return tok.strip()
    except Exception:
        pass
    return ""

def cmd_go_usage() -> int:
    url, tok = os.environ.get("OPENCODE_GO_USAGE_URL", GO_USAGE_URL).strip(), _find_go_token()
    if not tok and url == GO_USAGE_URL:
        print("unknown"); return 0
    headers = {"Accept": "application/json", **({"Authorization": f"Bearer {tok}"} if tok else {})}
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers=headers, method="GET"), timeout=5) as resp:
            body = json.loads(resp.read().decode("utf-8", errors="replace"))
    except urllib.error.HTTPError as e:
        if e.code == 429:
            print(f"rate-limited\t{e.headers.get('Retry-After', '')}\thttp-429"); return 3
        print("unknown"); return 0
    except Exception:
        print("unknown"); return 0
    if not isinstance(body, dict):
        print("unknown"); return 0
    if str(body.get("status", "")).lower() in ("rate-limited", "rate_limited", "exhausted") or body.get("rateLimited") is True or body.get("rate_limited") is True:
        print(f"rate-limited\t{body.get('resetAt') or body.get('reset_at') or ''}\tglobal"); return 3
    wins = body.get("windows") if isinstance(body.get("windows"), dict) else {}
    for win in ("rolling", "weekly", "monthly"):
        node = body.get(win) or wins.get(win)
        if isinstance(node, dict):
            st, rem = str(node.get("status", "")).lower(), node.get("remaining")
            if st in ("rate-limited", "rate_limited", "exhausted") or node.get("rateLimited") is True or (isinstance(rem, (int, float)) and rem <= 0):
                print(f"rate-limited\t{node.get('resetAt') or node.get('reset_at') or ''}\t{win}"); return 3
    print("ok"); return 0

def parse_google_accounts(raw: str) -> tuple[list[str], str]:
    accounts, active = [], ""
    try:
        doc = json.loads(raw)
        entries = doc if isinstance(doc, list) else (doc.get("accounts") or doc.get("providers") or [])
        for item in (entries if isinstance(entries, list) else []):
            if isinstance(item, dict) and GOOGLE_PROVIDER.lower() in str(item.get("provider", item.get("name", ""))).lower():
                acct = str(item.get("account") or item.get("id") or item.get("email") or "").strip()
                if acct and acct not in accounts:
                    accounts.append(acct)
                    if item.get("active") or item.get("current"):
                        active = acct
        if accounts:
            return accounts, active or accounts[0]
    except Exception:
        pass
    in_sec = False
    for line in raw.splitlines():
        s = line.strip()
        if not s:
            continue
        if GOOGLE_PROVIDER.lower() in s.lower():
            in_sec = True
            m = re.search(r"Google AI Ultra plan[:\s|-]+([^\s(]+)", s, re.I)
            if m and m.group(1) not in ("-", "|", "accounts"):
                acct = m.group(1).strip(",:")
                if acct not in accounts: accounts.append(acct)
                if re.search(r"\b(active|current)\b|\*", s, re.I): active = acct
            continue
        if in_sec:
            if not line.startswith((" ", "\t", "-", "*", "•")) and ":" in s and "@" not in s:
                in_sec = False; continue
            cleaned = re.sub(r"^[\s\-*•>]+", "", s)
            acct = cleaned.split()[0].strip(",:") if cleaned.split() else ""
            if acct and acct not in ("none", "(none)") and acct not in accounts:
                accounts.append(acct)
                if re.search(r"\b(active|current)\b", s, re.I) or s.startswith("*"): active = acct
    return accounts, active or (accounts[0] if accounts else "")

def discover_google() -> tuple[list[str], str]:
    try:
        r = subprocess.run(["opencode", "auth", "list", "--standalone"], capture_output=True, text=True, timeout=15)
        return parse_google_accounts(r.stdout) if r.returncode == 0 else ([], "")
    except Exception:
        return [], ""

def cmd_rotate_google(args: list[str]) -> int:
    exhausted, reset_at, reason, i = "", "", "quota-exhausted", 0
    while i < len(args):
        if args[i] in ("--exhausted", "--reset-at", "--reason") and i + 1 < len(args):
            if args[i] == "--exhausted": exhausted = args[i + 1]
            elif args[i] == "--reset-at": reset_at = args[i + 1]
            else: reason = args[i + 1]
            i += 2
        else: return 2
    with pool_lock():
        accounts, active = discover_google()
        if not accounts:
            print("exhausted", file=sys.stderr); return 3
        cd_path, now = state_dir() / "google-ai-cooldowns.json", time.time()
        try:
            raw = json.loads(cd_path.read_text(encoding="utf-8"))
            cd = {k: v for k, v in raw.items() if isinstance(v, dict) and float(v.get("reset_ts", 0)) > now} if isinstance(raw, dict) else {}
        except Exception:
            cd = {}
        cur = exhausted or active
        if cur:
            rts = _parse_reset(reset_at)
            cd[cur] = {"reset_ts": rts, "reset_at": datetime.fromtimestamp(rts, tz=timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), "reason": reason[:200]}
            _atomic_write_json(cd_path, cd)
        candidates = [a for a in accounts if a not in cd and a != cur]
        if not candidates:
            print("exhausted", file=sys.stderr); return 3
        sw = subprocess.run(["opencode", "auth", "switch", "--standalone", GOOGLE_PROVIDER, candidates[0]], capture_output=True, text=True, timeout=15)
        if sw.returncode != 0:
            print(f"switch failed: {sw.stderr.strip()}", file=sys.stderr); return 3
        print(candidates[0]); return 0

def main(argv: list[str]) -> int:
    if not argv:
        print("usage: opencode-account-pool.py <go-usage|list-google|classify-error|rotate-google>", file=sys.stderr); return 2
    cmd, rest = argv[0], argv[1:]
    if cmd == "go-usage": return cmd_go_usage()
    if cmd == "list-google":
        accts, active = discover_google()
        print(json.dumps({"accounts": accts, "active": active}) if "--json" in rest else "\n".join(accts))
        return 0 if accts else 1
    if cmd == "classify-error":
        print(classify_error(sys.stdin.read() if (not rest or rest[0] == "-") else " ".join(rest))); return 0
    if cmd == "rotate-google": return cmd_rotate_google(rest)
    return 2

if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
