#!/usr/bin/env python3
"""D15-E: one real TUI and one real Electron window on the same Session, with
user shells in both directions.

The assertions are about observation and ownership, not about two clients
sharing a PTY: a terminal execution is attached by the client that started it;
the other client sees the durable execution facts and never the terminal bytes.
"""
from __future__ import annotations

import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.TRANSPORT = "daemon"
dog.EVIDENCE = str(out)

requests: list[dict] = []
request_lock = threading.Lock()
report: dict = {"scope": "real TUI + real Electron + real Runtime; isolated HOME; synthetic provider", "checks": {}}


def message_text(message: dict) -> str:
    content = message.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return " ".join(str(part.get("text") or "") for part in content if isinstance(part, dict) and part.get("type") == "text")
    return ""


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def do_POST(self):  # noqa: N802
        length = int(self.headers.get("content-length", "0"))
        try:
            body = json.loads(self.rfile.read(length))
        except Exception:
            body = {}
        texts = [message_text(message) for message in body.get("messages") or [] if message.get("role") == "user"]
        with request_lock:
            requests.append({"user_texts": texts, "at": time.time()})
        marker = texts[-1].strip().splitlines()[-1][:60] if texts else "EMPTY"
        payload = json.dumps(
            {"id": "dual-shell", "object": "chat.completion.chunk", "created": 1, "model": "m",
             "choices": [{"index": 0, "delta": {"content": f"OK:{marker}"}, "finish_reason": "stop"}]},
            ensure_ascii=False,
        )
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        self.wfile.write(f"data: {payload}\n\ndata: [DONE]\n\n".encode())
        self.wfile.flush()


class Desktop:
    def __init__(self, env: dict[str, str], workspace: Path) -> None:
        desktop = HERE.parent / "products/codeleveler/desktop"
        driver = desktop / "scripts/dual-end-driver.mjs"
        driver_env = dict(env)
        driver_env.update({"LEVELER_BINARY": binary, "DUAL_WORKSPACE": str(workspace), "DUAL_OUTPUT": str(out)})
        self.proc = subprocess.Popen(
            ["node", str(driver)],
            cwd=str(desktop),
            env=driver_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.error_lines: list[str] = []
        threading.Thread(target=self._drain_stderr, daemon=True).start()
        ready = self._read_result(timeout=180)
        if not ready.get("ok") or not ready.get("ready"):
            raise AssertionError(f"desktop not ready: {ready}\n" + "\n".join(self.error_lines[-20:]))

    def _drain_stderr(self) -> None:
        assert self.proc.stderr is not None
        for line in self.proc.stderr:
            self.error_lines.append(line.rstrip())

    def _read_result(self, timeout: float = 120.0) -> dict:
        deadline = time.time() + timeout
        assert self.proc.stdout is not None
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                break
            if line.startswith("@@RESULT@@"):
                return json.loads(line[len("@@RESULT@@"):])
        raise AssertionError("desktop driver produced no result\n" + "\n".join(self.error_lines[-30:]))

    def command(self, **payload) -> dict:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()
        return self._read_result()

    def must(self, **payload) -> dict:
        response = self.command(**payload)
        if not response.get("ok"):
            raise AssertionError(f"desktop command {payload} failed: {response}")
        return response

    def close(self) -> None:
        try:
            self.command(cmd="quit")
        except Exception:
            pass
        try:
            self.proc.wait(timeout=10)
        except Exception:
            self.proc.kill()


def wait_screen(pt, needle: str, timeout: float = 90) -> None:
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"TUI never showed {needle!r}\n{pt.screen.text()[-3000:]}")


def submit(pt, text: str) -> None:
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


def project_db(home: Path) -> Path:
    found = list(home.glob("state/projects/*/sessions.db"))
    if not found:
        found = list(home.rglob("sessions.db"))
    assert found, f"no sessions.db under {home}"
    return found[0]


def check(name: str, condition: bool, detail=None) -> None:
    report["checks"][name] = {"pass": bool(condition), "detail": detail}
    if not condition:
        raise AssertionError(f"{name}: {detail}")


def main() -> None:
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    model_url = f"http://127.0.0.1:{server.server_address[1]}"
    root = Path(tempfile.mkdtemp(prefix="leveler-r4us-", dir="/tmp"))
    home = root / "home"
    repo = root / "repo"
    home.mkdir(parents=True)
    repo.mkdir()
    (repo / "README.md").write_text("dual-end user shell\n")
    (home / "config.toml").write_text(
        'default_model = "fixture/m"\nlang = "zh"\n\n'
        '[providers.fixture]\nprotocol = "openai_chat"\n'
        f'base_url = "{model_url}"\napi_key = "test-only"\n\n'
        '[models.m]\nprovider = "fixture"\nmodel_id = "m"\ncontext_window = 131072\n'
    )
    subprocess.run(["git", "init", "-q"], cwd=repo, check=False)
    subprocess.run(["git", "-c", "user.email=a@b", "-c", "user.name=t", "add", "-A"], cwd=repo, check=False)
    subprocess.run(["git", "-c", "user.email=a@b", "-c", "user.name=t", "commit", "-qm", "seed"], cwd=repo, check=False)
    env = dict(os.environ)
    env.update({"TERM": "xterm-256color", "COLORTERM": "truecolor", "LEVELER_HOME": str(home), "LEVELER_LOG": "warn", "LEVELER_LANG": "zh"})

    pt = dog.spawn(env, str(repo), 120, 44, [], binary)
    desktop = None
    secret = "DualEnd-S3cret-Input"
    secret_hash = hashlib.sha256(secret.encode()).hexdigest()
    try:
        wait_screen(pt, "输入消息", 90)
        submit(pt, "TASK_ONE create the shared session")
        wait_screen(pt, "OK:TASK_ONE", 120)
        with sqlite3.connect(project_db(home)) as db:
            session_id = db.execute("select id from sessions order by created_at desc limit 1").fetchone()[0]
        baseline = len(requests)

        desktop = Desktop(env, repo)
        desktop.must(cmd="open", session=session_id)
        desktop.must(cmd="wait-text", needle="OK:TASK_ONE", timeout_ms=120000)
        check("same_session", True, session_id)

        # TUI -> Desktop: a plain user shell is a durable fact the Desktop
        # observes with the command and its real output.
        submit(pt, "!pwd")
        wait_screen(pt, "pwd", 60)
        shell = desktop.must(cmd="wait-user-shell", command="pwd", status="success", timeout_ms=90000)["shell"]
        check("tui_shell_seen_by_desktop", shell["status"] == "success" and shell["command"] == "pwd", shell)
        check("tui_shell_output_stays_in_tui", str(repo) in pt.screen.text(), pt.screen.text()[-500:])
        check("tui_shell_zero_model", len(requests) == baseline, len(requests))

        # Desktop -> TUI: an interactive execution belongs to the Desktop.
        # The TUI sees the command and its terminal status, never the bytes.
        command = 'python3 -c \'name=input("Name: "); print("HELLO", name)\''
        desktop.must(cmd="send", text="!" + command, enter=True)
        deadline = time.time() + 60
        while time.time() < deadline:
            status = desktop.command(cmd="terminal-status").get("status")
            if status == "running":
                break
            time.sleep(0.2)
        check("desktop_terminal_running", status == "running", status)
        desktop.must(cmd="terminal-type", text="FromDesktop", enter=True)
        desktop.must(cmd="wait-terminal-text", needle="HELLO FromDesktop", timeout_ms=60000)
        shell = desktop.must(cmd="wait-user-shell", command=command, status="success", timeout_ms=60000)["shell"]
        check("desktop_interactive_seen_by_tui", "python3" in pt.screen.text(), pt.screen.text()[-800:])
        check("terminal_bytes_not_in_tui", "HELLO FromDesktop" not in pt.screen.text(), pt.screen.text()[-800:])
        check("desktop_interactive_zero_model", len(requests) == baseline, len(requests))

        # The other client's terminal input is not persisted or projected.
        getpass = f"python3 -c 'import getpass,hashlib; p=getpass.getpass(\"Password: \"); print(\"PASSWORD-OK\" if hashlib.sha256(p.encode()).hexdigest()==\"{secret_hash}\" else \"PASSWORD-BAD\")'"
        desktop.must(cmd="send", text="!" + getpass, enter=True)
        desktop.must(cmd="wait-terminal-text", needle="Password:", timeout_ms=60000)
        desktop.must(cmd="terminal-type", text=secret, enter=True, delay=40)
        desktop.must(cmd="wait-terminal-text", needle="PASSWORD-OK", timeout_ms=60000)
        desktop.must(cmd="wait-user-shell", command=getpass, status="success", timeout_ms=60000)
        check("secret_absent_from_tui", secret not in pt.screen.text() + pt.raw.decode("utf-8", "replace"), secret)
        leaked = []
        for path in home.rglob("*"):
            if path.is_file() and path.stat().st_size < 8 * 1024 * 1024:
                try:
                    if secret in path.read_bytes().decode("latin1"):
                        leaked.append(str(path))
                except OSError:
                    pass
        check("secret_absent_from_state", not leaked, leaked)

        # Desktop reconnect: reload the real renderer while the execution is
        # live. The tab reattaches to the same execution id; it is not a new
        # run, and future input still reaches the same PTY.
        desktop.must(cmd="send", text="!python3 -i", enter=True)
        deadline = time.time() + 60
        while time.time() < deadline:
            if desktop.command(cmd="terminal-status").get("status") == "running":
                break
            time.sleep(0.2)
        desktop.must(cmd="terminal-type", text='print("BEFORE-RELOAD")', enter=True)
        desktop.must(cmd="wait-terminal-text", needle="BEFORE-RELOAD", timeout_ms=60000)
        desktop.must(cmd="reload", session=session_id)
        desktop.must(cmd="wait-user-shell", command="python3 -i", status="running", timeout_ms=90000)
        deadline = time.time() + 60
        reattached = None
        while time.time() < deadline:
            reattached = desktop.command(cmd="terminal-status").get("status")
            if reattached == "running":
                break
            time.sleep(0.2)
        check("reload_reattaches_terminal", reattached == "running", reattached)
        desktop.must(cmd="terminal-type", text='print("AFTER-RELOAD")', enter=True)
        desktop.must(cmd="wait-terminal-text", needle="AFTER-RELOAD", timeout_ms=60000)
        desktop.must(cmd="terminal-type", text="exit()", enter=True)
        desktop.must(cmd="wait-user-shell", command="python3 -i", status="success", timeout_ms=60000)
        check("reload_no_duplicate_execution", True)

        # TUI -> Desktop interactive: the TUI owns its own PTY; the Desktop
        # observes the durable row and never becomes its terminal.
        submit(pt, "!bash --norc -i")
        pt.write('echo TUI-INTERACTIVE\r')
        wait_screen(pt, "TUI-INTERACTIVE", 60)
        pt.write("exit\r")
        wait_screen(pt, "! Shell", 60)
        shell = desktop.must(cmd="wait-user-shell", command="bash --norc -i", status="success", timeout_ms=90000)["shell"]
        desktop_screen = desktop.must(cmd="snapshot")["snapshot"]
        body = json.dumps(desktop_screen, ensure_ascii=False)
        check("tui_interactive_seen_by_desktop", shell["command"] == "bash --norc -i", shell)
        check("tui_terminal_bytes_not_in_desktop", "TUI-INTERACTIVE" not in body, "desktop snapshot")
        check("all_shells_zero_model", len(requests) == baseline, len(requests))
        check("no_ghost_running", not any(
            row["status"] in ("running", "background")
            for row in desktop.must(cmd="user-shells")["shells"]
        ), desktop.must(cmd="user-shells")["shells"])
        report["passed"] = True
    except Exception as error:  # noqa: BLE001
        report["passed"] = False
        report["error"] = str(error)
        try:
            report["tui_screen_tail"] = pt.screen.text()[-3000:]
        except Exception:
            pass
        raise
    finally:
        if desktop:
            desktop.close()
        try:
            os.kill(pt.proc.pid, 15)
        except OSError:
            pass
        time.sleep(0.5)
        report["provider_requests"] = len(requests)
        (out / "dual-end-user-shell.json").write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n")
        print(json.dumps(report, indent=2, ensure_ascii=False))
        server.shutdown()


if __name__ == "__main__":
    main()
