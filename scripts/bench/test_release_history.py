"""Release benchmark verification without a 1C installation."""
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, patch

import executors as ex
import release_history as history


class History(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name).resolve()
        self.project = self.work / "project"
        self.src = self.project / "src/main"
        self.src.mkdir(parents=True)
        (self.src / "Configuration.xml").write_bytes(b"<Configuration/>\n")
        self.rel = "CommonModules/Модуль/Ext/Module.bsl"
        self.file = self.src / self.rel
        self.original = b"\xef\xbb\xbf// Test\r\n"
        stand = SimpleNamespace(project=self.project, src=self.src, source_set="main",
                                config=self.project / "v8project.yaml")
        self.runner = ex.Runner("runner", stand, "", trace=False)
        self.replies = []
        self.fault = {}

    def process(self, cmd, **kwargs):
        self.assertEqual(cmd, [*self.runner.base_cmd(), "status", "--source-history-stdio"])
        self.assertEqual(kwargs["cwd"], self.project)
        previous = self.replies[-1]["position"] if self.replies else None
        request = dict(version=2, phase="request", nonce="n", binding="id", source_set="main",
                       root=self.src.as_posix(), scope="Push", position=previous)

        def respond(input):
            self.assertTrue(input.endswith(b"\n"))
            reply = json.loads(input)
            self.assertEqual(list(reply)[-2:], ["entries", "count"])
            self.assertEqual(reply["count"], len(reply["entries"]))
            self.assertEqual(reply["base"], previous)
            self.assertEqual(reply["binding"], request["binding"])
            self.assertEqual(reply["nonce"], request["nonce"])
            self.assertEqual((reply["version"], reply["phase"]), (2, "project"))
            self.replies.append(reply)
            edited = len(self.replies) == 3
            analysis = dict(source_set="main", binding="id", mode="project", hashed=0,
                            reused=2 - reply["count"], checked=reply["position"], stored=reply["position"])
            source = dict(name="main", changed_files=int(edited), detection={"path": "project"})
            if edited:
                analysis.update(self.fault.get("analysis", {}))
                source.update(self.fault.get("source", {}))
            data = dict(infobases=[dict(source_sets=[source])])
            terminal = dict(version=2, phase="terminal", analyses=[analysis],
                            result=dict(ok=True, command="status", data=data))
            return json.dumps(terminal).encode() + b"\n", None

        proc = MagicMock()
        proc.__enter__.return_value = proc
        proc.stdout = BytesIO(json.dumps(request).encode() + b"\n")
        proc.communicate.side_effect = respond
        proc.returncode = 0
        return proc

    def run_series(self):
        self.file.parent.mkdir(parents=True, exist_ok=True)
        self.file.write_bytes(self.original)
        self.replies.clear()
        with patch.object(subprocess, "Popen", self.process):
            return history.measure(self.runner, self.rel, "edit")

    def test_full_empty_edit_and_restoration(self):
        rows = self.run_series()
        self.assertEqual(set(rows), {"prepare-v2-full", "status-v2-full", "status-v2-empty",
                                     "prepare-v2-one", "status-v2-one"})
        for row in rows.values():
            self.assertTrue(row["verified"])
            self.assertGreater(row["seconds"], 0)
        full, empty, one = self.replies
        self.assertEqual(full["entries"][0], [self.rel, history._raw(self.original)])
        self.assertEqual(empty["entries"], [])
        self.assertEqual(empty["position"], full["position"])
        self.assertEqual(one["position"], dict(epoch=full["position"]["epoch"], number=2))
        self.assertEqual(one["entries"], [[self.rel, history._raw(ex.marked(self.original, "edit"))]])
        self.assertEqual(self.file.read_bytes(), self.original)
        self.run_series()
        self.assertNotEqual(full["position"]["epoch"], self.replies[0]["position"]["epoch"])

    def test_wrong_result_invalidates_measurement_and_restores_bytes(self):
        for fault in (dict(analysis={"mode": "scan"}), dict(analysis={"checked": None}),
                      dict(analysis={"stored": None}), dict(analysis={"hashed": 1}),
                      dict(analysis={"reused": 0}), dict(source={"changed_files": 0}),
                      dict(source={"detection": {"path": "scan"}})):
            with self.subTest(fault=fault):
                self.fault = fault
                with self.assertRaises(ex.StepFailed):
                    self.run_series()
                self.assertEqual(self.file.read_bytes(), self.original)

    def test_push_selection_and_raw_blob(self):
        folder = self.src / "Local"
        folder.mkdir()
        for name in (".git", ".gitignore", ".gitattributes", "ConfigDumpInfo.xml",
                     "ConfigDumpInfo.xml.candidate-test", ".v8-runner-dump-start-test"):
            (folder / name).write_bytes(b"*")
        for name in ("tmp", "build", ".local"):
            (folder / name).mkdir()
            (folder / name / "test").write_bytes(b"")
        (folder / "Я").write_bytes(b"")
        (folder / "a").write_bytes(b"test\n")
        self.assertEqual(history._entries(self.src), [
            ("Configuration.xml", history._raw(b"<Configuration/>\n")),
            ("Local/a", "9daeafb9864cf43055ae93beb0afd6c7d144bfa4"),
            ("Local/Я", "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"),
        ])

    @unittest.skipUnless(os.getenv("V8_BENCH_RUNNER") and os.getenv("V8_BENCH_FAKE_IBCMD"),
                         "requires a release CLI and the compiled tests/support/fake_platform.rs")
    def test_real_cli_with_fake_platform(self):
        self.runner.exe = str(Path(os.environ["V8_BENCH_RUNNER"]).resolve())
        suffix = ".exe" if os.name == "nt" else ""
        ibcmd = self.work / "8.3.27.2074/bin" / ("ibcmd" + suffix)
        ibcmd.parent.mkdir(parents=True)
        shutil.copy(os.environ["V8_BENCH_FAKE_IBCMD"], ibcmd)
        ib = self.work / "ib"
        ib.mkdir()
        (ib / "1Cv8.1CD").write_bytes(b"database")
        self.runner.stand.config.write_text(
            "workPath: .build\nformat: DESIGNER\nproviders:\n  pull: ibcmd\n  push: ibcmd\n"
            "source-set:\n  - name: main\n    type: CONFIGURATION\n    path: src/main\n"
            f"tools:\n  platform:\n    path: {json.dumps(str(ibcmd))}\n"
            "    strict: true\n    version: 8.3.27.2074\n", encoding="utf-8")
        (self.project / "v8project.local.yaml").write_text(
            f"infobases:\n  origin:\n    connection: 'File={ib}'\n", encoding="utf-8")
        calls = self.work / "calls.log"
        with patch.dict(os.environ, V8_RUNNER_STATE_DIR=str(self.work / "state"),
                        V8_RUNNER_FAKE_PLATFORM_GENERATION="1" * 40,
                        V8_RUNNER_FAKE_PLATFORM_CALLS=str(calls)):
            self.runner.must("seed", "pull", "main", "--force")
            before = calls.read_bytes()
            entries = history._entries(self.src)
            pos = dict(epoch="test", number=1)
            binding, _ = history._status(self.runner, entries, pos, 0, 0)
            history._status(self.runner, [], pos, len(entries), 0, pos, binding)
            module = self.src / "Module.bsl"
            module.write_bytes(ex.marked(module.read_bytes(), "edit"))
            delta = [("Module.bsl", history._raw(module.read_bytes()))]
            history._status(self.runner, delta, dict(epoch="test", number=2),
                            len(entries) - 1, 1, pos, binding)
            self.assertEqual(calls.read_bytes(), before)


if __name__ == "__main__":
    unittest.main()
