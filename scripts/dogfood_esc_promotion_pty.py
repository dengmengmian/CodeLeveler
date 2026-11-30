"""Real-model dogfood: Esc stops the execution, not the message already sent.

Isolated LEVELER_HOME + repository, the machine's real provider config, the
real `leveler` binary. The model is asked to run a long shell command; while
it runs the user sends an append (Enter = steer) and presses Esc. Pass means
the append became the next turn's opening message with its own identity, the
old turn is interrupted, and no retype was needed.

Usage: python3 scripts/dogfood_esc_promotion_pty.py <binary> <output-dir>
"""

import json
import os
import shutil
import sqlite3
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
dog.TRANSPORT = os.environ.get("LEVELER_PTY_TRANSPORT", "in-process")
PROMPT = "›"
STEER = "补充：完成后请把最后一行原样写出来。"
report = dog.Report("esc-promotion-real")


def wait(pt, needle, timeout=120):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()}")
    return True


def submit(pt, text):
    pt.write(text)
    time.sleep(0.2)
    pt.key("\r")


def session_db(home: Path):
    matches = list(home.glob("state/projects/*/sessions.db"))
    return matches[0] if matches else None


def rows(db: Path, sql: str):
    conn = sqlite3.connect(str(db))
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql)]
    finally:
        conn.close()


def main():
    env = dog.Env("real", None, short=True)
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息", 60)
        submit(
            pt,
            "请用 shell_command 工具执行这个长命令并等它结束："
            "for i in $(seq 1 30); do echo line-$i; sleep 1; done。结束后告诉我最后一行。",
        )
        wait(pt, "正在执行", 120)
        # Real command output proves the execution is actually in flight.
        wait(pt, "line-", 120)
        submit(pt, STEER)
        wait(pt, "等待投递", 30)
        report.dump("pending-before-esc", pt)

        pt.key("\x1b")
        # The promoted turn is a fresh model request; wait for the screen to
        # settle after its answer.
        pt.wait_stable(3.0, 300)
        pt.wait_stable(2.0, 60)
        view = pt.screen.text()
        report.dump("after-esc", pt)
        report.check("ui", "the TUI survived the interrupt", pt.alive(), view[-500:])
        report.check(
            "ui",
            "the accepted append appears exactly once in the conversation",
            view.count(STEER) == 1,
            "count=%d\n%s" % (view.count(STEER), view),
        )
        report.check(
            "ui",
            "no pending delivery area remains",
            "等待投递" not in view,
            view,
        )

        db = session_db(Path(env.home))
        report.check("journal", "the session database exists", db is not None, str(env.home))
        if db is None:
            return
        turns = rows(db, "select id, ordinal, status, payload from turns order by ordinal")
        report.check(
            "journal",
            "the stop produced one interrupted turn and one continuation",
            len(turns) >= 2
            and any(turn["status"] == "interrupted" for turn in turns),
            [(turn["ordinal"], turn["status"]) for turn in turns],
        )
        second = next((turn for turn in turns if turn["ordinal"] >= 2), None)
        report.check(
            "journal",
            "the continuation opens with the user's append",
            second is not None and STEER in (second["payload"] or ""),
            second["payload"][:500] if second else "missing",
        )
        inputs = rows(
            db,
            "select id, state, origin_turn_id, ordinal, content from session_inputs",
        )
        report.check(
            "journal",
            "the append is consumed exactly once under its admission lineage",
            len(inputs) == 1
            and inputs[0]["state"] == "consumed"
            and inputs[0]["ordinal"] is not None
            and inputs[0]["content"] == STEER,
            inputs,
        )
        finishes = rows(
            db, "select payload, turn_id from events where type='turn_finished' order by sequence"
        )
        outcomes = []
        for row in finishes:
            try:
                outcomes.append(json.loads(row["payload"]).get("payload", {}).get("outcome"))
            except Exception:
                pass
        report.check(
            "journal",
            "the old turn's durable terminal is interrupted",
            "interrupted" in outcomes,
            outcomes,
        )
    finally:
        pt.close()
        # The isolated HOME may contain a copy of the real provider config.
        shutil.rmtree(env.root, ignore_errors=True)


if __name__ == "__main__":
    try:
        main()
    finally:
        report.save()
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
