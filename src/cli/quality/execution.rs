//! A plan uses the same step declarations and report builder as saved results.
mod epf;
mod tools;
mod workspace;

use super::{
    import,
    model::{self, Outcome, Plan, Status, Step},
    Summary,
};
use crate::use_cases::interruption::{SafePoint, SafePointCancel};

use crate::{
    cli::signal::CliSignalGuard,
    command_envelope::Envelope,
    output::presenter::Presenter,
    platform::quality_check::{execute, Exit},
    support::path::normalize_windows_verbatim_path,
    use_cases::{
        context::{CommandName, ExecutionContext, InterruptionSafetyClass},
        result::{UseCaseError, UseCaseErrorKind},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use workspace::{Snapshot, Workspace};

fn interruption_pending(context: &ExecutionContext) -> bool {
    SafePointCancel::noticed(context, SafePoint::Command).is_some()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    profile: String,
    revision: Option<String>,
    sources: Option<PathBuf>,
    #[serde(default)]
    tools: BTreeMap<String, tools::Tool>,
    steps: Vec<Step>,
    actions: BTreeMap<String, Action>,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum When {
    #[default]
    Success,
    Always,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    tool: String,
    args: Vec<String>,
    timeout_ms: u64,
    sarif: Option<PathBuf>,
    allure_dir: Option<String>,
    epf_result: Option<epf::EpfResult>,
    #[serde(default)]
    needs: Vec<String>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    when: When,
    #[serde(default = "zero")]
    success: Vec<i32>,
    #[serde(default)]
    findings: Vec<i32>,
}

fn zero() -> Vec<i32> {
    vec![0]
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Response {
    levels: Vec<Vec<String>>,
    report: Option<PathBuf>,
    summary: Option<Summary>,
}

fn invalid(message: &str) -> UseCaseError {
    UseCaseError::new(
        UseCaseErrorKind::Validation,
        format!("quality run: {message}"),
    )
}

impl Input {
    fn levels(&self) -> Result<Vec<Vec<String>>, UseCaseError> {
        if self.steps.is_empty()
            || self.profile.trim().is_empty()
            || self.steps.len() != self.actions.len()
        {
            return Err(invalid("expected a profile and one action per step"));
        }
        let mut pending = BTreeMap::new();
        let mut next = BTreeMap::<&str, Vec<&str>>::new();
        for step in &self.steps {
            let id = step.id.as_str();
            let a = self
                .actions
                .get(id)
                .ok_or_else(|| invalid("missing action"))?;
            if pending.insert(id, a.needs.len()).is_some()
                || id.starts_with("tool.")
                || a.timeout_ms == 0
                || a.success.is_empty()
                || a.success.iter().chain(&a.findings).any(|code| *code < 0)
                || a.findings.iter().any(|c| a.success.contains(c))
                || (a.tool == "runner" && (a.success != [0] || !a.findings.is_empty()))
            {
                return Err(invalid(
                    "duplicate or reserved step ID, invalid timeout or exit codes",
                ));
            }
            let launches_epf = if a.tool == "runner" {
                use crate::cli::args::{Cli, Command, QualityCommand};
                use clap::Parser;
                let child = Cli::try_parse_from(
                    std::iter::once("v8-runner").chain(a.args.iter().map(String::as_str)),
                )
                .map_err(|_| invalid(&format!("invalid runner arguments for {id}")))?;
                if child.json_message
                    || child.dry_run
                    || child.events.is_some()
                    || matches!(child.command, Command::Quality(QualityCommand::Run { .. }))
                {
                    return Err(invalid(
                        "expected a single runner command without output flags or preview",
                    ));
                }
                match child.command {
                    Command::Launch(args) => {
                        if !args.launch.wait_for_exit {
                            return Err(invalid("launch requires --wait-for-exit in a plan"));
                        }
                        args.launch.common.execute.is_some()
                    }
                    _ => false,
                }
            } else {
                false
            };
            if launches_epf != a.epf_result.is_some() {
                return Err(invalid(&format!(
                    "{id}: epf_result is required only for runner launch --execute"
                )));
            }
            if let Some(result) = &a.epf_result {
                result.validate().map_err(invalid)?;
            }
            if let Some(path) = &a.sarif {
                if path.as_os_str().is_empty()
                    || path
                        .components()
                        .any(|part| !matches!(part, std::path::Component::Normal(_)))
                {
                    return Err(invalid("expected SARIF relative to the run directory"));
                }
            }
            if a.allure_dir
                .as_ref()
                .is_some_and(|d| !super::package::safe_name(d))
            {
                return Err(invalid("expected a single Allure directory name"));
            }
            for dep in &a.needs {
                if !self.actions.contains_key(dep) {
                    return Err(invalid(&format!("unknown dependency {dep} for {id}")));
                }
                next.entry(dep).or_default().push(id);
            }
            for arg in &a.args {
                if arg.contains("{sources}") && self.sources.is_none() {
                    return Err(invalid("missing sources"));
                }
                if let Some(name) = arg.strip_prefix("{tool:").and_then(|s| s.strip_suffix('}')) {
                    if !a.requires.iter().any(|n| n == name) {
                        return Err(invalid("tool argument must be declared in requires"));
                    }
                }
            }
        }
        let mut ready: Vec<_> = self
            .steps
            .iter()
            .map(|s| s.id.as_str())
            .filter(|id| pending[id] == 0)
            .collect();
        let mut levels = vec![];
        let mut visited = 0;
        while !ready.is_empty() {
            let row = std::mem::take(&mut ready);
            visited += row.len();
            for id in &row {
                for child in next.get(id).into_iter().flatten() {
                    let count = pending.get_mut(child).expect("known child");
                    *count -= 1;
                    if *count == 0 {
                        ready.push(*child)
                    }
                }
            }
            levels.push(row.into_iter().map(str::to_owned).collect());
        }
        if visited != self.steps.len() {
            return Err(invalid("dependency cycle"));
        }
        Ok(levels)
    }

    fn manifest(&self, names: &BTreeSet<&str>) -> Plan {
        let mut steps: Vec<_> = names
            .iter()
            .map(|name| Step {
                id: format!("tool.{name}"),
                name: name.to_string(),
                group: "Инструменты".into(),
                required: false,
                analyzer: None,
                source_set: None,
                limits: BTreeMap::new(),
            })
            .collect();
        steps.extend(self.steps.iter().cloned());
        for step in steps.iter_mut().skip(names.len()) {
            if !self.actions[&step.id].findings.is_empty() || self.actions[&step.id].sarif.is_some()
            {
                step.limits.entry("findings".into()).or_insert(0);
            }
        }
        Plan {
            run_id: uuid::Uuid::new_v4().to_string(),
            profile: self.profile.clone(),
            revision: self.revision.clone(),
            started_at: chrono::Utc::now().fixed_offset(),
            duration_ms: 0,
            steps,
            results: vec![],
            modules: vec![],
            allure: false,
        }
    }
}

pub(super) fn run(
    root: &Path,
    path: &Path,
    out: &Path,
    presenter: &Presenter,
    dry: bool,
) -> Result<i32, UseCaseError> {
    let root = std::path::absolute(root).map_err(|_| invalid("invalid working directory"))?;
    let raw = fs::read(root.join(path)).map_err(|_| invalid("cannot read plan"))?;
    let input: Input = serde_json::from_slice(&raw)
        .map_err(|e| invalid(&format!("invalid plan at {}:{}", e.line(), e.column())))?;
    let levels = input.levels()?;
    let names: BTreeSet<_> = input
        .actions
        .values()
        .flat_map(tools::dependencies)
        .collect();
    model::collect(input.manifest(&names)).map_err(invalid)?;
    let mut response = Response {
        levels,
        report: None,
        summary: None,
    };
    let mut code = 0;
    let mut duration = 0;
    if !dry {
        let start = Instant::now();
        let cancel = CancellationToken::new();
        let _signals = CliSignalGuard::install(cancel.clone());
        let mut plan = input.manifest(&names);
        let workspace = Workspace::claim(&root.join(out), &plan.run_id).map_err(|e| {
            UseCaseError::new(
                UseCaseErrorKind::Runtime,
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    "quality run: workspace busy".to_owned()
                } else {
                    format!("quality run: cannot claim workspace: {e}")
                },
            )
        })?;
        let ctx = Context::prepare(&root, &workspace.dir, &input, &mut plan, names, &cancel);
        ctx.schedule(&input, &response.levels, &mut plan);
        duration = start.elapsed().as_millis() as u64;
        plan.duration_ms = duration;
        let output = workspace.dir.join("report");
        let (summary, _) = super::build(plan, &output, 65536)?;
        code = match summary.decision.as_str() {
            "pass" => 0,
            "fail" => 1,
            _ => 4,
        };
        if !presenter.is_json() {
            presenter.print_bare(&format!(
                "Quality Gate {} · {}",
                summary.decision,
                output.display()
            ));
        }
        response.report = Some(output);
        response.summary = Some(summary);
    } else if !presenter.is_json() {
        for (i, row) in response.levels.iter().enumerate() {
            presenter.print_bare(&format!("{}  {}", i + 1, row.join(" | ")))
        }
    }
    if presenter.is_json() {
        let make = if code == 0 {
            Envelope::ok
        } else {
            Envelope::err
        };
        presenter.print_envelope(&make("quality run", duration, response));
    }
    Ok(code)
}

fn check_client_exit(data: &serde_json::Value) -> Result<(), String> {
    let wait = data
        .get("external_epf_wait")
        .filter(|v| !v.is_null())
        .unwrap_or(&data["client_wait"]);
    if wait["timed_out"] != false || wait["exit_code"] != 0 {
        return Err(format!(
            "launch did not complete successfully (exit {})",
            wait["exit_code"]
        ));
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn preparation_requires_a_successful_client_exit() {
    use serde_json::json;
    for kind in ["external_epf_wait", "client_wait"] {
        for code in [json!(7), json!(null), json!(0)] {
            let data = json!({(kind):{"exit_code":code,"timed_out":false}});
            assert_eq!(check_client_exit(&data).is_ok(), code == 0);
        }
        assert!(check_client_exit(&json!({(kind):{"exit_code":0,"timed_out":true}})).is_err());
    }
}

struct Context<'a> {
    root: &'a Path,
    dir: &'a Path,
    context: ExecutionContext,
    ready: BTreeMap<String, tools::Ready>,
    snapshot: Result<Option<Snapshot>, String>,
}

impl<'a> Context<'a> {
    fn prepare(
        root: &'a Path,
        dir: &'a Path,
        input: &Input,
        plan: &mut Plan,
        names: BTreeSet<&str>,
        cancel: &'a CancellationToken,
    ) -> Self {
        let context =
            ExecutionContext::cli(CommandName::QualityRun).with_cancellation(cancel.clone());

        let mut ready = BTreeMap::new();
        for name in names {
            let start = Instant::now();
            let mut result = Outcome::missing(&plan.run_id, &format!("tool.{name}"), "cancelled");
            if interruption_pending(&context) {
                result.status = Status::Cancelled
            } else {
                match tools::check(input, name, root, &context) {
                    Ok(tool) => {
                        ready.insert(name.to_owned(), tool);
                        result.status = Status::Completed;
                        result.reason = None;
                    }
                    Err(reason) => {
                        result.status = if interruption_pending(&context) {
                            Status::Cancelled
                        } else {
                            Status::Failed
                        };
                        result.reason = Some(reason);
                    }
                }
            }
            result.duration_ms = start.elapsed().as_millis() as u64;
            plan.results.push(result);
        }
        let snapshot = input
            .sources
            .as_ref()
            .map(|p| Snapshot::capture(&root.join(p), dir, &context))
            .transpose()
            .map_err(|e| format!("cannot capture snapshot: {e}"));
        Self {
            root,
            dir,
            context,
            ready,
            snapshot,
        }
    }

    fn schedule(&self, input: &Input, levels: &[Vec<String>], plan: &mut Plan) {
        let mut passed = BTreeSet::new();
        let final_steps = model::final_analyzers(&plan.steps);
        let steps: BTreeMap<_, _> = plan.steps.iter().map(|s| (&s.id, s)).collect();
        for (index, id) in levels.iter().flatten().enumerate() {
            let a = &input.actions[id];
            let start = Instant::now();
            let step = steps[id];
            let mut row = Outcome::missing(&plan.run_id, id, "cancelled");
            let blocked = tools::dependencies(a)
                .into_iter()
                .find(|n| !self.ready.contains_key(*n))
                .map(|n| format!("tool.{n}"))
                .or_else(|| {
                    a.needs
                        .iter()
                        .find(|n| a.when == When::Success && !passed.contains(*n))
                        .cloned()
                });
            if interruption_pending(&self.context) {
                row.status = Status::Cancelled
            } else if let Some(dep) = blocked {
                row.status = Status::Blocked;
                row.reason = Some(format!("dependency {dep} did not pass"));
                row.dependency = Some(dep);
            } else if let Err(reason) = self.perform(a, step, index, &mut row) {
                row.status = if interruption_pending(&self.context) {
                    Status::Cancelled
                } else {
                    Status::Failed
                };
                row.reason = Some(reason);
            }
            row.duration_ms = start.elapsed().as_millis() as u64;
            let violations = model::evaluate(step, &mut row, &final_steps);
            if row.status == Status::Completed && violations.is_empty() {
                passed.insert(id.clone());
            }
            plan.results.push(row);
        }
    }

    fn perform(
        &self,
        a: &Action,
        step: &Step,
        index: usize,
        row: &mut Outcome,
    ) -> Result<(), String> {
        let view = self.dir.join(format!("sources-{index}"));
        if a.args.iter().any(|v| v.contains("{sources}")) {
            self.snapshot
                .as_ref()
                .map_err(Clone::clone)?
                .as_ref()
                .ok_or("missing snapshot")?
                .materialize(&view, &self.context)
                .map_err(|_| "invalid snapshot")?;
        }
        for name in tools::dependencies(a) {
            if !self.ready[name].unchanged(&self.context) {
                return Err(format!("tool {name} changed after preflight"));
            }
        }
        let native = a.tool == "runner";
        let program = if native {
            normalize_windows_verbatim_path(
                &std::env::current_exe().map_err(|_| "runner unavailable")?,
            )
        } else {
            self.ready[&a.tool].path.clone()
        };
        let mut args: Vec<_> = a
            .args
            .iter()
            .map(|arg| {
                if let Some(name) = arg.strip_prefix("{tool:").and_then(|s| s.strip_suffix('}')) {
                    self.ready[name].path.display().to_string()
                } else {
                    arg.replace("{sources}", &view.to_string_lossy())
                        .replace("{run}", &self.dir.to_string_lossy())
                }
            })
            .collect();
        if native {
            args.push("--json-message".into())
        }
        let success: &[i32] = if native { &[0, 1, 2, 3, 4] } else { &a.success };
        if let Some(path) = &a.sarif {
            if self
                .dir
                .join(path)
                .try_exists()
                .map_err(|_| "cannot inspect SARIF")?
            {
                return Err("SARIF must be produced by this step".into());
            }
        }
        if let Some(result) = &a.epf_result {
            result.before_launch(self.dir)?;
        }
        if let Some(name) = &a.allure_dir {
            if !fs::symlink_metadata(self.dir.join(name))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return Err("Allure directory must be new".into());
            }
        }
        let result = execute(
            &program,
            args,
            self.root,
            &self.context.process_policy(
                InterruptionSafetyClass::GracefulThenKill,
                Some(Duration::from_millis(a.timeout_ms)),
            ),
            success,
            &a.findings,
        );
        if let Some(name) = &a.allure_dir {
            // Preserve a partial batch if available without hiding a failure or cancellation.
            let batch = super::package::capture(self.dir, name);
            row.allure_batch = match &result {
                Exit::Cancelled | Exit::Failure(_) => batch.ok(),
                _ => Some(batch.map_err(|_| "missing or invalid Allure results")?),
            };
        }
        match result {
            Exit::Cancelled => row.status = Status::Cancelled,
            Exit::Failure(message) => return Err(message),
            Exit::Success(text) if native => {
                let value = serde_json::from_str(&text).map_err(|_| "invalid runner response")?;
                import::envelope(&value, row).ok_or("invalid runner response")?;
                if row.status == Status::Completed && value["command"] == "launch" {
                    check_client_exit(&value["data"])?;
                }
            }
            Exit::Success(_) | Exit::Findings => {
                row.status = Status::Completed;
                row.reason = None;
                row.metrics.insert(
                    "findings".into(),
                    u64::from(matches!(result, Exit::Findings)),
                );
            }
        }
        if row.status == Status::Completed {
            if let Some(result) = &a.epf_result {
                result.verify(self.dir)?;
            }
            if let Some(path) = &a.sarif {
                let file = self.dir.join(path);
                let canonical = file.canonicalize().map_err(|_| "missing SARIF")?;
                if !canonical.starts_with(
                    self.dir
                        .canonicalize()
                        .map_err(|_| "cannot resolve workspace")?,
                ) {
                    return Err("SARIF outside run".into());
                }
                let bytes = fs::read(canonical).map_err(|_| "cannot read SARIF")?;
                let value = serde_json::from_slice(&bytes).map_err(|_| "invalid SARIF")?;
                row.findings =
                    Some(import::sarif(&value, step).ok_or("invalid SARIF or no matching run")?);
            }
        }
        Ok(())
    }
}
