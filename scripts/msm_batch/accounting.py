"""Collect durable per-attempt provider evidence, even after an interrupted run."""
import argparse
from collections import Counter
import json
from pathlib import Path

from engine import atomic
from gateway import reconciliation
from live import tally


def read_rows(path):
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def recover(path):
    admissions = read_rows(path/"admissions.jsonl")
    settled = read_rows(path/"provider-ledger.jsonl")
    committed = {e["request_id"]:e for e in settled}
    admitted = {e["request_id"]:e for e in admissions}
    if len(admitted)!=len(admissions) or len(committed)!=len(settled):
        raise ValueError("duplicate attempt")
    if committed.keys()-admitted.keys():
        raise ValueError("missing admission")
    for key, event in admitted.items():
        if key not in committed:
            event.update(status="UNKNOWN", error_code="interrupted")
        elif any(event[f]!=committed[key][f] for f in ("run_id","sha256","case_id","candidate_commit")):
            raise ValueError("inconsistent settlement")
        else:
            event.update(committed[key])
    events = list(admitted.values())
    product = path/"product.json"
    rows = json.loads(product.read_text()) if product.exists() else []
    matches = reconciliation(events,rows)
    matches["missing_product_snapshot"] = not product.exists()
    matches["invalid"] = sum(bool(e.get("invalid_usage")) for e in events)
    matches["mismatches"] = sum(bool(m["mismatches"]) for m in matches["matches"])
    matches["duplicates"] = len(rows)-len({(r["source_id"],r["id"]) for r in rows})
    return events, matches


def summarize(root, output, candidate=None):
    attempts, reports, refusals = {}, {}, 0
    for identity in sorted(root.rglob("identity.json")):
        info = json.loads(identity.read_text())
        if "run_id" not in info or "candidate_binary_sha256" not in info:
            continue
        if str(info.get("candidate_commit","")).startswith("offline-"):
            continue
        if candidate is not None and info.get("candidate") != candidate:
            continue
        key = info["run_id"]
        if key in reports:
            raise ValueError("duplicate run identity")
        path = identity.parent
        events, matches = recover(path)
        for event in events:
            if event["run_id"] != key or event["request_id"] in attempts:
                raise ValueError("repeated or misplaced attempt")
            attempts[event["request_id"]] = event
        refusals += len(read_rows(path/"refusals.jsonl"))
        reports[key] = matches
    events = list(attempts.values())
    atomic(output/"attempts.json",events)
    atomic(output/"matches.json",reports)
    results = tally(events)
    for k in ("unmatched_product","unmatched_external","unknown","missing_product_snapshot",
              "invalid","mismatches","duplicates"):
        results[k] = sum(r[k] for r in reports.values())
    results["runs"] = len(reports)
    results["known_total"] = sum(e["input_tokens"]+e["output_tokens"] for e in events
                                 if e["input_tokens"] is not None and e["output_tokens"] is not None)
    results["total_tokens"] = None if results["unknown"] else results["known_total"]
    results["known_input"] = sum(e["input_tokens"] for e in events if e["input_tokens"] is not None)
    results["known_output"] = sum(e["output_tokens"] for e in events if e["output_tokens"] is not None)
    results["per_purpose"] = {}
    for purpose in sorted({e["purpose"] for e in events}):
        subset = [e for e in events if e["purpose"]==purpose]
        results["per_purpose"][purpose] = dict(**tally(subset), known_total=sum(
            e["input_tokens"]+e["output_tokens"] for e in subset
            if e["input_tokens"] is not None and e["output_tokens"] is not None))
    results["cost_usd"] = None
    results["refusals"] = refusals
    results["by_purpose"] = dict(Counter(e["purpose"] for e in events))
    results["retry_attempts"] = sum(bool(e["retry_of"]) for e in events)
    results["historical_unknown_usage"] = "UNRECOVERABLE_MISSING_SOURCE"
    results["passed"] = (not any(results[k] for k in ("unmatched_product","unmatched_external","unknown",
        "missing_product_snapshot","invalid","mismatches","duplicates"))
        and any(e["status"]=="SETTLED" for e in events) and any(e["cancelled"] for e in events))
    atomic(output/"usage.json",results)
    from prefix_analysis import analyze
    details = analyze(root, output, events)
    prefix = prefix_result(events, results, details)
    atomic(output/"prefix.json",prefix)
    return results,prefix


def prefix_result(events, results, details):
    # Segment estimates and upstream-reported cache counters are distinct.
    # Missing upstream counters must not be replaced with local byte matches.
    counts, changes = Counter(), Counter()
    for event in events:
        counts.update({k:v["bytes"] for k,v in event.get("segments",{}).items()})
        changes[event.get("first_changed_field") or "first_or_identical"] += 1
    cached, inputs = results["cached_input_tokens"], results["input_tokens"]
    measured = bool(inputs and cached is not None and details["cache_reported"] == len(events))
    complete = bool(events and inputs and details["segmented"] == len(events)
                    and details["same_session_pairs"] > 0
                    and details["cache_reported"] + details["cache_missing"] == len(events)
                    and any(e["common_prefix"] for e in events))
    return dict(segments_bytes=counts, first_changed=changes, input_tokens=inputs,
                cached_input_tokens=cached, cached_input_ratio=cached/inputs if measured else None,
                cache_ratio_verified=measured, samples=len(events), segmented=details["segmented"],
                wire_verified=details["wire_verified"], passed=complete)


if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root",type=Path)
    parser.add_argument("--out",type=Path,required=True)
    args=parser.parse_args()
    print(json.dumps(summarize(args.root,args.out),ensure_ascii=False))
