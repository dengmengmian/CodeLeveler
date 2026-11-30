"""Real-model D09: a normal append continues the same turn naturally.

Isolated HOME + repository, real provider config, real `leveler` binary. The
model is asked to run `make build` (which takes a few seconds); while it runs
the user appends `make desktop` with a normal Enter. Pass means the append
reaches the same turn, the build is not repeated, both commands run, and the
screen shows no cancellation or new-turn notice.

Usage: python3 scripts/dogfood_append_continuity_pty.py <binary> <output-dir>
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
APPEND = "完事之后，启动桌面端（make desktop）"
report = dog.Report("append-continuity-real")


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
    repo = Path(env.repo)
    (repo / "main.c").write_text(
        '#include <stdio.h>\nint main(void) { puts("TUI v1"); return 0; }\n'
    )
    (repo / "Makefile").write_text(
        "build:\n"
        "\t@sh -c 'mkdir -p build; sleep 3; cc -O2 -o build/tui main.c; "
        "echo BUILD-RUN >> build.log; touch build.marker'\n"
        "desktop:\n"
        "\t@sh -c './build/tui > desktop.out; echo DESKTOP-RUN >> desktop.log; "
        "touch desktop.marker'\n"
    )
    goal_mode = os.environ.get("D09_MODE") == "goal"
    pt = dog.spawn(env.env, env.repo, 120, 44, [], binary)
    try:
        wait(pt, "输入消息", 60)
        task = "编译一份 TUI 覆盖本地：运行 make build，把 build/tui 作为本地 TUI 产物；完成后告诉我结果。"
        if goal_mode:
            task = "/goal " + task + "完事之后运行 make desktop，并确认 desktop.out 包含 TUI v1。"
        submit(pt, task)
        # Wait until the build command is visibly running, then append while it
        # sleeps. A slower model path still gets the append at the next
        # boundary; the build log proves whether it ran once.
        wait(pt, "make", 120)
        submit(pt, APPEND)

        deadline = time.time() + 240
        while time.time() < deadline and not (repo / "desktop.marker").exists():
            if not pt.alive():
                break
            time.sleep(0.5)
        # A Goal turn keeps working after the last command (verification,
        # update_goal). Let it reach its own terminal before sampling; a real
        # model may take longer than a fixed quiet window.
        live_db = session_db(Path(env.home))
        if goal_mode and live_db is not None:
            settle_deadline = time.time() + 180
            while time.time() < settle_deadline:
                try:
                    status = rows(live_db, "select status from sessions")[0]["status"]
                except Exception:
                    status = "unknown"
                if status != "running" or not pt.alive():
                    break
                time.sleep(1.0)
        pt.wait_stable(2.0, 60)
        view = pt.screen.text()
        report.dump("final", pt)

        report.check(
            "artifacts",
            "make build produced the local TUI binary",
            (repo / "build" / "tui").exists() and (repo / "build.marker").exists(),
            str(repo),
        )
        desktop_out = repo / "desktop.out"
        report.check(
            "artifacts",
            "make desktop ran the built TUI after the append",
            (repo / "desktop.marker").exists()
            and desktop_out.exists()
            and "TUI v1" in desktop_out.read_text(),
            str(repo),
        )
        build_runs = (
            (repo / "build.log").read_text().count("BUILD-RUN")
            if (repo / "build.log").exists()
            else 0
        )
        report.check(
            "continuity",
            "the completed build was not executed again",
            build_runs == 1,
            "BUILD-RUN count=%d\n%s" % (build_runs, view[-500:]),
        )
        found = dog.scroll_until(pt, "完事之后，启动桌面端", up=True, tries=30)
        scrolled = pt.screen.text()
        report.dump("scrollback", pt)
        report.check(
            "ui",
            "the append is in the conversation scrollback, not lost",
            found and scrolled.count("完事之后，启动桌面端") == 1,
            "found=%s count=%d\n%s"
            % (found, scrolled.count("完事之后，启动桌面端"), scrolled[-800:]),
        )
        report.check(
            "ui",
            "no cancellation or new-turn notice was shown",
            all(needle not in view for needle in ("已停止", "已取消", "已中断")),
            view[-800:],
        )

        db = session_db(Path(env.home))
        report.check("journal", "the session database exists", db is not None, str(env.home))
        if db is None:
            return
        sessions = rows(db, "select id, model, status, created_at from sessions")
        (out / "session.json").write_text(
            json.dumps({"database": str(db), "sessions": sessions}, indent=2)
        )
        turns = rows(db, "select id, ordinal, status, payload from turns order by ordinal")
        inputs = rows(
            db,
            "select id, state, origin_turn_id, ordinal, content from session_inputs",
        )
        events = rows(
            db,
            "select payload from events where type='tool_call_started' order by sequence",
        )
        payloads = "\n".join(event["payload"] for event in events)
        report.check(
            "journal",
            "the append is consumed once inside the existing turn",
            len(inputs) == 1
            and inputs[0]["state"] == "consumed"
            and inputs[0]["content"] == APPEND
            and inputs[0]["origin_turn_id"] == turns[0]["id"],
            inputs,
        )
        report.check(
            "journal",
            "the original turn carried both commands (no new task)",
            len(turns) == 1,
            [(turn["ordinal"], turn["status"]) for turn in turns],
        )
        report.check(
            "journal",
            "the build command appears in the tool journal",
            "build" in payloads,
            [(row["payload"][:200]) for row in events],
        )
        report.check(
            "journal",
            "the desktop command reached the model's tool surface",
            "desktop" in payloads,
            [(row["payload"][:200]) for row in events],
        )
        if goal_mode:
            goals = rows(db, "select id, state from goals")
            report.check(
                "goal",
                "the append did not create a second goal",
                len(goals) == 1,
                goals,
            )
            report.check(
                "goal",
                "the goal reached a terminal state after the appended acceptance",
                any(goal["state"] == "settled" for goal in goals),
                goals,
            )
        # Keep a consistent copy as evidence. The live store is in WAL mode, so
        # copying the main file alone can lose the committed transactions.
        source = sqlite3.connect(str(db))
        target = sqlite3.connect(str(out / "session.db"))
        try:
            source.backup(target)
        finally:
            target.close()
            source.close()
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
