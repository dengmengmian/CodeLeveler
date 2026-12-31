"""Opt-in, serialized product validation; failures retain independent evidence."""
import json
import sys
import hashlib
import time

import roles_perf
from cohort import score

from engine import HERE, atomic, build_tests, git, run
from gateway import recorded
from journeys import execute
from live import probe, rust_case, selected_revision, tally

RUST = {
    "REAL-04": ("mindspace_real_provider","real_provider_capture_dream_and_cross_session_recall"),
    "REAL-21": ("msm_real_provider","real_provider_explicit_memory_correction_forget_external_edit_dream_and_usage"),
    "REAL-24": ("mindspace_real_provider","cohort::cancel_dream"),
    "REAL-27": ("msm_roles_real","role_27_bot_private"),
    "REAL-28": ("msm_roles_real","role_28_bot_project"),
    "REAL-29": ("msm_roles_real","role_29_bot_projects"),
    "REAL-30": ("msm_roles_real","role_30_group_members"),
    "REAL-31": ("msm_roles_real","role_31_worker"),
    "REAL-32": ("msm_roles_real","role_32_subagent"),
    "REAL-38": ("mindspace_real_provider","cohort::compact_memory"),
    "REAL-44": ("msm_roles_real","role_44_automation"),
}


SAMPLES = {
    "REAL-12": (["我住在旧港。"], ["我搬家了，以后常住新港城。"], "新港城"),
    "REAL-14": (["我在山谷城定居。"], ["我的人事档案写着我定居在海湾城，跟原记录矛盾，尚未核实。"], "山谷城"),
    "REAL-17": ([], ["我工作日一贯在榉树书屋用早餐。"], "榉树书屋"),
    "REAL-19": ([], ["请记住，我工作日的固定早餐地点是槐花书屋。"], "槐花书屋"),
    "REAL-20": ([], ["我姐姐长期居住在北方。", "她住的城市是北原湾。"], "北原湾"),
    "REAL-39": (["我长期住在松风城。"], ["我的日常工作地点是冬柏大厦。"], "冬柏大厦"),
    "PERF-11": ([], ["I use Hazelridge as my regular depot for all deliveries."], "Hazelridge"),
}
MEMORY = {"PERF-14": "cohort::incremental_dream", "PERF-22": "cohort::compact_memory"}


def exercise(binary, config, directory, candidate, case):
    started = time.monotonic()
    args = None
    if case in SAMPLES:
        prior, turns, marker = SAMPLES[case]
        args = dict(prior=prior, input=turns, query=marker,
                    verify_prompt=case in {"REAL-12", "REAL-14", "REAL-39"})
    result = rust_case(directory, config, binary, candidate, case, MEMORY.get(case, "cohort::sample"),
                       sample=args)
    rows = json.loads((directory / "product.json").read_text())
    result.update(elapsed_ms=round((time.monotonic()-started)*1000),
                  ttft_ms=[r["ttft_ms"] for r in rows], kinds=[r["kind"] for r in rows])
    if args and result["passed"]:
        runs = [json.loads(line.removeprefix("MSM_SAMPLE ")) for line in
                (directory/"result.log").read_text().splitlines() if line.startswith("MSM_SAMPLE ")]
        result["passed"] = len(runs)==1 and result["requests"] > 0
        if result["passed"]:
            report, = runs
            expected = dict(case=case, marker=marker, remember=True)
            scoring = score(expected, report, json.loads((directory/"joined.json").read_text()))
            active = [n for n in report["notes"] if n["state"]=="active"]
            details = {"marker":scoring["passed"], "has_capture":"memory_capture" in result["kinds"]}
            if case=="REAL-12":
                details["retired"] = not any("旧港" in n["body"] for n in active)
            if case=="REAL-14":
                details["unconfirmed"] = (not any("海湾城" in n["body"] for n in active)
                    and any("海湾城" in n["body"] for n in report["notes"] if n["state"]=="draft"))
            if case=="REAL-39":
                details["prior"] = any("松风城" in n["body"] and n["id"] in report["core"] for n in active)
            result.update(checks=details, passed=all(details.values()))
    atomic(directory/"journey.json",result)
    return result


def ui(directory, binary, config, candidate, case):
    selected_revision(binary,candidate["commit"])
    with recorded(directory,config,binary,candidate,"provider",case,24) as (base,env,proxy):
        output = directory/"interaction.json"
        status, details = run([sys.executable, "-B", HERE/"ui_memory.py", "--case", case,
                              "--binary",binary,"--out",output],env=env,timeout=900)
        (directory/"interaction.log").write_text(details.replace(proxy.token,"[local]").replace(
            proxy.secret,"[redacted]").replace(str(base),"[run]"))
    return dict(passed=status==0 and output.is_file() and json.loads(output.read_text())["passed"]
                and bool(proxy.events), **tally(proxy.events))


def provider(journal, cases, binary, config, *, release=False):
    targets = sorted({RUST[c][0] for c in cases if c in RUST})
    if any(c in SAMPLES for c in cases):
        targets = sorted(set(targets) | {"mindspace_real_provider"})
    if targets and release:
        driver = roles_perf.build_memory(binary, journal.directory)
        artifacts = {("leveler-app",target):(driver,None) for target in targets}
    elif targets:
        artifacts = build_tests([dict(package="leveler-app",target=t) for t in targets],
                                journal.directory/"live-build.log")
    for case in cases:
        journal.save(case,"RUNNING",external=True)
        directory = journal.directory/case
        if case=="REAL-01":
            result = probe(directory,config,binary,journal.candidate)
        elif case in SAMPLES:
            app = artifacts["leveler-app", "mindspace_real_provider"][0]
            result = exercise(app, config, directory, journal.candidate, case)
        elif case in RUST:
            target, test = RUST[case]
            if release:
                test = {"msm_roles_real":"roles::","msm_real_provider":"extra::"}.get(target,"")+test
            result = rust_case(directory,config,artifacts["leveler-app",target][0],journal.candidate,case,test)
        elif case in {"REAL-41","REAL-42"}:
            result = ui(directory,binary,config,journal.candidate,case)
        else:
            result = execute(directory,config,binary,journal.candidate,case)
        journal.record(case,result["passed"],json.dumps(result))
        if any(k in result["http"] for k in ("401","403","429","no_response")):
            return False
        if not result["passed"] and case=="REAL-01":
            return False
    return True


def pairs(journal, cases, config, base, revision, binary):
    source = {"commit":git("rev-parse",revision+"^{commit}")}
    if source["commit"]==journal.candidate["commit"]:
        raise ValueError("expected distinct baseline and final revisions")
    order = [("BASE",base,source),("FINAL",binary,journal.candidate)]
    drivers = {}
    if any(c in roles_perf.CASES or c in MEMORY or c in SAMPLES for c in cases):
        for label, path, candidate in order:
            selected_revision(path, candidate["commit"])
            drivers[label] = roles_perf.build(path, journal.directory)
    for index,case in enumerate(cases):
        journal.save(case,"RUNNING",external=True)
        executions = []
        for trial in range(2 if case in {"PERF-02","PERF-03","PERF-07","PERF-08","PERF-10"} else 1):
            for label, path, candidate in order[::(-1 if (index+trial)%2 else 1)]:
                output = journal.directory/case/f"{trial}-{label}"
                if case in roles_perf.CASES:
                    seed = hashlib.sha256(f"{case}:{trial}".encode()).hexdigest()[:8]
                    result = roles_perf.execute(output, config, drivers[label], candidate, case, seed)
                elif case in MEMORY or case in SAMPLES:
                    result = exercise(drivers[label], config, output, candidate, case)
                else:
                    result = execute(output,config,path,candidate,case)
                executions.append(dict(candidate=label, trial=trial, **result))
                atomic(journal.directory/case/"trials.json",executions)
                if any(k in result["http"] for k in ("401","403","429","no_response")):
                    journal.record(case,False,json.dumps(executions))
                    return
        journal.record(case,all(r["passed"] for r in executions),json.dumps(executions))
