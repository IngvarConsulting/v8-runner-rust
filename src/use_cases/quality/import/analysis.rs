//! Resolve audit entries through their original report/run pair. A rolled-back
//! input has no filtered index and must never borrow results from the next file.
use super::*;

pub(super) fn apply(a: &Value, log: Sarif, steps: &[&Step], rows: &mut [Outcome]) -> Option<()> {
    let mut seen = HashSet::new();
    let mut runs = HashMap::new();
    let mut failures = Vec::new();
    for (file, report) in a["reports"].as_array()?.iter().enumerate() {
        let entries = report["runs"].as_array()?;
        for item in entries {
            let i = usize::try_from(item["filtered_run"].as_u64()?).ok()?;
            let run = log.runs.get(i)?;
            if !seen.insert(i)
                || run.tool["driver"]["name"] != item["analyzer"]
                || run.properties["v8SourceSet"] != item["source_set"]
                || run.results.as_array()?.len() as u64 != item["remaining"].as_u64()?
            {
                return None;
            }
            if runs
                .insert((file as u64, item["run"].as_u64()?), item)
                .is_some()
            {
                return None;
            }
            if !item["execution_successful"].as_bool()? {
                failures.push((item, None));
            }
        }
        if !report["error"].is_null() {
            let targets = report["error_targets"].as_array()?;
            // A strict SET=file binding owns the failure. Older summaries
            // list the conflicting declared set, which may have its own valid run.
            let expected = report["set"].as_str().filter(|s| !s.is_empty());
            failures.extend(targets.iter().map(|target| (target, expected)));
            if entries.is_empty() && targets.is_empty() {
                failures.push((report, None));
            }
        }
    }
    if seen.len() != log.runs.len() {
        return None;
    }
    distribute(log, steps, rows, true);
    for (set, group) in a["sets"].as_object()? {
        for entry in group["audit"].as_array()? {
            let target = runs.get(&(entry["report"].as_u64()?, entry["run"].as_u64()?))?;
            if target["source_set"].as_str().unwrap_or_default() != set {
                return None;
            }
            for (_, r) in steps
                .iter()
                .zip(rows.iter_mut())
                .filter(|(s, _)| matches_target(s, target, None))
            {
                r.findings.get_or_insert_default().push(Finding {
                    object: entry["logical_object"]
                        .as_str()
                        .filter(|name| !name.trim().is_empty())
                        .or_else(|| entry["modules"][0]["module"].as_str())
                        .unwrap_or("Без объекта")
                        .into(),
                    rule: match entry.get("rule")? {
                        Value::Null => "—",
                        rule => rule.as_str()?,
                    }
                    .into(),
                    message: format!(
                        "Исключено при фильтрации, результат {}",
                        entry["result"].as_u64()?
                    ),
                    excluded: Some(entry["reason"].as_str()?.into()),
                    severity: "note".into(),
                    line: None,
                    column: None,
                });
            }
        }
    }
    for (s, r) in steps.iter().zip(rows) {
        if failures
            .iter()
            .any(|&(t, expected)| matches_target(s, t, expected))
        {
            r.status = Status::Failed;
            r.reason = Some("Анализатор завершился с ошибкой или результаты файла отозваны".into());
        }
    }
    Some(())
}
fn matches_target(s: &Step, t: &Value, expected: Option<&str>) -> bool {
    let set = t["source_set"]
        .as_str()
        .or(t["set"].as_str().filter(|s| !s.is_empty()));
    let analyzer = t["analyzer"].as_str().or(t["tool"].as_str());
    if analyzer == Some("sarif") && t.get("analyzer").is_none() {
        return set.is_none() || s.source_set.as_deref() == set;
    }
    s.source_set.as_deref() == expected.or(set)
        && s.analyzer.as_deref().is_none_or(|a| Some(a) == analyzer)
}
