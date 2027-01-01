"""Offline negative controls for the acceptance runner and recorder."""
import json
import tempfile
import unittest
from pathlib import Path

from engine import digest, isolated, matrix
from gateway import consume, measure, profile, reconciliation
from run_validation import INDEX, Journal, SUITES


class ControllerTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.head = {"commit": "abc", "worktree": None}
        self.run = Journal(self.root, self.head)
        self.run.directory.mkdir(parents=True)

    def test_metered_suites_share_one_lock_per_kind(self):
        from run_validation import release_slots
        import fcntl
        with release_slots(self.root,["comparison","provider"]):
            with (self.root/".metered-provider.lock").open("a") as handle:
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(handle,fcntl.LOCK_EX|fcntl.LOCK_NB)
        with (self.root/".metered-provider.lock").open("a") as handle:
            fcntl.flock(handle,fcntl.LOCK_EX|fcntl.LOCK_NB)

    def test_business_matrix_is_unique_and_complete(self):
        self.assertEqual(len(matrix()), 160)
        self.assertEqual(sum(len(ids) for _, ids in SUITES.values()), len(INDEX))
        self.assertEqual(len(INDEX), 1130)

    def test_interrupted_real_admission_requires_reconciliation(self):
        self.run.save("REAL-15", "RUNNING")
        self.run.save("EXT-040", "RUNNING")
        restored = Journal(self.root, self.head)
        self.assertFalse(restored.needs("REAL-15"))
        self.assertFalse(restored.needs("REAL-15", retry=True))
        self.assertTrue(restored.needs("EXT-040"))

    def test_damaged_paid_result_needs_review_before_any_replay(self):
        self.run.record("REAL-15", True, "completed")
        (self.run.directory/"REAL-15.log").write_text("changed")
        restored = Journal(self.root, self.head)
        self.assertEqual(restored.entries["REAL-15"]["state"], "INVALIDATED")
        self.assertFalse(restored.needs("REAL-15"))
        self.assertFalse(restored.needs("REAL-15", retry=True))

    def test_assembled_output_cannot_be_overwritten_by_a_single_journal(self):
        for name in ["assembled-checkpoints.json", "sealed-evidence.json"]:
            with self.subTest(name=name):
                marker = self.root/name
                marker.write_text("[]")
                with self.assertRaisesRegex(ValueError, "check_closure"):
                    Journal(self.root, self.head)
                marker.unlink()

    def test_stale_or_modified_evidence_invalidates_success(self):
        self.run.record("BASE-021", True, "business assertion")
        self.assertFalse(self.run.verify())
        self.assertFalse(Journal(self.root, self.head).needs("BASE-021"))
        self.assertTrue(Journal(self.root, {"commit": "fixed"}).needs("BASE-021"))
        (self.run.directory / "BASE-021.log").write_text("changed")
        self.assertTrue(Journal(self.root, self.head).needs("BASE-021"))

    def test_failed_case_is_not_silently_replayed(self):
        self.run.record("EXT-005", False, "original failure")
        next_run = Journal(self.root, self.head)
        self.assertTrue(next_run.needs("EXT-005", retry=True))
        self.assertFalse(next_run.needs("EXT-005"))
        next_run.directory.mkdir()
        next_run.record("EXT-005", True, "fixed")
        self.assertEqual((self.run.directory / "EXT-005.log").read_text(), "original failure")

    def test_shared_provider_id_is_not_a_unique_match(self):
        events = [dict(request_id=str(i), input_tokens=100, external_request_id="same") for i in range(2)]
        rows = [dict(provider_request_id="same") for _ in range(2)]
        self.assertEqual(reconciliation(events, rows)["unmatched_product"], 2)

    def test_local_id_matches_even_when_external_id_differs(self):
        values = dict(input_tokens=10, output_tokens=1, cached_input_tokens=None, reasoning_tokens=None)
        events = [dict(values, request_id="wire-"+key, local_id=key, external_request_id="shared")
                  for key in ["a","b"]]
        rows = [dict(values, provider_request_id=key, id=key, kind="agent", session_id="s",
                     turn_id="t") for key in ["b","a"]]
        report = reconciliation(events, rows)
        self.assertEqual([(m["request_id"],m["product"]) for m in report["matches"]],
                         [("wire-a","a"),("wire-b","b")])
        self.assertEqual(reconciliation(events, rows + [rows[0]])["unmatched_external"], 1)

    def test_malformed_usage_does_not_produce_a_negative_balance(self):
        event = {}
        consume(b'{"usage":{"prompt_tokens":12,"completion_tokens":2,'
                b'"prompt_tokens_details":{"cached_tokens":14},'
                b'"completion_tokens_details":{"reasoning_tokens":9}}}',event)
        self.assertIsNone(event["cached_input_tokens"])
        self.assertIsNone(event["reasoning_tokens"])
        self.assertTrue(event["invalid_usage"])

    def test_interrupted_host_quality_can_resume(self):
        self.run.save("QUALITY-001", "RUNNING", external=False)
        self.assertTrue(Journal(self.root, self.head).needs("QUALITY-001"))

    def test_late_usage_is_a_slice_of_input_and_output(self):
        event = {}
        consume(b'data: {"id":"original","usage":null}', event)
        self.assertNotIn("input_tokens", event)
        consume(b'data: {"usage":{"prompt_tokens":90,"completion_tokens":10,'
                b'"prompt_tokens_details":{"cached_tokens":40},'
                b'"completion_tokens_details":{"reasoning_tokens":3}}}', event)
        self.assertEqual(event["input_tokens"] + event["output_tokens"], 100)
        self.assertEqual(event["uncached_input_tokens"], 50)
        self.assertEqual(event["external_request_id"], "original")
        self.assertEqual(measure(b"abc", b"abd")["first_changed_offset"], 2)

    def test_config_keeps_only_selected_model_and_never_forwards_the_secret(self):
        cfg = self.root / "config.toml"
        cfg.write_text('default_model="demo/local"\n[providers.demo]\nprotocol="openai_chat"\n'
                       'base_url="http://127.0.0.1:1234/v1"\napi_key="synthetic"\n[models.local]\n'
                       'provider="demo"\n[providers.other]\napi_key="unrelated"\n')
        selected, _, _ = profile(cfg)
        self.assertNotIn("synthetic", json.dumps(selected))
        self.assertNotIn("other", json.dumps(selected))

    def test_recorder_refuses_additional_authorization_headers(self):
        cfg = self.root / "config.toml"
        cfg.write_text('default_model="demo/local"\n[providers.demo]\napi_key="synthetic"\n'
                       'base_url="http://127.0.0.1:1234/v1"\nheaders={X-Api-Key="private"}\n'
                       '[models.local]\nprovider="demo"\n')
        with self.assertRaisesRegex(ValueError, "headers"):
            profile(cfg)

    def test_release_driver_uses_only_the_selected_release_and_matching_test_sources(self):
        from run_validation import check_release_inputs
        source = self.root / "build"
        binary = source/"target/release/leveler"
        binary.parent.mkdir(parents=True)
        binary.write_text("binary")
        local = self.root / "local"
        local.mkdir()
        (source/"driver").write_text("original")
        (local/"driver").write_text("original")
        check_release_inputs(source,binary,local,[local/"driver"])
        (local/"driver").write_text("changed")
        with self.assertRaisesRegex(ValueError,"driver"):
            check_release_inputs(source,binary,local,[local/"driver"])
        with self.assertRaisesRegex(ValueError,"binary"):
            check_release_inputs(source,local/"driver",local,[])

    def test_isolation(self):
        with isolated() as (base, env):
            self.assertEqual(Path(env["LEVELER_HOME"]), Path(env["HOME"]) / ".leveler")
            self.assertTrue(all(Path(env[key]).resolve().is_relative_to(base)
                                for key in ("HOME", "LEVELER_HOME", "TMPDIR", "XDG_CONFIG_HOME")))
            self.assertNotIn("OPENAI_API_KEY", env)


class ReleaseValidation(unittest.TestCase):
    def test_reject_missing_or_dirty_release_before_send(self):
        from engine import identity, ROOT
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(ValueError):
                identity(Path(tmp))
        self.assertEqual(identity(ROOT)["commit"], identity()["commit"])


if __name__ == "__main__":
    unittest.main()
