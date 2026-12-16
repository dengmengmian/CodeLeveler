"""Behaviour pins for the local dogfood model config reader.

The config itself (`dogfood/models.yaml`) is intentionally local and untracked;
these tests use temporary files so the reader's contract is independent of the
machine's current model list.

Run with: python3 -m unittest discover -s scripts/tests
"""

from __future__ import annotations

import importlib.util
import os
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

_HERE = Path(__file__).resolve().parent
_MODULE_PATH = _HERE.parent / "dogfood_models.py"

_spec = importlib.util.spec_from_file_location("dogfood_models", str(_MODULE_PATH))
dogfood_models = importlib.util.module_from_spec(_spec)
sys.modules["dogfood_models"] = dogfood_models
_spec.loader.exec_module(dogfood_models)


VALID = """\
default: a
models:
  a:
    provider: p
    model_id: model-a
    refs:
      codeleveler: p/model-a
      openai_chat: model-a
    capabilities:
      vision: true
  b:
    enabled: false
    provider: p
    model_id: model-b
    refs:
      codeleveler: p/model-b
"""


class DogfoodModelsTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = Path(self._tmp.name)

    def write(self, text, name="models.yaml"):
        path = self.dir / name
        path.write_text(textwrap.dedent(text), encoding="utf-8")
        return path

    def test_default_and_client_refs(self):
        path = self.write(VALID)
        self.assertEqual(dogfood_models.ref(path=path), "p/model-a")
        self.assertEqual(dogfood_models.ref("a", client="openai_chat", path=path), "model-a")

    def test_disabled_model_is_not_selectable_or_listed(self):
        path = self.write(VALID)
        self.assertEqual(list(dogfood_models.models(path=path)), ["a"])
        self.assertIn("b", dogfood_models.models(path=path, include_disabled=True))
        with self.assertRaises(dogfood_models.DogfoodConfigError):
            dogfood_models.ref("b", path=path)

    def test_unknown_model_fails(self):
        path = self.write(VALID)
        with self.assertRaises(dogfood_models.DogfoodConfigError):
            dogfood_models.ref("missing", path=path)

    def test_unknown_default_fails(self):
        path = self.write(VALID.replace("default: a", "default: missing"))
        with self.assertRaises(dogfood_models.DogfoodConfigError):
            dogfood_models.load(path=path)

    def test_missing_codeleveler_ref_fails(self):
        path = self.write(
            """\
            default: a
            models:
              a:
                model_id: model-a
                refs:
                  openai_chat: model-a
            """
        )
        with self.assertRaises(dogfood_models.DogfoodConfigError):
            dogfood_models.load(path=path)

    def test_missing_file_fails_with_path(self):
        path = self.dir / "nope.yaml"
        with self.assertRaises(dogfood_models.DogfoodConfigError) as ctx:
            dogfood_models.load(path=path)
        self.assertIn(str(path), str(ctx.exception))

    def test_env_override_selects_config(self):
        path = self.write(VALID)
        old = os.environ.get("LEVELER_DOGFOOD_CONFIG")
        os.environ["LEVELER_DOGFOOD_CONFIG"] = str(path)
        try:
            self.assertEqual(dogfood_models.ref(), "p/model-a")
        finally:
            if old is None:
                os.environ.pop("LEVELER_DOGFOOD_CONFIG", None)
            else:
                os.environ["LEVELER_DOGFOOD_CONFIG"] = old

    def test_model_override_wins_over_config(self):
        path = self.write(VALID)
        old = os.environ.get("LEVELER_DOGFOOD_MODEL")
        os.environ["LEVELER_DOGFOOD_MODEL"] = "override/model"
        try:
            self.assertEqual(dogfood_models.selected_ref(path=path), "override/model")
        finally:
            if old is None:
                os.environ.pop("LEVELER_DOGFOOD_MODEL", None)
            else:
                os.environ["LEVELER_DOGFOOD_MODEL"] = old

    def test_capability_requirement_is_enforced(self):
        path = self.write(VALID)
        self.assertEqual(dogfood_models.ref(require={"vision": True}, path=path), "p/model-a")
        with self.assertRaises(dogfood_models.DogfoodConfigError):
            dogfood_models.ref(require={"tool_calling": True}, path=path)

    def test_invalid_yaml_fails(self):
        path = self.write("default: [unclosed\n")
        with self.assertRaises(dogfood_models.DogfoodConfigError):
            dogfood_models.load(path=path)

    def test_comments_and_block_scalars_follow_the_real_config(self):
        # `dogfood/models.yaml` uses comments and `>-` folded text. The reader
        # is stdlib-only (the lab runs it under an isolated HOME with no
        # PyYAML), so these forms are pinned here.
        path = self.write(
            """\
            # local model choices
            default: a  # the selected entry
            models:
              a:
                model_id: model-a
                status: >-
                  verified 2026-12-14: chat 200;
                  tool_calls 200.
                notes: |
                  first line
                  second line
                refs:
                  codeleveler: p/model-a
            """
        )
        found = dogfood_models.entry("a", path)
        self.assertEqual(found["status"], "verified 2026-12-14: chat 200; tool_calls 200.")
        self.assertEqual(found["notes"], "first line\nsecond line\n")
        self.assertEqual(dogfood_models.ref(path=path), "p/model-a")


if __name__ == "__main__":
    unittest.main()
