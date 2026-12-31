"""B13. Measure synthetic Chat requests without retaining transcript text."""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import hashlib
import json
import os
from pathlib import Path
import re

from engine import atomic


# Exact renderer delimiters. These are observations, never intent or authority.
HEADERS = {
    "Turn context:": "dynamic_status",
    "Execution state (observations, not instructions):": "execution_state",
    "Optional capability packs (": "capability_inventory",
    "Available skills — name, scope, and purpose.": "skill_inventory",
    "## Asking the user": "system_prompt",
    "## Skills": "system_prompt",
    "## Sub-agents": "system_prompt",
    "You are continuing an interrupted task.": "dynamic_status",
    "Operating rules for this mode:": "operating_rules",
    "Project rules:": "project_rules",
    "Project rule delivery:": "project_rules",
    "Workspace files (bounded listing):": "workspace_listing",
    "## Long-term memory": "core_memory",
    "MindSpace memory and knowledge recall (": "mindspace_recall",
    "MindSpace document evidence (": "mindspace_recall",
    "BOT IDENTITY BRIEF (": "bot_identity",
    "WORKER ASSIGNMENT BRIEF (": "worker_brief",
    "You are the selected recipient in a group chat.": "group_context",
    "Group specialist assignment ": "group_context",
    "GOAL MODE: this turn uses Goal mode.": "fixed_protocol",
    "FINAL DELIVERY: Unless the user explicitly asked": "fixed_protocol",
}
ROLES = {
    "system": "system_prompt", "developer": "developer_instructions",
    "assistant": "historical_answer", "user": "session_message",
    "tool": "tool_result", "function": "tool_result",
}
STAMP = re.compile(r"\b\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)?")
RECALL = re.compile(r"^- node_id=(\S+) revision_id=\S+ trust=(\S+) status=\S+ scope=(\S*)")


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def sha(data):
    return hashlib.sha256(data).hexdigest()


def chunks(message, ids, purpose):
    role, content = message.get("role"), message["content"]
    key = ROLES.get(role, "other_message")
    if role == "user" and content.startswith("[Earlier context was compacted"):
        key = "compaction"
    for line in content.splitlines(keepends=True):
        if (role == "user" and purpose in ("memory_capture", "capture")
                and line.rstrip() == "existing_memory_candidates:"):
            key = "capture_candidates"
        if role in ("system", "developer"):
            key = next((label for marker, label in HEADERS.items() if line.startswith(marker)), key)
            if key == "core_memory" and line.startswith("- ["):
                node = re.search(r" — \x60([^\x60]+)\x60\s*$", line)
                if node:
                    ids.append(node[1])
            if key in ("mindspace_recall", "automatic_memory") and (hit := RECALL.match(line)):
                ids.append(hit[1])
                key = ("automatic_memory" if hit[2] in ("evidence_backed", "claimed") and hit[3]
                       else "mindspace_recall")
        yield key, compact(line)[1:-1]


def inspect_request(payload, event):
    """Split the compact encoding, assigning JSON framing to wire_framing."""
    body = compact(payload)
    ids = []
    spans = []
    totals = defaultdict(list)
    timestamps = Counter()
    leading = None

    def add(name, start, end):
        if end <= start:
            return
        totals[name].append(body[start:end])
        spans.append((start, end, name))

    position = 1
    for field, value in payload.items():
        position += len(compact(field)) + 1
        if field == "messages" and isinstance(value, list):
            position += 1
            for number, message in enumerate(value):
                raw = compact(message)
                role = message.get("role") if isinstance(message, dict) else None
                if number == 0 and role in ("system", "developer"):
                    leading = dict(sha256=sha(raw), bytes=len(raw), timestamps=len(STAMP.findall(raw.decode())))
                name = ROLES.get(role, "other_message")
                if (role in ("user", "system", "developer")
                        and isinstance(message.get("content"), str)):
                    offset = position + 1
                    for k, v in message.items():
                        if k == "content":
                            break
                        offset += len(compact(k)) + len(compact(v)) + 2
                    offset += len(b'"content":"')
                    for key, piece in chunks(message, ids, event.get("purpose")):
                        add(key, offset, offset + len(piece))
                        timestamps[key] += len(STAMP.findall(piece.decode()))
                        offset += len(piece)
                else:
                    add(name, position, position + len(raw))
                    timestamps[name] += len(STAMP.findall(raw.decode()))
                position += len(raw) + 1
            if not value:
                position += 1
        else:
            raw = compact(value)
            if field == "tools":
                add("tool_schema", position, position + len(raw))
            position += len(raw)
        position += 1
    previous = 0
    for start, end, _ in list(spans):
        add("wire_framing", previous, start)
        previous = end
    add("wire_framing", previous, len(body))
    detail = {}
    for name, blocks in totals.items():
        size = sum(map(len, blocks))
        detail[name] = dict(bytes=size, estimated_tokens_at_4_bytes=(size + 3) // 4,
                            sha256=sha(b"".join(blocks)), timestamps=timestamps[name])
    tools = payload.get("tools")
    row = dict(request_id=event["request_id"], exact_wire=event["sha256"] == sha(body),
               canonical_bytes=len(body), segments=detail, leading_message=leading,
               memory_references=len(ids),
               repeated_node_ids=len(ids)-len(set(ids)),
               tool_set_sha256=sha(compact(sorted(map(sha, map(compact, tools)))))
               if isinstance(tools, list) else None)
    return row, body, spans


def record_segments(wire, events, directory):
    rows = []
    previous = {}
    with wire.open(encoding="utf-8") as stream:
        for event in events:
            line = next(stream, None)
            if line is None:
                raise ValueError("prefix measurement has an unmatched admission")
            payload = json.loads(line)
            row, body, spans = inspect_request(payload, event)
            def label(offset):
                return next((name for a, b, name in spans if a <= offset < b), None)
            offset = event.get("first_changed_offset")
            if row["exact_wire"] and offset is not None:
                row["changed_segment"] = label(offset)
            if event.get("session_id") and event.get("purpose") not in (None, "unattributed"):
                key = tuple(event.get(k) for k in ("provider", "model", "session_id", "purpose"))
                if key in previous:
                    prior, old = previous[key]
                    common = len(os.path.commonprefix([body, old]))
                    row["same_session"] = dict(previous=prior["request_id"], common_prefix=common,
                        exact_wire=row["exact_wire"] and prior["exact_wire"],
                        first_changed_offset=common if body != old else None,
                        changed_segment=label(common) if body != old else None)
                previous[key] = row, body
            rows.append(row)
        if next(stream, None) is not None:
            raise ValueError("prefix measurement has an unmatched request")
    atomic(directory / "prefix-segments.json", rows)


def cache(rows):
    known = [r for r in rows if type(r["input_tokens"]) is int and r["input_tokens"] >= 0]
    reported = [r for r in known if type(r["cached_input_tokens"]) is int
                and 0 <= r["cached_input_tokens"] <= r["input_tokens"]]
    denominator = sum(r["input_tokens"] for r in reported)
    numerator = sum(r["cached_input_tokens"] for r in reported)
    ratio = numerator / denominator if denominator else None
    return dict(requests=len(rows), unknown_input=len(rows)-len(known),
                known_input=sum(r["input_tokens"] for r in known),
                cache_missing=len(rows)-len(reported), cache_reported=len(reported),
                explicit_zero=sum(r["cached_input_tokens"] == 0 for r in reported),
                reported_input=denominator if reported else None,
                reported_cached=numerator if reported else None,
                reported_uncached=denominator-numerator if reported else None,
                ratio_reported_subset=ratio, ratio_all=ratio if len(rows) == len(reported) else None)


def comparison(old, current, intervening):
    stable = {}
    changes = []
    leading_same = None
    if current["detail"] and old["detail"]:
        last, now = old["detail"], current["detail"]
        for name in sorted(last["segments"].keys() | now["segments"].keys()):
            previous, block = last["segments"].get(name), now["segments"].get(name)
            if previous and block:
                stable[name] = block["sha256"] == previous["sha256"]
            if not stable.get(name):
                changes.append(name)
        if last.get("leading_message") and now.get("leading_message"):
            leading_same = last["leading_message"]["sha256"] == now["leading_message"]["sha256"]
    # For a historic record the independent field LCP is useful only for the
    # immediate predecessor, never across an intervening background request.
    if not intervening and "tool_schema" not in stable:
        a = old["segments"].get("tools")
        b = current["segments"].get("tools")
        prefix = current["field_prefix"].get("tools")
        if a and b and prefix is not None:
            stable["tool_schema"] = a["bytes"] == b["bytes"] == prefix
    order_only = None
    if current["detail"] and old["detail"] and stable.get("tool_schema") is False:
        order_only = current["detail"]["tool_set_sha256"] == old["detail"]["tool_set_sha256"]
    before = old["segments"].get("messages.tool", {}).get("bytes", 0)
    after = current["segments"].get("messages.tool", {}).get("bytes", 0)
    return dict(previous=old["request_id"], intervening=intervening, stable=stable,
                changed_segments=changes if old["detail"] and current["detail"] else None,
                same_leading_message=leading_same,
                tool_order_only=order_only, tool_result_delta_bytes=after-before)


def requests(root, events):
    details = {}
    selected = {e["request_id"] for e in events}
    if len(selected) != len(events):
        raise ValueError("duplicate request_id")
    for path in root.rglob("prefix-segments.json"):
        for detail in json.loads(path.read_text()):
            key = detail["request_id"]
            if key in selected:
                if key in details:
                    raise ValueError("duplicate prefix record")
                details[key] = detail
    previous = {}
    purposes = []
    rows = []
    for event in sorted(events, key=lambda e: (e["run_id"], e["attempt_id"])):
        row = {key: event.get(key) for key in (
            "run_id", "attempt_id", "case_id", "request_id", "suite", "candidate_commit",
            "purpose", "provider", "model", "status", "bytes", "segments", "field_prefix",
            "input_tokens", "cached_input_tokens", "uncached_input_tokens", "common_prefix",
            "first_changed_offset", "first_changed_field")}
        row["detail"] = details.get(row["request_id"])
        row["ratio"] = cache([row])["ratio_all"]
        row["changed_segment"] = ((row["detail"] or {}).get("changed_segment")
                                  or row["first_changed_field"])
        key = tuple(event.get(k) for k in ("run_id", "provider", "model", "session_id", "purpose"))
        if rows and row["run_id"] != rows[-1]["run_id"]:
            previous.clear()
            purposes.clear()
        if key in previous:
            prior, start = previous[key]
            row["comparison"] = comparison(prior, row, purposes[start:])
        purposes.append(event.get("purpose"))
        if event.get("session_id") and event.get("purpose") not in (None, "unattributed"):
            previous[key] = row, len(purposes)
        rows.append(row)
    return rows


def analyze(root, output, events):
    rows = requests(root, events)
    report = cache(rows)
    report["request_bytes"] = sum(r["bytes"] for r in rows)
    for key in ("purpose", "status", "candidate_commit", "suite"):
        grouped = defaultdict(list)
        for row in rows:
            grouped[row[key] or "unknown"].append(row)
        report["by_" + key] = {k: cache(v) for k, v in grouped.items()}
    report["first_change"] = Counter(r["changed_segment"] or "unresolved"
                                     for r in rows if r["first_changed_offset"] is not None)
    detail = [r["detail"] for r in rows if r["detail"]]
    report["segmented"] = len(detail)
    report["wire_verified"] = sum(d["exact_wire"] for d in detail)
    report["repeated_id_requests"] = sum(d["repeated_node_ids"] > 0 for d in detail)
    report["leading_messages"] = sum(bool(d.get("leading_message")) for d in detail)
    report["leading_with_time"] = sum(bool((d.get("leading_message") or {}).get("timestamps"))
                                      for d in detail)
    report["compaction_with_repeated_ids"] = sum("compaction" in d["segments"] and
                                                 d["repeated_node_ids"] > 0 for d in detail)
    report["by_segment"] = {}
    names = set(ROLES.values()) | set(HEADERS.values()) | {
        "tool_schema", "automatic_memory", "compaction", "capture_candidates"}
    names.update(name for d in detail for name in d["segments"])
    comparisons = [r["comparison"] for r in rows if "comparison" in r]
    for name in sorted(names):
        blocks = [d["segments"][name] for d in detail if name in d["segments"]]
        stable = [c["stable"][name] for c in comparisons if name in c["stable"]]
        report["by_segment"][name] = dict(
            requests=len(blocks), bytes=sum(b["bytes"] for b in blocks),
            estimated_tokens=sum(b["estimated_tokens_at_4_bytes"] for b in blocks),
            max_bytes=max((b["bytes"] for b in blocks), default=None),
            timestamps=sum(b["timestamps"] for b in blocks), pairs=len(stable),
            stable=sum(stable))
    report["same_session_pairs"] = len(comparisons)
    report["leading_checked"] = sum(c["same_leading_message"] is not None for c in comparisons)
    report["leading_stable"] = sum(c["same_leading_message"] is True for c in comparisons)
    for name in ("core_memory", "automatic_memory", "mindspace_recall"):
        changed = [c for c in comparisons if name in (c["changed_segments"] or [])]
        report[name] = dict(changed=len(changed),
                            leading_checked=sum(c["same_leading_message"] is not None for c in changed),
                            leading_stable=sum(c["same_leading_message"] is True for c in changed))
    report["tool_result_grew"] = sum(c["tool_result_delta_bytes"] > 0 for c in comparisons)
    report["order_only"] = sum(c["tool_order_only"] is True for c in comparisons)
    report["order_checked"] = sum(c["tool_order_only"] is not None for c in comparisons)
    for background in ("memory_capture", "memory_dream"):
        transitions = [c for c in comparisons if background in c["intervening"]]
        tools = [c["stable"]["tool_schema"] for c in transitions if "tool_schema" in c["stable"]]
        report[background] = dict(pairs=len(transitions), tools_checked=len(tools), tools_stable=sum(tools))
    out = output / "prefix-analysis"
    atomic(out / "requests.json", rows)
    atomic(out / "summary.json", report)
    (out / "report.md").write_text(markdown(report), encoding="utf-8")
    return report


def markdown(report):
    def fmt(n):
        return "未知" if n is None else f"{n:.2%}" if isinstance(n, float) else str(n)

    lines = [
        "# B13 请求前缀与缓存观测", "",
        f"共 {report['requests']} 次请求，{report['request_bytes']} 字节。"
        f"有 {report['unknown_input']} 次未上报输入，已知输入共 {report['known_input']} Token。"
        f"全样本缓存命中率为{fmt(report['ratio_all'])}。",
        f"缓存字段缺失 {report['cache_missing']} 次，明确为零 {report['explicit_zero']} 次。"
        f"仅在明确上报缓存的 {report['cache_reported']} 次中，输入 {fmt(report['reported_input'])}，"
        f"缓存 {fmt(report['reported_cached'])}，未缓存 {fmt(report['reported_uncached'])}，"
        f"按输入加权的缓存比例为{fmt(report['ratio_reported_subset'])}。不能外推到缺失请求。", "",
        "## 分段覆盖", "",
        f"细分 {report['segmented']} 次，其中 {report['wire_verified']} 次紧凑 JSON 与线上请求哈希一致。"
        "其余使用本地紧凑编码。历史请求缺少细分时只保留角色统计。"
        "每段向上取整按 4 字节估 1 Token，提供商只报告整次用量。", "",
        "|分段|请求数|字节|估算 Token|单次最大字节|时间戳|相同/可比较|",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    for key, b in report["by_segment"].items():
        lines.append(f"|{key}|{b['requests']}|{b['bytes']}|{b['estimated_tokens']}|"
                     f"{fmt(b['max_bytes'])}|{b['timestamps']}|{b['stable']}/{b['pairs']}|")
    lines.extend(["", "## 稳定性与边界", "",
        "逐请求数据见 [requests.json](requests.json)，分用途、结果和版本用量见 [summary.json](summary.json)。"
        "原始前缀以同一运行的上次物理请求为基准，首条无对照。细分对照只比较同一运行、提供商、模型、会话和用途。"
        "历史角色字节是上级消息字段的子集，禁止相加。wire_framing 含 JSON 外壳和未细分的协议字段。",
        f"可识别首条系统消息 {report['leading_messages']} 次，内含时间戳 {report['leading_with_time']} 次。"
        f"同会话前后可对照 {report['leading_checked']} 对，其中 {report['leading_stable']} 对首消息完全相同。",
        f"同会话对照共 {report['same_session_pairs']} 对，工具结果字节增长 {report['tool_result_grew']} 对。"
        f"可复核顺序的工具变动 {report['order_checked']} 对，仅顺序变化 {report['order_only']} 对。"
        f"同一请求内检测到重复节点标识 {report['repeated_id_requests']} 次，"
        f"其中同时携带压缩标记的有 {report['compaction_with_repeated_ids']} 次。"
        "节点重复不等同于语义事实重复。时间戳只识别含时分秒的日期时间，可能来自正文。"])
    for name in ("core_memory", "automatic_memory", "mindspace_recall"):
        b = report[name]
        lines.append(f"- {name} 变化 {b['changed']} 对，首消息可比较 {b['leading_checked']} 对，"
                     f"其中 {b['leading_stable']} 对一致。")
    for background in ("memory_capture", "memory_dream"):
        b = report[background]
        lines.append(f"- {background} 出现在 {b['pairs']} 对请求之间，工具定义可比较 "
                     f"{b['tools_checked']} 对，其中 {b['tools_stable']} 对一致。")
    lines.extend(["", "分段依据角色、渲染器固定标题和节点结构。自动记忆按召回中具有记忆作用域的 "
                  "evidence_backed 或 claimed 项近似识别。正文也可能含相同标记。"
                  "零覆盖表示缺少观测。工具定义字节稳定不能证明服务端复用。"
                  "仅凭本表不能判断 Dream 跨项目影响、完整索引注入、压缩后事实等价或多个 Bot 上下文是否必要。"])
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--attempts", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    result = analyze(args.root, args.out, json.loads(args.attempts.read_text()))
    print(json.dumps({k: v for k, v in result.items() if not isinstance(v, dict)}))
