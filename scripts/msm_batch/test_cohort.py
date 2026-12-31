"""Offline controls for classification, recall and live scheduling."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from cohort import run_cohort, score
from run_validation import Journal


class Checks(unittest.TestCase):
    def test_prior_must_be_visible_after_duplicate(self):
        sample = dict(case="REL-001", prior=["我住在杭州"], relation="duplicate")
        note = dict(id="nd_home", state="active", path="a", body=sample["prior"][0])
        data = dict(notes=[note], prior=["a"], recalled=[{"path":"b"}])
        events = [dict(capture_input=["[cand-1.1] 我住在杭州"],
                       relations=[dict(reference="cand-1.1", relation="duplicate")])]
        self.assertFalse(score(sample, data, events)["passed"])
        data["core"] = "nd_home"
        self.assertTrue(score(sample, data, events)["passed"])
        events[0]["relations"][0]["reference"] = "cand-9.1"
        self.assertFalse(score(sample, data, events)["passed"])

    def test_stop_admission_on_limit_and_no_implicit_retry(self):
        with tempfile.TemporaryDirectory() as directory:
            j = Journal(Path(directory), {"commit":"c"})
            j.directory.mkdir(parents=True)
            cases = [dict(case=f"SEM-{i:03}", input=["A"], marker="A") for i in range(1, 6)]
            def blocked(out, *args):
                out.mkdir()
                (out / "result.log").write_text("failed")
                return dict(passed=False, http={"429":1})
            with patch("cohort.rust_binary", return_value=("dummy", None)), \
                 patch("cohort.rust_case", side_effect=blocked) as call:
                self.assertFalse(run_cohort(j, cases, None, workers=1))
                self.assertEqual(call.call_count, 1)
                self.assertFalse(j.needs("SEM-001"))
                self.assertTrue(j.needs("SEM-002"))


class ServiceFailureRecovery(unittest.TestCase):
    def test_recovery_excludes_model_errors_successes_and_unknown_delivery(self):
        from retry_cohort import eligible
        incomplete = {"score": {"incomplete":True}, "usage":{"http":{"500":1}}}
        gateway = {"http_status":500, "status":"FAILED", "error_code":"http_500"}
        self.assertTrue(eligible(incomplete,[gateway]))
        self.assertFalse(eligible(incomplete,[dict(gateway, status="UNKNOWN")]))
        self.assertFalse(eligible(incomplete,[dict(gateway, http_status=200)]))
        self.assertFalse(eligible({"score":{"passed":False}},[gateway]))
        self.assertFalse(eligible({"score":{"passed":True}},[gateway]))
