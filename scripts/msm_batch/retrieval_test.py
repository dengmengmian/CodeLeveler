"""Protect the benchmark's labels, integrity and negative controls."""
import copy
import unittest

from retrieval import FROZEN, allowed, digest, generate, score, summarize
from retrieval_hybrid import merge


class RetrievalEvidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dataset = generate()
        cls.paths = {n["key"]: f'06-Memory/Preferences/{n["key"]}.md' for n in cls.dataset["notes"]}

    def rows(self):
        return [{"paths": self.paths}] + [
            {"id": case["id"], "rendered": "", "brief": "", "tokens": 0,
             "elapsed_us": 1, "recall_us": 1} for case in self.dataset["cases"]
        ] + [{"unchanged": True}]

    def test_sample_ids_and_labels_are_frozen(self):
        self.assertEqual(digest(self.dataset), FROZEN)
        cases = self.dataset["cases"]
        self.assertEqual(len({item["id"] for item in cases}), 230)
        notes = {note["key"]: note for note in self.dataset["notes"]}
        for item in cases:
            for key, body in item["targets"].items():
                self.assertIn(body, notes[key]["body"])
                self.assertEqual(allowed(notes[key], item, True) and notes[key]["status"] == "active",
                                 key in item["accessible_targets"])
            if item["classification"] == "ANSWERABLE":
                self.assertTrue(item["accessible_targets"])

    def test_label_without_visible_fact_is_not_a_hit(self):
        rows = self.rows()
        key, body = next(iter(self.dataset["cases"][0]["targets"].items()))
        rows[1]["rendered"] = f'- [cand-1] global {self.paths[key]}\n    - [cand-1.1] Unrelated.\n'
        self.assertIsNone(next(score(self.dataset, rows))["rank"])
        rows[1]["rendered"] = rows[1]["rendered"].replace("Unrelated.", body)
        result = list(score(self.dataset, rows))
        self.assertEqual(result[0]["rank"], 1)
        self.assertFalse(summarize(result)["passed"])

    def test_pathless_current_candidates_and_legacy_evidence(self):
        rows = self.rows()
        key, body = next(iter(self.dataset["cases"][0]["targets"].items()))
        rows[1]["brief"] = f'- node_id=nd_old status=active path="{self.paths[key]}" title="old"\n  {body}\n'
        self.assertEqual(next(score(self.dataset, rows))["turn_rank"], 1)
        ids = {key: "nd_" + key for key in self.paths}
        rows[0]["node_ids"] = ids
        rows[1]["brief"] = f'- node_id={ids[key]} status=active scope=global title=""\n  {body}\n'
        rows[1]["rendered"] = merge("", [(key, body)], self.paths, 2400, 16, ids)
        self.assertNotIn(self.paths[key], rows[1]["rendered"])
        result = next(score(self.dataset, rows))
        self.assertEqual((result["rank"], result["turn_rank"]), (1, 1))
        rows[1]["brief"] = "- node_id=\n"
        with self.assertRaises(RuntimeError):
            next(score(self.dataset, rows))

    def test_invalid_lifecycle_scope_and_omissions(self):
        rows = self.rows()
        notes = self.dataset["notes"]
        examples = [
            next(n for n in notes if n["status"] == status)
            for status in ("draft", "expired", "forget")
        ] + [next(n for n in notes if n["scope"] != "global")]
        rows[1]["rendered"] = "".join(
            f'- [cand-{i}] global {self.paths[n["key"]]}\n    - [cand-{i}.1] X\n'
            for i, n in enumerate(examples, 1))
        result = next(score(self.dataset, rows))
        self.assertGreaterEqual(result["leakage"], 1)
        self.assertEqual(result["forgotten"], 1)
        self.assertEqual(result["inactive"], 2)
        with self.assertRaises((RuntimeError, ValueError)):
            list(score(self.dataset, rows[:-2] + rows[-1:]))
        modified = copy.deepcopy(rows)
        modified[-1]["unchanged"] = False
        with self.assertRaises(RuntimeError):
            list(score(self.dataset, modified))

    def test_gates_require_each_path_to_pass_independently(self):
        results = list(score(self.dataset, self.rows()))
        for row in results:
            if row["classification"] == "ANSWERABLE":
                row["rank"] = 1
        self.assertFalse(summarize(results)["passed"])
        for row in results:
            if row["classification"] == "ANSWERABLE":
                row["turn_rank"] = 1
        self.assertTrue(summarize(results)["passed"])
        for row in results:
            if row["category"] == "control":
                row["turn_rank"] = None
        self.assertFalse(summarize(results)["passed"])

    def test_same_fact_is_not_charged_twice_in_hybrid_replay(self):
        key, body = next(iter(self.dataset["cases"][0]["targets"].items()))
        first = merge("", [(key, body), (key, body)], self.paths, 2400, 16)
        self.assertEqual(first.count(body), 1)
        clipped = merge("", [(key, body)], self.paths, len(first.encode()) - 1, 16)
        self.assertEqual(clipped, "")


if __name__ == "__main__":
    unittest.main()
