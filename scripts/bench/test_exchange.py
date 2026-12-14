"""Small exchanges with real files and a simulated platform."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
from uuid import uuid4

import exchange as x


class Exchange(unittest.TestCase):
    diagnostic = ("[verbose] end=ibcmd.generation elapsed_ms=4\n"
                  "[verbose] total_ms=10 platform_ms=4 client_wait_ms=1 runner_other_ms=5 scope=ibcmd,designer,agent\n")

    def test_timing_requires_exact_platform_operations_and_one_complete_total(self):
        parse = lambda value: x.parse_timing(value, ["ibcmd.generation"])
        result = parse("noise\n" + self.diagnostic)
        self.assertEqual(result["operations"], [("ibcmd.generation", 4)])
        self.assertEqual(result["runner_other_ms"], 5)
        for bad in ("", self.diagnostic * 2, self.diagnostic.replace("=4", "=6"),
                    self.diagnostic.replace("generation", "export")):
            with self.assertRaises(x.ex.StepFailed):
                parse(bad)

    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name).resolve()
        self.project = self.work / "project"
        self.src = self.project / "src/main"
        self.name = "CommonModules/Example/Ext/Module.bsl"
        self.file = self.src / self.name
        self.file.parent.mkdir(parents=True)
        (self.project / ".build").mkdir()
        self.file.write_bytes(b"local")
        (self.src / "Configuration.xml").write_bytes(b"same")
        self.stand = SimpleNamespace(work=self.work, project=self.project, src=self.src, ibcmd=__file__)
        self.runner = Mock(stand=self.stand)
        self.receipt = dict(id=str(uuid4()), generation="a"*40, provider="ibcmd", base_generation=None)
        self.report = {"scans": []}
        self.runner.must.side_effect = self.response

    def response(self, action, *args):
        self.assertIn(self.receipt["id"], args)
        return {"verbose": self.diagnostic}, dict(ok=True, command="pull", data=dict(source_set="main", generation="a"*40,
                        provider="ibcmd", baseline={"check": "ready", "accept": "accepted"}[action]))

    def export(self, runner, stage, report):
        x.ex.write_files(str(stage), {self.name: x.ex.marked(b"local", "edit"), "Configuration.xml": b"same"})
        return self.receipt

    def review(self):
        with patch.object(x, "snapshot", side_effect=self.export):
            return x.preview(self.runner, self.name, "edit", self.report)

    def apply(self, review, choice="incoming"):
        return x.apply_choice(self.runner, review, choice, self.report)

    def test_incoming_has_one_comparison_and_checks_each_new_state(self):
        review = self.review()
        self.assertEqual(self.apply(review), "accepted")
        self.assertEqual(self.file.read_bytes(), x.ex.marked(b"local", "edit"))
        self.assertEqual([call.args[0] for call in self.runner.must.call_args_list], ["check", "accept"])
        scans = self.report["scans"]
        self.assertEqual([row["reason"] for row in scans], [
            "project before export", "snapshot for comparison", "project after export",
            "project after choice", "snapshot after choice", "project after generation check",
            "snapshot before acceptance"])
        self.assertTrue(all(row["files"] == 2 for row in scans))

    def test_local_choice_preserves_outgoing_difference(self):
        review = self.review()
        self.assertEqual(self.apply(review, "local"), "accepted")
        self.assertEqual(self.file.read_bytes(), b"local")
        self.assertNotEqual(self.file.read_bytes(), (review[1] / self.name).read_bytes())

    def test_cancel_and_unresolved_do_not_write(self):
        review = self.review()
        self.assertEqual(self.apply(review, "cancel"), "cancelled")
        with self.assertRaises(x.ex.StepFailed):
            self.apply(review, "unknown")
        self.runner.must.assert_not_called()
        self.assertEqual(self.file.read_bytes(), b"local")

    def test_stale_project_or_snapshot(self):
        review = self.review()
        for path in (self.src / "Configuration.xml", review[1] / "Configuration.xml"):
            path.write_bytes(b"late")
            with self.assertRaises(x.ex.StepFailed):
                self.apply(review)
            path.write_bytes(b"same")
        self.runner.must.assert_not_called()
        self.assertEqual(self.file.read_bytes(), b"local")

    def test_moved_generation(self):
        review = self.review()
        self.runner.must.side_effect = None
        _, reply = self.response("check", self.receipt["id"])
        reply["data"]["generation"] = "b"*40
        self.runner.must.return_value = {}, reply
        with self.assertRaises(x.ex.StepFailed):
            self.apply(review)
        self.assertEqual(self.file.read_bytes(), b"local")

    def test_edit_during_check(self):
        review = self.review()

        def edit(*args):
            self.file.write_bytes(b"late")
            return self.response(*args)

        self.runner.must.side_effect = edit
        with self.assertRaises(x.ex.StepFailed):
            self.apply(review)
        self.assertEqual(self.file.read_bytes(), b"late")

    def test_lost_confirmation_preserves_receipt_and_refuses_rewrite(self):
        review = self.review()
        self.runner.must.side_effect = [self.response("check", self.receipt["id"]), TimeoutError()]
        with self.assertRaises(TimeoutError):
            self.apply(review)
        pending, = self.work.glob("attempt-*/pending.json")
        self.assertEqual(json.loads(pending.read_text())["receipt"], self.receipt)
        self.assertEqual((pending.parent / "original").read_bytes(), b"local")
        with self.assertRaises(x.ex.StepFailed):
            self.apply(review)
        self.assertEqual(self.runner.must.call_count, 2)
        self.assertEqual(self.file.read_bytes(), review[-1])

    def test_late_refusal_leaves_no_extra_source(self):
        parent = self.file.parent.stat()
        attempt = self.work / "attempt"
        attempt.mkdir()
        with self.assertRaises(x.ex.StepFailed):
            x.replace_module(self.file, b"obsolete", b"receipt", parent, attempt)
        self.assertEqual(list(self.file.parent.iterdir()), [self.file])
        self.assertEqual(self.file.read_bytes(), b"local")

    def test_unexpected_recipe_refused(self):
        for directory in (self.work / "ib", self.project / ".git", self.project / ".local"):
            directory.mkdir()
        (self.work / "ib/1Cv8.1CD").touch()
        (self.work / "OWNER.md").write_text(x.describe.CREATED_MARK)
        (self.project / "v8project.local.yaml").touch()
        config = self.project / "v8project.yaml"
        self.stand.__dict__.update(created=True, infobase=self.work / "ib", config=config,
                                   source_set="main", source_path="src/main", platform="8.5")
        config.write_text(x.bench.project_recipe(self.stand) + "localPath: ../other")
        with self.assertRaisesRegex(x.ex.StepFailed, "unexpected project recipe"):
            x.validate_stand(self.stand)

    def test_only_owned_stands(self):
        self.stand.created = False
        with self.assertRaises(x.ex.StepFailed):
            x.validate_stand(self.stand)

    def test_long_relative_path_in_snapshot(self):
        name = "/".join(["deep" * 19] * 3 + ["Module.bsl"])
        deep = x.filesystem_path(self.src / name)
        deep.parent.mkdir(parents=True)
        try:
            deep.write_bytes(b"long")
            files, _ = x.scan(self.src, [], "long path")
            self.assertIn(name, files)
        finally:
            deep.unlink(missing_ok=True)
            for directory in list(deep.parents)[:3]:
                directory.rmdir()

    def test_linked_file_is_not_an_input(self):
        (self.src / "alias").hardlink_to(self.file)
        with self.assertRaises(x.ex.StepFailed):
            self.review()

    def test_protocol_requires_rejection_receipt_and_same_nonce(self):
        nonce = str(uuid4())
        selected = dict(phase="selected", version=1, nonce=nonce, provider={"selected": "ibcmd"},
                        executor=dict(kind="local", executable=__file__, endpoint=None))
        ready = dict(phase="ready", version=1, nonce=nonce, command="pull", requested_mode="FULL",
                     mode="FULL", source_set="main", extension=None, provider_dispatched=True,
                     target_path=self.src, stage_path=self.work, merge_baseline=self.receipt)
        end = dict(phase="terminal", version=1, nonce=nonce, publication="not_published", memory="unchanged",
                   result=dict(command="pull", ok=False, error=dict(code="invalid_argument")))

        def exchange(*frames):
            replies = []
            self.assertEqual(x.handshake(iter(frames).__next__, replies.append, self.work, self.stand), self.receipt)
            self.assertEqual([r["decision"] for r in replies], ["continue", "rejected"])

        exchange(selected, ready, end)
        for changes in (dict(nonce=str(uuid4())), dict(publication="unknown"), dict(memory="saved")):
            with self.assertRaises(x.ex.StepFailed):
                exchange(selected, ready, end | changes)
        for changes in (dict(phase="terminal"), dict(merge_baseline=None), dict(target_path=self.work)):
            with self.assertRaises(x.ex.StepFailed):
                exchange(selected, ready | changes, end)


if __name__ == "__main__":
    unittest.main()
