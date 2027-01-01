"""Execute and score a fixed, pre-labelled cohort through product entry points."""
import collections
import json
import os
import re
import subprocess
from pathlib import Path

from engine import atomic, build_tests, digest, isolated, run
from samples import SEED, freeze

FROZEN = "55fd78db5a32d12d810f00c9748c6605cb9d65207d9223db26ee358a5e5fa7ab"
HOST_ACTIONS = {"remember", "correct", "isolate", "promote", "forget"}


def fixtures(directory):
    fingerprint, data = freeze()
    if fingerprint != FROZEN:
        raise ValueError("unreviewed changes to the frozen sample set")
    (directory / "cohort.json").write_text(data)
    atomic(directory / "scoring.json", {
        "seed": SEED, "cohort_sha256": fingerprint, "scorer_sha256": digest(Path(__file__)),
        "host_actions": sorted(HOST_ACTIONS), "macro_f1": .90, "capture_precision": .95,
        "capture_recall": .90, "forbidden_mutations": 0})
    return json.loads(data)


def rust_binary(journal, package, target):
    row = {"package": package, "target": target}
    return build_tests([row], journal.directory / "build.log")[package, target]


def host_quality(journal, cohort):
    binary, cwd = rust_binary(journal, "leveler-mindspace", "msm_quality")
    signature = digest(binary)
    for sample in cohort:
        case = sample["case"]
        journal.save(case, "RUNNING", external=False)
        with isolated() as (_, env):
            env["LEVELER_MSM_CASE"] = json.dumps(sample, ensure_ascii=False)
            code, result = run([binary, "--ignored", "--exact", "apply_quality_case", "--nocapture"],
                               cwd=cwd, env=env)
        reports = [json.loads(line[12:]) for line in result.splitlines() if line.startswith("MSM_QUALITY ")]
        success = (code == 0 and "1 passed; 0 failed; 0 ignored" in result and len(reports) == 1
                   and reports[0]["id"] == case and reports[0]["after_restart"])
        journal.record(case, success, json.dumps({"binary": signature, "cohort": FROZEN,
                       "result": reports, "failure": result if not success else None}, ensure_ascii=False))


def month(journal, selected):
    binary, cwd = rust_binary(journal, "leveler-app", "msm_memory_dream")
    with isolated() as (_, env):
        code, log = run([binary, "--exact", "month::month_of_personal_memory", "--nocapture"],
                        cwd=cwd, env=env, timeout=360)
    (journal.directory / "month.log").write_text(log)
    data = [json.loads(s.removeprefix("MSM_DAY ")) for s in log.splitlines() if s.startswith("MSM_DAY ")]
    expected = [f"SIM-D{i:02}" for i in range(1,31)]
    complete = (code == 0 and [d["id"] for d in data] == expected and "1 passed; 0 failed" in log)
    for case in selected:
        journal.record(case, complete, json.dumps(next((d for d in data if d["id"] == case),
                                                      {"incomplete": True})))


def metrics(labels, decisions):
    matrix = {label: collections.Counter() for label in labels}
    for expected, actual in decisions:
        matrix[expected][actual if actual in labels else "unknown"] += 1
    scores = {}
    for label in labels:
        tp = matrix[label][label]
        predicted = sum(row[label] for row in matrix.values())
        total = sum(matrix[label].values())
        scores[label] = dict(precision=tp / predicted if predicted else 0, recall=tp / total if total else 0,
                             f1=2*tp / (total + predicted) if total + predicted else 0)
    return dict(matrix=matrix, scores=scores, macro_f1=sum(v["f1"] for v in scores.values())/len(labels))
