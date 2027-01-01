"""Verify that test Workers cannot discover the enclosing product checkout."""
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

import engine
import resilience


class FixtureGitTests(unittest.TestCase):
    def assert_boundary(self, root, env, workspace):
        def git(*args, child_env=env):
            return subprocess.run(
                ["git", *args], cwd=workspace, env=child_env, capture_output=True, text=True,
                timeout=60,
            )

        # Include children that clear inherited Git variables.
        scrubbed = {key: value for key, value in env.items() if not key.startswith("GIT_")}
        for context in (env, scrubbed):
            result = git("rev-parse", "--show-toplevel", child_env=context)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertNotEqual(git("rev-parse", "--git-dir", child_env=context).returncode, 0)
        self.assertEqual(env["GIT_CEILING_DIRECTORIES"], str(root))
        # Deliberately created repositories inside a fixture still work.
        git("init", "-q").check_returncode()
        self.assertEqual(Path(git("rev-parse", "--show-toplevel").stdout.strip()), workspace)

    def test_generic_worker_in_nested_test_temp(self):
        with engine.isolated() as (root, env):
            with TemporaryDirectory(dir=env["TMPDIR"]) as folder:
                self.assert_boundary(root, env, Path(folder))

    def test_crash_worker_in_project(self):
        (engine.ROOT / "target").mkdir(exist_ok=True)
        with TemporaryDirectory(dir=engine.ROOT / "target") as folder:
            root = Path(folder)
            self.assert_boundary(root, resilience.isolated(root), root / "project")


if __name__ == "__main__":
    unittest.main()
