"""One incoming module on a disposable bench stand. No Unica or Designer process."""
import argparse
from contextlib import contextmanager
from dataclasses import dataclass, replace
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
from project_index import ProjectIndex, change_time

COMMON_MODULE = re.compile(r"CommonModules/[\w]+/Ext/Module\.bsl")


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
    require(COMMON_MODULE.fullmatch(module), "expected one common module")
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


@contextmanager
def checked_stream(path):
    before = plain(path)
    with path.open("rb") as stream:
        require(stamp(os.fstat(stream.fileno())) == stamp(before), "file changed before read")
        yield stream, before
        require(stamp(os.fstat(stream.fileno())) == stamp(before), "file changed during read")
    require(stamp(plain(path)) == stamp(before), "file changed during read")


def read_file(path, stream=None):
    if stream is not None:
        return stream.read()
    with checked_stream(path) as (opened, _):
        return opened.read()


def fingerprint(path, previous, counters):
    """Read the tag and content from the same handle, even with restored mtime."""
    with checked_stream(path) as (stream, info):
        counters["opened"] += 1
        changed = change_time(stream)
        tag = (*stamp(info), changed)
        trusted = (info.st_ino and info.st_mtime_ns > 0 and changed and changed > 0
                   and changed % (10_000_000 if os.name == "nt" else 1_000_000_000))
        if trusted and previous and previous[0] is not None and previous[1] == tag:
            digest = previous[0]
            counters["reused"] += 1
            size = 0
        else:
            data = read_file(path, stream)
            size = len(data)
            counters["hashed"] += 1
            digest = hashlib.sha256(data).digest()
        require(change_time(stream) == changed, "file metadata changed during read")
    return digest, tag, size


def filesystem_path(path):
    # The snapshot id can push an otherwise readable module beyond MAX_PATH.
    if os.name == "nt" and not str(path).startswith("\\\\?\\"):
        require(path.is_absolute() and not path.drive.startswith("\\\\"), "expected a local volume")
        return Path("\\\\?\\" + str(path))
    return path


def scan(root, metrics, reason, *, indexed=None):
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
                    name = child.relative_to(root).as_posix()
                    if indexed is None:
                        data = read_file(child)
                        files[name] = hashlib.sha256(data).digest()
                        size += len(data)
                    else:
                        files[name], length = indexed(child, name)
                        size += length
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


@dataclass(frozen=True)
class Revision:
    """Synthetic history provider's source identity, uninterrupted epoch and watermark."""
    binding: tuple
    epoch: str
    number: int


@dataclass(frozen=True)
class History:
    start: Revision
    end: Revision
    events: tuple[tuple[int, str], ...]
    complete: bool

    def covers(self, previous, binding):
        return (self.complete and previous == self.start
                and self.start.binding == self.end.binding == binding
                and self.start.epoch == self.end.epoch and bool(self.end.epoch)
                and self.start.number >= 0 and self.end.number == self.start.number + len(self.events)
                and all(seq == self.start.number + i for i, (seq, _) in enumerate(self.events, 1)))


class UnicaQueue:
    """A bounded double. The fixture supplies the final watermark independently."""
    def __init__(self, start, capacity=64):
        self.start = start
        self.capacity = capacity
        self.events = []
        self.complete = True

    def notify(self, number, path):
        if len(self.events) >= self.capacity:
            self.complete = False
        elif self.complete:
            self.events.append((number, path))

    def move(self, number, old, new):
        self.notify(number, old)
        self.notify(number + 1, new)

    def interval(self, end):
        return History(self.start, end, tuple(self.events), self.complete)


def canonical(name):
    path = Path(name)
    return (bool(path.parts) and not path.anchor and path.as_posix() == name
            and "\\" not in name and ":" not in name and "\0" not in name
            and all(part != ".." and part == part.rstrip(" .") for part in path.parts))


def affected_paths(events):
    # Validate the sequence before coalescing. A parent event covers all descendants.
    names = {name for _, name in events}
    require(all(canonical(name) for name in names), "ambiguous event path")
    return sorted(name for name in names
                  if not any(p.as_posix() in names for p in Path(name).parents))


def identity(path):
    info = plain(path, True)
    return info.st_dev, info.st_ino


def selection(module, tree):
    """Own only the compared object, its descriptor and the configuration root."""
    files, directories = tree
    obj = Path(module).parents[1]
    prefix = obj.as_posix() + "/"
    members = {name[len(prefix):]: digest for name, digest in files.items() if name.startswith(prefix)}
    parents = {path.relative_to(obj): value for path, value in directories.items() if path.is_relative_to(obj)}
    descriptors = {key: files.get(key) for key in ("Configuration.xml", obj.as_posix() + ".xml")}
    require(module in files and obj in directories and descriptors["Configuration.xml"] is not None,
            "incomplete common module")
    return ObjectState(obj, members, parents, descriptors, directories[Path(".")], directories[obj.parent])


@dataclass(frozen=True)
class ObjectState:
    obj: Path
    files: dict
    directories: dict
    descriptors: dict
    root_id: tuple
    container_id: tuple

    def verify(self, root, report, reason):
        start = perf_counter()
        root = filesystem_path(root)
        owned_directory(root)
        require(identity(root) == self.root_id and identity(root / self.obj.parent) == self.container_id,
                "source or common modules directory moved")
        metrics = report.setdefault("object_checks", [])
        actual = scan(root / self.obj, metrics, reason)
        require(actual == (self.files, self.directories), "compared object changed")
        row = metrics[-1]
        for name, expected in self.descriptors.items():
            path = root / name
            if expected is None:
                require(not os.path.lexists(path), "object descriptor appeared")
            else:
                data = read_file(path)
                row["files"] += 1
                row["bytes"] += len(data)
                require(hashlib.sha256(data).digest() == expected, "descriptor changed")
        row["seconds"] = perf_counter() - start

    def includes(self, name):
        require(canonical(name), "ambiguous buffer path")
        path = Path(name)
        return path.is_relative_to(self.obj) or path in (Path(key) for key in self.descriptors)


@dataclass(frozen=True)
class Decision:
    module: str
    dest: Path
    receipt: dict
    binding: tuple
    project: ObjectState
    snapshot: ObjectState
    original: bytes
    incoming: bytes


class RunnerModel:
    """One simulated runner session. CLI calls still use the existing publication contract."""

    def __init__(self, runner):
        self.runner = runner
        self.revision = None
        self.decision = None

    def binding(self):
        s = self.runner.stand
        root = Path(s.src)
        owned_directory(root)
        return (str(s.project), str(root), identity(root), str(getattr(s, "infobase", "")),
                getattr(s, "source_set", "main"))

    def store(self, metrics):
        root = Path(self.runner.stand.work)
        owned_directory(root)
        path = root / "exchange-index.sqlite"
        for suffix in ("", "-journal", "-wal", "-shm"):
            item = root / (path.name + suffix)
            if os.path.lexists(item):
                plain(item)
        return ProjectIndex(path, metrics).transaction()

    def project_state(self, report, history=None, *, materialize=True):
        """Refresh the persisted project. Only comparison needs the complete map."""
        root = filesystem_path(Path(self.runner.stand.src))
        key = self.binding()
        binding = json.dumps(key)
        self.revision = None
        metrics = report["index_io"] = {}
        counters = report["source_io"] = dict(opened=0, hashed=0, reused=0)
        endpoint = None
        if (history is not None and history.complete and history.end.binding == key
                and history.end.epoch and history.end.number >= 0):
            endpoint = history.end

        with self.store(metrics) as index:
            same = index.state.get("binding") == binding
            last = index.state.get("revision")
            prior = Revision(key, *last) if same and last else None
            written = index.state.get("written")
            paths = None
            if endpoint and history.covers(prior, key):
                if written is None or any(name == written for _, name in history.events):
                    paths = affected_paths(history.events)
                    if (len(set(map(Path, paths))) != len(paths)
                            or not all(self.known_parents(index, root, name) for name in paths)):
                        paths = None
            if paths is None:
                mode = "rebuilt" if index.state else "initial"
                reusable = same and "pending" not in index.state
                self.index_branch(index, root, ".", counters, report["scans"], reusable)
            else:
                mode = "incremental" if paths else "reused"
                for name in paths:
                    self.index_branch(index, root, name, counters, report.setdefault("subtrees", []), False)
            require(self.binding() == key, "project moved while indexing")
            revision = [endpoint.epoch, endpoint.number] if endpoint else None
            index.state = dict(binding=binding, revision=revision)
            tree = index.tree() if materialize else None
        self.revision = endpoint
        report["index"] = dict(mode=mode, updated=counters["hashed"])
        return tree

    @staticmethod
    def known_parents(index, root, name):
        path = Path(name)
        for parent in reversed(path.parents):
            prior = index.get(parent.as_posix())
            try:
                if not prior or prior[0] is not None or identity(root / parent) != prior[1]:
                    return False
            except (FileNotFoundError, NotADirectoryError):
                return False
        try:
            info = (root / path).lstat()
        except FileNotFoundError:
            return index.get(name) is not None
        prior = index.get(name)
        if prior and (prior[0] is None) != stat.S_ISDIR(info.st_mode):
            return False
        # The synthetic event source must supply actual on-disk spelling.
        # On Windows the old spelling can still open the renamed file or folder.
        return os.name != "nt" or str((root / path).resolve(strict=True)) == str(root / path)

    @staticmethod
    def index_branch(index, root, name, counters, scans, reusable):
        target = root / name
        before = index.branch(name)
        rows = {}

        def collect(child, relative):
            key = (Path(name) / relative).as_posix()
            previous = before.get(key) if reusable else None
            digest, tag, size = fingerprint(child, previous, counters)
            rows[key] = digest, tag
            return digest, size

        try:
            info = target.lstat()
        except FileNotFoundError:
            require(name != ".", "missing source root")
        else:
            if stat.S_ISDIR(info.st_mode):
                reason = "project before export" if name == "." else "changed subtree"
                _, dirs = scan(target, scans, reason, indexed=collect)
                for relative, tag in dirs.items():
                    rows[(Path(name) / relative).as_posix()] = None, tag
            else:
                collect(target, ".")
        index.replace(before, rows)

    def preview(self, module, marker, report, history=None):
        self.decision = None
        stand = self.runner.stand
        root = Path(stand.src)
        require(COMMON_MODULE.fullmatch(module), "expected one common module")
        store = Path(stand.project) / ".build" / "unica" / "fetch"
        for path in (store.parent, store):
            path.mkdir(exist_ok=True)
            plain(path, True)
        dest = store / uuid4().hex
        key = self.binding()
        before = self.project_state(report, history)
        project = selection(module, before)
        owned_directory(filesystem_path(root / module).parent)
        original = read_file(filesystem_path(root / module))
        require(hashlib.sha256(original).digest() == before[0][module], "stale module in index")
        expected = ex.marked(original, marker)
        start = perf_counter()
        stage = Path(tempfile.mkdtemp(prefix="incoming-", dir=stand.work))
        receipt = snapshot(self.runner, stage, report)
        report["export_s"] = perf_counter() - start
        start = perf_counter()
        # No cross-volume fallback or replacement of an existing snapshot.
        plain(stage, True)
        owned_directory(store)
        require(not os.path.lexists(dest), "occupied snapshot")
        stage.rename(dest)
        report["move_s"] = perf_counter() - start
        incoming = scan(dest, report["scans"], "snapshot for comparison")
        changed = [name for name in before[0].keys() | incoming[0].keys()
                   if before[0].get(name) != incoming[0].get(name)]
        require(changed == [module] and original != expected, "expected exactly one module")
        # The fixture is an independent oracle, not the source of the written bytes.
        data = read_file(filesystem_path(dest / module))
        require(data == expected and hashlib.sha256(data).digest() == incoming[0][module],
                "unexpected incoming bytes")
        project.verify(root, report, "project after export")
        require(self.binding() == key, "project changed during export")
        self.decision = Decision(module, dest, receipt, key, project, selection(module, incoming), original, data)
        return dest

    def apply_choice(self, dest, choice, report, dirty_buffers=()):
        require(choice in ("cancel", "incoming", "local"), "unresolved choice")
        d = self.decision
        require(d is not None and dest == d.dest, "unknown or completed review")
        if choice == "cancel":
            self.decision = None
            return "cancelled"
        require(not any(d.project.includes(name) for name in dirty_buffers), "unsaved buffer in selection")
        root = Path(self.runner.stand.src)
        target = filesystem_path(root / d.module)

        def verify(phase, project):
            require(self.binding() == d.binding, "different project or infobase")
            project.verify(root, report, "project " + phase)
            d.snapshot.verify(dest, report, "snapshot " + phase)

        verify("after choice", d.project)
        parent = owned_directory(target.parent)
        start = perf_counter()
        report["check_timing"] = confirm(self.runner, d.receipt, "check")
        report["check_s"] = perf_counter() - start
        verify("after generation check", d.project)
        # Never replay a write after an uncertain outcome. The client retains the original.
        attempt = Path(self.runner.stand.work) / ("attempt-" + dest.name)
        attempt.mkdir()
        (attempt / "original").write_bytes(d.original)
        (attempt / "pending.json").write_text(json.dumps(dict(receipt=d.receipt, module=d.module, choice=choice,
                                                             digest=hashlib.sha256(d.incoming).hexdigest())), encoding="utf-8")
        self.decision = None
        result = d.project
        if choice == "incoming":
            # Commit invalidation before touching sources, including across process loss.
            self.revision = None
            with self.store(report.setdefault("before_write_io", {})) as index:
                prior = index.state.pop("revision", None)
                index.state["pending"] = dest.name
            replace_module(target, d.original, d.incoming, parent, attempt)
            member = Path(d.module).relative_to(d.project.obj).as_posix()
            result = replace(d.project, files={**d.project.files, member: d.snapshot.files[member]})
        verify("before acceptance", result)
        require(os.path.samestat(owned_directory(target.parent), parent), "parent moved before acceptance")
        require(read_file(target) == (d.incoming if choice == "incoming" else d.original), "late project edit")
        start = perf_counter()
        report["accept_timing"] = confirm(self.runner, d.receipt, "accept")
        report["accept_s"] = perf_counter() - start
        report["baseline"] = "accepted"
        verify("after acceptance", result)
        (attempt / "pending.json").rename(attempt / "accepted.json")
        if choice == "incoming":
            # Keep the prior index only as a starting point for a journal covering our write.
            with self.store(report.setdefault("after_write_io", {})) as index:
                if index.state.get("pending") == dest.name:
                    del index.state["pending"]
                    index.state.update(written=d.module, revision=prior)
                    self.revision = Revision(d.binding, *prior) if prior else None
        return "accepted"


def measure(stand, executable, marker):
    """Called under flag.Held, after provisioning one external edit on a bench copy."""
    module = validate_stand(stand)
    runner = ex.Runner(str(executable), stand, "", trace=False)
    report = {"scans": []}
    start = perf_counter()
    model = RunnerModel(runner)
    review = model.preview(module, marker, report)
    shown = perf_counter()
    report["view_s"] = shown - start
    report["outcome"] = model.apply_choice(review, "incoming", report)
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
