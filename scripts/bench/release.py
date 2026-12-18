"""Windows release comparison on new, private ssl321 stands. See README.md."""
import argparse
import contextlib
import datetime as dt
from decimal import Decimal
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
from uuid import uuid4

import bench
import describe
import executors as ex
import flag
import release_mutations as mutations
from exchange import require, validate_stand

SERIES = (1, 2)
PUSHES = ("common1", "common2", "form", "object", "common30", "common300")
DISK = ("status", "push-empty", "status-one", *("push-" + name for name in PUSHES),
        "push-common1-live", "pull-one", "pull-repeat")
PROJECT = ("prepare-v2-full", "status-v2-full", "status-v2-empty", "prepare-v2-one", "status-v2-one")


def compare(rows, scenarios, reps, candidate_only=False):
    """Use complete verified samples from both rounds. Ratios use unrounded seconds."""
    for scenario in scenarios:
        values = {}
        for role in ("base", "candidate"):
            group = [r for r in rows if r["role"] == role and r["scenario"] == scenario]
            if not group:
                continue
            samples = {(r["series"], r["rep"]): r["seconds"] for r in group
                       if r["verified"] is True and math.isfinite(r["seconds"]) and r["seconds"] > 0}
            if (len(samples) == len(group)
                    and set(samples) == {(i, j) for i in SERIES for j in range(1, reps + 1)}):
                values[role] = samples
        lines = []
        for role in ("base", "candidate"):
            if role in values:
                seconds = values[role].values()
                lines.append(f"{statistics.median(seconds)*1000:.1f} "
                             f"[{min(seconds)*1000:.1f}, {max(seconds)*1000:.1f}]")
            else:
                lines.append("—")
        delta = "—"
        result = "incomplete"
        if len(values) == 2:
            a, b = values["base"], values["candidate"]
            med_a, med_b = (statistics.median(v.values()) for v in (a, b))
            delta = f"{(med_b / med_a - 1) * 100:+.1f}%"
            pairs = [tuple(statistics.median(v[i, j] for j in range(1, reps + 1)) for v in (a, b))
                     for i in SERIES]
            slow = all(Decimal(str(y)) > max(Decimal(str(x)) * Decimal("1.15"),
                                             Decimal(str(x)) + Decimal("0.2")) for x, y in pairs)
            result = "warning" if slow else "ok"
        elif candidate_only and scenario in PROJECT and "candidate" in values and not any(
                r["role"] == "base" and r["scenario"] == scenario for r in rows):
            result = "v2 only"
        yield scenario, *lines, delta, result


def report(path):
    records = [json.loads(line) for line in Path(path).read_text(encoding="utf-8").splitlines()]
    head = records[0]
    if head["event"] != "start" or records[-1]["event"] != "complete":
        raise ex.StepFailed("incomplete run, no comparison")
    ready = [r for r in records if r["event"] == "ready"]
    require(len(ready) == 2 and {r["role"] for r in ready} == {"base", "candidate"}
            and ready[0]["tree"] and ready[0]["tree"] == ready[1]["tree"], "different inputs")
    require(not any(r["event"] in {"failed", "start", "complete"} for r in records[1:-1]),
            "mixed or failed runs")
    if head["suite"] == "mutations":
        return mutation_report(records)
    require(head["suite"] == "speed" and head["reps"] > 0, "unknown series")
    rows = [r for r in records if r["event"] == "measure"]
    for role in ("base", "candidate"):
        require(sorted(r["series"] for r in records if r["event"] == "restored"
                       and r["role"] == role) == list(SERIES), "not restored")
        allowed = DISK + (PROJECT if head[role]["project"] else ())
        require(all(r["scenario"] in allowed and r["ok"] is True for r in rows if r["role"] == role),
                "unexpected sample")
    require(all(r["role"] in ("base", "candidate") for r in rows), "unexpected role")
    names = DISK + (PROJECT if head["candidate"]["project"] or head["base"]["project"] else ())
    output = [f"| Scenario | {head['base']['version']} ms | {head['candidate']['version']} ms | Δ | Result |",
              "|---|---:|---:|---:|---|"]
    incomplete = False
    for fields in compare(rows, names, head["reps"], not head["base"]["project"]):
        incomplete |= fields[-1] == "incomplete"
        output.append("| " + " | ".join(fields) + " |")
    require(not incomplete, "incomplete comparison")
    print("\n".join(output))


def mutation_report(records):
    head = records[0]
    order, = (r["cases"] for r in records if r["event"] == "plan")
    require(order and len(set(order)) == len(order), "missing plan")
    versions = [head[k]["version"] for k in ("base", "candidate")]
    lines = [f"| Scenario | {versions[0]} ms | {versions[1]} ms |",
             "|---|---:|---:|"]
    groups = []
    for role in ("base", "candidate"):
        selected = [r for r in records if r.get("role") == role]
        rows = [r for r in selected if r["event"] == "mutation"]
        results = {r["scenario"]: r for r in rows}
        require(len(results) == len(rows) and all(r["verified"] is True for r in rows),
                "invalid mutation results")
        for error in selected:
            if error["event"] == "quarantine":
                results[error["scenario"]] = "failed"
                results.update({key: "blocked" for key in error["blocked"]})
        require(set(results) == set(order), "incomplete mutation history")
        groups.append(results)
    for key in order:
        cells = [key]
        for results in groups:
            r = results[key]
            if isinstance(r, str):
                cells.append(r)
                continue
            mode = "full" if r["mode"] == "full" else "partial"
            cells.append(f"{r['seconds'] * 1000:.1f} / {r['repeat_seconds'] * 1000:.1f} ({mode})")
        lines.append("| " + " | ".join(cells) + " |")
    print("\n".join(lines))
    require(not any(r["event"] == "quarantine" for r in records), "mutation failure")
    require({r["role"] for r in records if r["event"] == "restored"} == {"base", "candidate"},
            "missing restoration")


@contextlib.contextmanager
def environment(options):
    saved = {k: os.environ.get(k) for k in options}
    os.environ.update(options)
    try:
        yield
    finally:
        for key, old in saved.items():
            if old is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = old


def state(folder):
    return environment({"V8_RUNNER_STATE_DIR": str(folder.resolve())})


def identify(binary):
    result = subprocess.run([binary, "--json-message", "version"], check=True,
                            capture_output=True, stdin=subprocess.DEVNULL, timeout=30)
    data = json.loads(result.stdout)["data"]
    version = data["version"]
    if data["name"] != "v8-runner" or len(version.split(".")) != 3:
        raise ex.StepFailed("expected a stable v8-runner release")
    numbers = tuple(map(int, version.split(".")))
    return dict(version=version, sha256=ex.file_sha256(binary), project=numbers >= (0, 20, 0))


def verify_status(runner, expected):
    row, result = runner.must("status", "status")
    if result.get("ok") is not True or ex.find_all(result.get("data"), "changed_files") != [expected]:
        raise ex.StepFailed(f"expected {expected} changed files")
    return dict(row, verified=True)


def source_tree(stand):
    if bench.git(stand.project, "status", "--porcelain").stdout.strip():
        raise ex.StepFailed("the stand has uncommitted changes")
    return bench.git(stand.project, "rev-parse", "HEAD:" + stand.source_path).stdout.strip()


class Suite(bench.Bench):
    def __init__(self, stand, binary, out, role, series, reps):
        super().__init__(stand, binary, str(out), trace=False, verify=True)
        self.role, self.series, self.reps = role, series, reps
        self.active = None

    def record(self, **row):
        if row["event"] == "begin":
            self.active = row["scenario"]
        if row["event"] == "measure":
            if not row.get("ok") or row.get("verified") is not True:
                raise ex.StepFailed(f"unverified result for {row['scenario']}: {row.get('error', '')}")
            if row.get("kind") == "push":
                require(row.get("applied") is True and row.get("step_ok") is True
                        and row.get("provider") == "agent" and row.get("source_set") == "main"
                        and mutations.loaded(row.get("mode")), "expected applied main push by the agent")
            if row.get("executor") == "runner":
                live = row.get("live") or []
                require(live and all(item.get("reused") is False for item in live),
                        "cold agent start not confirmed")
            if row.get("executor") == "runner-live":
                live = row.get("live") or []
                if not live or not all(item.get("kept") and (row["warmup"] or item.get("reused"))
                                       for item in live):
                    raise ex.StepFailed("live agent reuse not confirmed")
            if row.get("warmup"):
                row["event"] = "warmup"
        super().record(role=self.role, series=self.series, **row)

    def sample(self, scenario, rep, row):
        self.record(event="measure", scenario=scenario, rep=rep, ok=True, **row)

    def queries(self):
        rel = self.stand.modules["common1"][0]
        path = Path(self.project_file(rel))
        original = path.read_bytes()
        for rep in range(1, self.reps + 1):
            self.runner.stop_agents()
            self.sample("status", rep, verify_status(self.runner, 0))
            row, result = self.runner.must("empty", "push", self.stand.source_set)
            step, = result["data"]["steps"]
            skipped = (result["ok"] and step["ok"] and step["mode"] == "skipped"
                       and step["source_set"] == "main" and not step["applied"])
            self.sample("push-empty", rep, dict(row, verified=skipped))
            marker = f"{self.run_id} {self.series} {rep}"
            try:
                path.write_bytes(ex.marked(original, marker))
                self.sample("status-one", rep, verify_status(self.runner, 1))
            finally:
                path.write_bytes(original)

    def history(self):
        import release_history
        rel = self.stand.modules["common1"][0]
        for rep in range(1, self.reps + 1):
            marker = f"{self.run_id} {self.series} {rep}"
            measurements = release_history.measure(self.runner, rel, marker)
            for key in PROJECT:
                self.sample(key, rep, measurements[key])

    def pull_runner(self, scn, executor, rels, originals, marker):
        row = super().pull_runner(scn, executor, rels, originals, marker)
        self.runner.stop_agents()
        tree = source_tree(self.stand)
        repeat, reply = self.runner.must("repeat", "pull", self.stand.source_set)
        data = reply.get("data")
        require(reply.get("ok") is True and reply.get("command") == "pull"
                and isinstance(data, dict) and data.get("ok") is True
                and data.get("source_set") == self.stand.source_set, "unconfirmed repeat pull")
        ok = self.markers_in(self.stand.src, rels, marker) and source_tree(self.stand) == tree
        self.sample("pull-repeat", int(marker.rsplit(" ", 1)[1]), dict(repeat, verified=ok))
        return row

    def measure_series(self):
        tree = source_tree(self.stand)
        try:
            self.queries()
            for module in PUSHES:
                scn = describe.Scenario("push-" + module, "", "push", module, ["runner"])
                self.run_scenario(scn, scn.executors, self.reps)
            for name, kind, executor in (("push-common1-live", "push", "runner-live"),
                                         ("pull-one", "pull", "runner")):
                scn = describe.Scenario(name, "", kind, "common1", [executor])
                self.run_scenario(scn, scn.executors, self.reps)
            if source_tree(self.stand) != tree:
                raise ex.StepFailed("the source tree was not restored")
            verify_status(self.runner, 0)
        finally:
            self.runner.stop_agents()


PLATFORM = "8.5.4.2028"


def profile(folder):
    stand = describe.load_stand("ssl321", str(folder))
    stand.platform = PLATFORM
    stand.title = "БСП 3.2.1.569, " + PLATFORM
    return stand


def run(root, base, candidate, reps, suite="speed"):
    require(not any(k in os.environ for k in (
        "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_CONFIG_PARAMETERS", "GIT_TEMPLATE_DIR")),
        "inherited Git context")
    git = {"GIT_CONFIG_COUNT": "4", "GIT_CONFIG_KEY_0": "core.autocrlf",
           "GIT_CONFIG_VALUE_0": "false", "GIT_CONFIG_KEY_1": "core.hooksPath",
           "GIT_CONFIG_VALUE_1": "NUL", "GIT_CONFIG_KEY_2": "core.longpaths",
           "GIT_CONFIG_VALUE_2": "true", "GIT_CONFIG_KEY_3": "core.excludesFile",
           "GIT_CONFIG_VALUE_3": os.devnull}
    with environment(git):
        _run(root, base, candidate, reps, suite)


def run_mutations(root, binaries, stands, out, trees, seed, title, record):
    batches = list(mutations.groups(stands["base"], seed))
    record("plan", cases=[key for batch in batches for key, _ in batch])
    for role, binary in binaries.items():
        current, folder = stands[role], root / role
        for number, batch in enumerate(batches, 1):
            if current is None:
                folder = root / f"{role}-{number}"
                current = profile(folder)
                with state(folder / "state"):
                    bench.setup(current, binary, title, False)
                    validate_stand(current)
                    require(source_tree(current) in trees, "different recovery baseline")
                    record("fresh", role=role, group=number)
            with state(folder / "state"):
                suite = Suite(current, binary, out, role, number, 1)
                verify_status(suite.runner, 0)
                try:
                    mutations.cycle(suite, batch, verify_status)
                except (OSError, ex.StepFailed, subprocess.SubprocessError) as error:
                    if suite.active is None:
                        raise
                    keys = [key for key, _ in batch]
                    pos = keys.index(suite.active)
                    record("quarantine", role=role, group=number, scenario=keys[pos],
                           blocked=keys[pos+1:], reason=str(error))
                    current = None
                    continue
                require(source_tree(current) in trees, "failed to restore source data")
                record("restored", role=role, group=number)


def new_root(path):
    root = path.resolve()
    # The same path goes into File=... and a single-quoted YAML string.
    require(root.drive.endswith(":") and ";" not in str(root) and "'" not in str(root),
            "use a local drive and a path without semicolons or single quotes")
    root.mkdir(parents=True, exist_ok=False)
    return root


def _run(root, base, candidate, reps, kind):
    if sys.platform != "win32" or reps < 1:
        raise ex.StepFailed("requires Windows and positive repetitions")
    root = new_root(root)
    out = root / "measurements.jsonl"
    binaries = {"base": str(base.resolve(strict=True)), "candidate": str(candidate.resolve(strict=True))}
    stands = {k: profile(root / k) for k in binaries}
    if any(not s.created or not s.template_cf for s in stands.values()):
        raise ex.StepFailed("requires a fresh ssl321 template stand")
    versions = {k: identify(v) for k, v in binaries.items()}
    if tuple(map(int, versions["base"]["version"].split("."))) >= tuple(map(int, versions["candidate"]["version"].split("."))):
        raise ex.StepFailed("expected the newer release as candidate")
    title = f"runner {versions['base']['version']} vs {versions['candidate']['version']} {root.name}"

    def record(event, **details):
        with out.open("a", encoding="utf-8") as f:
            print(json.dumps(dict(event=event, at=dt.datetime.now().isoformat(), **details)), file=f)

    with flag.Held(flag.DEFAULT_PATH, title):
        stand = stands["base"]
        actual = subprocess.check_output(["pwsh", "-Command",
            "(Get-Item -LiteralPath $env:V8_BENCH_BINARY).VersionInfo.FileVersion"],
            env=dict(os.environ, V8_BENCH_BINARY=stand.v8), text=True).strip()
        if actual != PLATFORM:
            raise ex.StepFailed("unexpected 1C version")
        seed = uuid4()
        record("start", **versions, platform=stand.platform, stand=stand.title, reps=reps,
               suite=kind, seed=str(seed),
               machine=bench.host.node(), windows=bench.host.version(),
               template=ex.file_sha256(stand.template_cf), platform_sha256=ex.file_sha256(stand.v8))
        try:
            trees = set()
            for role, binary in binaries.items():
                with state(root / role / "state"):
                    bench.setup(stands[role], binary, title, False)
                    validate_stand(stands[role])
                    tree = source_tree(stands[role])
                    trees.add(tree)
                    record("ready", role=role, tree=tree)
            if len(trees) != 1:
                raise ex.StepFailed("different initial source trees")
            if kind == "mutations":
                run_mutations(root, binaries, stands, out, trees, seed, title, record)
            else:
                rounds = [(1, list(binaries)), (2, list(reversed(binaries)))]
                for series, order in rounds:
                    for role in order:
                        with state(root / role / "state"):
                            suite = Suite(stands[role], binaries[role], out, role, series, reps)
                            suite.measure_series()
                            record("restored", role=role, series=series)
                for series, order in rounds:
                    for role in order:
                        if versions[role]["project"]:
                            with state(root / role / "state"):
                                suite = Suite(stands[role], binaries[role], out, role, series, reps)
                                suite.history()
                                require(source_tree(stands[role]) in trees, "v2 changed the source tree")
                                verify_status(suite.runner, 0)
        except BaseException as error:
            record("failed", role=role, reason=str(error))
            raise
        record("complete")
    report(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    compare_cmd = commands.add_parser("run")
    for name in ("base", "candidate", "root"):
        compare_cmd.add_argument("--" + name, type=Path, required=True)
    compare_cmd.add_argument("--reps", type=int, default=3)
    compare_cmd.add_argument("--suite", choices=("speed", "mutations", "all"), default="all")
    commands.add_parser("report").add_argument("file", type=Path)
    args = parser.parse_args()
    if args.command == "report":
        report(args.file)
    else:
        if args.suite == "all":
            root = new_root(args.root)
            for kind in ("speed", "mutations"):
                run(root / kind, args.base, args.candidate, args.reps, kind)
        else:
            run(args.root, args.base, args.candidate, args.reps, args.suite)


if __name__ == "__main__":
    main()
