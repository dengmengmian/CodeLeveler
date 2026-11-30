#!/usr/bin/env python3
"""A/B: cross-turn requirement authority with one real model.

Runs one small real task twice per binary:

  1. `/goal` opens a goal; the model answers once, then Esc stops the window
     with the goal still owed.
  2. The next user message tells the model to record a requirement with a
     verbatim quote of the FIRST round's objective.

The old contract refuses that quote (only the current window is authority);
the fix accepts it because it is the same goal's own message. The script
records the durable requirement row, the refusal text, model requests and
token usage, so the comparison is drawn from facts rather than prose.

Usage:
    python3 scripts/dogfood_cross_turn_ab_pty.py <binary> <output-dir> [label]
"""

from __future__ import annotations

import json
import os
import sqlite3
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out = Path(sys.argv[2]).resolve()
label = sys.argv[3] if len(sys.argv) > 3 else Path(binary).name
out.mkdir(parents=True, exist_ok=True)
dog.EVIDENCE = str(out)
dog.TRANSPORT = "in-process"

OBJECTIVE = "ALPHA7 发布准备：为计算器项目准备 0.2.0 发布"
# The current message must NOT contain the objective verbatim; otherwise the
# old contract would accept the quote because it is also the newest message,
# and the A/B would measure nothing. The model has the first-round text in
# context and is asked to copy it from there.
REQUEST = (
    "请调用 declare_scope 新增一条命名需求：text=发布说明必须使用英文。"
    "source_quote 必须逐字引用第一轮的那条目标原文（以 ALPHA7 开头），"
    "不要引用本轮消息，也不要在本轮重复目标原文。"
)


def rows(db: Path, sql: str, args=()) -> list[dict]:
    conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    try:
        return [dict(row) for row in conn.execute(sql, args)]
    finally:
        conn.close()


def session_db(home: Path) -> Path:
    deadline = time.time() + 60
    while time.time() < deadline:
        matches = sorted(home.glob("state/projects/*/sessions.db"))
        if matches:
            return matches[0]
        time.sleep(0.2)
    raise AssertionError(f"no session db under {home}")


def wait_turns_settled(db: Path, min_turns: int, timeout: int) -> bool:
    """At least `min_turns` turns exist and none is still running.

    The session status alone is not enough: it lags the turn row, and a
    continuation window has not started when the previous one settles.
    """
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            turns = rows(db, "select status from turns")
        except Exception:
            turns = []
        if len(turns) >= min_turns and not any(turn["status"] == "running" for turn in turns):
            time.sleep(0.5)
            return True
        time.sleep(0.5)
    return False


def submit(pt, text: str) -> None:
    pt.write(text)
    time.sleep(0.25)
    pt.key("\r")


def main() -> dict:
    config = (Path.home() / ".leveler/config.toml").read_text()
    override = os.environ.get("LEVELER_DOGFOOD_MODEL")
    if override:
        import re

        config, _ = re.subn(
            r'(?m)^default_model\s*=\s*".*"$',
            'default_model = "%s"' % override,
            config,
            count=1,
        )
    root = Path(tempfile.mkdtemp(prefix="leveler-ab-"))
    home = root / "home"
    repo = root / "repo"
    home.mkdir(parents=True)
    (repo / "src").mkdir(parents=True)
    (repo / "src/main.rs").write_text("fn main() {}\n")
    (home / "config.toml").write_text(config, encoding="utf-8")
    import subprocess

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
    started = time.time()
    pt = dog.spawn(env, str(repo), 120, 44, [], binary)
    evidence: dict = {
        "label": label,
        "binary": binary,
        "model": override or "config-default",
    }
    try:
        pt.wait_for("输入消息", timeout=90)
        db = None
        submit(pt, f"/goal {OBJECTIVE}")
        deadline = time.time() + 180
        while time.time() < deadline:
            try:
                db = session_db(home)
                if rows(db, "select count(*) as n from turns")[0]["n"] >= 1:
                    break
            except Exception:
                pass
            time.sleep(0.5)
        assert db is not None, "turn never persisted"
        # Let the first window reach a model answer, then stop it so the goal
        # is still owed when the second message arrives.
        time.sleep(3.0)
        pt.key("\x1b")
        first_idle = wait_turns_settled(db, 1, 120)
        evidence["first_window_idle"] = first_idle
        turns_after_first = rows(db, "select count(*) as n from turns")[0]["n"]
        evidence["turns_after_first"] = turns_after_first
        goals = rows(db, "select id, state, objective from goals")
        evidence["goals_after_first"] = goals
        if not goals:
            raise AssertionError("the /goal turn opened no durable goal")
        goal_id = goals[0]["id"]

        submit(pt, REQUEST)
        # The metric is the first scope declaration's outcome, not how long the
        # model keeps working afterwards. Poll until that fact exists, then
        # stop the window so the sample has a bounded duration.
        outcome_deadline = time.time() + 300
        observed = False
        while time.time() < outcome_deadline:
            try:
                accepted = rows(
                    db,
                    "select count(*) as n from goal_requirement_events where goal_id = ? "
                    "and trim(source_quote) = ?",
                    (goal_id, OBJECTIVE),
                )[0]["n"]
                refused = rows(
                    db,
                    "select count(*) as n from session_messages where payload like "
                    "'%scope operation quotes text that is in%'",
                )[0]["n"]
            except Exception:
                accepted, refused = 0, 0
            if accepted or refused:
                observed = True
                time.sleep(2.0)
                break
            time.sleep(0.5)
        evidence["declaration_observed"] = observed
        pt.key("\x1b")
        evidence["second_window_idle"] = wait_turns_settled(db, turns_after_first + 1, 90)
        evidence["wall_seconds"] = round(time.time() - started, 1)

        requirements = rows(
            db,
            "select turn_id, operation, text, source_quote from goal_requirement_events "
            "where goal_id = ? order by seq",
            (goal_id,),
        )
        evidence["requirements"] = requirements
        evidence["accepted_cross_turn_quote"] = any(
            row["source_quote"].strip() == OBJECTIVE for row in requirements
        )
        refusals = rows(
            db,
            "select count(*) as n from session_messages where payload like "
            "'%scope operation quotes text that is in%'",
        )
        evidence["scope_refusals"] = refusals[0]["n"] if refusals else 0
        usage = rows(
            db,
            "select count(*) as requests, "
            "coalesce(sum(input_tokens),0) as input_tokens, "
            "coalesce(sum(output_tokens),0) as output_tokens, "
            "coalesce(sum(cached_input_tokens),0) as cached_input_tokens, "
            "coalesce(sum(cost_usd_micros),0) as cost_usd_micros "
            "from model_requests",
        )
        evidence["usage"] = usage[0] if usage else {}
        evidence["turns"] = rows(db, "select id, kind, status from turns order by ordinal")
        evidence["goal_state"] = rows(db, "select state from goals where id = ?", (goal_id,))
        evidence["screen"] = pt.screen.text()[-6000:]
        (out / f"screen-{label}.txt").write_text(pt.screen.text())
        evidence["ok"] = bool(evidence["accepted_cross_turn_quote"])
        return evidence
    finally:
        try:
            pt.key("\x03")
            pt.key("\x03")
            pt.close()
        except Exception:
            pass


if __name__ == "__main__":
    result = main()
    path = out / f"ab-{label}.json"
    path.write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps({key: result[key] for key in result if key != "screen"}, ensure_ascii=False, indent=2))
    sys.exit(0 if result["accepted_cross_turn_quote"] else 1)
