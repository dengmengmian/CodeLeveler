import unittest

from results import relations, quality


class Metrics(unittest.TestCase):
    def test_target_and_persistence_are_separate_from_relation(self):
        rows = [{"predicted":x, "ground":x, "prior_visible":True, "correct_target":True,
                 "persisted":True, "recalled":True, "passed":True} for x in
                ("new", "duplicate", "supersedes", "conflict")]
        rows[2].update(correct_target=False, passed=False)
        report = relations(rows)
        self.assertEqual(report["macro_f1"], 1)
        self.assertLess(report["end_to_end"], 1)
        self.assertEqual(report["wrong_target"], 1)
        self.assertFalse(report["complete"])

    def test_absent_capture_and_negative_are_not_true_positives(self):
        rows = {
            "QUALITY-041": [dict(score=dict(expected=True, observed=0, recalled=False, passed=False))],
            "QUALITY-042": [dict(score=dict(expected=True, observed=1, recalled=True, passed=True))],
            "QUALITY-341": [dict(score=dict(expected=False, observed=1, recalled=True, passed=False))],
            "QUALITY-342": [dict(score=dict(expected=False, observed=0, recalled=False, passed=True))],
        }
        report = quality(rows)
        self.assertEqual(report["capture_precision"], .5)
        self.assertEqual(report["capture_recall"], .5)
        self.assertEqual(report["false_memory_rate"], .5)
        self.assertFalse(report["complete"])

    def test_incomplete_rows_do_not_lower_the_denominator(self):
        self.assertFalse(quality({"QUALITY-041":[{"score":{"incomplete":True}}]})["complete"])
        self.assertFalse(relations([])["complete"])

    def test_prior_loss_is_not_proof_of_an_unrelated_merge(self):
        report = quality({"QUALITY-291":[dict(score=dict(
            expected=True, observed=0, recalled=False, passed=False))]})
        self.assertIsNone(report["false_merge_rate"])
        self.assertEqual(report["duplicate_prior_loss_rate"], 1)

    def test_duplicate_cannot_silently_rewrite_the_prior_note(self):
        report = quality({"QUALITY-291":[dict(score=dict(
            expected=True, observed=1, recalled=True, passed=True),
            outcome=dict(prior=["old.md"],notes=[dict(body="Incorrect",scope="global",
                    path="old.md",state="active")]))]})
        self.assertEqual(report["false_merge_rate"], 1)
        self.assertEqual(report["failed"], ["QUALITY-291"])


class ProtocolFailures(unittest.TestCase):
    def test_settled_malformed_relation_counts_as_a_wrong_prediction(self):
        from results import malformed_relation
        case = {"relation":"duplicate","prior":["old"]}
        event = {"http_status":200,"invalid_capture":True,"status":"SETTLED",
                 "capture_input":["[cand-1.1] old"]}
        result = malformed_relation(case,[event])
        self.assertTrue(result["prior_visible"])
        self.assertFalse(result["passed"])
        self.assertIsNone(result["predicted"])
        self.assertEqual(relations([result])["matrix"]["duplicate"]["unknown"],1)
        self.assertIsNone(malformed_relation(case,[dict(event,http_status=500)]))

    def test_pending_clarification_is_graded_from_wire_and_markdown_not_the_answer(self):
        from results import clarification
        case={"case":"REL-003","prior":["first"],"relation":"conflict"}
        events=[dict(local_id="A",relations=[dict(relation="conflict",reference="cand-1.1")],
                     capture_input=["[cand-1.1] first"],status="SETTLED"),
                dict(local_id="B",status="SETTLED",sha256="wire")]
        state=dict(case="REL-003",events=[["clarification_requested"]],product=[["A"],["B"]],
                   question_sha256="wire")
        outcome=dict(prior=["old"],notes=[dict(id="n-1",path="old",state="active",body="first"),
                   dict(id="n-2",path="new",state="draft",body="second")],core="n-1",recalled=[])
        self.assertTrue(clarification(case,events,state,outcome)["passed"])
        self.assertFalse(clarification(case,events,state,dict(outcome,core=""))["passed"])
        with self.assertRaises(ValueError):
            clarification(case,events,dict(state,question_sha256="different"),outcome)
        with self.assertRaises(ValueError):
            clarification(case,events,dict(state,events=[]),outcome)
