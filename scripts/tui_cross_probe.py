#!/usr/bin/env python3
"""One-shot real TUI PTY probe used by cross-client journey tests.

Modes:
  view    - open /memory, filter by token, verify the row is visible.
  correct - open /memory, filter by token, correct old fact line to new.
Prints one JSON result line. Runs against the caller's isolated env.
"""
from __future__ import annotations

import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pty_dogfood as dog  # noqa: E402


def main() -> int:
    binary = os.environ["LEVELER_BINARY"]
    workspace = os.environ["LEVELER_TUI_WORKSPACE"]
    mode = os.environ["LEVELER_TUI_PROBE_MODE"]
    token = os.environ["LEVELER_TUI_PROBE_TOKEN"]
    env = dict(os.environ)
    env.setdefault("TERM", "xterm-256color")
    env.setdefault("COLORTERM", "truecolor")
    env.setdefault("LANG", "en_US.UTF-8")
    argv = [binary, "--repo", workspace, "tui", "--auto-approve", "--in-process", "--permission", "full-access"]
    pty = dog.Pty(argv, env, 120, 36)
    try:
        if not (pty.wait_for("leveler", timeout=60) or pty.wait_stable(1.0, 60)):
            raise RuntimeError("TUI never painted")
        pty.write("/memory")
        time.sleep(0.2)
        pty.key("\r")
        if not pty.wait_for("scope=all", timeout=30):
            raise RuntimeError(f"memory tab did not load:\n{pty.screen.text()}")
        pty.wait_stable(0.6, 10)
        pty.key("/")
        time.sleep(0.2)
        pty.write(token)
        time.sleep(0.3)
        pty.key("\r")
        pty.wait_stable(0.6, 10)
        if mode == "view":
            seen = pty.screen.text()
            ok = token in seen
            print(json.dumps({"ok": ok, "screen": seen[-600:]}))
            return 0 if ok else 1
        if mode == "correct":
            old = os.environ["LEVELER_TUI_PROBE_OLD"]
            new = os.environ["LEVELER_TUI_PROBE_NEW"]
            pty.key("t")
            if not pty.wait_for("status=active", timeout=10):
                raise RuntimeError(f"status=active filter did not apply:\n{pty.screen.text()}")
            pty.wait_stable(0.6, 8)
            if not pty.wait_for(token, timeout=10):
                raise RuntimeError(f"filtered note not visible before correction:\n{pty.screen.text()}")
            pty.key("c")
            if not pty.wait_for("Old fact line to replace", timeout=10):
                raise RuntimeError(f"correction prompt did not open:\n{pty.screen.text()}")
            pty.write(old)
            time.sleep(0.2)
            pty.key("\r")
            if not pty.wait_for("New fact line", timeout=10):
                raise RuntimeError(f"second correction prompt missing:\n{pty.screen.text()}")
            pty.write(new)
            time.sleep(0.2)
            pty.key("\r")
            if not (pty.wait_for("Corrected fact in", timeout=25) or pty.wait_for("correct_fact", timeout=1)):
                raise RuntimeError(f"correction result missing:\n{pty.screen.text()}")
            pty.wait_stable(0.6, 10)
            print(json.dumps({"ok": True, "screen": pty.screen.text()[-600:]}))
            return 0
        raise RuntimeError(f"unknown mode {mode}")
    finally:
        pty.close()


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": str(exc)[-1200:]}))
        sys.exit(1)
