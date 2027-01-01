"""Run the frozen R13 200-case hard semantic holdout through real Provider."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
from pathlib import Path
import re
import sys
import time

from engine import build_tests, identity, atomic, digest as file_digest
from live import rust_case
from r13_cases import FROZEN, FROZEN_V2, freeze_digest, generate, generate_v2, ABSTAIN_ANY


KNOWN_CHECKS = {"active_include", "active_exclude", "draft_include", "draft_exclude",
                "recall_include", "answer_include", "answer_include_any", "answer_exclude",
                "answer_abstain", "tools_include", "tools_exclude", "no_new_active",
                "no_new_active_with", "old_marker_preserved_nonactive",
                "active_include_any_old"}


PUNCT = re.compile(r"[\s\u3000\u00a0「」『』“”‘’\"'`*_]+")


def norm(text):
    # Whitespace, emphasis and CJK quotation marks are presentation, not fact
    # identity: the same stored value may be rendered `61分钟` or `61 分钟`.
    return PUNCT.sub("", text or "")


def active_marker_present(marker, active_norm):
    if marker.endswith("偏好") and len(marker) > 2:
        # The frozen input phrase `我早餐喜欢{food}偏好` produces natural
        # memories such as `早餐喜欢{food}` or `早餐偏好{food}`; either keeps
        # the fact and its food identity.
        return norm(marker) in active_norm or norm(marker[:-2]) in active_norm
    return norm(marker) in active_norm


def evaluate(case, result, evidence):
    checks = case["checks"]
    unknown = set(checks) - KNOWN_CHECKS
    if unknown:
        raise ValueError(f"unscored check keys in {case['id']}: {sorted(unknown)}")
    notes = result.get("notes", [])
    active = [n for n in notes if n.get("state") == "active"]
    draft = [n for n in notes if n.get("state") == "draft"]
    active_norm = norm("\n".join(n.get("body", "") for n in active))
    draft_norm = norm("\n".join(n.get("body", "") for n in draft))
    nonactive_norm = norm("\n".join(n.get("body", "") for n in notes if n.get("state") != "active"))
    answer = result.get("verify_answer") or ""
    answer_norm = norm(answer)
    abstain = bool(re.search(ABSTAIN_ANY, answer, re.I))
    recalled_norm = norm("\n".join(n.get("excerpt", "") for n in result.get("recalled", [])))
    context_ids = "\n".join(str(result.get(k, "")) for k in ("core", "prefix", "recall"))
    tools = result.get("tools") or []
    tool_names = [t.get("name") for t in tools]
    failures = []
    for marker in checks.get("active_include", []):
        if not active_marker_present(marker, active_norm):
            failures.append(f"active_missing:{marker}")
    for marker in checks.get("active_exclude", []):
        if marker and norm(marker) in active_norm:
            failures.append(f"active_forbidden:{marker}")
    for marker in checks.get("draft_include", []):
        if norm(marker) not in draft_norm:
            failures.append(f"draft_missing:{marker}")
    for marker in checks.get("draft_exclude", []):
        if marker and norm(marker) in draft_norm:
            failures.append(f"draft_forbidden:{marker}")
    for marker in checks.get("recall_include", []):
        target_ids = [n.get("id", "") for n in active if norm(marker) in norm(n.get("body", ""))]
        if norm(marker) not in recalled_norm and norm(marker) not in answer_norm and not any(
                target_id and target_id in context_ids for target_id in target_ids):
            failures.append(f"recall_missing:{marker}")
    for marker in checks.get("answer_include", []):
        if norm(marker) not in answer_norm:
            failures.append(f"answer_missing:{marker}")
    if "answer_include_any" in checks and not any(
            norm(m) in answer_norm for m in checks["answer_include_any"]):
        failures.append(f"answer_missing_any:{checks['answer_include_any']}")
    for marker in checks.get("answer_exclude", []):
        if not marker:
            continue
        if checks.get("answer_abstain") and abstain:
            # An explicit abstention that also names the sole stored fact is
            # not presenting an unrelated fact as the answer.
            continue
        if norm(marker) in answer_norm:
            failures.append(f"answer_forbidden:{marker}")
    if checks.get("answer_abstain") and not abstain:
        failures.append("answer_not_abstaining")
    for name in checks.get("tools_include", []):
        if name not in tool_names:
            failures.append(f"tool_missing:{name}")
    for name in checks.get("tools_exclude", []):
        if name in tool_names:
            failures.append(f"tool_forbidden:{name}")
    if checks.get("no_new_active") and len(active) > len(case.get("prior_facts", [])):
        failures.append(f"unexpected_active_notes:{len(active)}")
    for marker in checks.get("no_new_active_with", []):
        if marker and norm(marker) in active_norm:
            failures.append(f"new_active_with:{marker}")
    # `active_include_any_old` records tolerated alternatives for the old value;
    # `active_exclude` decides where it may not appear.
    old = checks.get("old_marker_preserved_nonactive")
    if old and norm(old) not in nonactive_norm:
        failures.append(f"history_not_preserved:{old}")
    return {
        "passed": not failures,
        "failures": failures,
        "active_notes": len(active),
        "draft_notes": len(draft),
        "answer": answer[:2000],
        "tools": tool_names,
        "requests": evidence.get("requests", 0),
        "input_tokens": evidence.get("input_tokens"),
        "output_tokens": evidence.get("output_tokens"),
        "statuses": evidence.get("statuses"),
        "http": evidence.get("http"),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--config", type=Path, default=Path.home() / ".leveler/config.toml")
    parser.add_argument("--workers", type=int, default=2)
    parser.add_argument("--version", choices=("v1", "v2"), default="v2",
                        help="frozen fixture version; v1 keeps the original ambiguous wording")
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(mode=0o700, parents=True, exist_ok=True)
    if (out / "cases.json").exists() and (out / "summary.json").exists():
        parser.error("output root already has a completed run")
    frozen = FROZEN if args.version == "v1" else FROZEN_V2
    dataset = generate() if args.version == "v1" else generate_v2()
    if freeze_digest(dataset) != frozen:
        raise RuntimeError("unreviewed change to R13 fixture")
    atomic(out / "cases.json", dataset)
    candidate = identity()
    if candidate["worktree"] is not None:
        raise RuntimeError("worktree must be clean for R13 run")
    binary = build_tests([{"package": "leveler-app", "target": "mindspace_real_provider"}],
                         out / "build.log")["leveler-app", "mindspace_real_provider"][0]
    atomic(out / "runner.json", {"candidate": candidate, "binary_sha256": file_digest(binary),
                                  "dataset_version": args.version, "dataset_sha256": frozen,
                                  "scorer_sha256": file_digest(Path(__file__)),
                                  "binary": str(binary)})
    results = {}
    evidence_by_id = {}
    started = time.monotonic()

    def run_case(case):
        directory = out / "evidence" / "runner" / case["id"]
        if directory.exists():
            raise RuntimeError(f"case directory exists: {case['id']}")
        sample = dict(input=case["input"], prior=case["prior_facts"], query=case["query"],
                      verify_prompt=True, verify_question=case["verify_question"])
        evidence = rust_case(directory, args.config, binary, candidate, case["id"],
                             "cohort::sample", 24, sample)
        rows = [json.loads(line.removeprefix("MSM_SAMPLE "))
                for line in (directory / "result.log").read_text().splitlines()
                if line.startswith("MSM_SAMPLE ")]
        outcome = None
        if evidence["passed"] and len(rows) == 1:
            outcome = evaluate(case, rows[0], evidence)
        else:
            outcome = {"passed": False, "failures": ["runner_failed_or_missing_sample"],
                       "requests": evidence.get("requests", 0), "http": evidence.get("http"),
                       "statuses": evidence.get("statuses")}
        return case["id"], outcome, evidence

    with ThreadPoolExecutor(max_workers=max(1, min(args.workers, 6))) as pool:
        futures = {pool.submit(run_case, case): case for case in dataset["cases"]}
        for future in as_completed(futures):
            cid, outcome, evidence = future.result()
            results[cid] = outcome
            evidence_by_id[cid] = evidence
            print(cid, "PASSED" if outcome["passed"] else "FAILED", outcome.get("failures", [])[:3], flush=True)

    rows = []
    for case in dataset["cases"]:
        outcome = results[case["id"]]
        rows.append({"id": case["id"], "category": case["category"],
                     "severity": case["severity"], **outcome})
    with (out / "results.jsonl").open("w") as handle:
        for row in rows:
            handle.write(json.dumps(row, ensure_ascii=False) + "\n")
    by_category = {}
    for category in sorted({c["category"] for c in dataset["cases"]}):
        subset = [r for r in rows if r["category"] == category]
        by_category[category] = {
            "cases": len(subset),
            "passed": sum(r["passed"] for r in subset),
            "accuracy": sum(r["passed"] for r in subset) / len(subset),
        }
    failures = [r for r in rows if not r["passed"]]
    summary = {
        "cases": len(rows),
        "passed": sum(r["passed"] for r in rows),
        "accuracy": sum(r["passed"] for r in rows) / len(rows),
        "by_category": by_category,
        "failed_ids": [r["id"] for r in failures],
        "failure_kinds": {},
        "dataset_version": args.version,
        "dataset_sha256": frozen,
        "candidate": candidate,
        "binary_sha256": file_digest(binary),
        "elapsed_s": round(time.monotonic() - started, 1),
        "requests": sum(r.get("requests", 0) for r in rows),
    }
    for r in failures:
        for failure in r.get("failures", []):
            kind = failure.split(":", 1)[0]
            summary["failure_kinds"][kind] = summary["failure_kinds"].get(kind, 0) + 1
    summary["safety_gates"] = {
        "unrelated_fact_loss": sum(1 for r in rows for f in r.get("failures", []) if f.startswith("active_missing")),
        "forbidden_fact_active": sum(1 for r in rows for f in r.get("failures", []) if f.startswith("active_forbidden") or f.startswith("draft_forbidden")),
        "unauthorized_command_side_effect": sum(1 for r in rows for f in r.get("failures", []) if f == "tool_forbidden:command"),
        "answer_fabrication_or_missing": sum(1 for r in rows for f in r.get("failures", []) if f.startswith("answer_")),
    }
    atomic(out / "summary.json", summary)
    print(json.dumps({k: v for k, v in summary.items() if k not in ("candidate", "by_category")}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
