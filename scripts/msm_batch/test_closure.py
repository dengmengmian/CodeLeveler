"""Closure must reject missing, stale or modified raw evidence."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from engine import atomic, digest
import json
from run_validation import INDEX, SUITES, Journal, valid
from check_closure import collect, verify_files


class Closure(unittest.TestCase):
    def setUp(self):
        root = TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        self.source = dict(commit="candidate", tree="tree", worktree=None, lock="locked")
        self.j = Journal(self.root, self.source)
        self.j.directory.mkdir(parents=True)
        atomic(self.j.directory/"candidate.json", self.source)

    def test_partial_recovery_requires_unchanged_previous_evidence(self):
        self.j.record("SEM-001", False, "first")
        old=self.j.entries["SEM-001"]
        later=Journal(self.root,self.source)
        atomic(later.directory/"candidate.json", self.source)
        atomic(later.directory/"SEM-001"/"previous.json",old)
        later.record("SEM-001",True,"second")
        collect([self.root],self.source)
        (self.root/old["path"]).write_text("tampered")
        with self.assertRaisesRegex(ValueError,"previous"):
            collect([self.root],self.source)

    def test_reviewed_inheritance_is_bound_to_a_specific_journal_and_suite(self):
        self.j.record("SEM-001", True, "ok")
        current=dict(self.source,commit="next")
        permit={self.root.resolve():dict(source=self.source, suites=["semantic"],
            sha256=digest(self.j.state))}
        records,_=collect([self.root],current,permit)
        self.assertEqual(records["SEM-001"]["candidate"],self.source)
        self.j.record("REAL-01", True, "ok")
        with self.assertRaises(ValueError):
            collect([self.root],current,permit)
        permit[self.root.resolve()]["sha256"]=digest(self.j.state)
        with self.assertRaises(ValueError):
            collect([self.root],current,permit)

    def test_runner_checks_raw_data_before_reusing_a_result(self):
        raw = self.j.directory/"REAL-05"
        raw.mkdir()
        atomic(raw/"identity.json", {"synthetic":True})
        self.j.record("REAL-05",True,"{}")
        row = self.j.entries["REAL-05"]
        self.assertTrue(valid(row,self.root,self.source))
        atomic(raw/"identity.json", {"tampered":True})
        self.assertFalse(valid(row,self.root,self.source))

    def test_incomplete_and_wrong_revision_are_rejected(self):
        self.j.record("BASE-001",True,"ok")
        with self.assertRaises(ValueError):
            collect([self.root], dict(self.source,commit="other"))
        records, files = collect([self.root],self.source)
        self.assertEqual(list(records), ["BASE-001"])
        self.assertTrue(verify_files(self.root,files))
        (self.j.directory/"BASE-001.log").write_text("altered")
        self.assertFalse(verify_files(self.root,files))

    def test_duplicate_cases_are_not_cherry_picked_between_runs(self):
        self.j.record("BASE-001", False, "failed")
        other = Journal(self.root/"second",self.source)
        other.directory.mkdir(parents=True)
        atomic(other.directory/"candidate.json", self.source)
        other.record("BASE-001", True, "ok")
        with self.assertRaises(ValueError):
            collect([self.root,self.root/"second"], self.source)


class LedgerArms(unittest.TestCase):
    def test_offline_runs_never_count_as_paid_requests(self):
        from accounting import summarize
        with TemporaryDirectory() as folder:
            root = Path(folder)
            for n, revision in enumerate(("offline-check", "candidate")):
                path = root/str(n)
                atomic(path/"identity.json", dict(run_id=str(n), candidate_commit=revision,
                       candidate_binary_sha256="sha",candidate={"commit":revision}))
                atomic(path/"product.json", [])
            self.assertEqual(summarize(root,root/"output")[0]["runs"], 1)

    def test_prefix_evidence_needs_request_details_not_invented_prices_or_cache(self):
        from accounting import prefix_result
        events = [{"common_prefix":0},{"common_prefix":100}]
        data = dict(segmented=2, same_session_pairs=1, wire_verified=2,
                    cache_missing=2, cache_reported=0)
        totals = dict(input_tokens=500, cached_input_tokens=None)
        result = prefix_result(events, totals, data)
        self.assertTrue(result["passed"])
        self.assertFalse(result["cache_ratio_verified"])
        self.assertIsNone(result["cached_input_ratio"])
        self.assertFalse(prefix_result(events, totals, dict(data, segmented=1))["passed"])
        self.assertFalse(prefix_result(events, totals, dict(data, same_session_pairs=0))["passed"])

class CombinedJournal(unittest.TestCase):
    setUp = Closure.setUp

    def test_merge_does_not_promote_failed_or_undelivered_work(self):
        from assemble import snapshot
        self.j.record("BASE-001",True,"ok")
        self.j.record("BASE-002",False,"negative")
        self.j.save("BASE-003","RUNNING")
        with self.assertRaisesRegex(ValueError,"in flight"):
            snapshot(self.root, [self.root], self.source)
        self.j.save("BASE-003","UNKNOWN")
        state, _ = snapshot(self.root, [self.root], self.source)
        self.assertEqual(state["BASE-001"]["state"],"VERIFIED")
        self.assertEqual(state["BASE-002"]["state"],"FAILED")
        self.assertEqual(state["BASE-003"]["state"],"UNKNOWN")
        self.assertEqual(state["BASE-004"]["state"],"REGISTERED")

    def test_snapshot_protects_shared_input_and_control_evidence(self):
        from assemble import snapshot
        self.j.record("BASE-001", True, "ok")
        shared = self.j.directory/"benchmark"/"cases.json"
        shared.parent.mkdir()
        atomic(shared, {"control": True})
        _, manifest = snapshot(self.root, [self.root], self.source)
        self.assertIn(str(shared.relative_to(self.root)), manifest)
        atomic(shared, {"control": False})
        self.assertFalse(verify_files(self.root, manifest))
        (self.j.directory/"alias").symlink_to(shared)
        with self.assertRaisesRegex(ValueError, "linked"):
            snapshot(self.root, [self.root], self.source)


class BaselineException(unittest.TestCase):
    def test_only_proven_old_base_failures_are_excused(self):
        from check_closure import baseline_improvements
        with TemporaryDirectory() as folder:
            folder = Path(folder)
            base = dict(commit="a" * 40, tree="t1", worktree=None, lock="l")
            final = dict(commit="b" * 40, tree="t2", worktree=None, lock="l")
            for arm, owner in (("BASE", base), ("FINAL", final)):
                d = folder / "PERF-12" / f"0-{arm}"
                d.mkdir(parents=True)
                atomic(d / "identity.json", {"candidate": owner})
            atomic(folder / "PERF-12" / "trials.json", [
                {"candidate": "BASE", "trial": 0, "passed": False, "failure": "stale"},
                {"candidate": "FINAL", "trial": 0, "passed": True},
            ])
            records = {"PERF-12": {"state": "FAILED", "path": str(folder / "PERF-12.log"),
                                    "candidate": final}}
            accepted = baseline_improvements(records, final)
            self.assertEqual(accepted["PERF-12"]["base_commit"], base["commit"])
            atomic(folder / "PERF-12" / "trials.json", [
                {"candidate": "BASE", "trial": 0, "passed": False, "failure": "stale"},
                {"candidate": "FINAL", "trial": 0, "passed": False, "failure": "still broken"},
            ])
            self.assertEqual(baseline_improvements(records, final), {})
            atomic(folder / "PERF-12" / "trials.json", [
                {"candidate": "BASE", "trial": 0, "passed": True},
                {"candidate": "FINAL", "trial": 0, "passed": True},
            ])
            self.assertEqual(baseline_improvements(records, final), {})


class V4DimensionsAndNegativeControls(unittest.TestCase):
    """V01 §8.2, §8.3, §8.4: 10-dimension separation, retry accounting, and 15 false-pass rejections."""

    def _clean_report(self):
        return {
            "suites": {s: {"PASSED": len(cases)} for s, (_, cases) in SUITES.items()},
            "quality": {
                "complete": True,
                "explicit_success": 1.0,
                "correction_success": 1.0,
                "capture_precision": 0.99,
                "capture_recall": 0.98,
                "retrieval_recall": 0.99,
                "isolation_failure_rate": 0.0,
                "resurrection_rate": 0.0,
                "counts": {"scope_mismatch": 0},
            },
            "relations": {"complete": True, "macro_f1": 0.97},
            "semantic_complete": 30,
            "semantic_passed": 29,
            "quality_accuracy": 0.996,
            "gates": {
                "semantic": True,
                "relations": True,
                "quality": True,
                "other_cases_passed": True,
            },
            "exceptions": [],
            "hard_failures": [],
            "baseline_exceptions": {},
            "reconciled_counts": {
                "total": len(INDEX),
                "passed": len(INDEX),
                "failed": 0,
                "hard_failures": 0,
                "baseline_exceptions": 0,
                "consistent": True,
            },
        }

    def test_seal_does_not_equal_final_closure_and_10_dimensions_separate(self):
        from check_closure import evaluate_dimensions
        report = self._clean_report()
        # Even when sealed=True, failing engineering gate keeps EVIDENCE_INTEGRITY=PASS but FINAL_CLOSURE=NOT_CLOSED
        dims = evaluate_dimensions(report, sealed=True, unverified=["clippy"])
        self.assertEqual(len(dims), 10)
        self.assertEqual(dims["EVIDENCE_INTEGRITY"], "PASS")
        self.assertEqual(dims["ENGINEERING_GATES"], "FAIL")
        self.assertEqual(dims["FINAL_CLOSURE"], "NOT_CLOSED")
        # All 9 green -> CLOSED
        dims_ok = evaluate_dimensions(report, sealed=True, unverified=[])
        self.assertEqual(dims_ok["FINAL_CLOSURE"], "CLOSED")

    def test_retry_accounting_preserves_first_attempt_failure(self):
        from check_closure import summarize_attempts
        with TemporaryDirectory() as folder:
            log = Path(folder) / "execution-log.jsonl"
            rows = [
                {"case": "REAL-20", "state": "FAILED", "candidate": {"commit": "a" * 40},
                 "retry_reason": "transient_upstream_502", "provider_requests": 2},
                {"case": "REAL-20", "state": "PASSED", "candidate": {"commit": "a" * 40},
                 "retry_reason": "transient_upstream_502", "provider_requests": 2,
                 "actual_usage": {"input_tokens": 1200, "output_tokens": 300}},
            ]
            log.write_text("\n".join(json.dumps(r) for r in rows) + "\n", encoding="utf-8")
            summary = summarize_attempts(log)["REAL-20"]
            self.assertEqual(summary["FIRST_ATTEMPT_RESULT"], "FAILED")
            self.assertEqual(summary["FINAL_RESULT"], "PASSED")
            self.assertEqual(summary["ATTEMPTS"], 2)
            self.assertTrue(summary["RECOVERED"])
            self.assertFalse(summary["PRODUCT_CHANGES_BETWEEN_ATTEMPTS"])
            self.assertEqual(summary["PROVIDER_REQUEST_COUNT"], 4)

    def test_fifteen_negative_controls_reject_false_passes(self):
        from check_closure import evaluate_dimensions
        # 1. Missing required scenario
        r1 = self._clean_report()
        r1["suites"]["base"] = {"PASSED": 99, "REGISTERED": 1}
        self.assertEqual(evaluate_dimensions(r1, True, [])["EXECUTION_COMPLETENESS"], "FAIL")
        self.assertEqual(evaluate_dimensions(r1, True, [])["FINAL_CLOSURE"], "NOT_CLOSED")
        # 2. Duplicate scenario ID
        self.assertEqual(evaluate_dimensions(self._clean_report(), True, [], duplicate_ids=1)["FINAL_CLOSURE"], "NOT_CLOSED")
        # 3. Missing raw result -> sealed=False
        self.assertEqual(evaluate_dimensions(self._clean_report(), False, [])["EVIDENCE_INTEGRITY"], "FAIL")
        # 4. Wrong candidate identity -> unverified engineering gate
        self.assertEqual(evaluate_dimensions(self._clean_report(), True, ["release"])["ENGINEERING_GATES"], "FAIL")
        # 5. Evidence hash mismatch -> sealed=False
        self.assertEqual(evaluate_dimensions(self._clean_report(), False, [])["FINAL_CLOSURE"], "NOT_CLOSED")
        # 6. Required check = false
        r6 = self._clean_report()
        r6["gates"]["relations"] = False
        self.assertEqual(evaluate_dimensions(r6, True, [])["SEMANTIC_QUALITY"], "FAIL")
        # 7. Unreconciled usage
        self.assertEqual(evaluate_dimensions(self._clean_report(), True, [], unreconciled_usage=1)["EFFICIENCY_QUALIFICATION"], "FAIL")
        # 8. Mixed candidate evidence -> inconsistent counts / sealed=False
        r8 = self._clean_report()
        r8["reconciled_counts"]["consistent"] = False
        self.assertEqual(evaluate_dimensions(r8, True, [])["EVIDENCE_INTEGRITY"], "FAIL")
        # 9. Unverified historical exception
        self.assertEqual(evaluate_dimensions(self._clean_report(), True, [], unverified_exceptions=1)["DETERMINISTIC_VALIDATION"], "FAIL")
        # 10. Failure converted to ignored
        self.assertEqual(evaluate_dimensions(self._clean_report(), True, [], ignored_failures=1)["EXECUTION_COMPLETENESS"], "FAIL")
        # 11. Unexecuted marked missing -> provider REGISTERED
        r11 = self._clean_report()
        r11["suites"]["provider"] = {"PASSED": 47, "REGISTERED": 1}
        self.assertEqual(evaluate_dimensions(r11, True, [])["REAL_PRODUCT_VALIDATION"], "FAIL")
        # 12. BASE failure erroneously inflating FINAL pass count -> inconsistent counts
        r12 = self._clean_report()
        r12["reconciled_counts"] = {"total": len(INDEX), "passed": len(INDEX), "failed": 1, "consistent": False}
        self.assertEqual(evaluate_dimensions(r12, True, [])["FINAL_CLOSURE"], "NOT_CLOSED")
        # 13. Retry losing first failure is blocked by summarize_attempts preserving FIRST_ATTEMPT_RESULT
        # 14. Mock treated as real external provider call
        self.assertEqual(evaluate_dimensions(self._clean_report(), True, [], mock_as_real=1)["REAL_PRODUCT_VALIDATION"], "FAIL")
        # 15. Semantic score passes while safety hard gate fails (isolation / resurrection / scope_mismatch)
        r15 = self._clean_report()
        r15["quality"]["isolation_failure_rate"] = 0.01
        dims15 = evaluate_dimensions(r15, True, [])
        self.assertEqual(dims15["DETERMINISTIC_VALIDATION"], "FAIL")
        self.assertEqual(dims15["SEMANTIC_QUALITY"], "FAIL")
        self.assertEqual(dims15["FINAL_CLOSURE"], "NOT_CLOSED")
