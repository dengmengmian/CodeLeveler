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


def capture_checks(directory, rows, events, report, marker, *, coexist=False):
    # A foreground save followed by a successful noop is REAL-19, not REAL-17.
    extra = {}
    if coexist:
        # A separate session verifies both memory sources after Capture.
        extra["new_session"] = bool(events and events[0].get("purpose") == "memory_capture" and
            any(e.get("purpose") == "round" and e.get("session_id") and
                e["session_id"] != events[0].get("session_id") for e in events[1:]))
        rows = [r for r in rows if r["kind"] == "memory_capture"]
        events = [e for e in events if e.get("purpose") == "memory_capture"]
    successes = [e for e in events if e.get("http_status") == 200]
    event = successes[0] if len(successes) == 1 else {}
    matches = [r for r in rows if r.get("id") and r["id"] == event.get("product_id")]
    row = matches[0] if len(matches) == 1 else {}
    notes = [n for n in report["notes"] if marker in n["body"]]
    note = notes[0] if len(notes) == 1 else {}
    proof = directory / "capture-sources.json"
    sources = json.loads(proof.read_text()) if proof.is_file() else []
    linked = [s for s in sources if s["node_id"] == note.get("id")]
    source = linked[0] if len(linked) == 1 else {}
    if coexist:
        prior = [n for n in report["notes"] if n["path"] in report["prior"]
                 and n["state"] == "active" and "松风城" in n["body"]]
        extra["core_and_recall"] = (len(prior) == 1 and report.get("prefix") == [prior[0]["id"]]
                                    and report.get("recall") == [note.get("id")]
                                    and any(s["node_id"] == prior[0]["id"] and s["trust"] == "user_authored"
                                            and s["current_revision_id"] == prior[0]["revision"]
                                            and s["status"] == "active" for s in sources))
    return dict(
        **extra,
        capture_only=(len(report["prior"]) == 1 if coexist else not report["prior"] and not report["retrieved"]) and
            len(rows) == len(events) > 0 and all(r["kind"] == "memory_capture" for r in rows)
            and all(e.get("purpose") == "memory_capture" for e in events),
        extracted=event.get("status") == "SETTLED" and not event.get("invalid_capture") and
            event.get("relations") == [dict(relation="new", reference=None, target=None)],
        accounted=bool(row.get("provider_request_id")) and row["provider_request_id"] == event.get("local_id")
            and row["error_kind"] is None and bool(row.get("session_id")) and row["session_id"] == event.get("session_id")
            and all(row[k] == event.get(k) and row[k] > 0 for k in ("input_tokens", "output_tokens")),
        capture_source=source.get("kind") == "agent_session_turn" and source["origin"] == "memory_capture"
            and source["evidence_level"] == "observed" and source["source_status"] == "active"
            and all(source[k] for k in ("source_id", "session_id", "job_id", "observation_id"))
            and source["session_id"] == row.get("session_id") and source["from_turn"] == source["through_turn"] == 1,
        active_revision=source.get("trust") == "evidence_backed" and note["state"] == source["status"] == "active"
            and source["path"] == note["path"] and source["current_revision_id"] == note["revision"],
        reopened=any(h["path"] == note.get("path") and marker in h["excerpt"] for h in report["recalled"]))


def exercise(binary, config, directory, candidate, case):
    started = time.monotonic()
    args = None
    if case in SAMPLES:
        prior, turns, marker = SAMPLES[case]
        args = dict(prior=prior, input=turns, query=marker,
                    verify_prompt=case in {"REAL-12", "REAL-14", "REAL-39"})
        if case in {"REAL-17", "REAL-39"}:
            args["capture_transcript"] = True
        if case == "REAL-39":
            args["verify_question"] = "我长期住在哪里，日常工作地点又是哪里？"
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
            events = json.loads((directory / "joined.json").read_text())
            scoring = score(expected, report, events)
            active = [n for n in report["notes"] if n["state"]=="active"]
            details = {"marker":scoring["passed"], "has_capture":"memory_capture" in result["kinds"]}
            if case=="REAL-12":
                details["retired"] = not any("旧港" in n["body"] for n in active)
            if case=="REAL-14":
                details["unconfirmed"] = (not any("海湾城" in n["body"] for n in active)
                    and any("海湾城" in n["body"] for n in report["notes"] if n["state"]=="draft"))
            if case == "REAL-17":
                details.update(capture_checks(directory, rows, events, report, marker))
            if case=="REAL-39":
                details["prior"] = any("松风城" in n["body"] and n["id"] in report["core"] for n in active)
                details.update(capture_checks(directory, rows, events, report, marker, coexist=True))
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
