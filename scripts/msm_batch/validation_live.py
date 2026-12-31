"""Opt-in, serialized product validation; failures retain independent evidence."""
import json
import sys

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


def provider(journal, cases, binary, config):
    targets = sorted({RUST[c][0] for c in cases if c in RUST})
    if targets:
        artifacts = build_tests([dict(package="leveler-app",target=t) for t in targets],
                                journal.directory/"live-build.log")
    for case in cases:
        journal.save(case,"RUNNING",external=True)
        directory = journal.directory/case
        if case=="REAL-01":
            result = probe(directory,config,binary,journal.candidate)
        elif case in RUST:
            target, test = RUST[case]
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
    for index,case in enumerate(cases):
        journal.save(case,"RUNNING",external=True)
        executions = []
        for trial in range(2 if case in {"PERF-02","PERF-03","PERF-07","PERF-08","PERF-10"} else 1):
            for label, path, candidate in order[::(-1 if (index+trial)%2 else 1)]:
                output = journal.directory/case/f"{trial}-{label}"
                result = execute(output,config,path,candidate,case)
                executions.append(dict(candidate=label, trial=trial, **result))
                atomic(journal.directory/case/"trials.json",executions)
                if any(k in result["http"] for k in ("401","403","429","no_response")):
                    journal.record(case,False,json.dumps(executions))
                    return
        journal.record(case,all(r["passed"] for r in executions),json.dumps(executions))
