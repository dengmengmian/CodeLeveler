"""Run the frozen 60-case bilingual matrix through the real Host retrieval."""
import argparse
import json
from pathlib import Path
import sys

from engine import atomic, build_tests, identity
from retrieval import BRIEF_ID, exercise
from bilingual_cases import FROZEN, digest as dataset_digest, generate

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
        raise RuntimeError("unreviewed change to bilingual fixture")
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
        hit = case["target"] in found
        results.append({
            "id": case["id"], "category": case["category"], "language": case["language"],
            "query": case["query"], "target": case["expected"], "hit": hit,
            "rank": found.index(case["target"]) + 1 if hit else None,
            "turn_candidate_count": len(found), "tokens": raw["tokens"],
        })
    def rate(subset):
        return sum(row["hit"] for row in subset) / len(subset) if subset else 0.0
    summary = {
        "cases": len(results), "hits": sum(row["hit"] for row in results),
        "recall": rate(results),
        "zh_to_en": rate([row for row in results if row["language"] == "zh_to_en"]),
        "en_to_zh": rate([row for row in results if row["language"] == "en_to_zh"]),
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
