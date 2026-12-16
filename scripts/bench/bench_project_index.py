"""Small, disposable project. Each request runs in a new Python process, without 1C."""
import json
import multiprocessing
import os
from pathlib import Path
import shutil
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter
from types import SimpleNamespace
from uuid import uuid4

import exchange as x

MODULE = "CommonModules/Example/Ext/Module.bsl"
OBJECT = "Catalogs/A_B"
MOVED = "Catalogs/Renamed"


def model(work):
    project = work / "project"
    stand = SimpleNamespace(work=work, project=project, src=project / "src/main",
                            source_set="main", infobase=work / "ib")
    return x.RunnerModel(SimpleNamespace(stand=stand))


def worker(work, interval, pipe):
    with pipe:
        runner = model(work)
        report = {"scans": []}
        start = perf_counter()
        runner.project_state(report, interval, materialize=False)
        report["elapsed_s"] = perf_counter() - start
        report["pid"] = os.getpid()
        pipe.send(report)


def request(work, interval):
    ctx = multiprocessing.get_context("spawn")
    reader, writer = ctx.Pipe(duplex=False)
    process = ctx.Process(target=worker, args=(work, interval, writer))
    start = perf_counter()
    process.start()
    writer.close()
    try:
        with reader:
            if not reader.poll(30):
                raise TimeoutError("index probe")
            report = reader.recv()
    finally:
        process.join(5)
        if process.is_alive():
            process.terminate()
            process.join()
        x.require(process.exitcode == 0, "failed index worker")
        process.close()
    report["process_s"] = perf_counter() - start
    # A separate transaction measures full readback. Neither it nor the oracle
    # contributes to refresh. A rebuild itself reads all old rows and scans P.
    control = model(work)
    with control.store(report.setdefault("readback", {})) as index:
        saved = index.tree()
    reference = x.scan(control.runner.stand.src, [], "independent reference")
    x.require(saved == reference, "persisted index differs from complete scan")
    return report


def trial():
    with TemporaryDirectory(prefix="index-probe-") as folder:
        work = Path(folder).resolve()
        runner = model(work)
        root = runner.runner.stand.src
        x.ex.write_files(str(root), {
            "Configuration.xml": b"<Configuration/>", MODULE: b"local",
            "CommonModules/Example.xml": b"<CommonModule/>",
            "CommonModules/Other/Ext/Module.bsl": b"other",
            "CommonModules/Other.xml": b"<CommonModule/>",
            OBJECT + ".xml": b"<Catalog/>", OBJECT + "/Ext/ObjectModule.bsl": b"catalog",
            "Documents/D.xml": b"<Document/>", "Documents/D/Ext/ObjectModule.bsl": b"document",
        })
        epoch = uuid4().hex
        binding = runner.binding()
        results = {}

        def revision(position):
            return x.Revision(binding, epoch, position)

        def measure(label, queue, end, expected, reads):
            report = request(work, queue.interval(revision(end)))
            x.require(report["index"]["mode"] == expected, f"unexpected mode for {label}")
            x.require(report["index_io"]["materialized"] == 0, "unexpected extra tree export")
            if reads is not None:
                x.require(report["source_io"]["hashed"] == reads, f"unexpected reads for {label}")
            results[label] = report

        queue = x.UnicaQueue(revision(0))
        measure("initial", queue, 0, "initial", 9)
        measure("idle", queue, 0, "reused", 0)
        (root / MODULE).write_bytes(b"first")
        for n in range(1, 4):
            queue.notify(n, MODULE)
        measure("edit", queue, 3, "incremental", 1)

        queue = x.UnicaQueue(revision(3))
        (root / OBJECT).rename(root / MOVED)
        (root / (OBJECT + ".xml")).rename(root / (MOVED + ".xml"))
        queue.move(4, OBJECT, MOVED)
        queue.move(6, OBJECT + ".xml", MOVED + ".xml")
        measure("move", queue, 7, "incremental", 2)

        queue = x.UnicaQueue(revision(7))
        shutil.rmtree(root / MOVED)
        (root / (MOVED + ".xml")).unlink()
        queue.notify(8, MOVED)
        queue.notify(9, MOVED + ".xml")
        measure("remove", queue, 9, "incremental", 0)

        queue = x.UnicaQueue(revision(9))
        x.ex.write_files(str(root), {OBJECT + ".xml": b"<Catalog/>",
                                     OBJECT + "/Ext/ObjectModule.bsl": b"added"})
        queue.notify(10, OBJECT)
        queue.notify(11, OBJECT + ".xml")
        measure("add", queue, 11, "incremental", 2)

        path = root / MODULE
        old = path.stat()
        path.write_bytes(b"other")
        os.utime(path, ns=(old.st_atime_ns, old.st_mtime_ns))
        x.require(x.stamp(old) == x.stamp(path.stat()), "fixture failed to restore file stamp")
        measure("lost", x.UnicaQueue(revision(11)), 12, "rebuilt", None)
        queue = x.UnicaQueue(revision(12), capacity=1)
        path.write_bytes(b"third")
        queue.notify(13, MODULE)
        queue.notify(14, MODULE)
        measure("overflow", queue, 14, "rebuilt", None)
        measure("resync", x.UnicaQueue(revision(14)), 14, "rebuilt", None)
        measure("idle_again", x.UnicaQueue(revision(14)), 14, "reused", 0)
        return results


def summarize(trials):
    result = {}
    for name in trials[0]:
        cases = [t[name] for t in trials]
        timings = {
            "open": [c["index_io"]["open_s"] for c in cases],
            "read": [c["index_io"]["read_s"] for c in cases],
            "update": [c["index_io"]["update_s"] for c in cases],
            "close": [c["index_io"]["close_s"] for c in cases],
            "full_map": [c["readback"]["materialize_s"] for c in cases],
            "refresh": [c["elapsed_s"] for c in cases],
            "process": [c["process_s"] for c in cases],
        }
        result[name] = {key: round(median(values) * 1000, 4) for key, values in timings.items()}
    return result


if __name__ == "__main__":
    trial()  # excluded warm-up
    trials = [trial() for _ in range(5)]
    print(json.dumps(dict(median_ms=summarize(trials), trials=trials), indent=2))
