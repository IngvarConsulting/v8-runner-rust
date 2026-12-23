"""Check the synthetic results from both CI jobs and the site built by Allure 3."""

import json
import sys
from collections import Counter
from pathlib import Path
from xml.etree import ElementTree


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


def variant(result):
    labels = {label["name"]: label["value"] for label in result["labels"]}
    params = {param["name"]: param["value"] for param in result["parameters"]}
    return (labels["framework"], params["1C"], result["name"], params.get("context"), result["status"])


def verify(reports, site):
    # Each engine runs two platform versions and repeats one of them.
    expected = {
        (engine, version, name, context, status): attempts
        for engine in ("YaXUnit", "Vanessa")
        for version, attempts in (("8.3.27.2342", 1), ("8.5.4.2028", 2))
        for name, context, status in (
            ("variant", "A", "passed"),
            ("variant", "B", "passed"),
            ("fail", None, "failed"),
        )
    }
    xml = list((reports / "junit").glob("*.xml"))
    assert len(xml) == 6
    for path in xml:
        suite = ElementTree.parse(path)
        assert len(suite.findall("testcase")) == 3
        assert len(suite.findall("testcase/failure")) == 1

    raw = [load(path) for path in (reports / "allure-results").glob("*-result.json")]
    assert len({case["uuid"] for case in raw}) == 18
    assert Counter(map(variant, raw)) == expected
    identities = {(variant(case), case["historyId"]) for case in raw}
    assert len(identities) == len({identity for _, identity in identities}) == 12

    assert (site / "index.html").is_file()
    stats = load(site / "summary.json")["stats"]
    assert (stats["total"], stats["passed"], stats["failed"], stats["retries"]) == (12, 8, 4, 6)
    rendered = [load(path) for path in (site / "data/test-results").glob("*.json")]
    assert Counter(map(variant, rendered)) == expected
    assert Counter(variant(case) for case in rendered if not case["isRetry"]) == Counter(expected.keys())
    print("Merged Allure report verified (12 tests, 8 passed, 4 expected failures, 6 retries)")


if __name__ == "__main__":
    verify(Path(sys.argv[1]), Path(sys.argv[2]))
