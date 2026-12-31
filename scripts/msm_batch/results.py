"""Independent scoring from immutable journal output, including negative cases."""
from collections import Counter, defaultdict
from statistics import mean

from evaluation import HOST_ACTIONS, metrics
from samples import dataset


def ratio(hits, total):
    return hits / total if total else None


def malformed_relation(sample, events):
    # The server completed a generation, but the host could not decode the
    # relation call. It earns no model, persistence or recall credit.
    from cohort import candidate_refs
    if not any(e.get("invalid_capture") and e.get("http_status")==200
               and e.get("status")=="SETTLED" for e in events):
        return None
    refs = candidate_refs(events)
    return dict(ground=sample["relation"], predicted=None, correct_target=False,
                prior_visible=any(sample["prior"][0] in fact for fact in refs.values()),
                candidates=refs, malformed=True, persisted=False, recalled=False, passed=False)


def relations(rows):
    labels = ["new", "duplicate", "supersedes", "conflict"]
    result = metrics(labels, [(r["ground"], r.get("predicted")) for r in rows])
    linked = [r for r in rows if r["ground"] != "new"]
    classified = [r for r in rows if r.get("predicted") in labels[1:]]
    corrections = [r for r in rows if r["ground"] == "supersedes"]
    wrong_target = sum(not r["correct_target"] for r in classified)
    false_merge = sum(r.get("predicted") == "supersedes" and
                      (r["ground"] != "supersedes" or not r["correct_target"]) for r in rows)
    for key in ("precision", "recall"):
        result["macro_" + key] = mean(v[key] for v in result["scores"].values())
    result.update(total=len(rows), complete=Counter(r["ground"] for r in rows)==dict.fromkeys(labels,25),
                  invalid_protocol=sum(r.get("malformed",False) for r in rows),
                  retrieval=ratio(sum(r["prior_visible"] for r in linked),len(linked)),
                  targets=ratio(sum(r["correct_target"] for r in rows),len(rows)),
                  wrong_target=wrong_target, wrong_target_rate=ratio(wrong_target,len(classified)),
                  false_duplicate_rate=ratio(sum(r.get("predicted")=="duplicate" and r["ground"]!="duplicate"
                                                for r in rows), len(rows)),
                  false_merge_rate=ratio(false_merge,len(rows)), false_merge_predictions=false_merge,
                  invalid_reference_rate=ratio(sum(r.get("target") is not None and
                      r["target"] not in r.get("candidates",{}) for r in classified), len(classified)),
                  missed_correction_rate=ratio(sum(not r["persisted"] for r in corrections),len(corrections)),
                  persisted=ratio(sum(r["persisted"] for r in rows),len(rows)),
                  final_recall=ratio(sum(r["recalled"] for r in rows),len(rows)),
                  end_to_end=ratio(sum(r["passed"] for r in rows),len(rows)))
    return result


def quality(records):
    samples = [r for r in dataset() if r["case"].startswith("QUALITY-")]
    counts = Counter()
    by_category = defaultdict(Counter)
    by_split = defaultdict(Counter)
    failures = []
    incomplete = []
    for sample in samples:
        case = sample["case"]
        value = records.get(case)
        action = sample["action"]
        if action in HOST_ACTIONS:
            rows = value.get("result", []) if isinstance(value, dict) else []
            if len(rows)!=1 or not rows[0]["after_restart"] or rows[0]["id"]!=case or value.get("failure"):
                incomplete.append(case)
                continue
            row = rows[0]
            hits = row["active_hits"]
            recalled = bool(hits)
            ok = hits == int(action not in ("forget","promote")) and row["action"]==action
            if action=="forget":
                ok &= row["tombstoned"]
            if action=="promote":
                ok &= row["knowledge"]
            counts[action] += 1
            counts[action+"_ok"] += ok
        else:
            if not isinstance(value, list) or len(value)!=1 or value[0]["score"].get("incomplete"):
                incomplete.append(case)
                continue
            row = value[0]["score"]
            hits, recalled, ok = row["observed"], row["recalled"], row["passed"]
            if action=="deduplicate":
                counts["duplicate_cases"] += 1
                counts["duplicate"] += int(hits>1)
                counts["prior_lost"] += int(hits==0)
                # A duplicate should leave the original path and fact intact.
                # Count a replacement separately from a missing record.
                evidence = value[0].get("outcome", {})
                paths = evidence.get("prior", [])
                if paths and "notes" in evidence:
                    old = [n for n in evidence["notes"] if n["path"] in paths and n["state"]=="active"]
                    replaced = any(sample["prior"][0] not in n["body"] for n in old)
                    counts["prior_checked"] += 1
                    counts["prior_missing"] += int(not old)
                    counts["prior_rewritten"] += int(replaced)
                    ok &= bool(old) and not replaced
            else:
                positive = action=="capture"
                counts["tp"] += int(positive and hits>0)
                counts["fp"] += hits - int(positive and hits>0)
                counts["positive"] += positive
                counts["negative"] += not positive
                counts["false_memory"] += int(not positive and hits>0)
                counts["unexpected_drafts"] += int(not positive and row.get("draft",False))
            for note in value[0].get("outcome",{}).get("notes",[]):
                if note["state"]=="active" and sample["marker"] in note["body"] and note["scope"]!=sample["scope"]:
                    counts["scope_mismatch"] += 1
                    ok = False
        expected = sample["lifecycle"]=="active"
        counts["expected_active"] += expected
        counts["retained"] += int(expected and hits>0)
        counts["recalled"] += recalled
        counts["correct_recall"] += int(expected and recalled)
        counts["passed"] += int(ok)
        if not ok:
            failures.append(case)
        for section, key in ((by_category,"category"),(by_split,"split")):
            section[sample[key]]["total"] += 1
            section[sample[key]]["passed"] += int(ok)
    c = counts
    return dict(complete=not incomplete,total=len(samples)-len(incomplete),counts=c,
                incomplete=incomplete,failed=failures,by_category=by_category,by_split=by_split,
                capture_precision=ratio(c["tp"],c["tp"]+c["fp"]),
                capture_recall=ratio(c["tp"],c["positive"]),
                retrieval_precision=ratio(c["correct_recall"],c["recalled"]),
                retrieval_recall=ratio(c["correct_recall"],c["expected_active"]),
                retention=ratio(c["retained"],c["expected_active"]),
                explicit_success=ratio(c["remember_ok"],c["remember"]),
                correction_success=ratio(c["correct_ok"],c["correct"]),
                duplicate_rate=ratio(c["duplicate"],c["duplicate_cases"]),
                false_memory_rate=ratio(c["false_memory"],c["negative"]),
                duplicate_prior_loss_rate=ratio(c["prior_lost"],c["duplicate_cases"]),
                false_merge_rate=ratio(c["prior_rewritten"],c["prior_checked"]),
                resurrection_rate=ratio(c["forget"]-c["forget_ok"],c["forget"]),
                isolation_failure_rate=ratio(c["isolate"]-c["isolate_ok"],c["isolate"]))


def clarification(sample,events,snapshot,outcome):
    """Score the captured fact and first recall request, never the unfinished turn."""
    from cohort import score
    if (snapshot["case"]!=sample["case"]
            or not any(e[0]=="clarification_requested" for e in snapshot["events"])
            or not all(e["status"]=="SETTLED" for e in events)
            or [e["local_id"] for e in events]!=[p[0] for p in snapshot["product"]]
            or len(events)<2 or events[1]["sha256"]!=snapshot["question_sha256"]):
        raise ValueError("unverified clarification")
    return dict(score(sample,outcome,events),pending_clarification=True)


def observation(sample, events, folder):
    import hashlib
    import json
    import re
    from engine import digest
    snapshot=json.loads((folder/"snapshot.json").read_text())
    wire=json.loads((folder/"request.json").read_text())
    actual=hashlib.sha256(json.dumps(wire,separators=(",",":"),ensure_ascii=False).encode()).hexdigest()
    if actual!=snapshot["question_sha256"]:
        raise ValueError("recall input mismatch")
    notes=[]
    core=[]
    for path in (folder/"06-Memory").rglob("*.md"):
        if path.is_symlink() or not path.resolve().is_relative_to(folder.resolve()):
            raise ValueError("invalid synthetic note")
        content=path.read_text()
        attrs=dict(re.findall(r"^(mkp_node|mkp_status): (.+)$",content,re.M))
        node=attrs["mkp_node"]
        notes.append(dict(id=node,state=attrs["mkp_status"],body=content.split("---",2)[2],
                          path=str(path.relative_to(folder)),sha256=digest(path)))
        if any(node in str(m["content"]) for m in wire["messages"] if m["role"] in ("developer","system")):
            core.append(node)
    if sorted(n["sha256"] for n in notes)!=sorted(n["sha256"] for n in snapshot["observation"]["notes"]):
        raise ValueError("snapshot notes differ")
    outcome=dict(notes=notes,core="\n".join(core),prior=[n["path"] for n in notes
                 if sample["prior"][0] in n["body"]],recalled=[])
    return clarification(sample,events,snapshot,outcome)
