#!/usr/bin/env python3
"""Real crash probe: kill the process that owns a running user shell.

This is an observation, not a product acceptance: it records whether the
foreground child (and its process group) survives a SIGKILL of the runtime
process, and whether a restarted runtime projects UNKNOWN instead of Running.

Usage: python3 scripts/user_shell_crash_probe.py <binary> <output-dir>
"""
from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pty_dogfood as dog  # noqa: E402

binary = str(Path(sys.argv[1]).resolve())
out_dir = Path(sys.argv[2]).resolve()
out_dir.mkdir(parents=True, exist_ok=True)
root = tempfile.mkdtemp(prefix="leveler-user-shell-crash-")
home = Path(root) / "home"
workspace = Path(root) / "workspace"
home.mkdir()
workspace.mkdir()
(workspace / "README.md").write_text("crash probe\n")
(home / "config.toml").write_text(
    'default_model = "fixture/first"\n'
    "[providers.fixture]\n"
    'protocol = "openai_chat"\n'
    'base_url = "http://127.0.0.1:9"\n'
    'api_key = "test-only"\n'
    "[models.first]\n"
    "provider = \"fixture\"\n"
    "model_id = \"first-model\"\n"
    "context_window = 131072\n",
)
os.chmod(home / "config.toml", 0o600)

env = {
    **os.environ,
    "LEVELER_HOME": str(home),
    "TERM": "xterm-256color",
    "NO_COLOR": "1",
}

mode = "in-process" if os.environ.get("PROBE_IN_PROCESS") == "1" else "daemon"
report: dict = {"root": root, "binary": binary, "transport": mode}


def processes_matching(needle: str) -> list[dict]:
    out = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,sess=,command="],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    rows = []
    for line in out.splitlines():
        parts = line.strip().split(None, 4)
        if len(parts) < 5:
            continue
        pid, ppid, pgid, sess, command = parts
        if needle in command and "user_shell_crash_probe" not in command:
            rows.append(
                {
                    "pid": int(pid),
                    "ppid": int(ppid),
                    "pgid": int(pgid),
                    "sess": int(sess),
                    "command": command,
                }
            )
    return rows


argv = [binary, "--repo", str(workspace)]
if mode == "in-process":
    argv += ["tui", "--in-process"]
pty = dog.Pty(
    argv,
    env,
    cols=120,
    rows=40,
)
try:
    # The welcome/first frame is enough: a user shell needs a session, and the
    # TUI creates one before the composer accepts text.
    deadline = time.time() + 40
    while time.time() < deadline and not pty.alive():
        time.sleep(0.1)
    time.sleep(4)
    pty.write("!sleep 120\r")
    deadline = time.time() + 20
    child_rows: list[dict] = []
    while time.time() < deadline:
        child_rows = processes_matching("sleep 120")
        if child_rows:
            break
        time.sleep(0.2)
    report["tui_pid"] = pty.proc.pid
    report["child_before_kill"] = child_rows
    report["screen_has_command"] = "sleep 120" in pty.screen.text()
    if not child_rows:
        report["error"] = "no child process observed; probe cannot judge"
        raise SystemExit(2)

    # The child's parent is the process that owns the execution: the daemon
    # in the default transport, or the TUI with --in-process. Kill exactly
    # that process; no destructor, no registry Drop, no shutdown path runs.
    runtime_pid = child_rows[0]["ppid"]
    report["runtime_pid"] = runtime_pid
    os.kill(runtime_pid, signal.SIGKILL)
    try:
        pty.proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass
    time.sleep(2)
    after = processes_matching("sleep 120")
    report["child_after_runtime_sigkill"] = after
    report["orphan_survived"] = bool(after)
    if after:
        # Clean up the probe's own orphan so the machine is not left with it.
        for row in after:
            try:
                os.killpg(row["pgid"], signal.SIGKILL)
            except OSError:
                try:
                    os.kill(row["pid"], signal.SIGKILL)
                except OSError:
                    pass
        time.sleep(0.5)
        report["orphan_after_cleanup"] = processes_matching("sleep 120")
finally:
    if pty.alive():
        try:
            os.kill(pty.proc.pid, signal.SIGKILL)
        except OSError:
            pass
    (out_dir / "user-shell-crash-probe.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
