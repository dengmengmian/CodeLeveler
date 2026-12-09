"""Real-PTY recovery gate: refuse, show evidence, acknowledge, continue.

The session is seeded with the production shape a crash leaves behind: a
failed turn whose `shell_command` started and never recorded a result. The
real TUI must show the recovery evidence the runtime refuses on, allow the
explicit acknowledgement, and then run the same task to completion.

Usage: python3 scripts/recovery_gate_pty.py <binary> <output-dir>
"""

import glob
import json
import sqlite3
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
dog.TRANSPORT = "in-process"

ANSWER = "RECOVERY-CONTINUITY-OK"
CALL_ID = "call-pty-dangling"
report = dog.Report("recovery-gate")


def now() -> str:
    return datetime.now(timezone.utc).isoformat()


def seed_failed_turn_with_dangling_shell(home: str) -> str:
    """Insert the crash shape into the TUI's own session, then return its id."""
    db_path = glob.glob(f"{home}/state/projects/*/sessions.db")[0]
    con = sqlite3.connect(db_path, timeout=10)
    con.execute("PRAGMA busy_timeout = 8000")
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
    turn = "turn-pty-recovery"
    con.execute(
        "INSERT INTO turns (id, session_id, ordinal, kind, status, created_at) "
        "VALUES (?, ?, ?, 'user', 'failed', ?)",
        (turn, session, ordinal, now()),
    )
    payload = json.dumps(
        {
            "payload": {
                "agent_id": None,
                "arguments": json.dumps({"cmd": "du -sh ."}),
                "call_id": CALL_ID,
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
        ("evt-pty-recovery", session, turn, sequence, payload, now()),
    )
    # The exact durable shape the audited session was left in: the last turn
    # failed, the session row still claims `running`, and no turn is running.
    con.execute(
        "UPDATE sessions SET status = 'running', state = 'execute', outcome = 'failed' "
        "WHERE id = ?",
        (session,),
    )
    con.commit()
    con.close()
    return session


def submit(pt, text: str):
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


def main():
    fake = dog.MockProvider()
    fake.turns = [dog.text_turn(ANSWER)]
    env = dog.Env("mock", fake, short=(dog.TRANSPORT == "daemon"))
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        if not (pt.wait_for("输入消息", 60) or pt.wait_stable(2.0, 60)):
            raise AssertionError("the TUI did not paint its composer")
        session = seed_failed_turn_with_dangling_shell(env.home)

        submit(pt, "继续")
        shown = pt.wait_for("恢复确认", 25)
        report.dump("rejection-overlay", pt)
        view = pt.screen.text()
        report.check(
            "gate",
            "the refusal opens the recovery confirmation instead of a dead end",
            shown,
            view[-800:],
        )
        report.check(
            "gate",
            "the overlay names the interrupted call",
            "shell_command" in view and CALL_ID in view,
            view[-800:],
        )

        # The cursor starts on cancel; one step down is the acknowledgement.
        pt.key("\x1b[B")
        time.sleep(0.25)
        pt.key("\r")
        acknowledged = pt.wait_for("已确认恢复", 20)
        report.dump("after-acknowledgement", pt)
        report.check(
            "gate",
            "acknowledgement settles exactly one interrupted call",
            acknowledged and "1 个中断调用" in pt.screen.text(),
            pt.screen.text()[-800:],
        )

        submit(pt, "继续")
        answered = pt.wait_for(ANSWER, 90)
        report.dump("continued-task", pt)
        report.check(
            "gate",
            "the same task continues after acknowledgement",
            answered,
            pt.screen.text()[-800:],
        )
        report.check(
            "gate",
            "the gate is gone from the live view",
            "恢复确认" not in pt.screen.text(),
            pt.screen.text()[-800:],
        )

        db_path = glob.glob(f"{env.home}/state/projects/*/sessions.db")[0]
        con = sqlite3.connect(db_path, timeout=10)
        dangling = con.execute(
            "SELECT COUNT(*) FROM events s WHERE s.type = 'tool_call_started' "
            "AND s.session_id = ? AND json_extract(s.payload, '$.payload.call_id') = ? "
            "AND NOT EXISTS (SELECT 1 FROM events f WHERE f.type = 'tool_call_finished' "
            "AND f.session_id = s.session_id AND json_extract(f.payload, '$.payload.call_id') = "
            "json_extract(s.payload, '$.payload.call_id'))",
            (session, CALL_ID),
        ).fetchone()[0]
        status = con.execute(
            "SELECT status FROM sessions WHERE id = ?", (session,)
        ).fetchone()[0]
        con.close()
        report.check("gate", "the acknowledged call is durably closed", dangling == 0)
        report.check(
            "gate",
            "the continued turn does not leave the session falsely running",
            status != "running",
            f"status={status}",
        )
    finally:
        pt.close()
    report.save()


if __name__ == "__main__":
    try:
        main()
    finally:
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
