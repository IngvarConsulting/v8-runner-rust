use crate::use_cases::provider_selection::stamp_session;
use std::time::Instant;

use crate::config::model::{AppConfig, SourceSetPurpose};
use crate::domain::extensions::{ExtensionsResult, ExtensionsStep};
use crate::domain::progress::ProgressPhase;
use crate::platform::ibcmd::{IbcmdDsl, IbcmdError};
use crate::platform::locator::UtilityType;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;
use crate::use_cases::extension_agent::ExtensionAgent;
use crate::use_cases::extension_identity::platform_extension_name;
use crate::use_cases::extension_inventory::{
    designer_refusal, select_executor, Executor, ExtensionAction,
};
use crate::use_cases::ibcmd_diagnostics::format_ibcmd_failure_details;
use crate::use_cases::interruption::{
    self, append_warnings, collecting_deferrals, prefix_warnings,
};
use crate::use_cases::progress::log_live_stage;
use crate::use_cases::request::ConfigureExtensionsRequest;
use crate::use_cases::result::{stamp_dispatch, UseCaseFailure, UseCaseResult};
use tracing::{debug, info};

const DISABLE_SAFETY_ACTION: &str = "disable_safety";
/// Чем предупреждение об отложенной отмене называет запись свойств — одно слово для обоих
/// исполнителей; `DISABLE_SAFETY_ACTION` — имя шага в ответе.
const SAFETY_UPDATE_LABEL: &str = "extension properties update";
const EXTENSIONS_SUCCESS_LABEL: &str = "Extension properties updated successfully";
const EXTENSIONS_FAILURE_LABEL: &str = "Extension property update failed";

/// Единственный выход сценария: `provider_dispatched` ответа ставит отметка работы команды.
pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &ConfigureExtensionsRequest,
) -> UseCaseResult<ExtensionsResult> {
    stamp_dispatch(
        stamp_session(run_configure(context, config, args), context),
        context.work(),
    )
}

fn run_configure(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &ConfigureExtensionsRequest,
) -> UseCaseResult<ExtensionsResult> {
    debug!(
        command = context.command().as_str(),
        transport = ?context.transport(),
        "executing configure extensions use case"
    );
    let started = Instant::now();
    let targets = match resolve_targets(config, args) {
        Ok(targets) => targets,
        Err(error) => {
            return Err(UseCaseFailure::without_payload(error));
        }
    };

    let mut utilities = PlatformUtilities::from_config(config);
    let selected = match select_executor(
        config,
        &mut utilities,
        ExtensionAction::RequiresAgentOrIbcmd("property changes"),
    ) {
        Ok(selected) => selected,
        Err((error, receipt)) => {
            let mut result = ExtensionsResult {
                provider: None,
                ok: false,
                provider_dispatched: false,
                steps: Vec::new(),
                duration_ms: started.elapsed().as_millis() as u64,
            };
            result.provider = Some(receipt);
            return Err(UseCaseFailure::with_payload(error, result));
        }
    };
    let receipt = selected.receipt;
    let executor = Executor::of(selected.provider, selected.location, config)
        .map_err(UseCaseFailure::without_payload)?;
    // Превью называет цели и исполнителя и ничего не трогает: установленное состояние
    // расширения не опрашивается, потому что опрос — это уже запуск платформы.
    if args.dry_run {
        let target_name = executor.target_label(config);
        let executor_label = executor.label();
        return Ok(ExtensionsResult {
            provider: Some(receipt),
            provider_dispatched: false,
            ok: true,
            steps: targets
                .into_iter()
                .map(|target| ExtensionsStep {
                    message: Some(format!(
                        "would disable safe mode and unsafe action protection for '{target}' in {target_name} via {executor_label}; installed state is not probed"
                    )),
                    target,
                    action: DISABLE_SAFETY_ACTION.to_owned(),
                    ok: true,
                    duration_ms: 0,
                })
                .collect(),
            duration_ms: started.elapsed().as_millis() as u64,
        });
    }

    let mut setter = match executor {
        Executor::Designer { .. } => {
            return Err(UseCaseFailure::without_payload(designer_refusal(
                "property changes",
            )));
        }
        Executor::Agent { v8 } => match ExtensionAgent::open(context, config, v8.as_deref()) {
            Ok(agent) => SafetySetter::Agent(Box::new(agent)),
            Err(error) => return Err(UseCaseFailure::without_payload(error)),
        },
        Executor::Ibcmd { binary, .. } => match build_ibcmd_dsl(
            context,
            config,
            &binary,
            utilities.runner_for(UtilityType::Ibcmd),
            InterruptionSafetyClass::CriticalNonAbortable,
        ) {
            Ok(dsl) => SafetySetter::Ibcmd(Box::new(dsl)),
            Err(error) => return Err(UseCaseFailure::without_payload(error)),
        },
    };

    let outcome = disable_safety_for(context, &mut setter, targets, started);
    setter.close(context);
    outcome.map(|steps| ExtensionsResult {
        provider: Some(receipt),
        provider_dispatched: false,
        ok: true,
        duration_ms: started.elapsed().as_millis() as u64,
        steps,
    })
}

/// Исполнитель одного и того же действия: `ibcmd` — процессом на цель, агент — одной
/// сессией на команду.
// Обе ветки тяжёлые — сессия агента и DSL ibcmd, — и без упаковки размер большей
// платил бы каждый экземпляр независимо от того, какой исполнитель выбран.
enum SafetySetter<'a> {
    Ibcmd(Box<IbcmdDsl<'a>>),
    Agent(Box<ExtensionAgent>),
}

impl SafetySetter<'_> {
    /// Итог шага: удача с сообщением, отказ платформы с уликой или ошибка раннера.
    fn disable(&mut self, target: &str) -> Result<String, StepFailure> {
        match self {
            Self::Ibcmd(dsl) => {
                let (result, warnings) = collecting_deferrals(|deferrals| {
                    let result = dsl
                        .infobase_extension_update_properties(target, false, Some(false))
                        .map_err(|error| map_extension_update_error(target, error))?;
                    deferrals.note_result(SAFETY_UPDATE_LABEL, &result);
                    Ok(result)
                })
                .map_err(StepFailure::Error)?;
                match result.process.outcome() {
                    Ok(()) => Ok(append_warnings(SAFETY_DISABLED.to_owned(), &warnings)),
                    // Отказ несёт текст шага, а не ошибку: отмену, отложенную до конца
                    // записи, он называет первой.
                    Err(code) => Err(StepFailure::Platform(prefix_warnings(
                        &warnings,
                        format_ibcmd_failure_details(
                            "extension update",
                            "extension",
                            target,
                            code.get(),
                            &result.process.stdout,
                            &result.process.stderr,
                            None,
                            None,
                        ),
                    ))),
                }
            }
            Self::Agent(agent) => collecting_deferrals(|deferrals| {
                agent.disable_safety(SAFETY_UPDATE_LABEL, target, deferrals)
            })
            .map(|((), warnings)| append_warnings(SAFETY_DISABLED.to_owned(), &warnings))
            .map_err(StepFailure::Error),
        }
    }

    fn close(self, context: &ExecutionContext) {
        if let Self::Agent(agent) = self {
            agent.close(context);
        }
    }
}

enum StepFailure {
    Platform(String),
    Error(AppError),
}

fn disable_safety_for(
    context: &ExecutionContext,
    setter: &mut SafetySetter<'_>,
    targets: Vec<String>,
    started: Instant,
) -> Result<Vec<ExtensionsStep>, UseCaseFailure<ExtensionsResult>> {
    let mut steps = Vec::new();
    for target in targets {
        if let Some(error) =
            interruption::interruption_before_safe_point(context, "extension update")
        {
            let payload = ExtensionsResult {
                provider: None,
                provider_dispatched: false,
                ok: false,
                steps,
                duration_ms: started.elapsed().as_millis() as u64,
            };
            return Err(UseCaseFailure::with_payload(error, payload));
        }
        let step_started = Instant::now();
        debug!(
            target = target.as_str(),
            "configuring extension safety flags"
        );
        log_extension_progress(
            &target,
            DISABLE_SAFETY_ACTION,
            "running",
            "updating extension properties",
        );
        match setter.disable(&target) {
            Ok(message) => {
                let step = ExtensionsStep {
                    target,
                    action: DISABLE_SAFETY_ACTION.to_owned(),
                    ok: true,
                    message: Some(message),
                    duration_ms: step_started.elapsed().as_millis() as u64,
                };
                log_extension_step(&step);
                steps.push(step);
            }
            Err(StepFailure::Platform(message)) => {
                let step = ExtensionsStep {
                    target: target.clone(),
                    action: DISABLE_SAFETY_ACTION.to_owned(),
                    ok: false,
                    message: Some(message.clone()),
                    duration_ms: step_started.elapsed().as_millis() as u64,
                };
                log_extension_step(&step);
                steps.push(step);
                log_extensions_summary(false);
                let payload = ExtensionsResult {
                    provider: None,
                    provider_dispatched: false,
                    ok: false,
                    steps,
                    duration_ms: started.elapsed().as_millis() as u64,
                };
                return Err(UseCaseFailure::with_payload(
                    AppError::Platform(message),
                    payload,
                ));
            }
            Err(StepFailure::Error(app_error)) => {
                let message = app_error.to_string();
                let step = ExtensionsStep {
                    target: target.clone(),
                    action: DISABLE_SAFETY_ACTION.to_owned(),
                    ok: false,
                    message: Some(message.clone()),
                    duration_ms: step_started.elapsed().as_millis() as u64,
                };
                log_extension_step(&step);
                steps.push(step);
                log_extensions_summary(false);
                let payload = ExtensionsResult {
                    provider: None,
                    provider_dispatched: false,
                    ok: false,
                    steps,
                    duration_ms: started.elapsed().as_millis() as u64,
                };
                return Err(UseCaseFailure::with_payload(app_error, payload));
            }
        }
    }

    log_extensions_summary(true);
    Ok(steps)
}

fn log_extension_step(step: &ExtensionsStep) {
    log_extension_progress(
        &step.target,
        &step.action,
        if step.ok { "succeeded" } else { "failed" },
        step.message.as_deref().unwrap_or("ok"),
    );
}

fn log_extension_progress(target: &str, action: &str, status: &str, detail: &str) {
    let label = format!("{target}: {action}");
    if status == "running" {
        log_live_stage(ProgressPhase::Extensions, None, &label, detail);
        return;
    }

    info!(
        timeline_status = status,
        timeline_label = label.as_str(),
        timeline_detail = detail
    );
}

fn log_extensions_summary(ok: bool) {
    info!(
        timeline_status = if ok { "succeeded" } else { "failed" },
        timeline_label = if ok {
            EXTENSIONS_SUCCESS_LABEL
        } else {
            EXTENSIONS_FAILURE_LABEL
        },
    );
}

const SAFETY_DISABLED: &str = "безопасный режим и защита от опасных действий отключены";

fn map_extension_update_error(target: &str, error: IbcmdError) -> AppError {
    AppError::from(error).with_context(format!(
        "ibcmd extension update failed for extension '{target}'"
    ))
}

/// Resolves and validates the entire selection before lock/cleanup or platform dispatch.
/// The execution boundary repeats this pure check for non-CLI callers.
pub(crate) fn resolve_targets(
    config: &AppConfig,
    args: &ConfigureExtensionsRequest,
) -> Result<Vec<String>, AppError> {
    let available = config
        .source_sets
        .iter()
        .filter(|source_set| source_set.purpose == SourceSetPurpose::Extension)
        .map(|source_set| {
            (
                source_set.name.as_str(),
                platform_extension_name(source_set).to_owned(),
            )
        })
        .collect::<Vec<_>>();

    if args.names.is_empty() && args.installed_names.is_empty() {
        return Ok(available.into_iter().map(|(_, name)| name).collect());
    }

    let mut targets = Vec::new();
    for requested in &args.names {
        let Some((_, resolved)) = available
            .iter()
            .find(|(name, _)| *name == requested.as_str())
        else {
            // Селекторы принимают одну и ту же строку, и перепутать их легко: отказ
            // называет селектор установленного расширения.
            return Err(AppError::Validation(format!(
                "unknown extension source-set '{requested}'; an extension installed in the infobase is selected with --installed-name"
            )));
        };
        if !targets.contains(resolved) {
            targets.push(resolved.clone());
        }
    }
    for name in &args.installed_names {
        if name.trim().is_empty() || name.chars().any(char::is_control) || name.starts_with('-') {
            return Err(AppError::Validation(
                "installed extension name must be nonblank, contain no control characters, and not start with '-'".to_owned(),
            ));
        }
        if !targets.contains(name) {
            targets.push(name.clone());
        }
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::{execute, map_extension_update_error, resolve_targets};
    use crate::config::model::{
        AppConfig, PlatformToolConfig, SourceFormat, SourceSetConfig, SourceSetPurpose,
        TestsConfig, ToolsConfig,
    };
    use crate::platform::ibcmd::IbcmdError;
    #[cfg(unix)]
    use crate::platform::process::HeldCommand;
    use crate::platform::process::ProcessError;
    use crate::support::error::AppError;
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use crate::use_cases::request::ConfigureExtensionsRequest;
    use crate::use_cases::result::UseCaseErrorKind;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create dirs");
        }
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(path);
    }

    fn sample_config(base: &Path, work: &Path, ibcmd_path: &Path) -> AppConfig {
        AppConfig {
            local_path: base.join(".local"),
            base_path: base.to_path_buf(),
            work_path: work.to_path_buf(),
            format: SourceFormat::Edt,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "configuration".to_owned(),
                    purpose: SourceSetPurpose::Configuration,
                    path: PathBuf::from("configuration"),
                },
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "client_mcp".to_owned(),
                    purpose: SourceSetPurpose::Extension,
                    path: PathBuf::from("exts/client-mcp"),
                },
            ],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: Some(ibcmd_path.to_path_buf()),
                    strict: false,
                    version: None,
                },
                ..ToolsConfig::default()
            },
            mcp: Default::default(),
            tests: TestsConfig::default(),
        }
    }

    #[test]
    fn resolve_targets_uses_source_set_name_for_edt_extension_identity() {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("exts").join("client-mcp")).expect("ext dir");
        fs::write(
            dir.path().join("exts").join("client-mcp").join(".project"),
            "<projectDescription><name>client-mcp-project</name></projectDescription>",
        )
        .expect("project file");
        let config = sample_config(dir.path(), dir.path(), Path::new("/tmp/ibcmd"));

        let targets =
            resolve_targets(&config, &ConfigureExtensionsRequest::default()).expect("targets");

        assert_eq!(targets, vec!["client_mcp"]);
    }

    #[test]
    fn installed_targets_do_not_require_source_sets_or_normalize_names() {
        let dir = tempdir().expect("tempdir");
        let mut config = sample_config(dir.path(), dir.path(), Path::new("/tmp/ibcmd"));
        config.source_sets.clear();
        let names = vec![
            "YAXUNIT".to_owned(),
            " Проба ".to_owned(),
            "yaxunit".to_owned(),
        ];
        let request = ConfigureExtensionsRequest {
            installed_names: names.clone(),
            ..Default::default()
        };
        assert_eq!(resolve_targets(&config, &request).expect("targets"), names);
    }

    #[test]
    fn explicit_selection_is_ordered_union_without_implicit_all() {
        let dir = tempdir().expect("tempdir");
        let config = sample_config(dir.path(), dir.path(), Path::new("/tmp/ibcmd"));
        let mut request = ConfigureExtensionsRequest {
            installed_names: vec!["YAXUNIT".to_owned()],
            ..Default::default()
        };
        assert_eq!(
            resolve_targets(&config, &request).expect("direct"),
            ["YAXUNIT"]
        );
        request.names = vec!["client_mcp".to_owned(), "client_mcp".to_owned()];
        request
            .installed_names
            .extend(["client_mcp".to_owned(), "YAXUNIT".to_owned()]);
        assert_eq!(
            resolve_targets(&config, &request).expect("mixed"),
            ["client_mcp", "YAXUNIT"]
        );
    }

    #[test]
    fn invalid_direct_names_and_unknown_source_sets_fail_validation() {
        let dir = tempdir().expect("tempdir");
        let config = sample_config(dir.path(), dir.path(), Path::new("/tmp/ibcmd"));
        for name in ["", "  ", "\t", "YAX\nUNIT", "YAX\0UNIT", "--all"] {
            let request = ConfigureExtensionsRequest {
                installed_names: vec!["YAXUNIT".to_owned(), name.to_owned()],
                ..Default::default()
            };
            assert!(matches!(
                resolve_targets(&config, &request),
                Err(AppError::Validation(_))
            ));
        }
        for name in ["YAXUNIT", "configuration"] {
            let request = ConfigureExtensionsRequest {
                names: vec![name.to_owned()],
                installed_names: vec![name.to_owned()],
                ..Default::default()
            };
            let error = resolve_targets(&config, &request).expect_err("unknown source-set");
            assert!(error.to_string().contains("unknown extension source-set"));
        }
    }

    #[test]
    fn extension_update_spawn_failure_preserves_typed_process_context() {
        let error = map_extension_update_error(
            "client_mcp",
            IbcmdError::Spawn(ProcessError::SpawnFailed {
                cmd: "ibcmd extension update".to_owned(),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing ibcmd"),
            }),
        );

        assert!(error
            .to_string()
            .contains("ibcmd extension update failed for extension 'client_mcp'"));
        assert!(matches!(
            error,
            AppError::PlatformProcessContext {
                source: ProcessError::SpawnFailed { .. },
                ..
            }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn execute_updates_extension_properties_via_ibcmd() {
        let dir = tempdir().expect("tempdir");
        let calls = dir.path().join("ibcmd.calls.log");
        let ibcmd = dir.path().join("ibcmd");
        fs::create_dir_all(dir.path().join("exts").join("client-mcp")).expect("ext dir");
        fs::write(
            dir.path().join("exts").join("client-mcp").join(".project"),
            "<projectDescription><name>client_mcp</name></projectDescription>",
        )
        .expect("project file");
        write_script(
            &ibcmd,
            &format!("printf '%s\\n' \"$*\" >> '{}'\nexit 0", calls.display()),
        );
        let config = sample_config(dir.path(), dir.path(), &ibcmd);

        let result = execute(
            &ExecutionContext::cli(CommandName::Extensions),
            &config,
            &ConfigureExtensionsRequest::default(),
        )
        .expect("execute");

        assert!(result.ok);
        let calls_text = fs::read_to_string(calls).expect("calls");
        assert!(calls_text.contains("extension update"));
        assert!(calls_text.contains("--name client_mcp"));
        assert!(calls_text.contains("--safe-mode no"));
        assert!(calls_text.contains("--unsafe-action-protection no"));
    }

    #[cfg(unix)]
    #[test]
    /// У кластера `ibcmd` в строке `extensions` нет (#206): ни готовый `ibcmd`, ни секция
    /// `dbms` не делают его исполнителем, и без платформы для агента команда отказывает.
    fn extensions_on_a_cluster_target_go_to_the_agent_not_to_ibcmd() {
        let dir = tempdir().expect("tempdir");
        let calls = dir.path().join("ibcmd.calls.log");
        let ibcmd = dir.path().join("ibcmd");
        fs::create_dir_all(dir.path().join("exts").join("client-mcp")).expect("ext dir");
        fs::write(
            dir.path().join("exts").join("client-mcp").join(".project"),
            "<projectDescription><name>client_mcp</name></projectDescription>",
        )
        .expect("project file");
        write_script(
            &ibcmd,
            &format!("printf '%s\\n' \"$*\" >> '{}'\nexit 0", calls.display()),
        );
        let mut config = sample_config(dir.path(), dir.path(), &ibcmd);
        config.infobase = crate::config::model::InfobaseConfig::server(
            "Srvr=cluster:1541;Ref=demo",
            crate::config::model::InfobaseDbmsConfig::new("PostgreSQL", "localhost", "demo")
                .with_credentials(Some("postgres".to_owned()), Some("pg-secret".to_owned())),
        )
        .with_credentials(Some("Admin".to_owned()), Some("secret".to_owned()));

        let failure = execute(
            &ExecutionContext::cli(CommandName::Extensions),
            &config,
            &ConfigureExtensionsRequest::default(),
        )
        .expect_err("no agent without the platform");

        let receipt = failure
            .payload
            .as_ref()
            .and_then(|result| result.provider.as_ref())
            .expect("receipt");
        assert_eq!(receipt.selected, None);
        let skipped = receipt
            .skipped
            .iter()
            .map(|entry| entry.provider)
            .collect::<Vec<_>>();
        use crate::domain::capability::Provider::{Agent, Designer};
        assert_eq!(skipped, [Agent, Designer]);
        assert!(receipt.skipped[1]
            .reason
            .contains("only supports extensions list"));
        assert!(
            !calls.exists(),
            "ibcmd must not run against a cluster infobase"
        );
    }

    #[cfg(unix)]
    #[test]
    fn execute_extension_non_zero_exit_reports_operation_target_and_exit_code() {
        let dir = tempdir().expect("tempdir");
        let ibcmd = dir.path().join("ibcmd");
        fs::create_dir_all(dir.path().join("exts").join("client-mcp")).expect("ext dir");
        fs::write(
            dir.path().join("exts").join("client-mcp").join(".project"),
            "<projectDescription><name>client_mcp</name></projectDescription>",
        )
        .expect("project file");
        write_script(&ibcmd, "echo 'bad extension state' >&2\nexit 17");
        let config = sample_config(dir.path(), dir.path(), &ibcmd);

        let failure = execute(
            &ExecutionContext::cli(CommandName::Extensions),
            &config,
            &ConfigureExtensionsRequest::default(),
        )
        .expect_err("failure");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        assert!(failure
            .error
            .message()
            .contains("extension update failed for extension 'client_mcp' with exit code 17"));
        assert!(failure
            .error
            .message()
            .contains("stderr: bad extension state"));
    }

    /// Запись свойств расширения через `ibcmd`, отложившая отмену: удача называет её в
    /// сообщении шага.
    #[cfg(unix)]
    #[test]
    fn a_safety_update_that_deferred_the_cancellation_names_it() {
        let dir = tempdir().expect("tempdir");
        let (config, held) = config_with_held_update(dir.path(), 0);

        let result = safety_update_interrupted_while_held(&config, &held)
            .expect("the update finishes despite the cancellation");

        assert!(result.ok);
        let message = result.steps[0].message.as_deref().expect("step message");
        assert!(
            message.contains(
                "extension properties update completed successfully after cancellation request \
                 during critical phase"
            ),
            "{message}"
        );
    }

    /// Запись свойств расширения через `ibcmd`, отложившая отмену и потом не удавшаяся:
    /// ответ остаётся отказом, а отложенную отмену называет первой.
    #[cfg(unix)]
    #[test]
    fn a_failed_safety_update_after_a_deferred_cancellation_names_it() {
        let dir = tempdir().expect("tempdir");
        let (config, held) = config_with_held_update(dir.path(), 17);

        let failure =
            safety_update_interrupted_while_held(&config, &held).expect_err("the update failed");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let message = failure.error.message();
        assert!(
            message.starts_with(
                "extension properties update ended after cancellation request during critical phase"
            ),
            "{message}"
        );
        assert!(message.contains("exit code 17"), "{message}");
        let payload = failure.payload.expect("payload");
        assert_eq!(payload.steps[0].message.as_deref(), Some(message));
    }

    #[cfg(unix)]
    fn config_with_held_update(root: &Path, exit_code: i32) -> (AppConfig, HeldCommand) {
        let ibcmd = root.join("ibcmd");
        fs::create_dir_all(root.join("exts").join("client-mcp")).expect("ext dir");
        fs::write(
            root.join("exts").join("client-mcp").join(".project"),
            "<projectDescription><name>client_mcp</name></projectDescription>",
        )
        .expect("project file");
        let held = HeldCommand::in_dir(root);
        write_script(
            &ibcmd,
            &format!(
                "args=\"$*\"\n{}exit 0",
                held.script_branch("extension update", exit_code)
            ),
        );
        (sample_config(root, root, &ibcmd), held)
    }

    #[cfg(unix)]
    #[track_caller]
    fn safety_update_interrupted_while_held(
        config: &AppConfig,
        held: &HeldCommand,
    ) -> crate::use_cases::result::UseCaseResult<crate::domain::extensions::ExtensionsResult> {
        let cancellation = CancellationToken::new();
        held.interrupt_during(cancellation.clone(), || {
            execute(
                &ExecutionContext::cli(CommandName::Extensions).with_cancellation(cancellation),
                config,
                &ConfigureExtensionsRequest::default(),
            )
        })
    }

    #[cfg(unix)]
    #[test]
    fn execute_honors_interruption_before_extension_update_safe_point() {
        let dir = tempdir().expect("tempdir");
        let calls = dir.path().join("ibcmd.calls.log");
        let ibcmd = dir.path().join("ibcmd");
        fs::create_dir_all(dir.path().join("exts").join("client-mcp")).expect("ext dir");
        fs::write(
            dir.path().join("exts").join("client-mcp").join(".project"),
            "<projectDescription><name>client_mcp</name></projectDescription>",
        )
        .expect("project file");
        write_script(
            &ibcmd,
            &format!("printf '%s\\n' \"$*\" >> '{}'\nexit 0", calls.display()),
        );
        let config = sample_config(dir.path(), dir.path(), &ibcmd);
        let cancellation = CancellationToken::new();
        cancellation.cancel();

        let failure = execute(
            &ExecutionContext::cli(CommandName::Extensions).with_cancellation(cancellation),
            &config,
            &ConfigureExtensionsRequest::default(),
        )
        .expect_err("interrupted execution");
        let payload = failure.payload.expect("payload");

        assert!(failure
            .error
            .message()
            .contains("before entering extension update safe point"));
        assert!(payload.steps.is_empty());
        assert!(!calls.exists() || fs::read_to_string(&calls).expect("calls").trim().is_empty());
    }
}
