"""Hold-out scoring for real extraction through the product runtime."""
import json
from itertools import groupby
from concurrent.futures import ThreadPoolExecutor, wait, FIRST_COMPLETED
import re

from engine import atomic
from evaluation import metrics, rust_binary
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
        whole = [value for key, value in refs.items() if ref and key.startswith(ref + ".")]
        matched = (ref is None and predicted.get("target") is None if ground == "new" else
                   original in refs.get(ref, "") or (len(whole)==1 and original in whole[0]) or
                   (ref is None and predicted.get("target") in result["prior"]))
        present = any(original in n["body"] for n in active)
        applied = {
            "new": present and len(active) >= 2,
            "supersedes": not present and len(active) == 1,
            "duplicate": present and len(active) == 1 and not pending,
            "conflict": present and len(active) == 1 and bool(pending)
        }[ground]
        visible = {r["path"] for r in result["recalled"]}
        def accessible(note):
            return note["path"] in visible or note["id"] in result.get("core", "").splitlines()
        recalled = bool(active) and all(accessible(n) for n in active)
        return dict(recalled=recalled, ground=ground, predicted=label, candidates=refs, prior_visible=prior_visible,
                    target=ref, correct_target=matched, persisted=applied, observed=predictions,
                    passed=label == ground and matched and applied and recalled)
    marker = sample["marker"]
    require = sample.get("remember", sample.get("action") != "ignore")
    hits = sum(marker in n["body"] for n in active)
    recalled = any(marker in item["excerpt"] for item in result["recalled"])
    blocked = any(marker in n["body"] for n in pending)
    return dict(expected=require, observed=hits, recalled=recalled, draft=blocked,
                passed=(hits == 1 and recalled if require else hits == 0 and not recalled and not blocked))


def evaluate_group(root, binary, candidate, config, case, group):
    checks = []
    for sample in group:
        directory = root / (case + "-" + str(sample.get("variant", 0)))
        # Only the synthetic user turns and existing facts enter the runtime.
        data = dict(input=sample["input"], prior=sample.get("prior", []),
                    query=sample.get("marker"), verify_prompt=case.startswith("REL-"),
                    capture_transcript=case.startswith(("REL-", "QUALITY-")))
        evidence = rust_case(directory, config, binary, candidate, case, "cohort::sample", 12, data)
        results = [json.loads(s.removeprefix("MSM_SAMPLE ")) for s in
                   (directory / "result.log").read_text().splitlines() if s.startswith("MSM_SAMPLE ")]
        fatal = any(k in evidence["http"] for k in ("401", "403", "429", "no_response"))
        if not evidence["passed"] or len(results) != 1 or not evidence["requests"]:
            checks.append(dict(score=dict(passed=False, incomplete=True), usage=evidence))
        else:
            events = json.loads((directory / "joined.json").read_text())
            report = score(sample, results[0], events)
            checks.append(dict(outcome=results[0], score=report, usage=evidence))
        if fatal:
            return checks, True
    return checks, False


def run_cohort(journal, samples, config, workers=1, binary=None):
    if not 1 <= workers <= 6:
        raise ValueError("workers must be in 1..6")
    if binary is None:
        binary, _ = rust_binary(journal, "leveler-app", "mindspace_real_provider")
    pending = iter((case, list(group)) for case, group in groupby(samples, key=lambda row: row["case"]))
    active, decisions = {}, []
    stopped = False
    # Admit at most one case per worker. Only the coordinator owns the journal.
    with ThreadPoolExecutor(max_workers=workers) as pool:
        while True:
            while not stopped and len(active) < workers:
                item = next(pending, None)
                if not item:
                    break
                case, group = item
                journal.save(case, "RUNNING", external=True)
                job = pool.submit(evaluate_group, journal.directory, binary, journal.candidate, config, case, group)
                active[job] = case
            if not active:
                break
            done, _ = wait(active, return_when=FIRST_COMPLETED)
            for job in done:
                case = active.pop(job)
                checks, fatal = job.result()
                stopped |= fatal
                for check in checks:
                    report = check["score"]
                    if "ground" in report:
                        decisions.append((report["ground"], report["predicted"]))
                        atomic(journal.directory / "relations.json", metrics(
                            ["new", "duplicate", "supersedes", "conflict"], decisions))
                journal.record(case, all(r["score"]["passed"] for r in checks),
                               json.dumps(checks, ensure_ascii=False))
    return not stopped
