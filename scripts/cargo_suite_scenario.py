#!/usr/bin/env python3
"""Run one cargo test command and write a machine-readable scenario result.

Usage:
  python3 scripts/cargo_suite_scenario.py --out evidence/regression/<id>.json \
      --label <scenario-id> -- <cargo test args...>
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--label", required=True)
    ap.add_argument("command", nargs=argparse.REMAINDER)
    args = ap.parse_args()
    cmd = args.command
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        ap.error("missing cargo command after --")
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=1800)
    output = (proc.stdout or "") + (proc.stderr or "")
    passed = failed = ignored = 0
    for match in re.finditer(r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", output):
        passed += int(match.group(1))
        failed += int(match.group(2))
        ignored += int(match.group(3))
    result = {
        "label": args.label,
        "command": cmd,
        "exit_code": proc.returncode,
        "passed": proc.returncode == 0 and failed == 0 and passed > 0,
        "tests_passed": passed,
        "tests_failed": failed,
        "tests_ignored": ignored,
        "tail": "\n".join(output.strip().splitlines()[-25:]),
    }
    out = Path(args.out)
    if not out.is_absolute():
        base = Path(os.environ.get("LEVELER_V32_ROOT") or Path(__file__).resolve().parent.parent)
        out = base / out
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    print(json.dumps({k: result[k] for k in ("label", "passed", "tests_passed", "tests_failed", "tests_ignored")}, ensure_ascii=False))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
