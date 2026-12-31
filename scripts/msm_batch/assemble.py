"""Assemble disjoint, quiescent journals without replaying any product action."""
import argparse
from contextlib import ExitStack
import fcntl
import json
import os
from pathlib import Path
import tempfile

from accounting import summarize
from check_closure import collect, read, reviewed_sources
from engine import atomic, digest, OUT
from run_validation import INDEX, Journal


def snapshot(out, folders, candidate):
    out = out.resolve(strict=True)
    records, files = collect(folders, candidate, reviewed_sources(out,candidate))
    state = {}
    for case, suite in INDEX.items():
        row = records.get(case, dict(case=case, suite=suite, state="REGISTERED")).copy()
        if row["state"]=="RUNNING":
            raise ValueError(f"case still in flight: {case}")
        if "path" in row:
            row["path"] = str(Path(row["path"]).relative_to(out))
        if row["state"]=="PASSED":
            row["state"] = "VERIFIED"
        state[case] = row
    # Benchmarks, controls and multi-case suites also produce shared artifacts.
    for folder in folders:
        shared = folder.resolve() / "evidence" / "runner"
        if shared.parent.is_symlink() or shared.is_symlink():
            raise ValueError("linked runner directory")
        for path in shared.rglob("*"):
            if path.is_symlink():
                raise ValueError("linked runner evidence")
            if path.is_file() and str(path) not in files:
                files[str(path)] = digest(path)
    manifest = {str(Path(name).relative_to(out)):sha for name,sha in files.items()}
    return state, manifest


def accounting(out, candidate):
    summaries = out/"evidence/usage"
    # The candidate view is nested inside its own journal to protect the raw
    # reports with the same hashes that protect all the other case results.
    journal = Journal(out/"checkpoints/usage-final",candidate)
    if journal.entries:
        raise ValueError("usage already recorded, select this journal as an input instead")
    journal.directory.mkdir(parents=True)
    atomic(journal.directory/"candidate.json",candidate)
    usage, prefix = summarize(out,journal.directory/"USAGE",candidate)
    if not usage["runs"]:
        raise ValueError("no live evidence")
    for case, report in (("USAGE",usage),("PREFIX",prefix)):
        journal.record(case,report["passed"],json.dumps(report))
    all_runs,_ = summarize(out,summaries/"all")
    events = read(summaries/"all/attempts.json")
    with tempfile.NamedTemporaryFile(mode="w",dir=out,delete=False) as stream:
        for attempt in sorted(events,key=lambda r:r["requested_at"]):
            attempt.pop("capture_input",None)
            print(json.dumps(attempt,ensure_ascii=False),file=stream)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(stream.name,out/"provider-ledger.jsonl")
    print("All real requests",len(events),"known tokens",all_runs["known_total"])
    return journal.root


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out",type=Path,default=OUT)
    parser.add_argument("--checkpoint",type=Path,action="append",required=True)
    parser.add_argument("--accounting",action="store_true")
    args=parser.parse_args()
    out=args.out.resolve(strict=True)
    roots=[p.resolve(strict=True) for p in args.checkpoint]
    if any(not p.is_relative_to(out/"checkpoints") for p in roots):
        parser.error("use child checkpoints within this report")
    if (out/"sealed-evidence.json").exists():
        parser.error("assembly is immutable once sealed")
    with ExitStack() as stack:
        for path in [out,*roots]:
            lock=stack.enter_context((path/".lock").open("a"))
            fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
        candidate=read(roots[0]/"candidate-registry.json")
        snapshot(out,roots,candidate)
        if args.accounting:
            roots.append(accounting(out,candidate))
        state, manifest=snapshot(out,roots,candidate)
        for name in ["candidate-registry.json","suite-manifest.json","task-registry.json",
                     "execution-state.json","execution-log.jsonl"]:
            original=out/name
            old=out/"evidence/baseline/initial-registration"/name
            if original.exists() and not old.exists():
                old.parent.mkdir(exist_ok=True, parents=True)
                old.write_bytes(original.read_bytes())
            if (roots[0]/name).is_file() and not name.startswith("execution"):
                atomic(original,read(roots[0]/name))
        atomic(out/"execution-state.json",state)
        atomic(out/"assembled-checkpoints.json",[str(path.relative_to(out)) for path in roots])
        for name in ["execution-state.json","candidate-registry.json","suite-manifest.json",
                     "task-registry.json","assembled-checkpoints.json","provider-ledger.jsonl","inheritance.json"]:
            if (out/name).is_file():
                manifest[name]=digest(out/name)
        atomic(out/"evidence-manifest.json",manifest)


if __name__=="__main__":
    main()
