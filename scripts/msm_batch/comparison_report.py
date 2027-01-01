"""Offline B12 release comparisons. Read durable ledgers without contacting the provider."""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path

from accounting import read_rows, recover
from engine import atomic
from live import tally


SCENARIOS = ("无消息 简单问候 普通问答 文件读取 文件修改 多文件开发 10轮问答 20轮开发 "
             "低价值交流 显式记忆 自动采集 纠正 遗忘 Dream 提升 Agent Bot Group Worker "
             "Subagent Automation 压缩 恢复 个人助理").split()
CASES = {f"PERF-{i:02}": name for i, name in enumerate(SCENARIOS, 1)}
REPEAT = {"PERF-02", "PERF-03", "PERF-07", "PERF-08", "PERF-10"}
ROLES = {"PERF-17", "PERF-18", "PERF-19", "PERF-21"}
CONTROLLED = ROLES | {"PERF-11", "PERF-14", "PERF-22"}
DIRECT = {"PERF-01", "PERF-10", "PERF-12", "PERF-13", "PERF-15"}
KINDS = {"foreground": ("round", "side_question", "semantic_recap"),
         "capture": ("memory_capture",), "dream": ("memory_dream",),
         "assist": ("prompt_suggestion", "away_summary", "advisory"),
         "compaction": ("compaction",)}
TOKENS = ("input_tokens", "cached_input_tokens", "uncached_input_tokens", "output_tokens",
          "reasoning_tokens", "total_tokens")
MEASURES = ("requests", "product_requests", "background_requests", "retries",
            *(k + "_requests" for k in KINDS), *TOKENS, "tool_calls", "invalid_tool_calls",
            "repeated_tool_calls", "no_progress_rounds", "elapsed_ms", "business_completion_ms",
            "trusted_completion_ms", "closeout_ms", "estimated_cost_usd_micros",
            "capture_candidates_bytes", "automatic_memory_bytes", "mindspace_recall_bytes")
LABELS = ("BASE", "FINAL")


def read(path, default=None):
    return json.loads(path.read_text()) if path.is_file() else default


def total(values):
    return sum(values) if values and None not in values else None


def tools(path, result):
    # A CLI log retains only its last 16k characters. Never count a tail as a complete trace.
    names = result.get("tools")
    stats = dict(tool_calls=len(names) if names is not None else None,
                 invalid_tool_calls=None, repeated_tool_calls=None, no_progress_rounds=None)
    actions = [a for a in read_rows(path / "actions.jsonl") if a["step"] == "run"]
    if not actions or len(actions) != result.get("turns"):
        return stats
    calls, errors, stalled, observed = [], [], 0, False
    for action in actions:
        if len(action["output"]) >= 16000:
            return stats
        events = [json.loads(s) for s in action["output"].splitlines() if s.startswith("{")]
        if not events or events[0].get("type") != "session_started" or events[-1].get("type") != "session_completed":
            return stats
        previous = 0
        for event in events:
            kind = event.get("type")
            if kind == "tool_call":
                calls.append((event["tool"], json.dumps(event["arguments"], sort_keys=True)))
            elif kind == "tool_result":
                errors.append(event.get("is_error"))
            elif kind == "progress_updated":
                observed = True
                streak = event["no_progress_streak"]
                stalled += max(0, streak - previous)
                previous = streak
    # An execution error is not necessarily an invalid call.
    return dict(tool_calls=len(calls), repeated_tool_calls=len(calls) - len(set(calls)),
                invalid_tool_calls=0 if len(errors) == len(calls) and all(e is False for e in errors) else None,
                no_progress_rounds=stalled if observed else None)


def sample(root, folder, path, indexed, runs, requests):
    case = folder.name
    data = read(path / "journey.json", {})
    issues = []
    if indexed:
        if not data:
            issues.append("missing_journey")
        if any(indexed.get(k) != v for k, v in data.items()):
            raise ValueError(f"trial and journey disagree in {path}")
        data = indexed
    info = read(path / "identity.json", {})
    events, match = recover(path)
    del match["matches"]
    rows = read(path / "product.json", [])
    if not info:
        issues.append("missing_identity")
        if events:
            info = {k: events[0][k] for k in ("run_id", "case_id", "candidate_commit", "candidate_binary_sha256")}
    if info and (info["case_id"] != case or info["run_id"] in runs):
        raise ValueError(f"misplaced or duplicate run in {path}")
    if info:
        runs.add(info["run_id"])
        if info.get("candidate", {}).get("worktree"):
            issues.append("dirty_candidate")
    for event in events:
        if event["request_id"] in requests or any(event[k] != info.get(k) for k in
                ("case_id", "run_id", "candidate_commit", "candidate_binary_sha256")):
            raise ValueError(f"misplaced or duplicate request in {path}")
        requests.add(event["request_id"])
    external = tally(events)
    if not events and (data.get("requests") != 0 or rows or match["missing_product_snapshot"]):
        issues.append("missing_ledger")
        external = dict.fromkeys(external)
    if any(data.get(k, external[k]) != external[k] for k in (*TOKENS[:-1], "requests")):
        issues.append("inconsistent_totals")
    if any(match[k] for k in ("duplicates", "invalid", "mismatches", "missing_product_snapshot")):
        issues.append("ledger")
    if len(events) != len(rows):
        issues.append("count_mismatch")
    if any(e["status"] == "UNKNOWN" for e in events):
        issues.append("unsettled")
    if read_rows(path / "refusals.jsonl"):
        issues.append("admission_rejected")
    if data.get("passed") is not True:
        issues.append("failure" if data.get("passed") is False else "incomplete")
    if indexed and case not in DIRECT and not events:
        issues.append("missing_call")
    if indexed and case in DIRECT and events:
        issues.append("unexpected_call")
    if data.get("passed") and case in ("PERF-07", "PERF-08") and data.get("turns") != (
            10 if case == "PERF-07" else 20):
        issues.append("incomplete_turns")
    if data.get("turns") is not None and data["turns"] > len(events):
        issues.append("unverified_turns")
    external["total_tokens"] = total([external["input_tokens"], external["output_tokens"]])
    reported = [e["input_tokens"] + e["output_tokens"] for e in events
                if e["input_tokens"] is not None and e["output_tokens"] is not None]
    external["reported_total_tokens"] = sum(reported) if external["requests"] is not None else None
    external["unknown_usage_requests"] = len(events) - len(reported) if external["requests"] is not None else None
    kinds = Counter(row["kind"] for row in rows)
    product = not match["missing_product_snapshot"] and not match["duplicates"]
    counts = {name + "_requests": sum(kinds[k] for k in values) if product else None
              for name, values in KINDS.items()}
    counts["background_requests"] = total([counts[k + "_requests"] for k in ("capture", "dream", "assist")])
    counts["product_requests"] = len(rows) if product else None
    retries = [r.get("retry_count") for r in rows]
    counts["retries"] = sum(n > 0 for n in retries) if product and None not in retries else None
    cost = None
    if product and not match["unmatched_external"] and not match["unmatched_product"]:
        cost = total([r.get("cost_usd_micros") for r in rows]) if rows else (
            0 if external["requests"] == 0 else None)
    detail = read(path / "prefix-segments.json")
    if detail is not None and [d["request_id"] for d in detail] != [e["request_id"] for e in events]:
        raise ValueError(f"segment/request mismatch in {path}")
    segments = {}
    for key in ("capture_candidates", "automatic_memory", "mindspace_recall"):
        segments[key + "_bytes"] = sum(d["segments"].get(key, {}).get("bytes", 0)
                                      for d in detail) if detail is not None else None
    fixture = read(path / "input.json", {})
    if indexed and case in ROLES and (not data.get("test") or fixture.get("test") != data["test"]):
        issues.append("role_fixture")
    return dict(case=case, path=str(path.relative_to(root)),
                candidate=indexed["candidate"] if indexed else "unpaired",
                trial=indexed["trial"] if indexed else None, commit=info.get("candidate_commit"),
                binary_sha256=info.get("candidate_binary_sha256"), run_id=info.get("run_id"),
                models=sorted({(e["provider"], e["model"]) for e in events}),
                mode="controlled" if data.get("test") or (indexed and case in CONTROLLED) else "cli",
                test=data.get("test"), seed=fixture.get("seed"), passed=data.get("passed"),
                checks=data.get("checks"), turns=data.get("turns"), elapsed_ms=data.get("elapsed_ms"),
                business_completion_ms=data.get("business_completion_ms"),
                trusted_completion_ms=data.get("trusted_completion_ms"), closeout_ms=data.get("closeout_ms"),
                estimated_cost_usd_micros=cost, kinds=dict(kinds), ttft_ms=[r.get("ttft_ms") for r in rows],
                issues=issues, reconciliation=match, **external, **counts, **tools(path, data), **segments)


def summary(rows):
    values = {k: total([r[k] for r in rows]) for k in MEASURES}
    for key in ("reported_total_tokens", "unknown_usage_requests"):
        values[key] = total([r[key] for r in rows])
    for key in ("unmatched_product", "unmatched_external", "duplicates"):
        values[key] = total([r["reconciliation"][key] for r in rows])
    ttft = [t for r in rows for t in r["ttft_ms"] if t is not None]
    successes = sum(r["passed"] is True for r in rows)
    cost = values["estimated_cost_usd_micros"]
    values.update(attempts=len(rows), successes=successes, ttft_samples=len(ttft),
                  ttft_mean_ms=sum(ttft) / len(ttft) if ttft else None,
                  success_rate=successes / len(rows) if rows and all(
                      r["passed"] is not None for r in rows) else None,
                  estimated_cost_per_success_usd_micros=cost / successes if cost is not None and successes else None)
    return values


def comparison(groups):
    left, right = [summary([g[label] for g in groups]) for label in LABELS]
    delta = {k: right[k] - v if v is not None and right[k] is not None else None
             for k, v in left.items() if k != "reported_total_tokens"}
    return dict(BASE=left, FINAL=right, delta=delta)


def collect(root):
    samples, pairs, comparable, successful = [], [], [], []
    runs, requests = set(), set()
    planned = {(case, trial) for case in CASES for trial in range(1 + (case in REPEAT))}
    covered, recorded = set(), set()
    for folder in sorted(d for d in (root, *root.rglob("PERF-*")) if d.is_dir() and d.name in CASES):
        groups = defaultdict(dict)
        seen = set()
        index = read(folder / "trials.json", [])
        if not isinstance(index, list):
            raise ValueError(f"invalid trials index in {folder}")
        for item in index:
            label, trial = item["candidate"], item["trial"]
            if label not in LABELS or type(trial) is not int or (folder.name, trial) not in planned:
                raise ValueError(f"unexpected trial in {folder}")
            if label in groups[trial]:
                raise ValueError(f"duplicate trial in {folder}")
            path = folder / f"{trial}-{label}"
            row = sample(root, folder, path, item, runs, requests)
            groups[trial][label] = row
            seen.add(path)
            samples.append(row)
        for path in (folder, *sorted(folder.iterdir())):
            if path not in seen and any((path / name).is_file() for name in
                    ("identity.json", "journey.json", "admissions.jsonl", "provider-ledger.jsonl")):
                samples.append(sample(root, folder, path, None, runs, requests))
        for trial, group in groups.items():
            issues = {issue for row in group.values() for issue in row["issues"]}
            observed = len(group) == 2 and not {"incomplete", "missing_identity", "missing_journey"} & issues
            if observed:
                recorded.add((folder.name, trial))
            if len(group) < 2:
                issues.add("missing_side")
            else:
                a, b = group["BASE"], group["FINAL"]
                conditions = set()
                if trial and (0 not in groups or list(groups[0]) != list(reversed(group))):
                    conditions.add("order")
                if not a["commit"] or not b["commit"] or a["commit"] == b["commit"]:
                    conditions.add("revision")
                if not a["binary_sha256"] or not b["binary_sha256"] or a["binary_sha256"] == b["binary_sha256"]:
                    conditions.add("binary")
                if a["models"] != b["models"] or len(a["models"]) > 1:
                    conditions.add("model")
                if a["test"] != b["test"] or (folder.name in ROLES and (not a["seed"] or a["seed"] != b["seed"])):
                    conditions.add("fixture")
                if not conditions:
                    comparable.append(group)
                issues.update(conditions)
                if not issues:
                    successful.append(group)
                    covered.add((folder.name, trial))
            pairs.append(dict(case=folder.name, trial=trial, order=list(group), recorded=observed,
                              both_passed=all(s["passed"] for s in group.values()) if observed else None,
                              samples={k: v["path"] for k, v in group.items()}, issues=sorted(issues),
                              delta=comparison([group])["delta"] if not issues else None))
    observed = {k: summary([r for r in samples if r["candidate"] == k]) for k in (*LABELS, "unpaired")}
    revisions = {label: sorted({r["commit"] for r in samples if r["candidate"] == label and r["commit"]})
                 for label in LABELS}
    mixed = any(len(values) > 1 for values in revisions.values())
    absent = sorted(f"{c}/{t}" for c, t in planned - recorded)
    missing = sorted(f"{c}/{t}" for c, t in planned - covered)
    unknown = {label: [k for k, v in observed[label].items() if v is None] for label in LABELS}
    modes = {mode: comparison([g for g in successful if g["BASE"]["mode"] == mode])
             for mode in ("controlled", "cli")} if not mixed else {}
    return dict(samples=samples, pairs=pairs, observed=observed, revisions=revisions, mixed_revisions=mixed,
                planned_pairs=len(planned), recorded_pairs=len(recorded), missing_recorded=absent,
                coverage_complete=not absent and not mixed, unknown_metrics=unknown,
                failed_samples=[s["path"] for s in samples if s["passed"] is False],
                unfinished_samples=[s["path"] for s in samples if s["passed"] is None],
                both_successful_by_mode=modes,
                matched=comparison(comparable if not mixed else []),
                both_successful=comparison(successful if not mixed else []), missing_successful=missing,
                complete=not mixed and not missing and all(not p["issues"] for p in pairs)
                and not observed["unpaired"]["attempts"])


def number(v):
    return "UNKNOWN" if v is None else f"{v:.4g}" if isinstance(v, float) else str(v)


def render(data):
    lines = ["# B12 本机效率与成本对照", "",
             f"共记录 {len(data['samples'])} 次旅程，业务失败 {len(data['failed_samples'])} 次，"
             f"未取得业务终态 {len(data['unfinished_samples'])} 次。",
             f"计划 {data['planned_pairs']} 对，取得双方终态 {data['recorded_pairs']} 对。"
             f"双方均达标且可比较 {data['both_successful']['BASE']['attempts']} 对。",
             f"缺少双侧终态的试次共 {len(data['missing_recorded'])} 个。"
             "业务失败是已观测的结果，指标缺失单列为 UNKNOWN。", ""]
    for label, revisions in data["revisions"].items():
        lines.append(f"- {label} " + (", ".join(revisions) or "UNKNOWN"))
    unpaired = data["observed"]["unpaired"]
    if unpaired["attempts"]:
        revisions = {r["commit"] for r in data["samples"] if r["candidate"] == "unpaired" and r["commit"]}
        lines.append(f"- 未配对 {unpaired['attempts']} 次，达标 {unpaired['successes']} 次。"
                     f"请求 {number(unpaired['requests'])} 次，已报告 {number(unpaired['reported_total_tokens'])} Token。"
                     f"版本 {', '.join(sorted(revisions)) or 'UNKNOWN'}。")
    if data["mixed_revisions"]:
        lines.append("- 相同标签下存在多个版本，已禁用跨版本汇总差值。")
    lines.extend(["", "## 样本与失败", "",
                  "按原试次记录先后排列。单侧试跑列为 unpaired，不参与配对。每个会话的原始证据相对路径见 comparison.json。", "",
                  "|场景|试次|候选|达标|轮数|请求|前台|后台|采集|Dream|辅助|压缩|输入|输出|总 Token|毫秒|",
                  "|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"])
    for r in data["samples"]:
        numbers = [r[k] for k in ("turns", "requests", "foreground_requests", "background_requests",
                   "capture_requests", "dream_requests", "assist_requests", "compaction_requests",
                   "input_tokens", "output_tokens", "total_tokens", "elapsed_ms")]
        lines.append(f"|{r['case']} {CASES[r['case']]}|{number(r['trial'])}|{r['candidate']}|"
                     f"{number(r['passed'])}|" + "|".join(map(number, numbers)) + "|")
    lines.extend(["", "## 汇总", "",
                  "前两列包含全部已登记样本与失败。最后三列只比较同一试次双侧达标的样本，净变化为 FINAL 减 BASE。"
                  "失败、提前停止、身份异常与不成对样本不能作为节省依据。", "",
                  "|指标|全部 BASE|全部 FINAL|双达标 BASE|双达标 FINAL|净变化|", "|---|---:|---:|---:|---:|---:|"])
    for key in data["observed"]["BASE"]:
        values = [data["observed"][k][key] for k in LABELS]
        values.extend(data["both_successful"][k].get(key) for k in (*LABELS, "delta"))
        lines.append(f"|{key}|" + "|".join(map(number, values)) + "|")
    lines.extend(["", "## 解读与观测边界", ""])
    for case in ("PERF-02", "PERF-07", "PERF-08", "PERF-09", "PERF-11", "PERF-14"):
        rows = [r for r in data["samples"] if r["case"] == case]
        details = [f"{r['candidate']} {number(r['requests'])} 次请求、{number(r['capture_requests'])} 次采集、"
                   f"{number(r['total_tokens'])} Token（{number(r['passed'])}）" for r in rows]
        lines.append(f"- {case} {CASES[case]}。{'，'.join(details) or 'UNKNOWN'}。")
    rate = data["matched"]["delta"]["success_rate"]
    for r in data["samples"]:
        if r["case"] == "PERF-11" and r["checks"]:
            lines.append(f"- {r['candidate']} 自动采集。账本存在采集请求 "
                         f"{number(r['checks'].get('has_capture'))}，样本目标核验 {number(r['checks'].get('marker'))}。")
    lines.extend([
        f"- 含失败的同条件成对样本成功率差值为 {number(rate)}。样本未覆盖部分不能外推。费用按完整关联的产品估算微美元计，"
        "每成功任务费用包括失败支出。未获取供应商账单，实付净变化为 UNKNOWN。",
        "- 每次使用独立空目录，CLI 保留产品采集默认机制，首次初始化计入耗时。PERF-11、14、17、18、19、21、22 的正式对照用受控集成夹具。"
        "连续输入没有人为延时，未单独控制长间隔、稳定期和服务端冷热缓存，相关对照为 UNKNOWN。",
        "- 请求与 Token 取外部账本，推理计入输出。仅在供应商明示时计算缓存量。产品账本独立统计前台（主循环、侧问、手动回顾）、"
        "后台（采集、Dream、辅助）及压缩。辅助含建议、离开摘要、advisory。重试按产品重试序号大于零的记录计。"
        "无法关联的逐请求归因保留 UNKNOWN，未按 Token 数猜测匹配。",
        "- 简单问候只覆盖进程存活期，无法据此判断静默窗口后的固定请求是否下降。后台采集与整理是否必要需结合实际留存、纠错和召回验收。"
        "PERF-11 的 checks 记录当次留存与采集结果，未做关闭自动学习的反事实收益推断。",
        "- 候选、自动记忆、召回正文按分段编码字节计。候选排序 CPU 和新增语义处理的独立因果开销为 UNKNOWN。"
        "工具次数按 CLI 事件或回传的角色工具 ID 计。重复仅指单次旅程内名称与参数相同，不代表无效。无进展按连续计数增量统计。",
        "- 首 Token 时间取有读数的产品请求均值，耗时按旅程整体累计。缺少独立业务完成、可信完成、收尾时间戳时保留 UNKNOWN。"
        "JSON 的 null 与表中 UNKNOWN 表示缺少完整观测。coverage_complete 表示配对样本齐全，"
        "complete 还要求双侧达标且样本可比较。unknown_metrics 单列各侧不可用的指标。"
        "本表仅统计本机 BASE 与 FINAL，历史 A/B/C 须另表核验。",
    ])
    return "\n".join(lines) + "\n"


def report(root, out):
    source = Path(root).resolve(strict=True)
    if not source.is_dir():
        raise ValueError("expected a runner directory")
    data = collect(source)
    atomic(Path(out) / "comparison.json", data)
    (Path(out) / "comparison.md").write_text(render(data), encoding="utf-8")
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    result = report(args.root, args.out)
    print(json.dumps(dict(samples=len(result["samples"]), failures=len(result["failed_samples"]),
                          recorded_pairs=result["recorded_pairs"], coverage_complete=result["coverage_complete"],
                          complete=result["complete"])))
