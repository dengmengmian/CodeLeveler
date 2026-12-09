#!/usr/bin/env python3
"""Real-PTY acceptance: the complete picture-input interaction lifecycle.

Every scenario runs the real binary on a real pseudo-terminal against the real
runtime, with a scripted OpenAI-wire provider. The provider request is the
delivery evidence; the screen is the interaction evidence.

Covered beyond the first multimodal PTY pass:

  - running turn: pure-picture Enter, mixed Enter, several pictures at once;
  - Tab "after this turn": pure picture, mixed, automatic next turn;
  - edit a queued message, delete one of its pictures, replace a picture;
  - withdraw a queued message and a runtime-admitted steer;
  - the same picture in two distinct messages, and withdrawing one of two
    references without invalidating the other;
  - an import failure that must keep the rest of the draft.

Usage: python3 scripts/multimodal_lifecycle_pty.py <binary> <output-dir>
"""

from __future__ import annotations

import base64
import hashlib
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

report = dog.Report("multimodal-lifecycle")

PNG_1X1 = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk"
    "+A8AAQUBAScY42YAAAAASUVORK5CYII="
)
# Two visually distinct, fully valid 2×2 PNGs (red and blue) produced by a
# standard encoder; the previous hand-written 1×1 bytes had a CRC the image
# decoder rejects even though lenient readers accepted them.
PNG_RED = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFUlEQVR4nGP8z8Dwn4GBgYEJRIAwAB8X"
    "AgICR7MUAAAAAElFTkSuQmCC"
)
PNG_BLUE = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFUlEQVR4nGNkYPj/n4GBgYEJRIAwAB0Z"
    "AgKxZ5H2AAAAAElFTkSuQmCC"
)

SLOW_ARGS = json.dumps(
    {
        "program": "sh",
        "args": ["-c", "sleep 8; echo slow-done"],
        "timeout_seconds": 60,
    }
)


def wait(pt, needle, timeout=60):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()}")
    return True


def submit(pt, text):
    pt.write(text)
    time.sleep(0.15)
    pt.key("\r")


def paste_path(pt, path):
    pt.write("\x1b[200~" + str(path) + "\x1b[201~")
    # The token is painted immediately; the attachment ref arrives with the
    # import event. A send before that is refused, so wait for the ready paint.
    time.sleep(0.9)


def wait_not(pt, needle, timeout=8):
    end = time.time() + timeout
    while time.time() < end:
        if needle not in pt.screen.text():
            return True
        time.sleep(0.1)
    return False


def select_overlay_row(pt, needle):
    """Move the pending-steer selection onto the row that carries `needle`."""
    for _ in range(12):
        for line in pt.screen.text().splitlines():
            if needle in line and "›" in line:
                return
        pt.key("\x1b[B")
        time.sleep(0.2)
    raise AssertionError(f"no selected row for {needle!r}\n{pt.screen.text()}")


def env_with(pictures: dict[str, bytes], turns: list[list[str]]):
    fake = dog.MockProvider()
    fake.turns = turns
    fake.assist_text = "ok"
    env = dog.Env("mock", fake, short=True)
    config = Path(env.home) / "config.toml"
    text = config.read_text()
    if "vision" not in text:
        config.write_text(text.rstrip() + "\nvision = true\n")
    paths = {}
    for name, data in pictures.items():
        target = Path(env.repo) / name
        target.write_bytes(data)
        paths[name] = target
    return fake, env, paths


def last_user_parts(body: str):
    request = json.loads(body)
    for message in reversed(request.get("messages") or []):
        if message.get("role") != "user":
            continue
        content = message.get("content")
        if isinstance(content, str):
            return [{"type": "text", "text": content}]
        return content or []
    return []


def image_parts(body: str) -> list[str]:
    images = []
    for part in last_user_parts(body):
        if part.get("type") == "image_url":
            images.append(part.get("image_url", {}).get("url", ""))
    return images


def text_of(body: str) -> str:
    return " ".join(
        part.get("text", "") for part in last_user_parts(body) if part.get("type") == "text"
    )


def image_sha(url: str) -> str:
    data = url.split(",", 1)[1] if "," in url else ""
    return hashlib.sha256(base64.b64decode(data)).hexdigest()


def agent_requests(fake):
    """Real agent turns only; the tool-less assist lane is a UI helper."""
    return [body for body in fake.requests if '"tools"' in body]


def requests_with(fake, needle):
    return [body for body in agent_requests(fake) if needle in text_of(body)]


def session_db(home: Path) -> Path:
    matches = sorted(home.glob("state/projects/*/sessions.db"))
    if not matches:
        raise AssertionError("no session db")
    return matches[0]


def db_rows(db: Path, sql: str, args=()):
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, args)]
    finally:
        conn.close()


def first_image_sha_from_payload(payload: str) -> str | None:
    try:
        message = json.loads(payload)
    except Exception:
        return None
    for part in message.get("content") or []:
        if isinstance(part, dict) and part.get("type") == "image":
            data = part.get("source", {}).get("data", "")
            return hashlib.sha256(base64.b64decode(data)).hexdigest() if data else None
    return None


def slow_turn(fake):
    fake.turns = [dog.tool_turn("run_command", SLOW_ARGS), dog.text_turn("SLOW-FINAL")]


def run_enter_lanes():
    """Running turn: pure picture, mixed, and several pictures in one steer."""
    fake, env, pictures = env_with(
        {"red.png": PNG_RED, "blue.png": PNG_BLUE},
        [
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-1"),
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-2"),
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-3"),
        ],
    )
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        # 1. Pure picture while running.
        submit(pt, "SLOW CASE_IMAGE_ONLY")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        pt.key("\r")
        wait(pt, "FINAL-1", 60)
        body = next(
            (
                b
                for b in fake.requests
                if "CASE_IMAGE_ONLY" in b
                and len(image_parts(b)) == 1
                and text_of(b).strip() == "[图片 #1]"
            ),
            None,
        )
        report.check(
            "enter-lanes",
            "a pure-picture Enter joins the running turn",
            body is not None and len(image_parts(body)) == 1 and "[图片 #1]" in text_of(body),
            (text_of(body) if body else "no request")[:300],
        )

        # 2. Text and picture in one Enter.
        submit(pt, "SLOW CASE_MIXED")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["blue.png"])
        wait(pt, "[图片 #1]", 20)
        pt.write(" MIXED_ENTER")
        time.sleep(0.15)
        pt.key("\r")
        wait(pt, "FINAL-2", 60)
        body = next((b for b in agent_requests(fake) if "MIXED_ENTER" in text_of(b)), None)
        report.check(
            "enter-lanes",
            "a mixed text+picture Enter keeps both in one message",
            body is not None and len(image_parts(body)) == 1 and "MIXED_ENTER" in text_of(body),
            (text_of(body) if body else "no request")[:300],
        )

        # 3. Several pictures appended at once.
        submit(pt, "SLOW CASE_MULTI")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        paste_path(pt, pictures["blue.png"])
        wait(pt, "[图片 #2]", 20)
        pt.write(" MULTI_IMAGES")
        time.sleep(0.15)
        pt.key("\r")
        wait(pt, "FINAL-3", 60)
        body = next((b for b in agent_requests(fake) if "MULTI_IMAGES" in text_of(b)), None)
        shas = {image_sha(url) for url in image_parts(body)} if body else set()
        report.check(
            "enter-lanes",
            "two pictures appended together stay two pictures in one message",
            body is not None and len(image_parts(body)) == 2 and len(shas) == 2,
            (text_of(body) if body else "no request")[:300],
        )
    finally:
        report.dump("enter-lanes", pt)
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def run_tab_lanes():
    """Tab is the explicit after-this-turn lane; the queue drains itself."""
    fake, env, pictures = env_with(
        {"red.png": PNG_RED, "blue.png": PNG_BLUE},
        [
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-SLOW-1"),
            dog.text_turn("FINAL-QUEUED-1"),
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-SLOW-2"),
            dog.text_turn("FINAL-QUEUED-2"),
        ],
    )
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        # Pure picture queued for after the turn.
        submit(pt, "SLOW CASE_TAB_IMAGE")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        pt.key("\t")
        wait(pt, "待发送", 20)
        report.check(
            "tab-lanes",
            "a pure-picture Tab message waits in 待发送",
            "待发送" in pt.screen.text() and "[图片 #1]" in pt.screen.text(),
            pt.screen.text()[-600:],
        )
        wait(pt, "FINAL-QUEUED-1", 90)
        body = next(
            (b for b in agent_requests(fake) if text_of(b).strip() == "[图片 #1]"),
            None,
        )
        report.check(
            "tab-lanes",
            "the queued picture starts the next turn without another key",
            body is not None and len(image_parts(body)) == 1,
            (text_of(body) if body else "no request")[:300],
        )

        # Mixed text+picture queued.
        submit(pt, "SLOW CASE_TAB_MIXED")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["blue.png"])
        wait(pt, "[图片 #1]", 20)
        pt.write(" TAB_MIXED")
        time.sleep(0.15)
        pt.key("\t")
        wait(pt, "待发送", 20)
        wait(pt, "FINAL-QUEUED-2", 90)
        body = next(
            (b for b in agent_requests(fake) if " ".join(text_of(b).split()) == "[图片 #1] TAB_MIXED"),
            None,
        )
        report.check(
            "tab-lanes",
            "a queued text+picture message drains into the next turn",
            body is not None and len(image_parts(body)) == 1 and "TAB_MIXED" in text_of(body),
            (text_of(body) if body else "no request; seen="
             + json.dumps([(text_of(b).strip(), len(image_parts(b))) for b in agent_requests(fake)])[:800]),
        )
    finally:
        report.dump("tab-lanes", pt)
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def run_edit_delete_replace():
    """Edit a queued message, delete one picture, replace a picture."""
    fake, env, pictures = env_with(
        {"red.png": PNG_RED, "blue.png": PNG_BLUE},
        [
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-EDIT"),
            dog.text_turn("FINAL-DELETE"),
            dog.text_turn("FINAL-REPLACE"),
        ],
    )
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        # Queue, focus the queue, edit back into the composer, change, send.
        submit(pt, "SLOW CASE_EDIT")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        pt.write(" EDIT_ME")
        time.sleep(0.15)
        pt.key("\t")
        wait(pt, "待发送", 20)
        pt.key("\t")  # Input -> Pending
        time.sleep(0.2)
        pt.key("e")
        wait(pt, "EDIT_ME", 20)
        report.check(
            "edit-delete-replace",
            "editing the queued message restores its text and picture",
            "[图片 #1]" in pt.screen.text() and "EDIT_ME" in pt.screen.text(),
            pt.screen.text()[-500:],
        )
        pt.write("_EDITED")
        time.sleep(0.15)
        pt.key("\r")
        wait(pt, "FINAL-EDIT", 60)
        body = next((b for b in agent_requests(fake) if "EDIT_ME_EDITED" in text_of(b)), None)
        report.check(
            "edit-delete-replace",
            "the edited queued message keeps one picture",
            body is not None and len(image_parts(body)) == 1,
            (text_of(body) if body else "no request")[:300],
        )

        # Two pictures staged, one deleted by Backspace, then sent. The text is
        # typed FIRST so the cursor sits after the tokens and Backspace deletes
        # the picture, not the last letter.
        pt.wait_stable(1.0, 30)
        pt.write("DELETE_ONE ")
        time.sleep(0.15)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        paste_path(pt, pictures["blue.png"])
        wait(pt, "[图片 #2]", 20)
        # Paste leaves the cursor after a trailing space, so the first
        # Backspace removes that space and the second deletes the token.
        pt.key("\x7f", "\x7f")
        time.sleep(0.3)
        pt.key("\r")
        wait(pt, "FINAL-DELETE", 60)
        body = next((b for b in agent_requests(fake) if "DELETE_ONE" in text_of(b)), None)
        report.check(
            "edit-delete-replace",
            "deleting one staged picture leaves exactly one in the message",
            body is not None and len(image_parts(body)) == 1 and "[图片 #1]" in text_of(body),
            (text_of(body) if body else "no request")[:300],
        )

        # Replace: stage red, remove it, stage blue, send. Same cursor rule.
        pt.wait_stable(1.0, 30)
        pt.write("REPLACE_PICTURE ")
        time.sleep(0.15)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        pt.key("\x7f", "\x7f")
        time.sleep(0.3)
        paste_path(pt, pictures["blue.png"])
        wait(pt, "[图片 #1]", 20)
        pt.key("\r")
        wait(pt, "FINAL-REPLACE", 60)
        body = next((b for b in agent_requests(fake) if "REPLACE_PICTURE" in text_of(b)), None)
        replaced = image_sha(image_parts(body)[0]) if body and image_parts(body) else None
        red_sha = image_sha(image_parts(next(b for b in agent_requests(fake) if "EDIT_ME_EDITED" in text_of(b)))[0])
        report.check(
            "edit-delete-replace",
            "the replacement picture is the one delivered, not the removed one",
            replaced is not None and replaced != red_sha,
            f"replaced={replaced} removed={red_sha}",
        )
    finally:
        report.dump("edit-delete-replace", pt)
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def run_withdraw():
    """Withdraw a client-queued message and a runtime-admitted steer."""
    fake, env, pictures = env_with(
        {"red.png": PNG_RED},
        [
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-WITHDRAW-QUEUE"),
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-WITHDRAW-RUNTIME"),
        ],
    )
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        submit(pt, "SLOW CASE_WITHDRAW_QUEUE")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        pt.write(" WITHDRAW_QUEUE_APPEND")
        time.sleep(0.15)
        pt.key("\t")
        wait(pt, "待发送", 20)
        pt.key("\t")  # Input -> Pending (the item is already queued)
        time.sleep(0.3)
        pt.key("\x1b[3~")  # Delete on the focused queue row
        time.sleep(0.4)
        wait(pt, "FINAL-WITHDRAW-QUEUE", 90)
        report.check(
            "withdraw",
            "a withdrawn queued message never reaches a model request",
            not any("WITHDRAW_QUEUE_APPEND" in text_of(body) for body in agent_requests(fake)),
            "requests=%d seen=%s" % (
                len(fake.requests),
                json.dumps([(text_of(b).strip()[:60], len(image_parts(b))) for b in agent_requests(fake)]),
            ),
        )

        # Runtime-admitted steer: Enter during the turn, then withdraw from
        # the pending-steer screen.
        submit(pt, "SLOW CASE_WITHDRAW_RUNTIME")
        wait(pt, "正在执行", 45)
        paste_path(pt, pictures["red.png"])
        wait(pt, "[图片 #1]", 20)
        pt.write(" WITHDRAW_RUNTIME_APPEND")
        time.sleep(0.15)
        pt.key("\r")
        wait(pt, "等待投递", 20)
        pt.key("\x1bs")  # Alt+S opens the pending-steer screen
        time.sleep(0.4)
        opened = pt.wait_for("立即发送", 5)
        report.check(
            "withdraw",
            "Alt+S opens the pending-steer screen for the admitted steer",
            opened,
            pt.screen.text()[-500:],
        )
        wait(pt, "WITHDRAW_RUNTIME_APPEND", 20)
        select_overlay_row(pt, "WITHDRAW_RUNTIME_APPEND")
        pt.key("\x1b[3~")
        time.sleep(0.4)
        pt.key("\x1b")  # close the pending-steer screen before reading the turn
        wait(pt, "FINAL-WITHDRAW-RUNTIME", 90)
        report.check(
            "withdraw",
            "a withdrawn runtime steer never reaches a model request",
            not any("WITHDRAW_RUNTIME_APPEND" in text_of(body) for body in agent_requests(fake)),
            "requests=%d seen=%s" % (
                len(fake.requests),
                json.dumps([(text_of(b).strip()[:60], len(image_parts(b))) for b in agent_requests(fake)]),
            ),
        )
    finally:
        report.dump("withdraw", pt)
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def run_identity_and_isolation():
    """One picture in two messages; withdraw one of two references."""
    fake, env, pictures = env_with(
        {"red.png": PNG_RED},
        [
            dog.text_turn("FINAL-A"),
            dog.text_turn("FINAL-B"),
            dog.tool_turn("run_command", SLOW_ARGS),
            dog.text_turn("FINAL-ISOLATION"),
        ],
    )
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        for needle, final in (("SAME_PICTURE_A", "FINAL-A"), ("SAME_PICTURE_B", "FINAL-B")):
            paste_path(pt, pictures["red.png"])
            wait(pt, "[图片 #1]", 20)
            pt.write(" " + needle)
            time.sleep(0.15)
            pt.key("\r")
            wait(pt, final, 60)
            pt.wait_stable(1.0, 30)
        db = session_db(Path(env.home))
        rows = db_rows(
            db,
            "select id, payload from session_messages where payload like '%SAME_PICTURE_%' order by id",
        )
        shas = [first_image_sha_from_payload(row["payload"]) for row in rows]
        report.check(
            "identity",
            "the same picture under two message identities stays two messages",
            len(rows) == 2 and len({row["id"] for row in rows}) == 2 and len(set(shas)) == 1,
            json.dumps([{"id": row["id"], "sha": sha} for row, sha in zip(rows, shas)])[:800],
        )

        # Two admitted steers using the same picture; withdraw the first.
        submit(pt, "SLOW CASE_ISOLATION")
        wait(pt, "正在执行", 45)
        for needle in ("WITHDRAW_ONE", "KEEP_TWO"):
            paste_path(pt, pictures["red.png"])
            wait(pt, "[图片 #1]", 20)
            pt.write(" " + needle)
            time.sleep(0.15)
            pt.key("\r")
            wait(pt, "等待投递", 20)
        pt.key("\x1bs")
        time.sleep(0.4)
        select_overlay_row(pt, "WITHDRAW_ONE")
        pt.key("\x1b[3~")
        time.sleep(0.4)
        pt.key("\x1b")  # close the overlay before reading the turn
        wait(pt, "FINAL-ISOLATION", 90)
        bodies = [b for b in agent_requests(fake) if "KEEP_TWO" in text_of(b)]
        report.check(
            "identity",
            "withdrawing one reference does not invalidate the other",
            bool(bodies) and len(image_parts(bodies[-1])) == 1
            and not any("WITHDRAW_ONE" in text_of(body) for body in agent_requests(fake)),
            f"keep={len(bodies)} requests={len(fake.requests)}",
        )
    finally:
        report.dump("identity-isolation", pt)
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


def run_import_failure_keeps_draft():
    fake, env, pictures = env_with({"red.png": PNG_RED}, [dog.text_turn("SHOULD-NOT-RUN")])
    broken = Path(env.repo) / "broken.png"
    # A PNG signature makes the paste an image import; the body is corrupt,
    # so the import itself fails instead of being treated as plain text.
    broken.write_bytes(b"\x89PNG\r\n\x1a\n" + b"\x00" * 64)
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息")
        pt.write("DRAFT_KEPT_TEXT")
        time.sleep(0.2)
        paste_path(pt, broken)
        time.sleep(1.5)
        view = pt.screen.text()
        report.check(
            "import-failure",
            "a failed import keeps the rest of the draft",
            "DRAFT_KEPT_TEXT" in view,
            view[-700:],
        )
        report.check(
            "import-failure",
            "a failed import sends nothing",
            not any("DRAFT_KEPT_TEXT" in text_of(body) for body in agent_requests(fake)),
            f"requests={len(fake.requests)}",
        )
    finally:
        report.dump("import-failure", pt)
        pt.close()
        shutil.rmtree(env.root, ignore_errors=True)


SCENARIOS = {
    "enter": run_enter_lanes,
    "tab": run_tab_lanes,
    "edit": run_edit_delete_replace,
    "withdraw": run_withdraw,
    "identity": run_identity_and_isolation,
    "import": run_import_failure_keeps_draft,
}


def main():
    selected = os.environ.get("LEVELER_MM_SCENARIOS")
    for name in (selected.split(",") if selected else list(SCENARIOS)):
        SCENARIOS[name]()


if __name__ == "__main__":
    try:
        main()
    finally:
        report.save()
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
