"""Synthetic offline Quality Gate benchmark. Requires Python Playwright and Chrome."""
import json
import subprocess
import sys
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter

from playwright.sync_api import sync_playwright


def fixtures(root):
    steps = [dict(id=f"s{i}", name=f"Анализ {i}", group="Код", analyzer=f"Lint{i}",
                  source_set="main", required=True, limits={"findings": 0}) for i in range(8)]
    plan = dict(run_id="r1", profile="CI", revision="abc", started_at="2026-01-01T00:00:00Z",
                duration_ms=100)

    def save(name, data):
        (root / name).write_text(json.dumps(data, ensure_ascii=False), encoding="utf8")

    source = "\n".join(f"Если Сумма < {j} Тогда Возврат; КонецЕсли;" for j in range(500))
    for size in (100, 200):
        modules = []
        items = []
        for i in range(size):
            obj = f"CommonModules/Обработка{i:04}/Ext/Module.bsl"
            modules.append(dict(revision="abc", object=obj, source_set="main", text=source))
            for line in (8, 66):
                items.append(dict(object=obj, line=line, column=2, severity="warning",
                                  rule="R1", message="Проверить условие"))
        result = dict(run_id="r1", step_id="s0", status="completed", duration_ms=100,
                      findings=items)
        save(f"m{size}.json", dict(plan, steps=steps[:1], results=[result], modules=modules))
    runs = []
    for i in range(8):
        path = f"CommonModules/M{i}/Ext/Module.bsl"
        results = [dict(ruleId="R1", message=dict(text=f"Проверить условие {j}"),
                        locations=[dict(physicalLocation=dict(artifactLocation=dict(uri=path),
                                                              region=dict(startLine=j+1)))])
                   for j in range(1500)]
        runs.append(dict(tool=dict(driver=dict(name=f"Lint{i}")), properties=dict(v8SourceSet="main"),
                         invocations=[dict(executionSuccessful=True)], results=results))
    save("many.json", dict(plan, steps=steps))
    save("all.sarif", dict(version="2.1.0", runs=runs))


def generate(root, exe, name):
    times = []
    args = []
    if name == "many":
        for i in range(8):
            args.extend(["--sarif", f"r1/s{i}=all.sarif"])
    for n in range(6):
        out = root / f"{name}-{n}"
        start = perf_counter()
        proc = subprocess.run([exe, "quality", "report", "--plan", name+".json", "--out",
                               out, *args], cwd=root, capture_output=True)
        times.append(1000 * (perf_counter() - start))
        assert proc.returncode == 1, proc.stderr
        data = json.loads((out / "report.json").read_bytes())
        assert data["findings"] == {"m100": 200, "m200": 400, "many": 12000}[name]
        assert data["decision"] == "fail"
    return median(times[1:]), out


def browser_times(browser, path, many):
    samples = []
    for _ in range(4):
        page = browser.new_page()
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto((path / "index.html").as_uri())
        load, nodes = page.evaluate("""() => {
            void document.body.offsetHeight;
            return [performance.now(),document.querySelectorAll('*').length];
        }""")
        query = """q => {
            const input=document.querySelector('input'), start=performance.now();
            input.value=q; input.dispatchEvent(new Event('input'));
            void document.body.offsetHeight;
            return performance.now()-start;
        }"""
        broad = page.evaluate(query, "R1")
        assert page.locator("#tree small").inner_text().endswith("12000" if many else "200")
        narrow = page.evaluate(query, "Проверить условие 1234" if many else "Обработка0001")
        page.locator("#expand").click()
        page.wait_for_function("n=>document.querySelectorAll('#tree .note').length===n",
                               arg=8 if many else 2)
        if not many:
            page.wait_for_function("document.querySelectorAll('#tree pre').length===500")
        assert not errors, errors
        page.close()
        samples.append((load, nodes, broad, narrow))
    return [round(median(col), 1) for col in zip(*samples[1:])]


def main(exe):
    with TemporaryDirectory() as temp:
        root = Path(temp)
        fixtures(root)
        small, modules = generate(root, exe, "m100")
        large, _ = generate(root, exe, "m200")
        shared, many = generate(root, exe, "many")
        with sync_playwright() as pw:
            browser = pw.chromium.launch(channel="chrome", headless=True)
            code = browser_times(browser, modules, False)
            hits = browser_times(browser, many, True)
            print("Chrome", browser.version, "load_ms, nodes, search_ms, narrow_ms")
            print("50000 lines", code, "12000 findings", hits)
            browser.close()
        print("CLI ms (50000 lines, 100000 lines, shared SARIF)",
              [round(v, 1) for v in (small, large, shared)])
        if large > 200 or shared > 250 or code[0] > 250 or max(code[2], hits[2]) > 50:
            raise SystemExit("Quality report performance budget exceeded")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
