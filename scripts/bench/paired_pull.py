"""Paired pull measurements on a new disposable file infobase (Windows)."""
import argparse
import json
import os
from pathlib import Path
import shutil
from statistics import median
from time import perf_counter, sleep
from types import SimpleNamespace
import xml.etree.ElementTree as ET

import bench
import executors as ex
import flag
from bare_agent import BareAgent
from release import verify_status

CDI = "ConfigDumpInfo.xml"
MODES = {
    "full-batch": ("batch",),
    "full-ibcmd": ("ibcmd",),
    "module-batch": ("batch",),
    "module-cold": ("batch", "agent"),
    "module-live": ("agent",),
}


def require(ok, reason):
    if not ok:
        raise ex.StepFailed(reason)


def order(mode, rep):
    actors = ("runner", *MODES[mode])
    return actors[::-1] if rep in (2, 3) else actors


def summarize(mode, rows):
    require([r["rep"] for r in rows] == list(range(5)), "incomplete series")
    times = {k: [r[k]["seconds"] for r in rows[1:]] for k in order(mode, 1)}
    medians = {k: median(v) for k, v in times.items()}
    ref = min(MODES[mode], key=medians.get)
    delta = medians["runner"] - medians[ref]
    budget = max(3, .02 * medians[ref])
    if mode == "module-cold":
        medians["runner_cycle"] = median(r["runner"]["cycle"] for r in rows[1:])
    return dict(reference=ref, medians=medians, delta=delta, budget=budget,
                excess=max(0, delta - budget),
                pairs=[x-y for x, y in zip(times["runner"], times[ref])],
                following={k: median(r[k] for r in rows[1:]) for k in ("status", "push")})


def tree(root):
    return {p.relative_to(root).as_posix(): ex.file_sha256(p)
            for p in root.rglob("*") if p.is_file() and p != root / CDI}


def verify_delta(dest, rel, actual):
    files = tree(dest)
    descriptor = rel.split("/Ext/")[0] + ".xml"
    require(rel in files and files.keys() <= {rel, descriptor}
            and all(actual.get(k) == v for k, v in files.items()), "unexpected incremental output")


def versions(path):
    return sorted((e.get("id"), e.get("name"), e.get("configVersion"))
                  for e in ET.parse(path).iter() if e.get("configVersion"))


class Series:
    def __init__(self, args):
        self.root = root = args.out.resolve()
        require(";" not in str(root), "invalid connection path")
        root.mkdir()
        self.mode = args.mode
        self.live = args.live or self.mode == "module-live"
        self.full = self.mode.startswith("full")
        require(not self.live or self.mode not in ("full-ibcmd", "module-cold"), "cold mode")
        self.rel = args.module
        self.src = root / "src"
        self.cdi = root / ".local/infobases/origin/dump-info/main" / CDI
        platform = args.bin.resolve()
        self.stand = s = SimpleNamespace(
            project=str(root), config=str(root / "v8project.yaml"), platform=platform.parent.name,
            source_path="src", source_set="main", v8=str(platform / "1cv8.exe"),
            ibcmd=str(platform / "ibcmd.exe"), infobase=str(root / "db"), user="", password="")
        self.runner = ex.Runner(str(args.runner.resolve()), s, str(root / "traces"))
        self.agent = BareAgent(s.v8, s.infobase, str(root / "bare"))
        self.fixture = args.fixture.resolve()

    def batch(self, *args):
        return ex.designer(self.stand, list(args), str(self.root / "designer.log"))

    def wait_cleanup(self):
        deadline = perf_counter() + 600
        while any(self.root.glob(".dump-backup*")):
            require(perf_counter() < deadline, "previous backup still present")
            sleep(.2)

    def setup(self):
        s = self.stand
        _, q = ex.timed([s.v8, "CREATEINFOBASE", f"File={s.infobase}",
                         "/Out", str(self.root / "create.log")])
        require(q.returncode == 0, "CREATEINFOBASE")
        self.batch("/LoadConfigFromFiles", str(self.fixture), "/UpdateDBCfg", "-Dynamic-")
        provider = "ibcmd" if self.mode == "full-ibcmd" else "agent"
        recipe = (bench.project_recipe(s) +
            f"    path: {json.dumps(str(Path(s.v8).parent), ensure_ascii=False)}\n    strict: true\n"
            f"providers:\n  pull: {provider}\n")
        Path(s.config).write_text(recipe, encoding="utf8")
        (self.root / "v8project.local.yaml").write_text(
            f"infobases:\n  origin:\n    connection: {json.dumps('File='+s.infobase, ensure_ascii=False)}\n",
            encoding="utf8")
        self.runner.must("setup", "pull", "main", "--force")
        self.runner.stop_agents()
        self.wait_cleanup()
        self.original = tree(self.src)
        require(self.rel in self.original and versions(self.cdi), "missing module or versions")
        self.data = (self.src / self.rel).read_bytes()
        if self.mode == "module-live":
            self.agent.start()
            self.agent.run("common disconnect-ib")
            self.agent.steps.clear()

    def edit(self, data):
        stage = str(self.root / "edit")
        listing = ex.stage(stage, {self.rel: data})
        self.batch(*ex.batch_push_args(stage, listing))

    def direct_agent(self, rep):
        agent = self.agent if self.live else BareAgent(
            self.stand.v8, self.stand.infobase, str(self.root / f"cold{rep}"))
        user = Path(agent.base_dir) / "0"
        user.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(self.root / f"{rep}.xml", user / CDI)
        name = f"d{rep}"
        start = perf_counter()
        try:
            if self.live:
                agent.timed("connect", "common connect-ib")
                agent.timed("before", "config generation-id")
            else:
                agent.start()
            agent.timed(*ex.agent_pull_commands(name, CDI)[0])
            if self.live:
                agent.timed("after", "config generation-id")
                agent.timed("disconnect", "common disconnect-ib")
        finally:
            if not self.live:
                agent.finish()
        return dict(seconds=perf_counter()-start, steps=dict(agent.steps), pid=agent.proc.pid), user / name

    def measure(self, actor, rep):
        if actor == "runner":
            args = ["--force"] if self.full else []
            row, receipt = self.runner.must(f"pull{rep}", "pull", "main", *args)
            require(row["mode"] == ("FULL" if self.full else "INCREMENTAL"), str(row))
            row["providers"] = ex.find_all(receipt["data"], "provider")
            if self.mode != "full-ibcmd":
                require(row["live"] and all(v["kept"] and v["reused"] == (self.live and rep > 0)
                                           for v in row["live"]), str(row))
                if self.live:
                    release, receipt = self.runner.must(f"release{rep}", "agent", "release")
                    require(receipt["data"]["disconnected"], "agent still connected")
                    row["release"] = release["seconds"]
                    if self.mode == "module-live":
                        row["seconds"] += row["release"]
                else:
                    started = perf_counter()
                    self.runner.stop_agents()
                    row["stop"] = perf_counter() - started
                    row["cycle"] = row["seconds"] + row["stop"]
            if self.full:
                self.wait_cleanup()
            return row, self.src
        if actor == "agent":
            return self.direct_agent(rep)
        dest = self.root / f"dump{rep}"
        dest.mkdir()
        if actor == "ibcmd":
            seconds = ex.ibcmd(self.stand, ["infobase", "config", "export",
                                   *ex.ibcmd_base(self.stand, str(self.root / "data")), str(dest)])
        elif self.full:
            seconds = self.batch("/DumpConfigToFiles", str(dest))
        else:
            copy = dest.with_suffix(".xml")
            shutil.copyfile(self.root / f"{rep}.xml", copy)
            seconds = self.batch(*ex.batch_pull_args(str(dest), str(copy)))
        return dict(seconds=seconds), dest

    def following(self, row):
        row["status"] = verify_status(self.runner, 0)["seconds"]
        push, reply = self.runner.must("empty", "push", "main")
        step, = reply["data"]["steps"]
        require(step["ok"] and step["mode"] == "skipped" and not step["applied"], "unexpected load")
        row["push"] = push["seconds"]
        # Even a skipped push can reconnect to check the generation.
        if self.live:
            self.runner.must("after-push", "agent", "release")
        elif not self.full or self.mode == "full-batch":
            self.runner.stop_agents()

    def check_447(self):
        module = self.src / self.rel
        stamp = module.stat()
        original = module.read_bytes()
        require(b"//" in original, "need a BSL comment")
        module.write_bytes(original.replace(b"//", b"/ ", 1))
        try:
            os.utime(module, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
            require(module.stat().st_mtime_ns == stamp.st_mtime_ns, "mtime was not restored")
            verify_status(self.runner, 1)
        finally:
            module.write_bytes(original)
            os.utime(module, ns=(stamp.st_atime_ns, stamp.st_mtime_ns + 2000000000))
        self.following({})

    def sample(self, rep):
        row = dict(rep=rep, order=order(self.mode, rep))
        if not self.full:
            shutil.copyfile(self.cdi, self.root / f"{rep}.xml")
            marker = f"paired{rep}"
            self.edit(ex.marked(self.data, marker))
        outputs = {}
        for actor in row["order"]:
            row[actor], outputs[actor] = self.measure(actor, rep)
        self.following(row)
        actual = tree(self.src)
        if self.full:
            direct = outputs[MODES[self.mode][0]]
            require(actual == self.original == tree(direct), "different full dump")
            require(versions(self.cdi) == versions(direct / CDI), "different versions")
        else:
            require(actual == {**self.original, self.rel: actual[self.rel]}, "other sources changed")
            for actor, dest in outputs.items():
                if actor != "runner":
                    verify_delta(dest, self.rel, actual)
                require(ex.has_marker(str(dest / self.rel), marker)
                        and ex.file_sha256(dest / self.rel) == actual[self.rel], "different edit")
        return row

    def run(self):
        rows = []
        try:
            self.setup()
            with (self.root / "pairs.jsonl").open("x", encoding="utf8") as log:
                for rep in range(5):
                    row = self.sample(rep)
                    rows.append(row)
                    print(json.dumps(row), file=log, flush=True)
            self.check_447()
            self.runner.stop_agents()
            if not self.full:
                self.edit(self.data)
                self.runner.must("restore", "pull", "main")
                require(tree(self.src) == self.original, "restore failed")
            summary = dict(mode=self.mode, live=self.live, platform=self.stand.platform,
                           runner=self.runner.version(), **summarize(self.mode, rows))
            (self.root / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf8")
            print(json.dumps(summary))
        finally:
            if self.agent.proc:
                self.agent.finish()
            if Path(self.stand.config).exists():
                self.runner.stop_agents()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=MODES)
    parser.add_argument("--live", action="store_true")
    for arg in ("runner", "bin", "out", "flag"):
        parser.add_argument("--" + arg, required=True, type=Path)
    parser.add_argument("--fixture", type=Path, default=Path("tests/fixtures/designer/configuration"))
    parser.add_argument("--module", default="CommonModules/ОбщийМодуль1/Ext/Module.bsl")
    options = parser.parse_args()
    with flag.Held(str(options.flag), f"paired pull {options.out.resolve()}"):
        Series(options).run()
