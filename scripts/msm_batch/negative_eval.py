"""Measure candidate-level R07 negative/ambiguous retrieval metrics."""
import argparse
import json
from pathlib import Path
import sys

from engine import atomic, build_tests, identity
from retrieval import BRIEF_ID, exercise
from negative_cases import CATEGORIES, FROZEN, digest as dataset_digest, generate

TEST = "mindspace::memory::retrieval_benchmark::msm_retrieval_benchmark"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--test-binary", type=Path)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(mode=0o700, parents=True, exist_ok=True)
    if (out / "cases.json").exists():
        parser.error("supply a new output directory")
    dataset = generate()
    if dataset_digest(dataset) != FROZEN:
        raise RuntimeError("unreviewed change to negative fixture")
    atomic(out / "cases.json", dataset)
    binary = args.test_binary.resolve(strict=True) if args.test_binary else build_tests(
        [{"package": "leveler-app", "target": "lib"}], out / "build.log")["leveler-app", "lib"][0]
    rows = exercise(binary, dataset, out)
    by_id = {node_id: key for key, node_id in rows[0]["node_ids"].items()}
    results = []
    for case, raw in zip(dataset["cases"], rows[1:-1], strict=True):
        assert case["id"] == raw["id"]
        found = [by_id.get(m.group(1), "unmapped:" + m.group(1))
                 for m in BRIEF_ID.finditer(raw.get("brief") or "")]
        results.append({"id": case["id"], "category": case["category"], "query": case["query"],
                        "candidate_count": len(found), "empty": not found, "tokens": raw["tokens"]})
    summary = {
        "cases": len(results),
        "empty_cases": sum(row["empty"] for row in results),
        "no_result_accuracy": sum(row["empty"] for row in results) / len(results),
        "irrelevant_candidate_rate": sum(row["candidate_count"] > 0 for row in results) / len(results),
        "by_category": {
            category: {
                "cases": sum(row["category"] == category for row in results),
                "empty": sum(row["empty"] for row in results if row["category"] == category),
                "candidate_cases": sum(row["candidate_count"] > 0 for row in results if row["category"] == category),
            } for category in CATEGORIES
        },
        "dataset_sha256": FROZEN,
        "model_requests": 0,
    }
    summary.update(identity())
    with (out / "results.jsonl").open("w") as handle:
        for row in results:
            handle.write(json.dumps(row, ensure_ascii=False) + "\n")
    atomic(out / "summary.json", summary)
    print(json.dumps({k: v for k, v in summary.items() if not isinstance(v, dict)}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
