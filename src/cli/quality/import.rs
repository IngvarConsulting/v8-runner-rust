use super::model::*;
use serde_json::Value;
use std::path::Path;

pub(super) fn bind(
    plan: &mut Plan,
    root: &Path,
    bindings: &[String],
    is_sarif: bool,
) -> Result<(), &'static str> {
    for binding in bindings {
        let (key, file) = binding.split_once('=').ok_or("expected RUN/STEP=FILE")?;
        let (run, id) = key.split_once('/').ok_or("expected RUN/STEP=FILE")?;
        let step = plan
            .steps
            .iter()
            .find(|s| s.id == id && run == plan.run_id)
            .ok_or("unknown step or run")?;
        let mut r = Outcome::missing(run, id, "Файл результата отсутствует или повреждён");
        if let Some(data) = std::fs::read(root.join(file))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        {
            if is_sarif {
                if let Some(items) = sarif(&data, step) {
                    r.findings = Some(items);
                    r.status = Status::Completed;
                    r.reason = None;
                }
            } else if envelope(&data, &mut r).is_none() {
                r = Outcome::missing(run, id, "Некорректный ответ CLI");
            }
        }
        plan.results.push(r);
    }
    Ok(())
}

pub(super) fn envelope(v: &Value, r: &mut Outcome) -> Option<()> {
    let ok = v["ok"].as_bool()?;
    let command = v["command"].as_str()?;
    r.duration_ms = v["duration_ms"].as_u64()?;
    v["warnings"].as_array()?;
    v["steps"].as_array()?;
    let data = v.get("data")?;
    if ok && (command == "test" && data["report"].is_null() || !v["error"].is_null()) {
        return None;
    }
    if data["status"] == "planned" || data["dry_run"] == true {
        return None;
    }
    if command == "check" && (ok || data["status"] == "issues_found") {
        use crate::domain::syntax::{SyntaxCheckResult, SyntaxCheckStatus};
        let check: SyntaxCheckResult = serde_json::from_value(data.clone()).ok()?;
        if !matches!(
            check.status,
            SyntaxCheckStatus::Clean | SyntaxCheckStatus::IssuesFound
        ) || check.issues.len() != check.summary.unique_issues
            || check.status == SyntaxCheckStatus::IssuesFound && check.issues.is_empty()
        {
            return None;
        }
        for (key, count) in [
            ("errors", check.summary.errors),
            ("warnings", check.summary.warnings),
            ("info", check.summary.info),
        ] {
            r.metrics.insert(key.into(), count as u64);
        }
        r.findings = Some(
            data["issues"]
                .as_array()?
                .iter()
                .map(|f| Finding {
                    object: f["object"]
                        .as_str()
                        .or_else(|| f["path"].as_str())
                        .unwrap_or("Без объекта")
                        .replace('\\', "/"),
                    message: f["message"].as_str().unwrap_or_default().into(),
                    rule: f["check"]
                        .as_str()
                        .unwrap_or(check.check_name.as_str())
                        .into(),
                    severity: f["severity"].as_str().unwrap_or_default().into(),
                    line: f["line"].as_u64(),
                    column: f["column"].as_u64(),
                    excluded: None,
                })
                .collect(),
        );
        r.status = Status::Completed;
        r.reason = None;
        return Some(());
    }
    let test_failure = command == "test" && data["error_kind"] == "test_failures";
    if command == "test" && !data["report"].is_null() {
        let report = &data["report"];
        for k in ["total", "passed", "failed", "errors", "skipped"] {
            r.metrics.insert(
                if k == "total" { "tests" } else { k }.into(),
                report["summary"][k].as_u64()?,
            );
        }
        for suite in report["suites"].as_array()? {
            for case in suite["cases"].as_array()? {
                r.cases.push(Case {
                    name: case["name"].as_str()?.into(),
                    status: case["status"].as_str()?.into(),
                });
            }
        }
    }
    if ok || test_failure && r.metrics.contains_key("tests") {
        r.status = Status::Completed;
        r.reason = None;
        if test_failure {
            r.metrics.insert("test_failure".into(), 1);
        }
    } else {
        r.status =
            if v["error"]["code"] == "cancelled" || data["execution"]["status"] == "cancelled" {
                Status::Cancelled
            } else {
                Status::Failed
            };
        r.reason = Some(
            data["error_kind"]
                .as_str()
                .or_else(|| v["error"]["code"].as_str())
                .unwrap_or("Ошибка команды")
                .into(),
        );
    }
    Some(())
}

pub(super) fn sarif(v: &Value, step: &Step) -> Option<Vec<Finding>> {
    if v["version"] != "2.1.0" {
        return None;
    }
    let mut found = false;
    let mut items = vec![];
    for run in v["runs"].as_array()? {
        if let Some(name) = &step.analyzer {
            if run["tool"]["driver"]["name"].as_str() != Some(name.as_str()) {
                continue;
            }
        }
        if let Some(actual) = run["properties"]["v8SourceSet"].as_str() {
            if Some(actual) != step.source_set.as_deref() {
                continue;
            }
        }
        found = true;
        for f in run["results"].as_array()? {
            let loc = &f["locations"][0];
            let physical = &loc["physicalLocation"];
            let object = physical["artifactLocation"]["uri"]
                .as_str()
                .or_else(|| loc["logicalLocations"][0]["fullyQualifiedName"].as_str())
                .unwrap_or("Без объекта")
                .replace('\\', "/");
            let object = if object.starts_with('/') || object.contains(':') {
                object
                    .rsplit('/')
                    .next()
                    .unwrap_or("Без объекта")
                    .to_owned()
            } else {
                object
            };
            items.push(Finding {
                object,
                rule: f["ruleId"].as_str().unwrap_or("—").into(),
                severity: f["level"].as_str().unwrap_or("warning").into(),
                message: f["message"]["text"]
                    .as_str()
                    .or_else(|| f["message"]["markdown"].as_str())?
                    .into(),
                line: physical["region"]["startLine"].as_u64(),
                column: physical["region"]["startColumn"].as_u64(),
                excluded: f["suppressions"]
                    .as_array()
                    .and_then(|items| items.iter().find(|s| s["status"] == "accepted"))
                    .map(|s| s["justification"].as_str().unwrap_or("SARIF").into()),
            });
        }
    }
    found.then_some(items)
}
