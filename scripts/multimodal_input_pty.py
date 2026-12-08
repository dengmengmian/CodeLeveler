"""Real-PTY acceptance: pictures are first-class user input in the TUI.

Two scenarios on the real binary, a real pseudo-terminal and a scripted
OpenAI-wire provider:

1. `/attach` while a turn runs, then Enter: the picture and the text are ONE
   steer, and the provider request of the running turn carries the picture.
2. Paste of an image path while the agent's question owns the keyboard: the
   picture belongs to the ANSWER, the answer settles, and the provider request
   after the question carries it.

Usage: python3 scripts/multimodal_input_pty.py <binary> <output-dir>
"""

import base64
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

# A valid 1×1 PNG: the media store re-encodes it; the paste pre-filter only
# sniffs the signature.
PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk"
    "+A8AAQUBAScY42YAAAAASUVORK5CYII="
)
FINAL = "MULTIMODAL-PTY-FINAL"
STEER = "STEER-WITH-PICTURE"
report = dog.Report("multimodal-input")


def wait(pt, needle, timeout=45):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()}")
    return True


def submit(pt, text):
    pt.write(text)
    time.sleep(0.15)
    pt.key("\r")


def paste_path(pt, path):
    pt.write("\x1b[200~" + str(path) + "\x1b[201~")
    time.sleep(0.3)


def enable_mock_vision(env):
    """The scripted model declares image input so the product's vision gate
    lets the picture through, exactly as a configured vision model would."""
    config = Path(env.home) / "config.toml"
    text = config.read_text()
    if "vision" not in text:
        config.write_text(text.rstrip() + "\nvision = true\n")


def busy_append_keeps_the_picture():
    fake = dog.MockProvider()
    fake.turns = [
        dog.tool_turn(
            "run_command",
            json.dumps(
                {
                    "program": "sh",
                    "args": ["-c", "sleep 8; echo done"],
                    "timeout_seconds": 60,
                }
            ),
        ),
        dog.text_turn(FINAL),
    ]
    env = dog.Env("mock", fake, short=True)
    enable_mock_vision(env)
    picture = Path(env.repo) / "layout.png"
    picture.write_bytes(PNG_1X1)
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        submit(pt, "Run the long command and wait for it to finish.")
        wait(pt, "正在执行", 45)

        submit(pt, "/attach %s" % picture)
        wait(pt, "[图片 #1]", 20)
        report.check(
            "busy-append",
            "the attached picture is staged in the running composer",
            "[图片 #1]" in pt.screen.text(),
            pt.screen.text()[-500:],
        )

        submit(pt, STEER)
        wait(pt, FINAL, 60)
        pt.wait_stable(1.0, 30)
        view = pt.screen.text()
        report.dump("busy-append", pt)
        report.check(
            "busy-append",
            "the steer text joined the running turn",
            STEER in view,
            view[-800:],
        )
        report.check(
            "busy-append",
            "the provider request carries the steer's picture",
            any("image_url" in body and STEER in body for body in fake.requests),
            ("requests=%d\n" % len(fake.requests))
            + "\n".join(body[-300:] for body in fake.requests),
        )
        report.check(
            "busy-append",
            "the final answer arrived in the same turn",
            FINAL in view,
            view[-800:],
        )
    finally:
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def clarification_answer_with_picture():
    fake = dog.MockProvider()
    fake.turns = [
        dog.tool_turn(
            "capability",
            json.dumps({"action": "enable", "id": "host_interaction"}),
        ),
        dog.tool_turn(
            "request_user_input",
            json.dumps({"question": "Show me the layout reference you want."}),
        ),
        dog.text_turn(FINAL),
    ]
    env = dog.Env("mock", fake, short=True)
    enable_mock_vision(env)
    picture = Path(env.repo) / "reference.png"
    picture.write_bytes(PNG_1X1)
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        submit(pt, "Implement the layout; ask me for the reference first.")
        wait(pt, "Show me the layout reference", 60)

        paste_path(pt, picture)
        wait(pt, "图片 ×1", 20)
        report.check(
            "clarification",
            "the pasted picture belongs to the open question",
            "图片 ×1" in pt.screen.text(),
            pt.screen.text()[-700:],
        )
        pt.key("\r")
        wait(pt, FINAL, 60)
        pt.wait_stable(1.0, 30)
        view = pt.screen.text()
        report.dump("clarification", pt)
        report.check(
            "clarification",
            "the answer settled the question and the task continued",
            FINAL in view,
            view[-800:],
        )
        report.check(
            "clarification",
            "the provider request after the question carries the picture",
            any("image_url" in body for body in fake.requests),
            ("requests=%d\n" % len(fake.requests))
            + "\n".join(body[-300:] for body in fake.requests),
        )
    finally:
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def esc_promotes_the_picture():
    fake = dog.MockProvider()
    fake.turns = [
        dog.tool_turn(
            "run_command",
            json.dumps(
                {
                    "program": "sh",
                    "args": ["-c", "for i in $(seq 1 100); do echo line-$i; done; sleep 30"],
                    "timeout_seconds": 60,
                }
            ),
        ),
        dog.text_turn(FINAL),
    ]
    env = dog.Env("mock", fake, short=True)
    enable_mock_vision(env)
    picture = Path(env.repo) / "promoted.png"
    picture.write_bytes(PNG_1X1)
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        submit(pt, "Run the long command and wait for it to finish.")
        wait(pt, "正在执行", 45)
        submit(pt, "/attach %s" % picture)
        wait(pt, "[图片 #1]", 20)
        submit(pt, STEER)
        wait(pt, "等待投递", 20)
        pt.key("\x1b")
        wait(pt, FINAL, 60)
        pt.wait_stable(1.0, 30)
        view = pt.screen.text()
        report.dump("esc-promotion", pt)
        report.check(
            "esc-promotion",
            "the next turn answers without another submission",
            FINAL in view,
            view[-800:],
        )
        report.check(
            "esc-promotion",
            "the promoted request keeps the append's picture",
            any("image_url" in body and STEER in body for body in fake.requests),
            ("requests=%d\n" % len(fake.requests))
            + "\n".join(body[-300:] for body in fake.requests),
        )
    finally:
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def main():
    busy_append_keeps_the_picture()
    clarification_answer_with_picture()
    esc_promotes_the_picture()


if __name__ == "__main__":
    try:
        main()
    finally:
        report.save()
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
