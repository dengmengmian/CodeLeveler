"""Real-PTY acceptance: Esc stops the turn, not the message already sent.

Drives the real `leveler` binary on a real pseudo-terminal with a scripted
OpenAI-wire provider. The first turn blocks in a real `run_command`; the user
sends an append (Enter, which is a steer) and then presses Esc. The runtime
must cancel the first execution, carry the append into a new turn, and that
turn must open with the same text without another user action.

Usage: python3 scripts/esc_promotion_pty.py <binary> <output-dir>
"""

import json
import shutil
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
import os

dog.TRANSPORT = os.environ.get("LEVELER_PTY_TRANSPORT", "in-process")

PROMPT = "›"
STEER = "STEER-ESC-PROMOTION-ALPHA"
ANSWER = "PROMOTED-TURN-ANSWER"
report = dog.Report("esc-promotion")


def wait(pt, needle, timeout=40):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()}")
    return True


def submit(pt, text):
    pt.write(text)
    time.sleep(0.15)
    pt.key("\r")


def main():
    fake = dog.MockProvider()
    env = dog.Env("mock", fake, short=True)
    fake.turns = [
        dog.tool_turn(
            "run_command",
            json.dumps(
                {
                    "program": "sh",
                    "args": ["-c", "for i in $(seq 1 200); do echo line-$i; done; sleep 30"],
                    "timeout_seconds": 60,
                }
            ),
        ),
        dog.text_turn(ANSWER),
        dog.text_turn(ANSWER),
    ]
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        submit(pt, "Run the long command and wait for it to finish.")
        wait(pt, "正在执行", 40)

        # Enter while busy is a steer: the text is accepted but not delivered.
        submit(pt, STEER)
        wait(pt, "等待投递", 15)
        frames_before = [pt.screen.text() for _ in range(8)]
        report.check(
            "pending",
            "the append is visibly waiting before Esc",
            all(STEER in frame for frame in frames_before),
            pt.screen.text()[-500:],
        )

        # Esc: stop the execution, not the accepted text.
        pt.key("\x1b")
        wait(pt, ANSWER, 60)
        pt.wait_stable(1.0, 30)
        view = pt.screen.text()
        report.dump("after-esc", pt)

        report.check(
            "promoted",
            "the next turn answers without another submission",
            ANSWER in view,
            view[-800:],
        )
        report.check(
            "promoted",
            "the accepted text appears exactly once in the conversation",
            view.count(STEER) == 1,
            "count=%d\n%s" % (view.count(STEER), view),
        )
        report.check(
            "promoted",
            "no pending delivery area remains",
            "等待投递" not in view,
            view,
        )
        report.check(
            "promoted",
            "the stopped execution is marked as stopped",
            ("已停止" in view) or ("已取消" in view) or ("已中断" in view),
            view,
        )

        # The model received the carried text and the durable stop fact.
        bodies = fake.requests
        (out / "promoted-requests.json").write_text(json.dumps(bodies, indent=2))
        report.check(
            "facts",
            "the promoted turn was requested",
            len(bodies) >= 2,
            "requests=%d" % len(bodies),
        )
        if len(bodies) >= 2:
            following = bodies[1]
            report.check(
                "facts",
                "the promoted request carries the user's append",
                STEER in following,
                following[:400],
            )
            report.check(
                "facts",
                "the request states the previous turn was stopped by a person",
                "Previous turn stopped" in following
                and "A person stopped the previous turn" in following,
                following[-800:],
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
