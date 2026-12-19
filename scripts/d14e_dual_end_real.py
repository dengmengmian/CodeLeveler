#!/usr/bin/env python3
"""D14-E: one real-provider session across TUI, Desktop, image, loss and resume.

Everything except the model endpoint script is real: the `leveler` binary, a
daemon runtime, the TUI on a real PTY, the Electron renderer through its own
driver, the SQLite journal, and the configured provider. The model is not
scripted, so assertions read durable facts and independently run the business
acceptance instead of matching prose.

The session chain is:

  1. the TUI opens a Goal task;
  2. the real Electron window opens the SAME session;
  3. the Desktop appends a message and a real PNG while the turn runs;
  4. a client submits a user message over the real local socket and closes
     without reading the ACK (a real lost acknowledgement, not a mock);
  5. the Desktop process is killed and reopened; no input is duplicated;
  6. the Goal settles and hidden business acceptance runs outside the agent;
  7. a new turn starts, the runtime is SIGKILLed with a tool call in flight;
  8. the TUI reopens the same session, acknowledges the recovery gate, and the
     user continues; no one-time effect is replayed.

Usage:
    python3 scripts/d14e_dual_end_real.py <binary> <output-dir>

Exit 0 means every check held. 2 means the environment (provider config or
Electron) is unavailable, which is BLOCKED, not a product pass.
"""

from __future__ import annotations

import base64
import http.client
import json
import os
import re
import signal
import socket
import sqlite3
import struct
import subprocess
import sys
import threading
import time
import urllib.parse
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
dog.TRANSPORT = "daemon"
report = dog.Report("d14e-dual-end-real")

PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk"
    "+A8AAQUBAScY42YAAAAASUVORK5CYII="
)

TASK = (
    "/goal 为这个 Python 项目增加 multiply(a, b) 函数并补充 tests/test_calculator.py "
    "的测试，README 的功能列表加入 multiply。开始实现前，先用 run_command 前台运行 "
    "`sleep 20` 作为等待窗口（program=sleep, args=[\"20\"]，timeout_seconds 60）；"
    "它只是等待，不作为任何需求的验证证据，不要把它登记进 declare_scope 的 verification。"
    "等它结束后再改文件。最后运行 python3 -m unittest discover -s tests 并通过。"
)
APPEND = "补充：README 的功能列表必须包含 multiply；不要修改 add 和 subtract 的行为。"
ACK_LOST = "补充：测试必须覆盖 multiply(6, 7) == 42。"
IMAGE_TEXT = "D14E-IMAGE 这是参考图；不需要按图片修改实现。"
SECOND_TASK = (
    "先用 run_command 前台运行 `sleep 20` 作为环境检查"
    "（program=sleep, args=[\"20\"], timeout_seconds 60）；它结束后，"
    "用 run_command 运行 `printf 'SECOND-OK\\n' >> second.txt`"
    "（只运行一次，不要用 write_file）。只做这两步，然后结束。"
)
CONTINUE = (
    "如果 second.txt 已经是正确内容，不要重复写入；然后创建 third.txt，"
    "内容正好一行 THIRD-OK，完成后给我最终回答。"
)


def now() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%S%z", time.localtime())


def session_db(home: Path) -> Path | None:
    matches = sorted(home.glob("state/projects/*/sessions.db"))
    return matches[0] if matches else None


def rows(db: Path, sql: str, args=()) -> list[dict]:
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, args)]
    finally:
        conn.close()


def sleep_run_starts(db: Path) -> int:
    """Count started run_command calls that actually run `sleep 20`.

    The event payload is a JSON string inside a JSON string; matching its
    escaped text with SQL LIKE is brittle. Parse the two layers instead.
    """
    count = 0
    for row in rows(db, "select payload from events where type='tool_call_started'"):
        try:
            event = json.loads(row["payload"])
            body = event.get("payload") or {}
            if body.get("name") != "run_command":
                continue
            arguments = json.loads(body.get("arguments") or "{}")
            if arguments.get("program") == "sleep" and arguments.get("args") == ["20"]:
                count += 1
        except (json.JSONDecodeError, TypeError):
            continue
    return count


def wait_until(predicate, timeout: float, interval: float = 0.5):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            value = predicate()
        except Exception:
            value = None
        if value:
            return value
        time.sleep(interval)
    return None


def write_frame(sock: socket.socket, value: dict) -> None:
    data = json.dumps(value).encode()
    sock.sendall(struct.pack(">I", len(data)) + data)


def read_frame(sock: socket.socket) -> dict:
    header = b""
    while len(header) < 4:
        chunk = sock.recv(4 - len(header))
        if not chunk:
            raise ConnectionError("frame header closed")
        header += chunk
    length = struct.unpack(">I", header)[0]
    body = b""
    while len(body) < length:
        chunk = sock.recv(length - len(body))
        if not chunk:
            raise ConnectionError("frame body closed")
        body += chunk
    return json.loads(body)


def runtime_socket(home: Path) -> Path:
    paths = sorted(home.glob("run/sockets/*.sock"))
    if not paths:
        raise AssertionError("no daemon socket under the isolated home")
    return paths[0]


def submit_without_ack(home: Path, session: str, content: str) -> bool:
    """Admit one real user message and close before reading its ACK.

    The handshake ACK is read; only the command's ACK is lost. The frame is
    the production wire shape, so this is the transport failure a client sees
    when the connection dies after the runtime accepted the command. The
    durable input row is the admission fact; the socket is closed without
    reading the command response once that fact exists, so the test does not
    confuse "closed before the runtime read the frame" with "ACK lost".
    """
    path = runtime_socket(home)
    token = path.with_suffix(".token").read_text().strip()
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    admitted = False
    try:
        sock.settimeout(10)
        sock.connect(str(path))
        write_frame(
            sock,
            {
                "protocol": {"major": 1, "minor": 0},
                "capabilities": [],
                "body": {"token": token},
            },
        )
        read_frame(sock)  # handshake acknowledgement
        command_id = str(uuid.uuid4())
        issued_at = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        # Production clients use the idempotent envelope path (`deliver`);
        # raw `send` is only a low-level/testing seam and does not journal the
        # input. The inner envelope is part of WireRequest::Deliver.
        write_frame(
            sock,
            {
                "protocol": {"major": 1, "minor": 0},
                "capabilities": [],
                "body": {
                    "type": "deliver",
                    "body": {
                        "protocol": {"major": 1, "minor": 0},
                        "capabilities": [],
                        "body": {
                            "command_id": command_id,
                            "session_id": session,
                            "expected_version": None,
                            "issued_at": issued_at,
                            "command": {
                                # The message arrives while the Goal turn is
                                # running; an ordinary SubmitMessage is refused
                                # with "already has an active turn". A running
                                # append is the production steer command.
                                "type": "steer_user_input",
                                "session_id": session,
                                "content": content,
                                "attachments": [],
                            },
                        },
                    },
                },
            },
        )
        db = session_db(home)
        if db is not None:
            admitted = wait_until(
                lambda: rows(
                    db,
                    "select id from session_inputs where session_id = ? and content = ?",
                    (session, content),
                ),
                20,
            ) is not None
        # Deliberately no read: the runtime's ACK is never observed.
    finally:
        sock.close()
    return admitted


def kill_runtime(home: Path, repo: Path) -> int | None:
    # The socket may also be held by clients; only the `serve` process is the
    # runtime whose loss this check is about.
    pids = dog.daemon_pids(str(repo), binary)
    if not pids:
        path = runtime_socket(home)
        try:
            listed = subprocess.run(
                ["lsof", "-t", "-U", str(path)],
                capture_output=True,
                text=True,
                timeout=20,
            )
            pids = [int(line) for line in listed.stdout.split() if line.strip().isdigit()]
        except Exception:
            pids = []
    if not pids:
        return None
    pid = pids[0]
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return pid
    return pid


class Desktop:
    def __init__(self, env: dict[str, str], workspace: Path) -> None:
        desktop = HERE.parent / "products/codeleveler/desktop"
        driver = desktop / "scripts/dual-end-driver.mjs"
        self.env = env
        self.workspace = workspace
        driver_env = dict(env)
        driver_env.update(
            {
                "LEVELER_BINARY": binary,
                "DUAL_WORKSPACE": str(workspace),
                "DUAL_OUTPUT": str(out),
            }
        )
        self.proc = subprocess.Popen(
            ["node", str(driver)],
            cwd=str(desktop),
            env=driver_env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.error_lines: list[str] = []
        threading.Thread(target=self._drain, daemon=True).start()
        ready = self._read(timeout=180)
        if not ready.get("ok") or not ready.get("ready"):
            raise AssertionError(
                "desktop not ready: %s\n%s"
                % (ready, "\n".join(self.error_lines[-20:]))
            )

    def _drain(self) -> None:
        assert self.proc.stderr is not None
        for line in self.proc.stderr:
            self.error_lines.append(line.rstrip())

    def _read(self, timeout: float = 120.0) -> dict:
        deadline = time.time() + timeout
        assert self.proc.stdout is not None
        while time.time() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                break
            if line.startswith("@@RESULT@@"):
                return json.loads(line[len("@@RESULT@@") :])
        raise AssertionError(
            "desktop driver produced no result\n"
            + "\n".join(self.error_lines[-30:])
        )

    def must(self, **payload) -> dict:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()
        response = self._read()
        if not response.get("ok"):
            raise AssertionError(f"desktop command {payload} failed: {response}")
        return response

    def close(self, hard: bool = False) -> None:
        if hard:
            try:
                os.killpg(os.getpgid(self.proc.pid), signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                self.proc.kill()
            try:
                self.proc.wait(timeout=5)
            except Exception:
                pass
        else:
            try:
                self.must(cmd="quit")
            except Exception:
                pass
            try:
                self.proc.wait(timeout=10)
            except Exception:
                self.proc.kill()
        # Playwright's Electron helpers can outlive the driver process. Scope
        # the cleanup to THIS sample's profile so a stale window cannot own
        # the single-instance lock of the next sample.
        profile = Path(self.env.get("LEVELER_HOME", "")) / "desktop-profile"
        if self.env.get("LEVELER_HOME"):
            subprocess.run(
                ["pkill", "-9", "-f", str(profile)], capture_output=True
            )


class RecordingProxy(ThreadingHTTPServer):
    """Forward the real provider wire and keep request bodies as evidence.

    Headers (including Authorization) are forwarded but never recorded. The
    proxy is used only by the isolated benchmark home.
    """

    daemon_threads = True

    def __init__(self, upstream: str) -> None:
        parsed = urllib.parse.urlparse(upstream)
        self.upstream_host = parsed.hostname
        self.upstream_port = parsed.port or (443 if parsed.scheme == "https" else 80)
        self.upstream_path = parsed.path.rstrip("/")
        self.https = parsed.scheme == "https"
        self.bodies: list[bytes] = []
        self.lock = threading.Lock()
        super().__init__(("127.0.0.1", 0), ProxyHandler)
        self.port = self.server_address[1]

    def record(self, body: bytes) -> None:
        with self.lock:
            self.bodies.append(body)

    def body_text(self) -> str:
        with self.lock:
            return "\n".join(body.decode("utf-8", "replace") for body in self.bodies)


class ProxyHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args) -> None:  # keep the harness quiet
        return

    def do_POST(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler API
        self._forward(body=True)

    def do_GET(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler API
        self._forward(body=False)

    def _forward(self, body: bool) -> None:
        proxy: RecordingProxy = self.server
        length = int(self.headers.get("Content-Length", "0") or 0)
        payload = self.rfile.read(length) if body else None
        if payload is not None:
            proxy.record(payload)
        headers = {
            key: value
            for key, value in self.headers.items()
            if key.lower() not in ("host", "content-length", "connection", "accept-encoding")
        }
        path = self.path
        if proxy.upstream_path and not path.startswith(proxy.upstream_path):
            path = proxy.upstream_path + path
        conn_cls = (
            http.client.HTTPSConnection if proxy.https else http.client.HTTPConnection
        )
        conn = conn_cls(proxy.upstream_host, proxy.upstream_port, timeout=600)
        conn.request(self.command, path, body=payload, headers=headers)
        upstream = conn.getresponse()
        self.send_response(upstream.status)
        for key, value in upstream.getheaders():
            if key.lower() in ("transfer-encoding", "content-length", "connection"):
                continue
            self.send_header(key, value)
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        try:
            while True:
                chunk = upstream.read(2048)
                if not chunk:
                    break
                self.wfile.write(b"%x\r\n%s\r\n" % (len(chunk), chunk))
                self.wfile.flush()
            self.wfile.write(b"0\r\n\r\n")
        except (BrokenPipeError, ConnectionResetError):
            pass
        finally:
            conn.close()


def copy_provider_config(home: Path, proxy_url: str | None) -> tuple[str, str]:
    """Copy the real config; return (provider_key, upstream_model)."""
    source = Path.home() / ".leveler" / "config.toml"
    text = source.read_text(encoding="utf-8")
    override = os.environ.get("LEVELER_DOGFOOD_MODEL")
    if override:
        text, count = re.subn(
            r'(?m)^default_model\s*=\s*".*"$',
            'default_model = "%s"' % override,
            text,
            count=1,
        )
        if count != 1:
            text = 'default_model = "%s"\n' % override + text
    default = re.search(r'(?m)^default_model\s*=\s*"([^"]+)"', text)
    if default is None:
        raise AssertionError("default_model is missing from the copied config")
    model = override or default.group(1)
    provider_key = model.split("/", 1)[0]
    if proxy_url:
        # Rewrite the provider the run actually uses, not always DeepSeek: a
        # GLM sample must produce the same provider-wire evidence.
        text, replaced = re.subn(
            r'(\[providers\.%s\][^\[]*?base_url\s*=\s*")[^"]+(")'
            % re.escape(provider_key),
            r"\g<1>%s\g<2>" % proxy_url,
            text,
            count=1,
            flags=re.S,
        )
        if replaced != 1:
            raise AssertionError(
                "could not point providers.%s at the recording proxy" % provider_key
            )
    (home / "config.toml").write_text(text, encoding="utf-8")
    os.chmod(home / "config.toml", 0o600)
    return provider_key, model


def main() -> int:
    source = Path.home() / ".leveler" / "config.toml"
    source_text = source.read_text(encoding="utf-8")
    default = re.search(r'(?m)^default_model\s*=\s*"([^"]+)"', source_text)
    if default is None:
        raise AssertionError("default_model is missing")
    model = os.environ.get("LEVELER_DOGFOOD_MODEL") or default.group(1)
    provider_key = model.split("/", 1)[0]
    upstream = re.search(
        r'\[providers\.%s\][^\[]*?base_url\s*=\s*"([^"]+)"' % re.escape(provider_key),
        source_text,
        re.S,
    )
    if upstream is None:
        raise AssertionError("providers.%s base_url is missing" % provider_key)
    proxy = RecordingProxy(upstream.group(1))
    threading.Thread(target=proxy.serve_forever, daemon=True).start()
    proxy_url = f"http://127.0.0.1:{proxy.port}"
    root, home, repo, env = dog.isolated_env("real", None, short=True)
    home = Path(home)
    repo = Path(repo)
    try:
        copy_provider_config(home, proxy_url)
        (repo / "calculator.py").write_text(
            "def add(a, b):\n    return a + b\n\n\n"
            "def subtract(a, b):\n    return a - b\n"
        )
        (repo / "tests").mkdir()
        (repo / "tests" / "test_calculator.py").write_text(
            "import unittest\n\nfrom calculator import add, subtract\n\n\n"
            "class CalculatorTest(unittest.TestCase):\n"
            "    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\n"
            "    def test_subtract(self):\n        self.assertEqual(subtract(5, 3), 2)\n\n"
            "if __name__ == '__main__':\n    unittest.main()\n"
        )
        (repo / "README.md").write_text("# Fixture calculator\n\nFeatures: add, subtract.\n")
        subprocess.run(["git", "init", "-q"], cwd=repo, check=False)
        subprocess.run(
            ["git", "-c", "user.email=a@b", "-c", "user.name=t", "add", "-A"],
            cwd=repo,
            check=True,
        )
        subprocess.run(
            ["git", "-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q", "-m", "seed"],
            cwd=repo,
            check=True,
        )
        image = out / "reference.png"
        image.write_bytes(PNG_1X1)

        pt = dog.spawn(env, str(repo), 120, 44, [], binary)
        desktop = None
        session = None
        try:
            if not (pt.wait_for("输入消息", 90) or pt.wait_stable(2.0, 90)):
                raise AssertionError("the TUI did not paint its composer")
            db = wait_until(lambda: session_db(home), 60)
            if db is None:
                raise AssertionError("no session database")
            pt.write(TASK)
            time.sleep(0.3)
            pt.key("\r")
            session = wait_until(
                lambda: (
                    rows(
                        db,
                        "select id from sessions order by created_at desc limit 1",
                    )[0]["id"]
                ),
                60,
            )
            report.check("session", "the TUI opened a durable session", bool(session), str(session))
            if not session:
                return 1

            desktop = Desktop(env, repo)
            desktop.must(cmd="open", session=session)
            report.check(
                "dual_end",
                "the real Electron window opened the same session",
                True,
            )

            # A real picture and a real append from the other client.
            desktop.must(cmd="attach", path=str(image))
            desktop.must(cmd="send", text=IMAGE_TEXT)
            desktop.must(cmd="send", text=APPEND)
            appended = wait_until(
                lambda: rows(
                    db,
                    "select id from session_inputs where content = ? order by created_at",
                    (APPEND,),
                ),
                120,
            )
            report.check(
                "dual_end",
                "the Desktop append is a durable user input exactly once",
                appended is not None and len(appended) == 1,
                json.dumps(appended or [], ensure_ascii=False),
            )

            # The real local socket submits and closes before its ACK.
            submit_without_ack(home, session, ACK_LOST)
            lost = wait_until(
                lambda: rows(
                    db,
                    "select id, state from session_inputs where content = ? order by created_at",
                    (ACK_LOST,),
                ),
                120,
            )
            report.check(
                "ack_loss",
                "a submit whose ACK was never read is admitted exactly once",
                lost is not None and len(lost) == 1,
                json.dumps(lost or [], ensure_ascii=False),
            )
            time.sleep(2)
            lost_again = rows(
                db,
                "select id from session_inputs where content = ? order by created_at",
                (ACK_LOST,),
            )
            report.check(
                "ack_loss",
                "the lost ACK does not duplicate the admitted input",
                len(lost_again) == 1,
                json.dumps(lost_again, ensure_ascii=False),
            )

            # Client loss and reconnect: the same session, no duplicate rows.
            desktop.close(hard=True)
            time.sleep(1)
            desktop = Desktop(env, repo)
            desktop.must(cmd="open", session=session)
            inputs_after = rows(
                db,
                "select id from session_inputs where content in (?, ?) order by created_at",
                (APPEND, ACK_LOST),
            )
            report.check(
                "client_loss",
                "a killed client and a reopened window keep each input once",
                len(inputs_after) == 2,
                json.dumps(inputs_after, ensure_ascii=False),
            )

            # The first task is terminal only when the turn is quiet AND the
            # runtime accepted the goal completion. Queued appends keep the
            # turn running, so both facts are needed before the next task.
            settled = wait_until(
                lambda: rows(
                    db,
                    "select status from sessions where id = ? and status != 'running'",
                    (session,),
                ),
                900,
            )
            goal_done = rows(
                db,
                "select count(*) as n from events where type='tool_call_finished' "
                "and payload like '%Goal completed.%' "
                "and payload like '%\"is_error\":false%'",
            )[0]["n"]
            report.check(
                "business",
                "the Goal session reached a non-running terminal",
                settled is not None and goal_done > 0,
                json.dumps(
                    {
                        "status": rows(db, "select status, outcome from sessions where id = ?", (session,)),
                        "goal_done_events": goal_done,
                    },
                    ensure_ascii=False,
                ),
            )
            pt.wait_stable(2.0, 60)
            report.dump("goal-final", pt)

            acceptance = subprocess.run(
                ["python3", "-m", "unittest", "discover", "-s", "tests", "-v"],
                cwd=repo,
                capture_output=True,
                text=True,
            )
            multiply = subprocess.run(
                [
                    "python3",
                    "-c",
                    "from calculator import multiply, add, subtract; "
                    "assert multiply(6, 7) == 42; assert add(2, 3) == 5; "
                    "assert subtract(5, 3) == 2; print('MULTIPLY-OK')",
                ],
                cwd=repo,
                capture_output=True,
                text=True,
            )
            readme = (repo / "README.md").read_text()
            report.check(
                "business",
                "the project tests pass after the release work",
                acceptance.returncode == 0,
                (acceptance.stdout + acceptance.stderr)[-1500:],
            )
            report.check(
                "business",
                "multiply(6, 7) == 42 and the old behavior is unchanged",
                multiply.returncode == 0,
                (multiply.stdout + multiply.stderr)[-800:],
            )
            report.check(
                "business",
                "the README feature list includes multiply",
                "multiply" in readme,
                readme[-400:],
            )

            # The image is a durable user message with an attachment, not just
            # a screen preview.
            image_rows = rows(
                db,
                "select id, attachments from session_inputs where content like '%D14E-IMAGE%'",
            )
            has_image = any(
                row["attachments"] and row["attachments"] not in ("", "[]")
                for row in image_rows
            )
            report.check(
                "image",
                "the picture is a durable attachment of the user input",
                has_image,
                json.dumps(image_rows, ensure_ascii=False)[:1200],
            )
            recorded = proxy.body_text()
            report.check(
                "image",
                "the provider wire carried the picture bytes",
                "D14E-IMAGE" in recorded
                and ("data:image" in recorded or '"image_url"' in recorded),
                "recorded_requests=%d image_markers=%d"
                % (
                    len(proxy.bodies),
                    recorded.count("data:image") + recorded.count('"image_url"'),
                ),
            )
            key_match = re.search(
                r'\[providers\.%s\][^\[]*?api_key\s*=\s*"([^"]+)"'
                % re.escape(provider_key),
                source_text,
                re.S,
            )
            if key_match:
                report.check(
                    "security",
                    "the provider key is not in any recorded request body",
                    key_match.group(1) not in recorded,
                )

            # Runtime interruption with a real SIGKILL, then resume.
            tool_calls_before = sleep_run_starts(db)
            pt.write(SECOND_TASK)
            time.sleep(0.3)
            pt.key("\r")
            started = wait_until(
                lambda: sleep_run_starts(db) > tool_calls_before,
                180,
            )
            # Close the client BEFORE killing the runtime. An attached TUI
            # would immediately start a replacement runtime and continue the
            # goal; that is a client reconnect, not the runtime loss under
            # test. The daemon owns the goal, so the turn keeps running after
            # its last client leaves.
            pt.close()
            time.sleep(0.5)
            killed = kill_runtime(home, repo)
            report.check(
                "runtime_loss",
                "a new sleep call was in flight when the runtime was killed",
                bool(started),
                f"started={bool(started)} killed={killed}",
            )
            report.check(
                "runtime_loss",
                "the runtime process was really killed",
                killed is not None,
                f"pid={killed}",
            )
            time.sleep(1)

            resumed = dog.spawn(env, str(repo), 120, 44, ["--session", session], binary)
            try:
                # The crash-recovery gate is user-invoked: `/recover` opens
                # the interrupted-call review. The gate never pops itself.
                resumed.wait_for("输入消息", 60)
                resumed.write("/recover")
                time.sleep(0.2)
                resumed.key("\r")
                gate = resumed.wait_for("恢复确认", 40)
                if not gate:
                    resumed.wait_stable(2.0, 60)
                report.dump("resume", resumed)
                report.check(
                    "runtime_loss",
                    "the killed in-flight call produces a recovery gate",
                    bool(gate),
                    resumed.screen.text()[-900:],
                )
                if gate:
                    # The cursor starts on cancel; one step down confirms the
                    # unknown outcome, then the user continues the same task.
                    resumed.key("\x1b[B")
                    time.sleep(0.3)
                    resumed.key("\r")
                    acknowledged = resumed.wait_for("已确认恢复", 20)
                    report.check(
                        "runtime_loss",
                        "the recovery gate names the interrupted call and is acknowledged",
                        acknowledged,
                        resumed.screen.text()[-900:],
                    )
                resumed.wait_for("输入消息", 60)
                resumed.write(CONTINUE)
                time.sleep(0.3)
                resumed.key("\r")
                resumed.wait_stable(3.0, 300)
                settled_after = wait_until(
                    lambda: rows(
                        db,
                        "select status from sessions where id = ? and status != 'running'",
                        (session,),
                    ),
                    300,
                )
                resumed.wait_stable(2.0, 60)
                report.dump("resumed-final", resumed)
                report.check(
                    "resume",
                    "the reopened TUI keeps the same session identity",
                    rows(db, "select id from sessions where id = ?", (session,)) != [],
                    session,
                )
                second = (repo / "second.txt").read_text() if (repo / "second.txt").exists() else ""
                third = (repo / "third.txt").read_text() if (repo / "third.txt").exists() else ""
                report.check(
                    "resume",
                    "the one-time effect is not replayed into duplicate content",
                    second.strip() == "SECOND-OK",
                    second[-200:],
                )
                report.check(
                    "resume",
                    "the user continues with a new turn after resume",
                    third.strip() == "THIRD-OK",
                    third[-200:],
                )
                history = rows(
                    db,
                    "select content from session_inputs where session_id = ? order by created_at",
                    (session,),
                )
                joined = "\n".join(row["content"] for row in history)
                report.check(
                    "resume",
                    "history still carries the original release work and the lost-ACK input",
                    "multiply" in joined.lower() and ACK_LOST in joined,
                    joined[-1500:],
                )
                report.check(
                    "resume",
                    "the resumed session ends non-running",
                    settled_after is not None,
                    json.dumps(rows(db, "select status, outcome from sessions where id = ?", (session,))),
                )
            finally:
                resumed.close()
        finally:
            if desktop is not None:
                desktop.close()
            try:
                pt.close()
            except Exception:
                pass
    finally:
        report.check("workspace", "the fixture workspace is preserved", True, str(root))


if __name__ == "__main__":
    if not (Path.home() / ".leveler" / "config.toml").is_file():
        report.block(
            "setup",
            "a real provider configuration is available",
            "~/.leveler/config.toml is missing",
        )
        report.save()
        print(json.dumps({"failures": 0, "blocked": report.blocked}))
        sys.exit(2)
    try:
        code = main()
    except AssertionError as error:
        report.check("fatal", str(error), False)
        code = 1
    finally:
        report.save()
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures or report.blocked else (code or 0))
