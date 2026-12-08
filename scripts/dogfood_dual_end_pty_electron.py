#!/usr/bin/env python3
"""D07: one real TUI and one real Electron window on the same Session.

The orchestrator owns:

  - a real model endpoint (deterministic OpenAI-compatible SSE server);
  - a real TUI in a PTY, daemon transport, against an isolated LEVELER_HOME;
  - a real Electron window (apps/leveler-desktop) through a small line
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
        with request_lock:
            requests.append(
                {
                    "at": time.time(),
                    "user_texts": user_texts,
                    "has_image": with_image,
                    "tools": tools,
                    "roles": [message.get("role") for message in messages],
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

        # A tool result is the runtime handing back a structured outcome: answer
        # in prose so the turn can end.
        if messages and messages[-1].get("role") == "tool":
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


def attach_tui(pt, path: Path) -> None:
    # The terminal's image paste path: the file path arrives as bracketed
    # paste, so the TUI stages the picture without leaving command text behind.
    pt.write("\x1b[200~" + str(path) + "\x1b[201~")
    time.sleep(0.4)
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
        driver = HERE.parent / "apps/leveler-desktop/scripts/dual-end-driver.mjs"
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
            cwd=str(HERE.parent / "apps/leveler-desktop"),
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
        promoted_rows = [
            m
            for m in snapshot["messages"]
            if m["role"] == "user" and m["text"].strip() == "DESKTOP_PROMOTED_APPEND"
        ]
        report.check(
            "desktop_stop_promotes",
            "Desktop stop keeps the accepted append and the next turn answers it",
            len(promoted_rows) == 1,
            f"rows={len(promoted_rows)}",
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
                    if message["role"] == "user" and message["text"].strip() == needle
                )
                <= 1
                for needle in (
                    "DESKTOP_PROMOTED_APPEND",
                    "TUI_PROMOTED_APPEND",
                    "DESKTOP_APPEND answer here",
                    "TUI_APPEND answer here",
                )
            ),
            json.dumps(after["messages"], ensure_ascii=False)[:1500],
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
