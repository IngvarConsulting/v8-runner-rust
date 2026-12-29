//! One row per planned step. Analyzer totals are projections, never extra steps.
use super::Summary;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub run_id: String,
    pub revision: Option<String>,
    pub profile: String,
    pub started_at: chrono::DateTime<chrono::FixedOffset>,
    pub duration_ms: u64,
    pub steps: Vec<Step>,
    #[serde(default, serialize_with = "serialize_results")]
    pub results: Vec<Outcome>,
    #[serde(default)]
    pub modules: Vec<Module>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allure: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Module {
    pub revision: String,
    pub object: String,
    pub source_set: String,
    pub text: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    pub id: String,
    pub name: String,
    pub group: String,
    pub required: bool,
    pub analyzer: Option<String>,
    pub source_set: Option<String>,
    #[serde(default)]
    pub limits: BTreeMap<String, u64>,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Completed,
    Failed,
    Skipped,
    Blocked,
    Cancelled,
    Unfinished,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
            Self::Unfinished => "unfinished",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Finding {
    pub object: String,
    pub rule: String,
    pub message: String,
    pub severity: String,
    pub line: Option<u64>,
    pub column: Option<u64>,
    pub excluded: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    pub name: String,
    pub status: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outcome {
    #[serde(skip_serializing)]
    pub run_id: String,
    #[serde(skip_serializing)]
    pub step_id: String,
    pub status: Status,
    pub duration_ms: u64,
    pub reason: Option<String>,
    pub dependency: Option<String>,
    #[serde(default)]
    pub metrics: BTreeMap<String, u64>,
    pub findings: Option<Vec<Finding>>,
    #[serde(default)]
    pub cases: Vec<Case>,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(skip)]
    pub(crate) allure_batch: Option<super::Registration>,
}

impl Outcome {
    pub fn missing(run: &str, step: &str, reason: &str) -> Self {
        Self {
            run_id: run.into(),
            step_id: step.into(),
            status: Status::Unfinished,
            duration_ms: 0,
            reason: Some(reason.into()),
            dependency: None,
            metrics: BTreeMap::new(),
            findings: None,
            cases: vec![],
            attachments: vec![],
            allure_batch: None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Row {
    #[serde(flatten)]
    pub step: Step,
    #[serde(flatten)]
    pub result: Outcome,
    pub quality: &'static str,
    pub violations: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct Report {
    pub schema_version: u8,
    #[serde(flatten)]
    pub summary: Summary,
    pub profile: String,
    pub revision: Option<String>,
    pub started_at: chrono::DateTime<chrono::FixedOffset>,
    pub steps: Vec<Row>,
    pub modules: Vec<Module>,
    pub analyzers: Vec<Analyzer>,
    pub allure: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Analyzer {
    pub name: String,
    pub source_set: String,
    pub group: String,
    pub duration_ms: u64,
    pub findings: Option<u64>,
    pub steps: Vec<usize>,
}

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
    if result.metrics.get("test_failure") == Some(&1) {
        violations.push("test_failure = 1 > 0".into());
    }
    if result.status == Status::Completed {
        for (metric, limit) in &step.limits {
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
    for r in plan.results {
        if r.run_id != plan.run_id || !ids.contains(&r.step_id) || results.contains_key(&r.step_id)
        {
            return Err("unknown, duplicate or foreign result");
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
    summary.findings = steps
        .iter()
        .filter(|r| r.step.analyzer.is_none() && r.result.status == Status::Completed)
        .filter_map(|r| r.result.metrics.get("findings").copied())
        .chain(analyzers.iter().filter_map(|a| a.findings))
        .try_fold(0u64, u64::checked_add)
        .ok_or("finding count overflow")?;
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

// Report rows flatten the step and result. Saved results also carry their own binding.
fn serialize_results<S: serde::Serializer>(
    rows: &[Outcome],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Bound<'a> {
        run_id: &'a str,
        step_id: &'a str,
        #[serde(flatten)]
        result: &'a Outcome,
    }
    serializer.collect_seq(rows.iter().map(|r| Bound {
        run_id: &r.run_id,
        step_id: &r.step_id,
        result: r,
    }))
}
