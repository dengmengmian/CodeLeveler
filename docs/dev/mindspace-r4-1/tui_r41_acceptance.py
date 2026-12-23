#!/usr/bin/env python3
"""Real PTY acceptance for MindSpace R4.1 visual analysis surfacing in TUI.

Isolated HOME/Vault + scripted multimodal fixture provider + real binary on a
real PTY. A completed scanned-PDF OCR row and a live running image OCR row are
created over the same state through the CLI host path, then the TUI `/memory`
Resources detail shows provider/model, running and completed states, real
usage, model-derived result text and page/source lineage.
"""
import http.server
import json
import os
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
REQUESTS = []
DELAY = 10.0


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        body = self.rfile.read(length).decode("utf-8", "replace")
        REQUESTS.append(body)
        time.sleep(DELAY)
        arguments = json.dumps({
            "visible_text": "TUI_VISUAL_OCR_TOKEN 部署手册 第一页 ALPHA_R4_PDF",
            "has_readable_text": True,
            "text_regions": ["TUI_VISUAL_OCR_TOKEN 部署手册 第一页 ALPHA_R4_PDF"],
            "visual_description": "",
            "elements": [],
            "interpretations": [],
            "unknowns": [],
            "unreadable_regions": [],
        }, ensure_ascii=False)
        response = json.dumps({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": None,
                    "tool_calls": [{
                        "id": "call_tui_visual",
                        "type": "function",
                        "function": {
                            "name": "record_visual_analysis",
                            "arguments": arguments,
                        },
                    }],
                },
                "finish_reason": "tool_calls",
            }],
            "usage": {
                "prompt_tokens": 180,
                "completion_tokens": 35,
                "total_tokens": 215,
                "prompt_tokens_details": {"cached_tokens": 20},
            },
        }).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)
        self.wfile.flush()

    def log_message(self, *_):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
temp = tempfile.mkdtemp(prefix="r41tui-", dir="/tmp")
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
init = subprocess.run([BIN, "mindspace", "init", "--vault", vault, "--state", state, "--name", "TUI R41 Space", "--json"], env=env, capture_output=True, text=True, timeout=30)
assert init.returncode == 0, init.stderr
space_id = json.loads(init.stdout)["space_id"]


def import_asset(path):
    result = subprocess.run([BIN, "mindspace", "assets", "import", "--vault", vault, "--state", state, path, "--json"], env=env, capture_output=True, text=True, timeout=30)
    payload = json.loads(result.stdout)
    return payload["outcome"]["asset"]["asset_id"], payload["outcome"]["asset"]["content_hash"]


image_path = os.path.join(FIXTURES, "text-zh-p1.png")
scan_path = os.path.join(FIXTURES, "scan-zh-p1.pdf")
image_id, image_hash = import_asset(image_path)
scan_id, scan_hash = import_asset(scan_path)

with open(os.path.join(home, "config.toml"), "w") as fh:
    fh.write(f'''default_model = "fixture/m"
lang = "zh"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:{server.server_address[1]}"

[models.m]
provider = "fixture"
model_id = "m"
protocol = "openai_chat"
streaming = true
tool_calling = true
vision = true
context_window = 131072
reliable_context = 65536
max_output_tokens = 4096
max_parallel_tool_calls = 1
pricing = {{ input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }}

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
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
''')

# 1. Complete a scanned-PDF page OCR row synchronously through the CLI host.
scan_run = subprocess.run([
    BIN, "mindspace", "assets", "visual-analyze",
    "--vault", vault, "--state", state, scan_id,
    "--kind", "ocr", "--pages", "1", "--model", "fixture/m", "--consent", "--json",
], env=env, capture_output=True, text=True, timeout=60)
assert scan_run.returncode == 0, f"scan visual analyze failed: {scan_run.stdout}\n{scan_run.stderr}"
scan_payload = json.loads(scan_run.stdout)
assert scan_payload["result"]["ok"], scan_payload
assert scan_payload["analyses"][0]["status"] == "completed", scan_payload
assert "ALPHA_R4_PDF" in scan_payload["analyses"][0]["result"]["visible_text"]
print("scan visual analyze completed via CLI")

argv = [BIN, "--repo", repo, "tui", "--in-process", "--auto-approve", "--permission", "full-access"]
pty = pty_dogfood.Pty(argv, env, 140, 48)
running_run = None
checks = []


def check(name, ok, detail=""):
    checks.append({"name": name, "ok": bool(ok)})
    print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" · {detail[:500]}" if detail and not ok else ""))


def wait_until(predicate, timeout=25.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if predicate():
            return True
        time.sleep(0.2)
    return predicate()


def select_asset(name):
    for _ in range(8):
        screen = pty.screen.text()
        if f"› {name}" in screen or f"›{name}" in screen:
            return True
        pty.key("j")
        time.sleep(0.35)
    return False


try:
    check("boot paints real frame", pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60))
    pty.write("/memory")
    time.sleep(0.3)
    pty.key("\r")
    check("/memory opens Knowledge Space", pty.wait_for("知识空间 · MindSpace 模式", timeout=20))
    check("status shows TUI R41 Space", pty.wait_for("TUI R41 Space", timeout=20))
    pty.key("4")
    check("resources tab lists image", pty.wait_for("text-zh-p1.png", timeout=20), pty.screen.text()[:1800])
    check("resources tab lists scanned pdf", pty.wait_for("scan-zh-p1.pdf", timeout=20), pty.screen.text()[:1800])

    # Start a live running image OCR row now; the mock endpoint delays 6s.
    running_run = subprocess.Popen([
        BIN, "mindspace", "assets", "visual-analyze",
        "--vault", vault, "--state", state, image_id,
        "--kind", "ocr", "--model", "fixture/m", "--consent", "--json",
    ], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    # Wait until the separate CLI process has durably created the running row,
    # then open the detail while the provider call is still in flight.
    running_visible = False
    deadline = time.time() + 8.0
    while time.time() < deadline:
        inspect = subprocess.run([
            BIN, "mindspace", "assets", "visual-show",
            "--vault", vault, "--state", state, image_id, "--json",
        ], env=env, capture_output=True, text=True, timeout=20)
        if inspect.returncode == 0:
            rows = json.loads(inspect.stdout).get("analyses", [])
            if any(row.get("status") == "running" for row in rows):
                running_visible = True
                break
        time.sleep(0.25)
    check("running row persisted before TUI detail", running_visible)
    check("select image asset", select_asset("text-zh-p1.png"), pty.screen.text()[:1800])
    pty.key("\r")
    check(
        "running visual row and vision model visible",
        wait_until(lambda: "running" in pty.screen.text() and "fixture/m" in pty.screen.text(), 15),
        pty.screen.text()[:2200],
    )
    print("--- running detail ---")
    print(pty.screen.text()[:2600])

    running_stdout, running_stderr = running_run.communicate(timeout=60)
    assert running_run.returncode == 0, f"running visual analyze failed: {running_stdout}\n{running_stderr}"
    running_payload = json.loads(running_stdout)
    assert running_payload["analyses"][0]["status"] == "completed", running_payload

    # Re-open detail after completion (Esc back to list, Enter again).
    pty.key("\x1b")
    time.sleep(0.4)
    check("select image asset again", select_asset("text-zh-p1.png"), pty.screen.text()[:1800])
    pty.key("\r")
    check(
        "completed image OCR result usage and lineage visible",
        wait_until(lambda: all(token in pty.screen.text() for token in [
            "completed", "TUI_VISUAL_OCR_TOKEN", "requests 1", "model_derived", "src_"
        ]), 20),
        pty.screen.text()[:2600],
    )
    print("--- completed image detail ---")
    print(pty.screen.text()[:2600])
    pty.key("\x1b")
    time.sleep(0.4)

    # Scanned PDF row shows page-grounded model-derived OCR text.
    check("select scanned pdf asset", select_asset("scan-zh-p1.pdf"), pty.screen.text()[:1800])
    pty.key("\r")
    check(
        "scanned pdf page grounding and usage visible",
        wait_until(lambda: all(token in pty.screen.text() for token in [
            "completed", "page 1", "TUI_VISUAL_OCR_TOKEN", "source page: 1", "requests 1"
        ]), 20),
        pty.screen.text()[:2600],
    )
    print("--- scanned pdf detail ---")
    print(pty.screen.text()[:2600])
    pty.key("\x1b")
    time.sleep(0.4)

    pty.key("\x1b")
    check("Esc closes Knowledge Space", wait_until(lambda: "知识空间 · MindSpace 模式" not in pty.screen.text(), 10))
    check("provider received real image data URI", any("data:image/png;base64," in body for body in REQUESTS), str(len(REQUESTS)))
    check("both OCR requests reached provider", len(REQUESTS) == 2, str(len(REQUESTS)))
finally:
    try:
        pty.proc.terminate()
        pty.proc.wait(timeout=5)
    except Exception:
        try:
            pty.proc.kill()
        except Exception:
            pass
    try:
        if running_run is not None and running_run.poll() is None:
            running_run.kill()
    except Exception:
        pass
    server.shutdown()

failed = [item["name"] for item in checks if not item["ok"]]
print(json.dumps({"checks": checks, "failed": failed, "passed": not failed, "requests": len(REQUESTS)}, ensure_ascii=False, indent=2))
sys.exit(1 if failed else 0)
