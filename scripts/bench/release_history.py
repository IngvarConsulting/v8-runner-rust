"""Measure a private, single-writer ssl321 stand via the DESIGNER v2 channel."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import threading
from time import perf_counter
from uuid import uuid4

import executors as ex
from exchange import COMMON_MODULE, owned_directory, plain, read_file, require


def _raw(data):
    digest = hashlib.sha1(f"blob {len(data)}\0".encode("ascii"), usedforsecurity=False)
    digest.update(data)
    return digest.hexdigest()


def _entries(root):
    """Push scope only. On this stand workPath and localPath are outside src/main."""
    ignored = {".git", ".gradle", ".build", "build", "target", "temp", "tmp", ".yaxunit", ".local"}
    # Stock BSP includes paths longer than MAX_PATH in a private Windows worktree.
    if os.name == "nt" and root.is_absolute() and root.drive.endswith(":"):
        root = Path("\\\\?\\" + str(root))
    entries = []

    def walk(folder):
        plain(folder, directory=True)
        for path in folder.iterdir():
            name = path.name
            if path.is_dir():
                if name not in ignored:
                    walk(path)
            elif (os.path.normcase(name) not in (".git", ".gitignore", ".gitattributes")
                  and name != "ConfigDumpInfo.xml"
                  and not name.startswith(("ConfigDumpInfo.xml.candidate-", ".v8-runner-dump-start-"))):
                entries.append((path.relative_to(root).as_posix(), _raw(read_file(path))))

    walk(root)
    return sorted(entries, key=lambda pair: pair[0].encode("utf-8"))


def _exchange(runner, entries, position, base, binding):
    cmd = [*runner.base_cmd(), "status", "--source-history-stdio"]
    root = Path(runner.stand.src).resolve().as_posix()
    start = perf_counter()
    with subprocess.Popen(cmd, cwd=runner.stand.project, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
        watchdog = threading.Timer(600, proc.kill)
        watchdog.start()
        try:
            line = proc.stdout.readline()
            require(line.endswith(b"\n"), "missing v2 request")
            request = json.loads(line.decode("utf-8"))
            require(request["version"] == 2 and request["phase"] == "request"
                    and request["source_set"] == "main" and request["scope"] == "Push"
                    and request["root"] == root and request["nonce"] and request["binding"],
                    "unexpected v2 request")
            if base is not None:
                require(request["binding"] == binding and request["position"] == base,
                        "runner lost the v2 baseline")
            binding = request["binding"]
            response = dict(version=2, phase="project", nonce=request["nonce"], binding=binding,
                            base=base, position=position, entries=entries, count=len(entries))
            wire = json.dumps(response, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
            output, _ = proc.communicate(input=wire + b"\n")
            seconds = perf_counter() - start
        finally:
            watchdog.cancel()
            if proc.poll() is None:
                proc.kill()
        require(proc.returncode == 0 and output.endswith(b"\n") and output.count(b"\n") == 1,
                "expected exactly one successful v2 terminal")
    return seconds, binding, json.loads(output.decode("utf-8"))


def _status(runner, entries, position, reused, changed, base=None, binding=None):
    seconds, binding, terminal = _exchange(runner, entries, position, base, binding)
    require(terminal["version"] == 2 and terminal["phase"] == "terminal"
            and terminal["analyses"] == [dict(source_set="main", binding=binding, mode="project",
                                              checked=position, stored=position, hashed=0, reused=reused)],
            "unexpected v2 analysis")
    result = terminal["result"]
    require(result["ok"] is True and result["command"] == "status", "v2 status failed")
    ib, = result["data"]["infobases"]
    source, = ib["source_sets"]
    require(source["name"] == "main" and source["detection"] == {"path": "project"}
            and type(source["changed_files"]) is int and source["changed_files"] == changed,
            "unexpected v2 status result")
    return binding, dict(seconds=seconds, verified=True, mode="project", hashed=0, reused=reused,
                         changed_files=changed)


def measure(runner: ex.Runner, rel: str, marker: str) -> dict[str, dict]:
    """Measure list construction apart from process lifetime, including the JSONL exchange."""
    root = Path(runner.stand.src)
    require(runner.stand.source_set == "main" and root == Path(runner.stand.project) / "src/main"
            and COMMON_MODULE.fullmatch(rel), "expected a common module on a main bench stand")
    owned_directory(root)
    path = root / rel
    owned_directory(path.parent)
    original = read_file(path)
    first = dict(epoch=uuid4().hex, number=1)
    second = dict(epoch=first["epoch"], number=2)
    start = perf_counter()
    entries = _entries(root)
    full_time = perf_counter() - start
    require(dict(entries).get(rel) == _raw(original), "module missing or changed during preparation")
    count = len(entries)
    binding, full = _status(runner, entries, first, 0, 0)
    _, empty = _status(runner, [], first, count, 0, first, binding)

    marked = ex.marked(original, marker)
    require(read_file(path) == original, "module changed before v2 edit")
    try:
        path.write_bytes(marked)
        start = perf_counter()
        data = read_file(path)
        delta = [(rel, _raw(data))]
        one_time = perf_counter() - start
        require(data == marked, "module changed during v2 edit")
        _, one = _status(runner, delta, second, count - 1, 1, first, binding)
    finally:
        plain(path)
        path.write_bytes(original)
        require(read_file(path) == original, "module not restored after v2 edit")

    return {
        "prepare-v2-full": dict(seconds=full_time, verified=True, files=count),
        "status-v2-full": full,
        "status-v2-empty": empty,
        "prepare-v2-one": dict(seconds=one_time, verified=True, files=1),
        "status-v2-one": one,
    }
