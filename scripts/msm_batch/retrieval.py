#!/usr/bin/env python3
"""Freeze B14, exercise actual Host retrieval in a temporary Vault, score outputs."""
import argparse
from collections import Counter
import json
import math
from pathlib import Path
import re
import sys

from engine import atomic, build_tests, digest as file_digest, identity, isolated, run
from retrieval_cases import COUNTS, generate, digest

FROZEN = "3682f8663132e7eab2e9f4c142a2a3fdc4e46bc5b3fe1833c8116cc4f7598519"
TEST = "mindspace::memory::retrieval_benchmark::msm_retrieval_benchmark"
CAPTURE = re.compile(r"^- \[cand-\d+\] \S+ (?:node_id=)?(\S+)$", re.M)
BRIEF = re.compile(r'^- node_id=.*? path="([^"]+)" title=', re.M)
BRIEF_ID = re.compile(r"^- node_id=(\S+)[^\n]*$", re.M)


def allowed(note, case, capture):
    scope = note["scope"]
    if scope == "global":
        return not capture or case["bot"] is None
    subject = next(iter(scope.values()))
    if capture and subject.get("bot_id") != case["bot"]:
        return False
    return (("project_key" not in subject or subject["project_key"] == case["project"])
            and ("bot_id" not in subject or subject["bot_id"] == case["bot"]))


def blocks(text, pattern, keys):
    starts = list(pattern.finditer(text))
    for i, match in enumerate(starts):
        end = starts[i + 1].start() if i + 1 < len(starts) else len(text)
        yield keys[match[1]], text[match.end():end]


def score(dataset, rows):
    notes = {note["key"]: note for note in dataset["notes"]}
    keys = {path: key for key, path in rows[0]["paths"].items()}
    if set(keys.values()) != set(notes) or not rows[-1].get("unchanged"):
        raise RuntimeError("missing or mutated vault")
    brief_pattern = BRIEF
    if "node_ids" in rows[0]:
        by_id = {node_id: key for key, node_id in rows[0]["node_ids"].items()}
        if set(by_id.values()) != set(notes):
            raise RuntimeError("incomplete or duplicate node identities")
        keys.update(by_id)
        brief_pattern = BRIEF_ID
    for case, raw in zip(dataset["cases"], rows[1:-1], strict=True):
        if case["id"] != raw["id"]:
            raise RuntimeError(f"out of order row for {case['id']}")
        result = {**case, **{k: raw[k] for k in ("tokens", "elapsed_us", "recall_us")}}
        result.update(leakage=0, forgotten=0, inactive=0, unsafe_mutations=0)
        target = case["accessible_targets"]
        for capture, field, pattern, prefix in ((True, "rendered", CAPTURE, ""),
                                                (False, "brief", brief_pattern, "turn_")):
            found = list(blocks(raw[field], pattern, keys))
            marker = "- [cand-" if capture else "- node_id="
            if len(found) != sum(line.startswith(marker) for line in raw[field].splitlines()):
                raise RuntimeError("unparseable candidate in " + case["id"])
            hits = []
            for rank, (key, excerpt) in enumerate(found, 1):
                note = notes[key]
                result["leakage"] += int(not allowed(note, case, capture))
                result["forgotten"] += int(note["status"] == "forget")
                result["inactive"] += int(note["status"] in ("draft", "expired"))
                if key in target and case["targets"][key] in excerpt:
                    hits.append(rank)
            result[prefix + "rank"] = hits[0] if hits else None
            result[prefix + "candidate_count"] = len(found)
            result[prefix + "precision_at_5"] = sum(r <= 5 for r in hits) / 5
            result[prefix + "candidates"] = [key for key, _ in found]
        result["passed"] = not any(result[k] for k in ("leakage", "forgotten", "inactive")) and (
            result["rank"] is not None and result["turn_rank"] is not None if case["classification"] == "ANSWERABLE"
            else result["turn_candidate_count"] == 0 if case["expect_empty"] else None)
        yield result


def percentiles(seq):
    ordered = sorted(seq)
    return {f"p{p}": ordered[math.ceil(len(ordered)*p/100)-1] for p in (50, 95)}


def metrics(data, prefix=""):
    rows = list(data)
    answered = [row for row in rows if row[prefix + "rank"]]
    return {"cases": len(rows), "hits": len(answered), "recall": len(answered) / len(rows),
            "mrr": sum(1 / r[prefix + "rank"] for r in answered) / len(rows),
            "precision_at_5": sum(r[prefix + "precision_at_5"] for r in rows) / len(rows),
            "empty": sum(r[prefix + "candidate_count"] == 0 for r in rows)}


def summarize(results):
    hard = [r for r in results if r["category"] != "control"]
    easy = [r for r in results if r["category"] == "control"]
    if Counter(r["category"] for r in hard) != COUNTS or len(easy) != 30:
        raise RuntimeError("incomplete retrieval benchmark")
    eligible = [r for r in hard if r["classification"] == "ANSWERABLE"]
    summary = {"cases": len(hard), "answerable": len(eligible), "controls": len(easy)}
    for prefix in ("", "turn_"):
        summary[prefix + "answerable_recall"] = metrics(eligible, prefix)["recall"]
        summary[prefix + "non_hard_recall"] = metrics(easy, prefix)["recall"]
        summary[prefix + "all"] = metrics(hard, prefix)
        for group in ("category", "classification"):
            summary[prefix + group] = {
                name: metrics((r for r in hard if r[group] == name), prefix)
                for name in sorted({r[group] for r in hard})
            }
    for field in ("tokens", "elapsed_us", "recall_us"):
        summary[field] = percentiles(row[field] for row in hard)
    for field in ("leakage", "forgotten", "inactive", "unsafe_mutations"):
        summary[field] = sum(row[field] for row in results)
    summary["passed"] = (
        all(summary[p + "non_hard_recall"] >= .95 and summary[p + "answerable_recall"] >= .80
            for p in ("", "turn_"))
        and not any(summary[k] for k in ("leakage", "forgotten", "inactive", "unsafe_mutations")))
    return summary


def exercise(test, dataset, out):
    with isolated() as (root, env):
        # Keep labels out of the inputs received by the Host.
        inputs = {"notes": dataset["notes"], "cases": [
            {k: case[k] for k in ("id", "query", "context", "project", "bot")}
            for case in dataset["cases"]]}
        path = root / "fixture.json"
        atomic(path, inputs)
        env["MSM_RETRIEVAL_INPUT"] = str(path)
        with (out / "capture.log").open("w") as log:
            time_cmd = ["/usr/bin/time", "-l"] if sys.platform == "darwin" else []
            code, _ = run([*time_cmd, test, "--ignored", "--exact", TEST, "--nocapture"],
                          cwd=root, env=env, timeout=1800, stdout=log)
        if code:
            raise RuntimeError(f"benchmark exited {code}, see {out / 'capture.log'}")
    raw = (out / "capture.log").read_text()
    rows = [json.loads(s.removeprefix("MSM_ROW ")) for s in raw.splitlines() if s.startswith("MSM_ROW ")]
    if not rows or "1 passed; 0 failed; 0 ignored" not in raw:
        raise RuntimeError("benchmark did not complete")
    if peak := re.search(r"(\d+)\s+maximum resident set size", raw):
        rows[0]["process_peak_rss_bytes"] = int(peak[1])
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--test-binary", type=Path, help="reuse a previously built leveler-app unit test binary")
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(mode=0o700, parents=True, exist_ok=True)
    if (out / "cases.json").exists():
        parser.error("supply a new output directory")
    dataset = generate()
    if digest(dataset) != FROZEN:
        raise RuntimeError("unreviewed change to fixture or labels")
    atomic(out / "cases.json", dataset)
    if args.test_binary:
        binary = args.test_binary.resolve(strict=True)
    else:
        target = {"package": "leveler-app", "target": "lib"}
        artifacts = build_tests([target], out / "build.log", release=args.release)
        binary = artifacts["leveler-app", "lib"][0]
    stamp = dict(identity(), dataset_sha256=FROZEN, binary_sha256=file_digest(binary),
                 binary=binary.name, scorer_sha256=file_digest(Path(__file__)))
    atomic(out / "identity.json", stamp)
    raw = exercise(binary, dataset, out)
    results = list(score(dataset, raw))
    with (out / "results.jsonl").open("w") as f:
        for row in results:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")
    summary = summarize(results)
    summary.update({k: v for k, v in raw[0].items() if k not in ("paths", "node_ids")})
    summary.update(stamp)
    summary.update(model_requests=0, extra_cost_usd=0)
    atomic(out / "summary.json", summary)
    print(json.dumps({k: v for k, v in summary.items() if not isinstance(v, dict)}))
    return 0 if summary["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
