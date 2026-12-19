#!/usr/bin/env python3
"""Cross-client recovery: a real TUI and a real Electron window on one session.

The runtime's crash-window evidence and its acknowledgement are one session
fact, not a client fact. This driver proves both directions with the real
clients:

  1. the TUI meets the gate and shows the interrupted call;
  2. the real Electron window's snapshot carries the same call;
  3. the Desktop opens the confirmation through `/recover` and acknowledges;
  4. the TUI's stale overlay is dismissed and the same session continues;
  5. a second window is acknowledged from the TUI, and the Desktop's snapshot
     no longer lists it.

It uses an isolated LEVELER_HOME, a deterministic provider, the real daemon
transport and the real Electron renderer. No acknowledgement is injected at
the protocol level: both clients use their own UI path.

Usage:
    python3 scripts/recovery_cross_client_electron.py <binary> <output-dir>
"""

from __future__ import annotations

import glob
import json
import sqlite3
import subprocess
import sys
import threading
import time
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
dog.TRANSPORT = "daemon"

ANSWER = "CROSS-RECOVERY-OK"
ANSWER2 = "CROSS-RECOVERY-SECOND-OK"
CALL_ONE = "call-cross-dangling-1"
CALL_TWO = "call-cross-dangling-2"
report = dog.Report("cross-client-recovery")


def now() -> str:
    return datetime.now(timezone.utc).isoformat()


def session_db(home: str) -> str:
    return glob.glob(f"{home}/state/projects/*/sessions.db")[0]


def current_session(home: str) -> str:
    con = sqlite3.connect(session_db(home), timeout=10)
    try:
        return con.execute(
            "SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1"
        ).fetchone()[0]
    finally:
        con.close()


def seed_crash_window(home: str, call_id: str, turn_id: str, event_id: str) -> None:
    """Insert the production shape: failed turn + started call, no result."""
    con = sqlite3.connect(session_db(home), timeout=10)
    con.execute("PRAGMA busy_timeout = 8000")
    try:
        session = con.execute(
            "SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1"
        ).fetchone()[0]
        sequence = con.execute(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM events WHERE session_id = ?",
            (session,),
        ).fetchone()[0]
        ordinal = con.execute(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM turns WHERE session_id = ?",
            (session,),
        ).fetchone()[0]
        con.execute(
            "INSERT INTO turns (id, session_id, ordinal, kind, status, created_at) "
            "VALUES (?, ?, ?, 'user', 'failed', ?)",
            (turn_id, session, ordinal, now()),
        )
        payload = json.dumps(
            {
                "payload": {
                    "agent_id": None,
                    "arguments": json.dumps({"cmd": "du -sh ."}),
                    "call_id": call_id,
                    "model_step": 1,
                    "name": "shell_command",
                    "parallel": False,
                    "risk": None,
                },
                "type": "tool_call_started",
            }
        )
        con.execute(
            "INSERT INTO events (id, session_id, turn_id, sequence, type, payload, "
            "created_at, schema_version) VALUES (?, ?, ?, ?, 'tool_call_started', ?, ?, 1)",
            (event_id, session, turn_id, sequence, payload, now()),
        )
        con.execute(
            "UPDATE sessions SET status = 'running', state = 'execute', outcome = 'failed' "
            "WHERE id = ?",
            (session,),
        )
        con.commit()
    finally:
        con.close()


def dangling_calls(home: str) -> int:
    con = sqlite3.connect(session_db(home), timeout=10)
    try:
        return con.execute(
            "SELECT COUNT(*) FROM events s WHERE s.type = 'tool_call_started' "
            "AND NOT EXISTS (SELECT 1 FROM events f WHERE f.type = 'tool_call_finished' "
            "AND f.session_id = s.session_id AND json_extract(f.payload, '$.payload.call_id') = "
            "json_extract(s.payload, '$.payload.call_id'))"
        ).fetchone()[0]
    finally:
        con.close()


def submit(pt, text: str) -> None:
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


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
            raise AssertionError(
                "desktop not ready: %s\n%s"
                % (ready, "\n".join(self.error_lines[-20:]))
            )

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
            "desktop driver produced no result\nstderr:\n"
            + "\n".join(self.error_lines[-30:])
        )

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

    def interrupted_calls(self, session: str) -> list[dict]:
        # The driver's `snapshot` command is the rendered page. The runtime
        # snapshot is the fact under test.
        snapshot = self.must(cmd="runtime-snapshot", session=session)["snapshot"]
        return snapshot.get("interrupted_tool_calls", [])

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
    fake = dog.MockProvider()
    fake.turns = [dog.text_turn(ANSWER), dog.text_turn(ANSWER2)]
    env = dog.Env("mock", fake, short=True)
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    desktop = None
    try:
        if not (pt.wait_for("输入消息", 60) or pt.wait_stable(2.0, 60)):
            raise AssertionError("the TUI did not paint its composer")
        session = current_session(env.home)

        # Direction 1: the TUI meets the gate; the Desktop sees the evidence
        # and performs the acknowledgement through its own UI.
        seed_crash_window(env.home, CALL_ONE, "turn-cross-1", "evt-cross-1")
        submit(pt, "继续")
        shown = pt.wait_for("恢复确认", 25)
        report.dump("tui-gate-one", pt)
        report.check(
            "tui_gate",
            "the TUI refusal opens the recovery confirmation",
            shown,
            pt.screen.text()[-800:],
        )
        report.check(
            "tui_gate",
            "the TUI names the interrupted call",
            CALL_ONE in pt.screen.text(),
            pt.screen.text()[-800:],
        )

        desktop = Desktop(env.env, env.repo)
        desktop.must(cmd="open", session=session)
        calls = desktop.interrupted_calls(session)
        report.dump("desktop-gate-one", pt)
        report.check(
            "desktop_evidence",
            "the real Electron snapshot carries the same interrupted call",
            any(call.get("call_id") == CALL_ONE for call in calls),
            json.dumps(calls, ensure_ascii=False)[:1200],
        )
        confirmed = desktop.must(cmd="recover")
        report.check(
            "desktop_ack",
            "the Desktop confirms through /recover and the dialog's own button",
            any(CALL_ONE in str(call) for call in confirmed.get("calls", [])),
            json.dumps(confirmed, ensure_ascii=False)[:1200],
        )
        report.check(
            "desktop_ack",
            "the Desktop snapshot no longer lists the acknowledged call",
            not any(
                call.get("call_id") == CALL_ONE
                for call in desktop.interrupted_calls(session)
            ),
            json.dumps(desktop.interrupted_calls(session), ensure_ascii=False)[:1200],
        )

        # The TUI overlay is now stale: the other client settled the window.
        # Dismissing it and continuing proves the gate is really released.
        pt.key("\x1b")
        time.sleep(0.3)
        submit(pt, "继续")
        answered = pt.wait_for(ANSWER, 90)
        report.dump("tui-continues", pt)
        report.check(
            "cross_client_release",
            "the TUI continues the same session after the Desktop acknowledgement",
            answered,
            pt.screen.text()[-800:],
        )

        # Direction 2: the TUI acknowledges; the Desktop projection clears.
        seed_crash_window(env.home, CALL_TWO, "turn-cross-2", "evt-cross-2")
        submit(pt, "继续")
        shown = pt.wait_for("恢复确认", 25)
        report.check(
            "tui_ack",
            "the TUI meets the second crash window",
            shown and CALL_TWO in pt.screen.text(),
            pt.screen.text()[-800:],
        )
        calls = desktop.interrupted_calls(session)
        report.check(
            "tui_ack",
            "the Desktop snapshot shows the second interrupted call before the ack",
            any(call.get("call_id") == CALL_TWO for call in calls),
            json.dumps(calls, ensure_ascii=False)[:1200],
        )
        # One step down from cancel is the acknowledgement.
        pt.key("\x1b[B")
        time.sleep(0.25)
        pt.key("\r")
        acknowledged = pt.wait_for("已确认恢复", 20)
        report.dump("tui-ack-two", pt)
        report.check(
            "tui_ack",
            "the TUI acknowledgement settles the second window",
            acknowledged and "1 个中断调用" in pt.screen.text(),
            pt.screen.text()[-800:],
        )
        deadline = time.time() + 20
        cleared = False
        while time.time() < deadline:
            if not any(
                call.get("call_id") == CALL_TWO
                for call in desktop.interrupted_calls(session)
            ):
                cleared = True
                break
            time.sleep(0.5)
        report.check(
            "tui_ack",
            "the Desktop snapshot stops listing the call after the TUI acknowledgement",
            cleared,
            json.dumps(desktop.interrupted_calls(session), ensure_ascii=False)[:1200],
        )
        submit(pt, "继续")
        answered = pt.wait_for(ANSWER2, 90)
        report.dump("tui-continues-two", pt)
        report.check(
            "tui_ack",
            "the TUI continues after its own acknowledgement",
            answered,
            pt.screen.text()[-800:],
        )

        # No dangling call survives either direction.
        report.check(
            "durable",
            "every interrupted call is durably closed",
            dangling_calls(env.home) == 0,
            f"dangling={dangling_calls(env.home)}",
        )
        status = sqlite3.connect(session_db(env.home), timeout=10).execute(
            "SELECT status FROM sessions WHERE id = ?", (session,)
        ).fetchone()[0]
        report.check(
            "durable",
            "the session is not left falsely running",
            status != "running",
            f"status={status}",
        )
    finally:
        if desktop is not None:
            desktop.close()
        pt.close()
    report.save()


if __name__ == "__main__":
    try:
        main()
    finally:
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
