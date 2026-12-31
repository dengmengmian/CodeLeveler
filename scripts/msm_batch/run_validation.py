#!/usr/bin/env python3
"""MSM + GSA Batch B acceptance coordinator. Python 3.11+, POSIX."""
import argparse
import collections
import datetime
from contextlib import contextmanager, ExitStack
import fcntl
import json
import subprocess
import sys
import uuid
from pathlib import Path

from engine import git, HERE, OUT, ROOT, append, atomic, build_tests, digest, identity, matrix, run, test_case
from baseline import collect
from evaluation import HOST_ACTIONS, fixtures, host_quality, month
from cohort import run_cohort
from validation_live import pairs, provider
from accounting import summarize

SUITES = {
    "baseline": ("B0", ["B0"]),
    "base": ("B1", [f"BASE-{i:03}" for i in range(1, 101)]),
    "extended": ("B2", [f"EXT-{i:03}" for i in range(1, 61)]),
    "semantic": ("B3", [f"SEM-{i:03}" for i in range(1, 31)]),
    "relations": ("B4", [f"REL-{i:03}" for i in range(1, 101)]),
    "quality": ("B5", [f"QUALITY-{i:03}" for i in range(1, 501)]),
    "crash": ("B6", [f"MSM-K{i:02}" for i in range(1, 31)]),
    "migration": ("B7", ["MIGRATION"]),
    "scale": ("B8", ["SCALE-" + x for x in ("S", "M", "L", "XL")]),
    "simulation": ("B9", [f"SIM-D{i:02}" for i in range(1, 31)]),
    "provider": ("B10", [f"REAL-{i:02}" for i in range(1, 49)]),
    "usage": ("B11", ["USAGE"]),
    "comparison": ("B12", [f"PERF-{i:02}" for i in range(1, 25)]),
    "prefix": ("B13", ["PREFIX"]),
    "retrieval": ("B14", [f"RETRIEVAL-HARD-{i:03}" for i in range(1, 201)]),
}
REAL = {"semantic", "relations", "quality", "provider", "comparison"}
INDEX = {case: suite for suite, (_, cases) in SUITES.items() for case in cases}


def raw_files(directory, case):
    paths = {}
    for name in (case, case+"-0", case+"-1"):
        folder = directory/name
        if not folder.exists():
            continue
        if folder.is_symlink():
            raise ValueError("unexpected linked evidence folder")
        for path in folder.rglob("*"):
            if path.is_symlink():
                raise ValueError("unexpected linked evidence")
            if path.is_file():
                paths[str(path.relative_to(directory))] = digest(path)
    return paths


def valid(row, root, candidate):
    if row.get("candidate") != candidate or row.get("state") not in {"PASSED", "VERIFIED"}:
        return False
    path = root / row["path"]
    return (path.resolve().is_relative_to(root.resolve()) and path.is_file()
            and digest(path) == row["sha256"]
            and ("raw" not in row or row["raw"] == raw_files(path.parent, row["case"])))


class Journal:
    def __init__(self, root, candidate):
        if any((root / marker).exists() for marker in ("assembled-checkpoints.json", "sealed-evidence.json")):
            raise ValueError("assembled or sealed evidence is read-only, use check_closure.py")
        self.root = root
        self.candidate = candidate
        self.state = root / "execution-state.json"
        self.entries = json.loads(self.state.read_text()) if self.state.exists() else {}
        self.run_id = uuid.uuid4().hex
        self.directory = root / "evidence" / "runner" / self.run_id
        for case, row in self.entries.items():
            if row["state"] == "RUNNING":
                row["state"] = "UNKNOWN" if row.get("external", INDEX[case] in REAL) else "INTERRUPTED"
            elif row["state"] in {"VERIFIED", "PASSED"} and not valid(row, root, candidate):
                row["state"] = "INVALIDATED"

    def save(self, case, state, **args):
        row = dict(case=case, suite=INDEX[case], state=state, candidate=self.candidate,
                   run_id=self.run_id, time=datetime.datetime.now(datetime.timezone.utc).isoformat(), **args)
        self.entries[case] = row
        append(self.root / "execution-log.jsonl", row)
        atomic(self.state, self.entries)

    def record(self, case, passed, output):
        log = self.directory / (case + ".log")
        log.write_text(output, encoding="utf-8")
        self.save(case, "PASSED" if passed else "FAILED", path=str(log.relative_to(self.root)),
                  sha256=digest(log), raw=raw_files(self.directory, case),
                  external=self.entries.get(case, {}).get("external", INDEX[case] in REAL))
        print(case, self.entries[case]["state"], flush=True)

    def verify(self):
        for entry in self.entries.values():
            if valid(entry, self.root, self.candidate):
                entry["state"] = "VERIFIED"
        atomic(self.state, self.entries)
        atomic(self.root / "evidence-manifest.json", {
            k: v["sha256"] for k, v in self.entries.items() if v["state"] == "VERIFIED"})
        return all(self.entries.get(case, {}).get("state") == "VERIFIED" for case in INDEX)

    def needs(self, case, retry=False):
        entry = self.entries.get(case, {})
        state = entry.get("state", "REGISTERED")
        # Missing evidence cannot tell us whether a billable request was delivered.
        if state == "INVALIDATED" and entry.get("external", INDEX[case] in REAL):
            return False
        if retry:
            return state == "FAILED"
        return state in {"REGISTERED", "INTERRUPTED", "INVALIDATED", "BLOCKED"}

    def status(self):
        for suite, (batch, cases) in SUITES.items():
            print(batch, suite, dict(collections.Counter(self.entries.get(c, {}).get(
                "state", "REGISTERED") for c in cases)))


def run_deterministic(journal, rows):
    artifacts = build_tests(rows, journal.directory / "build.log")
    for row in rows:
        case = row["case"]
        journal.save(case, "RUNNING")
        try:
            passed, output = test_case(row, artifacts)
        except (OSError, subprocess.TimeoutExpired, KeyError) as e:
            passed, output = False, str(e)
        journal.record(case, passed, output)


def run_retrieval(journal, cases):
    out = journal.directory / "benchmark"
    code, log = run([sys.executable, "-B", HERE / "retrieval.py", "--out", out], timeout=3600)
    (journal.directory / "benchmark.log").write_text(log)
    summary = json.loads((out / "summary.json").read_text())
    data = [json.loads(s) for s in (out / "results.jsonl").read_text().splitlines()]
    data = [d for d in data if d["id"].startswith("RETRIEVAL-HARD-")]
    if len(data) != 200 or {d["id"] for d in data} != set(SUITES["retrieval"][1]):
        raise ValueError("incomplete benchmark")
    for row in data:
        if row["id"] in cases:
            journal.record(row["id"], code == 0 and summary["passed"],
                           json.dumps(dict(sample=row, aggregate=summary), ensure_ascii=False))


def run_resilience(journal, suite, cases, binary):
    out = journal.directory / suite
    command = [sys.executable, "-B", HERE / "resilience.py", "--suite", suite, "--output", out]
    if suite in {"migration", "scale"}:
        command.extend(["--binary", binary])
    for case in cases:
        command.extend(["--case", case])
    with (journal.directory / (suite + ".log")).open("w") as log:
        run(command, stdout=log, timeout=14400)
    for case in cases:
        result = out / (case + ".json")
        if not result.exists():
            journal.record(case, False, "No case result. See suite build log.")
            continue
        record = json.loads(result.read_text())
        journal.record(case, record["id"] == case and record["status"] == "PASSED",
                       result.read_text())


def check_release_inputs(source, binary, local, drivers):
    # External test clients link the selected release libraries. The working
    # repository may advance independently, but client inputs must still match.
    if binary.resolve(strict=True) != source.resolve(strict=True)/"target/release/leveler":
        raise ValueError("binary outside the selected release checkout")
    for driver in drivers:
        original = source/driver.relative_to(local)
        if not original.is_file() or digest(driver)!=digest(original):
            raise ValueError("driver source differs from release checkout")


@contextmanager
def release_slots(cache, suites):
    # Serialize metered release shards of the same type before timing any
    # journey. A blocked shard owns no product session or provider request.
    with ExitStack() as stack:
        for suite in sorted(set(suites) & {"provider","comparison"}):
            cache.mkdir(parents=True,exist_ok=True)
            handle=stack.enter_context((cache/(".metered-"+suite+".lock")).open("a"))
            fcntl.flock(handle,fcntl.LOCK_EX)
        yield


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("plan", "status", "run", "resume", "retry", "verify"))
    parser.add_argument("--suite", choices=SUITES, action="append")
    parser.add_argument("--case", choices=INDEX, action="append", metavar="ID")
    parser.add_argument("--candidate")
    parser.add_argument("--product-source",type=Path,
                        help="separate clean release checkout for provider and comparison only")
    parser.add_argument("--out", type=Path, default=OUT)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/leveler")
    parser.add_argument("--base-binary", type=Path, default=ROOT / "target/msm-batch/base/target/release/leveler")
    parser.add_argument("--base-revision", default="0f3a68d04858427235c16803cbaad8f20ecd7aec")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--offline", action="store_true", help="only deterministic and local host cases (default)")
    mode.add_argument("--live", action="store_true", help="include metered real-provider requests")
    parser.add_argument("--config", type=Path, default=Path.home()/".leveler/config.toml")
    parser.add_argument("--workers", type=int, choices=range(1, 7), default=1)
    parser.add_argument("--failed", action="store_true")
    parser.add_argument("--pending", action="store_true")
    args = parser.parse_args()
    root = args.out.resolve()
    root.mkdir(exist_ok=True, parents=True)
    slots = (args.suite or SUITES) if args.live and args.action in {"run","resume","retry"} else []
    with release_slots(ROOT/"target/msm-batch",slots), (root / ".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        harness = identity()
        candidate = harness
        if args.product_source:
            candidate = identity(args.product_source)
            if candidate["worktree"] is not None:
                parser.error("the product checkout must be clean")
            if not args.suite or set(args.suite)-{"provider","comparison"}:
                parser.error("a separate release checkout requires explicit provider/comparison suites")
            from roles_perf import SOURCES
            check_release_inputs(args.product_source,args.binary,ROOT,[p for p in SOURCES if p.suffix==".rs"])
            from live import selected_revision
            selected_revision(args.binary.resolve(), candidate["commit"])
        if args.candidate and args.candidate != candidate["commit"]:
            parser.error("candidate must equal the checked-out commit")
        journal = Journal(root, candidate)
        if args.action == "plan":
            fixtures(root)
            atomic(root / "task-registry.json", {batch: cases for batch, cases in SUITES.values()})
            atomic(root / "suite-manifest.json", {"suites": SUITES, "deterministic": matrix()})
            atomic(root / "candidate-registry.json", candidate)
            print(len(INDEX), "registered")
        elif args.action == "verify":
            ready = journal.verify()
            journal.status()
            return 0 if ready and candidate["worktree"] is None else 1
        elif args.action != "status":
            selected_cases = [c for c, suite in INDEX.items() if (not args.suite or suite in args.suite)
                              and (not args.case or c in args.case)]
            if not selected_cases:
                parser.error("no matching cases")
            cases = [c for c in selected_cases if journal.needs(c, args.action == "retry" or args.failed)]
            journal.directory.mkdir(parents=True)
            atomic(journal.directory / "candidate.json", candidate)
            atomic(journal.directory / "runner.json", harness)
            if "B0" in cases:
                journal.record("B0", *collect(journal.directory, candidate))
            rows = [r for r in matrix() if r["case"] in cases]
            if rows:
                run_deterministic(journal, rows)
            samples = fixtures(journal.directory)
            cohort = [sample for sample in samples if sample["case"] in cases]
            host_samples = [s for s in cohort if s.get("action") in HOST_ACTIONS]
            if not args.live:
                eligible = {s["case"] for s in samples if s.get("action") in HOST_ACTIONS}
                selected_cases = [c for c in selected_cases if INDEX[c] not in REAL or c in eligible]
                cases = [c for c in cases if c in selected_cases]
                if not selected_cases:
                    parser.error("these cases require --live")
            if host_samples:
                host_quality(journal, host_samples)
            days = [c for c in cases if INDEX[c] == "simulation"]
            if days:
                month(journal, days)
            if any(INDEX[c] == "retrieval" for c in cases):
                run_retrieval(journal, cases)
            for suite in ("crash", "migration", "scale"):
                selected = [c for c in cases if INDEX[c] == suite]
                if selected:
                    run_resilience(journal, suite, selected, args.binary.resolve())
            if args.live:
                real = [c for c in cases if INDEX[c]=="provider"]
                if real and not provider(journal,real,args.binary.resolve(),args.config,release=bool(args.product_source)):
                    journal.status()
                    return 1
                actual = [s for s in cohort if s.get("action") not in HOST_ACTIONS]
                if actual:
                    if not run_cohort(journal, actual, args.config, args.workers):
                        journal.status()
                        return 1
                perf = [c for c in cases if INDEX[c]=="comparison"]
                if perf:
                    pairs(journal,perf,args.config,args.base_binary.resolve(),args.base_revision,args.binary.resolve())
            if "USAGE" in cases or "PREFIX" in cases:
                usage,prefix = summarize(root/"evidence"/"runner",journal.directory,candidate)
                for case,report in [("USAGE",usage),("PREFIX",prefix)]:
                    if case in cases:
                        if not usage["runs"]:
                            journal.save(case,"BLOCKED",reason="missing actual requests")
                        else:
                            journal.record(case,report["passed"],json.dumps(report))
            journal.status()
            return int(any(not valid(journal.entries.get(c, {}), root, candidate) for c in selected_cases))
        journal.status()
        return 0


if __name__ == "__main__":
    sys.exit(main())
