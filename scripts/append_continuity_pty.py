"""Real-PTY continuity: a normal Enter append joins the running turn.

The first turn runs a real command; while it runs the user sends an append
(no Esc). At the next safe boundary the append enters the SAME turn, the
prior work stays in the transcript, and the model answers the combined
request. No cancellation, no new turn, no duplicate row, no lifecycle notice.

Usage: python3 scripts/append_continuity_pty.py <binary> <output-dir>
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
APPEND = "完事之后，启动桌面端"
ANSWER = "APPEND-CONTINUITY-ANSWER"
report = dog.Report("append-continuity")


def wait(pt, needle, timeout=60):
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
                    "args": ["-c", "sleep 3; echo BUILD-DONE"],
                    "timeout_seconds": 30,
                }
            ),
        ),
        dog.text_turn(ANSWER),
        dog.text_turn(ANSWER),
    ]
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        submit(pt, "编译一份 TUI 覆盖本地，运行完告诉我结果。")
        wait(pt, "正在执行", 60)
        # The command is still running: the append is a normal Enter, not Esc.
        submit(pt, APPEND)
        wait(pt, "等待投递", 15)
        report.dump("append-pending", pt)
        wait(pt, ANSWER, 60)
        pt.wait_stable(1.0, 30)
        view = pt.screen.text()
        report.dump("after-append", pt)

        report.check("continuity", "the combined request is answered", ANSWER in view, view[-600:])
        report.check(
            "continuity",
            "the append appears exactly once in the conversation",
            view.count(APPEND) == 1,
            "count=%d\n%s" % (view.count(APPEND), view),
        )
        report.check(
            "continuity",
            "the prior tool execution stays in the transcript",
            ("BUILD-DONE" in view) or ("执行了 1 个命令" in view),
            view[-800:],
        )
        report.check(
            "continuity",
            "no pending delivery row remains",
            "等待投递" not in view,
            view,
        )
        report.check(
            "continuity",
            "no cancellation or turn-switch notice was shown",
            all(needle not in view for needle in ("已停止", "已取消", "已中断")),
            view,
        )
        bodies = fake.requests
        (out / "append-requests.json").write_text(json.dumps(bodies, indent=2))
        report.check("model", "the turn reached a second request", len(bodies) >= 2, len(bodies))
        if len(bodies) >= 2:
            following = bodies[1]
            report.check(
                "model",
                "the second request keeps the prior user intent",
                "编译一份 TUI 覆盖本地" in following,
                following[:400],
            )
            report.check(
                "model",
                "the second request carries the append",
                APPEND in following,
                following[:400],
            )
            report.check(
                "model",
                "no stop notice is injected for a normal append",
                "Previous turn stopped" not in following,
                following[-600:],
            )
    finally:
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


if __name__ == "__main__":
    try:
        main()
    finally:
        report.save()
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
