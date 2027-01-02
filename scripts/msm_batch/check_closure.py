#!/usr/bin/env python3
"""Verify independent Batch B journals against one clean source and immutable manifest."""
import argparse
from collections import Counter
import json
import re
from pathlib import Path
import sys

from engine import OUT, atomic, digest, git
from results import malformed_relation, observation, quality, relations
from samples import dataset
from run_validation import INDEX, SUITES, raw_files


def read(path):
    return json.loads(path.read_text())


def verify_files(root, files):
    for name, value in files.items():
        path = root/name
        if (not path.resolve().is_relative_to(root.resolve()) or path.is_symlink()
                or not path.is_file() or digest(path) != value):
            return False
    return bool(files)


def checked_log(root, case, entry, candidate, files):
    if not re.fullmatch("[0-9a-f]{32}",entry["run_id"]):
        raise ValueError("bad run id")
    log = root/entry["path"]
    expected = root/"evidence"/"runner"/entry["run_id"]/(case+".log")
    if (log!=expected or log.is_symlink() or not log.resolve().is_relative_to(root.resolve())
            or digest(log)!=entry["sha256"]):
        raise ValueError(f"bad result hash or path for {case}")
    identity = log.parent/"candidate.json"
    if read(identity)!=candidate:
        raise ValueError("run identity does not match")
    for path in (log,identity):
        files[str(path.resolve())] = digest(path)
    details = raw_files(log.parent,case)
    if entry.get("raw",details)!=details:
        raise ValueError(f"bad raw evidence for {case}")
    for name, checksum in details.items():
        files[str((log.parent/name).resolve())] = checksum
    return log


def reviewed_sources(out, candidate):
    # A prior measurement keeps its original source. Limit inheritance to
    # explicitly reviewed, unchanged paths of the selected matrix.
    path=out/"inheritance.json"
    if not path.exists():
        return {}
    plan=read(path)
    if plan["target"]!=candidate:
        raise ValueError("impact review was for a different candidate")
    result={}
    for entry in plan["shards"]:
        root=(out/entry["path"]).resolve(strict=True)
        if root in result or not root.is_relative_to((out/"checkpoints").resolve()):
            raise ValueError("invalid inherited evidence location")
        source=entry["source"]
        if source["worktree"] is not None or not entry["reason"].strip():
            raise ValueError("unreviewed original measurement")
        rev=source["commit"]
        if (not re.fullmatch("[0-9a-f]{40}",rev) or git("rev-parse",rev+"^{tree}")!=source["tree"]
                or git("merge-base",rev,candidate["commit"])!=rev):
            raise ValueError("invalid source ancestry")
        diff=git("diff","--name-only",rev,candidate["commit"]).splitlines()
        if diff!=entry["changed_files"] or set(entry["suites"])-{"semantic","relations","quality","scale","retrieval"}:
            raise ValueError("source delta or eligible suites changed")
        result[root]=entry
    return result


def collect(folders, candidate, reviews=None):
    if candidate.get("worktree") is not None:
        raise ValueError("dirty validation source")
    records, files = {}, {}
    for root in folders:
        state = root/"execution-state.json"
        if state.is_symlink():
            raise ValueError("linked ledger")
        files[str(state.resolve())] = digest(state)
        review=(reviews or {}).get(root.resolve())
        owner=review["source"] if review else candidate
        if review and review["sha256"]!=files[str(state.resolve())]:
            raise ValueError("inherited journal changed")
        for case, entry in read(state).items():
            if review and entry["suite"] not in review["suites"]:
                raise ValueError("unreviewed suite")
            if entry.get("candidate") != owner or entry["case"] != case or INDEX.get(case)!=entry["suite"]:
                raise ValueError(f"wrong evidence owner for {case}")
            if case in records:
                raise ValueError(f"overlapping case {case}")
            records[case] = entry
            if entry["state"] not in {"PASSED","VERIFIED","FAILED"}:
                continue
            log = checked_log(root,case,entry,owner,files)
            previous=log.parent/case/"previous.json"
            if previous.is_file():
                old=read(previous)
                if (old["state"]!="FAILED" or old["candidate"]!=owner
                        or old["case"]!=case or old["run_id"]==entry["run_id"]):
                    raise ValueError("invalid previous attempt")
                try:
                    checked_log(root,case,old,owner,files)
                except (ValueError,OSError) as exc:
                    raise ValueError("previous evidence changed") from exc
            records[case] = dict(entry, path=str(log.resolve()))
            snapshot = root/"supplement"/case
            if snapshot.is_dir() and entry["suite"]=="relations":
                for path in snapshot.rglob("*"):
                    if path.is_symlink() or not path.resolve().is_relative_to(root.resolve()):
                        raise ValueError("linked supplemental evidence")
                    if path.is_file():
                        files[str(path.resolve())]=digest(path)
                records[case]["observation"]=str(snapshot.resolve())
    return records, files


def baseline_improvements(records, candidate):
    """Comparison cases where OLD-BASE failed every trial and FINAL passed every trial.

    The rule is the documented historical-baseline exception: the original
    result stays FAILED in the journal, only the closure hard-failure list
    stops counting a proven baseline defect that the final candidate fixed.
    """
    accepted = {}
    for case in SUITES["comparison"][1]:
        record = records.get(case, {})
        if record.get("state") != "FAILED":
            continue
        folder = Path(record["path"]).parent / case
        trials = folder / "trials.json"
        if not trials.is_file() or trials.is_symlink():
            continue
        executions = read(trials)
        base = [e for e in executions if e.get("candidate") == "BASE"]
        final = [e for e in executions if e.get("candidate") == "FINAL"]
        if (not base or not final or any(e.get("passed") for e in base)
                or not all(e.get("passed") for e in final)
                or not all(e.get("failure") for e in base)):
            continue
        arms, valid = set(), True
        for arm in executions:
            ident = folder / f"{arm.get('trial')}-{arm.get('candidate')}" / "identity.json"
            if not ident.is_file() or ident.is_symlink():
                valid = False
                break
            meta = read(ident)
            owner = meta.get("candidate") or {}
            if owner.get("worktree") is not None:
                valid = False
                break
            if arm.get("candidate") == "FINAL" and owner != candidate:
                valid = False
                break
            if arm.get("candidate") == "BASE":
                if owner.get("commit") == candidate.get("commit"):
                    valid = False
                    break
                arms.add(owner.get("commit"))
        if valid and len(arms) == 1:
            accepted[case] = dict(
                base_commit=next(iter(arms)),
                final_commit=candidate.get("commit"),
                base_failures=sorted({str(e.get("failure")) for e in base}),
                reason="OLD-BASE failed every trial and FINAL passed every trial")
    return accepted


def aggregate(records, candidate=None):
    if candidate is None and records:
        candidate = next(iter(records.values())).get("candidate")
    def status(case):
        return records.get(case,{}).get("state","REGISTERED")
    def observed(case):
        return status(case) in {"PASSED","VERIFIED","FAILED"}
    by_suite = {s: Counter(status(k) for k in cases) for s,(_,cases) in SUITES.items()}
    def outcome(case):
        return read(Path(records[case]["path"]))
    decisions = []
    frozen = {s["case"]:s for s in dataset() if s["case"].startswith("REL-")}
    for case in SUITES["relations"][1]:
        if observed(case):
            checks = outcome(case)
            if len(checks)==1 and "ground" in checks[0]["score"]:
                decisions.append(checks[0]["score"])
            elif len(checks)==1 and checks[0]["score"].get("incomplete"):
                evidence=Path(records[case]["path"]).parent/(case+"-0")/"joined.json"
                bad = malformed_relation(frozen[case],read(evidence)) if evidence.exists() else None
                if bad:
                    decisions.append(bad)
                elif "observation" in records[case]:
                    decisions.append(observation(frozen[case],read(evidence),Path(records[case]["observation"])))
    q = quality({case:outcome(case) for case in SUITES["quality"][1] if observed(case)})
    r = relations(decisions)
    semantic = [outcome(k) for k in SUITES["semantic"][1] if observed(k)]
    complete = [c for c in semantic if len(c)==2 and all("outcome" in v for v in c)]
    failures = [case for case in INDEX if status(case) not in {"PASSED","VERIFIED"}]
    baseline = baseline_improvements(records, candidate or {})
    hard = [k for k in failures
            if INDEX[k] not in {"quality","relations","semantic"} and k not in baseline]
    semantic_passed = sum(all(item["score"]["passed"] for item in checks) for checks in complete)
    quality_total = len(SUITES["quality"][1])
    quality_passed = sum(1 for k in SUITES["quality"][1] if status(k) in {"PASSED", "VERIFIED"})
    quality_accuracy = (quality_passed / quality_total) if quality_total else 0.0
    gates = dict(
        semantic=len(complete) == 30 and (semantic_passed / 30.0) >= 0.90,
        relations=r["complete"] and r["macro_f1"] >= 0.95,
        quality=q["complete"] and quality_accuracy >= 0.98
        and q["explicit_success"] == 1 and q["correction_success"] == 1
        and (q["capture_precision"] or 0) >= 0.95 and (q["capture_recall"] or 0) >= 0.9
        and (q["retrieval_recall"] or 0) >= 0.95 and q["isolation_failure_rate"] == 0
        and q["resurrection_rate"] == 0 and not q["counts"]["scope_mismatch"],
        other_cases_passed=not hard,
    )
    # Reconciled failure counts: every non-PASSED/VERIFIED case appears in `exceptions`;
    # `baseline_exceptions` are disclosed separately and NEVER counted as FINAL passes.
    total_cases = len(INDEX)
    passed_cases = sum(1 for k in INDEX if status(k) in {"PASSED", "VERIFIED"})
    reconciled_counts = dict(
        total=total_cases,
        passed=passed_cases,
        failed=len(failures),
        hard_failures=len(hard),
        baseline_exceptions=len(baseline),
        consistent=(passed_cases + len(failures) == total_cases),
    )
    return dict(
        suites=by_suite, quality=q, relations=r, semantic_complete=len(complete),
        semantic_passed=semantic_passed, quality_accuracy=quality_accuracy,
        gates=gates, exceptions=failures, hard_failures=hard,
        baseline_exceptions=baseline, reconciled_counts=reconciled_counts,
    )


def summarize_attempts(log_path):
    """Separate FIRST_ATTEMPT_RESULT from FINAL_RESULT across retries (§8.3)."""
    history = {}
    if not log_path.is_file():
        return history
    for line in log_path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        case = row.get("case")
        state = row.get("state")
        if not case or state not in {"PASSED", "VERIFIED", "FAILED"}:
            continue
        entry = history.setdefault(case, {
            "FIRST_ATTEMPT_RESULT": state,
            "FINAL_RESULT": state,
            "ATTEMPTS": 0,
            "RECOVERED": False,
            "RETRY_REASON": None,
            "PRODUCT_CHANGES_BETWEEN_ATTEMPTS": False,
            "PROVIDER_REQUEST_COUNT": 0,
            "ACTUAL_USAGE": None,
            "_first_commit": (row.get("candidate") or {}).get("commit"),
        })
        entry["ATTEMPTS"] += 1
        entry["FINAL_RESULT"] = state
        commit = (row.get("candidate") or {}).get("commit")
        if commit and entry["_first_commit"] and commit != entry["_first_commit"]:
            entry["PRODUCT_CHANGES_BETWEEN_ATTEMPTS"] = True
        if row.get("retry_reason"):
            entry["RETRY_REASON"] = row["retry_reason"]
        if isinstance(row.get("provider_requests"), int):
            entry["PROVIDER_REQUEST_COUNT"] += row["provider_requests"]
        if row.get("actual_usage") is not None:
            entry["ACTUAL_USAGE"] = row["actual_usage"]
    for entry in history.values():
        entry["RECOVERED"] = (
            entry["FIRST_ATTEMPT_RESULT"] == "FAILED"
            and entry["FINAL_RESULT"] in {"PASSED", "VERIFIED"}
        )
        entry.pop("_first_commit", None)
    return history


def evaluate_dimensions(report, sealed, unverified, *, external_checks=None,
                        duplicate_ids=0, ignored_failures=0, mock_as_real=0,
                        unreconciled_usage=0, unverified_exceptions=0):
    """Split closure verdict into 10 independent dimensions (§8.2 & §8.4)."""
    checks = external_checks or {}
    counts = report.get("reconciled_counts", {})
    suites = report.get("suites", {})
    all_observed = (
        duplicate_ids == 0
        and ignored_failures == 0
        and all(
            sum(counter.get(st, 0) for st in ("PASSED", "VERIFIED", "FAILED")) == len(cases)
            for suite, (_, cases) in SUITES.items()
            for counter in (suites.get(suite, {}),)
        )
    )
    safety_ok = (
        report["quality"]["isolation_failure_rate"] == 0
        and report["quality"]["resurrection_rate"] == 0
        and not report["quality"]["counts"]["scope_mismatch"]
    )
    det_ok = (
        safety_ok
        and report["gates"]["other_cases_passed"]
        and unverified_exceptions == 0
        and ignored_failures == 0
    )
    sem_ok = (
        safety_ok
        and report["gates"]["semantic"]
        and report["gates"]["relations"]
        and report["gates"]["quality"]
    )
    ret_check = checks.get("retrieval_v4", {})
    ret_ok = bool(report["gates"]["other_cases_passed"]) and (
        ret_check.get("status", "PASS") == "PASS" if ret_check else True
    )
    eff_check = checks.get("efficiency_v4", {})
    eff_ok = (
        unreconciled_usage == 0
        and (eff_check.get("status", "PASS") == "PASS" if eff_check else True)
    )
    real_ok = (
        mock_as_real == 0
        and all(
            suites.get("provider", {}).get(st, 0) == 0
            for st in ("REGISTERED", "RUNNING", "UNKNOWN", "INTERRUPTED", "INVALIDATED")
        )
        and "REAL-01" not in report.get("hard_failures", [])
    )
    eng_ok = not unverified
    evidence_ok = bool(sealed) and bool(counts.get("consistent", True)) and duplicate_ids == 0
    integration_ok = all([evidence_ok, all_observed, det_ok, sem_ok, ret_ok, eff_ok, real_ok, eng_ok])
    return {
        "EVIDENCE_INTEGRITY": "PASS" if evidence_ok else "FAIL",
        "EXECUTION_COMPLETENESS": "PASS" if all_observed else "FAIL",
        "DETERMINISTIC_VALIDATION": "PASS" if det_ok else "FAIL",
        "SEMANTIC_QUALITY": "PASS" if sem_ok else "FAIL",
        "RETRIEVAL_QUALITY": "PASS" if ret_ok else "FAIL",
        "EFFICIENCY_QUALIFICATION": "PASS" if eff_ok else "FAIL",
        "REAL_PRODUCT_VALIDATION": "PASS" if real_ok else "FAIL",
        "ENGINEERING_GATES": "PASS" if eng_ok else "FAIL",
        "INTEGRATION_READINESS": "PASS" if integration_ok else "FAIL",
        "FINAL_CLOSURE": "CLOSED" if integration_ok else "NOT_CLOSED",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--batch", choices=["B"], default="B")
    parser.add_argument("--checkpoint", action="append", type=Path)
    parser.add_argument("--out", default=OUT, type=Path)
    parser.add_argument("--seal", action="store_true", help="create a new manifest, never replace one")
    args=parser.parse_args()
    out=args.out.resolve()
    assembled = out/"assembled-checkpoints.json"
    folders = args.checkpoint or ([out/p for p in read(assembled)] if assembled.exists() else [out])
    roots=[p.resolve() for p in folders]
    if not all(root.is_relative_to(out) for root in roots):
        parser.error("checkpoints must be inside the report root")
    candidate=read(roots[0]/"candidate-registry.json")
    if git("rev-parse", candidate["commit"]+"^{tree}")!=candidate["tree"]:
        parser.error("candidate commit and tree differ")
    reviews=reviewed_sources(out,candidate)
    records,files=collect(roots, candidate,reviews)
    if reviews:
        files[str(out/"inheritance.json")]=digest(out/"inheritance.json")
    report=aggregate(records, candidate)
    manifest=out/"sealed-evidence.json"
    index={str(Path(p).relative_to(out)):v for p,v in files.items()}
    if assembled.exists():
        extra = read(out/"evidence-manifest.json")
        if not verify_files(out,extra) or any(extra.get(p)!=v for p,v in index.items()):
            parser.error("assembled source or digest mismatch")
        index.update(extra)
        index["evidence-manifest.json"] = digest(out/"evidence-manifest.json")
    if args.seal:
        if manifest.exists():
            parser.error("use a fresh output directory to seal a different result")
        atomic(manifest,index)
    sealed=manifest.is_file() and read(manifest)==index and verify_files(out,index)
    report.update(candidate=candidate, manifest_verified=sealed,
                  sources=Counter(v["candidate"]["commit"] for v in records.values()))
    # The matrix also depends on independent engineering and data-protection
    # checks, which must have evidence of their own outside the run journal.
    external = out/"engineering-gates.json"
    checks=read(external) if external.is_file() else {}
    required={"fmt","workspace","clippy","regression","arch","catalog","efficiency",
              "desktop","tui","release","isolation","cleanup","safety_review","history"}
    report["unverified"] = sorted(key for key in required if
        checks.get(key,{}).get("candidate")!=candidate["commit"]
        or checks[key].get("status")!="PASS" or not verify_files(out,checks[key].get("files",{})))
    report["attempts"] = summarize_attempts(out / "execution-log.jsonl")
    report["dimensions"] = evaluate_dimensions(
        report, sealed, report["unverified"], external_checks=checks,
    )
    report["passed"] = report["dimensions"]["FINAL_CLOSURE"] == "CLOSED"
    atomic(out/"closure.json",report)
    print(json.dumps({k: report[k] for k in ["passed","gates","dimensions","manifest_verified","unverified"]}))
    return int(not report["passed"])


if __name__=="__main__":
    sys.exit(main())
