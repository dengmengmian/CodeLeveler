#!/usr/bin/env python3
"""D07: one real TUI and one real Electron window on the same Session.

The orchestrator owns:

  - a real model endpoint (deterministic OpenAI-compatible SSE server);
  - a real TUI in a PTY, daemon transport, against an isolated LEVELER_HOME;
  - a real Electron window (products/codeleveler/desktop) through a small line
    protocol, with the same home, workspace and binary.

It asserts continuity facts from the two screens, the durable Session DB, the
input journal and the model requests: one identity per input, no duplicate or
lost message, promotion after a stop, no cancellation by a plain append, and a
stable projection after a Desktop restart.

Usage:
    python3 scripts/dogfood_dual_end_pty_electron.py <binary> <output-dir>
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import shutil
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
dog.EVIDENCE = str(out)
dog.TRANSPORT = "daemon"

report = dog.Report("dual-end-d07")
requests: list[dict] = []
request_lock = threading.Lock()
cancelled_streams = 0
plan_sent = False
ask_progress: dict[str, str] = {}
active_ask: list[str | None] = [None]


def model_answer(user_text: str) -> str:
    marker = user_text.strip().splitlines()[-1][:60] if user_text.strip() else "EMPTY"
    return f"OK:{marker}"


def message_text(message: dict) -> str:
    content = message.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return " ".join(
            str(part.get("text") or "")
            for part in content
            if isinstance(part, dict) and part.get("type") == "text"
        )
    return ""


def message_has_image(message: dict) -> bool:
    return '"image_url"' in json.dumps(message, ensure_ascii=False)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):  # silence the access log
        pass

    def do_POST(self):  # noqa: N802
        global cancelled_streams, plan_sent
        length = int(self.headers.get("content-length", "0"))
        raw = self.rfile.read(length)
        try:
            body = json.loads(raw)
        except Exception:
            body = {}
        messages = body.get("messages") or []
        tools = [tool.get("function", {}).get("name") for tool in body.get("tools") or []]
        user_texts = [
            message_text(message)
            for message in messages
            if message.get("role") == "user"
        ]
        with_image = any(message_has_image(message) for message in messages)
        last = user_texts[-1] if user_texts else ""

        def user_images(message: dict) -> list[str]:
            hashes = []
            content = message.get("content")
            if isinstance(content, list):
                for part in content:
                    if not isinstance(part, dict) or part.get("type") != "image_url":
                        continue
                    url = part.get("image_url", {}).get("url", "")
                    if "," not in url:
                        continue
                    try:
                        hashes.append(
                            hashlib.sha256(base64.b64decode(url.split(",", 1)[1])).hexdigest()
                        )
                    except Exception:
                        continue
            return hashes

        with request_lock:
            requests.append(
                {
                    "at": time.time(),
                    "user_texts": user_texts,
                    "has_image": with_image,
                    "tools": tools,
                    "roles": [message.get("role") for message in messages],
                    "user_images": [
                        [message_text(message), user_images(message)]
                        for message in messages
                        if message.get("role") == "user"
                    ],
                    "image_hashes": [
                        digest
                        for message in messages
                        for digest in user_images(message)
                    ],
                }
            )

        def chunk(delta: dict, finish=None) -> bytes:
            payload = {
                "id": "dual",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "m",
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
            }
            return f"data: {json.dumps(payload, ensure_ascii=False)}\n\n".encode()

        def start() -> None:
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("cache-control", "no-cache")
            # No content-length and no chunked framing: close after the stream
            # so an HTTP/1.1 client sees the end of the response.
            self.send_header("connection", "close")
            self.close_connection = True
            self.end_headers()

        def finish(text: str) -> None:
            try:
                self.wfile.write(chunk({"role": "assistant", "content": text}))
                self.wfile.write(chunk({}, "stop"))
                self.wfile.write(b"data: [DONE]\n\n")
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                with request_lock:
                    pass

        def tool_call(name: str, arguments: dict) -> None:
            try:
                self.wfile.write(
                    chunk(
                        {
                            "tool_calls": [
                                {
                                    "index": 0,
                                    "id": f"call-{int(time.time() * 1000)}",
                                    "function": {
                                        "name": name,
                                        "arguments": json.dumps(arguments, ensure_ascii=False),
                                    },
                                }
                            ]
                        }
                    )
                )
                self.wfile.write(chunk({}, "tool_calls"))
                self.wfile.write(b"data: [DONE]\n\n")
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                with request_lock:
                    pass

        import re as _re

        # ASK_* is a deterministic three-request choreography: the task enables
        # the host-interaction capability, the next request asks one question,
        # and the request after the answer settles. Keying on message roles is
        # not reliable here: the runtime represents the picture answer as a user
        # message, and its execution observation is the last message.
        action = None
        tag = None
        with request_lock:
            # Only real agent turns advance the clarification choreography. The
            # tool-less assist lane embeds the whole conversation (including an
            # older ASK_* string) in its own prompt; it must never be mistaken
            # for the task that owns the question.
            fresh = (
                _re.search(r"(?<![A-Z])ASK_(?:TUI|DESKTOP)", last) if tools else None
            )
            if not tools:
                action = None
            elif active_ask[0] is not None:
                tag = active_ask[0]
                state = ask_progress.get(tag)
                if state == "enabled":
                    ask_progress[tag] = "asked"
                    action = "ask"
                elif state == "asked":
                    ask_progress[tag] = "settled"
                    active_ask[0] = None
                    action = "clarified"
                else:
                    tag = None
            elif fresh:
                tag = fresh.group(0)
                ask_progress[tag] = "enabled"
                active_ask[0] = tag
                action = "capability"
        if action == "capability":
            start()
            tool_call("capability", {"action": "enable", "id": "host_interaction"})
            return
        if action == "ask":
            start()
            tool_call(
                "request_user_input",
                {"question": f"Show me the reference image for {tag}"},
            )
            return
        if action == "clarified":
            start()
            finish("CLARIFIED")
            return

        # A tool result for any other tool is answered in prose so the turn can
        # end. The execution observation is a trailing system message.
        last_non_system = next(
            (message for message in reversed(messages) if message.get("role") != "system"),
            None,
        )
        if last_non_system is not None and last_non_system.get("role") == "tool":
            start()
            finish("TOOL_DONE")
            return

        if "SLOW" in last:
            import re as _re

            case = _re.search(r"CASE_[A-Z_]+", last)
            tag = case.group(0)[5:] if case else "SLOW"
            start()
            try:
                for index in range(80):
                    self.wfile.write(chunk({"content": f"MARK_{tag}_{index} "}))
                    self.wfile.flush()
                    time.sleep(0.25)
            except (BrokenPipeError, ConnectionResetError):
                with request_lock:
                    cancelled_streams += 1
                return
            finish(f"MARK_{tag}_DONE")
            return

        if "PLAN_NOW" in last and "update_plan" in tools and not plan_sent:
            plan_sent = True
            start()
            tool_call(
                "update_plan",
                {
                    "plan": [
                        {"id": "s1", "step": "inspect the workspace", "status": "in_progress"},
                        {"id": "s2", "step": "publish the release", "status": "pending"},
                    ]
                },
            )
            return

        start()
        finish(model_answer(last))


def session_db(home: Path) -> Path:
    matches = sorted(home.glob("state/projects/*/sessions.db"))
    if not matches:
        raise AssertionError(f"no session db under {home}")
    return matches[0]


def rows(db: Path, sql: str, args=()) -> list[dict]:
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, args)]
    finally:
        conn.close()


def wait_input(db: Path, text: str, timeout: int = 30) -> bool:
    """Wait until the accepted-input journal carries this text (a real steer)."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            found = rows(
                db,
                "select state from session_inputs where content = ? order by created_at desc",
                (text,),
            )
        except Exception:
            found = []
        if found:
            return True
        time.sleep(0.2)
    return False


def wait_idle(db: Path, timeout: int = 300) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            running = rows(db, "select count(*) as n from sessions where status='running'")[0]["n"]
        except Exception:
            running = 1
        if running == 0:
            return True
        time.sleep(0.5)
    return False


def wait_screen(pt, needle: str, timeout: int = 120) -> None:
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"TUI never showed {needle!r}\n{pt.screen.text()[-4000:]}")


def submit(pt, text: str) -> None:
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk"
    "+A8AAQUBAScY42YAAAAASUVORK5CYII="
)
PNG_BLUE = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFUlEQVR4nGNkYPj/n4GBgYEJRIAwAB0Z"
    "AgKxZ5H2AAAAAElFTkSuQmCC"
)


def attach_tui(pt, path: Path) -> None:
    # The terminal's image paste path: the file path arrives as bracketed
    # paste, so the TUI stages the picture without leaving command text behind.
    # The token is painted before the import event arrives, and older
    # transcript rows already contain the same token text; wait for the ready
    # paint instead of an appearance that may be an old row.
    pt.write("\x1b[200~" + str(path) + "\x1b[201~")
    time.sleep(1.0)
    wait_screen(pt, "[图片 #1]", 30)


def wait_model_request(needle: str, timeout: float = 120.0, require_image: bool = False) -> dict | None:
    """Wait for the provider to receive a request carrying this text.

    A TUI image preview uses terminal graphics that the PTY screen model does
    not decode; the provider request is the delivery evidence, not a screen
    scrape. Recaps quote old conversation text, so an image assertion also
    requires the request itself to carry an image.
    """
    deadline = time.time() + timeout
    while time.time() < deadline:
        with request_lock:
            found = next(
                (
                    request
                    for request in reversed(requests)
                    if (not require_image or request["has_image"])
                    and any(needle in text for text in request["user_texts"])
                ),
                None,
            )
        if found is not None:
            return found
        time.sleep(0.2)
    return None


class Desktop:
    def __init__(self, env: dict[str, str], workspace: Path) -> None:
        desktop = HERE.parent / "products/codeleveler/desktop"
        driver = desktop / "scripts/dual-end-driver.mjs"
        driver_env = dict(env)
        driver_env.update(
            {
                "LEVELER_BINARY": binary,
                "DUAL_WORKSPACE": str(workspace),
                "DUAL_OUTPUT": str(out),
            }
        )
        desktop_root = os.environ.get("LEVELER_DUAL_DESKTOP_ROOT")
        if desktop_root:
            driver_env["DUAL_DESKTOP_ROOT"] = desktop_root
        packaged = os.environ.get("LEVELER_DUAL_DESKTOP_APP")
        if packaged:
            driver_env["DUAL_DESKTOP_APP"] = packaged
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
        self.wait_ready()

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
                return json.loads(line[len("@@RESULT@@") :])
        raise AssertionError(
            "desktop driver produced no result\nstderr:\n" + "\n".join(self.error_lines[-30:])
        )

    def wait_ready(self) -> None:
        ready = self._read_result(timeout=180)
        if not ready.get("ok") or not ready.get("ready"):
            raise AssertionError(f"desktop not ready: {ready}\n{chr(10).join(self.error_lines[-20:])}")

    def command(self, **payload) -> dict:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()
        return self._read_result()

    def must(self, **payload) -> dict:
        response = self.command(**payload)
        if not response.get("ok"):
            try:
                state = self.command(cmd="snapshot").get("snapshot", {})
            except Exception:
                state = {}
            raise AssertionError(
                f"desktop command {payload} failed: {response}\n"
                f"state={json.dumps(state, ensure_ascii=False)[:3000]}"
            )
        return response

    def snapshot(self) -> dict:
        return self.must(cmd="snapshot")["snapshot"]

    def close(self) -> None:
        try:
            self.command(cmd="quit")
        except Exception:
            pass
        try:
            self.proc.wait(timeout=10)
        except Exception:
            self.proc.kill()


def main() -> None:
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    model_url = f"http://127.0.0.1:{server.server_address[1]}"

    # The daemon socket lives under LEVELER_HOME; the default macOS temp root
    # is long enough to overflow SUN_LEN (~104 bytes). Use a short root.
    root = Path(tempfile.mkdtemp(prefix="leveler-d07-", dir="/tmp"))
    home = root / "home"
    repo = root / "repo"
    home.mkdir(parents=True)
    (repo / "src").mkdir(parents=True)
    (repo / "src/main.rs").write_text("fn main() {}\n")
    reference = root / "reference.png"
    reference.write_bytes(PNG_1X1)
    # A second, visually distinct picture: two clients must not be proven to
    # carry "an image", but two different images with distinct identities.
    reference_b = root / "reference-b.png"
    reference_b.write_bytes(PNG_BLUE)
    (home / "config.toml").write_text(
        'default_model = "fixture/m"\nlang = "zh"\n\n'
        '[providers.fixture]\nprotocol = "openai_chat"\n'
        f'base_url = "{model_url}"\napi_key = "test-only"\n\n'
        '[models.m]\nprovider = "fixture"\nmodel_id = "m"\n'
        "context_window = 131072\nmax_output_tokens = 4096\nvision = true\n"
    )
    subprocess.run(["git", "init", "-q"], cwd=repo, check=False)
    subprocess.run(
        ["git", "-c", "user.email=a@b", "-c", "user.name=t", "add", "-A"],
        cwd=repo,
        check=False,
    )
    subprocess.run(
        ["git", "-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q", "-m", "seed"],
        cwd=repo,
        check=False,
    )

    env = dict(os.environ)
    env.update(
        {
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
            "LEVELER_HOME": str(home),
            "LEVELER_LOG": "warn",
            "LEVELER_LANG": "zh",
        }
    )
    pt = dog.spawn(env, str(repo), 120, 44, [], binary)
    desktop = None
    try:
        wait_screen(pt, "输入消息", 90)
        submit(pt, "TASK_ONE open the session")
        wait_screen(pt, "OK:TASK_ONE", 120)
        db = session_db(home)
        sessions = rows(db, "select id from sessions order by created_at desc limit 1")
        session_id = sessions[0]["id"]

        desktop = Desktop(env, repo)
        desktop.must(cmd="open", session=session_id)
        desktop.must(cmd="wait-text", needle="OK:TASK_ONE", timeout_ms=120000)
        report.check("tui_to_desktop", "the TUI turn is visible in the real Electron window", True)
        report.dump("after-tui-task", pt)

        # The Desktop is already attached, so a slow TUI turn can be watched
        # from start to settlement. The TurnStarted broadcast is the fix under
        # test: a client that did not submit the turn must project it running.
        submit(pt, "SLOW CASE_START check running status")
        desktop.must(cmd="wait-text", needle="MARK_START_0", timeout_ms=120000)
        desktop.must(cmd="wait-busy", timeout_ms=60000)
        desktop.must(cmd="wait-idle", timeout_ms=180000)
        desktop.must(cmd="wait-text", needle="MARK_START_DONE", timeout_ms=120000)
        report.check(
            "tui_running_state",
            "a TUI-started turn is running and then settles in the Desktop window",
            True,
        )

        # Desktop -> TUI: the TUI must show the answer to the Desktop message.
        desktop.must(cmd="send", text="DESKTOP_APPEND answer here")
        wait_screen(pt, "OK:DESKTOP_APPEND", 120)
        report.check("desktop_to_tui", "the Desktop append reaches the model and the TUI screen", True)

        # A picture appended from the Desktop is the same user message in both
        # clients: the TUI screen shows its answer and the provider request
        # carries the image bytes with that text.
        desktop.must(cmd="attach", path=str(reference))
        desktop.must(cmd="send", text="DESKTOP_IMAGE_1 visual reference")
        desktop_image_request = wait_model_request("DESKTOP_IMAGE_1", require_image=True)
        report.check(
            "desktop_image_to_tui",
            "a Desktop picture reaches a model request and its answer reaches the TUI",
            bool(desktop_image_request and desktop_image_request["has_image"]),
            json.dumps(desktop_image_request, ensure_ascii=False)[:1500],
        )

        # The reverse direction: a TUI picture while the Desktop sees the same
        # session. The Desktop's history projection must carry the image row.
        attach_tui(pt, reference)
        submit(pt, "TUI_IMAGE_1 visual reference")
        tui_image_request = wait_model_request("TUI_IMAGE_1", require_image=True)
        desktop.must(cmd="wait-text", needle="TUI_IMAGE_1", timeout_ms=120000)
        report.check(
            "tui_image_to_desktop",
            "a TUI picture reaches a model request and its answer reaches the Desktop",
            bool(tui_image_request and tui_image_request["has_image"]),
            json.dumps(tui_image_request, ensure_ascii=False)[:1500],
        )
        desktop_view = desktop.snapshot()
        report.check(
            "cross_client_image_history",
            "the Desktop history shows the TUI message that carried the picture",
            any(
                message["role"] == "user" and "TUI_IMAGE_1" in message["text"]
                for message in desktop_view["messages"]
            ),
            json.dumps(desktop_view["messages"], ensure_ascii=False)[:1500],
        )

        # The same picture sent by both clients is two messages, not one
        # message delivered twice: distinct ids, one content-addressed image.
        attach_tui(pt, reference)
        submit(pt, "TUI_SAME_IMAGE same picture")
        wait_model_request("TUI_SAME_IMAGE", require_image=True)
        desktop.must(cmd="attach", path=str(reference))
        desktop.must(cmd="send", text="DESKTOP_SAME_IMAGE same picture")
        desktop.must(cmd="wait-text", needle="OK:DESKTOP_SAME_IMAGE", timeout_ms=120000)
        same_rows = rows(
            db,
            "select id, payload from session_messages "
            "where payload like '%TUI_SAME_IMAGE same picture%' "
            "or payload like '%DESKTOP_SAME_IMAGE same picture%' "
            "order by ordinal",
        )
        same = []
        for row in same_rows:
            message = json.loads(row["payload"])
            texts = [part.get("text", "") for part in message.get("content", []) if part.get("type") == "text"]
            images = [
                part.get("source", {}).get("data", "")
                for part in message.get("content", [])
                if part.get("type") == "image"
            ]
            if images:
                same.append(
                    {
                        "id": row["id"],
                        "text": " ".join(texts),
                        "sha256": hashlib.sha256(base64.b64decode(images[0])).hexdigest(),
                    }
                )
        report.check(
            "same_picture_distinct_messages",
            "both clients send one picture under two distinct message identities",
            len(same) == 2
            and len({row["id"] for row in same}) == 2
            and len({row["sha256"] for row in same}) == 1,
            json.dumps(same, ensure_ascii=False)[:2000],
        )

        # TUI -> Desktop.
        submit(pt, "TUI_APPEND answer here")
        desktop.must(cmd="wait-text", needle="OK:TUI_APPEND", timeout_ms=120000)
        report.check("tui_to_desktop_append", "the TUI append is visible in the Desktop window", True)

        # Consecutive appends from both ends while one slow request is in
        # flight. The request must not be cancelled by a plain append.
        submit(pt, "SLOW CASE_INFLIGHT keep this request alive")
        desktop.must(cmd="wait-text", needle="MARK_INFLIGHT_0", timeout_ms=60000)
        desktop.must(cmd="send", text="FROM_DESKTOP_DURING_SLOW", enter=True)
        submit(pt, "FROM_TUI_DURING_SLOW")
        wait_idle(db, 300)
        with request_lock:
            slow_requests = [
                r
                for r in requests
                if any("CASE_INFLIGHT" in t for t in r["user_texts"])
            ]
            saw_desktop = any(
                "FROM_DESKTOP_DURING_SLOW" in t
                for r in requests
                for t in r["user_texts"]
            )
            saw_tui = any(
                "FROM_TUI_DURING_SLOW" in t
                for r in requests
                for t in r["user_texts"]
            )
        # The in-flight stream finished: its final marker is in the durable
        # transcript. Auxiliary requests may legitimately be aborted; the
        # question here is whether a plain append killed THIS turn's request.
        finished = rows(
            db,
            "select count(*) as n from session_messages where payload like '%MARK_INFLIGHT_DONE%'",
        )[0]["n"]
        report.check(
            "append_does_not_cancel",
            "the in-flight request completed and both appends reached a model request",
            bool(slow_requests) and saw_desktop and saw_tui and finished >= 1,
            f"slow_requests={len(slow_requests)} desktop_seen={saw_desktop} "
            f"tui_seen={saw_tui} finished_marker={finished} aborted_streams={cancelled_streams}",
        )

        # Desktop stop with a pending append: the stop interrupts the turn and
        # the append opens the next one.
        desktop.must(cmd="send", text="SLOW CASE_DESKTOP_STOP")
        desktop.must(cmd="wait-text", needle="MARK_DESKTOP_STOP_0", timeout_ms=60000)
        desktop.must(cmd="wait-busy", timeout_ms=60000)
        desktop.must(cmd="send", text="DESKTOP_PROMOTED_APPEND", enter=True)
        # The append is a real steer, not a client-side queue: the runtime's
        # input journal is the proof, and stopping with it pending is what the
        # promotion path acts on.
        if not wait_input(db, "DESKTOP_PROMOTED_APPEND", 30):
            raise AssertionError("the Desktop append never reached the input journal")
        desktop.must(cmd="stop")
        desktop.must(cmd="wait-text", needle="OK:DESKTOP_PROMOTED_APPEND", timeout_ms=120000)
        snapshot = desktop.snapshot()
        # The rendered row's article text may append its timestamp; identity is
        # the journal row's id, which the runtime reuses for the transcript row.
        promoted_id = rows(
            db,
            "select id from session_inputs where content = 'DESKTOP_PROMOTED_APPEND'",
        )[0]["id"]
        promoted_rows = [
            m
            for m in snapshot["messages"]
            if m["role"] == "user" and m.get("id") == promoted_id
        ]
        report.check(
            "desktop_stop_promotes",
            "Desktop stop keeps the accepted append and the next turn answers it",
            len(promoted_rows) == 1,
            f"rows={len(promoted_rows)} id={promoted_id} "
            f"users={json.dumps([m for m in snapshot['messages'] if m['role'] == 'user'], ensure_ascii=False)[:800]}",
        )
        report.dump("after-desktop-stop", pt)

        # TUI Esc stop with a pending append.
        submit(pt, "SLOW CASE_TUI_STOP")
        wait_screen(pt, "MARK_TUI_STOP_0", 90)
        submit(pt, "TUI_PROMOTED_APPEND")
        wait_screen(pt, "等待投递", 30)
        time.sleep(0.3)
        pt.key("\x1b")
        wait_screen(pt, "OK:TUI_PROMOTED_APPEND", 120)
        desktop.must(cmd="wait-text", needle="OK:TUI_PROMOTED_APPEND", timeout_ms=120000)
        report.check(
            "tui_stop_promotes",
            "TUI Esc stop keeps the append and the Desktop sees the next turn",
            True,
        )

        # Both ends stop the same running turn.
        submit(pt, "SLOW CASE_DUAL_CANCEL")
        wait_screen(pt, "MARK_DUAL_CANCEL_0", 90)
        desktop.must(cmd="wait-text", needle="MARK_DUAL_CANCEL_0", timeout_ms=60000)
        pt.key("\x1b")
        desktop.must(cmd="stop")
        idle = wait_idle(db, 120)
        time.sleep(1.0)
        report.check(
            "dual_cancel",
            "both ends stop one turn and the session returns idle without a ghost turn",
            idle,
            f"idle={idle}",
        )

        # Durable identity: one journal row per accepted input, and a consumed
        # row is linked to exactly one transcript row by its own id.
        inputs = rows(db, "select id, state, ordinal, content from session_inputs order by created_at")
        ids = [row["id"] for row in inputs]
        transcript = rows(
            db,
            "select input_id, count(*) as n from session_messages "
            "where input_id is not null group by input_id",
        )
        linked = {row["input_id"]: row["n"] for row in transcript}
        missing = [row["id"] for row in inputs if row["state"] == "consumed" and row["id"] not in linked]
        duplicated = [key for key, count in linked.items() if count != 1]
        report.check(
            "durable_identity",
            "one journal identity per accepted input and one transcript row per delivered input",
            len(ids) == len(set(ids)) and not missing and not duplicated,
            f"journal={len(ids)} unique={len(set(ids))} missing={missing} duplicated={duplicated}",
        )

        # Reconnect: a fresh Desktop process against the same home sees the
        # same history, identities and no duplicate rows.
        before = desktop.snapshot()
        desktop.close()
        desktop = Desktop(env, repo)
        desktop.must(cmd="open", session=session_id)
        desktop.must(cmd="wait-text", needle="OK:TASK_ONE", timeout_ms=120000)
        after = desktop.snapshot()
        report.check(
            "desktop_reconnect",
            "a restarted Desktop reloads the same session without duplicating rows",
            len(after["messages"]) == len(before["messages"]),
            f"before={len(before['messages'])} after={len(after['messages'])}",
        )
        report.check(
            "no_page_errors",
            "the Desktop renderer reported no page error",
            not after.get("errors"),
            str(after.get("errors")),
        )
        report.check(
            "ui_stability",
            "neither screen reports a duplicate promoted row or a lost input",
            all(
                sum(
                    1
                    for message in after["messages"]
                    if message["role"] == "user" and needle in message["text"]
                )
                == 1
                for needle in (
                    "DESKTOP_PROMOTED_APPEND",
                    "TUI_PROMOTED_APPEND",
                    "DESKTOP_APPEND answer here",
                    "TUI_APPEND answer here",
                )
            ),
            json.dumps(after["messages"], ensure_ascii=False)[:1500],
        )

        # ── Cross-client overlap with distinct pictures ──────────────────
        # Both real clients submit their own picture while one turn is running.
        # The journal's timestamps and origin turn prove the admission windows
        # overlapped; the next provider request must carry each picture once,
        # in its own message identity.
        submit(pt, "SLOW CASE_OVERLAP")
        desktop.must(cmd="wait-text", needle="MARK_OVERLAP_0", timeout_ms=60000)
        attach_tui(pt, reference)
        desktop.must(cmd="attach", path=str(reference_b))
        overlap_errors: list[Exception] = []

        def desktop_overlap_send() -> None:
            try:
                desktop.must(cmd="send", text="OVERLAP_DESKTOP_TURN", enter=True)
            except Exception as error:  # noqa: BLE001
                overlap_errors.append(error)

        overlap_thread = threading.Thread(target=desktop_overlap_send)
        overlap_thread.start()
        submit(pt, "OVERLAP_TUI_TURN")
        overlap_thread.join(timeout=60)
        report.check(
            "cross_client_overlap",
            "both clients submitted their own picture during one running turn",
            not overlap_errors and not overlap_thread.is_alive(),
            str(overlap_errors),
        )
        idle = wait_idle(db, 240)
        overlap_inputs = rows(
            db,
            "select id, content, attachments, origin_turn_id, created_at, state "
            "from session_inputs "
            "where content like '%OVERLAP_TUI_TURN%' or content like '%OVERLAP_DESKTOP_TURN%' "
            "order by created_at",
        )
        same_turn = len({row["origin_turn_id"] for row in overlap_inputs}) == 1
        window_ms = 0
        if len(overlap_inputs) == 2:
            from datetime import datetime as _dt

            first = _dt.fromisoformat(overlap_inputs[0]["created_at"])
            second = _dt.fromisoformat(overlap_inputs[1]["created_at"])
            window_ms = int(abs((second - first).total_seconds()) * 1000)
        report.check(
            "cross_client_overlap",
            "both picture messages were admitted in one window of the same turn",
            idle
            and len(overlap_inputs) == 2
            and all(row["attachments"] not in ("", "[]") for row in overlap_inputs)
            and same_turn
            and window_ms < 1000,
            f"idle={idle} window_ms={window_ms} rows={json.dumps(overlap_inputs, ensure_ascii=False)[:800]}",
        )
        with request_lock:
            overlap_request = next(
                (
                    request
                    for request in reversed(requests)
                    if request["tools"]
                    and any("OVERLAP_TUI_TURN" in text for text in request["user_texts"])
                    and any("OVERLAP_DESKTOP_TURN" in text for text in request["user_texts"])
                ),
                None,
            )
        per_message = {}
        if overlap_request:
            for text, hashes in overlap_request["user_images"]:
                if "OVERLAP_TUI_TURN" in text:
                    per_message["tui"] = hashes
                if "OVERLAP_DESKTOP_TURN" in text:
                    per_message["desktop"] = hashes
        blue_hash = (per_message.get("desktop") or [None])[0]
        red_hash = (per_message.get("tui") or [None])[0]
        slow_finished = rows(
            db,
            "select count(*) as n from session_messages where payload like '%MARK_OVERLAP_DONE%'",
        )[0]["n"]
        report.check(
            "cross_client_overlap",
            "each picture reached one request once and the running answer was not cancelled",
            overlap_request is not None
            and len(per_message.get("tui", [])) == 1
            and len(per_message.get("desktop", [])) == 1
            and red_hash != blue_hash
            and slow_finished >= 1,
            f"red={red_hash} blue={blue_hash} request={json.dumps(overlap_request, ensure_ascii=False)[:600]} "
            f"slow_finished={slow_finished}",
        )
        snapshot = desktop.snapshot()
        report.check(
            "cross_client_overlap",
            "both crossing messages project exactly once on both screens",
            all(
                sum(
                    1
                    for message in snapshot["messages"]
                    if message["role"] == "user" and needle in message["text"]
                )
                == 1
                for needle in ("OVERLAP_TUI_TURN", "OVERLAP_DESKTOP_TURN")
            )
            and all(needle in pt.screen.text() for needle in ("OVERLAP_TUI_TURN", "OVERLAP_DESKTOP_TURN")),
            json.dumps(snapshot["messages"], ensure_ascii=False)[:800],
        )

        # ── Cross-client clarification: TUI asks, Desktop answers with a picture.
        submit(pt, "ASK_TUI Show me a reference")
        wait_screen(pt, "Show me the reference image for ASK_TUI", 120)
        desktop.must(
            cmd="wait-text",
            needle="Show me the reference image for ASK_TUI",
            timeout_ms=120000,
        )
        desktop.must(cmd="clarify-attach", path=str(reference_b))
        desktop.must(cmd="clarify-answer")
        wait_screen(pt, "CLARIFIED", 120)
        desktop.must(cmd="wait-text", needle="CLARIFIED", timeout_ms=120000)
        clarified = rows(
            db,
            "select count(*) as n from events where type in ('clarification_requested','clarification_resolved')",
        )[0]["n"]
        with request_lock:
            answer_request = next(
                (
                    request
                    for request in reversed(requests)
                    if request["has_image"]
                    and any("ASK_TUI" in text for text in request["user_texts"])
                ),
                None,
            )
        report.check(
            "cross_end_clarification",
            "a Desktop picture answers a TUI question exactly once and reaches the model",
            answer_request is not None
            and blue_hash in answer_request["image_hashes"]
            and clarified >= 1,
            f"clarified_events={clarified} request={json.dumps(answer_request, ensure_ascii=False)[:600]}",
        )

        # ── Cross-client clarification: Desktop asks, TUI answers with a picture.
        desktop.must(cmd="send", text="ASK_DESKTOP Show me a reference", enter=True)
        wait_screen(pt, "Show me the reference image for ASK_DESKTOP", 120)
        attach_tui(pt, reference_b)
        pt.key("\r")
        wait_screen(pt, "CLARIFIED", 120)
        desktop.must(cmd="wait-text", needle="CLARIFIED", timeout_ms=120000)
        with request_lock:
            answer_request = next(
                (
                    request
                    for request in reversed(requests)
                    if request["has_image"]
                    and any("ASK_DESKTOP" in text for text in request["user_texts"])
                ),
                None,
            )
        report.check(
            "cross_end_clarification",
            "a TUI picture answers a Desktop question and reaches the model",
            answer_request is not None and blue_hash in answer_request["image_hashes"],
            json.dumps(answer_request, ensure_ascii=False)[:600],
        )

        # A restarted Desktop must project the settled clarification and its
        # picture without duplicating the answer.
        desktop.close()
        desktop = Desktop(env, repo)
        desktop.must(cmd="open", session=session_id)
        desktop.must(cmd="wait-text", needle="CLARIFIED", timeout_ms=120000)
        report.check(
            "cross_end_clarification",
            "the restarted Desktop shows the same settled answer",
            "CLARIFIED" in desktop.snapshot()["body"],
        )

        # ── Repeated real Stop/Esc promotion loops ───────────────────────
        # Ten independent delivery loops across the two clients. Each loop
        # proves the runtime journal, the next-turn delivery and the Desktop
        # projection by the input's durable identity (never by a text guess).
        loops = int(os.environ.get("LEVELER_DUAL_PROMOTE_LOOPS", "0"))
        loop_failures = 0
        for index in range(loops):
            suffix = chr(ord("A") + index)
            append = f"{'DPROMOTE' if index % 2 == 0 else 'TPROMOTE'}_APPEND_{suffix}"
            case = f"CASE_{'DPROMOTE' if index % 2 == 0 else 'TPROMOTE'}{suffix}"
            if index % 2 == 0:
                desktop.must(cmd="send", text=f"SLOW {case}")
                desktop.must(
                    cmd="wait-text",
                    needle=f"MARK_{case[5:]}_0",
                    timeout_ms=60000,
                )
                desktop.must(cmd="send", text=append, enter=True)
                if not wait_input(db, append, 30):
                    raise AssertionError(f"loop {index}: the Desktop append never reached the journal")
                desktop.must(cmd="stop")
                desktop.must(cmd="wait-text", needle=f"OK:{append}", timeout_ms=120000)
            else:
                submit(pt, f"SLOW {case}")
                wait_screen(pt, f"MARK_{case[5:]}_0", 90)
                submit(pt, append)
                wait_screen(pt, "等待投递", 30)
                pt.key("\x1b")
                wait_screen(pt, f"OK:{append}", 120)
            inputs = rows(
                db,
                "select id, state from session_inputs where content like ?",
                (f"%{append}",),
            )
            delivered = rows(
                db,
                "select count(*) as n from session_messages "
                "where input_id = (select id from session_inputs where content like ? order by created_at desc limit 1)",
                (f"%{append}",),
            )[0]["n"]
            snapshot = desktop.snapshot()
            projected = [
                message
                for message in snapshot["messages"]
                if message["role"] == "user" and message.get("id") in {row["id"] for row in inputs}
            ]
            ok = (
                len(inputs) == 1
                and inputs[0]["state"] == "consumed"
                and delivered == 1
                and len(projected) == 1
            )
            if not ok:
                loop_failures += 1
            report.check(
                "promotion_loops",
                f"loop {index + 1}: {('Desktop stop' if index % 2 == 0 else 'TUI Esc')} "
                "promotes one accepted append exactly once",
                ok,
                f"inputs={inputs} delivered={delivered} projected={len(projected)}",
            )
        if loops:
            report.check(
                "promotion_loops",
                "every repeated Stop/Esc loop kept the input and projected it once",
                loop_failures == 0,
                f"loops={loops} failures={loop_failures}",
            )

        # Goal/Plan continuity across both clients: the goal identity and the
        # plan are durable, and the Desktop renders the plan text the runtime
        # published, not a client-side guess.
        submit(pt, "/goal PLAN_NOW release check")
        goal_deadline = time.time() + 120
        goal = None
        while time.time() < goal_deadline:
            found = rows(db, "select id, state, objective from goals")
            if found:
                goal = found[-1]
                break
            time.sleep(0.3)
        if goal is None:
            report.check("goal_plan", "a durable goal exists after /goal", False)
        else:
            desktop.must(
                cmd="wait-plan",
                session=session_id,
                needle="inspect the workspace",
                timeout_ms=120000,
            )
            plan_events = rows(db, "select count(*) as n from events where type='plan_updated'")[0]["n"]
            goals_before = rows(db, "select id from goals")
            submit(pt, "GOAL_FOLLOW_UP")
            wait_screen(pt, "OK:GOAL_FOLLOW_UP", 120)
            goals_after = rows(db, "select id, state from goals")
            report.check(
                "goal_plan",
                "the same goal and plan survive a follow-up across both clients",
                plan_events >= 1
                and len(goals_before) == len(goals_after) == 1
                and goals_after[0]["id"] == goal["id"],
                f"goal={goal} plan_events={plan_events} before={goals_before} after={goals_after}",
            )

        report.dump("final-tui", pt)
        (out / "model-requests.json").write_text(
            json.dumps(requests, ensure_ascii=False, indent=2)
        )
        with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as conn:
            conn.row_factory = sqlite3.Row
            (out / "session-evidence.json").write_text(
                json.dumps(
                    {
                        "session_id": session_id,
                        "session_inputs": [dict(row) for row in conn.execute("select * from session_inputs order by created_at")],
                        "goals": [dict(row) for row in conn.execute("select * from goals")],
                        "turns": [dict(row) for row in conn.execute("select id, ordinal, kind, status from turns order by ordinal")],
                    },
                    ensure_ascii=False,
                    indent=2,
                )
            )
    finally:
        if desktop is not None:
            desktop.close()
        try:
            pt.key("\x03")
            pt.key("\x03")
            pt.close()
        except Exception:
            pass
        server.shutdown()


if __name__ == "__main__":
    try:
        main()
    finally:
        report.save()
    print(
        json.dumps(
            {
                "layer": report.layer,
                "failures": report.failures,
                "blocked": report.blocked,
                "results": report.results,
            },
            ensure_ascii=False,
            indent=2,
        )
    )
    if report.failures or report.blocked:
        sys.exit(1)
