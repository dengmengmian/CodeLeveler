#!/usr/bin/env python3
"""Real PTY acceptance for the TUI `/memory` MindSpace mode.

Isolated HOME/Vault + fixture provider. Drives the real binary on a real PTY,
runs a turn that Capture/Dream turns into a pending proposal, opens `/memory`,
checks status/list/preview, reviews and commits the proposal, previews the
generated note, and confirms Esc restores the conversation.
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
COUNTS = {"turns": 0, "captures": 0, "organizers": 0}


def find_payload(value):
    if isinstance(value, str):
        try:
            parsed = json.loads(value)
            if isinstance(parsed, dict) and "organizer_prompt_version" in parsed:
                return parsed
        except Exception:
            pass
        key = '"organizer_prompt_version"'
        at = value.find(key)
        if at >= 0:
            start = value.rfind("{", 0, at)
            if start >= 0:
                depth = 0
                in_string = False
                escaped = False
                for index in range(start, len(value)):
                    ch = value[index]
                    if in_string:
                        if escaped:
                            escaped = False
                        elif ch == "\\":
                            escaped = True
                        elif ch == '"':
                            in_string = False
                        continue
                    if ch == '"':
                        in_string = True
                    elif ch == "{":
                        depth += 1
                    elif ch == "}":
                        depth -= 1
                        if depth == 0:
                            try:
                                parsed = json.loads(value[start:index + 1])
                                if isinstance(parsed, dict) and "organizer_prompt_version" in parsed:
                                    return parsed
                            except Exception:
                                return None
        return None
    if isinstance(value, list):
        for item in value:
            found = find_payload(item)
            if found:
                return found
    elif isinstance(value, dict):
        for item in value.values():
            found = find_payload(item)
            if found:
                return found
    return None


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        raw = self.rfile.read(length)
        body = json.loads(raw or b"{}")
        tools = [tool.get("function", {}).get("name") for tool in body.get("tools", [])]

        def json_tool(name, arguments):
            frame = {
                "id": f"pty-{name}",
                "object": "chat.completion",
                "created": 1,
                "model": "m",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": None,
                        "tool_calls": [{
                            "id": f"call_{name}",
                            "type": "function",
                            "function": {"name": name, "arguments": json.dumps(arguments)},
                        }],
                    },
                    "finish_reason": "tool_calls",
                }],
                "usage": {"prompt_tokens": 100, "completion_tokens": 30},
            }
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps(frame).encode())
            self.wfile.flush()

        if "record_memory_observations" in tools:
            COUNTS["captures"] += 1
            json_tool("record_memory_observations", {
                "outcome": "observations",
                "observations": [{
                    "type": "project",
                    "topic_hint": "Deployment",
                    "statement": "The deploy window is Friday.",
                    "keywords": ["deploy", "friday"],
                    "aliases": [],
                    "body": None,
                }],
            })
            return
        if "record_mindspace_proposals" in tools:
            COUNTS["organizers"] += 1
            payload = find_payload(body)
            capture_file = None
            if payload and payload.get("claimed_observations"):
                capture_file = payload["claimed_observations"][0].get("capture_file")
            if not capture_file:
                json_tool("record_mindspace_proposals", {"items": []})
                return
            json_tool("record_mindspace_proposals", {
                "items": [{
                    "decision": "create_new",
                    "category": "knowledge",
                    "title": "部署窗口说明",
                    "filename": "部署窗口说明",
                    "content": "部署窗口为周五。The deploy window is Friday.",
                    "evidence": [capture_file],
                }],
            })
            return
        COUNTS["turns"] += 1
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for frame in [
            {"id": "t", "object": "chat.completion.chunk", "created": 1, "model": "m",
             "choices": [{"index": 0, "delta": {"content": "PTY_OK"}, "finish_reason": None}]},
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
temp = tempfile.mkdtemp(prefix="r3tui-", dir="/tmp")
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
init = subprocess.run([BIN, "mindspace", "init", "--vault", vault, "--state", state, "--name", "TUI Space", "--json"], env=env, capture_output=True, text=True, timeout=30)
assert init.returncode == 0, init.stderr
space_id = json.loads(init.stdout)["space_id"]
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
auto_capture = true
auto_dream = true
dream_min_pending = 1
idle_secs = 1
recall_limit = 5
recall_max_bytes = 4096
''')
argv = [BIN, "--repo", repo, "tui", "--in-process", "--auto-approve", "--permission", "full-access"]
pty = pty_dogfood.Pty(argv, env, 120, 44)
checks = []


def check(name, ok, detail=""):
    checks.append({"name": name, "ok": bool(ok)})
    print(f"[{'PASS' if ok else 'FAIL'}] {name}" + (f" · {detail[:200]}" if detail and not ok else ""))


def wait_until(predicate, timeout=20.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if predicate():
            return True
        time.sleep(0.2)
    return predicate()


try:
    check("boot paints real frame", pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60))
    pty.write("Please remember the deploy window is Friday.")
    time.sleep(0.3)
    pty.key("\r")
    check("fixture turn settles", pty.wait_for("PTY_OK", timeout=30))
    check("capture and dream ran", wait_until(lambda: COUNTS["captures"] >= 1 and COUNTS["organizers"] >= 1, 45), json.dumps(COUNTS))
    time.sleep(1.0)

    pty.write("/memory")
    time.sleep(0.3)
    pty.key("\r")
    check("/memory opens Knowledge Space", pty.wait_for("知识空间 · MindSpace 模式", timeout=20))
    check("space status loads", pty.wait_for("TUI Space", timeout=20))
    check("notes list loads", pty.wait_for("Home.md", timeout=20))
    print("--- after notes load ---")
    print(pty.screen.text()[:2200])

    # Preview Home note.
    pty.key("\r")
    check("note preview loads", pty.wait_for("MindSpace knowledge space home", timeout=20))
    pty.key("\x1b")
    time.sleep(0.5)

    # Proposal review: approve then commit.
    pty.key("2")
    check("proposal list shows pending item", pty.wait_for("部署窗口说明.md", timeout=20))
    check("proposal row is pending", pty.wait_for("pending", timeout=20))
    print("--- proposal list ---")
    print(pty.screen.text()[:2200])
    pty.key("\r")
    detail_ok = pty.wait_for("证据:", timeout=20) and pty.wait_for("The deploy window is Friday", timeout=20)
    check("proposal detail opens with evidence", detail_ok)
    pty.key("a")
    approved_ok = wait_until(lambda: "状态: approved" in pty.screen.text(), 20)
    check("proposal approves in TUI", approved_ok)
    pty.key("c")
    proposal_file = os.path.join(vault, "03-Knowledge", "部署窗口说明.md")
    committed = wait_until(lambda: os.path.isfile(proposal_file) and "部署窗口为周五" in open(proposal_file, encoding="utf-8").read(), 30)
    check("proposal commits through authority", committed)
    applied_ok = wait_until(lambda: "状态: applied" in pty.screen.text(), 20)
    check("TUI shows applied state", applied_ok)
    print("--- after commit ---")
    print(pty.screen.text()[:2200])
    pty.key("\x1b")
    time.sleep(0.6)

    # Notes list now includes the committed note; preview it.
    pty.key("1")
    check("committed note appears in notes list", pty.wait_for("部署窗口说明", timeout=20))
    for _ in range(5):
        if "› 部署窗口说明" in pty.screen.text() or "›部署窗口说明" in pty.screen.text():
            break
        pty.key("j")
        time.sleep(0.3)
    selected_ok = "› 部署窗口说明" in pty.screen.text() or "›部署窗口说明" in pty.screen.text()
    print("selected committed note:", selected_ok)
    pty.key("\r")
    preview_ok = pty.wait_for("部署窗口为周五", timeout=20)
    if not preview_ok:
        print("--- preview screen ---")
        print(pty.screen.text()[:2200])
    check("committed note preview shows body", preview_ok)
    pty.key("\x1b")
    time.sleep(0.4)

    # Exit restores the conversation with the earlier turn.
    pty.key("\x1b")
    check("Esc closes Knowledge Space", wait_until(lambda: "知识空间 · MindSpace 模式" not in pty.screen.text(), 10))
    check("conversation restored", pty.wait_for("PTY_OK", timeout=10))
    print("--- final screen ---")
    print(pty.screen.text()[:2200])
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
print(json.dumps({"passed": passed, "counts": COUNTS, "checks": checks}, ensure_ascii=False, indent=2))
sys.exit(0 if passed else 1)
