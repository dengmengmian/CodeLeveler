#!/usr/bin/env python3
"""Real-model TUI acceptance for a scheduled email.

The model, the TUI, the runtime, the schedule store and the mail preflight are
real. The user turn is an ordinary chat message; nothing here builds a schedule
request from the prompt. The TUI page then selects the sender and authorizes
the exact frozen message through its own key map.

Default mode uses an isolated LEVELER_HOME (no OS dispatch). `--real-home`
uses the real ~/.leveler store; the OS dispatch then sends at the due time.
That mode is only run under an explicit operator authorization naming the
sender, recipient, subject, body and count.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pty_dogfood import Pty, Report  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("LEVELER_BIN") or os.path.join(ROOT, "target", "release", "leveler")
EVIDENCE = os.path.join(ROOT, "target", "schedule-email-tui")


def argument(name: str, fallback: str) -> str:
    if name in sys.argv:
        return sys.argv[sys.argv.index(name) + 1]
    return fallback


def flag(name: str) -> bool:
    return name in sys.argv


REAL_HOME = flag("--real-home")
DUE_MINUTES = int(argument("--due-minutes", "30"))
NAME = argument("--name", "DF-EMAIL-TUI-" + str(int(time.time())))
CLEANUP = flag("--cleanup")
WAIT_RUN = flag("--wait-run")
FROM = argument("--from", "my@dengmengmian.com")
TO = argument("--to", "my@dengmengmian.com")
SUBJECT = argument("--subject", "CodeLeveler 自动化验收 2026-11-29")
BODY = argument("--body", "你好")


def env_for(root: str) -> dict[str, str]:
    env = dict(os.environ)
    env.pop("LEVELER_CONFIG_DIR", None)
    env.update({"TERM": "xterm-256color", "COLORTERM": "truecolor", "LEVELER_LOG": "warn"})
    if REAL_HOME:
        env.pop("LEVELER_HOME", None)
    else:
        home = os.path.join(root, "home")
        os.makedirs(home)
        source = os.path.expanduser("~/.leveler/config.toml")
        if not os.path.exists(source):
            raise SystemExit("real provider config missing: %s" % source)
        with open(source) as fh:
            text = fh.read()
        if not any(line.startswith("lang") for line in text.splitlines()):
            text = 'lang = "zh"\n' + text
        target = os.path.join(home, "config.toml")
        with open(target, "w") as fh:
            fh.write(text)
        os.chmod(target, 0o600)
        env["LEVELER_HOME"] = home
    return env


def cli(env: dict[str, str], args: list[str]) -> list | dict:
    result = subprocess.run([BIN, *args], env=env, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError("`%s` failed: %s" % (" ".join(args), result.stderr[-800:]))
    return json.loads(result.stdout)


def definitions(env: dict[str, str]) -> list[dict]:
    return cli(env, ["schedule", "list", "--json"])


def runs(env: dict[str, str], definition: str) -> list[dict]:
    return cli(env, ["schedule", "runs", "--definition", definition, "--limit", "20", "--json"])


def type_text(pty: Pty, text: str):
    for chunk in (text[i : i + 24] for i in range(0, len(text), 24)):
        pty.write(chunk)
        time.sleep(0.05)


def submit(pty: Pty):
    pty.key("\r")
    time.sleep(0.15)


def flat(pty: Pty) -> str:
    return "".join(pty.screen.text().split())


def wait_flat(pty: Pty, needles: list[str], timeout: float) -> str | None:
    end = time.time() + timeout
    while time.time() < end:
        text = flat(pty)
        for needle in needles:
            if needle in text:
                return needle
        if not pty.alive():
            return None
        time.sleep(0.1)
    return None


def wait_definition(env: dict[str, str], timeout: float) -> dict | None:
    end = time.time() + timeout
    last = None
    while time.time() < end:
        try:
            rows = definitions(env)
        except Exception:
            rows = []
        last = next((row for row in rows if row.get("name") == NAME), None)
        if last:
            return last
        time.sleep(1.0)
    return last


def local_stamp(minutes: int) -> tuple[str, str]:
    import datetime

    due = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=minutes)
    local = due.astimezone(datetime.timezone(datetime.timedelta(hours=8)))
    return local.strftime("%Y-%m-%d %H:%M"), due.strftime("%Y-%m-%dT%H:%M:%SZ")


def main() -> int:
    os.makedirs(EVIDENCE, exist_ok=True)
    if not os.path.exists(BIN):
        print("missing %s — build it first" % BIN)
        return 2
    report = Report("schedule-email-tui")
    notes = {}
    root = tempfile.mkdtemp(prefix="lv-email-tui-", dir="/tmp")
    repo = os.path.join(root, "repo")
    os.makedirs(os.path.join(repo, ".leveler"))
    with open(os.path.join(repo, ".leveler", "config.yaml"), "w") as fh:
        fh.write("{}\n")
    subprocess.run(["git", "init", "-q"], cwd=repo, check=False)
    subprocess.run(
        ["git", "-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "seed"],
        cwd=repo,
        check=False,
    )
    env = env_for(root)
    due_local, due_utc = local_stamp(DUE_MINUTES)
    notes.update(due_local=due_local, due_utc=due_utc, task_name=NAME, real_home=REAL_HOME, leveler_binary=BIN)

    pty = Pty([BIN, "--repo", repo, "tui", "--in-process", "--auto-approve", "--permission", "full-access"], env, 130, 46)
    created_id = None
    try:
        report.check("boot", "the real TUI paints a frame", pty.wait_for("CodeLeveler", 60))
        type_text(
            pty,
            "请使用 schedule_manage 工具直接创建一个定时邮件任务，不要只给步骤，不要调用 shell。"
            "名称：%s。执行一次：本地时间 %s（Asia/Shanghai），对应 UTC %s。"
            "收件人：%s。发件账号先留空，我会在自动化页面选择。主题：%s。正文严格为：%s（不要添加标点或其它字符）。"
            "不要授权无人值守，不要立即运行，不要启用系统唤醒。创建后请报告名称、UTC 触发时间和是否需要选择发件账号。"
            % (NAME, due_local, due_utc, TO, SUBJECT, BODY),
        )
        submit(pty)
        report.check("tool", "the model reaches the schedule_manage tool", wait_flat(pty, ["schedule_manage"], 180) is not None, pty.screen.text()[-1200:])
        created = wait_definition(env, 180)
        report.check("create", "the runtime stored the typed email", created is not None, json.dumps(created, ensure_ascii=False))
        if created:
            created_id = created["id"]
        if not created:
            raise AssertionError("no definition created")
        report.check("create", "the action is the frozen email", created.get("action", {}).get("kind") == "email", json.dumps(created, ensure_ascii=False))
        report.check("create", "creation did not grant unattended execution", created.get("unattended_grant") is None)
        report.check("create", "the trigger is the requested once instant", created.get("trigger") == {"kind": "once", "at": due_utc}, json.dumps(created.get("trigger")))
        report.check("turn", "the model turn settles before the page opens", pty.wait_for("回答结束", 120), pty.screen.text()[-800:])
        report.dump("created", pty)

        pty.write("/schedules")
        submit(pty)
        report.check("page", "/schedules opens the scheduled-task page", wait_flat(pty, ["日程"], 30) is not None)
        report.check("page", "the new definition is visible", wait_flat(pty, [NAME], 30) is not None, pty.screen.text()[-1200:])
        report.dump("list", pty)

        order = [row.get("id") for row in definitions(env)]
        index = order.index(created["id"])
        for _ in range(index):
            pty.key("\x1b[B")
            time.sleep(0.2)
        pty.key("\r")
        report.check("detail", "Enter opens the created task", wait_flat(pty, [NAME, "运行历史"], 30) is not None, pty.screen.text()[-1200:])
        report.check("detail", "the detail asks for a sender", wait_flat(pty, ["未选择发件账号", "需要选择账号"], 10) is not None, pty.screen.text()[-800:])
        report.dump("detail", pty)

        pty.key("a")
        # The recipient appears in the detail before the overlay opens; wait
        # for the picker's own footer so the keys below cannot race it.
        picker = wait_flat(pty, ["Enter确认"], 30)
        report.check("sender", "a opens the sender picker", picker is not None, pty.screen.text()[-1200:])
        report.check("sender", "the picker names the requested sender", wait_flat(pty, [FROM], 10) is not None, pty.screen.text()[-1200:])
        report.dump("accounts", pty)
        # The picker lists accounts in preflight order and puts cancel last;
        # focus starts on cancel, so move up to the requested account.
        preflight = cli(env, ["schedule", "email-preflight", "--to", TO, "--subject", SUBJECT, "--body", BODY, "--json"])
        accounts_order = preflight.get("accounts", [])
        notes["preflight"] = preflight
        report.check("sender", "the preflight lists the requested sender", FROM in accounts_order, json.dumps(accounts_order))
        steps = len(accounts_order) - accounts_order.index(FROM) if FROM in accounts_order else 1
        for _ in range(steps):
            pty.key("\x1b[A")
            time.sleep(0.15)
        pty.key("\r")
        report.check("sender", "the exact message is authorized", wait_flat(pty, ["已授权无人值守"], 30) is not None, pty.screen.text()[-1000:])
        report.dump("authorized", pty)

        authorized = next(row for row in definitions(env) if row["id"] == created["id"])
        report.check("sender", "the store persisted the sender and the grant", authorized.get("action", {}).get("from") == FROM and authorized.get("unattended_grant") is not None, json.dumps(authorized, ensure_ascii=False))
        notes.update(task_id=created["id"], trigger=authorized.get("trigger"), grant=authorized.get("unattended_grant"))

        pty.close()
        report.check("exit", "the TUI process is gone before the due time", not pty.alive())

        if WAIT_RUN:
            deadline = time.time() + DUE_MINUTES * 60 + 6 * 60
            settled = None
            while time.time() < deadline:
                history = runs(env, created["id"])
                settled = history[0] if history else None
                if settled and settled.get("state") in ("succeeded", "submitted", "failed", "unknown", "blocked", "cancelled"):
                    break
                time.sleep(5)
            notes["run"] = settled
            report.check("run", "the due-time run settled", settled is not None, json.dumps(settled, ensure_ascii=False))
            report.check("run", "the provider accepted the send", settled is not None and settled.get("state") in ("submitted", "succeeded"), json.dumps(settled, ensure_ascii=False))

        if CLEANUP:
            subprocess.run([BIN, "schedule", "remove", created["id"]], env=env, check=False, capture_output=True, text=True)
            report.check("cleanup", "removal leaves no definition", all(row["id"] != created["id"] for row in definitions(env)))
    except Exception as exc:
        report.check("scenario", "completed", False, repr(exc))
        import traceback

        traceback.print_exc()
        report.dump("failure", pty)
    finally:
        pty.close()
        # An isolated dry run must never leave a granted email behind: a
        # runtime that outlives the terminal can still dispatch it.
        if not REAL_HOME and created_id:
            subprocess.run([BIN, "schedule", "remove", created_id], env=env, check=False, capture_output=True, text=True)
    with open(os.path.join(EVIDENCE, "evidence.json"), "w") as fh:
        json.dump(notes, fh, indent=2, ensure_ascii=False)
    path = report.save()
    print("\nassertions: %d, failures: %d, blocked: %d" % (len(report.results), report.failures, report.blocked))
    print("evidence: %s" % path)
    return 1 if report.failures else 0


if __name__ == "__main__":
    sys.exit(main())
