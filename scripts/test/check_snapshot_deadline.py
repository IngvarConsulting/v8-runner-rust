"""Run against a binary containing both quality run and infobase snapshot."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class SnapshotDeadline(unittest.TestCase):
    def test_native_steps_observe_the_plan_deadline(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "v8project.yaml").write_text("workPath: work\nformat: DESIGNER\n", encoding="utf-8")
            (root / "base").mkdir()
            database = root / "base" / "1Cv8.1CD"
            with database.open("wb") as stream:
                stream.truncate(16 * 1024 * 1024)

            def step(target, base, args, timeout):
                plan = {
                    "profile": "ci",
                    "steps": [{"id": "seed", "group": "CI", "name": "seed", "required": True}],
                    "actions": {"seed": {
                        "tool": "runner",
                        "args": ["--infobase", "File=" + base, "infobase", *args],
                        "timeout_ms": timeout,
                    }},
                }
                (root / "plan.json").write_text(json.dumps(plan), encoding="utf-8")
                result = subprocess.run(
                    [RUNNER, "quality", "run", "--plan", "plan.json", "--out", "run-" + target,
                     "--json-message"],
                    cwd=root, capture_output=True, timeout=60,
                )
                reply = json.loads(result.stdout)
                self.assertIn("report", reply["data"], reply)
                report = root / reply["data"]["report"] / "report.json"
                row = json.loads(report.read_text(encoding="utf-8"))["steps"][0]
                if timeout == 1:
                    self.assertNotEqual(result.returncode, 0, row)
                    self.assertEqual(row["reason"], "runner step timed out")
                    self.assertFalse((root / target).exists())
                else:
                    self.assertEqual(result.returncode, 0, row)
                    self.assertEqual(row["status"], "completed")
                    self.assertTrue((root / target).is_dir())
                self.assertEqual(list(root.glob(".snapshot-*")), [])

            step("late-image", "base", ["snapshot", "--output", "late-image"], 1)
            step("image", "base", ["snapshot", "--output", "image"], 30000)
            step("late-copy", "late-copy", ["create", "--from-snapshot", "image"], 1)
            step("copy", "copy", ["create", "--from-snapshot", "image"], 30000)
            self.assertEqual((root / "copy" / "1Cv8.1CD").read_bytes(), database.read_bytes())


if __name__ == "__main__":
    RUNNER = Path(sys.argv.pop(1)).resolve()
    unittest.main()
