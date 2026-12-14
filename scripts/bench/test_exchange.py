"""Small exchanges with real files and a simulated platform."""
import json
import os
import shutil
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
        self.extra = {}
        self.model = x.RunnerModel(self.runner)

    def response(self, action, *args):
        self.assertIn(self.receipt["id"], args)
        return {"verbose": self.diagnostic}, dict(ok=True, command="pull", data=dict(source_set="main", generation="a"*40,
                        provider="ibcmd", baseline={"check": "ready", "accept": "accepted"}[action]))

    def export(self, runner, stage, report):
        x.ex.write_files(str(stage), {self.name: x.ex.marked(b"local", "edit"), "Configuration.xml": b"same", **self.extra})
        return self.receipt

    def review(self, history=None):
        with patch.object(x, "snapshot", side_effect=self.export):
            return self.model.preview(self.name, "edit", self.report, history)

    def apply(self, review, choice="incoming"):
        return self.model.apply_choice(review, choice, self.report)

    def test_incoming_has_one_comparison_and_checks_each_new_state(self):
        review = self.review()
        self.assertEqual(self.apply(review), "accepted")
        self.assertEqual(self.file.read_bytes(), x.ex.marked(b"local", "edit"))
        self.assertEqual([call.args[0] for call in self.runner.must.call_args_list], ["check", "accept"])
        scans = self.report["scans"]
        self.assertEqual([row["reason"] for row in scans], [
            "project before export", "snapshot for comparison"])
        self.assertEqual([row["reason"] for row in self.report["object_checks"]], [
            "project after export", "project after choice", "snapshot after choice",
            "project after generation check", "snapshot after generation check",
            "project before acceptance", "snapshot before acceptance",
            "project after acceptance", "snapshot after acceptance"])
        self.assertTrue(all(row["files"] == 2 for row in scans))

    def test_unrelated_file_is_read_once_and_survives_selection(self):
        other = "CommonModules/Other/Ext/Module.bsl"
        x.ex.write_files(str(self.src), {other: b"other"})
        self.extra[other] = b"other"
        with patch.object(x, "read_file", wraps=x.read_file) as read, \
                patch.object(x.os, "scandir", wraps=x.os.scandir) as listed:
            dest = self.review()
            path = self.src / other
            stamp = path.stat()
            path.write_bytes(b"OTHER")
            os.utime(path, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
            (dest / other).write_bytes(b"untrusted copy")
            self.assertEqual(self.apply(dest), "accepted")
            self.assertEqual(path.read_bytes(), b"OTHER")
            self.assertEqual(path.stat().st_mtime_ns, stamp.st_mtime_ns)
            paths = [a.args[0] for a in read.call_args_list]
            directories = [a.args[0] for a in listed.call_args_list]
            for tree in (self.src, dest):
                root = x.filesystem_path(tree)
                self.assertEqual(directories.count(root), 1)
                self.assertEqual(directories.count(root / "CommonModules"), 1)
                self.assertEqual(paths.count(root / other), 1)
        self.assertEqual(len(self.report["scans"]), 2)
        self.assertTrue(self.report["object_checks"])
        self.assertIsNone(self.model.decision)

    def test_descriptor_and_object_membership_are_part_of_selection(self):
        descriptor = "CommonModules/Example.xml"
        related = "CommonModules/Example/Ext/Other.bsl"
        self.extra = {descriptor: b"xml", related: b"related"}
        x.ex.write_files(str(self.src), self.extra)
        dest = self.review()
        for tree in (self.src, dest):
            for name, original in self.extra.items():
                item = tree / name
                item.write_bytes(original.upper())
                with self.assertRaises(x.ex.StepFailed):
                    self.apply(dest)
                item.unlink()
                with self.assertRaises((x.ex.StepFailed, FileNotFoundError)):
                    self.apply(dest)
                item.write_bytes(original)
            added = tree / "CommonModules/Example/Ext/new.xml"
            added.touch()
            with self.assertRaises(x.ex.StepFailed):
                self.apply(dest)
            added.unlink()
        self.runner.must.assert_not_called()
        self.assertEqual(self.file.read_bytes(), b"local")

    def test_missing_descriptor_may_not_appear_and_parent_may_not_be_replaced(self):
        dest = self.review()
        descriptor = self.src / "CommonModules/Example.xml"
        descriptor.touch()
        with self.assertRaises(x.ex.StepFailed):
            self.apply(dest)
        descriptor.unlink()
        for tree in (self.src, dest):
            for rel in ("CommonModules/Example/Ext", "CommonModules/Example", "CommonModules", "."):
                parent = tree / rel
                moved = self.work / "saved"
                parent.rename(moved)
                try:
                    shutil.copytree(moved, parent)
                    with self.assertRaises(x.ex.StepFailed):
                        self.apply(dest)
                finally:
                    shutil.rmtree(parent)
                    moved.rename(parent)
        self.runner.must.assert_not_called()

    def test_unsaved_buffer_or_another_binding_refuses_without_check(self):
        dest = self.review()
        for name in (self.name, str(self.file), self.file.as_posix(), "dir/../" + self.name,
                     "CommonModules/Example.xml", "Configuration.xml", self.name.replace("/", "\\")):
            with self.subTest(buffer=name), self.assertRaises(x.ex.StepFailed):
                self.model.apply_choice(dest, "incoming", self.report, dirty_buffers=[name])
        self.stand.infobase = "another"
        with self.assertRaises(x.ex.StepFailed):
            self.apply(dest)
        self.runner.must.assert_not_called()
        self.assertEqual(self.file.read_bytes(), b"local")

    def test_project_modified_during_export_is_rejected_before_display(self):
        def edit(*args):
            self.file.write_bytes(b"late")
            return self.export(*args)

        with patch.object(x, "snapshot", side_effect=edit), self.assertRaises(x.ex.StepFailed):
            self.model.preview(self.name, "edit", self.report)
        self.assertIsNone(self.model.decision)
        self.assertEqual(self.file.read_bytes(), b"late")

    def test_related_snapshot_change_during_generation_check_prevents_write(self):
        dest = self.review()

        def edit(*args):
            (dest / "Configuration.xml").write_bytes(b"late")
            return self.response(*args)

        self.runner.must.side_effect = edit
        with self.assertRaises(x.ex.StepFailed):
            self.apply(dest)
        self.assertEqual(self.file.read_bytes(), b"local")
        self.assertEqual(self.runner.must.call_count, 1)

    def test_snapshot_change_after_write_leaves_pending_before_accept(self):
        dest = self.review()
        write = x.replace_module

        def change(*args):
            write(*args)
            (dest / self.name).write_bytes(b"late")

        with patch.object(x, "replace_module", side_effect=change), self.assertRaises(x.ex.StepFailed):
            self.apply(dest)
        self.assertEqual(self.runner.must.call_count, 1)
        self.assertEqual(self.file.read_bytes(), x.ex.marked(b"local", "edit"))
        self.assertEqual(len(list(self.work.glob("attempt-*/pending.json"))), 1)
        self.assertNotIn("baseline", self.report)

    def test_late_write_during_accept_preserves_receipt_and_actual_outcome(self):
        dest = self.review()

        def change(action, *args):
            if action == "accept":
                self.file.write_bytes(b"later")
            return self.response(action, *args)

        self.runner.must.side_effect = change
        with self.assertRaises(x.ex.StepFailed):
            self.apply(dest)
        self.assertEqual(self.report["baseline"], "accepted")
        self.assertEqual(self.file.read_bytes(), b"later")
        self.assertEqual(len(list(self.work.glob("attempt-*/pending.json"))), 1)
        with self.assertRaises(x.ex.StepFailed):
            self.apply(dest)
        self.assertEqual(self.runner.must.call_count, 2)

    def history(self, start, end, *events, complete=True, epoch="one"):
        def revision(number):
            return x.Revision(self.model.binding(), epoch, number)
        return x.History(revision(start), revision(end), events, complete)

    def test_confirmed_idle_revision_has_no_file_reads_or_listings_across_restart(self):
        h = self.history(4, 4)
        self.model.project_state(self.report, h)
        with patch.object(x, "read_file", wraps=x.read_file) as read, \
                patch.object(x.os, "scandir", wraps=x.os.scandir) as listed:
            state = self.model.project_state(self.report, h)
            read.assert_not_called()
            listed.assert_not_called()
        self.assertEqual(self.report["index"]["mode"], "reused")
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))
        restarted = x.RunnerModel(self.runner)
        self.assertEqual(restarted.project_state(self.report, h), state)
        self.assertEqual(self.report["index"]["mode"], "reused")
        self.assertEqual(self.report["source_io"]["opened"], 0)
        self.assertEqual(len(self.report["scans"]), 1)
        self.runner.must.assert_not_called()

    def test_warm_review_reuses_only_project_and_rescans_new_snapshot(self):
        h = self.history(3, 3)
        first = self.review(h)
        (first / self.name).write_bytes(b"changed")
        self.assertEqual(self.apply(first, "cancel"), "cancelled")
        self.report = {"scans": []}
        dest = self.review(h)
        self.assertNotEqual(first, dest)
        self.assertEqual(self.report["index"]["mode"], "reused")
        self.assertEqual([r["reason"] for r in self.report["scans"]], ["snapshot for comparison"])
        self.assertEqual(self.apply(dest), "accepted")
        state = self.model.project_state(self.report, h)
        self.assertEqual(self.report["index"]["mode"], "rebuilt")
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))

    def test_confirmed_write_and_other_edit_refresh_each_file_once(self):
        other = "CommonModules/Other/Ext/Module.bsl"
        self.extra[other] = b"other"
        x.ex.write_files(str(self.src), self.extra)
        dest = self.review(self.history(0, 0))
        (self.src / other).write_bytes(b"OTHER")
        self.assertEqual(self.model.apply_choice(dest, "incoming", self.report, [other]), "accepted")
        history = self.history(0, 3, (1, other), (2, self.name), (3, self.name))
        with patch.object(x, "read_file", wraps=x.read_file) as read:
            state = self.model.project_state(self.report, history)
            self.assertEqual(read.call_count, 2)
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))
        self.assertEqual(self.report["index"], {"mode": "incremental", "updated": 2})
        self.model.project_state(self.report, self.history(3, 3))
        self.assertEqual(self.report["index"]["mode"], "reused")
        self.assertEqual(len(self.report["scans"]), 2)

    def test_history_with_removed_parent_or_file_becoming_directory_rebuilds(self):
        for directory in (False, True):
            self.model.project_state(self.report, self.history(0, 0))
            self.file.unlink()
            if directory:
                self.file.mkdir()
            else:
                self.file.parent.rmdir()
            state = self.model.project_state(self.report, self.history(0, 1, (1, self.name)))
            self.assertEqual(state, x.scan(self.src, [], "independent reference"))
            self.assertEqual(self.report["index"]["mode"], "rebuilt")
            if directory:
                self.file.rmdir()
            else:
                self.file.parent.mkdir()
            self.file.write_bytes(b"local")

    def test_incremental_refresh_and_fallback_both_reject_linked_file(self):
        self.model.project_state(self.report, self.history(0, 0))
        (self.work / "alias").hardlink_to(self.file)
        with self.assertRaises(x.ex.StepFailed):
            self.model.project_state(self.report, self.history(0, 1, (1, self.name)))
        self.assertIsNone(self.model.revision)

    def test_index_updates_confirmed_file_and_detects_same_size_same_time(self):
        self.model.project_state(self.report, self.history(0, 0))
        old = self.file.stat()
        self.file.write_bytes(b"LOCAL")
        os.utime(self.file, ns=(old.st_atime_ns, old.st_mtime_ns))
        with patch.object(x, "read_file", wraps=x.read_file) as read:
            observed = self.model.project_state(self.report, self.history(0, 1, (1, self.name)))
            self.assertEqual(read.call_count, 1)
        self.assertEqual(observed, x.scan(self.src, [], "independent reference"))
        self.assertEqual(len(self.report["scans"]), 1)
        self.assertEqual(self.report["index"], {"mode": "incremental", "updated": 1})

    def test_missing_event_gap_restart_and_unconfirmed_history_rebuild(self):
        for history in (self.history(0, 2, (1, self.name)), self.history(0, 2, (2, self.name)),
                        self.history(0, 1, (2, self.name)), self.history(1, 1), self.history(0, 0, epoch="other"),
                        self.history(0, 0, complete=False), None):
            self.model.project_state(self.report, self.history(0, 0))
            self.file.write_bytes(self.file.read_bytes() + b"x")
            state = self.model.project_state(self.report, history)
            self.assertEqual(state, x.scan(self.src, [], "independent reference"))
            self.assertEqual(self.report["index"]["mode"], "rebuilt")

    def test_replaced_root_and_new_base_rebuild_but_one_new_file_is_incremental(self):
        h = self.history(0, 0)
        self.model.project_state(self.report, h)
        saved = self.work / "old"
        self.src.rename(saved)
        shutil.copytree(saved, self.src)
        self.model.project_state(self.report, h)
        self.assertEqual(self.report["index"]["mode"], "rebuilt")
        self.model.project_state(self.report, self.history(0, 0))
        self.stand.infobase = "different"
        self.model.project_state(self.report, self.history(0, 0))
        self.assertEqual(self.report["index"]["mode"], "rebuilt")
        (self.src / "new.xml").touch()
        state = self.model.project_state(self.report, self.history(0, 1, (1, "new.xml")))
        self.assertIn("new.xml", state[0])
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))
        self.assertEqual(self.report["index"], {"mode": "incremental", "updated": 1})

    def test_subtree_move_does_not_match_siblings_and_groups_descendants(self):
        old, new = "CommonModules/A_B", "CommonModules/Moved"
        leaf = "/Ext/Module.bsl"
        x.ex.write_files(str(self.src), {old + leaf: b"a", old + "2" + leaf: b"b",
                                         "CommonModules/AXB" + leaf: b"c"})
        h = self.history(0, 0)
        self.model.project_state(self.report, h)
        (self.src / old).rename(self.src / new)
        queue = x.UnicaQueue(h.end)
        queue.move(1, old, new)
        queue.notify(3, new + leaf)
        queue.notify(4, new + leaf)
        with patch.object(x, "read_file", wraps=x.read_file) as read, \
                patch.object(x.os, "scandir", wraps=x.os.scandir) as listed:
            state = x.RunnerModel(self.runner).project_state(self.report, queue.interval(self.history(0, 4).end))
            self.assertEqual(read.call_count, 1)
            self.assertEqual(listed.call_count, 2)
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))
        self.assertEqual(len(self.report["scans"]), 1)
        self.assertEqual(self.report["index_io"]["rows_written"], 6)

    def test_case_only_move_never_preserves_the_old_spelling(self):
        h = self.history(0, 0)
        self.model.project_state(self.report, h)
        old, new = "CommonModules/Example", "CommonModules/example"
        (self.src / old).rename(self.src / "temp")
        (self.src / "temp").rename(self.src / new)
        queue = x.UnicaQueue(h.end)
        queue.move(1, old, new)
        state = x.RunnerModel(self.runner).project_state(self.report, queue.interval(self.history(0, 2).end))
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))
        self.assertNotIn(self.name, state[0])
        self.assertIn(new + "/Ext/Module.bsl", state[0])

    def test_idle_request_does_not_materialize_or_write_entries(self):
        h = self.history(0, 0)
        self.model.project_state(self.report, h)
        x.RunnerModel(self.runner).project_state(self.report, h, materialize=False)
        io = self.report["index_io"]
        self.assertEqual((io["materialized"], io["rows_read"], io["rows_written"]), (0, 0, 0))
        self.assertEqual(io["update_s"], 0)
        self.assertEqual(self.report["source_io"]["opened"], 0)

    def test_overflow_and_missing_last_event_reconcile_with_restored_mtime(self):
        initial = self.history(0, 0)
        self.model.project_state(self.report, initial)
        for capacity, value in ((1, b"FIRST"), (2, b"OTHER")):
            info = self.file.stat()
            self.file.write_bytes(value)
            os.utime(self.file, ns=(info.st_atime_ns, info.st_mtime_ns))
            queue = x.UnicaQueue(initial.end, capacity)
            queue.notify(1, "Configuration.xml")
            queue.notify(2, "Configuration.xml")
            history = queue.interval(self.history(0, 3).end)
            self.assertEqual(history.complete, capacity == 2)
            state = x.RunnerModel(self.runner).project_state(self.report, history)
            self.assertEqual(state, x.scan(self.src, [], "independent reference"))
            self.assertEqual(self.report["index"]["mode"], "rebuilt")
            self.assertEqual(self.report["source_io"]["opened"], 2)
            self.model.project_state(self.report, initial)

    def test_reconcile_with_reliable_and_unavailable_change_time(self):
        with patch.object(x, "change_time", return_value=10001):
            first = self.model.project_state(self.report)
            self.assertEqual(self.model.project_state(self.report), first)
            self.assertEqual(self.report["source_io"], dict(opened=2, reused=2, hashed=0))
        with patch.object(x, "change_time", return_value=None):
            self.assertEqual(self.model.project_state(self.report), first)
            self.assertEqual(self.report["source_io"], dict(opened=2, reused=0, hashed=2))

    def test_index_rolls_back_when_confirmation_of_transaction_fails(self):
        initial = self.history(0, 0)
        before = self.model.project_state(self.report, initial)
        self.file.write_bytes(b"modified")
        edits = self.history(0, 1, (1, self.name))
        with patch.object(x.ProjectIndex, "tree", side_effect=OSError("interrupted")), self.assertRaises(OSError):
            self.model.project_state(self.report, edits)
        restarted = x.RunnerModel(self.runner)
        with restarted.store({}) as index:
            self.assertEqual(index.tree(), before)
            self.assertEqual(index.state["revision"], ["one", 0])
        state = restarted.project_state(self.report, edits)
        self.assertEqual(self.report["index"]["mode"], "incremental")
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))

    def test_unsafe_event_never_leaves_the_project(self):
        self.model.project_state(self.report, self.history(0, 0))
        for path in ("", ".", "../outside", "a/../outside", "C:/x", "/x", "dir\\name", "a//b"):
            with self.subTest(path=path), self.assertRaises(x.ex.StepFailed):
                self.model.project_state(self.report, self.history(0, 1, (1, path)))

    def test_own_write_requires_event_after_restarting_runner(self):
        h = self.history(0, 0)
        self.apply(self.review(h))
        restarted = x.RunnerModel(self.runner)
        state = restarted.project_state(self.report, h)
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))
        self.assertEqual(self.report["index"]["mode"], "rebuilt")

    def test_refresh_does_not_rebase_an_already_shown_decision(self):
        dest = self.review(self.history(0, 0))
        self.file.write_bytes(b"late")
        self.model.project_state(self.report, self.history(0, 1, (1, self.name)))
        with self.assertRaises(x.ex.StepFailed):
            self.apply(dest)
        self.assertEqual(self.file.read_bytes(), b"late")
        self.runner.must.assert_not_called()

    def test_local_choice_preserves_outgoing_difference(self):
        review = self.review()
        self.assertEqual(self.apply(review, "local"), "accepted")
        self.assertEqual(self.file.read_bytes(), b"local")
        self.assertNotEqual(self.file.read_bytes(), (review / self.name).read_bytes())

    def test_cancel_and_unresolved_do_not_write(self):
        review = self.review()
        self.assertEqual(self.apply(review, "cancel"), "cancelled")
        with self.assertRaises(x.ex.StepFailed):
            self.apply(review, "unknown")
        self.runner.must.assert_not_called()
        self.assertEqual(self.file.read_bytes(), b"local")

    def test_stale_project_or_snapshot(self):
        review = self.review()
        for path in (self.src / "Configuration.xml", review / "Configuration.xml"):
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
        review = self.review(self.history(0, 0))
        self.runner.must.side_effect = [self.response("check", self.receipt["id"]), TimeoutError()]
        with self.assertRaises(TimeoutError):
            self.apply(review)
        self.assertIsNone(self.model.revision)
        state = x.RunnerModel(self.runner).project_state(self.report, self.history(0, 0))
        self.assertEqual(state, x.scan(self.src, [], "independent reference"))
        self.assertEqual(self.report["index"]["mode"], "rebuilt")
        self.assertEqual(self.report["source_io"]["reused"], 0)
        pending, = self.work.glob("attempt-*/pending.json")
        self.assertEqual(json.loads(pending.read_text())["receipt"], self.receipt)
        self.assertEqual((pending.parent / "original").read_bytes(), b"local")
        with self.assertRaises(x.ex.StepFailed):
            self.apply(review)
        self.assertEqual(self.runner.must.call_count, 2)
        self.assertEqual(self.file.read_bytes(), x.ex.marked(b"local", "edit"))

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
