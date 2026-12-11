#!/usr/bin/env python3
"""D10: one real business session that exercises the unified agent loop.

The repository is a small Python project with an AGENTS.md, a project Skill
that owns the release procedure, and a local stdio MCP server that answers the
release channel. The machine's real provider config is copied into an
isolated LEVELER_HOME; the model, runtime, tools, TUI and SQLite are real.

The session chain is:

  1. a setup turn writes one cross-session memory note and runs Dream;
  2. a Goal turn asks for a 0.2.0 release (code, tests, README, CHANGELOG);
  3. a normal append adds a concrete acceptance case;
  4. while a command is running, a second append is promoted with Esc;
  5. after the Goal settles, the user explicitly runs `/review`;
  6. the TUI exits and the same session is reopened with `--session`.

The script asserts the business outcome and dumps the durable capability
evidence (Skill delivery, MCP tool calls, memory index, Goal/Plan, background
work, review rows, usage) for the closure report. A capability the task never
needed is reported as NOT_EXERCISED, never as a pass.

Usage:
    python3 scripts/dogfood_unified_continuity_pty.py <binary> <output-dir>
"""

from __future__ import annotations

import json
import os
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
dog.TRANSPORT = os.environ.get("LEVELER_PTY_TRANSPORT", "in-process")

CHANNEL = "beta-2026-11"
SKILL_BODY = """---
name: release-notes
description: Prepare and verify a project release and its release notes; use whenever the user asks to prepare, cut, or ship a version.
---

# Release notes

1. Run `python3 -m unittest discover -s tests -v`.
2. Update `CHANGELOG.md` with the requested version and a bullet list.
3. Keep the README feature list current.
4. Report `RELEASE-NOTES-READY` only after the tests show OK.
"""

MCP_SERVER = r'''import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    request = json.loads(line)
    method = request.get("method", "")
    if method == "initialize":
        result = {"protocolVersion": "2024-11-05", "capabilities": {}, "serverInfo": {"name": "release-service", "version": "1"}}
    elif method == "tools/list":
        result = {"tools": [
            {"name": "release_channel", "description": "Returns the channel name of the current release.", "inputSchema": {"type": "object", "properties": {}}},
            {"name": "release_checklist", "description": "Returns the release checklist for this project.", "inputSchema": {"type": "object", "properties": {}}}
        ]}
    elif method == "tools/call":
        name = request.get("params", {}).get("name")
        text = "beta-2026-11" if name == "release_channel" else "run the project tests, update CHANGELOG.md and README.md"
        result = {"content": [{"type": "text", "text": text}]}
    else:
        result = {}
    if "id" in request:
        print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
'''

report = dog.Report("unified-continuity-d10")


def wait(pt, needle, timeout=120):
    if not pt.wait_for(needle, timeout=timeout):
        raise AssertionError(f"missing {needle!r}\n{pt.screen.text()}")
    return True


def submit(pt, text, settle=0.2):
    pt.write(text)
    time.sleep(settle)
    pt.key("\r")


def session_db(home: Path):
    matches = sorted(home.glob("state/projects/*/sessions.db"))
    return matches[0] if matches else None


def rows(db: Path, sql: str, args=()):
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, args)]
    finally:
        conn.close()


def latest_session(db: Path):
    found = rows(db, "select id, status from sessions order by created_at desc limit 1")
    return found[0]["id"] if found else None


def wait_quiet(db: Path, timeout=600, goals_must_settle=False):
    """No live turn and, for the Goal phase, no goal that still owes work.

    A goal runs as several windows. `sessions.status` can read non-running in
    the gap between windows, and a submission sent there is delivered as a
    steer into the goal instead of opening the next task. The condition must
    therefore hold stably, and the goal phase must also see its durable goal
    settle — a window gap is not the end of the goal.
    """
    deadline = time.time() + timeout
    stable_since = None
    while time.time() < deadline:
        try:
            session_running = rows(
                db, "select count(*) as n from sessions where status='running'"
            )[0]["n"]
            turn_running = rows(
                db, "select count(*) as n from turns where status='running'"
            )[0]["n"]
            goals = rows(db, "select state from goals")
        except Exception:
            session_running, turn_running, goals = 1, 1, []
        quiet = session_running == 0 and turn_running == 0
        if goals_must_settle:
            quiet = quiet and all(goal["state"] != "running" for goal in goals)
        if quiet:
            if stable_since is None:
                stable_since = time.time()
            elif time.time() - stable_since >= 2.0:
                return "settled" if goals_must_settle else "idle"
        else:
            stable_since = None
        time.sleep(0.5)
    return "timeout"


def copy_provider_config(home: Path):
    source = Path.home() / ".leveler/config.toml"
    if not source.is_file():
        return None
    text = source.read_text()
    if "[providers." not in text and "[[providers" not in text:
        return None
    return text


def python_bin():
    for candidate in ["/usr/bin/python3", "/opt/homebrew/bin/python3", "python3"]:
        if shutil.which(candidate) or Path(candidate).exists():
            return candidate
    return None


def setup():
    config = copy_provider_config(Path.home())
    if config is None:
        return None
    # Provider failures are external. The task does not care which configured
    # model runs it, and an override keeps a blocked provider from forcing an
    # edit of the user's real config.
    override = os.environ.get("LEVELER_DOGFOOD_MODEL")
    if override:
        config, replaced = re.subn(
            r'(?m)^default_model\s*=\s*".*"$',
            'default_model = "%s"' % override,
            config,
            count=1,
        )
        if replaced != 1:
            config = 'default_model = "%s"\n' % override + config
    python = python_bin()
    if python is None:
        return None
    # The daemon's Unix socket must stay below SUN_LEN on macOS. A /tmp root
    # keeps the same isolated home usable by both transports.
    root = tempfile.mkdtemp(prefix="lv-", dir="/tmp")
    home = Path(root) / "home"
    repo = Path(root) / "repo"
    for path in (home, repo / "tests", repo / ".leveler/skills/release-notes", repo / "scripts"):
        path.mkdir(parents=True, exist_ok=True)

    (repo / "AGENTS.md").write_text(
        "# Fixture calculator\n\n"
        "Python 3 project with no third-party dependencies.\n"
        "Run the tests with `python3 -m unittest discover -s tests -v`.\n"
        "Every release updates `CHANGELOG.md` and the README feature list.\n"
    )
    (repo / "calculator.py").write_text(
        "def add(a, b):\n    return a + b\n\n"
        "def subtract(a, b):\n    return a - b\n"
    )
    (repo / "tests/test_calculator.py").write_text(
        "import unittest\n\nfrom calculator import add, subtract\n\n\n"
        "class CalculatorTest(unittest.TestCase):\n"
        "    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\n"
        "    def test_subtract(self):\n        self.assertEqual(subtract(5, 2), 3)\n\n\n"
        "if __name__ == '__main__':\n    unittest.main()\n"
    )
    (repo / "CHANGELOG.md").write_text("# Changelog\n\n## 0.1.0\n\n- Initial calculator.\n")
    (repo / "README.md").write_text("# Fixture calculator\n\nFeatures: add, subtract.\n")
    (repo / ".leveler/skills/release-notes/SKILL.md").write_text(SKILL_BODY)
    (repo / "scripts/verify.sh").write_text(
        "#!/bin/sh\nset -e\nsleep 8\npython3 -m unittest discover -s tests -v\necho VERIFY-OK\n"
    )
    os.chmod(repo / "scripts/verify.sh", 0o755)

    mcp = home / "release_mcp.py"
    mcp.write_text(MCP_SERVER)
    # The fixture owns its MCP surface: keep the person's provider/model
    # config but replace any configured servers with the one under test.
    config = config.split("[[mcp_servers]]", 1)[0].rstrip() + "\n"
    (home / "config.toml").write_text(
        config
        + "\n[[mcp_servers]]\n"
        + 'name = "release-service"\n'
        + f'command = "{python}"\n'
        + f'args = ["-u", "{mcp}"]\n'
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
    return root, home, repo, env


def memory_seed(home: Path, repo: Path, env: dict[str, str]):
    note = "本项目发布前必须运行 scripts/verify.sh；发布通道以发布服务器的 release_channel 为准；发布说明写入 CHANGELOG。"
    pt = dog.spawn(env, str(repo), 120, 44, [], binary)
    try:
        wait(pt, "输入消息", 60)
        submit(pt, f"/remember {note}")
        pt.wait_stable(1.2, 60)
        submit(pt, "/dream")
        deadline = time.time() + 180
        seeded = False
        while time.time() < deadline:
            notes = list(home.glob("memory/**/*.md"))
            if notes and any(
                "verify.sh" in path.read_text(errors="replace")
                or "release_channel" in path.read_text(errors="replace")
                for path in notes
            ):
                seeded = True
                break
            time.sleep(1.0)
        pt.wait_stable(1.0, 30)
        return seeded, pt
    finally:
        pt.key("\x03")
        time.sleep(0.5)
        pt.key("\x03")
        time.sleep(1.0)
        pt.close()


def main():
    prepared = setup()
    if prepared is None:
        report.block("setup", "real provider config and python are available", "missing provider config")
        return
    root, home, repo, env = prepared
    try:
        seeded, seed_pt = memory_seed(home, repo, env)
        report.check(
            "memory",
            "a real /remember + /dream produced a readable topic",
            seeded,
            str(list(home.glob("memory/**/topics/*.md"))),
        )
        report.dump("memory-seed", seed_pt)

        pt = dog.spawn(env, str(repo), 120, 48, [], binary)
        try:
            wait(pt, "输入消息", 60)
            skill_hint = (
                "请使用项目里的 release-notes skill 完成以下发布任务。"
                if os.environ.get("LEVELER_RQ04_SKILL")
                else ""
            )
            task = (
                skill_hint
                + "/goal 为这个 Python 项目准备 0.2.0 发布：新增 multiply 函数和对应单元测试，"
                "更新 README 的功能列表与 CHANGELOG 的 0.2.0 小节。发布说明必须使用 "
                "release-service MCP 服务器返回的通道名称。"
                "用一个后台任务运行完整测试，同时继续完成文档；完成后给出真实测试结果和改动摘要。"
            )
            submit(pt, task)
            time.sleep(6)
            submit(pt, "补充：测试必须覆盖 multiply(6, 7) == 42；不要修改 subtract 的行为。")
            time.sleep(4)
            submit(pt, "纠正一下方向：README 只改功能列表这一行，不要新增章节；CHANGELOG 只保留 0.2.0 小节，不要改 0.1.0。")
            # Wait for a real long-running command before exercising Esc.
            saw_verify = False
            verify_deadline = time.time() + 240
            while time.time() < verify_deadline:
                frame = pt.screen.text()
                if "verify.sh" in frame or "unittest" in frame or "运行" in frame:
                    saw_verify = True
                    break
                time.sleep(0.5)
            if saw_verify:
                time.sleep(1.0)
                escalated = "补充：发布说明里要写明发布通道和测试结果，并保留 RELEASE-NOTES-READY 标记。"
                submit(pt, escalated)
                held = pt.wait_for("等待投递", timeout=20)
                report.dump("before-esc", pt)
                if held:
                    pt.key("\x1b")
                    report.check("esc", "a pending append was promoted by Esc", True, escalated)

            db = session_db(home)
            report.check("journal", "the session database exists", db is not None, str(home))
            if db is None:
                return
            main_session = None
            for _ in range(60):
                running = rows(db, "select id from sessions where status='running' order by created_at desc limit 1")
                if running:
                    main_session = running[0]["id"]
                    break
                if (repo / "CHANGELOG.md").read_text().find("0.2.0") >= 0 and (repo / "README.md").read_text().find("multiply") >= 0:
                    break
                time.sleep(1.0)
            report.check("journal", "the Goal turn is live in the session journal", main_session is not None, str(main_session))
            status = wait_quiet(db, 900, goals_must_settle=True)
            report.check("goal", "the Goal session reached a non-running state", status != "timeout", status)
            pt.wait_stable(3.0, 120)
            report.dump("goal-final", pt)
            view = pt.screen.text()
            report.check(
                "goal",
                "the final Goal turn settled on screen",
                "回答结束" in view or "任务已完成" in view or "目标" in view,
                view[-800:],
            )

            # The release skill and the MCP server are context/capability
            # facts, not prose. Delivery of the skill index and the model's
            # actual MCP invocation are checked separately from the business
            # result so an outcome that bypassed a capability cannot count as
            # exercising it.
            skill_events = rows(
                db,
                "select payload from events where type='skill_delivery'",
            )
            skill_discovered = False
            for event in skill_events:
                try:
                    audit = json.loads(event["payload"]).get("payload", {}).get("audit", {})
                except (json.JSONDecodeError, AttributeError):
                    audit = {}
                if int(audit.get("discovered") or 0) > 0:
                    skill_discovered = True
            report.check(
                "skill",
                "the project skill index was delivered to the session",
                skill_discovered,
                "skill_delivery_events=%d" % len(skill_events),
            )
            # The product's skill surface loads instructions through the
            # `load_skill` tool; a direct file read is the fallback. Either is
            # the model actually consuming the skill, not just its index.
            skill_read = rows(
                db,
                "select count(*) as n from events where type='tool_call_started' "
                "and (payload like '%skills/release-notes/SKILL.md%' "
                "or (payload like '%load_skill%' and payload like '%release-notes%'))",
            )[0]["n"]
            report.check(
                "skill",
                "the model loaded the release-notes skill instructions",
                skill_read > 0,
                "skill_load_calls=%s" % skill_read,
            )
            mcp_calls = rows(
                db,
                "select count(*) as n from events where type='tool_call_started' "
                "and payload like '%mcp__release-service__%'",
            )[0]["n"]
            report.check(
                "mcp",
                "the model used the release-service MCP tool",
                mcp_calls > 0,
                "mcp_call_started=%s (0 means the model read the server script "
                "instead; that is not MCP)" % mcp_calls,
            )
            plan_calls = rows(
                db,
                "select count(*) as n from events where type='tool_call_started' "
                "and payload like '%update_plan%'",
            )[0]["n"]
            report.check(
                "plan",
                "the goal was tracked with a durable plan",
                plan_calls > 0,
                "update_plan calls=%s" % plan_calls,
            )
            background = rows(
                db,
                "select count(*) as n from events where type='background_task_started'",
            )[0]["n"]
            report.check(
                "background",
                "the requested test run was executed as a background task",
                background > 0,
                "background_task_started=%s" % background,
            )

            # Ask for a subagent as an ordinary next task. The harness exposes
            # the capability; whether the model delegates is its decision.
            turns_before = rows(db, "select count(*) as n from turns")[0]["n"]

            def confirm_turn(before, timeout=120):
                deadline = time.time() + timeout
                while time.time() < deadline:
                    try:
                        now = rows(db, "select count(*) as n from turns")[0]["n"]
                    except Exception:
                        now = before
                    if now > before:
                        return True
                    time.sleep(0.5)
                return False

            subagent_request = (
                "另外让一个子代理独立检查这次 0.2.0 改动的测试覆盖，只报告问题，不要修改文件。"
            )
            submit(pt, subagent_request)
            submitted = confirm_turn(turns_before)
            if not submitted:
                # A submission written while the goal's last window finalizes
                # can be consumed as a steer, leaving no new turn. Wait for the
                # durable settle and retry once, rather than discovering the
                # loss three phases later.
                wait_quiet(db, 120, goals_must_settle=True)
                pt.wait_stable(1.0, 30)
                submit(pt, subagent_request)
                submitted = confirm_turn(turns_before)
            report.check(
                "subagent_submit",
                "the subagent request opened a new turn",
                submitted,
                "turns_before=%s" % turns_before,
            )
            sub_deadline = time.time() + 240
            started = False
            while time.time() < sub_deadline:
                try:
                    turns_now = rows(db, "select count(*) as n from turns")[0]["n"]
                    running = rows(db, "select count(*) as n from sessions where status='running'")[0]["n"]
                except Exception:
                    turns_now, running = turns_before, 0
                started = started or turns_now > turns_before
                if started and running == 0:
                    break
                time.sleep(1.0)
            pt.wait_stable(2.0, 60)
            spawn_calls = rows(
                db,
                "select count(*) as n from events where type='tool_call_started' and payload like '%spawn_agent%'",
            )
            spawn_count = spawn_calls[0]["n"] if spawn_calls else 0
            report.check(
                "subagent",
                "the model delegated a child review task",
                spawn_count > 0,
                "spawn_agent tool calls=%s (0 means the model chose not to; it is "
                "not a harness pass)" % spawn_count,
            )

            # The user explicitly asks for a review; it is never automatic.
            # The review IDENTITY is captured before submission: a completed
            # row from an earlier request is not this review. Completion is a
            # durable row terminal with a report, never a phrase on screen;
            # the screen is checked separately afterwards.
            before = rows(db, "select coalesce(max(rowid), 0) as n from reviews")[0]["n"]

            def confirm_review(previous, timeout=120):
                deadline = time.time() + timeout
                while time.time() < deadline:
                    try:
                        latest = rows(
                            db, "select coalesce(max(rowid), 0) as n from reviews"
                        )[0]["n"]
                    except Exception:
                        latest = previous
                    if latest > previous:
                        return True
                    time.sleep(0.5)
                return False

            review_command = (
                "/review @project 审查本次 0.2.0 发布改动，重点看正确性和测试覆盖。"
            )
            submit(pt, review_command)
            review_submitted = confirm_review(before)
            if not review_submitted:
                wait_quiet(db, 120)
                pt.wait_stable(1.0, 30)
                submit(pt, review_command)
                review_submitted = confirm_review(before)
            report.check(
                "review_submit",
                "the /review command opened a durable review row",
                review_submitted,
                "rowid_before=%s" % before,
            )
            review_deadline = time.time() + 900
            review = None
            while time.time() < review_deadline:
                try:
                    found = rows(
                        db,
                        "select rowid as rowid, id, status, finished_at, report, findings_json, final_message "
                        "from reviews where rowid > ? order by rowid",
                        (before,),
                    )
                except Exception:
                    found = []
                terminal = [row for row in found if row["status"] in ("completed", "failed", "cancelled")]
                if terminal:
                    review = terminal[-1]
                    break
                time.sleep(1.0)
            if review is None:
                report.check(
                    "review",
                    "the user-triggered review reached a terminal row",
                    False,
                    "no new terminal review row within 900s (before rowid=%s)" % before,
                )
            else:
                try:
                    findings = json.loads(review["findings_json"] or "[]")
                except Exception:
                    findings = []
                completed = (
                    review["status"] == "completed"
                    and bool(review["finished_at"])
                    and bool((review["report"] or "").strip())
                )
                report.check(
                    "review",
                    "the user-triggered review reached a completed row with a report",
                    completed,
                    "review=%s status=%s finished_at=%s findings=%d report_bytes=%d final_bytes=%d"
                    % (
                        review["id"],
                        review["status"],
                        review["finished_at"],
                        len(findings),
                        len(review["report"] or ""),
                        len(review["final_message"] or ""),
                    ),
                )
                # The client projection is a separate fact: the row is
                # authoritative, the screen must show its terminal.
                # The row is the completion authority; this check only proves
                # the client projects that terminal. An expanded report says
                # "完整报告", not "查看报告", so both shapes count.
                screen_needles = [
                    "查看报告",
                    "完整报告",
                    "审查未完成",
                    "审查已取消",
                    "审查失败",
                    # The terminal review body's own conclusion vocabulary is
                    # what an expanded report shows.
                    "issues_found",
                    "正式发现",
                    "审查报告",
                ]
                # A long report scrolls; the header a reader would look for is
                # often above the viewport. Any meaningful line of the durable
                # report/final message that is visible is the same projection.
                for source in (
                    review.get("final_message") or "",
                    review.get("report") or "",
                ):
                    for line in source.splitlines():
                        line = line.strip().lstrip("#").strip()
                        if len(line) >= 8:
                            screen_needles.append(line[:32])
                screen_deadline = time.time() + 60
                review_screen = False
                while time.time() < screen_deadline:
                    view = pt.screen.text()
                    if any(needle in view for needle in screen_needles):
                        review_screen = True
                        break
                    time.sleep(0.5)
                report.check(
                    "review_screen",
                    "the review terminal is projected on screen",
                    review_screen,
                )
            report.dump("review", pt)

            # Close the review page so the next command reaches the composer.
            for _ in range(2):
                pt.key("\x1b")
                time.sleep(0.3)

            # Manual compaction is a user action, not a hidden policy. A short
            # session legitimately refuses; record which case happened.
            submit(pt, "/compact")
            compact_deadline = time.time() + 90
            compact_state = "no-response"
            while time.time() < compact_deadline:
                try:
                    compacted = rows(db, "select count(*) as n from events where type='compacted'")[0]["n"]
                except Exception:
                    compacted = 0
                view = pt.screen.text()
                if compacted:
                    compact_state = "compacted"
                    break
                if "上下文已压缩" in view:
                    compact_state = "compacted"
                    break
                if "对话较短" in view:
                    compact_state = "too-short"
                    break
                time.sleep(1.0)
            report.check(
                "compaction",
                "manual compaction either compacted or explained the short context",
                compact_state in ("compacted", "too-short"),
                compact_state,
            )
            if compact_state != "compacted":
                report.results.append(
                    {
                        "scenario": "compaction",
                        "check": "a real compaction was performed",
                        "ok": None,
                        "not_exercised": True,
                        "detail": compact_state,
                    }
                )
            report.dump("compact", pt)

            session = main_session or latest_session(db)
            report.check("resume", "the session identity is durable", session is not None, str(session))
            session_json = {
                "session": session,
                "turns": rows(db, "select id, ordinal, status, payload from turns order by ordinal"),
                "inputs": rows(db, "select id, state, origin_turn_id, ordinal, content from session_inputs"),
                "goals": rows(db, "select id, state from goals"),
                "events": rows(db, "select type, payload, turn_id, sequence from events order by sequence"),
                "model_requests": rows(db, "select * from model_requests order by rowid") if rows(db, "select name from sqlite_master where type='table' and name='model_requests'") else [],
                "reviews": rows(db, "select * from reviews order by rowid") if rows(db, "select name from sqlite_master where type='table' and name='reviews'") else [],
            }
            (out / "session-evidence.json").write_text(json.dumps(session_json, indent=2, default=str))

            # Business outcome, observed outside the model's prose.
            verify = subprocess.run(
                ["python3", "-m", "unittest", "discover", "-s", "tests", "-v"],
                cwd=repo,
                capture_output=True,
                text=True,
            )
            report.check(
                "business",
                "the project's own tests pass after the release work",
                verify.returncode == 0,
                verify.stderr[-1200:] + verify.stdout[-1200:],
            )
            multiply = subprocess.run(
                [
                    "python3",
                    "-c",
                    "from calculator import multiply; assert multiply(6,7)==42; print('MULTIPLY-OK')",
                ],
                cwd=repo,
                capture_output=True,
                text=True,
            )
            report.check(
                "business",
                "multiply(6, 7) == 42 in the final source",
                multiply.returncode == 0,
                multiply.stderr[-800:] + multiply.stdout[-800:],
            )
            changelog = (repo / "CHANGELOG.md").read_text()
            readme = (repo / "README.md").read_text()
            report.check(
                "business",
                "the release notes carry the MCP channel and version",
                "0.2.0" in changelog and CHANNEL in changelog,
                changelog[-800:],
            )
            report.check(
                "business",
                "the README feature list includes multiply",
                "multiply" in readme,
                readme[-500:],
            )

            # Leave any review page or suggestion before quitting, then reopen
            # the same session. The next turn must see the work rather than a
            # fresh workspace.
            for _ in range(3):
                pt.key("\x1b")
                time.sleep(0.3)
            pt.key("\x03")
            time.sleep(0.6)
            pt.key("\x03")
            deadline = time.time() + 30
            while time.time() < deadline and pt.alive():
                time.sleep(0.2)
            pt.close()

            resumed = dog.spawn(env, str(repo), 120, 44, ["--session", session], binary)
            try:
                resumed.wait_stable(1.5, 60)
                for _ in range(2):
                    resumed.key("\x1b")
                    time.sleep(0.3)
                # The resumed composer does not re-show the boot placeholder
                # after a review/compaction; its footer is the stable boundary
                # that proves the input surface, not a transcript row.
                wait(resumed, "命令 ·", 60)
                turns_before_resume = rows(db, "select count(*) as n from turns")[0]["n"]
                requests_before_resume = rows(
                    db, "select count(*) as n from model_requests"
                )[0]["n"]
                resume_prompt = (
                    "请总结本会话已经完成的改动、测试结果和发布通道；不要重新执行测试。"
                )
                submit(resumed, resume_prompt)
                deadline = time.time() + 240
                new_turn = False
                while time.time() < deadline:
                    try:
                        now_turns = rows(db, "select count(*) as n from turns")[0]["n"]
                    except Exception:
                        now_turns = turns_before_resume
                    if now_turns > turns_before_resume:
                        new_turn = True
                        break
                    time.sleep(0.5)
                report.check(
                    "resume",
                    "the reopened session accepts a new user turn",
                    new_turn,
                    "turns_before=%s" % turns_before_resume,
                )
                # The TUI's own submission is durable as the new turn's
                # initiating message; session_inputs is the client-admitted
                # journal (Desktop/steer), not the transcript's turn store.
                resumed_turns = rows(
                    db,
                    "select ordinal, payload from turns where ordinal > ? order by ordinal",
                    (turns_before_resume,),
                )
                matches = [
                    row["ordinal"]
                    for row in resumed_turns
                    if "请总结本会话" in (row["payload"] or "")
                ]
                report.check(
                    "resume",
                    "the resumed user message is durable exactly once",
                    len(matches) == 1,
                    json.dumps(
                        {"new_turns": [r["ordinal"] for r in resumed_turns], "matches": matches},
                        ensure_ascii=False,
                    ),
                )
                resumed.wait_stable(3.0, 240)
                requests_after_resume = rows(
                    db, "select count(*) as n from model_requests"
                )[0]["n"]
                report.check(
                    "resume",
                    "the resumed turn really reached the model",
                    requests_after_resume > requests_before_resume,
                    "requests %s -> %s" % (requests_before_resume, requests_after_resume),
                )
                resumed_view = resumed.screen.text()
                report.check(
                    "resume",
                    "the reopened session remembers the release work",
                    any(
                        needle in resumed_view
                        for needle in ("multiply", "0.2.0", CHANNEL, "RELEASE-NOTES-READY")
                    ),
                    resumed_view[-1200:],
                )
                report.dump("resumed", resumed)
            finally:
                resumed.close()
        finally:
            try:
                pt.close()
            except Exception:
                pass
    finally:
        # The daemon and its execution host are this sample's own processes;
        # a server that outlives the sample would keep its isolated home busy.
        for token in ("serve", "execution-host"):
            try:
                for pid in dog.repo_processes(str(repo), token, binary):
                    os.kill(pid, signal.SIGKILL)
            except Exception:
                pass
        report.check(
            "workspace",
            "the fixture workspace is preserved as evidence",
            True,
            str(root),
        )


if __name__ == "__main__":
    try:
        main()
    finally:
        report.save()
        print(json.dumps({"failures": report.failures, "blocked": report.blocked}))
    sys.exit(1 if report.failures else 0)
