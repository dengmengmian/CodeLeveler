#!/usr/bin/env python3
"""Real-Provider PTY acceptance for the Live Model Switching final closure.

Covers the remaining real scenarios:
  S6 smaller-window model switch + normal compaction
  S2 plan progress continuity across a switch
  S1 Goal long task across providers, business completion + BCT/SCT/closeout
  S5 live switch racing Esc (no duplicate requests or side effects)
  S4 switch in flight: client disconnect/reconnect and Runtime restart

All evidence comes from real PTY frames, the durable session database
(turns / model_requests / events / goals) and independent workspace checks.

Usage:
  LEVELER_DOGFOOD_MODEL=deepseek/deepseek-v4.1-flash-1017 \
      python3 scripts/model_live_switch_closure_pty.py [--only S1,S2,...]
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import shutil
import signal
import sqlite3
import subprocess
import sys
import threading
import time
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as base  # noqa: E402

ROOT = HERE.parent
EVIDENCE = os.environ.get(
    "LEVELER_EVIDENCE",
    os.path.join(ROOT, ".dev", "audit", "model-live-switching", "evidence-closure"),
)
os.makedirs(EVIDENCE, exist_ok=True)
base.EVIDENCE = EVIDENCE

FIRST = os.environ.get("LEVELER_FIRST_MODEL", "deepseek/deepseek-v4.1-flash-1017")
SECOND = os.environ.get("LEVELER_SECOND_MODEL", "volcengine/glm-5.4")
SMALL = os.environ.get("LEVELER_SMALL_MODEL", "deepseek/deepseek-small")
SMALL_PROVIDER_MODEL = "deepseek-v4.1-flash-1017"


def screen(pt):
    return pt.screen.text()


def cli(env, *args, timeout=60):
    return subprocess.run(
        [base.BIN, "--repo", env.repo, *args],
        env=env.env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def pa_session_id(env):
    out = cli(env, "sessions", "list")
    import re

    ids = re.findall(r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b", out.stdout)
    return ids[0] if ids else None


def wait_until(fn, timeout=60.0, interval=0.1):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            value = fn()
        except Exception:
            value = None
        if value:
            return value
        time.sleep(interval)
    try:
        return fn()
    except Exception:
        return None


def db_file(env):
    found = glob.glob(env.home + "/state/projects/*/sessions.db")
    if not found:
        return None
    return max(found, key=os.path.getmtime)


def query(env, sql, args=()):
    path = db_file(env)
    if not path:
        return []
    con = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=10)
    con.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in con.execute(sql, args)]
    finally:
        con.close()


def latest_session(env):
    rows = query(env, "SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1")
    return rows[0]["id"] if rows else None


def session_row(env, sid):
    rows = query(env, "SELECT * FROM sessions WHERE id = ?", (sid,))
    return rows[0] if rows else None


def latest_turn(env, sid):
    rows = query(
        env,
        "SELECT * FROM turns WHERE session_id = ? ORDER BY ordinal DESC LIMIT 1",
        (sid,),
    )
    return rows[0] if rows else None


def turn_rows(env, sid):
    return query(env, "SELECT * FROM turns WHERE session_id = ? ORDER BY ordinal", (sid,))


def requests(env, sid):
    return query(
        env,
        "SELECT * FROM model_requests WHERE session_id = ? ORDER BY created_at, rowid",
        (sid,),
    )


def events(env, sid, event_type=None):
    if event_type:
        return query(
            env,
            "SELECT * FROM events WHERE session_id = ? AND type = ? ORDER BY sequence",
            (sid, event_type),
        )
    return query(env, "SELECT * FROM events WHERE session_id = ? ORDER BY sequence", (sid,))


def parse_ts(text):
    if not text:
        return None
    try:
        return datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp()
    except Exception:
        return None


def request_start_estimate(row):
    """Measured attempt start estimate: persistence time minus measured latency.

    `model_requests.created_at` is written when the attempt settles and
    `latency_ms` is the measured attempt duration, so created_at - latency is
    the attempt start (documented estimate, not a guessed value).
    """
    at = parse_ts(row.get("created_at"))
    latency = row.get("latency_ms") or row.get("attempt_ms") or 0
    if at is None:
        return None
    return at - float(latency) / 1000.0


def open_model_picker(pt):
    pt.write("/model")
    time.sleep(0.2)
    pt.key("\r")
    time.sleep(0.5)
    return pt.wait_for("选择", 20) or "model" in "".join(screen(pt).split()).lower()


def pick_model_commit(pt, model):
    """Commit `model` through the real picker; return wall time of the Enter."""
    part = model.split("/")[-1]
    pt.write(part)
    time.sleep(0.4)
    committed = time.time()
    pt.key("\r")
    return committed


def wait_for_any(pt, needles, timeout=120.0):
    deadline = time.time() + timeout
    seen = set()
    while time.time() < deadline:
        text = screen(pt)
        for needle in needles:
            if needle in text:
                return needle, time.time()
        time.sleep(0.08)
    return None, time.time()


def switch_to(pt, model, timeout=20.0):
    if not open_model_picker(pt):
        raise AssertionError("model picker did not open:\n" + screen(pt)[-800:])
    committed = pick_model_commit(pt, model)
    return committed


def wait_turn_terminal(env, sid, ordinal=None, timeout=180.0):
    """Wait until the latest (or given ordinal) turn is not running; return time."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        turns = turn_rows(env, sid)
        if ordinal is not None:
            turns = [t for t in turns if t.get("ordinal") == ordinal]
        if turns:
            latest = turns[-1]
            if latest.get("status") not in (None, "running"):
                return time.time(), latest
        time.sleep(0.08)
    return None, None


def run_until_activity(pt, env, sid, timeout=90.0):
    """Wait until a real turn exists and has observed tool/model activity."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        turn = latest_turn(env, sid)
        if turn and turn.get("status") == "running":
            if requests(env, sid) or events(env, sid):
                return True
        text = screen(pt)
        if any(word in text for word in ("写入文件", "读取", "运行命令", "思考")):
            if turn and turn.get("status") == "running":
                return True
        time.sleep(0.1)
    return False


def write_small_config(env):
    """Append a smaller-window alias of the real DeepSeek route to the isolated config."""
    path = os.path.join(env.home, "config.toml")
    with open(path, "a", encoding="utf-8") as fh:
        fh.write(
            f'''

[models."deepseek-small"]
provider = "deepseek"
model_id = "{SMALL_PROVIDER_MODEL}"
context_window = 49152
reliable_context = 24576
max_output_tokens = 4096
parallel_tool_calls = true
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "max"
vision = true
'''
        )


def real_env(short=False, small=False, default_model=None):
    os.environ["LEVELER_DOGFOOD_MODEL"] = default_model or FIRST
    base.TRANSPORT = "daemon" if short else "in-process"
    env = base.Env("real", None, short=short)
    if small:
        write_small_config(env)
    return env


def cleanup_env(env, kill_daemons=True):
    if kill_daemons:
        try:
            for pid in base.daemon_pids(env.repo):
                try:
                    os.kill(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        except Exception:
            pass
    shutil.rmtree(env.root, ignore_errors=True)


def model_name(row):
    return f"{row['provider']}/{row['model']}"


def result_models(env, sid):
    agg = {}
    for row in requests(env, sid):
        name = model_name(row)
        agg[name] = agg.get(name, 0) + 1
    return agg


# ---------------------------------------------------------------------------
# S6: smaller-window switch + compaction
# ---------------------------------------------------------------------------
def scenario_smaller_window(report):
    env = real_env(small=True, default_model=FIRST)
    pt = None
    try:
        repo = Path(env.repo)
        for index in range(1, 4):
            body = "".join(
                f"SMALL-FILE-{index} line {n:03d}: deterministic filler for context growth.\n"
                for n in range(1, 320)
            )
            (repo / f"read_{index:02d}.txt").write_text(body)
        pt = base.boot(report, env, 120, 46)
        sid = wait_until(lambda: pa_session_id(env), 20) or latest_session(env)
        report.check("S6", "the session exists", sid is not None, str(sid))
        if not sid:
            return
        pt.write(
            "请先读取 read_01.txt、read_02.txt、read_03.txt 三个文件（可以在同一轮并行调用 read），"
            "然后写入 result.txt，内容必须是 SMALL_OK，再读回 result.txt，最后只回复 done。"
        )
        time.sleep(0.2)
        submit_wall = time.time()
        pt.key("\r")
        started = wait_until(
            lambda: latest_turn(env, sid) and latest_turn(env, sid).get("status") == "running",
            60,
        )
        # Commit the smaller-window model while the real turn runs. It may land
        # at the next request boundary; the history already exceeds the new
        # 16K soft threshold.
        commit_at = None
        deadline = time.time() + 60
        while time.time() < deadline:
            if latest_turn(env, sid) and latest_turn(env, sid).get("status") == "running":
                if requests(env, sid):
                    break
            time.sleep(0.08)
        commit_at = switch_to(pt, SMALL)
        waited = wait_for_any(pt, ["将在下一次模型请求时切换", "已切换"], 120)
        report.dump("S6-switch-requested", pt)
        end, turn = wait_turn_terminal(env, sid, timeout=240)
        report.check("S6", "the real turn reaches a terminal state", end is not None, str(turn))
        report.dump("S6-completed", pt)

        rows = requests(env, sid)
        names = [model_name(r) for r in rows]
        kinds = [(model_name(r), r.get("kind")) for r in rows]
        small_requests = [r for r in rows if model_name(r) == SMALL]
        summary_requests = [r for r in rows if model_name(r) == SMALL and r.get("kind") == "compaction"]
        round_requests = [r for r in rows if model_name(r) == SMALL and r.get("kind") == "round"]
        report.check(
            "S6",
            "the old model served pre-switch requests and the small model served the rest",
            any(model_name(r) == FIRST for r in rows)
            and any(r.get("kind") == "round" for r in small_requests),
            str(names),
        )
        report.check(
            "S6",
            "the normal compaction summary and folded request ran on the small model",
            len(summary_requests) >= 1 and len(round_requests) >= 1,
            str(kinds),
        )
        first_small = min((request_start_estimate(r) or 0) for r in small_requests) if small_requests else None
        latency = round(first_small - commit_at, 2) if first_small and commit_at else None
        report.check(
            "S6",
            "the small model requests fit inside the declared 49152-token window",
            all((r.get("input_tokens") or 0) <= 49152 for r in small_requests),
            str([(r.get("kind"), r.get("input_tokens"), r.get("model")) for r in small_requests]),
        )
        report.check(
            "S6",
            "compaction reduced the prompt below the pre-switch pressure",
            bool(small_requests)
            and max((r.get("input_tokens") or 0) for r in rows if model_name(r) == FIRST)
            > min((r.get("input_tokens") or 0) for r in round_requests or small_requests),
            str([(model_name(r), r.get("kind"), r.get("input_tokens")) for r in rows]),
        )
        result = repo / "result.txt"
        content = result.read_text() if result.exists() else None
        report.check(
            "S6",
            "business result is on disk after the switch",
            content is not None and "SMALL_OK" in content,
            repr(content),
        )
        goal_identity = turn_rows(env, sid)
        report.check(
            "S6",
            "the switch + compaction stayed inside one turn identity",
            len(goal_identity) == 1 and all(
                r.get("turn_id") == goal_identity[0]["id"] for r in rows if r.get("kind") == "round"
            ),
            json.dumps([r.get("ordinal") for r in goal_identity]),
        )
        report.metrics = getattr(report, "metrics", {})
        terminal_events = [
            e for e in events(env, sid) if e["type"] in ("turn_finished", "task_finished")
        ]
        sct_wall = parse_ts(terminal_events[-1]["created_at"]) if terminal_events else None
        bct_wall = result.stat().st_mtime if result.exists() else None
        report.metrics["S6"] = {
            "submit_wall": submit_wall,
            "bct_seconds": round(bct_wall - submit_wall, 2) if bct_wall else None,
            "bct_basis": "result.txt write mtime; contents independently verified",
            "sct_seconds": round(sct_wall - submit_wall, 2) if sct_wall else None,
            "sct_basis": "durable terminal event timestamp minus submission wall time",
            "closeout_overhead_seconds": round(sct_wall - bct_wall, 2)
            if sct_wall and bct_wall and sct_wall >= bct_wall
            else None,
            "commit_wall": commit_at,
            "first_small_request_start_estimate": first_small,
            "switch_latency_seconds": latency,
            "requests": [
                {
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "input_tokens": r.get("input_tokens"),
                    "output_tokens": r.get("output_tokens"),
                    "projected_input_tokens": r.get("projected_input_tokens"),
                    "estimated_tokens": r.get("estimated_tokens"),
                    "latency_ms": r.get("latency_ms"),
                    "ttft_ms": r.get("ttft_ms"),
                    "created_at": r.get("created_at"),
                }
                for r in rows
            ],
            "event_types": sorted({e["type"] for e in events(env, sid)}),
            "compaction_events": [
                {"type": e["type"], "created_at": e["created_at"], "payload": e["payload"][:240]}
                for e in events(env, sid)
                if "compact" in e["type"] or "plan" in e["type"]
            ],
            "waited_notice": waited[0],
            "turn_status": turn.get("status") if turn else None,
        }
        report.dump("S6-evidence", pt)
    finally:
        if pt:
            pt.close()
        cleanup_env(env)


# ---------------------------------------------------------------------------
# S2: plan progress continuity across a live switch
# ---------------------------------------------------------------------------
def plan_steps_from_event(event):
    try:
        root = json.loads(event["payload"])
    except Exception:
        return []
    payload = root.get("payload", root) if isinstance(root, dict) else {}
    steps = payload.get("steps") if isinstance(payload, dict) else None
    return steps if isinstance(steps, list) else []


def scenario_plan_continuity(report):
    env = real_env(default_model=FIRST)
    pt = None
    try:
        repo = Path(env.repo)
        (repo / "README.txt").write_text("PLAN-CONTINUITY-README\n", encoding="utf-8")
        pt = base.boot(report, env, 120, 46)
        sid = wait_until(lambda: pa_session_id(env), 20) or latest_session(env)
        report.check("S2", "the session exists", sid is not None, str(sid))
        if not sid:
            return
        pt.write(
            "请严格按顺序执行，不要跳过步骤："
            "1) 先调用 update_plan 工具声明两步计划：步骤 s1 文本“读取 README 并写入 plan_done.txt”状态 in_progress，"
            "步骤 s2 文本“写入 plan_extra.txt 并确认”状态 pending（id 分别用 s1、s2）。"
            "2) 读取 README.txt，并写入 plan_done.txt，内容为 PLAN_CONTINUITY_OK。"
            "3) 写入 plan_extra.txt，内容为 EXTRA_OK。"
            "4) 再次调用 update_plan 把 s1 和 s2 都标记为 completed。"
            "5) 最后简短总结完成。"
        )
        time.sleep(0.2)
        submitted = time.time()
        pt.key("\r")
        first_plan = wait_until(
            lambda: (events(env, sid, "plan_updated") or [None])[-1], 120, 0.1
        )
        report.check("S2", "the plan is declared by a real model", first_plan is not None, "")
        turn = latest_turn(env, sid)
        report.check(
            "S2",
            "the turn is still running when the plan is first declared",
            turn is not None and turn.get("status") == "running",
            str(turn and turn.get("status")),
        )
        commit_at = switch_to(pt, SECOND)
        notice, notice_at = wait_for_any(pt, ["将在下一次模型请求时切换", "已切换"], 120)
        report.dump("S2-switch-committed", pt)
        end, turn = wait_turn_terminal(env, sid, timeout=240)
        report.check("S2", "the real turn completes", end is not None, str(turn))
        pt.wait_stable(1.0, 30)
        report.dump("S2-completed", pt)

        rows = requests(env, sid)
        names = [model_name(r) for r in rows]
        target_requests = [r for r in rows if model_name(r) == SECOND]
        report.check(
            "S2",
            "the running turn switched across providers at a request boundary",
            any(model_name(r) == FIRST for r in rows) and len(target_requests) >= 1,
            str(names),
        )
        first_target_start = min(
            (request_start_estimate(r) for r in target_requests if request_start_estimate(r)),
            default=None,
        )
        plan_events = events(env, sid, "plan_updated")
        plan_steps = [plan_steps_from_event(e) for e in plan_events]
        report.check(
            "S2",
            "the plan was updated before and after the switch",
            first_plan is not None
            and len(plan_events) >= 2
            and first_target_start is not None
            and parse_ts(first_plan["created_at"]) < first_target_start,
            json.dumps([(e["type"], e["created_at"]) for e in plan_events], ensure_ascii=False),
        )
        last_steps = plan_steps[-1] if plan_steps else []
        first_steps = plan_steps[0] if plan_steps else []
        last_after_switch = bool(
            first_target_start
            and plan_events
            and parse_ts(plan_events[-1]["created_at"]) >= first_target_start
        )
        report.check(
            "S2",
            "the switched model advances the same plan to completion",
            last_after_switch
            and len(last_steps) >= 2
            and all(step.get("status") == "completed" for step in last_steps)
            and {step.get("id") for step in first_steps} == {step.get("id") for step in last_steps},
            json.dumps(plan_steps, ensure_ascii=False),
        )
        report.check(
            "S2",
            "the plan stayed inside the same turn identity",
            len(turn_rows(env, sid)) == 1
            and all(
                e.get("turn_id") == turn_rows(env, sid)[0]["id"]
                for e in plan_events
            ),
            str([r.get("id") for r in turn_rows(env, sid)]),
        )
        done_file = repo / "plan_done.txt"
        extra_file = repo / "plan_extra.txt"
        report.check(
            "S2",
            "workspace results survive the switch",
            done_file.exists()
            and "PLAN_CONTINUITY_OK" in done_file.read_text()
            and extra_file.exists()
            and "EXTRA_OK" in extra_file.read_text(),
            f"done={done_file.read_text() if done_file.exists() else None!r} extra={extra_file.read_text() if extra_file.exists() else None!r}",
        )
        report.metrics = getattr(report, "metrics", {})
        terminal_events = [
            e for e in events(env, sid) if e["type"] in ("turn_finished", "task_finished")
        ]
        sct_wall = parse_ts(terminal_events[-1]["created_at"]) if terminal_events else None
        business_times = []
        for path in (done_file, extra_file):
            if path.exists():
                business_times.append(path.stat().st_mtime)
        if plan_events:
            business_times.append(parse_ts(plan_events[-1]["created_at"]))
        bct_wall = max(business_times) if business_times else None
        report.metrics["S2"] = {
            "submit_wall": submitted,
            "bct_seconds": round(bct_wall - submitted, 2) if bct_wall else None,
            "bct_basis": "later of required file write mtimes and the final durable plan_updated event",
            "sct_seconds": round(sct_wall - submitted, 2) if sct_wall else None,
            "closeout_overhead_seconds": round(sct_wall - bct_wall, 2)
            if sct_wall and bct_wall and sct_wall >= bct_wall
            else None,
            "commit_wall": commit_at,
            "first_target_request_start_estimate": first_target_start,
            "switch_latency_seconds": round(first_target_start - commit_at, 2)
            if first_target_start
            else None,
            "notice": notice,
            "notice_seconds": round(notice_at - commit_at, 2),
            "requests": [
                {
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "input_tokens": r.get("input_tokens"),
                    "latency_ms": r.get("latency_ms"),
                    "created_at": r.get("created_at"),
                }
                for r in rows
            ],
            "plan_updates": [
                {"created_at": e["created_at"], "steps": steps}
                for e, steps in zip(plan_events, plan_steps)
            ],
        }
    finally:
        if pt:
            pt.close()
        cleanup_env(env)


# ---------------------------------------------------------------------------
# S1: real Goal long task across providers with BCT / SCT / closeout
# ---------------------------------------------------------------------------
def scenario_goal_metrics(report):
    env = real_env(default_model=FIRST)
    pt = None
    stop_watch = threading.Event()
    watcher = {"time": None}
    try:
        repo = Path(env.repo)
        expected = {
            f"goal_{index:02d}.txt": f"{index}\n" for index in range(1, 5)
        }

        def watch():
            deadline = time.time() + 300
            while time.time() < deadline and not stop_watch.is_set():
                try:
                    if all(
                        (repo / name).exists()
                        and (repo / name).read_text().strip() == str(index)
                        for index, (name, _) in enumerate(expected.items(), 1)
                    ):
                        watcher["time"] = time.time()
                        return
                except Exception:
                    pass
                time.sleep(0.05)

        watcher_thread = threading.Thread(target=watch, daemon=True)
        pt = base.boot(report, env, 120, 46)
        sid = wait_until(lambda: pa_session_id(env), 20) or latest_session(env)
        report.check("S1", "the session exists", sid is not None, str(sid))
        if not sid:
            return
        watcher_thread.start()
        goal_prompt = (
            "/goal 请一次完成，不要停下来等我确认：在仓库根目录依次创建 goal_01.txt、goal_02.txt、"
            "goal_03.txt、goal_04.txt 共四个文件，每个文件单独写入一次，内容分别为数字 1、2、3、4；"
            "写完后逐个读回确认；全部确认后调用 update_goal 工具，status 设为 complete，"
            "summary 简短说明四个文件已完成。"
        )
        pt.write(goal_prompt)
        time.sleep(0.25)
        goal_started = time.time()
        pt.key("\r")
        # Wait for the real goal turn and its first activity, then switch provider mid-run.
        activity = wait_until(
            lambda: events(env, sid, "tool_call_started")
            and latest_turn(env, sid)
            and latest_turn(env, sid).get("status") == "running",
            120,
            0.2,
        )
        report.check("S1", "the goal turn is running with real tool activity", bool(activity), "")
        commit_at = switch_to(pt, SECOND)
        notice, notice_at = wait_for_any(pt, ["将在下一次模型请求时切换", "已切换"], 120)
        report.dump("S1-switch-committed", pt)
        end, turn = wait_turn_terminal(env, sid, timeout=300)
        stop_watch.set()
        report.check("S1", "the goal turn reaches a terminal state", end is not None, str(turn))
        pt.wait_stable(1.5, 30)
        report.dump("S1-goal-completed", pt)

        rows = requests(env, sid)
        names = [model_name(r) for r in rows]
        target_rows = [r for r in rows if model_name(r) == SECOND]
        first_target = min(
            (request_start_estimate(r) for r in target_rows if request_start_estimate(r)),
            default=None,
        )
        report.check(
            "S1",
            "the goal ran across two real providers in the same turn",
            any(model_name(r) == FIRST for r in rows) and len(target_rows) >= 1 and len(turn_rows(env, sid)) == 1,
            str(names),
        )
        files_ok = all(
            (repo / name).exists() and (repo / name).read_text().strip() == str(index)
            for index, (name, _) in enumerate(expected.items(), 1)
        )
        report.check("S1", "independent business check: all goal files match", files_ok, str(sorted(os.listdir(repo))))
        goals = query(env, "SELECT * FROM goals WHERE task_id IN (SELECT id FROM tasks WHERE session_id = ?)", (sid,))
        session = session_row(env, sid) or {}
        goal_settled = bool(goals) and all(g.get("state") == "settled" for g in goals)
        report.check(
            "S1",
            "the durable goal is settled and the session terminal is not a false completion",
            goal_settled and session.get("status") != "running" and session.get("outcome") != "failed",
            json.dumps({"goals": goals, "session_status": session.get("status"), "outcome": session.get("outcome")}, ensure_ascii=False, default=str),
        )

        # Measured timing evidence, not qualitative estimates.
        terminal_events = [
            e for e in events(env, sid) if e["type"] in ("turn_finished", "task_finished")
        ]
        sct_event_at = parse_ts(terminal_events[-1]["created_at"]) if terminal_events else None
        sct = round(sct_event_at - goal_started, 2) if sct_event_at else None
        bct_file_at = max(
            (repo / name).stat().st_mtime
            for name in expected
            if (repo / name).exists()
        ) if files_ok else None
        bct = round(bct_file_at - goal_started, 2) if bct_file_at else None
        watched_bct = round(watcher["time"] - goal_started, 2) if watcher["time"] else None
        closeout = round(sct - bct, 2) if sct is not None and bct is not None and sct >= bct else None
        report.check(
            "S1",
            "BCT / SCT / Closeout Overhead are measured (not estimated prose)",
            bct is not None and sct is not None and closeout is not None,
            f"bct={bct} (watcher={watched_bct}) sct={sct} closeout={closeout}",
        )
        report.metrics = getattr(report, "metrics", {})
        report.metrics["S1"] = {
            "goal_started_wall": goal_started,
            "commit_wall": commit_at,
            "first_target_request_start_estimate": first_target,
            "switch_latency_seconds": round(first_target - commit_at, 2) if first_target else None,
            "notice": notice,
            "notice_seconds": round(notice_at - commit_at, 2),
            "bct_seconds": bct,
            "bct_basis": "last required file write mtime, contents independently verified",
            "bct_watcher_seconds": watched_bct,
            "sct_seconds": sct,
            "sct_basis": "durable terminal event timestamp minus submission wall time",
            "closeout_overhead_seconds": closeout,
            "requests": [
                {
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "input_tokens": r.get("input_tokens"),
                    "output_tokens": r.get("output_tokens"),
                    "latency_ms": r.get("latency_ms"),
                    "ttft_ms": r.get("ttft_ms"),
                    "created_at": r.get("created_at"),
                }
                for r in rows
            ],
            "turns": [
                {"id": t.get("id"), "ordinal": t.get("ordinal"), "status": t.get("status")}
                for t in turn_rows(env, sid)
            ],
            "goals": [
                {
                    "id": g.get("id"),
                    "state": g.get("state"),
                    "windows_run": g.get("windows_run"),
                    "settled_at": g.get("settled_at"),
                }
                for g in goals
            ],
            "session_status": session.get("status"),
            "session_outcome": session.get("outcome"),
        }
    finally:
        stop_watch.set()
        if pt:
            pt.close()
        cleanup_env(env)


# ---------------------------------------------------------------------------
# S5: live switch racing Esc
# ---------------------------------------------------------------------------
def scenario_esc_race(report):
    env = real_env(default_model=FIRST)
    pt = None
    try:
        repo = Path(env.repo)
        pt = base.boot(report, env, 120, 46)
        sid = wait_until(lambda: pa_session_id(env), 20) or latest_session(env)
        report.check("S5", "the session exists", sid is not None, str(sid))
        if not sid:
            return
        pt.write(
            "请依次创建 race_01.txt、race_02.txt、race_03.txt、race_04.txt、race_05.txt、race_06.txt，"
            "每个文件单独写入一次，内容分别为 1、2、3、4、5、6；全部完成后只回复 done。不要并行，不要停下来问我。"
        )
        time.sleep(0.2)
        submit_wall = time.time()
        pt.key("\r")
        wait_until(
            lambda: latest_turn(env, sid)
            and latest_turn(env, sid).get("status") == "running"
            and (requests(env, sid) or events(env, sid, "tool_call_started")),
            90,
            0.1,
        )
        commit_at = switch_to(pt, SECOND)
        esc_at = time.time()
        pt.key("\x1b")
        live = screen(pt)
        report.dump("S5-switch-esc", pt)
        end, turn = wait_turn_terminal(env, sid, timeout=120)
        report.check("S5", "the raced turn settles to a terminal state", end is not None, str(turn))
        time.sleep(0.6)
        report.dump("S5-terminal", pt)

        session = session_row(env, sid) or {}
        report.check(
            "S5",
            "the committed model choice survives the race",
            session.get("model") == SECOND,
            str(session.get("model")),
        )
        report.check(
            "S5",
            "Esc stays a stop, never a false completion",
            turn is not None and turn.get("status") in ("interrupted", "cancelled", "failed"),
            str(turn and turn.get("status")),
        )
        # No duplicate requests after the terminal, and no duplicate tool side effect.
        rows_before = requests(env, sid)
        time.sleep(1.2)
        rows_after = requests(env, sid)
        report.check(
            "S5",
            "no further model request appears after the terminal",
            len(rows_after) == len(rows_before),
            f"{len(rows_before)} -> {len(rows_after)}",
        )
        target_rows = [r for r in rows_after if model_name(r) == SECOND]
        report.check(
            "S5",
            "the raced switch never duplicates the target request",
            len(target_rows) <= 1,
            str([(r.get("kind"), r.get("model"), r.get("created_at")) for r in rows_after]),
        )
        call_rows = events(env, sid, "tool_call_started")
        call_ids = []
        for event in call_rows:
            try:
                call_ids.append(
                    (json.loads(event["payload"]).get("payload") or {}).get("call_id")
                )
            except Exception:
                call_ids.append(None)
        report.check(
            "S5",
            "every executed tool call has one durable start record",
            len([c for c in call_ids if c]) == len(set(c for c in call_ids if c)),
            str(call_ids),
        )
        for index in range(1, 7):
            path = repo / f"race_{index:02d}.txt"
            if path.exists():
                report.check(
                    "S5",
                    f"race_{index:02d}.txt has a single expected content",
                    path.read_text().strip() == str(index),
                    repr(path.read_text()),
                )

        # The committed choice is the route for the NEXT turn.
        resumed = wait_until(
            lambda: "已取消" in screen(pt) or "已中断" in screen(pt) or "interrupted" in screen(pt).lower(),
            15,
            0.1,
        )
        pt.wait_stable(0.8, 15)
        next_prompt = "只回复 ok，不要调用工具。"
        pt.write(next_prompt)
        typed = wait_until(lambda: "只回复" in screen(pt), 10, 0.1)
        report.check(
            "S5",
            "the composer accepts a new submission after the race",
            bool(typed) and bool(resumed),
            screen(pt)[-600:],
        )
        pt.key("\r")
        turns_ready = wait_until(lambda: len(turn_rows(env, sid)) >= 2, 20, 0.1)
        report.check("S5", "the next submission opened a new turn", bool(turns_ready), str(len(turn_rows(env, sid))))
        end2, turn2 = wait_turn_terminal(env, sid, timeout=120)
        report.check("S5", "the next turn completes", end2 is not None, str(turn2))
        pt.wait_stable(0.8, 15)
        report.dump("S5-next-turn", pt)
        turns = turn_rows(env, sid)
        if len(turns) >= 2:
            second_turn_id = turns[-1]["id"]
            next_rows = [r for r in requests(env, sid) if r.get("turn_id") == second_turn_id]
            report.check(
                "S5",
                "the next turn uses the committed provider/model",
                bool(next_rows) and all(model_name(r) == SECOND for r in next_rows),
                str([model_name(r) for r in next_rows]),
            )
        else:
            report.check("S5", "the next turn exists", False, str(turns))
        report.metrics = getattr(report, "metrics", {})
        report.metrics["S5"] = {
            "submit_wall": submit_wall,
            "bct_seconds": None,
            "sct_seconds": round((parse_ts(turn.get("finished_at")) or 0) - submit_wall, 2)
            if turn and turn.get("finished_at")
            else None,
            "closeout_overhead_seconds": None,
            "timing_basis": "the task was cancelled by Esc; BCT is UNKNOWN and Closeout is not computed",
            "commit_wall": commit_at,
            "esc_wall": esc_at,
            "esc_after_commit_ms": round((esc_at - commit_at) * 1000, 1),
            "turn_status": turn.get("status") if turn else None,
            "requests": [
                {
                    "turn_id": r.get("turn_id"),
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "error_kind": r.get("error_kind"),
                    "created_at": r.get("created_at"),
                }
                for r in rows_after
            ],
            "tool_call_start_ids": call_ids,
            "session_model_after_race": session.get("model"),
        }
    finally:
        if pt:
            pt.close()
        cleanup_env(env)


# ---------------------------------------------------------------------------
# S4: switch in flight: disconnect/reconnect and Runtime restart
# ---------------------------------------------------------------------------
SLEEP_PROMPT = (
    "请严格按顺序执行，不要并行，也不要跳过或等待我确认："
    "1) 调用 shell_command 工具运行命令 `sleep 10` 并等待它执行结束；"
    "2) 创建 reconnect_01.txt，内容为 RECONNECT_OK；"
    "3) 读回 reconnect_01.txt；4) 最后只回复 done。"
)


def wait_sleep_running(env, sid, timeout=120):
    deadline = time.time() + timeout
    while time.time() < deadline:
        rows = query(
            env,
            "SELECT * FROM events WHERE session_id = ? AND type = 'tool_call_started' "
            "AND payload LIKE '%sleep%' ORDER BY sequence DESC LIMIT 1",
            (sid,),
        )
        turn = latest_turn(env, sid)
        if rows and turn and turn.get("status") == "running":
            time.sleep(0.5)
            return rows[0]
        time.sleep(0.1)
    return None


def scenario_disconnect_reconnect(report):
    env = real_env(short=True, default_model=FIRST)
    pt = None
    reopened = None
    try:
        pt = base.boot(report, env, 120, 46)
        sid = wait_until(lambda: pa_session_id(env), 20) or latest_session(env)
        daemon_before = wait_until(lambda: base.daemon_pids(env.repo), 20) or []
        report.check(
            "S4a",
            "the TUI attached to a detached Runtime",
            sid is not None and len(daemon_before) == 1,
            f"sid={sid} daemons={daemon_before}",
        )
        if not sid:
            return
        pt.write(SLEEP_PROMPT)
        time.sleep(0.2)
        pt.key("\r")
        sleep_event = wait_sleep_running(env, sid)
        report.check(
            "S4a",
            "a real foreground sleep tool call is running",
            sleep_event is not None,
            str(sleep_event and sleep_event["created_at"]),
        )
        commit_at = switch_to(pt, SECOND)
        notice, notice_at = wait_for_any(pt, ["将在下一次模型请求时切换", "已切换"], 60)
        session = session_row(env, sid) or {}
        turn = latest_turn(env, sid)
        report.dump("S4a-pending", pt)
        report.check(
            "S4a",
            "the switch is committed at the Runtime while the turn still runs",
            session.get("model") == SECOND and turn and turn.get("status") == "running",
            f"model={session.get('model')} turn={turn and turn.get('status')} notice={notice}",
        )
        # Disconnect the TUI client only; the detached Runtime keeps the turn.
        pt.close()
        pt = None
        time.sleep(1.0)
        report.check(
            "S4a",
            "the detached Runtime is alive after client disconnect",
            base.daemon_pids(env.repo) == daemon_before,
            f"{daemon_before} -> {base.daemon_pids(env.repo)}",
        )
        end, turn = wait_turn_terminal(env, sid, timeout=180)
        report.check("S4a", "the turn finishes in the detached Runtime", end is not None, str(turn))
        rows = requests(env, sid)
        target_rows = [r for r in rows if model_name(r) == SECOND]
        report.check(
            "S4a",
            "the pending switch was adopted after reconnect-free continuation",
            any(model_name(r) == FIRST for r in rows) and len(target_rows) >= 1 and len(turn_rows(env, sid)) == 1,
            str([model_name(r) for r in rows]),
        )
        file = Path(env.repo) / "reconnect_01.txt"
        report.check(
            "S4a",
            "the same turn produced its business file",
            file.exists() and "RECONNECT_OK" in file.read_text(),
            repr(file.read_text() if file.exists() else None),
        )
        reopened = base.boot(report, env, 120, 40, extra=["--session", sid])
        shown = wait_until(lambda: SECOND.split("/")[-1] in screen(reopened), 30, 0.2)
        report.check(
            "S4a",
            "the reconnected TUI shows the committed model",
            bool(shown),
            screen(reopened)[:800],
        )
        report.dump("S4a-reconnected", reopened)
        report.metrics = getattr(report, "metrics", {})
        report.metrics["S4a"] = {
            "commit_wall": commit_at,
            "notice": notice,
            "notice_seconds": round(notice_at - commit_at, 2),
            "daemon_before": daemon_before,
            "requests": [
                {
                    "turn_id": r.get("turn_id"),
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "input_tokens": r.get("input_tokens"),
                    "latency_ms": r.get("latency_ms"),
                    "created_at": r.get("created_at"),
                }
                for r in rows
            ],
            "turn_status": turn.get("status") if turn else None,
        }
    finally:
        if reopened:
            reopened.close()
        if pt:
            pt.close()
        cleanup_env(env)


def scenario_runtime_restart(report):
    env = real_env(short=True, default_model=FIRST)
    pt = None
    reopened = None
    try:
        pt = base.boot(report, env, 120, 46)
        sid = wait_until(lambda: pa_session_id(env), 20) or latest_session(env)
        daemon_before = wait_until(lambda: base.daemon_pids(env.repo), 20) or []
        report.check(
            "S4b",
            "the TUI attached to a detached Runtime",
            sid is not None and len(daemon_before) == 1,
            f"sid={sid} daemons={daemon_before}",
        )
        if not sid:
            return
        pt.write(SLEEP_PROMPT)
        time.sleep(0.2)
        pt.key("\r")
        sleep_event = wait_sleep_running(env, sid)
        report.check(
            "S4b",
            "a real foreground sleep tool call is running",
            sleep_event is not None,
            str(sleep_event and sleep_event["created_at"]),
        )
        commit_at = switch_to(pt, SECOND)
        notice, notice_at = wait_for_any(pt, ["将在下一次模型请求时切换", "已切换"], 60)
        session = session_row(env, sid) or {}
        turn_before = latest_turn(env, sid)
        report.dump("S4b-pending", pt)
        report.check(
            "S4b",
            "the switch is committed while the turn is running",
            session.get("model") == SECOND and turn_before and turn_before.get("status") == "running",
            f"model={session.get('model')} turn={turn_before and turn_before.get('status')} notice={notice}",
        )
        # Disconnect the client, then SIGKILL the Runtime mid-tool.
        pt.close()
        pt = None
        killed = []
        for pid in base.daemon_pids(env.repo):
            try:
                os.kill(pid, signal.SIGKILL)
                killed.append(pid)
            except ProcessLookupError:
                pass
        time.sleep(0.6)
        report.check(
            "S4b",
            "the old Runtime is dead",
            bool(killed) and not base.daemon_pids(env.repo),
            f"killed={killed} alive={base.daemon_pids(env.repo)}",
        )
        # Reopen the session: the supervisor starts a replacement Runtime.
        reopened = base.boot(report, env, 120, 40, extra=["--session", sid])
        new_pids = wait_until(lambda: base.daemon_pids(env.repo), 30) or []
        report.check(
            "S4b",
            "a replacement Runtime is alive with a new pid",
            bool(new_pids) and all(pid not in killed for pid in new_pids),
            f"old={killed} new={new_pids}",
        )
        # The persisted committed choice survives the restart; the old turn is
        # not falsely running or completed.
        session_after = wait_until(
            lambda: (lambda row: row if row and row.get("status") != "running" else None)(session_row(env, sid)),
            90,
            0.2,
        ) or session_row(env, sid)
        old_request_rows = requests(env, sid)
        turn_after = latest_turn(env, sid)
        # Any post-restart server-initiated records still share the old turn;
        # allow it to settle only to a non-completed interrupted/failed state.
        report.check(
            "S4b",
            "the committed choice is still the persisted session model after restart",
            (session_after or {}).get("model") == SECOND,
            str((session_after or {}).get("model")),
        )
        report.check(
            "S4b",
            "the interrupted turn is projected as a non-running non-completion",
            turn_after is not None and turn_after.get("status") in ("interrupted", "cancelled", "failed"),
            f"turn={turn_after and turn_after.get('status')} session={(session_after or {}).get('status')}",
        )
        report.check(
            "S4b",
            "the target model never received a request for the crashed old turn",
            all(not (model_name(r) == SECOND and r.get("turn_id") == (turn_before or {}).get("id")) for r in old_request_rows),
            str([(model_name(r), r.get("turn_id")) for r in old_request_rows]),
        )
        report.check(
            "S4b",
            "the crashed turn's side-effect file was not falsely completed",
            not (Path(env.repo) / "reconnect_01.txt").exists(),
            str(sorted(os.listdir(env.repo))),
        )
        # The next turn on the replacement Runtime uses the committed model.
        previous_ordinals = {t["ordinal"] for t in turn_rows(env, sid)}
        reopened.wait_stable(0.8, 15)
        reopened.write("只回复 recovered，不要调用工具。")
        time.sleep(0.2)
        reopened.key("\r")
        # The crash left an interrupted tool call with an unknown outcome: the
        # real recovery gate must be acknowledged before new work starts, and
        # the acknowledgement is a non-replay fact.
        gate = wait_until(lambda: "恢复确认" in screen(reopened), 10, 0.1)
        if gate:
            reopened.key("\x1b[B")
            time.sleep(0.25)
            reopened.key("\r")
            acked = wait_until(lambda: "恢复确认" not in screen(reopened), 20, 0.1)
            report.check(
                "S4b",
                "the crash recovery gate is acknowledged through the real UI",
                bool(acked),
                screen(reopened)[-700:],
            )
            report.dump("S4b-recovery-acked", reopened)
            # The refused submission is preserved as the composer draft; the
            # person submits it again after acknowledging.
            if "只回复 recovered" in screen(reopened):
                reopened.key("\r")
        report.check(
            "S4b",
            "an interrupted real call met the non-replay recovery gate",
            bool(gate),
            screen(reopened)[-700:],
        )
        new_turn = wait_until(
            lambda: next(
                (
                    t
                    for t in turn_rows(env, sid)
                    if t["ordinal"] not in previous_ordinals
                ),
                None,
            ),
            30,
            0.1,
        )
        report.check("S4b", "the next submission opened a new turn", new_turn is not None, str(new_turn))
        end2 = None
        turn2 = None
        if new_turn is not None:
            end2, turn2 = wait_turn_terminal(
                env, sid, ordinal=new_turn["ordinal"], timeout=120
            )
        report.check("S4b", "the next turn completes on the replacement Runtime", end2 is not None, str(turn2))
        turns = turn_rows(env, sid)
        new_turn_rows = (
            [r for r in requests(env, sid) if new_turn and r.get("turn_id") == new_turn["id"]]
        )
        session_new = session_row(env, sid) or {}
        report.check(
            "S4b",
            "the next turn executes the committed model after restart",
            bool(new_turn_rows) and all(model_name(r) == SECOND for r in new_turn_rows),
            str([(model_name(r), r.get("kind")) for r in new_turn_rows])
            + " pinned="
            + str(session_new.get("model_pinned")),
        )
        report.dump("S4b-recovered", reopened)
        report.metrics = getattr(report, "metrics", {})
        report.metrics["S4b"] = {
            "commit_wall": commit_at,
            "notice": notice,
            "notice_seconds": round(notice_at - commit_at, 2),
            "old_daemon_pids": killed,
            "new_daemon_pids": new_pids,
            "old_turn_status_after_restart": turn_after.get("status") if turn_after else None,
            "session_model_after_restart": (session_after or {}).get("model"),
            "session_model_pinned": (session_after or {}).get("model_pinned"),
            "recovery_gate_acknowledged": bool(gate),
            "turns": [
                {"id": t.get("id"), "ordinal": t.get("ordinal"), "status": t.get("status")}
                for t in turns
            ],
            "all_requests": [
                {
                    "turn_id": r.get("turn_id"),
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "created_at": r.get("created_at"),
                }
                for r in requests(env, sid)
            ],
            "new_turn_requests": [
                {
                    "provider": r["provider"],
                    "model": r["model"],
                    "kind": r["kind"],
                    "latency_ms": r.get("latency_ms"),
                }
                for r in new_turn_rows
            ],
        }
    finally:
        if reopened:
            reopened.close()
        if pt:
            pt.close()
        cleanup_env(env)


SCENARIOS = {
    "S6": scenario_smaller_window,
    "S2": scenario_plan_continuity,
    "S1": scenario_goal_metrics,
    "S5": scenario_esc_race,
    "S4a": scenario_disconnect_reconnect,
    "S4b": scenario_runtime_restart,
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--only", default="")
    args = parser.parse_args()
    selected = [name.strip() for name in args.only.split(",") if name.strip()] or list(SCENARIOS)
    report = base.Report("model-live-switching-closure")
    report.metrics = {}
    try:
        for name in selected:
            fn = SCENARIOS.get(name)
            if fn is None:
                report.block(name, "unknown scenario", name)
                continue
            print(f"\n=== {name} ===")
            fn(report)
    finally:
        path = report.save()
        metrics_path = os.path.join(EVIDENCE, "metrics-model-live-switching-closure.json")
        with open(metrics_path, "w") as fh:
            json.dump(
                {
                    "metrics": getattr(report, "metrics", {}),
                    "binary": base.BIN,
                    "models": {"first": FIRST, "second": SECOND, "small": SMALL},
                },
                fh,
                indent=2,
            )
        print(f"\nevidence: {path}")
        print(f"metrics: {metrics_path}")
        print(f"failures: {report.failures}  blocked: {report.blocked}")
    return 1 if report.failures else 0


if __name__ == "__main__":
    sys.exit(main())
