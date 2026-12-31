"""Supplement the paired comparison with a single pass on each historical release."""
import argparse
import json
import hashlib
from pathlib import Path
import re

from engine import ROOT, atomic, digest, git, identity
from journeys import execute
from live import selected_revision
from validation_live import MEMORY, SAMPLES, exercise, roles_perf


def historical_run(checkout, revision, destination, config):
    candidate = identity(checkout)
    if candidate["commit"] != git("rev-parse", revision+"^{commit}") or candidate["worktree"]:
        raise ValueError("historical checkout differs from selected source")
    binary = (checkout/"target/release/leveler").resolve(strict=True)
    version = selected_revision(binary, candidate["commit"])
    destination.mkdir(parents=True, exist_ok=False)
    report = dict(candidate=candidate, version=version, sha256=digest(binary), observations={})
    index = destination/"observed.json"
    atomic(index, report)
    controlled = set(roles_perf.CASES) | set(MEMORY) | set(SAMPLES)
    driver = None
    # A public API change may prevent re-linking a modern test client.
    # Retain those gaps without modifying the historical product.
    for i in [1,2,3,4,5,6,9,10,12,13,15,16,20,23,24,7,8,11,14,17,18,19,21,22]:
        case = f"PERF-{i:02}"
        print(revision,case,flush=True)
        output = destination/case
        if case in controlled:
            if driver is None:
                try:
                    driver = roles_perf.build(binary, destination)
                except (RuntimeError, ValueError, KeyError, FileNotFoundError) as exc:
                    report["driver_error"] = str(exc)
                    report["unavailable"] = sorted(controlled)
                    atomic(index, report)
                    return False
            if case in roles_perf.CASES:
                seed = hashlib.sha256(f"{case}:0".encode()).hexdigest()[:8]
                result = roles_perf.execute(output,config,driver,candidate,case,seed)
            else:
                result = exercise(driver,config,output,candidate,case)
        else:
            result = execute(output,config,binary,candidate,case)
        report["observations"][case] = result
        atomic(index, report)
        if {"401","403","429","no_response"}.intersection(result["http"]):
            raise RuntimeError("provider interrupted the historical comparison")
    return True


def shared_cases(series):
    keys = set.intersection(*(set(arm) for arm in series.values()))
    def comparable(rows):
        return (all(r["passed"] is True and not r["issues"] for r in rows)
                and len({(tuple(map(tuple,r["models"])),r["mode"],r.get("test"),r.get("seed"))
                         for r in rows})==1)
    return [k for k in sorted(keys) if comparable([arm[k] for arm in series.values()])]


def historical_report(root, locations, final, output):
    from comparison_report import CASES, sample, summary
    runs, requests = set(), set()
    arms = {}
    for arm, directory in locations.items():
        index = json.loads((root/directory/"observed.json").read_text())
        rows = {}
        for case, data in index["observations"].items():
            path = root/directory/case
            row = sample(root,path,path,dict(data,candidate=arm,trial=0),runs,requests)
            if row["commit"]!=index["candidate"]["commit"] or index["candidate"].get("worktree"):
                raise ValueError("historical build does not match the observed trial")
            rows[case] = row
        arms[arm] = rows
    current = arms["D"] = {}
    for path in sorted((root/final).rglob("trials.json")):
        folder = path.parent
        if folder.name not in CASES:
            continue
        for data in json.loads(path.read_text()):
            if data["trial"]==0 and data["candidate"]=="FINAL":
                if folder.name in current:
                    raise ValueError("ambiguous final trial zero")
                current[folder.name]=sample(root,folder,folder/"0-FINAL",data,runs,requests)
    common=shared_cases(arms)
    reports = {arm:dict(observed=summary(list(rows.values())), comparable=summary([rows[k] for k in common]),
                        missing=sorted(set(CASES)-rows.keys())) for arm,rows in arms.items()}
    atomic(output/"history.json",dict(common=common,arms=reports,samples=arms))
    lines=["# 同机历史单次对照","",
           "D 使用正式配对的首轮，其他版本每项各执行一次。下表保留全部失败，空白能力用缺项标出。",
           "仅将四方共同成功、模型和模式一致、请求与证据完整的试次纳入共同子集。不同启动时间与并发负载影响耗时。","",
           "|场景|A|B|C|D|","|---|---|---|---|---|"]
    def label(row):
        if not row:
            return "缺项"
        state="通过" if row["passed"] else "失败"
        if row["issues"] and row["passed"]:
            state+="（有缺口）"
        tokens=row["total_tokens"] if row["total_tokens"] is not None else "未知"
        return f'{state} · {row["requests"]} 请求 · {tokens} Token'
    for case,name in CASES.items():
        lines.append("|"+case+" "+name+"|"+"|".join(label(arm.get(case)) for arm in arms.values())+"|")
    lines.extend(["","共同成功的可比场景共 "+str(len(common))+" 项。完整指标和失败项见同目录 history.json。"])
    (output/"history.md").write_text("\n".join(lines)+"\n")


if __name__=="__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--live", required=True, action="store_true")
    parser.add_argument("--config", type=Path, default=Path.home()/".leveler/config.toml")
    args = parser.parse_args()
    if not re.fullmatch("[0-9a-f]{8,40}", args.revision):
        parser.error("pass an unambiguous revision")
    ok = historical_run(ROOT/"target/msm-batch"/("historical-"+args.revision),
                        args.revision,args.out,args.config)
    raise SystemExit(int(not ok))
