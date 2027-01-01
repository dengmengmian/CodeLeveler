"""Offline controls for automatic capture and combined recall."""
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from live import capture_sources
from validation_live import SAMPLES, exercise


class CaptureGuard(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.marker = SAMPLES["REAL-17"][2]
        self.note = dict(id="node", path="06-Memory/Daily/n.md", revision="rev",
                         state="active", body=self.marker)
        self.hit = dict(path=self.note["path"], excerpt=self.marker)
        self.report = dict(prior=[], retrieved=[], notes=[self.note], recalled=[self.hit])
        self.row = dict(kind="memory_capture", ttft_ms=None, id="product", session_id="s",
                        error_kind=None, provider_request_id="local", input_tokens=1436, output_tokens=55)
        self.event = dict(purpose="memory_capture", status="SETTLED", http_status=200,
                          session_id="s", product_id="product", local_id="local",
                          relations=[dict(relation="new", target=None, reference=None)],
                          input_tokens=1436, output_tokens=55)
        self.source = dict(node_id="node", path=self.note["path"], current_revision_id="rev",
                           status="active", trust="evidence_backed", source_id="source",
                           kind="agent_session_turn", origin="memory_capture", source_status="active",
                           evidence_level="observed", from_turn=1, through_turn=1,
                           session_id="s", job_id="job", observation_id="obs")
        self.sources = [self.source]

    def evaluate(self, case="REAL-17", foreground=False):
        rows, events = [self.row], [self.event]
        if case == "REAL-39":
            rows.append(dict(kind="round", ttft_ms=None, session_id="next"))
            events.append(dict(purpose="round", session_id="next", http_status=200))
        if foreground:
            rows = [dict(kind="round", ttft_ms=None)] * 2 + rows
            events = [dict(purpose="round")] * 2 + events
            self.event["relations"] = []
        (self.root / "product.json").write_text(json.dumps(rows))
        (self.root / "joined.json").write_text(json.dumps(events))
        (self.root / "capture-sources.json").write_text(json.dumps(self.sources))
        (self.root / "result.log").write_text("MSM_SAMPLE " + json.dumps(self.report))
        with patch("validation_live.rust_case", return_value=dict(passed=True, requests=len(rows))) as driver:
            result = exercise(None, None, self.root, {}, case)
        self.args = driver.call_args.kwargs["sample"]
        return result

    def test_foreground_remember_and_noop_capture_do_not_pass(self):
        self.sources = []
        self.assertFalse(self.evaluate(foreground=True)["passed"])

    def test_explicit_remember_is_still_checked_separately(self):
        self.sources = []
        self.note["body"] = self.hit["excerpt"] = SAMPLES["REAL-19"][2]
        self.assertTrue(self.evaluate("REAL-19", foreground=True)["passed"])
        self.assertFalse(self.args.get("capture_transcript"))

    def test_user_only_turn_with_reopened_capture_source_passes(self):
        self.assertTrue(self.evaluate()["passed"])
        self.assertTrue(self.args["capture_transcript"])
        self.assertFalse(self.args["verify_prompt"])
        self.assertEqual(self.args["input"], SAMPLES["REAL-17"][1])

    def test_coexistence_needs_prior_in_prefix_and_automatic_note_in_tail(self):
        self.hit["excerpt"] = self.note["body"] = SAMPLES["REAL-39"][2]
        prior = dict(id="old", path="prior.md", revision="original", body="我长期住在松风城。", state="active")
        self.report["notes"].append(prior)
        self.report.update(prior=["prior.md"], core="old\nnode", prefix=["old"], recall=["node"])
        self.sources.append(dict(node_id="old", trust="user_authored", status="active",
                                 current_revision_id="original"))
        self.assertTrue(self.evaluate("REAL-39")["passed"])
        self.assertTrue(self.args["capture_transcript"] and self.args["verify_prompt"])
        for answer in ("松风城", "冬柏大厦"):
            self.assertNotIn(answer, self.args["verify_question"])
        for changes in (dict(prefix=["old", "node"], recall=[]), dict(prefix=[], recall=["node"]),
                        dict(recall=["old", "node"]), dict(core="node")):
            with self.subTest(changes=changes), patch.dict(self.report, changes):
                self.assertFalse(self.evaluate("REAL-39")["passed"])
        self.assertFalse(self.evaluate("REAL-39", foreground=True)["passed"])

    def test_requires_one_active_revision_observed_in_the_same_capture(self):
        for obj, change in [
            (self.note, dict(state="draft")), (self.report, dict(prior=["existing"])),
            (self.hit, dict(path="other.md")), (self.event, dict(relations=[])),
            (self.event, dict(invalid_capture=True)), (self.event, dict(local_id="other")),
            (self.row, dict(error_kind="decode")), (self.row, dict(input_tokens=0)),
            (self.source, dict(session_id="different")), (self.source, dict(through_turn=2)),
            (self.source, dict(trust="user_authored")), (self.source, dict(origin="memory_write")),
            (self.source, dict(current_revision_id="old")), (self.source, dict(node_id="different")),
            (self.source, dict(job_id=None)), (self.source, dict(source_status="deleted")),
        ]:
            with self.subTest(change=change), patch.dict(obj, change):
                self.assertFalse(self.evaluate()["passed"])

    def test_db_evidence_matches_only_the_source_in_the_same_space(self):
        state = self.root / "msm/home/.leveler/mindspace/state"
        state.mkdir(parents=True)
        db = sqlite3.connect(state / "state.sqlite")
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE nodes(space_id, node_id, node_type, path, current_revision_id,
                               status, trust, source_ids_json);
            CREATE TABLE sources(space_id, source_id, kind, evidence_level, status, locator_json);
            INSERT INTO nodes VALUES ('space', 'node', 'memory', '06-Memory/Daily/n.md', 'rev',
                                      'active', 'evidence_backed', '["source"]');
            INSERT INTO sources VALUES ('other', 'source', 'agent_session_turn', 'observed', 'active', '{}');
        """)
        self.assertEqual(capture_sources(self.root), [])
        db.execute("""INSERT INTO sources VALUES ('space', 'source', 'agent_session_turn',
                      'observed', 'active', ?)""", (json.dumps(dict(kind="memory_capture",
                    session_id="s", from_turn=1, through_turn=1, job_id="job", observation_id="obs")),))
        db.commit()
        self.assertEqual(capture_sources(self.root), self.sources)


class ForgetGuard(unittest.TestCase):
    def test_forget_preserves_unrelated_recall_and_checks_paths(self):
        from journeys import Failure, Session

        check = Session.check_forget_snapshot
        empty = dict(body=[], files=[], recall=[], visible=[])
        saved = dict(body=["n"], files=["n"], recall=["n"], visible=["n"])
        report = dict(phase="before", terms=dict(name=saved, hobby=saved))
        check(report, "name", "hobby")
        for phase in ("after", "after_dream", "rebuilt"):
            report.update(phase=phase, terms=dict(name=empty, hobby=saved))
            check(report, "name", "hobby")
            for removed, retained in (
                (empty, empty),
                (empty, dict(saved, recall=[])),
                (dict(empty, files=["old-name.md"]), saved),
                (dict(empty, visible=["stale"]), saved),
            ):
                report.update(terms=dict(name=removed, hobby=retained))
                with self.subTest(phase=phase, terms=report["terms"]), self.assertRaises(Failure):
                    check(report, "name", "hobby")
