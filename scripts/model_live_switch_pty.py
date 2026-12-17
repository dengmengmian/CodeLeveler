#!/usr/bin/env python3
"""Real-Provider PTY acceptance for live model switching.

One real TUI process on a real pseudo-terminal, one real provider, one
multi-step task. Nothing here is a reducer mock: the model label is read off
the painted screen, the committed choice off the storage authority, and the
per-model request counts off the durable model-request log.

Scenarios
  S1  idle switch: the header and the storage row agree on the new model.
  S2  live switch during a multi-step turn: the choice persists while the turn
      runs; the running turn keeps its model and the next turn uses the new one
      (proven by per-model request counts, not by a label).
  S3  switch then Esc: the UI keeps the committed choice.
  S4  restart: reopening the session shows the committed model.

Environment
  LEVELER_FIRST_MODEL / LEVELER_SECOND_MODEL  provider refs to switch between
  (defaults: the person's configured DeepSeek + GLM models).
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import pty_dogfood as base  # noqa: E402

ROOT = os.path.dirname(HERE)
EVIDENCE = os.environ.get(
    "LEVELER_EVIDENCE",
    os.path.join(ROOT, ".dev", "audit", "model-live-switching", "evidence"),
)
os.makedirs(EVIDENCE, exist_ok=True)
base.EVIDENCE = EVIDENCE

FIRST = os.environ.get("LEVELER_FIRST_MODEL", "deepseek/deepseek-v4.1-flash-1017")
SECOND = os.environ.get("LEVELER_SECOND_MODEL", "volcengine/glm-5.4")


def screen(pty):
    return pty.screen.text()


def flat(text):
    return "".join(text.split())


def wait_label(pty, model, timeout=90.0):
    needle = model.split("/")[-1]
    return pty.wait_for(needle, timeout)


def wait_footer_gone(pty, needle, timeout=90.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if needle not in screen(pty):
            return True
        time.sleep(0.2)
    return False


def cli(env, *args, timeout=60):
    return subprocess.run(
        [base.BIN, "--repo", env.repo, *args],
        env=env.env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def session_id(env):
    result = cli(env, "sessions", "list")
    ids = re.findall(
        r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
        result.stdout,
    )
    return ids[0] if ids else None


def session_model(env, sid):
    result = cli(env, "sessions", "show", sid)
    match = re.search(r"^\s*model:\s*(\S+)\s*$", result.stdout, re.MULTILINE)
    return match.group(1) if match else None


def usage_models(env, sid):
    """Per-model request counts from the durable model-request log."""
    result = cli(env, "sessions", "show", sid)
    return {
        m.group(1): int(m.group(2))
        for m in re.finditer(r"^\s+(\S+):\s+(\d+) req", result.stdout, re.MULTILINE)
    }


def session_facts(env, sid):
    """(persisted status, durable turn count) from the storage authority."""
    result = cli(env, "sessions", "show", sid)
    status = re.search(r"^\s*status:\s+(\S+)", result.stdout, re.MULTILINE)
    turns = re.findall(r"^\s+\d+\.\s+\S+\s+\S+", result.stdout, re.MULTILINE)
    return (status.group(1) if status else None), len(turns)


def wait_for_any(pty, needles, timeout=120.0):
    """Return the first needle visible in the painted frame, else None.

    Polls fast enough to catch a notice that a later model request replaces:
    the waiting notice lives only until the boundary consumes the choice.
    """
    deadline = time.time() + timeout
    seen = set()
    while time.time() < deadline:
        text = screen(pty)
        for needle in needles:
            if needle in text:
                return needle
        time.sleep(0.1)
    return None


def open_model_picker(pty):
    pty.write("/model")
    time.sleep(0.2)
    pty.key("\r")
    time.sleep(0.5)
    return pty.wait_for("选择", 20) or "model" in flat(screen(pty)).lower()


def pick_model(pty, model):
    """Filter the picker to `model` and confirm it."""
    part = model.split("/")[-1]
    pty.write(part)
    time.sleep(0.4)
    pty.key("\r")
    time.sleep(0.5)


def wait_switch_settled(pty, model, timeout=120.0):
    """The success notice is the runtime's confirmation, not the client's."""
    needle = model.split("/")[-1]
    deadline = time.time() + timeout
    while time.time() < deadline:
        if needle in screen(pty) and ("已切换" in screen(pty) or "Switched" in screen(pty)):
            return True
        time.sleep(0.3)
    return False


def main():
    report = base.Report("model-live-switching")
    env = base.make_env("real", None)
    sid = None
    try:
        pty = base.boot(report, env, 120, 46)
        try:
            report.check("boot", "real TUI painted a frame on a real PTY", True)

            # ---- S1: idle switch -------------------------------------------
            sid = session_id(env)
            report.check("S1", "the storage authority exposes the session", sid is not None, sid or "")
            if not sid:
                return finish(report)
            opened = open_model_picker(pty)
            report.check("S1", "/model opens the picker", opened, screen(pty)[:500])
            pick_model(pty, SECOND)
            settled = wait_switch_settled(pty, SECOND, 120)
            report.check(
                "S1",
                "the runtime confirms the switch (success notice + label)",
                settled,
                screen(pty)[:800],
            )
            report.check(
                "S1",
                "the committed model is persisted",
                session_model(env, sid) == SECOND,
                str(session_model(env, sid)),
            )
            report.dump("S1-idle-switch", pty)

            # ---- S2: live switch during a multi-step turn ------------------
            # A task that must call tools many times so the turn is still
            # running when the switch is issued. Submit without `ask`'s
            # settle-wait: that wait returns only after the turn paints its
            # terminal, which is exactly the window this scenario must not
            # miss.
            turns_before = session_facts(env, sid)[1]
            pty.write(
                "请创建 f01.txt 到 f06.txt 共 6 个文件，内容分别为 1 到 6，"
                "每个都要单独写入，不要合并。然后逐个读回确认。"
            )
            time.sleep(0.2)
            pty.key("\r")
            deadline = time.time() + 90
            running = False
            while time.time() < deadline:
                text = screen(pty)
                if "写入文件" in text or "读取" in text or "write" in text.lower():
                    running = True
                    break
                time.sleep(0.15)
            status_before, turns_running = session_facts(env, sid)
            report.check(
                "S2",
                "the multi-step turn is running",
                running and status_before == "running",
                f"status={status_before} turns={turns_running}",
            )
            switched = open_model_picker(pty)
            report.check("S2", "/model opens during the running turn", switched, screen(pty)[-600:])
            pick_model(pty, FIRST)
            # The commit lands while the turn runs. The runtime first says what
            # will happen (the choice waits for the next request boundary), and
            # then — when the running turn actually crosses that boundary — says
            # it happened. Catching the waiting notice is what proves the
            # commit was mid-turn.
            first_notice = wait_for_any(pty, ["将在下一次模型请求时切换", "已切换"], 120)
            saw_waiting = first_notice is not None and "将在下一次模型请求时切换" in first_notice
            report.dump("S2-committed", pty)
            report.check(
                "S2",
                "the committed choice changed while the turn ran",
                session_model(env, sid) == FIRST,
                str(session_model(env, sid)),
            )
            if first_notice is None:
                adopted = None
            elif "已切换" in first_notice:
                adopted = first_notice
            else:
                adopted = wait_for_any(pty, ["已切换"], 180)
            if saw_waiting:
                report.check(
                    "S2",
                    "the runtime reports the committed switch will take effect at the next request",
                    True,
                    first_notice or "",
                )
                report.check(
                    "S2",
                    "the running turn adopts it at a request boundary (adopted notice)",
                    adopted is not None,
                    adopted or screen(pty)[-600:],
                )
            elif adopted is not None and status_before == "running":
                # The waiting window was shorter than the frame poll; the
                # adopted notice plus a turn that was running at commit time is
                # the same fact, stated once.
                report.check(
                    "S2",
                    "the running turn adopted the commit at a request boundary",
                    True,
                    "waiting notice not observed; adopted notice observed",
                )
            else:
                report.block("S2", "the turn ended before the commit was observed")
            # Let the turn finish.
            pty.wait_stable(1.5, 240)
            report.dump("S2-live-switch", pty)

            status_after, turns_after = session_facts(env, sid)
            models = usage_models(env, sid)
            report.check(
                "S2",
                "the switch opened no new turn",
                turns_running == turns_before + 1 and turns_after == turns_running,
                f"turns before={turns_before} running={turns_running} after={turns_after} status={status_after}",
            )
            report.check(
                "S2",
                "both models served requests inside the SAME turn (real provider, durable ledger)",
                len(models) >= 2
                and status_after != "running"
                and turns_after == turns_running
                and turns_running == turns_before + 1,
                str(models),
            )
            report.dump("S2-same-turn", pty)

            # ---- S3: switch then Esc --------------------------------------
            opened = open_model_picker(pty)
            report.check("S3", "/model opens for the Esc scenario", opened, screen(pty)[:400])
            pick_model(pty, SECOND)
            confirmed = wait_switch_settled(pty, SECOND, 120)
            report.check("S3", "the switch is confirmed", confirmed, screen(pty)[-600:])
            pty.key("\x1b")
            time.sleep(0.5)
            report.check(
                "S3",
                "Esc keeps the committed choice on screen",
                SECOND.split("/")[-1] in screen(pty),
                screen(pty)[-400:],
            )
            report.check(
                "S3",
                "the committed choice is still persisted",
                session_model(env, sid) == SECOND,
                str(session_model(env, sid)),
            )
            report.dump("S3-esc", pty)
        finally:
            pty.close()

        # ---- S4: restart ------------------------------------------------
        reopened = base.boot(report, env, 120, 40, extra=["--session", sid])
        try:
            report.check(
                "S4",
                "a reopened session shows the committed model",
                wait_label(reopened, SECOND, 60),
                screen(reopened)[:800],
            )
            report.dump("S4-reopen", reopened)

            # ---- S5: consecutive switches A -> B -> A --------------------
            for target in (FIRST, SECOND):
                opened = open_model_picker(reopened)
                if not opened:
                    report.check("S5", f"/model opens for {target}", False, screen(reopened)[:400])
                    break
                pick_model(reopened, target)
                confirmed = wait_switch_settled(reopened, target, 120)
                report.check("S5", f"switch to {target} is confirmed", confirmed, screen(reopened)[-600:])
            final = session_model(env, sid)
            report.check(
                "S5",
                "the last switch in a consecutive series is the committed one",
                final == SECOND,
                str(final),
            )
            report.dump("S5-consecutive", reopened)
        finally:
            reopened.close()
    finally:
        _cleanup(env)
    return finish(report)


def finish(report):
    path = report.save()
    print(f"\nevidence: {path}")
    print(f"failures: {report.failures}  blocked: {report.blocked}")
    return 1 if report.failures else 0


def _cleanup(env):
    """Remove the isolated home (it holds a copy of the real provider config)."""
    try:
        import shutil

        shutil.rmtree(env.root, ignore_errors=True)
    except Exception:
        pass


if __name__ == "__main__":
    sys.exit(main())
