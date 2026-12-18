"""Release benchmark controls without 1C or a working database."""
import contextlib
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch
from uuid import uuid4

import executors as ex
import release
import release_mutations as mut


def samples(a, b):
    return [dict(event="measure", scenario="status", role=role, series=i, rep=1,
                 seconds=seconds, verified=True, ok=True)
            for role, pair in (("base", a), ("candidate", b))
            for i, seconds in enumerate(pair, 1)]


class Benchmark(unittest.TestCase):
    def test_both_thresholds_strict_in_both_series(self):
        def verdict(a, b):
            return next(release.compare(samples(a, b), ["status"], 1))[-1]
        self.assertEqual(verdict([2, 2], [2.31, 2.31]), "warning")
        self.assertEqual(verdict([2, 2], [2.31, 2.3]), "ok")
        self.assertEqual(verdict([1, 1], [1.2, 1.21]), "ok")
        self.assertEqual(verdict([1, 1], [1.201, 1.201]), "warning")

    def test_incomplete_duplicate_nan_or_failed(self):
        rows = samples([1, 1], [2, 2])
        for bad in [rows[:-1], rows + [rows[0]], [dict(rows[0], verified=False), *rows[1:]],
                    [dict(rows[0], seconds=float("nan")), *rows[1:]]]:
            self.assertEqual(next(release.compare(bad, ["status"], 1))[-1], "incomplete")

    def test_v2_cannot_hide_missing_base(self):
        rows = [dict(r, scenario=release.PROJECT[0]) for r in samples([1, 1], [2, 2])[2:]]
        self.assertEqual(next(release.compare(rows, release.PROJECT, 1))[-1], "incomplete")
        self.assertEqual(next(release.compare(rows, release.PROJECT, 1, True))[-1], "v2 only")

    def test_history_integrity(self):
        version = dict(version="0.19.14", project=False)
        records = [dict(event="start", suite="speed", reps=1, base=version,
                        candidate=dict(version, version="0.20.0"))]
        for role in ("base", "candidate"):
            records.append(dict(event="ready", tree="same", role=role))
            for i in (1, 2):
                records.append(dict(event="restored", series=i, role=role))
        for name in release.DISK:
            records.extend(dict(r, scenario=name) for r in samples([1, 1], [2, 2]))
        records.append(dict(event="complete"))
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()) as out:
            path = Path(tmp) / "test.jsonl"

            def report(rows):
                path.write_text("\n".join(map(json.dumps, rows)), encoding="utf-8")
                release.report(path)

            report(records)
            self.assertIn("warning", out.getvalue())
            for bad in (records[:-1], records + records, records[:2] + records[3:],
                        [*records[:-2], records[-1]]):
                with self.assertRaises(ex.StepFailed):
                    report(bad)
            records[1]["tree"] = "different"
            with self.assertRaises(ex.StepFailed):
                report(records)

    def test_user_ignore_does_not_hide_a_changed_module(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ignore = root / "ignore"
            ignore.write_text("*.bsl\n", encoding="utf-8")
            config = root / "gitconfig"
            config.write_text(f'[core]\n    excludesFile = "{ignore.as_posix()}"\n', encoding="utf-8")
            project = root / "project"
            project.mkdir()
            module = project / "Module.bsl"
            module.write_bytes(b"first")

            def check(*args):
                release.bench.git(project, "init", "-q")
                files = release.bench.git(project, "ls-files", "--others", "--exclude-standard")
                self.assertIn(module.name, files.stdout)

            with patch.dict(os.environ, GIT_CONFIG_GLOBAL=str(config)), patch.object(release, "_run", check):
                release.run(root, Path("a"), Path("b"), 1)

    @unittest.skipUnless(os.name == "nt", "Windows stand")
    def test_ambiguous_paths_are_refused_before_setup(self):
        with tempfile.TemporaryDirectory() as tmp:
            for name in ("dir;name", "dir'name"):
                root = Path(tmp) / name
                with self.assertRaises(ex.StepFailed):
                    release.run(root, Path("a"), Path("b"), 1)
                self.assertFalse(root.exists())

    def test_repeat_pull_requires_a_successful_main_receipt(self):
        suite = release.Suite(Mock(work=".", source_set="main"), "cli", "file", "base", 1, 1)
        suite.runner = Mock()
        suite.markers_in = Mock(return_value=True)
        success = dict(command="pull", ok=True, data=dict(ok=True, source_set="main"))
        with (patch.object(release.bench.Bench, "pull_runner", return_value={"verified": True}),
              patch.object(release, "source_tree", return_value="same"),
              patch.object(release.bench.Bench, "record") as record):
            for reply in ({}, dict(success, ok=False), dict(success, command="status"),
                          dict(success, data=dict(ok=True, source_set="other")),
                          dict(success, data=dict(ok=False, source_set="main"))):
                suite.runner.must.return_value = (dict(seconds=1), reply)
                with self.assertRaises(ex.StepFailed):
                    suite.pull_runner(None, "runner", [], {}, "marker 1")
            record.assert_not_called()
            suite.runner.must.return_value = (dict(seconds=1), success)
            suite.pull_runner(None, "runner", [], {}, "marker 1")
            record.assert_called_once()

    def test_external_index_rejected_before_setup(self):
        with patch.dict(os.environ, GIT_INDEX_FILE="external"), patch.object(release, "_run") as run:
            with self.assertRaises(ex.StepFailed):
                release.run(Path("x"), Path("a"), Path("b"), 1)
            run.assert_not_called()

    def test_state_is_private_and_restored_even_on_error(self):
        with patch.dict(os.environ, V8_RUNNER_STATE_DIR="outside"):
            with self.assertRaises(ValueError), release.state(Path("one")):
                self.assertEqual(os.environ["V8_RUNNER_STATE_DIR"], str(Path("one").resolve()))
                raise ValueError
            self.assertEqual(os.environ["V8_RUNNER_STATE_DIR"], "outside")

    def test_only_project_agent_stops_and_refusal_fails(self):
        runner = ex.Runner("cli", Mock(), "")
        runner.must = Mock(return_value=({}, {"data": dict(stopped=[], refused=True)}))
        with self.assertRaises(ex.StepFailed):
            runner.stop_agents()
        runner.must.assert_called_once_with("stop", "agent", "stop")

    def test_missing_receipts(self):
        runner = ex.Runner("cli", Mock(), "")
        runner.must = Mock(return_value=({}, {}))
        with self.assertRaises(ex.StepFailed):
            runner.stop_agents()
        with self.assertRaises(ex.StepFailed):
            release.verify_status(runner, 0)

    def test_stop_receipt_waits_only_for_own_processes(self):
        runner = ex.Runner("cli", Mock(), "")
        stopped = [dict(agent_pid=101, keeper_pid=102, closing=False)]
        runner.must = Mock(return_value=({}, {"data": dict(stopped=stopped, refused=[])}))
        with patch.object(ex, "wait_for_exit") as wait:
            runner.stop_agents()
            self.assertEqual([args[0] for args, _ in wait.call_args_list], [101, 102])

    @unittest.skipUnless(os.name == "nt", "Windows process handles")
    def test_exit_wait_does_not_kill_process(self):
        with self.assertRaises(ex.StepFailed):
            ex.wait_for_exit(os.getpid(), 0)
        import subprocess
        import sys
        with subprocess.Popen([sys.executable, "-c", "pass"]) as child:
            ex.wait_for_exit(child.pid)
            self.assertEqual(child.wait(), 0)

    def test_reuse_requires_proof(self):
        suite = release.Suite(Mock(work="."), "cli", "file", "base", 1, 1)
        with self.assertRaises(ex.StepFailed):
            suite.record(event="measure", executor="runner-live", verified=True, ok=True,
                         live=[dict(kept=True, reused=False)], warmup=False)

    def test_cold_push_rejects_reuse_or_missing_application(self):
        suite = release.Suite(Mock(work="."), "cli", "file", "base", 1, 1)
        row = dict(event="measure", kind="push", executor="runner", verified=True, ok=True,
                   provider="agent", source_set="main", mode="full", applied=True,
                   step_ok=True, live=[dict(reused=False)])
        with patch.object(release.bench.Bench, "record") as record:
            suite.record(**row)
            record.assert_called_once()
        for field in (dict(applied=False), dict(provider="ibcmd"), dict(provider="designer"), dict(mode="skipped"),
                      dict(live=[dict(reused=True)])):
            with self.assertRaises(ex.StepFailed):
                suite.record(**(row | field))

    def test_queries_restore_file_on_status_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "Module.bsl"
            path.write_bytes(b"abc")
            stand = Mock(work=tmp, src=tmp, modules={"common1": [path.name]})
            suite = release.Suite(stand, "cli", "file", "base", 1, 1)
            suite.runner, suite.sample = Mock(), Mock()
            step = dict(mode="skipped", ok=True, applied=False, source_set="main")
            suite.runner.must.return_value = ({}, dict(ok=True, data=dict(steps=[step])))
            with patch.object(release, "verify_status", side_effect=[{}, ex.StepFailed()]):
                with self.assertRaises(ex.StepFailed):
                    suite.queries()
            self.assertEqual(path.read_bytes(), b"abc")


class Mutations(unittest.TestCase):
    def test_failure_is_quarantined_without_replay(self):
        checks = []
        stand = Mock(work="original")
        fresh = Mock(work="fresh")
        groups = [[("create", {}), ("delete", {})], [("independent", {})]]
        seen = []

        def cycle(suite, batch, verify):
            seen.append((suite.stand.work, batch[0][0]))
            if len(seen) == 1:
                suite.active = "create"
                raise ex.StepFailed("load failed")

        def record(event, **row):
            checks.append(dict(event=event, **row))

        with (patch.object(mut, "groups", return_value=groups), patch.object(mut, "cycle", cycle),
              patch.object(release, "profile", return_value=fresh),
              patch.object(release.bench, "setup") as setup, patch.object(release, "validate_stand"),
              patch.object(release, "source_tree", return_value="tree"), patch.object(release, "verify_status")):
            release.run_mutations(Path("private"), {"base": "cli"}, {"base": stand}, "file",
                                  {"tree"}, uuid4(), "test", record)
            setup.assert_called_once_with(fresh, "cli", "test", False)
        self.assertEqual(seen, [("original", "create"), ("fresh", "independent")])
        self.assertEqual(checks[1]["event"], "quarantine")
        self.assertEqual(checks[1]["blocked"], ["delete"])

    def test_failed_group_cannot_pass_as_complete(self):
        records = [dict(base=dict(version="1"), candidate=dict(version="2"), event="start"),
                   dict(event="plan", cases=["create", "delete"])]
        for role in ("base", "candidate"):
            records.append(dict(event="quarantine", role=role, scenario="create", blocked=["delete"]))
        with contextlib.redirect_stdout(io.StringIO()) as out, self.assertRaises(ex.StepFailed):
            release.mutation_report(records)
        self.assertIn("failed", out.getvalue())
        self.assertIn("blocked", out.getvalue())

    def test_invalid_receipt_and_export(self):
        runner = Mock()
        for data in ({"steps": []}, {}, {"steps": [{}]}):
            runner.must.return_value = ({"seconds": 1}, {"data": data})
            with self.assertRaises(ex.StepFailed):
                mut.push(runner, True)
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / mut.ROOT).write_bytes(b"<broken>")
            with self.assertRaises(ex.StepFailed):
                mut.verify_dump(Path(tmp), {mut.ROOT: b""})

    def test_applied_and_idempotent(self):
        runner = Mock()
        step = dict(ok=True, applied=True, source_set="main", mode={"partial": {"file_count": 1}})
        runner.must.return_value = ({"seconds": 1}, dict(ok=True, data=dict(ok=True, steps=[step])))
        mut.push(runner, True)
        with self.assertRaises(ex.StepFailed):
            mut.push(runner, False)
        step["applied"] = False
        with self.assertRaises(ex.StepFailed):
            mut.push(runner, True)
        step["mode"] = "skipped"
        mut.push(runner, False)

    def test_clone_identity_and_own_comment(self):
        old = str(uuid4())
        xml = (f'<MetaDataObject xmlns:xr="test"><Catalog uuid="{old}"><Properties><Name>Old</Name>'
               f'<Comment/><xr:Field>Catalog.Old</xr:Field><xr:TypeId>{uuid4()}</xr:TypeId>'
               '</Properties><ChildObjects><Prop><Comment/></Prop></ChildObjects></Catalog></MetaDataObject>')
        seed = uuid4()
        data = mut.clone(xml.encode(), "Old", "New", seed)
        self.assertEqual(data, mut.clone(xml.encode(), "Old", "New", seed))
        self.assertNotIn(old.encode(), data)
        self.assertIn(b"Catalog.New", data)
        data = mut.change(data, "Comment", "", "first")
        with self.assertRaises(ex.StepFailed):
            mut.change(data, "Comment", "", "nested")

    def test_deletion_requires_valid_complete_root_and_no_descriptor(self):
        root = (b'<MetaDataObject><Configuration uuid="a"><ChildObjects><Catalog>Original</Catalog>'
                b'</ChildObjects></Configuration></MetaDataObject>')
        expected = {mut.ROOT: root, mut.CAT: None}
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            with self.assertRaises(FileNotFoundError):
                mut.verify_dump(folder, expected)
            (folder / mut.ROOT).write_bytes(root.replace(b"Original", b"Other"))
            with self.assertRaises(ex.StepFailed):
                mut.verify_dump(folder, expected)
            (folder / mut.ROOT).write_bytes(root)
            mut.verify_dump(folder, expected)
            (folder / mut.CAT).parent.mkdir()
            (folder / mut.CAT).touch()
            with self.assertRaises(ex.StepFailed):
                mut.verify_dump(folder, expected)


if __name__ == "__main__":
    unittest.main()
