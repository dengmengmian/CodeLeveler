"""The B14 importer rejects stale identity and cannot promote an empty run."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from engine import atomic
import retrieval
from retrieval_checkpoint import replay, verify_build


class Checkpoint(unittest.TestCase):
    def test_forbidden_build_difference_and_overridden_gate(self):
        candidate = dict(commit="a", tree="b", lock="c", worktree=None)
        stamp = dict(candidate, dataset_sha256=retrieval.FROZEN,
                     binary_sha256="d", binary="e", scorer_sha256="f")
        source = dict(candidate=candidate, build_stamp=stamp, other_tool_changes=["products/example.rs"])
        with patch("retrieval_checkpoint.identity", return_value=candidate):
            with self.assertRaisesRegex(ValueError, "product or evaluator"):
                verify_build(source, stamp, None, None)
            with self.assertRaisesRegex(ValueError, "stamp fields"):
                verify_build(source, dict(stamp, passed=True), None, None)

    def test_empty_retrieval_cannot_be_upgraded_in_summary_or_in_sample(self):
        fixture = retrieval.generate()
        labels = {n["key"]: n["key"] for n in fixture["notes"]}
        header = dict(index_bytes=0, max_notes=16, max_bytes=2400, cold_us=0, update_us=0,
                      paths=labels, node_ids=labels)
        rows = [header]
        rows.extend(dict(id=c["id"], elapsed_us=0, recall_us=0, tokens=0,
                         brief="", rendered="") for c in fixture["cases"])
        rows.append(dict(unchanged=True, snapshotted=1 + sum(
            n["status"] != "forget" for n in fixture["notes"])))
        scored = list(retrieval.score(fixture, rows))
        summary = retrieval.summarize(scored)
        self.assertFalse(summary["passed"])
        summary.update({k: v for k, v in header.items() if k not in ("paths", "node_ids")})
        summary.update(model_requests=0, extra_cost_usd=0)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            atomic(root / "cases.json", fixture)
            atomic(root / "summary.json", summary)
            (root / "capture.log").write_text(
                "".join("MSM_ROW " + json.dumps(r) + "\n" for r in rows)
                + f"test {retrieval.TEST} ... ok\n1 passed; 0 failed; 0 ignored\n")
            result = root / "results.jsonl"
            result.write_text("".join(json.dumps(r) + "\n" for r in scored))
            self.assertFalse(replay(root, {})[0]["passed"])
            atomic(root / "summary.json", dict(summary, passed=True))
            with self.assertRaisesRegex(ValueError, "aggregate"):
                replay(root, {})
            result.write_text("".join(json.dumps(r) + "\n" for r in scored[:-1]))
            with self.assertRaisesRegex(ValueError, "sample results"):
                replay(root, {})
