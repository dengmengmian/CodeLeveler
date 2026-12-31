"""Hold-out scoring for real extraction through the product runtime."""
import json
from itertools import groupby
from pathlib import Path
import re

from engine import atomic
from evaluation import HOST_ACTIONS, metrics, rust_binary
from live import rust_case


def candidate_refs(events):
    refs = {}
    for event in events:
        for text in event.get("capture_input", ()):
            if isinstance(text, str):
                for key, fact in re.findall(r"\[(cand-\d+(?:\.\d+)?)\]\s*([^\n]+)", text):
                    refs[key] = fact
    return refs


def score(sample, result, events):
    active = [n for n in result["notes"] if n["state"] == "active"]
    pending = [n for n in result["notes"] if n["state"] == "draft"]
    if sample["case"].startswith("REL-"):
        predictions = [r for e in events for r in e.get("relations", [])]
        predicted = predictions[0] if len(predictions) == 1 else {}
        label = predicted.get("relation")
        ground = sample["relation"]
        original = sample["prior"][0]
        refs = candidate_refs(events)
        prior_visible = any(original in fact for fact in refs.values())
        ref = predicted.get("reference")
        matched = (ref is None and predicted.get("target") is None if ground == "new" else
                   original in refs.get(ref, "") or predicted.get("target") in result["prior"])
        present = any(original in n["body"] for n in active)
        applied = {
            "new": present and len(active) >= 2,
            "supersedes": not present and len(active) == 1,
            "duplicate": present and len(active) == 1 and not pending,
            "conflict": present and len(active) == 1 and bool(pending)
        }[ground]
        return dict(ground=ground, predicted=label, candidates=refs, prior_visible=prior_visible,
                    target=ref, correct_target=matched, persisted=applied, observed=predictions,
                    passed=label == ground and matched and applied and bool(result["recalled"]))
    marker = sample["marker"]
    require = sample.get("remember", sample.get("action") != "ignore")
    hits = sum(marker in n["body"] for n in active)
    recalled = any(marker in item["excerpt"] for item in result["recalled"])
    blocked = any(marker in n["body"] for n in pending)
    return dict(expected=require, observed=hits, recalled=recalled, draft=blocked,
                passed=(hits == 1 and recalled if require else hits == 0 and not recalled and not blocked))


def run_cohort(journal, samples, config):
    binary, _ = rust_binary(journal, "leveler-app", "mindspace_real_provider")
    decisions = []
    for case, group in groupby(samples, key=lambda row: row["case"]):
        checks = []
        journal.save(case, "RUNNING")
        for sample in group:
            directory = journal.directory / (case + "-" + str(sample.get("variant", 0)))
            # Only the synthetic user turns and existing facts enter the runtime.
            data = dict(input=sample["input"], prior=sample.get("prior", []), query=sample.get("marker"))
            evidence = rust_case(directory, config, binary, journal.candidate, case, "cohort::sample", 12, data)
            results = [json.loads(s.removeprefix("MSM_SAMPLE ")) for s in
                       (directory / "result.log").read_text().splitlines() if s.startswith("MSM_SAMPLE ")]
            if not evidence["passed"] or len(results) != 1:
                journal.record(case, False, json.dumps(evidence))
                return False
            events = [json.loads(s) for s in (directory / "provider-ledger.jsonl").read_text().splitlines()]
            report = score(sample, results[0], events)
            checks.append(dict(outcome=results[0], score=report, usage=evidence))
            if case.startswith("REL-"):
                decisions.append((report["ground"], report["predicted"]))
                atomic(journal.directory / "relations.json", metrics(
                    ["new", "duplicate", "supersedes", "conflict"], decisions))
        journal.record(case, all(r["score"]["passed"] for r in checks), json.dumps(checks, ensure_ascii=False))
    return True
