#!/usr/bin/env python3
"""Unit tests for skills/ds-dev-protocol/scripts/opencode-account-pool.py."""
import http.server
import importlib.util
import json
import os
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "opencode-account-pool.py"
SPEC = importlib.util.spec_from_file_location("opencode_account_pool", SCRIPT)
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class ClassifyErrorTests(unittest.TestCase):
    def test_monthly_and_window_exhaustion(self):
        for msg in [
            "Monthly quota exceeded for plan",
            "weekly rolling window exhausted",
            "provider.go-limit: usage_limit reached",
            "HTTP 429: insufficient_quota on billing account",
            "rate-limited on monthly allowance",
        ]:
            self.assertEqual(MOD.classify_error(msg), "quota-exhausted", msg)

    def test_burst_429_no_failover(self):
        for msg in [
            "HTTP 429 Too Many Requests: requests per minute exceeded",
            "RESOURCE_EXHAUSTED: RPM limit hit, retry after 5s",
            "429 rate limit exceeded, slow down",
        ]:
            self.assertEqual(MOD.classify_error(msg), "burst-429", msg)

    def test_unsupported_feature_never_fails_over(self):
        for msg in [
            "HTTP 400: google_search tool is not supported on OAuth",
            "HTTP 403: File Search unsupported feature for this plan",
            "HTTP 429: text-to-speech (TTS) not available for OAuth",
            "400 image generation / imagen not supported",
        ]:
            self.assertEqual(MOD.classify_error(msg), "unsupported-feature", msg)


class AccountPoolCliTests(unittest.TestCase):
    def setUp(self):
        self.td = tempfile.TemporaryDirectory()
        self.root = Path(self.td.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.state = self.root / "state"
        self.state.mkdir()
        self.switch_log = self.root / "switches.log"
        self.fake_opencode = self.bin / "opencode"
        self.fake_opencode.write_text(
            f"""#!/usr/bin/env bash
if [ "$1 $2" = "auth list" ]; then
  cat <<'OUT'
Google AI Ultra plan:
  * acct-one (active)
  - acct-two
  - acct-three
OUT
  exit 0
fi
if [ "$1 $2" = "auth switch" ]; then
  printf '%s|%s\\n' "$4" "$5" >> "{self.switch_log}"
  exit 0
fi
exit 1
""",
            encoding="utf-8",
        )
        self.fake_opencode.chmod(self.fake_opencode.stat().st_mode | stat.S_IXUSR)

    def tearDown(self):
        self.td.cleanup()

    def run_pool(self, *args, extra_env=None):
        env = os.environ.copy()
        env["PATH"] = f"{self.bin}:{env.get('PATH', '')}"
        env["XDG_STATE_HOME"] = str(self.state)
        env["HOME"] = str(self.root / "home")
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        if extra_env:
            env.update(extra_env)
        return subprocess.run(
            [sys.executable, "-B", str(SCRIPT), *args],
            capture_output=True,
            text=True,
            env=env,
        )

    def test_list_google_discovers_connected_accounts(self):
        r = self.run_pool("list-google")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip().splitlines(), ["acct-one", "acct-two", "acct-three"])

    def test_rotate_google_cycles_all_accounts_then_exits_3(self):
        r1 = self.run_pool("rotate-google", "--reason", "monthly quota exceeded")
        self.assertEqual(r1.returncode, 0, r1.stderr)
        self.assertEqual(r1.stdout.strip(), "acct-two")

        r2 = self.run_pool("rotate-google", "--exhausted", "acct-two", "--reason", "monthly quota exceeded")
        self.assertEqual(r2.returncode, 0, r2.stderr)
        self.assertEqual(r2.stdout.strip(), "acct-three")

        r3 = self.run_pool("rotate-google", "--exhausted", "acct-three", "--reason", "monthly quota exceeded")
        self.assertEqual(r3.returncode, 3)
        self.assertIn("exhausted", r3.stderr)

        switches = self.switch_log.read_text(encoding="utf-8").strip().splitlines()
        self.assertEqual(
            switches,
            [
                "Google AI Ultra plan|acct-two",
                "Google AI Ultra plan|acct-three",
            ],
        )

    def test_expired_cooldown_is_reclaimed(self):
        cd_dir = self.state / "ds-dev-protocol"
        cd_dir.mkdir(parents=True, exist_ok=True)
        (cd_dir / "google-ai-cooldowns.json").write_text(
            json.dumps({"acct-two": {"reset_ts": time.time() - 10, "reason": "old"}}),
            encoding="utf-8",
        )
        r = self.run_pool("rotate-google", "--exhausted", "acct-one")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "acct-two")

    def test_go_usage_detects_rate_limited_and_degrades_gracefully(self):
        payload = {"rolling": {"status": "rate-limited", "resetAt": "2026-12-30T14:00:00Z"}}

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                data = json.dumps(payload).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *_args):
                pass

        srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            url = f"http://127.0.0.1:{srv.server_port}/usage"
            r = self.run_pool("go-usage", extra_env={"OPENCODE_GO_USAGE_URL": url, "OPENCODE_GO_API_KEY": "secret-tok"})
            self.assertEqual(r.returncode, 3)
            self.assertIn("rate-limited", r.stdout)
            self.assertNotIn("secret-tok", r.stdout + r.stderr)

            payload["rolling"] = {"status": "ok", "remaining": 50}
            r_ok = self.run_pool("go-usage", extra_env={"OPENCODE_GO_USAGE_URL": url, "OPENCODE_GO_API_KEY": "secret-tok"})
            self.assertEqual(r_ok.returncode, 0)
            self.assertEqual(r_ok.stdout.strip(), "ok")
        finally:
            srv.shutdown()
            srv.server_close()

        # Degrades gracefully when no token is configured
        r_grace = self.run_pool("go-usage", extra_env={"OPENCODE_GO_API_KEY": "", "OPENCODE_API_KEY": ""})
        self.assertEqual(r_grace.returncode, 0)


if __name__ == "__main__":
    unittest.main()
