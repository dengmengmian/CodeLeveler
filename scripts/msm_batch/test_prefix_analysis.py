"""Non-network regressions for segment and cache attribution."""
import json
from pathlib import Path
import tempfile
import unittest

from gateway import measure
from prefix_analysis import analyze, cache, compact, inspect_request, record_segments


class Attribution(unittest.TestCase):
    def test_missing_is_distinct_from_zero_and_subset_is_weighted(self):
        rows = [dict(input_tokens=n, cached_input_tokens=c) for n, c in
                [(10, 0), (90, 60), (200, None), (None, None)]]
        totals = cache(rows)
        self.assertEqual(totals["explicit_zero"], 1)
        self.assertEqual(totals["cache_missing"], 2)
        self.assertEqual(totals["unknown_input"], 1)
        self.assertEqual(totals["ratio_reported_subset"], .6)
        self.assertEqual(totals["reported_uncached"], 40)
        self.assertIsNone(totals["ratio_all"])
        self.assertEqual(cache(rows[:1])["ratio_all"], 0)
        self.assertIsNone(cache([])["reported_cached"])

    def test_byte_accounting_and_header_boundaries(self):
        system = ("SYS\nTurn context:\nProject rules:\n## Long-term memory\n"
                  "- [global/a] 测试 — \x60nd_1\x60\n"
                  "MindSpace memory and knowledge recall (advisory context):\n"
                  "- node_id=nd_1 revision_id=r trust=user_authored status=active scope=global\n"
                  "- node_id=nd_2 revision_id=r trust=claimed status=active scope=global\n"
                  "  2026-12-31T05:00:00Z\n")
        payload = dict(stream=True, messages=[
            dict(role="system", content=system), dict(role="user", content="## Long-term memory"),
            dict(role="assistant", content="", tool_calls=[dict(id="t")]),
            dict(role="tool", content="abc"), dict(role="developer", content="def")],
            tools=[dict(type="function")], model="fixture")
        event = dict(request_id="abc", **measure(compact(payload), b""))
        detail, body, spans = inspect_request(payload, event)
        self.assertTrue(detail["exact_wire"])
        self.assertEqual(detail["repeated_node_ids"], 1)
        self.assertEqual(detail["segments"]["automatic_memory"]["timestamps"], 1)
        self.assertEqual(detail["segments"]["session_message"]["bytes"], len("## Long-term memory"))
        self.assertEqual(sum(b["bytes"] for b in detail["segments"].values()), len(body))
        self.assertEqual(b"".join(body[a:b] for a, b, _ in sorted(spans)), body)
        self.assertEqual(b"".join(body[a:b] for a, b, k in spans if k == "tool_schema"),
                         compact(payload["tools"]))
        self.assertNotIn("测试", json.dumps(detail, ensure_ascii=False))
        event.update(measure(json.dumps(payload).encode(), b""))
        self.assertFalse(inspect_request(payload, event)[0]["exact_wire"])

    def test_interleaved_background_and_other_session(self):
        payloads, events, prior = [], [], b""
        for i, (session, purpose) in enumerate([("a", "round"), ("a", "memory_capture"),
                                              ("b", "round"), ("a", "round"), ("a", "round")]):
            text = "## Long-term memory\n机密一" if i == 0 else "## Long-term memory\n机密二"
            payload = dict(messages=[dict(content=text, role="system")],
                           tools=[2, 1] if i == 4 else [1, 2])
            raw = compact(payload)
            events.append(dict(request_id=str(i), run_id="run", session_id=session, purpose=purpose,
                               attempt_id=i+1, **measure(raw, prior)))
            prior = raw
            payloads.append(raw)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            wire = root / "wire.jsonl"
            wire.write_bytes(b"\n".join(payloads))
            record_segments(wire, events, root)
            report = analyze(root, root, events)
            rows = json.loads((root / "prefix-analysis/requests.json").read_text())
            self.assertEqual(report["same_session_pairs"], 2)
            self.assertEqual(report["memory_capture"]["tools_stable"], 1)
            self.assertEqual(report["order_only"], 1)
            self.assertEqual(rows[3]["detail"]["same_session"]["changed_segment"], "core_memory")
            self.assertEqual(rows[3]["comparison"]["previous"], "0")
            self.assertNotIn("机密", json.dumps(rows, ensure_ascii=False))
            with self.assertRaisesRegex(ValueError, "duplicate"):
                analyze(root, root, events + events[:1])
