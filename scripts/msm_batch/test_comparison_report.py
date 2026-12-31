"""Offline comparisons must keep failed attempts and missing telemetry visible."""
import json
from pathlib import Path
import tempfile
import unittest

from comparison_report import CASES, DIRECT, REPEAT, ROLES, report
from engine import append, atomic


class Comparison(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.cases = self.root / "run"
        self.index = []

    def snapshot(self):
        return report(self.cases, self.root / "report")

    def attempt(self, label, trial=0, *, passed=True, model="m", cost=120,
                tokens=5, case="PERF-02", indexed=True, settle=True):
        folder = self.cases / case
        key = f"{trial}-{label}"
        path = folder / key if indexed else folder
        meta = dict(case_id=case, run_id=case + key, candidate_commit=label,
                    candidate_binary_sha256="binary" + label)
        atomic(path / "identity.json", meta)
        turns = {"PERF-07": 10, "PERF-08": 20}.get(case, int(bool(tokens)))
        data = dict(passed=passed, requests=turns, tools=[], elapsed_ms=80, turns=turns)
        if case in ROLES:
            data["test"] = case
            atomic(path / "input.json", dict(test=case, seed="1234abcd"))
        if indexed:
            self.index.append(dict(candidate=label, trial=trial, **data))
            atomic(folder / "trials.json", self.index)
        atomic(path / "journey.json", data)
        rows = []
        for i in range(turns):
            local_id = f"{case}-{key}-{i}"
            event = dict(meta, request_id="req-" + local_id, sha256="wire", provider="p", model=model,
                         local_id=local_id, external_request_id=None, retry_of=None, status="IN_FLIGHT",
                         input_tokens=None, output_tokens=None, cached_input_tokens=None,
                         uncached_input_tokens=None, reasoning_tokens=None)
            append(path / "admissions.jsonl", event)
            if settle:
                event.update(status="SETTLED", input_tokens=tokens, output_tokens=2)
                append(path / "provider-ledger.jsonl", event)
                rows.append(dict(provider_request_id=local_id, source_id="s", id=str(i), kind="round",
                                 input_tokens=tokens, output_tokens=2, cached_input_tokens=0,
                                 retry_count=0, ttft_ms=15, cost_usd_micros=cost,
                                 session_id="session", turn_id="turn"))
        atomic(path / "product.json", rows)
        return path

    def test_failures_count_against_success_and_cost_but_never_as_savings(self):
        self.attempt("BASE")
        self.attempt("FINAL", tokens=8)
        self.attempt("FINAL", 1, passed=False, tokens=1)
        self.attempt("BASE", 1, tokens=45)
        result = self.snapshot()
        self.assertEqual(result["both_successful"]["delta"]["total_tokens"], 3)
        self.assertIsNone(result["both_successful"]["delta"]["uncached_input_tokens"])
        self.assertIsNone(result["observed"]["FINAL"]["reasoning_tokens"])
        self.assertEqual(result["observed"]["FINAL"]["success_rate"], .5)
        self.assertEqual(result["observed"]["FINAL"]["estimated_cost_per_success_usd_micros"], 240)
        self.assertEqual(result["observed"]["FINAL"]["total_tokens"], 13)
        self.assertEqual(result["observed"]["BASE"]["ttft_mean_ms"], 15)
        self.assertFalse(result["complete"])

    def test_incompatible_models_and_missing_cost(self):
        self.attempt("BASE", cost=None)
        self.attempt("FINAL", model="other")
        result = self.snapshot()
        self.assertIn("model", result["pairs"][0]["issues"])
        self.assertIsNone(result["observed"]["BASE"]["estimated_cost_usd_micros"])
        self.assertIsNone(result["both_successful"]["delta"]["total_tokens"])

    def test_absent_settlement_and_orphan_are_not_zero(self):
        self.attempt("BASE", settle=False)
        self.attempt("FINAL", indexed=False, case="PERF-04")
        result = self.snapshot()
        self.assertEqual(len(result["samples"]), 2)
        self.assertEqual(result["observed"]["BASE"]["requests"], 1)
        self.assertIsNone(result["observed"]["BASE"]["total_tokens"])
        self.assertIsNone(result["observed"]["FINAL"]["requests"])
        self.assertEqual(result["observed"]["unpaired"]["total_tokens"], 7)
        self.assertFalse(result["complete"])

    def test_incomplete_usage_does_not_discard_known_subtotal(self):
        self.attempt("BASE", tokens=7)
        self.attempt("BASE", 1, settle=False)
        row = self.snapshot()["observed"]["BASE"]
        self.assertIsNone(row["total_tokens"])
        self.assertEqual(row["reported_total_tokens"], 9)
        self.assertEqual(row["unknown_usage_requests"], 1)

    def test_truncated_input_and_wrong_order_do_not_establish_coverage(self):
        for trial in (0, 1):
            for label in ("BASE", "FINAL"):
                path = self.attempt(label, trial, case="PERF-08")
                self.index[-1]["turns"] = 3
                atomic(path / "journey.json", {k: v for k, v in self.index[-1].items()
                                              if k not in ("candidate", "trial")})
                atomic(path.parent / "trials.json", self.index)
        data = self.snapshot()
        self.assertIn("incomplete_turns", data["pairs"][0]["issues"])
        self.assertIn("order", data["pairs"][1]["issues"])
        self.assertEqual(data["both_successful"]["BASE"]["attempts"], 0)

    def test_zero_model_dialogue_cannot_be_a_saving(self):
        self.attempt("BASE", tokens=0)
        self.attempt("FINAL", tokens=0)
        result = self.snapshot()
        self.assertIn("missing_call", result["pairs"][0]["issues"])
        self.assertIsNone(result["both_successful"]["delta"]["requests"])

    def test_orphaned_trial_with_no_disk_evidence_has_unknown_cost(self):
        folder = self.cases / "PERF-01"
        atomic(folder / "trials.json", [dict(candidate="BASE", trial=0, passed=True, requests=0)])
        data = self.snapshot()
        self.assertIn("missing_identity", data["samples"][0]["issues"])
        self.assertIsNone(data["observed"]["BASE"]["estimated_cost_usd_micros"])

    def test_completed_idle_zero_and_duplicate_stamp(self):
        self.attempt("BASE", case="PERF-01", tokens=0)
        self.attempt("FINAL", case="PERF-01", tokens=0)
        self.assertEqual(self.snapshot()["both_successful"]["delta"]["total_tokens"], 0)
        atomic(self.cases / "PERF-01/trials.json", self.index + self.index)
        with self.assertRaises(ValueError):
            self.snapshot()

    def test_misplaced_settlement_is_rejected(self):
        path = self.attempt("BASE")
        ledger = path / "provider-ledger.jsonl"
        event = json.loads(ledger.read_text())
        ledger.write_text(json.dumps(dict(event, candidate_binary_sha256="other")))
        with self.assertRaises(ValueError):
            self.snapshot()

    def test_progress_snapshots_and_equal_tool_names_are_not_double_counted(self):
        path = self.attempt("BASE")
        events = [{"type": "session_started"}]
        for field in ("a", "b", "a"):
            events.append(dict(type="tool_call", tool="read", arguments=field))
        events.extend([dict(type="progress_updated", no_progress_streak=n) for n in (0, 1, 1, 2)])
        events.append(dict(type="session_completed"))
        append(path / "actions.jsonl", dict(step="run", output="\n".join(map(json.dumps, events))))
        observed = self.snapshot()["observed"]["BASE"]
        self.assertEqual(observed["repeated_tool_calls"], 1)
        self.assertEqual(observed["no_progress_rounds"], 2)
        self.assertIsNone(observed["invalid_tool_calls"])

    def plan(self, fail=None):
        for case in CASES:
            self.index = []
            for trial in range(1 + (case in REPEAT)):
                for label in ("BASE", "FINAL")[::1 if not trial else -1]:
                    self.attempt(label, trial, case=case, tokens=0 if case in DIRECT else 8,
                                 passed=fail != (case, label, trial))

    def test_full_plan_keeps_unavailable_metrics_unknown_and_checks_role_seed(self):
        self.plan()
        data = self.snapshot()
        self.assertEqual(len(data["pairs"]), 29)
        self.assertEqual(data["both_successful"]["BASE"]["attempts"], 29)
        self.assertIsNone(data["both_successful"]["FINAL"]["cached_input_tokens"])
        self.assertTrue(data["complete"])
        atomic(self.cases / "PERF-17/0-FINAL/input.json", dict(test="PERF-17", seed="abcdefgh"))
        self.assertFalse(self.snapshot()["complete"])

    def test_fully_observed_failed_business_case_is_not_a_missing_sample(self):
        self.plan(fail=("PERF-02", "FINAL", 1))
        data = self.snapshot()
        self.assertTrue(data["coverage_complete"])
        self.assertEqual(data["missing_recorded"], [])
        self.assertEqual(data["failed_samples"], ["PERF-02/1-FINAL"])
        self.assertEqual(data["missing_successful"], ["PERF-02/1"])
        self.assertEqual(data["recorded_pairs"], 29)
        self.assertIn("cached_input_tokens", data["unknown_metrics"]["BASE"])
        self.assertEqual(data["matched"]["FINAL"]["success_rate"], 28 / 29)
        self.assertFalse(data["complete"])
