"""Offline regressions for the external collaboration test harness."""

import concurrent.futures
import copy
import json
from pathlib import Path
import sys
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from bot_collaboration_checks import RequestBudget, privacy_violation, recovery_changes


class BudgetTests(unittest.TestCase):
    def test_last_response_can_finish_after_new_admission_closes(self):
        budget = RequestBudget(2, 100, reserve_tokens=40)
        with concurrent.futures.ThreadPoolExecutor(8) as pool:
            ids = list(pool.map(lambda _: budget.reserve(), range(8)))
        self.assertEqual(sorted(i for i in ids if i), [1, 2])
        budget.settle(2, 34)
        self.assertFalse(budget.drain(0))
        threading.Thread(target=budget.settle, args=(1, 23)).start()
        self.assertTrue(budget.drain(2))
        self.assertEqual(budget.reported, 57)
        self.assertIsNone(budget.reserve())
        with self.assertRaises(ValueError):
            budget.settle(1, 23)

    def test_inflight_token_reservation_and_unknown(self):
        budget = RequestBudget(5, 90, reserve_tokens=50)
        self.assertEqual(budget.reserve(), 1)
        self.assertIsNone(budget.reserve())
        budget.settle(1, None)
        self.assertEqual(budget.unknown, {1})
        self.assertIsNone(budget.reserve())
        self.assertTrue(budget.drain(0))

    def test_drain_prevents_new_requests_even_below_limit(self):
        budget = RequestBudget(9, 500, reserve_tokens=10)
        self.assertTrue(budget.drain(0))
        self.assertIsNone(budget.reserve())


class EvidenceTests(unittest.TestCase):
    def test_diagnostic_does_not_echo_untrusted_keys_or_values(self):
        doc = {"messages": [{"role": "tool", "content": {"private-name": "SECRET"}}]}
        diag = privacy_violation(doc, {"credential": ["SECRET"]})
        self.assertEqual(diag, ("messages[0].content.*", "credential"))
        self.assertNotIn("SECRET", str(diag))
        doc["messages"][0]["content"] = {"SECRET": "ok"}
        self.assertEqual(privacy_violation(doc, {"credential": ["SECRET"]})[1], "credential")
        self.assertIsNone(privacy_violation({"content": "normal"}, {"path": ["/Users/"]}))

    def test_only_observed_transitions_preserve_identity(self):
        before = {"workers": {"w": "running"}, "messages": [["s", 1, "abc"]],
                  "attempts": ["a"], "requests": 4}
        after = json.loads(json.dumps(before))
        after["workers"]["w"] = "interrupted"
        self.assertTrue(all(r["allowed"] for r in recovery_changes(before, after, interrupted=True)))
        self.assertFalse(recovery_changes(before, after)[0]["allowed"])
        for field, value in (("requests", 5), ("messages", []), ("attempts", ["a", "a"]),
                             ("workers", {"other": "completed"})):
            changed = copy.deepcopy(after)
            changed[field] = value
            self.assertTrue(any(not r["allowed"] for r in recovery_changes(
                before, changed, interrupted=True)))
        self.assertFalse(recovery_changes({"workers": {"w": "completed"}}, before,
                                          interrupted=True)[-1]["allowed"])


class StreamTests(unittest.TestCase):
    def test_client_disconnect_does_not_discard_provider_usage(self):
        from bot_collaboration_checks import forward_stream

        def disconnected(_):
            raise BrokenPipeError()

        inspected = []
        lines = [b'first delta', b'final usage', b'[DONE]']
        connected = forward_stream(lines, disconnected, inspected.append)
        self.assertFalse(connected)
        self.assertEqual(inspected, lines)
