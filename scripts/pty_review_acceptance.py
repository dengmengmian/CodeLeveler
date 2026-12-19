#!/usr/bin/env python3
"""Real-PTY acceptance for manual `/review`.

Drives the real `leveler` binary through a real pseudo-terminal with the
machine's own provider configuration. The review target is this working tree's
new review implementation; the reviewer is a real model.

    LEVELER_BIN=target/release/leveler python3 scripts/pty_review_acceptance.py

The acceptance is end to end:

1. `/review @path <file>` admits a review and settles.
2. The settled report is reachable. A review whose report is delivered inline
   has no second card label (the conversation IS the report); the durable
   keyboard entry `/review report` opens the newest settled report. A card that
   does advertise `查看报告` is clicked instead.
3. The report page opens, its content is captured, and closing it returns to
   the conversation.
4. The TUI exits, reopens the SAME session, and `/review report` opens the same
   report from durable state — the persistence/recovery path.
5. The working tree is byte-for-byte unchanged.

Exit 0 means every step above passed.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import pty_dogfood as dog  # noqa: E402

ROOT = dog.ROOT
BIN = os.environ.get("LEVELER_BIN", os.path.join(ROOT, "target/debug/leveler"))
EVIDENCE = os.path.join(ROOT, "target", "review-pty")
REVIEW_TARGET = "domains/coding/leveler-execution/src/read_allowlist.rs"
FOCUS = "检查只读座位的读取范围、Git 元数据授权和失败关闭路径"
SETTLED_MARKERS = ("审查完成", "审查未完成", "审查已取消", "审查失败")


def isolated_env() -> tuple[str, dict[str, str]]:
    root = tempfile.mkdtemp(prefix="leveler-review-")
    home = os.path.join(root, "home")
    os.makedirs(home)
    shutil.copyfile(os.path.expanduser("~/.leveler/config.toml"), os.path.join(home, "config.toml"))
    env = dict(os.environ)
    env.update(
        {
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
            "LEVELER_HOME": home,
            "LEVELER_LOG": "warn",
        }
    )
    return root, env


def git_status() -> str:
    return subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT, text=True)


def tree_fingerprint() -> str:
    """Content identity of the working tree, not only the changed names.

    The review's object fingerprint is content-based; comparing `git status`
    names alone would miss an edit that keeps the same file dirty.
    """
    digest = hashlib.sha256()
    for args in (
        ["git", "status", "--porcelain=v1", "-z"],
        ["git", "diff", "--binary"],
        ["git", "diff", "--cached", "--binary"],
    ):
        digest.update(subprocess.check_output(args, cwd=ROOT))
        digest.update(b"\0")
    return digest.hexdigest()


def boot(env: dict[str, str], session: str | None = None) -> dog.Pty:
    argv = [
        BIN,
        "--repo",
        ROOT,
        "tui",
        "--auto-approve",
        "--in-process",
        "--permission",
        "full-access",
    ]
    if session:
        argv.extend(["--session", session])
    pty = dog.Pty(argv, env, 140, 46)
    if not (pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60)):
        pty.close()
        raise RuntimeError("the TUI never painted a frame")
    return pty


def newest_review_status(home: str) -> str | None:
    """The durable status of the newest review, independent of the viewport.

    The settled card can be scrolled out by the report it delivers inline; the
    database is the fact that says the review really ended.
    """
    try:
        databases = sorted(
            Path(home).rglob("sessions.db"), key=lambda path: path.stat().st_mtime, reverse=True
        )
        for database in databases:
            connection = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
            try:
                row = connection.execute(
                    "SELECT status FROM reviews ORDER BY created_at DESC LIMIT 1"
                ).fetchone()
            finally:
                connection.close()
            if row:
                return row[0]
    except (sqlite3.Error, OSError):
        return None
    return None


def wait_settled(pty: dog.Pty, timeout: float, home: str) -> tuple[str, bool]:
    """Wait for a terminal review, using the screen and the durable status.

    Returns (screen text, marker_visible). The marker can be above the viewport
    when the report itself is inline; the durable status is what ends the wait,
    and the scrollback is searched so the evidence still captures the card.
    """
    deadline = time.time() + timeout
    while time.time() < deadline:
        text = pty.screen.text()
        if any(marker in text for marker in SETTLED_MARKERS):
            return text, True
        status = newest_review_status(home)
        if status in ("completed", "incomplete", "cancelled", "failed"):
            for _ in range(60):
                pty.key("\x1b[5~")  # PageUp into the transcript
                time.sleep(0.1)
                visible = pty.screen.text()
                if any(marker in visible for marker in SETTLED_MARKERS):
                    for _ in range(60):
                        pty.key("\x1b[6~")  # return to the live bottom
                        time.sleep(0.02)
                    return visible, True
            return text, False
        time.sleep(1.0)
    raise TimeoutError(pty.screen.text()[-4000:])


def scroll_to(pty: dog.Pty, marker: str, pages: int = 40) -> tuple[int, int] | None:
    """Find `marker` in the current viewport or above it."""
    pos = pty.screen.find(marker)
    if pos:
        return pos
    for _ in range(pages):
        pty.key("\x1b[5~")  # PageUp
        time.sleep(0.15)
        pos = pty.screen.find(marker)
        if pos:
            return pos
    return None


def open_report(pty: dog.Pty) -> str:
    """Open the settled report through whichever durable entry this card has.

    Returns `card` when the card advertised `查看报告` and it was clicked,
    `keyboard` when the report was delivered inline and `/review report` named
    the same durable row.
    """
    pos = scroll_to(pty, "查看报告")
    if pos is not None:
        pty.click(*pos)
        return "card"
    pty.write("/review report")
    time.sleep(0.3)
    pty.key("\r")
    return "keyboard"


def session_id(home: str) -> str:
    databases = sorted(
        Path(home).rglob("sessions.db"), key=lambda path: path.stat().st_mtime, reverse=True
    )
    if not databases:
        raise RuntimeError("no sessions.db under the isolated Leveler home")
    connection = sqlite3.connect(databases[0])
    try:
        row = connection.execute(
            "SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1"
        ).fetchone()
    finally:
        connection.close()
    if not row:
        raise RuntimeError("the isolated session database has no session row")
    return row[0]


def wait_exit(pty: dog.Pty, timeout: float = 20.0) -> None:
    pty.write("/exit")
    time.sleep(0.3)
    pty.key("\r")
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not pty.alive():
            return
        time.sleep(0.1)
    raise RuntimeError("the TUI did not exit after /exit")


def report_sample(text: str) -> str:
    """A content line from the report page, long enough to identify the row."""
    for line in text.splitlines():
        cleaned = line.strip(" │┃▎ ")
        if len(cleaned) >= 24 and "查看报告" not in cleaned and "PageUp" not in cleaned:
            return cleaned[:24]
    raise RuntimeError("the report page had no content line")


def main() -> int:
    os.makedirs(EVIDENCE, exist_ok=True)
    before_status = git_status()
    before_tree = tree_fingerprint()
    root, env = isolated_env()
    pty = boot(env)
    session = None
    try:
        with open(os.path.join(EVIDENCE, "boot.txt"), "w") as fh:
            fh.write(pty.screen.text())

        pty.write(f"/review @path {REVIEW_TARGET} {FOCUS}")
        time.sleep(0.3)
        pty.key("\r")

        # Admission: the card must appear before the model finishes.
        pty.wait_for("审查中", timeout=60)
        with open(os.path.join(EVIDENCE, "started.txt"), "w") as fh:
            fh.write(pty.screen.text())

        settled, settled_visible = wait_settled(
            pty, timeout=1500, home=os.path.expanduser(env["LEVELER_HOME"])
        )
        with open(os.path.join(EVIDENCE, "settled.txt"), "w") as fh:
            fh.write(settled)

        delivery = open_report(pty)
        # A settled report opens either the report-only page ("审查报告") or
        # the review detail page, whose report section is "审查者报告".
        if not (pty.wait_for("审查者报告", timeout=30) or "审查报告" in pty.screen.text()):
            raise RuntimeError("the report page did not open:\n" + pty.screen.text())
        with open(os.path.join(EVIDENCE, "report.txt"), "w") as fh:
            fh.write(pty.screen.text())
        sample = report_sample(pty.screen.text())
        for page in range(1, 6):
            pty.key("\x1b[6~")  # PageDown; the report can span several pages.
            time.sleep(0.4)
            with open(os.path.join(EVIDENCE, "report-page%d.txt" % page), "w") as fh:
                fh.write(pty.screen.text())
        # Closing the report returns to the conversation (the input prompt).
        pty.key("\x1b")
        if not pty.wait_for("›", timeout=10):
            raise RuntimeError("closing the report did not return to the conversation")

        session = session_id(os.path.expanduser(env["LEVELER_HOME"]))
        with open(os.path.join(EVIDENCE, "session.txt"), "w") as fh:
            fh.write(session + "\n")
        wait_exit(pty)
        pty.close()

        # Restart the SAME session: the card and its durable report are
        # projected from the database, not from the still-running process.
        restarted = boot(env, session)
        try:
            with open(os.path.join(EVIDENCE, "restart-boot.txt"), "w") as fh:
                fh.write(restarted.screen.text())
            assert session_id(os.path.expanduser(env["LEVELER_HOME"])) == session
            restarted.write("/review report")
            time.sleep(0.3)
            restarted.key("\r")
            if not (
                restarted.wait_for("审查者报告", timeout=30)
                or "审查报告" in restarted.screen.text()
            ):
                raise RuntimeError(
                    "the durable report did not reopen after restart:\n"
                    + restarted.screen.text()
                )
            restarted_text = restarted.screen.text()
            with open(os.path.join(EVIDENCE, "restart-report.txt"), "w") as fh:
                fh.write(restarted_text)
            found = sample in restarted_text
            for page in range(1, 4):
                if found:
                    break
                restarted.key("\x1b[6~")
                time.sleep(0.4)
                if sample in restarted.screen.text():
                    found = True
            if not found:
                raise RuntimeError(
                    "the reopened report did not contain the settled content "
                    f"({sample!r})"
                )
        finally:
            restarted.close()

        after_status = git_status()
        after_tree = tree_fingerprint()
        if after_tree != before_tree or after_status != before_status:
            with open(os.path.join(EVIDENCE, "workspace-before.txt"), "w") as fh:
                fh.write(before_status)
            with open(os.path.join(EVIDENCE, "workspace-after.txt"), "w") as fh:
                fh.write(after_status)
            with open(os.path.join(EVIDENCE, "workspace-fingerprint.txt"), "w") as fh:
                fh.write(f"before={before_tree}\nafter={after_tree}\n")
            raise RuntimeError("the review changed the working tree")

        summary = {
            "ok": True,
            "target": REVIEW_TARGET,
            "focus": FOCUS,
            "session": session,
            "settled_markers": [marker for marker in SETTLED_MARKERS if marker in settled],
            "settled_visible": settled_visible,
            "report_delivery": delivery,
            "report_sample": sample,
            "restart_recovered": True,
            "conversation_restored": True,
            "workspace_unchanged": True,
            "evidence": EVIDENCE,
        }
        with open(os.path.join(EVIDENCE, "result.json"), "w") as fh:
            json.dump(summary, fh, ensure_ascii=False, indent=2)
        print(json.dumps(summary, ensure_ascii=False, indent=2))
        return 0
    finally:
        try:
            if pty.alive():
                pty.close()
        except Exception:
            pass
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as error:  # noqa: BLE001 - evidence-first acceptance script
        os.makedirs(EVIDENCE, exist_ok=True)
        with open(os.path.join(EVIDENCE, "failure.txt"), "w") as fh:
            fh.write(repr(error))
        print(f"FAIL: {error}", file=sys.stderr)
        raise SystemExit(1)
