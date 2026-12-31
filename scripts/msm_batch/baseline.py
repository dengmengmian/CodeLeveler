"""Collect reproducible revision and toolchain data without copying user config."""
import json
import platform
import shutil
import subprocess
import sys

from engine import ROOT, atomic, git, run

REVISIONS = {
    "60f6e48d": "Unified memory", "d7972991": "Fact correction, restoration and Dream",
    "73a770c7": "Documentation", "f1e514f2": "GSA", "b82513ff": "v3", "d698847c": "RFV",
    "8e987e82": "Desktop", "573a5132": "Visual cases", "7d16f012": "TUI",
    "f0313550": "Cross-client journeys", "f4307434": "Previous candidate",
}

# Rebases can replace historical ids. Keep the two identities distinct and
# verify both ancestry and the affected production surfaces on this branch.
ALTERNATIVES = {
    "b82513ff": ("210c7994", "products/codeleveler/leveler-app/src/mindspace/memory.rs",
                 "resolve_capture_candidates"),
    "d698847c": ("230ad818", "products/codeleveler/leveler-tui/src/run.rs",
                 "serde_json"),
}


def collect(root, candidate):
    history = []
    for revision, capability in REVISIONS.items():
        exists, _ = run(["git", "cat-file", "-e", revision + "^{commit}"])
        ancestor = exists == 0 and run(["git", "merge-base", "--is-ancestor", revision, "HEAD"])[0] == 0
        row = dict(revision=revision, capability=capability, ancestor=ancestor,
                   status="PRESENT_UNVERIFIED" if ancestor else "MISSING_EVIDENCE")
        if not exists:
            row.update(summary=git("show", "-s", "--format=%H %T %s", revision),
                       files=git("diff-tree", "-r", "--no-commit-id", "--name-only", revision).splitlines())
        if not ancestor and revision in ALTERNATIVES:
            other, path, symbol = ALTERNATIVES[revision]
            if (run(["git", "merge-base", "--is-ancestor", other, "HEAD"])[0] == 0
                    and path in git("diff-tree", "-r", "--no-commit-id", "--name-only", other).splitlines()
                    and symbol in git("show", f"HEAD:{path}")):
                row.update(status="PRESENT_BUT_DIFFERENT", replacement=git("show", "-s", "--format=%H %s", other),
                           surface=path, symbol=symbol)
        history.append(row)
    versions = {}
    for program, option in (("cargo", "-V"), ("rustc", "-Vv"), ("git", "--version"),
                            ("node", "-v"), ("npm", "-v"), ("sqlite3", "--version")):
        if shutil.which(program):
            versions[program] = run([program, option])[1].strip()
    used = shutil.disk_usage(ROOT)
    info = dict(os=platform.platform(), machine=platform.machine(), tools=versions,
                python=sys.version, free=used.free, total=used.total)
    if sys.platform == "darwin":
        status, details = run(["sysctl", "-n", "hw.memsize", "hw.ncpu", "machdep.cpu.brand_string"])
        if not status:
            info["memory_cpu"] = details.splitlines()
    report = dict(history=history, machine=info, candidate=candidate,
                  branch=git("branch", "--show-current"), log=git("log", "-40", "--oneline", "--decorate"),
                  previous_delta=git("diff", "--stat", "f4307434", "HEAD") if history[-1]["ancestor"] else None)
    atomic(root / "baseline.json", report)
    return all(r["ancestor"] or "replacement" in r for r in history), json.dumps(report, ensure_ascii=False, indent=2)
