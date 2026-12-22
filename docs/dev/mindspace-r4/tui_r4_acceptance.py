#!/usr/bin/env python3
"""Real PTY acceptance for the TUI `/memory` Resources tab (R4).

Isolated HOME/Vault + fixture provider + real binary on a real PTY. Imports
assets through the production CLI, then verifies TUI counts, list statuses,
grounded detail (page/chunk/source), asset search and Esc restoration.
"""
import http.server
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), "../../.."))
sys.path.insert(0, os.path.join(REPO, "scripts"))
import pty_dogfood  # noqa: E402

BIN = os.path.join(REPO, "target/debug/leveler")
FIXTURES = os.path.join(os.path.dirname(__file__), "fixtures")


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        self.rfile.read(length)
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for frame in [
            {"id": "t", "object": "chat.completion.chunk", "created": 1, "model": "m",
             "choices": [{"index": 0, "delta": {"content": "PTY_R4_OK"}, "finish_reason": None}]},
            {"id": "t", "object": "chat.completion.chunk", "created": 1, "model": "m",
             "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]},
        ]:
            self.wfile.write(("data: " + json.dumps(frame) + "\n\n").encode())
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
temp = tempfile.mkdtemp(prefix="r4tui-", dir="/tmp")
home = os.path.join(temp, "home")
repo = os.path.join(temp, "repo")
vault = os.path.join(home, "mindspace", "vault")
state = os.path.join(home, "mindspace", "state")
os.makedirs(home)
os.makedirs(os.path.join(repo, ".leveler"))
with open(os.path.join(repo, ".leveler", "config.yaml"), "w") as fh:
    fh.write("{}\n")
subprocess.run(["git", "init", "-q"], cwd=repo, check=False)
subprocess.run(["git", "-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "seed"], cwd=repo, check=False)
env = dict(os.environ)
env.update({"TERM": "xterm-256color", "COLORTERM": "truecolor", "LEVELER_HOME": home, "LEVELER_LOG": "warn"})
init = subprocess.run([BIN, "mindspace", "init", "--vault", vault, "--state", state, "--name", "TUI R4 Space", "--json"], env=env, capture_output=True, text=True, timeout=30)
assert init.returncode == 0, init.stderr
space_id = json.loads(init.stdout)["space_id"]
imported_ids = []
for name in ["manual-zh.pdf", "notes-zh.txt", "scanned.pdf"]:
    result = subprocess.run([BIN, "mindspace", "assets", "import", "--vault", vault, "--state", state, os.path.join(FIXTURES, name), "--json"], env=env, capture_output=True, text=True, timeout=30)
    if name == "scanned.pdf":
        assert result.returncode == 2, f"scanned pdf should exit 2: {result.stdout}\n{result.stderr}"
    else:
        assert result.returncode == 0, result.stderr
    imported_ids.append(json.loads(result.stdout)["outcome"]["asset"]["asset_id"])
with open(os.path.join(home, "config.toml"), "w") as fh:
    fh.write(f'''default_model = "fixture/m"
lang = "zh"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:{server.server_address[1]}"
api_key = "test-only"

[models.m]
provider = "fixture"
model_id = "m"
protocol = "openai_chat"
context_window = 131072

[assist]
prompt_suggestions = false
away_summary = false

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 120
recall_limit = 5
recall_max_bytes = 4096
''')
argv = [BIN, "--repo", repo, "tui", "--in-process", "--auto-approve", "--permission", "full-access"]
pty = pty_dogfood.Pty(argv, env, 120, 44)
checks = []


def check(name, ok, detail=""):
    checks.append({"name": name, "ok": bool(ok)})
    print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" · {detail[:300]}" if detail and not ok else ""))


def wait_until(predicate, timeout=20.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if predicate():
            return True
        time.sleep(0.2)
    return predicate()


try:
    check("boot paints real frame", pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60))
    pty.write("/memory")
    time.sleep(0.3)
    pty.key("\r")
    check("/memory opens Knowledge Space", pty.wait_for("知识空间 · MindSpace 模式", timeout=20))
    check("status shows TUI R4 Space", pty.wait_for("TUI R4 Space", timeout=20))
    check("status counts assets", pty.wait_for("资料 3", timeout=20), pty.screen.text()[:1500])
    pty.key("4")
    check("resources tab lists parsed pdf", pty.wait_for("manual-zh.pdf", timeout=20))
    check("resources tab lists parsed text", pty.wait_for("notes-zh.txt", timeout=20))
    check("resources tab lists scanned failure status", pty.wait_for("scanned.pdf", timeout=20) and pty.wait_for("text_unavailable", timeout=10))
    print("--- resources list ---")
    print(pty.screen.text()[:2400])

    # Move selection to manual-zh.pdf if not first and open detail.
    for _ in range(5):
        if "› manual-zh.pdf" in pty.screen.text() or "›manual-zh.pdf" in pty.screen.text():
            break
        pty.key("j")
        time.sleep(0.3)
    pty.key("\r")
    check("asset detail loads page grounding", pty.wait_for("page 1", timeout=20) and pty.wait_for("ALPHA_R4_PDF", timeout=20), pty.screen.text()[:1800])
    check("asset detail shows source lineage", wait_until(lambda: "src_" in pty.screen.text() and "source" in pty.screen.text(), 20))
    print("--- asset detail ---")
    print(pty.screen.text()[:2400])
    pty.key("\x1b")
    time.sleep(0.4)

    # Search assets from the resources tab.
    pty.key("/")
    time.sleep(0.2)
    pty.write("ALPHA_R4_PDF")
    time.sleep(0.3)
    pty.key("\r")
    time.sleep(0.3)
    search_ok = wait_until(lambda: "p.1" in pty.screen.text() and "ALPHA_R4_PDF" in pty.screen.text(), 25)
    check("asset search returns grounded page hit", search_ok, pty.screen.text()[:2000])
    print("--- asset search ---")
    print(pty.screen.text()[:2400])
    pty.key("\x1b")
    time.sleep(0.4)

    # Esc closes overlay and restores conversation.
    pty.key("\x1b")
    check("Esc closes Knowledge Space", wait_until(lambda: "知识空间 · MindSpace 模式" not in pty.screen.text(), 10))
    print("--- final screen ---")
    print(pty.screen.text()[:1800])
finally:
    try:
        pty.proc.terminate()
        pty.proc.wait(timeout=5)
    except Exception:
        try:
            pty.proc.kill()
        except Exception:
            pass
    server.shutdown()
    shutil.rmtree(temp, ignore_errors=True)

passed = all(item["ok"] for item in checks)
print(json.dumps({"passed": passed, "checks": checks}, ensure_ascii=False, indent=2))
sys.exit(0 if passed else 1)
