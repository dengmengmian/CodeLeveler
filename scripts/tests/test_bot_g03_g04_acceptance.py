"""Deterministic replay and false-completion guards for G03/G04 acceptance."""

from __future__ import annotations

import copy
import json
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from bot_g03_g04_acceptance import (
    BASELINE_FAILING_TESTS,
    EXPECTED_TESTS,
    TEST_COMMAND,
    corrected_efficiency_inputs,
    evaluate_corrected,
    evaluate_legacy,
    load_evidence,
)

REAL_DIR = ROOT / "docs/dev/bot-system-p8-closeout/evidence/real"
LEGACY_FAILED_CHECKS = {
    "real_verifier_failure",
    "failure_persisted_and_delivered",
    "failure_feedback_wake_event",
    "failure_feedback_synchronous_wait_or_get",
    "failure_before_repair",
    "failed_worker_resolved",
    "timeline_failure_before_done",
}


class PreservedEvidenceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = load_evidence(REAL_DIR)

    def fresh(self):
        return copy.deepcopy(self.base)

    def worker(self, ev, role):
        bot_id = ev["setup"][role]
        matches = [w for w in ev["workers"] if w.get("handoff_recipient") == bot_id]
        self.assertTrue(matches, f"worker for {role} missing")
        return matches[0]

    def repair(self, ev):
        for item in ev["task"].get("acceptance") or []:
            check = item.get("check") or {}
            if check.get("kind") == "verification_passed" and check.get("worker_id"):
                for worker in ev["workers"]:
                    if worker["id"] == check["worker_id"]:
                        return worker
        self.fail("repair worker binding missing")

    def remove_sync_feedback(self, ev, worker_id):
        calls = ev["coordinator"]["tool_trace"]["tool_calls"]
        ev["coordinator"]["tool_trace"]["tool_calls"] = [
            call for call in calls
            if not (call.get("name") == "worker_inspect" and worker_id in (call.get("result") or ""))
        ]

    def add_wake_feedback(self, ev, worker):
        created = "2026-12-28T05:40:37.500000+00:00"
        line = (
            f"[bot-event:worker_terminal:{worker['id']}:test] kind=worker_terminal "
            f"task={ev['task']['id']} worker={worker['id']} attempt={worker['attempt']} "
            f"state={worker['state']} outcome={worker['result'].get('outcome')} "
            "summary=Verification result: FAILED; 6 tests ran, 4 failed"
        )
        payload = {
            "role": "user",
            "content": [
                {
                    "type": "text",
                    "text": f"[BOT INTERNAL EVENT] Bot coordination notice.\n{line}\n",
                }
            ],
        }
        ev["coordinator"]["messages"].append(
            {
                "ordinal": 900,
                "created_at": created,
                "payload": json.dumps(payload),
            }
        )
        for event in ev["events"]:
            if event.get("worker_id") == worker["id"] and event.get("kind") == "worker_terminal":
                event["state"] = "delivered"
                event["delivered_at"] = created

    def set_verifier_failed_lifecycle(self, ev, *, dismissed):
        worker = self.worker(ev, "verifier")
        worker["state"] = "failed"
        worker["dismissed"] = dismissed
        worker["dismissed_reason"] = "Verification reported the real failure." if dismissed else None
        for result in (worker.get("result"), *(a.get("result") for a in worker.get("attempts") or [])):
            if isinstance(result, dict) and result:
                result["state"] = "failed"
                result["outcome"] = "blocked"
                result["stop"] = "blocked"
        for event in ev["events"]:
            if event.get("worker_id") == worker["id"] and event.get("kind") == "worker_terminal":
                event["payload"]["state"] = "failed"
                event["payload"]["outcome"] = "blocked"

    def set_repair_report(self, ev, **updates):
        worker = self.repair(ev)
        report = worker["result"]["verification"]
        report.update(updates)
        for attempt in worker.get("attempts") or []:
            if isinstance(attempt.get("result"), dict):
                attempt["result"]["verification"] = copy.deepcopy(report)

    def test_real_evidence_core_fixture_identity(self):
        ev = self.fresh()
        self.assertEqual(ev["task"]["state"], "done")
        self.assertEqual(ev["setup"]["mode"], "collaborative")
        self.assertIsNone(ev["setup"]["leader"])
        self.assertEqual(len(ev["requests"]), 19)
        self.assertEqual(
            [r["id"] for r in ev["requests"]][:1],
            ["dcd8ff8e-8f3c-4a5f-b42b-87551d550c0e"],
        )
        self.assertEqual(ev["files"]["main_sha"], ev["files"]["initial_buggy_sha"])
        self.assertEqual(ev["files"]["worker_files"][self.repair(ev)["id"]],
                         self.repair(ev)["result"]["delivery_sha256"]["src/shipping_fee.py"])

    def test_legacy_checks_reproduce_original_ok_false_exactly(self):
        ev = self.fresh()
        result = evaluate_legacy(ev)
        self.assertEqual(result["checks"], ev["original_checks"])
        self.assertFalse(result["ok"])
        self.assertEqual(set(result["failed_checks"]), LEGACY_FAILED_CHECKS)
        self.assertFalse(result["restart"]["tested"])

    def test_corrected_checks_pass_preserved_real_evidence(self):
        ev = self.fresh()
        result = evaluate_corrected(ev)
        self.assertTrue(result["ok"], result.get("failed_checks"))
        self.assertEqual(result["failed_checks"], [])
        for key, value in result["checks"].items():
            self.assertTrue(value, f"{key} should pass")
        obs = result["observations"]
        self.assertEqual(obs["verifier_lifecycle"], "completed")
        self.assertEqual(obs["verifier_test_exit_code"], 1)
        self.assertEqual(obs["verifier_verification_status"], "reported")
        self.assertTrue(obs["verifier_dismissed"])
        self.assertTrue(obs["failure_feedback_synchronous_wait_or_get"])
        self.assertFalse(obs["failure_feedback_wake_event"])
        self.assertEqual(obs["verifier_terminal_event_state"], "ignored")
        self.assertEqual(obs["repair_worker_id"], self.repair(ev)["id"])

    def test_corrected_efficiency_inputs_fix_legacy_rework_counts(self):
        ev = self.fresh()
        result = evaluate_corrected(ev)
        self.assertTrue(result["ok"])
        legacy = ev["original_efficiency_inputs"]
        self.assertEqual(legacy["business_result"], "not_trusted")
        self.assertEqual(legacy["rework_count"], 0)
        self.assertEqual(legacy["failed_verifications"], 0)
        corrected = corrected_efficiency_inputs(ev, result)
        self.assertEqual(corrected["business_result"], "trusted_done")
        self.assertEqual(corrected["rework_count"], 1)
        self.assertEqual(corrected["failed_verifications"], 1)
        self.assertEqual(corrected["failed_test_executions"], 1)
        self.assertEqual(corrected["worker_attempts"], 2)
        self.assertEqual(corrected["final_test_exit_code"], 0)

    def test_accepts_failed_verifier_lifecycle_when_resolved(self):
        ev = self.fresh()
        self.set_verifier_failed_lifecycle(ev, dismissed=True)
        result = evaluate_corrected(ev)
        self.assertTrue(result["ok"], result["failed_checks"])
        self.assertEqual(result["observations"]["verifier_lifecycle"], "failed")

    def test_completed_verifier_is_not_required_to_be_dismissed(self):
        ev = self.fresh()
        verifier = self.worker(ev, "verifier")
        verifier["dismissed"] = False
        verifier["dismissed_reason"] = None
        result = evaluate_corrected(ev)
        self.assertTrue(result["ok"], result["failed_checks"])
        self.assertFalse(result["observations"]["verifier_dismissed"])

    def test_failed_verifier_must_be_resolved_before_root_done(self):
        ev = self.fresh()
        self.set_verifier_failed_lifecycle(ev, dismissed=False)
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["failed_worker_resolved"])

    def test_accepts_wake_delivery_without_synchronous_wait_result(self):
        ev = self.fresh()
        verifier = self.worker(ev, "verifier")
        self.remove_sync_feedback(ev, verifier["id"])
        self.add_wake_feedback(ev, verifier)
        result = evaluate_corrected(ev)
        self.assertTrue(result["ok"], result["failed_checks"])
        self.assertFalse(result["observations"]["failure_feedback_synchronous_wait_or_get"])
        self.assertTrue(result["observations"]["failure_feedback_wake_event"])
        self.assertEqual(result["observations"]["failure_feedback_channel"], "wake_event")

    def test_rejects_missing_failure_feedback(self):
        ev = self.fresh()
        verifier = self.worker(ev, "verifier")
        self.remove_sync_feedback(ev, verifier["id"])
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["failure_feedback_delivered"])
        self.assertFalse(result["checks"]["failure_persisted_and_delivered"])

    def test_rejects_repair_created_before_verifier_finished(self):
        ev = self.fresh()
        repair = self.repair(ev)
        repair["created_at"] = "2026-12-28T05:40:30.000000+00:00"
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["failure_before_repair"])

    def test_rejects_verifier_that_did_not_observe_real_failure(self):
        ev = self.fresh()
        verifier = self.worker(ev, "verifier")
        for call in verifier["tool_trace"]["tool_calls"]:
            if call.get("name") == "command":
                call["exit_code"] = 0
                call["is_error"] = False
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["real_verifier_failure"])

    def test_rejects_verifier_report_falsely_marking_failure_verified(self):
        ev = self.fresh()
        verifier = self.worker(ev, "verifier")
        verifier["result"]["verification"]["status"] = "verified"
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["real_verifier_failure"])

    def test_rejects_unverified_repair_report(self):
        ev = self.fresh()
        self.set_repair_report(ev, status="reported")
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["runtime_verification_report_verified"])

    def test_rejects_repair_record_exit_nonzero(self):
        ev = self.fresh()
        worker = self.repair(ev)
        record = worker["result"]["verification"]["records"][0]
        record["exit_code"] = 1
        for attempt in worker["attempts"]:
            if isinstance(attempt.get("result"), dict):
                attempt["result"]["verification"]["records"][0]["exit_code"] = 1
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["runtime_verification_report_verified"])
        self.assertFalse(result["checks"]["repair_real_command_exit_0"])

    def test_rejects_verification_record_not_linked_to_command_call(self):
        ev = self.fresh()
        record = self.repair(ev)["result"]["verification"]["records"][0]
        record["call_id"] = "call_not_the_pass"
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["runtime_verification_report_verified"])

    def test_rejects_stale_verification_workspace_version(self):
        ev = self.fresh()
        record = self.repair(ev)["result"]["verification"]["records"][0]
        record["current_workspace_version"] = 2
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["repair_verification_current"])

    def test_rejects_acceptance_without_exact_command(self):
        ev = self.fresh()
        for item in ev["task"]["acceptance"]:
            if (item.get("check") or {}).get("kind") == "verification_passed":
                item["check"].pop("command", None)
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["verification_passed_acceptance"])

    def test_rejects_repair_command_that_is_not_exact(self):
        ev = self.fresh()
        worker = self.repair(ev)
        for call in worker["tool_trace"]["tool_calls"]:
            if call.get("name") == "command":
                args = call.get("arguments")
                if isinstance(args, dict):
                    args["command"] = TEST_COMMAND + " ."
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["repair_real_command_exit_0"])

    def test_rejects_completion_that_uses_verifier_failure_record(self):
        ev = self.fresh()
        verifier = self.worker(ev, "verifier")
        for item in ev["task"]["acceptance"]:
            check = item.get("check") or {}
            if check.get("kind") in ("verification_passed", "worker_completed"):
                check["worker_id"] = verifier["id"]
        for item in ev["task"]["completion"]["evidence"]:
            item["worker_id"] = verifier["id"]
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["verifier_not_used_for_completion"])
        self.assertFalse(result["checks"]["verification_passed_acceptance"])

    def test_rejects_worker_completed_only_completion_without_verification(self):
        ev = self.fresh()
        repair_id = self.repair(ev)["id"]
        ev["task"]["acceptance"] = [
            {
                "id": "req-1",
                "description": "Repair Worker completed",
                "check": {"kind": "worker_completed", "worker_id": repair_id},
            }
        ]
        ev["task"]["completion"]["checks"] = [
            {
                "id": "req-1",
                "description": "Repair Worker completed",
                "passed": True,
                "detail": f"Worker {repair_id} completed",
            }
        ]
        ev["task"]["completion"]["evidence"] = [
            {"kind": "worker", "worker_id": repair_id, "verified": True, "detail": "completed"}
        ]
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["verification_passed_acceptance"])
        self.assertFalse(result["checks"]["worker_scoped_acceptance"])

    def test_rejects_unverified_completion_evidence(self):
        ev = self.fresh()
        ev["task"]["completion"]["evidence"][0]["verified"] = False
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["completion_evidence_verified"])

    def test_rejects_digest_mismatch_between_evidence_and_worker_file(self):
        ev = self.fresh()
        repair = self.repair(ev)
        ev["files"]["worker_files"][repair["id"]] = "0" * 64
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["repair_really_wrote_new_version"])
        self.assertFalse(result["checks"]["completion_evidence_verified"])

    def test_rejects_root_done_with_active_worker(self):
        ev = self.fresh()
        repair = self.repair(ev)
        repair["state"] = "running"
        ev["task"]["completion"]["completed_by"] = f"bot:{ev['setup']['coordinator']}"
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["no_active_workers_at_done"])
        self.assertFalse(result["checks"]["real_repair_worker_completed"])

    def test_rejects_human_acceptance_for_bot_completion(self):
        ev = self.fresh()
        ev["task"]["completion"]["user_acceptance"] = True
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["bot_completed_not_human"])
        self.assertFalse(result["checks"]["host_verified_completion"])

    def test_rejects_main_workspace_mutation(self):
        ev = self.fresh()
        ev["files"]["main_sha"] = "f" * 64
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["main_workspace_unchanged"])

    def test_rejects_usage_request_mismatch(self):
        ev = self.fresh()
        ev["group_usage"]["usage"]["requests"] = 18
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["task_usage_budget_absent_exhausted_false"])

    def test_rejects_restart_regression(self):
        ev = self.fresh()
        ev["restart"]["pass"] = False
        ev["restart"]["checks"]["no_new_external_requests"] = False
        result = evaluate_corrected(ev)
        self.assertFalse(result["ok"])
        self.assertFalse(result["checks"]["restart_pass"])


if __name__ == "__main__":
    unittest.main()