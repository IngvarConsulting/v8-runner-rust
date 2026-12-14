"""One incoming module on a disposable bench stand. No Unica or Designer process."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import threading
from time import perf_counter
from uuid import UUID, uuid4

import bench
import describe
import executors as ex
import flag


def require(valid, message):
    if not valid:
        raise ex.StepFailed(message)


def plain(path, directory=False):
    info = path.lstat()
    linked = getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    kind = stat.S_ISDIR if directory else stat.S_ISREG
    require(not linked and kind(info.st_mode) and (directory or info.st_nlink == 1),
            f"not an ordinary bench entry: {path}")
    return info


def owned_directory(path):
    for parent in reversed(path.parents):
        plain(parent, True)
    return plain(path, True)


def validate_stand(stand):
    """Only the stock, single-set file project produced by bench setup."""
    work = Path(stand.work)
    project = work / "project"
    ib = work / "ib"
    require(stand.created and work.is_absolute() and work.resolve() == work
            and Path(stand.project) == project and Path(stand.infobase) == ib
            and stand.source_set == "main" and stand.source_path == "src/main",
            "expected a disposable main stand")
    owned_directory(Path(stand.src))
    for path in (ib, project / ".git", project / ".build", project / ".local"):
        plain(path, True)
    for path in (work / "OWNER.md", ib / "1Cv8.1CD", Path(stand.config), project / "v8project.local.yaml"):
        plain(path)
    require(bench.created_by_bench(work), "stand is not owned by bench")
    require(Path(stand.config).read_text(encoding="utf-8") == bench.project_recipe(stand),
            "unexpected project recipe")
    local = (project / "v8project.local.yaml").read_text(encoding="utf-8")
    require(local == f"infobases:\n  origin:\n    connection: 'File={ib}'\n", "unexpected file base")
    require(not bench.git(project, "status", "--porcelain").stdout, "dirty project")
    require(bench.git(project, "ls-files", "--", "v8project.yaml").stdout.strip() == "v8project.yaml",
            "untracked recipe")
    module, = stand.modules["common1"]
    require(re.fullmatch(r"CommonModules/[\w]+/Ext/Module\.bsl", module), "expected one common module")
    return module


def handshake(read, send, stage, stand):
    """Only an intentional rejection of publication is a successful snapshot."""
    selected = read()
    nonce = selected["nonce"]
    require(str(UUID(nonce)) == nonce, "invalid nonce")

    def verify(frame, phase):
        require(frame["version"] == 1 and frame["nonce"] == nonce and frame["phase"] == phase,
                f"unexpected {phase} frame")

    def respond(phase, decision):
        send(dict(version=1, nonce=nonce, phase=phase, decision=decision))

    verify(selected, "selected")
    executor = selected["executor"]
    require(selected["provider"]["selected"] == "ibcmd" and executor["kind"] == "local"
            and executor["endpoint"] is None and Path(executor["executable"]).samefile(stand.ibcmd),
            "unexpected snapshot provider")
    respond("selected", "continue")
    ready = read()
    verify(ready, "ready")
    require(ready["command"] == "pull" and ready["requested_mode"] == ready["mode"] == "FULL"
            and ready["source_set"] == "main" and ready["extension"] is None
            and ready["provider_dispatched"] is True and Path(ready["target_path"]).samefile(stand.src)
            and Path(ready["stage_path"]).samefile(stage), "unexpected snapshot target")
    receipt = ready.get("merge_baseline")
    require(receipt and receipt["provider"] == "ibcmd" and str(UUID(receipt["id"])) == receipt["id"]
            and isinstance(receipt["generation"], str) and receipt["generation"], "no usable baseline")
    respond("ready", "rejected")
    end = read()
    verify(end, "terminal")
    result = end["result"]
    require(end["publication"] == "not_published" and end["memory"] == "unchanged"
            and result["command"] == "pull" and result["ok"] is False
            and result["error"]["code"] == "invalid_argument", "unexpected publication result")
    return receipt


def parse_timing(text, expected):
    """Never count missing diagnostics as a fast operation or retain unrelated stderr."""
    operations = []
    totals = []
    for line in text.splitlines():
        if not line.startswith("[verbose] "):
            continue
        fields = dict(item.split("=", 1) for item in line.split()[1:] if "=" in item)
        name = fields.get("end", "")
        if name.startswith(("ibcmd.", "designer.", "agent.")):
            operations.append((name, int(fields["elapsed_ms"])))
        if "total_ms" in fields:
            totals.append({key: int(fields[key]) for key in
                           ("total_ms", "platform_ms", "client_wait_ms", "runner_other_ms")})
    require([name for name, _ in operations] == expected and len(totals) == 1,
            "incomplete exchange timings")
    result = totals[0]
    require(result["total_ms"] == sum(v for k, v in result.items() if k != "total_ms")
            and min(result.values()) >= 0, "invalid time partition")
    return dict(**result, operations=operations)


def snapshot(runner, stage, report):
    stand = runner.stand
    args = [runner.exe, "--verbose", "--config", stand.config, "--infobase", "origin", "pull", "main",
            "--force", "--publication-stdio", str(stage), "--snapshot-only",
            "--snapshot-platform-from-sources", "--prepare-merge-baseline"]
    # The child can report progress while blocked on our JSONL reply. Never leave
    # stderr in an unread pipe or mix it with the protocol stream.
    with tempfile.TemporaryFile() as diagnostic, subprocess.Popen(
            args, cwd=stand.project, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=diagnostic, text=True, encoding="utf-8") as proc:
        timer = threading.Timer(600, proc.kill)
        timer.start()
        try:
            def send(frame):
                proc.stdin.write(json.dumps(frame) + "\n")
                proc.stdin.flush()

            receipt = handshake(lambda: json.loads(proc.stdout.readline()), send, stage, stand)
            proc.stdin.close()
            require(not proc.stdout.read() and proc.wait() == 2, "unexpected snapshot exit")
            diagnostic.seek(0)
            report["snapshot_timing"] = parse_timing(diagnostic.read().decode("utf-8", "replace"),
                                                      ["ibcmd.generation", "ibcmd.export", "ibcmd.generation"])
            return receipt
        finally:
            timer.cancel()
            if proc.poll() is None:
                proc.kill()


def confirm(runner, receipt, action):
    row, reply = runner.must(action, "--verbose", "--infobase", "origin", "pull", "main",
                           f"--{action}-merge-baseline", receipt["id"], "--snapshot-platform-from-sources")
    data = reply["data"]
    require(reply["ok"] is True and reply["command"] == "pull" and data["source_set"] == "main"
            and data["provider"] == receipt["provider"] and data["generation"] == receipt["generation"]
            and data["baseline"] == {"check": "ready", "accept": "accepted"}[action],
            f"unconfirmed {action}")
    return parse_timing(row["verbose"], ["ibcmd.generation"])


def stamp(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns


def read_file(path):
    before = plain(path)
    with path.open("rb") as stream:
        require(stamp(os.fstat(stream.fileno())) == stamp(before), "file changed before read")
        data = stream.read()
    require(stamp(plain(path)) == stamp(before), "file changed during read")
    return data


def filesystem_path(path):
    # The snapshot id can push an otherwise readable module beyond MAX_PATH.
    if os.name == "nt" and not str(path).startswith("\\\\?\\"):
        require(path.is_absolute() and not path.drive.startswith("\\\\"), "expected a local volume")
        return Path("\\\\?\\" + str(path))
    return path


def scan(root, metrics, reason):
    """One tree pass. Keep only digests, preserving the identity of each parent."""
    start = perf_counter()
    root = filesystem_path(root)
    owned_directory(root)
    files, directories = {}, {}
    size = 0

    def visit(path):
        nonlocal size
        info = plain(path, True)
        directories[path.relative_to(root)] = (info.st_dev, info.st_ino)
        with os.scandir(path) as entries:
            for entry in entries:
                child = Path(entry.path)
                if entry.is_dir(follow_symlinks=False):
                    visit(child)
                else:
                    data = read_file(child)
                    files[child.relative_to(root).as_posix()] = hashlib.sha256(data).digest()
                    size += len(data)
        require(stamp(plain(path, True)) == stamp(info), "directory changed during scan")

    visit(root)
    metrics.append(dict(reason=reason, files=len(files), directories=len(directories),
                        bytes=size, seconds=perf_counter() - start))
    return files, directories


def replace_module(path, original, incoming, parents, attempt):
    """Keep the original until the caller has a confirmed result."""
    with tempfile.NamedTemporaryFile(dir=attempt, delete=False) as stream:
        stream.write(incoming)
        stream.flush()
        os.fsync(stream.fileno())
    staged = Path(stream.name)
    require(read_file(staged) == incoming, "bad staged bytes")
    require(os.path.samestat(owned_directory(path.parent), parents), "replacement parent moved")
    require(read_file(path) == original, "late edit")
    os.replace(staged, path)
    require(read_file(path) == incoming, "write not confirmed")


def preview(runner, module, marker, report):
    stand = runner.stand
    root = Path(stand.src)
    store = Path(stand.project) / ".build" / "unica" / "fetch"
    for path in (store.parent, store):
        path.mkdir(exist_ok=True)
        plain(path, True)
    dest = store / uuid4().hex
    owned_directory((root / module).parent)
    original = read_file(root / module)
    expected = ex.marked(original, marker)
    scans = report["scans"]
    before = scan(root, scans, "project before export")
    start = perf_counter()
    stage = Path(tempfile.mkdtemp(prefix="incoming-", dir=stand.work))
    receipt = snapshot(runner, stage, report)
    report["export_s"] = perf_counter() - start
    start = perf_counter()
    # No cross-volume fallback or replacement of an existing snapshot.
    plain(stage, True)
    owned_directory(store)
    require(not os.path.lexists(dest), "occupied snapshot")
    stage.rename(dest)
    report["move_s"] = perf_counter() - start
    incoming = scan(dest, scans, "snapshot for comparison")
    require(scan(root, scans, "project after export") == before, "project changed during export")
    changed = [name for name in before[0].keys() | incoming[0].keys()
               if before[0].get(name) != incoming[0].get(name)]
    require(changed == [module] and original != expected, "expected exactly one module")
    # The fixture is an independent oracle, not the source of the written bytes.
    data = read_file(filesystem_path(dest / module))
    require(data == expected and hashlib.sha256(data).digest() == incoming[0][module],
            "unexpected incoming bytes")
    return module, dest, receipt, before, incoming, original, data


def apply_choice(runner, review, choice, report):
    module, dest, receipt, before, incoming, original, data = review
    require(choice in ("cancel", "incoming", "local"), "unresolved choice")
    if choice == "cancel":
        return "cancelled"
    root = Path(runner.stand.src)
    target = root / module
    parent = owned_directory(target.parent)
    scans = report["scans"]
    require(scan(root, scans, "project after choice") == before, "stale project")
    require(scan(dest, scans, "snapshot after choice") == incoming, "stale snapshot")
    start = perf_counter()
    report["check_timing"] = confirm(runner, receipt, "check")
    report["check_s"] = perf_counter() - start
    require(scan(root, scans, "project after generation check") == before, "late project change")
    # If the reply is lost, leave the receipt and original outside the source tree.
    # A pending attempt never authorizes another write.
    attempt = Path(runner.stand.work) / ("attempt-" + dest.name)
    attempt.mkdir()
    (attempt / "original").write_bytes(original)
    (attempt / "pending.json").write_text(json.dumps(dict(receipt=receipt, module=module, choice=choice,
                                                         digest=hashlib.sha256(data).hexdigest())), encoding="utf-8")
    if choice == "incoming":
        owned_directory(filesystem_path(dest / module).parent)
        require(read_file(filesystem_path(dest / module)) == data, "late snapshot change")
        replace_module(target, original, data, parent, attempt)
    require(scan(dest, scans, "snapshot before acceptance") == incoming, "snapshot changed before acceptance")
    require(os.path.samestat(owned_directory(target.parent), parent), "parent moved before acceptance")
    require(read_file(target) == (data if choice == "incoming" else original), "late project edit")
    start = perf_counter()
    report["accept_timing"] = confirm(runner, receipt, "accept")
    report["accept_s"] = perf_counter() - start
    (attempt / "pending.json").rename(attempt / "accepted.json")
    return "accepted"


def measure(stand, executable, marker):
    """Called under flag.Held, after provisioning one external edit on a bench copy."""
    module = validate_stand(stand)
    runner = ex.Runner(str(executable), stand, "", trace=False)
    report = {"scans": []}
    start = perf_counter()
    review = preview(runner, module, marker, report)
    shown = perf_counter()
    report["view_s"] = shown - start
    report["outcome"] = apply_choice(runner, review, "incoming", report)
    done = perf_counter()
    report["apply_s"] = done - shown
    report["total_s"] = done - start
    _, result = runner.must("control", "--infobase", "origin", "push", "--dry-run")
    steps = result["data"]["steps"]
    require(len(steps) == 1 and steps[0]["mode"] == "skipped", "unexpected outgoing changes")
    report["control"] = "skipped"
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stand", required=True)
    parser.add_argument("--runner", required=True, type=Path)
    parser.add_argument("--marker", required=True, help="Marker already imported into the bench IB")
    parser.add_argument("--flag-text", required=True)
    args = parser.parse_args()
    with flag.Held(flag.DEFAULT_PATH, args.flag_text):
        print(json.dumps(measure(describe.load_stand(args.stand), args.runner.resolve(strict=True),
                                 args.marker), indent=2))
