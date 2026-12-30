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
    platform::quality_check::{execute, Exit},
    use_cases::{
        context::{ExecutionContext, InterruptionSafetyClass},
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
    pub(crate) levels: Vec<Vec<String>>,
    pub(crate) report: Option<PathBuf>,
    pub(crate) summary: Option<Summary>,
}

fn invalid(message: &str) -> UseCaseError {
    UseCaseError::new(
        UseCaseErrorKind::Validation,
        format!("quality run: {message}"),
    )
}

impl Input {
    fn levels(&self, runner: &Runner) -> Result<Vec<Vec<String>>, UseCaseError> {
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
                (runner.validate)(&a.args).map_err(|why| invalid(&format!("{id}: {why}")))?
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
                id: tools::id(name),
                name: name.to_string(),
                group: "Инструменты".into(),
                required: false,
                expected_command: None,
                analyzer: None,
                source_set: None,
                limits: BTreeMap::new(),
            })
            .collect();
        steps.extend(self.steps.iter().cloned());
        let final_steps = model::final_analyzers(&self.steps);
        for step in steps.iter_mut().skip(names.len()) {
            // Intermediate findings are input to the next step. Keep any explicit limits.
            if step.analyzer.is_some() && !final_steps.contains(&step.id) {
                continue;
            }
            let action = &self.actions[&step.id];
            if !action.findings.is_empty() || action.sarif.is_some() {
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

/// CLI-specific argument parsing and dispatch stay outside the plan scheduler.
pub(crate) struct Runner {
    pub config: Option<PathBuf>,
    pub validate: fn(&[String]) -> Result<bool, &'static str>,
    pub execute: fn(Vec<String>, &Path, CancellationToken) -> Result<serde_json::Value, String>,
}
pub(crate) fn run(
    root: &Path,
    path: &Path,
    out: &Path,
    runner: &Runner,
    context: ExecutionContext,
    publish: impl FnOnce(Plan, &Path) -> Result<Summary, UseCaseError>,
    dry: bool,
) -> Result<Response, UseCaseError> {
    let root = std::path::absolute(root).map_err(|_| invalid("invalid working directory"))?;
    let raw = fs::read(root.join(path)).map_err(|_| invalid("cannot read plan"))?;
    let input: Input = serde_json::from_slice(&raw)
        .map_err(|e| invalid(&format!("invalid plan at {}:{}", e.line(), e.column())))?;
    let levels = input.levels(runner)?;
    let names: BTreeSet<_> = input
        .actions
        .values()
        .flat_map(tools::dependencies)
        .collect();
    super::Saved::prepare(input.manifest(&names)).map_err(invalid)?;
    let mut response = Response {
        levels,
        report: None,
        summary: None,
    };
    if !dry {
        let start = Instant::now();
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
        let ctx = Context::prepare(
            &root,
            &workspace.dir,
            &input,
            &mut plan,
            names,
            context,
            runner,
        );
        ctx.schedule(&input, &response.levels, &mut plan);
        plan.duration_ms = start.elapsed().as_millis() as u64;
        let output = workspace.dir.join("report");
        response.summary = Some(publish(plan, &output)?);
        response.report = Some(output);
    }
    Ok(response)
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
                .as_i64()
                .map_or_else(|| "unknown".to_owned(), |v| v.to_string())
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

#[cfg(test)]
#[test]
fn epf_step_deadline_is_distinct_from_client_timeout_and_cancellation() {
    use crate::use_cases::context::CommandName;
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let runner = Runner {
        config: None,
        validate: |args| Ok(args[0] != "copy"),
        execute: |args, _, token| {
            let status = if args[0] == "deadline" {
                let start = Instant::now();
                while !token.is_cancelled() {
                    assert!(start.elapsed() < Duration::from_secs(5));
                    std::thread::sleep(Duration::from_millis(1));
                }
                "cancelled"
            } else {
                &args[0]
            };
            Ok(
                json!({"command":"launch","ok":false,"duration_ms":1,"warnings":[],"steps":[],
                "error":{"code":"runtime"},"data":{"external_epf_wait":{"wait_status":status}}}),
            )
        },
    };
    let ctx = Context {
        runner: &runner,
        root: tmp.path(),
        dir: tmp.path(),
        context: ExecutionContext::cli(CommandName::QualityRun),
        ready: BTreeMap::new(),
        snapshot: Ok(None),
    };
    for (mode, status, reason) in [
        ("deadline", Status::Failed, "runner step timed out"),
        (
            "timed_out",
            Status::Failed,
            "Истекло время ожидания клиента 1С",
        ),
        (
            "cancelled",
            Status::Cancelled,
            "Ожидание клиента 1С отменено",
        ),
        (
            "rejected",
            Status::Failed,
            "Платформа отказала в открытии внешней обработки",
        ),
    ] {
        let input: Input = serde_json::from_value(json!({
            "profile":"test","steps":[
                {"id":"prep","group":"CI","name":"prep","required":true},
                {"id":"copy","group":"CI","name":"copy","required":true}],
            "actions":{"prep":{"tool":"runner","args":[mode],
                "timeout_ms":if mode == "deadline" { 10 } else { 15000 },
                "epf_result":{"file":"absent.txt","success":"OK"}},
                "copy":{"tool":"runner","needs":["prep"],"args":["copy"],"timeout_ms":1000}}
        }))
        .unwrap();
        let mut plan = input.manifest(&BTreeSet::new());
        ctx.schedule(&input, &input.levels(&runner).unwrap(), &mut plan);
        assert_eq!(plan.results[0].status, status);
        assert_eq!(plan.results[0].reason.as_deref(), Some(reason));
        assert_eq!(plan.results[1].status, Status::Blocked);
    }
}

struct Context<'a> {
    runner: &'a Runner,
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
        context: ExecutionContext,
        runner: &'a Runner,
    ) -> Self {
        let mut ready = BTreeMap::new();
        for name in names {
            let start = Instant::now();
            let mut result = Outcome::missing(&plan.run_id, &tools::id(name), "cancelled");
            if interruption_pending(&context) {
                result.status = Status::Cancelled
            } else {
                match tools::check(input, name, root, runner.config.as_deref(), &context) {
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
            .filter(|_| {
                input.actions.values().any(|a| {
                    a.args.iter().any(|arg| arg.contains("{sources}"))
                        && tools::dependencies(a)
                            .iter()
                            .all(|name| ready.contains_key(*name))
                })
            })
            .map(|p| Snapshot::capture(&root.join(p), dir, &context))
            .transpose()
            .map_err(|e| format!("cannot capture snapshot: {e}"));
        Self {
            runner,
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
                .map(tools::id)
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

    fn run_native(
        &self,
        args: Vec<String>,
        timeout: Duration,
        row: &mut Outcome,
    ) -> Result<(), String> {
        // A deadline asks the command to stop at its own safe point. Always join it.
        let token = self.context.cancellation().child_token();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let (value, expired) = std::thread::scope(|scope| {
            let timer_token = token.clone();
            let timer = scope.spawn(move || {
                if matches!(
                    rx.recv_timeout(timeout),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    timer_token.cancel();
                    true
                } else {
                    false
                }
            });
            let result = (self.runner.execute)(args, self.root, token.clone());
            drop(tx);
            (result, timer.join().expect("step timer"))
        });
        let value = value?;
        import::envelope(&value, row).ok_or("invalid runner response")?;
        let deferred = value["data"]["execution"]["interruptions"]
            .as_array()
            .is_some_and(|items| items.iter().any(|i| i["deferred"] == true));
        if deferred {
            let reason = row.reason.take().unwrap_or_default();
            row.reason = Some(format!(
                "Отмена отложена до завершения критической операции. {reason}"
            ));
        } else if expired {
            return Err("runner step timed out".into());
        } else if interruption_pending(&self.context) && row.external_epf_wait.is_none() {
            return Err("cancelled".into());
        }
        if row.status == Status::Completed && value["command"] == "launch" {
            check_client_exit(&value["data"])?;
        }
        Ok(())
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
        let args: Vec<_> = a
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
        if let Some(path) = &a.sarif {
            let unused = |p: PathBuf| {
                fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            };
            if !unused(self.dir.join(path))
                || (path.file_name().is_some_and(|s| s == "filtered.sarif")
                    && !unused(self.dir.join(path).with_file_name("summary.json")))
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
        let timeout = Duration::from_millis(a.timeout_ms);
        let result = if native {
            self.run_native(args, timeout, row)
        } else {
            let exit = execute(
                &self.ready[&a.tool].path,
                args,
                self.root,
                &self
                    .context
                    .process_policy(InterruptionSafetyClass::GracefulThenKill, Some(timeout)),
                &a.success,
                &a.findings,
            );
            match exit {
                Exit::Cancelled => Err("cancelled".into()),
                Exit::Failure(message) => Err(message),
                Exit::Success(_) | Exit::Findings => {
                    row.status = Status::Completed;
                    row.reason = None;
                    row.metrics
                        .insert("findings".into(), u64::from(matches!(exit, Exit::Findings)));
                    Ok(())
                }
            }
        };
        if let Some(name) = &a.allure_dir {
            row.allure_batch = Some(super::package::capture(self.dir, name));
        }
        result?;
        if row.status == Status::Completed {
            if let Some(result) = &a.epf_result {
                result
                    .verify(self.dir)
                    .map_err(|why| format!("Обработка не подтвердила выполнение ({why})"))?;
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
                if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
                    return Err("expected regular SARIF".into());
                }
                let bytes = fs::read(canonical).map_err(|_| "cannot read SARIF")?;
                import::load_sarif(&file, &bytes, step, row)?;
            }
        }
        Ok(())
    }
}
