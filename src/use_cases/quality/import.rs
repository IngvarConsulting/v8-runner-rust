mod epf;
use crate::domain::quality::*;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub(crate) fn bind(
    plan: &mut Plan,
    root: &Path,
    cli: &[String],
    sarif: &[String],
) -> Result<(), &'static str> {
    let steps: HashMap<_, _> = plan.steps.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut assigned: HashSet<_> = plan.results.iter().map(|r| r.step_id.clone()).collect();
    let mut files = HashMap::new();
    for (bindings, is_sarif) in [(cli, false), (sarif, true)] {
        for binding in bindings {
            let (key, file) = binding.split_once('=').ok_or("expected RUN/STEP=FILE")?;
            let (run, id) = key.split_once('/').ok_or("expected RUN/STEP=FILE")?;
            let step = *steps
                .get(id)
                .filter(|_| run == plan.run_id)
                .ok_or("unknown step or run")?;
            if !assigned.insert(id.to_owned()) {
                return Err("duplicate result");
            }
            let path = root.join(file);
            let path = path.canonicalize().unwrap_or(path);
            files
                .entry((path, is_sarif))
                .or_insert_with(Vec::new)
                .push(step);
        }
    }
    // Keep just one parsed input in memory. collect() restores the original plan order.
    for ((path, is_sarif), targets) in files {
        let bytes = std::fs::read(&path).ok();
        let mut rows: Vec<_> = targets
            .iter()
            .map(|s| {
                Outcome::missing(
                    &plan.run_id,
                    &s.id,
                    "Файл результата отсутствует или повреждён",
                )
            })
            .collect();
        if let Some(bytes) = bytes {
            if is_sarif {
                if let Ok(log) = serde_json::from_slice::<Sarif>(&bytes) {
                    import_runs(&path, log, &targets, &mut rows);
                }
            } else if let Ok(data) = serde_json::from_slice::<Value>(&bytes) {
                for r in &mut rows {
                    if data.get("run_id").is_some_and(|v| v != &r.run_id)
                        || data.get("step_id").is_some_and(|v| v != &r.step_id)
                        || envelope(&data, r).is_none()
                    {
                        *r = Outcome::missing(
                            &r.run_id,
                            &r.step_id,
                            "Некорректный ответ CLI или чужой результат",
                        );
                    }
                }
            }
        }
        plan.results.extend(rows);
    }
    Ok(())
}

pub(super) fn envelope(v: &Value, r: &mut Outcome) -> Option<()> {
    let ok = v["ok"].as_bool()?;
    let command = v["command"].as_str()?;
    r.command = Some(command.into());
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
    if command == "launch" && !data["external_epf_wait"].is_null() {
        epf::apply(v, ok, r);
        return Some(());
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
        r.metrics
            .insert("test_failure".into(), u64::from(test_failure));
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
            r.test_failed = true;
        }
    } else {
        r.status =
            if v["error"]["code"] == "cancelled" || data["execution"]["status"] == "cancelled" {
                Status::Cancelled
            } else {
                Status::Failed
            };
        if command == "launch" {
            r.reason = Some(
                if r.status == Status::Cancelled {
                    "Запуск клиента 1С отменён"
                } else {
                    "Ошибка запуска клиента 1С"
                }
                .into(),
            );
            return Some(());
        }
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

// Decode only the SARIF fields used in the report. A failed invocation must never
// become a successful empty result, even if other runs for this target succeeded.
#[derive(Deserialize)]
struct Sarif {
    version: String,
    runs: Vec<Run>,
}
#[derive(Deserialize)]
struct Run {
    #[serde(default)]
    tool: Value,
    #[serde(default)]
    properties: Value,
    #[serde(default)]
    invocations: Value,
    #[serde(default)]
    results: Value,
}

fn finding(f: &Value) -> Option<Finding> {
    let loc = &f["locations"][0];
    let physical = &loc["physicalLocation"];
    let object = if let Some(uri) = physical["artifactLocation"]["uri"].as_str() {
        percent_encoding::percent_decode_str(uri)
            .decode_utf8()
            .ok()?
            .replace('\\', "/")
    } else {
        loc["logicalLocations"][0]["fullyQualifiedName"]
            .as_str()
            .unwrap_or("Без объекта")
            .to_owned()
    };
    let object = if object.starts_with('/') || object.contains(':') {
        object
            .rsplit('/')
            .next()
            .unwrap_or("Без объекта")
            .to_owned()
    } else {
        object
    };
    Some(Finding {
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
            .and_then(|v| v.iter().find(|s| s["status"] == "accepted"))
            .map(|s| {
                s["justification"]
                    .as_str()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or("SARIF")
                    .into()
            }),
    })
}

fn distribute(log: Sarif, steps: &[&Step], rows: &mut [Outcome], audited: bool) {
    if log.version != "2.1.0" {
        return;
    }
    let mut index = HashMap::new();
    for (i, s) in steps.iter().enumerate() {
        index
            .entry((s.analyzer.as_deref(), s.source_set.as_deref()))
            .or_insert_with(Vec::new)
            .push(i);
    }
    for run in log.runs {
        let driver = run.tool["driver"]["name"].as_str();
        let set = run.properties["v8SourceSet"].as_str();
        let mut matches = Vec::new();
        if set.is_none() && (audited || run.properties.get("v8SourceSet").is_some()) {
            matches.extend(index.get(&(None, None)).into_iter().flatten().copied());
        } else if set.is_some() {
            if let Some(name) = driver {
                matches.extend(index.get(&(Some(name), set)).into_iter().flatten().copied());
            }
            matches.extend(index.get(&(None, set)).into_iter().flatten().copied());
        } else {
            // An untagged file can be bound explicitly to one set only.
            for ((name, _), indices) in &index {
                if name.is_none() || *name == driver {
                    matches.extend_from_slice(indices)
                }
            }
        }
        for &i in &matches {
            let r = &mut rows[i];
            let error = if matches.len() > 1 {
                Some("Неоднозначная привязка SARIF")
            } else if !run.invocations.is_null()
                && run
                    .invocations
                    .as_array()
                    .is_none_or(|calls| calls.iter().any(|v| v["executionSuccessful"] != true))
            {
                Some("Анализатор сообщил об ошибке выполнения")
            } else if let Some(results) = run.results.as_array() {
                if let Some(items) = results.iter().map(finding).collect::<Option<Vec<_>>>() {
                    r.findings.get_or_insert_with(Vec::new).extend(items);
                    if r.status != Status::Failed {
                        r.status = Status::Completed;
                        r.reason = None;
                    }
                    None
                } else {
                    Some("Некорректное замечание SARIF")
                }
            } else {
                Some("Нет результатов SARIF")
            };
            if let Some(message) = error {
                r.status = Status::Failed;
                r.reason = Some(message.into());
            }
        }
    }
}

pub(super) fn load_sarif(
    path: &Path,
    bytes: &[u8],
    step: &Step,
    row: &mut Outcome,
) -> Result<(), String> {
    let log = serde_json::from_slice(bytes).map_err(|_| "invalid SARIF")?;
    row.findings = None;
    row.metrics.remove("findings");
    row.status = Status::Unfinished;
    row.reason = Some("missing matching SARIF run".into());
    import_runs(path, log, &[step], std::slice::from_mut(row));
    if row.status != Status::Completed {
        return Err(row.reason.clone().unwrap_or_default());
    }
    Ok(())
}

fn import_runs(path: &Path, log: Sarif, steps: &[&Step], rows: &mut [Outcome]) {
    let summary = path.with_file_name("summary.json");
    if path.file_name().is_none_or(|n| n != "filtered.sarif")
        || matches!(summary.try_exists(), Ok(false))
    {
        distribute(log, steps, rows, false);
        return;
    }
    let audit = std::fs::symlink_metadata(&summary)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|_| std::fs::read(summary).ok())
        .and_then(|b| serde_json::from_slice(&b).ok());
    if audit
        .as_ref()
        .and_then(|a| analysis::apply(a, log, steps, rows))
        .is_none()
    {
        for r in rows {
            r.status = Status::Failed;
            r.reason = Some("Сводка анализа не соответствует SARIF".into());
        }
    }
}

mod analysis;
