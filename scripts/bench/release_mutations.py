"""One verified mutation cycle on a disposable ssl321 stand. No existing projects."""
from collections import Counter
from pathlib import Path
import re
from tempfile import TemporaryDirectory
from uuid import UUID, uuid5
import xml.etree.ElementTree as ET

import bench
import executors as ex
from exchange import read_file, require, validate_stand

ROOT = "Configuration.xml"
CAT = "Catalogs/БенчСправочник.xml"
PREDEFINED = "Catalogs/БенчСправочник/Ext/Predefined.xml"
TEMPLATES = {
    CAT: "Catalogs/СтроковыеКонтактыВзаимодействий.xml",
    "Enums/БенчПеречисление.xml": "Enums/ВариантыПериода.xml",
    "Constants/БенчКонстанта.xml": "Constants/ИспользоватьГосключ.xml",
}
KINDS = ("Catalog", "Document", "InformationRegister", "Enum", "Constant", "DataProcessor")


def name(node):
    return node.tag.split("}")[-1]


def descriptor(data):
    root = ET.fromstring(data)
    require(name(root) == "MetaDataObject" and len(root) == 1, "invalid metadata")
    return root[0]


def children(data):
    node = descriptor(data)
    require(name(node) == "Configuration", "expected configuration root")
    return Counter((name(item), item.text) for item in node.find("{*}ChildObjects"))


def clone(data, old, new, seed):
    text = data.decode("utf-8").replace(old, new)
    for value in set(re.findall(r'(?:uuid="|<xr:(?:Type|Value)Id>)([a-fA-F0-9-]{36})', text)):
        text = text.replace(value, str(uuid5(seed, str(UUID(value)))))
    require(descriptor(text).findtext("{*}Properties/{*}Name") == new, "wrong clone")
    return text.encode("utf-8")


def change(data, key, old, new):
    tag = f"<{key}>{old}</{key}>" if old else f"<{key}/>"
    changed = data.replace(tag.encode(), f"<{key}>{new}</{key}>".encode(), 1)
    require(changed != data and descriptor(changed).findtext("{*}Properties/{*}" + key) == new,
            "unexpected property in metadata template")
    return changed


def predefined(sample, seed, description):
    header = sample.split(b"<Item ", 1)[0]
    require(name(ET.fromstring(sample)) == "PredefinedData" and b"CatalogPredefinedItems" in header,
            "not a catalog predefined template")
    item = (f'<Item id="{uuid5(seed, "predefined")}"><Name>БенчЭлемент</Name><Code>001</Code>'
            f'<Description>{description}</Description><IsFolder>false</IsFolder></Item></PredefinedData>')
    return header + item.encode()


def cases(stand, seed):
    src = Path(stand.src)
    root = read_file(src / ROOT)
    declarations = children(root)
    require(all(not (src / rel).exists() and not (src / rel).with_suffix("").exists()
                for rel in TEMPLATES), "synthetic name already present")
    for kind, rel in zip(KINDS, stand.modules["objects30"][:6], strict=True):
        data = read_file(src / rel)
        require(name(descriptor(data)) == kind, "unexpected BSP template")
        yield "edit-" + kind, {rel: change(data, "Comment", "", "bench " + kind)}
        yield "restore-" + kind, {rel: data}

    for rel, template in TEMPLATES.items():
        old, new = Path(template).stem, Path(rel).stem
        data = clone(read_file(src / template), old, new, seed)
        kind = name(descriptor(data))
        require(ET.fromstring(data).get("version") == ET.fromstring(root).get("version"),
                "incompatible XML versions")
        anchor = f"<{kind}>{old}</{kind}>".encode()
        insert = anchor + f"\r\n\t\t\t<{kind}>{new}</{kind}>".encode()
        augmented = root.replace(anchor, insert, 1)
        require(not declarations[kind, new]
                and children(augmented) == declarations + Counter({(kind, new): 1}), "bad declaration")
        if rel == CAT:
            data = change(data, "CodeLength", "0", "9")
        yield "add-" + kind, {ROOT: augmented, rel: data}
        if rel == CAT:
            yield "length-Catalog", {rel: change(data, "DescriptionLength", "100", "120")}
            owner = clone(data, new, new, uuid5(seed, "owner"))
            owner_root = augmented
        elif kind == "Enum":
            value = data.split(b"<EnumValue ", 1)[1].split(b"</EnumValue>", 1)[0]
            extra = re.sub(rb'uuid="[^"]+"', f'uuid="{uuid5(seed, "enum")}"'.encode(), value)
            extra = extra.replace("Стандартный".encode(), "БенчЗначение".encode())
            extended = data.replace(b"</ChildObjects>", b"<EnumValue " + extra + b"</EnumValue></ChildObjects>")
            require(len(descriptor(extended).find("{*}ChildObjects")) == 3, "bad enum template")
            yield "add-enum-value", {rel: extended}
            yield "delete-enum-value", {rel: data}
        else:
            yield "comment-Constant", {rel: change(data, "Comment", "", "bench")}
        yield "delete-" + kind, {ROOT: root, rel: None}

    sample = read_file(src / "Catalogs/СтраныМира/Ext/Predefined.xml")
    yield "add-owner", {ROOT: owner_root, CAT: owner}
    yield "add-predefined", {PREDEFINED: predefined(sample, seed, "Первый")}
    yield "edit-predefined", {PREDEFINED: predefined(sample, seed, "Второй")}
    yield "delete-predefined", {PREDEFINED: None}
    yield "delete-owner", {ROOT: root, CAT: None}


def groups(stand, seed):
    batch = []
    original = read_file(Path(stand.src) / ROOT)
    for key, changes in cases(stand, seed):
        batch.append((key, changes))
        if key.startswith("restore-") or changes.get(ROOT) == original:
            yield batch
            batch = []
    require(not batch, "unfinished mutation sequence")


def signature(rel, data):
    if rel == PREDEFINED:
        items = ET.fromstring(data)
        return [(item.attrib["id"], tuple(item.findtext("{*}" + k)
                 for k in ("Name", "Code", "Description", "IsFolder"))) for item in items]
    node = descriptor(data)
    identity = name(node), node.attrib["uuid"]
    if rel == ROOT:
        return identity, children(data)
    props = node.find("{*}Properties")
    values = [(item.attrib["uuid"], item.findtext("{*}Properties/{*}Name"))
              for item in node.findall("{*}ChildObjects/{*}EnumValue")]
    return identity, tuple(props.findtext("{*}" + k) for k in (
        "Name", "Comment", "CodeLength", "DescriptionLength")), values


def verify_dump(folder, expected):
    for rel, data in expected.items():
        path = folder / rel
        if data is None:
            require(not path.exists() and not path.with_suffix("").exists(), f"still present: {rel}")
        else:
            try:
                actual = signature(rel, read_file(path))
            except (ET.ParseError, KeyError, AttributeError, TypeError, IndexError) as error:
                raise ex.StepFailed(f"invalid export: {rel}") from error
            require(signature(rel, data) == actual, f"wrong metadata: {rel}")


def loaded(mode):
    return mode == "full" or (isinstance(mode, dict) and mode["partial"]["file_count"] > 0)


def push(runner, changed):
    row, result = runner.must("mutation", "push", "main")
    try:
        step, = result["data"]["steps"]
        mode = step["mode"]
        require(result["ok"] and result["data"]["ok"] and step["source_set"] == "main"
                and step["ok"] and step["applied"] is changed
                and (loaded(mode) if changed else mode == "skipped"), "unexpected load or application")
    except (KeyError, ValueError, TypeError) as error:
        raise ex.StepFailed("invalid push result") from error
    return row["seconds"], mode


def cycle(suite, plan, verify_status):
    stand, runner = suite.stand, suite.runner
    validate_stand(stand)
    src = Path(stand.src)
    expected = {ROOT: read_file(src / ROOT)}
    try:
        for scenario, changes in plan:
            suite.record(event="begin", scenario=scenario)
            runner.stop_agents()
            for rel, data in changes.items():
                path = src / rel
                if data is None:
                    path.unlink()
                else:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(data)
            expected.update(changes)
            seconds, mode = push(runner, True)
            bench.commit(stand.project, "bench " + scenario)
            repeat, _ = push(runner, False)
            verify_status(runner, 0)
            runner.stop_agents()
            with TemporaryDirectory(dir=Path(stand.work).parents[1]) as target:
                verification = ex.designer(stand, ["/DumpConfigToFiles", target], suite.path("designer.out"))
                verify_dump(Path(target), expected)
            suite.record(event="mutation", scenario=scenario, seconds=seconds, mode=mode,
                         repeat_seconds=repeat, verify_seconds=verification, verified=True)
    except BaseException:
        try:
            runner.stop_agents()
        except Exception as cleanup:
            suite.record(event="cleanup-error", scenario=suite.active, reason=str(cleanup))
        raise
