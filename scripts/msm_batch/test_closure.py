"""Closure must reject missing, stale or modified raw evidence."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from engine import atomic, digest
from run_validation import Journal, valid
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
