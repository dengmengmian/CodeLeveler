"""Supplement the paired comparison with a single pass on each historical release."""
import argparse
import hashlib
from pathlib import Path
import re

from engine import ROOT, atomic, digest, git, identity
from journeys import execute
from live import selected_revision
from validation_live import MEMORY, SAMPLES, exercise, roles_perf


def historical_run(checkout, revision, destination, config):
    candidate = identity(checkout)
    if candidate["commit"] != git("rev-parse", revision+"^{commit}") or candidate["worktree"]:
        raise ValueError("historical checkout differs from selected source")
    binary = (checkout/"target/release/leveler").resolve(strict=True)
    version = selected_revision(binary, candidate["commit"])
    destination.mkdir(parents=True, exist_ok=False)
    report = dict(candidate=candidate, version=version, sha256=digest(binary), observations={})
    index = destination/"observed.json"
    atomic(index, report)
    controlled = set(roles_perf.CASES) | set(MEMORY) | set(SAMPLES)
    driver = None
    # A public API change may prevent re-linking a modern test client.
    # Retain those gaps without modifying the historical product.
    for i in [1,2,3,4,5,6,9,10,12,13,15,16,20,23,24,7,8,11,14,17,18,19,21,22]:
        case = f"PERF-{i:02}"
        print(revision,case,flush=True)
        output = destination/case
        if case in controlled:
            if driver is None:
                try:
                    driver = roles_perf.build(binary, destination)
                except (RuntimeError, ValueError, KeyError, FileNotFoundError) as exc:
                    report["driver_error"] = str(exc)
                    report["unavailable"] = sorted(controlled)
                    atomic(index, report)
                    return False
            if case in roles_perf.CASES:
                seed = hashlib.sha256(f"{case}:0".encode()).hexdigest()[:8]
                result = roles_perf.execute(output,config,driver,candidate,case,seed)
            else:
                result = exercise(driver,config,output,candidate,case)
        else:
            result = execute(output,config,binary,candidate,case)
        report["observations"][case] = result
        atomic(index, report)
        if {"401","403","429","no_response"}.intersection(result["http"]):
            raise RuntimeError("provider interrupted the historical comparison")
    return True


if __name__=="__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--live", required=True, action="store_true")
    parser.add_argument("--config", type=Path, default=Path.home()/".leveler/config.toml")
    args = parser.parse_args()
    if not re.fullmatch("[0-9a-f]{8,40}", args.revision):
        parser.error("pass an unambiguous revision")
    ok = historical_run(ROOT/"target/msm-batch"/("historical-"+args.revision),
                        args.revision,args.out,args.config)
    raise SystemExit(int(not ok))
