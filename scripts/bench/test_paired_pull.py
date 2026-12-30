"""No platform required."""
import unittest
from unittest.mock import Mock, patch
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace

import paired_pull as p


class Pairs(unittest.TestCase):
    def rows(self):
        return [dict(rep=i, status=i, push=i*2, runner=dict(cycle=14, seconds=1000 if not i else 13.0001),
                     batch=dict(seconds=10), agent=dict(seconds=11)) for i in range(5)]

    def test_balanced(self):
        for mode, refs in p.MODES.items():
            for ref in refs:
                orders = [p.order(mode, rep) for rep in range(1, 5)]
                self.assertEqual(sum(o.index("runner") < o.index(ref) for o in orders), 2)

    def test_precision_warmup_and_following_cost(self):
        result = p.summarize("module-cold", self.rows())
        self.assertAlmostEqual(result["excess"], .0001)
        self.assertEqual(result["following"], dict(status=2.5, push=5))
        self.assertEqual(len(result["pairs"]), 4)

    def test_faster_median_not_fastest_per_round(self):
        rows = self.rows()
        for row, value in zip(rows[1:], (1, 8, 10, 11)):
            row["agent"]["seconds"] = value
        summary = p.summarize("module-cold", rows)
        self.assertEqual(summary["reference"], "agent")
        self.assertAlmostEqual(summary["delta"], 4.0001)
        self.assertLess(summary["pairs"][-1], 3)

    def test_percent(self):
        rows = self.rows()
        for row in rows:
            row["ibcmd"] = dict(seconds=300)
        self.assertEqual(p.summarize("full-ibcmd", rows)["budget"], 6)

    def test_missing_pair(self):
        with self.assertRaises(p.ex.StepFailed):
            p.summarize("module-live", self.rows()[:-1])

    def test_existing_directory_is_never_a_stand(self):
        with TemporaryDirectory() as tmp:
            with self.assertRaises(FileExistsError):
                p.Series(SimpleNamespace(out=Path(tmp)))

    def test_skipped_push_releases_the_base_before_the_next_edit(self):
        series = object.__new__(p.Series)
        series.live = True
        series.runner = Mock()
        step = dict(mode="skipped", ok=True, applied=False)
        series.runner.must.return_value = (dict(seconds=.1), dict(data=dict(steps=[step])))
        row = {}
        with patch.object(p, "verify_status", return_value=dict(seconds=.2)):
            series.following(row)
        self.assertEqual(row, dict(status=.2, push=.1))
        series.runner.must.assert_called_with("after-push", "agent", "release")

    def test_full_dump_cannot_pass_as_delta(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Module.bsl").touch()
            (root / "Configuration.xml").touch()
            with self.assertRaises(p.ex.StepFailed):
                p.verify_delta(root, "Module.bsl", p.tree(root))

    def test_tree_detects_content_and_extra_files(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "m").write_bytes(b"a")
            baseline = p.tree(root)
            (root / p.CDI).write_bytes(b"x")
            self.assertEqual(p.tree(root), baseline)
            (root / "m").write_bytes(b"b")
            self.assertNotEqual(p.tree(root), baseline)
            (root / "m").write_bytes(b"a")
            (root / "extra").touch()
            self.assertNotEqual(p.tree(root), baseline)


if __name__ == "__main__":
    unittest.main()
