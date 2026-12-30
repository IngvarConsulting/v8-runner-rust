//! Shared gate semantics for offline reports and plan execution.
pub(crate) use crate::domain::quality::*;
use std::collections::{BTreeMap, HashMap, HashSet};
pub(crate) fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_alphanumeric() || "._-".contains(c))
        && s != "."
        && s != ".."
}

pub(crate) fn final_analyzers(steps: &[Step]) -> HashSet<String> {
    steps
        .iter()
        .filter_map(|s| Some(((s.analyzer.as_ref()?, s.source_set.as_ref()?), s.id.clone())))
        .collect::<HashMap<_, _>>()
        .into_values()
        .collect()
}

/// Scheduling and reporting must agree on missing metrics and threshold violations.
pub(crate) fn evaluate(
    step: &Step,
    result: &mut Outcome,
    final_steps: &HashSet<String>,
) -> Vec<String> {
    if (result.status == Status::Completed || result.command.is_some())
        && step.expected_command.is_some()
        && step.expected_command != result.command
    {
        let duration = result.duration_ms;
        let batch = result.allure_batch.take();
        let reason = result.reason.take().unwrap_or_default();
        *result = Outcome::missing(
            &result.run_id,
            &step.id,
            "Ответ не соответствует ожидаемой команде",
        );
        result.duration_ms = duration;
        if !reason.is_empty() {
            result.reason = Some(format!(
                "Ответ не соответствует ожидаемой команде. {reason}"
            ));
        }
        if batch.is_some() {
            result.allure_batch = Some(Registration::Incomplete);
        }
    }
    if result.test_failed {
        result.metrics.insert("test_failure".into(), 1);
    }
    if let Some(items) = &result.findings {
        let count = items.iter().filter(|f| f.excluded.is_none()).count() as u64;
        result.metrics.insert("findings".into(), count);
    }
    if result.status == Status::Completed
        && step.limits.keys().any(|k| !result.metrics.contains_key(k))
    {
        result.status = Status::Unfinished;
        result.reason = Some("Нет метрики для сравнения с порогом".into());
    }
    if final_steps.contains(&step.id)
        && result.status == Status::Completed
        && !result.metrics.contains_key("findings")
    {
        result.status = Status::Unfinished;
        result.reason = Some("Нет итогового числа замечаний".into());
    }
    let mut violations = vec![];
    if result.status == Status::Completed {
        // Native failures cannot be waived by changing a user metric.
        if result.test_failed {
            violations.push("test_failure = 1 > 0".into());
        } else if !step.limits.contains_key("test_failure") {
            if let Some(n @ 1..) = result.metrics.get("test_failure").copied() {
                violations.push(format!("test_failure = {n} > 0"));
            }
        }
        for (metric, limit) in &step.limits {
            if metric == "test_failure" && result.test_failed {
                continue;
            }
            let actual = result.metrics[metric];
            if actual > *limit {
                violations.push(format!("{metric} = {actual} > {limit}"))
            }
        }
    }
    violations
}

pub(crate) fn collect(plan: Plan) -> Result<Report, &'static str> {
    let ids: HashSet<_> = plan.steps.iter().map(|s| s.id.clone()).collect();
    if ids.is_empty()
        || ids.len() != plan.steps.len()
        || !identifier(&plan.run_id)
        || ids.iter().any(|id| !identifier(id))
    {
        return Err("expected a run and unique step IDs");
    }
    let mut results = HashMap::new();
    for mut r in plan.results {
        if r.status != Status::Blocked {
            r.dependency = None;
        }
        if r.run_id != plan.run_id || !ids.contains(&r.step_id) || results.contains_key(&r.step_id)
        {
            return Err("unknown, duplicate or foreign result");
        }
        if let Some(wait) = &r.external_epf_wait {
            // A step deadline can cancel the client wait while failing the step.
            if r.command.as_deref() != Some("launch")
                || !matches!(r.status, Status::Failed | Status::Cancelled)
                || wait
                    .diagnostic
                    .as_ref()
                    .is_some_and(|d| !wait.wait_status.allows(d.event))
            {
                return Err("inconsistent EPF wait failure");
            }
        }
        if r.status == Status::Blocked
            && !r
                .dependency
                .as_ref()
                .is_some_and(|d| ids.contains(d) && d != &r.step_id)
        {
            return Err("blocked step needs a known dependency");
        }
        if r.status != Status::Completed && r.reason.as_ref().is_none_or(|s| s.trim().is_empty()) {
            return Err("missing step reason");
        }
        results.insert(r.step_id.clone(), r);
    }
    let mut summary = Summary {
        run_id: plan.run_id,
        duration_ms: plan.duration_ms,
        decision: "pass".into(),
        statuses: BTreeMap::new(),
        tests: 0,
        findings: 0,
        unavailable: 0,
    };
    let mut steps = Vec::new();
    let mut analyzers: Vec<Analyzer> = vec![];
    let mut groups = HashMap::new();
    let final_steps = final_analyzers(&plan.steps);
    for (i, step) in plan.steps.into_iter().enumerate() {
        let mut result = results
            .remove(&step.id)
            .unwrap_or_else(|| Outcome::missing(&summary.run_id, &step.id, "Нет результата"));
        if step
            .limits
            .keys()
            .chain(result.metrics.keys())
            .any(|k| !identifier(k))
            || step
                .expected_command
                .as_ref()
                .is_some_and(|s| s.trim().is_empty())
            || step.name.trim().is_empty()
            || step.group.trim().is_empty()
            || step
                .analyzer
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || step.source_set.is_none())
            || step
                .source_set
                .as_ref()
                .is_some_and(|s| s.trim().is_empty())
        {
            return Err("expected name, group and analyzer source set");
        }
        let violations = evaluate(&step, &mut result, &final_steps);
        if let (Some(name), Some(set)) = (&step.analyzer, &step.source_set) {
            let idx = *groups
                .entry((name.clone(), set.clone()))
                .or_insert_with(|| {
                    analyzers.push(Analyzer {
                        name: name.clone(),
                        source_set: set.clone(),
                        group: step.group.clone(),
                        duration_ms: 0,
                        findings: None,
                        steps: vec![],
                    });
                    analyzers.len() - 1
                });
            let a = &mut analyzers[idx];
            if a.group != step.group {
                return Err("analyzer steps must share a group");
            }
            a.duration_ms = a
                .duration_ms
                .checked_add(result.duration_ms)
                .ok_or("duration overflow")?;
            a.steps.push(i);
        }
        let quality = if result.status != Status::Completed {
            summary.unavailable += 1;
            if step.required {
                summary.decision = "incomplete".into();
            }
            "unavailable"
        } else if !violations.is_empty() {
            if step.required && summary.decision == "pass" {
                summary.decision = "fail".into();
            }
            "fail"
        } else {
            "pass"
        };
        *summary
            .statuses
            .entry(result.status.label().into())
            .or_default() += 1;
        if let Some(tests) = result.metrics.get("tests") {
            summary.tests = summary
                .tests
                .checked_add(*tests)
                .ok_or("test count overflow")?;
        }
        steps.push(Row {
            step,
            result,
            quality,
            violations,
            visible_findings: Vec::new(),
        });
    }
    for a in &mut analyzers {
        if a.steps
            .iter()
            .all(|i| steps[*i].result.status == Status::Completed)
        {
            a.findings = steps[*a.steps.last().unwrap()]
                .result
                .metrics
                .get("findings")
                .copied();
        }
    }
    // Only the final, successful analyzer result contributes to the tree and the total.
    let active: HashSet<_> = analyzers
        .iter()
        .filter(|a| a.findings.is_some())
        .filter_map(|a| a.steps.last().copied())
        .collect();
    for (index, row) in steps.iter_mut().enumerate() {
        if row.result.status != Status::Completed
            || (row.step.analyzer.is_some() && !active.contains(&index))
        {
            continue;
        }
        if let Some(items) = &row.result.findings {
            row.visible_findings = items
                .iter()
                .enumerate()
                .filter_map(|(i, f)| f.excluded.is_none().then_some(i))
                .collect();
        }
        summary.findings = summary
            .findings
            .checked_add(row.result.metrics.get("findings").copied().unwrap_or(0))
            .ok_or("finding count overflow")?;
    }
    let modules = plan
        .modules
        .into_iter()
        .filter(|m| {
            Some(&m.revision) == plan.revision.as_ref()
                && !m.revision.is_empty()
                && m.object.to_lowercase().ends_with(".bsl")
        })
        .collect();
    Ok(Report {
        schema_version: 1,
        summary,
        profile: plan.profile,
        revision: plan.revision,
        started_at: plan.started_at,
        steps,
        modules,
        analyzers,
        allure: plan.allure.then(|| "../allure/index.html".into()),
    })
}
