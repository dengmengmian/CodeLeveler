"""Repeat only the unscored variants lost to observed upstream 5xx responses."""
import argparse
import fcntl
import json
from pathlib import Path

from accounting import recover
from check_closure import collect, read
from cohort import evaluate_group
from engine import atomic, digest, identity
from evaluation import fixtures
from run_validation import INDEX, Journal


def eligible(check, events):
    if not check["score"].get("incomplete") or not events:
        return False
    status = events[-1].get("http_status")
    return (isinstance(status,int) and 500 <= status < 600
            and events[-1]["status"]=="FAILED" and events[-1]["error_code"]==f"http_{status}"
            and all(e["status"]=="SETTLED" for e in events[:-1])
            and not any(e.get("cancelled") for e in events))


def retry(root, source, binary, config, cases):
    candidate = identity(source)
    records, _ = collect([root],candidate)
    journal = Journal(root,candidate)
    journal.directory.mkdir(parents=True)
    atomic(journal.directory/"candidate.json",candidate)
    atomic(journal.directory/"runner.json",identity())
    samples = fixtures(journal.directory)
    signature = digest(binary)
    for case in cases:
        row = records[case]
        if row["state"] != "FAILED" or INDEX[case] not in ("quality","relations","semantic"):
            raise ValueError("only incomplete model cases may be re-evaluated")
        path = Path(row["path"])
        checks = read(path)
        batch = [s for s in samples if s["case"]==case]
        if len(batch)!=len(checks) or (path.parent/case/"previous.json").exists():
            raise ValueError("missing variants or already repeated once")
        if digest(path.parent/"cohort.json")!=digest(journal.directory/"cohort.json"):
            raise ValueError("sample set changed")
        missing = []
        for sample,check in zip(batch,checks):
            folder=path.parent/f'{case}-{sample.get("variant",0)}'
            info = read(folder/"identity.json")
            if info["candidate"]!=candidate or info["candidate_binary_sha256"]!=signature:
                raise ValueError("candidate or binary changed")
            events, match = recover(folder)
            if (eligible(check,events) and not match["unmatched_external"]
                    and not match["unmatched_product"] and not match["mismatches"]):
                missing.append(sample)
        if not missing:
            raise ValueError(f"no eligible upstream failures in {case}")
        previous = dict(row,path=str(path.relative_to(root)))
        atomic(journal.directory/case/"previous.json",previous)
        journal.save(case,"RUNNING",external=True)
        results,fatal = evaluate_group(journal.directory,binary,candidate,config,case,missing)
        for sample,result in zip(missing,results):
            checks[sample.get("variant",0)] = result
        journal.record(case,all(r["score"]["passed"] for r in checks),json.dumps(checks,ensure_ascii=False))
        if fatal or any(c["score"].get("incomplete") for c in results):
            raise RuntimeError("provider still unavailable")


if __name__=="__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out",type=Path,required=True)
    parser.add_argument("--product-source",type=Path,required=True)
    parser.add_argument("--binary",type=Path,required=True)
    parser.add_argument("--config",type=Path,default=Path.home()/".leveler/config.toml")
    parser.add_argument("--case",action="append",choices=INDEX,required=True,metavar="ID")
    parser.add_argument("--live",action="store_true",required=True)
    args=parser.parse_args()
    with (args.out/".lock").open("a") as lock:
        fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
        retry(args.out.resolve(),args.product_source,args.binary.resolve(),args.config,
              list(dict.fromkeys(args.case)))
