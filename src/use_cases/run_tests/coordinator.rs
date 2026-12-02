use super::helpers::{build_prerequisite_failure, EnterpriseFailure};
use super::*;
use crate::domain::progress::ProgressPhase;
use crate::use_cases::progress::log_live_stage;
use crate::use_cases::request::TestBuildPolicy;
use crate::use_cases::source_inventory::SourceSetInventory;

fn selected_test_extension(
    config: &AppConfig,
    args: &TestArgs,
    client_mode: LaunchClientModeRequest,
) -> Result<Option<String>, AppError> {
    let Some(name) = args.source_set.as_deref() else {
        return Ok(None);
    };
    let invalid = |message| AppError::Validation(message);
    if args.execution.profile.kind != crate::domain::runner::RunnerKind::YaXUnit
        || args.build_policy != TestBuildPolicy::BuildFirst
    {
        return Err(invalid(
            "a selected test source-set requires YaXUnit with preparation enabled".to_owned(),
        ));
    }
    super::helpers::validate_prepared_debug(config, &args.execution.launch, client_mode)?;
    super::helpers::validate_scoped_launch_keys(config, &args.execution.launch)?;
    let inventory = SourceSetInventory::new(config);
    let (set, platform_name) =
        inventory.configuration_package(name, crate::use_cases::context::CommandName::Test)?;
    let platform_name = platform_name
        .ok_or_else(|| invalid(format!("test source-set '{name}' must be an EXTENSION")))?;
    let extension_name = crate::use_cases::extension_identity::source_extension_name(
        config.format,
        &set.root_in(&config.base_path),
    )?
    .ok_or_else(|| {
        invalid(format!(
            "test source-set '{name}' has no native extension name in its source descriptor"
        ))
    })?;
    let key = crate::use_cases::extension_identity::extension_name_key;
    if key(&extension_name) != key(platform_name) {
        return Err(invalid(format!(
            "test source-set '{name}' addresses '{platform_name}' but its descriptor names '{extension_name}'"
        )));
    }
    Ok(Some(extension_name))
}

pub(super) fn run_tests(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &TestArgs,
) -> UseCaseResult<TestRunResult> {
    let started = Instant::now();
    let runner_kind = args.execution.profile.kind.clone();
    let yaxunit = runner_kind == crate::domain::runner::RunnerKind::YaXUnit;
    debug!(
        full = args.full,
        scope = ?args.scope,
        runner = ?runner_kind,
        "starting test run"
    );
    let mode = if args.full || args.source_set.is_some() {
        TestOutputMode::Full
    } else {
        TestOutputMode::Compact
    };
    let target = match validate_target(&runner_kind, &args.scope) {
        Ok(target) => target,
        Err(error) => {
            let outcome = ExecutionOutcome::new(ExecutionStatus::Failed)
                .with_diagnostics(vec![error.to_string()]);
            let result = make_test_result(
                TestTarget::All,
                mode,
                outcome,
                Vec::new(),
                Vec::new(),
                started.elapsed().as_millis() as u64,
            );
            return Err(TestExecutionFailure::with_payload(error, result));
        }
    };

    let mut steps = Vec::new();
    let mut warnings = Vec::new();
    if let Some(failure) =
        interrupted_test_failure(context, &target, &mode, &warnings, &steps, started)
    {
        return Err(failure);
    }
    let runner_id = match validate_runner_profile_id(&args.execution.profile.id) {
        Ok(runner_id) => runner_id,
        Err(error) => {
            let outcome = ExecutionOutcome::new(ExecutionStatus::Failed)
                .with_diagnostics(vec![error.to_string()])
                .with_errors(vec![test_execution_error(
                    TestErrorKind::TestSetupFailed,
                    error.to_string(),
                )]);
            let result = make_test_result(
                target,
                mode,
                outcome,
                warnings,
                steps,
                started.elapsed().as_millis() as u64,
            );
            return Err(TestExecutionFailure::with_payload(error, result));
        }
    };

    // Адрес клиента и его режим проверяются до сборки: отправлять исходники в базу, которую
    // клиент тестов не откроет, незачем.
    let client_mode = args
        .execution
        .client_mode
        .unwrap_or(LaunchClientModeRequest::Thin);
    let preflight = selected_test_extension(config, args, client_mode).and_then(|extension| {
        super::helpers::test_client_address(config, client_mode.into())
            .map(|address| (extension, address))
    });
    let (extension, client_address) = match preflight {
        Ok(prepared) => prepared,
        Err(error) => {
            let outcome = ExecutionOutcome::new(ExecutionStatus::Failed)
                .with_diagnostics(vec![error.to_string()])
                .with_errors(vec![test_execution_error(
                    TestErrorKind::TestSetupFailed,
                    error.to_string(),
                )]);
            let result = make_test_result(
                target,
                mode,
                outcome,
                warnings,
                steps,
                started.elapsed().as_millis() as u64,
            );
            return Err(TestExecutionFailure::with_payload(error, result));
        }
    };

    let build_started = Instant::now();
    match args.build_policy {
        TestBuildPolicy::BuildFirst => {
            debug!("running build prerequisite for tests");
            log_live_stage(
                ProgressPhase::Infobase,
                None,
                "test: build prerequisite",
                "[Build] preparing test infobase",
            );
            let build_args = BuildArgs {
                dry_run: false,
                load: PushMode::Changes,
                source_set: args.source_set.clone(),
                // Клиент тестов работает с конфигурацией базы данных: сборка перед ним
                // применяет всегда.
                apply: crate::use_cases::request::ApplyPolicy::Apply,
            };
            let preparation = if extension.is_some() {
                build_project::execute_for_test(context, config, &build_args)
            } else {
                build_project::execute(context, config, &build_args)
            };
            let build_result = match preparation {
                Ok(result) => result,
                Err(failure) => {
                    // Отказ обмена с базой шаг называет сам, как отказала бы отправка: это не
                    // сбой сборки, а остановка до неё.
                    let summary = match failure.error.kind() {
                        crate::use_cases::result::UseCaseErrorKind::UntrackedBase
                        | crate::use_cases::result::UseCaseErrorKind::NonFastForward => {
                            failure.error.message().to_owned()
                        }
                        _ => failure
                            .payload
                            .as_ref()
                            .map(build_summary)
                            .unwrap_or_else(|| failure.error.to_string()),
                    };
                    let step = failed_step(
                        "build",
                        ExecutionStepKind::PlatformCommand,
                        build_started.elapsed().as_millis() as u64,
                        summary.clone(),
                    );
                    let (step, outcome) =
                        build_prerequisite_failure(&failure.error, step, &summary);
                    steps.push(step);
                    let result = make_test_result(
                        target,
                        mode,
                        outcome,
                        warnings,
                        steps,
                        started.elapsed().as_millis() as u64,
                    );
                    return Err(TestExecutionFailure::with_payload(failure.error, result));
                }
            };
            steps.push(succeeded_step(
                "build",
                ExecutionStepKind::PlatformCommand,
                build_started.elapsed().as_millis() as u64,
                build_summary(&build_result),
            ));
            if extension.is_some() {
                steps.extend(build_result.steps.into_iter().filter_map(|step| {
                    let status = if step.applied {
                        crate::domain::execution::ExecutionStepStatus::Succeeded
                    } else if step.mode == crate::domain::build::BuildMode::Skipped {
                        crate::domain::execution::ExecutionStepStatus::Skipped
                    } else {
                        return None;
                    };
                    Some(
                        StepResult::new(
                            "prepare_source_set",
                            ExecutionStepKind::PlatformCommand,
                            status,
                            step.duration_ms,
                        )
                        .with_target(step.source_set),
                    )
                }));
            }
        }
        TestBuildPolicy::Skip => {
            steps.push(skipped_step(
                "build",
                ExecutionStepKind::PlatformCommand,
                build_started.elapsed().as_millis() as u64,
                "build prerequisite explicitly skipped by --no-push",
            ));
            if let Err(error) = validate_prepared_infobase(config) {
                let message = error.to_string();
                steps.push(
                    failed_step(
                        "preflight_infobase",
                        ExecutionStepKind::Validation,
                        0,
                        message.clone(),
                    )
                    .with_errors(vec![test_execution_error(
                        TestErrorKind::InfobaseUnavailable,
                        message.clone(),
                    )]),
                );
                let outcome = ExecutionOutcome::new(ExecutionStatus::Failed)
                    .with_diagnostics(vec![message.clone()])
                    .with_errors(vec![test_execution_error(
                        TestErrorKind::InfobaseUnavailable,
                        message,
                    )]);
                let result = make_test_result(
                    target,
                    mode,
                    outcome,
                    warnings,
                    steps,
                    started.elapsed().as_millis() as u64,
                );
                return Err(TestExecutionFailure::with_payload(error, result));
            }
        }
    }

    debug!("preparing test run artifacts");
    let prepare_artifacts_started = Instant::now();
    let mut artifacts = match create_run_artifacts(config, runner_id) {
        Ok(artifacts) => artifacts,
        Err(error) => {
            let app_error =
                AppError::Runtime(format!("failed to prepare test run directory: {error}"));
            steps.push(
                failed_step(
                    "prepare_artifacts",
                    ExecutionStepKind::PrepareWorkspace,
                    prepare_artifacts_started.elapsed().as_millis() as u64,
                    app_error.to_string(),
                )
                .with_errors(vec![test_execution_error(
                    TestErrorKind::TestSetupFailed,
                    app_error.to_string(),
                )]),
            );
            let outcome = ExecutionOutcome::new(ExecutionStatus::Failed)
                .with_diagnostics(vec![app_error.to_string()])
                .with_errors(vec![test_execution_error(
                    TestErrorKind::TestSetupFailed,
                    app_error.to_string(),
                )]);
            let result = make_test_result(
                target,
                mode,
                outcome,
                warnings,
                steps,
                started.elapsed().as_millis() as u64,
            );
            return Err(TestExecutionFailure::with_payload(app_error, result));
        }
    };
    steps.push(
        succeeded_step(
            "prepare_artifacts",
            ExecutionStepKind::PrepareWorkspace,
            prepare_artifacts_started.elapsed().as_millis() as u64,
            format!("created {}", artifacts.run_dir.display()),
        )
        .with_target(artifacts.run_dir.display().to_string()),
    );

    let prepare_runner_started = Instant::now();
    if let Some(failure) =
        interrupted_test_failure(context, &target, &mode, &warnings, &steps, started)
    {
        return Err(failure);
    }
    let prepared_run =
        match prepare_runner_artifacts(config, args, &target, &mut artifacts, extension.as_deref())
        {
            Ok(prepared_run) => {
                steps.push(
                    succeeded_step(
                        "prepare_runner",
                        ExecutionStepKind::PrepareWorkspace,
                        prepare_runner_started.elapsed().as_millis() as u64,
                        prepared_run_summary(&prepared_run),
                    )
                    .with_target(artifacts.config_json.display().to_string()),
                );
                prepared_run
            }
            Err(error) => {
                steps.push(
                    failed_step(
                        "prepare_runner",
                        ExecutionStepKind::PrepareWorkspace,
                        prepare_runner_started.elapsed().as_millis() as u64,
                        error.to_string(),
                    )
                    .with_target(artifacts.config_json.display().to_string())
                    .with_errors(vec![test_execution_error(
                        TestErrorKind::TestSetupFailed,
                        error.to_string(),
                    )]),
                );
                let retained_paths = retain_run_artifacts(config, &artifacts).ok();
                let outcome = with_retained_artifacts(
                    ExecutionOutcome::new(ExecutionStatus::Failed)
                        .with_diagnostics(vec![error.to_string()])
                        .with_errors(vec![test_execution_error(
                            TestErrorKind::TestSetupFailed,
                            error.to_string(),
                        )]),
                    retained_paths,
                );
                let result = make_test_result(
                    target.clone(),
                    mode,
                    outcome,
                    warnings,
                    steps,
                    started.elapsed().as_millis() as u64,
                );
                return Err(TestExecutionFailure::with_payload(error, result));
            }
        };

    debug!(path = %artifacts.run_dir.display(), "launching enterprise test run");
    log_live_stage(
        ProgressPhase::Test,
        None,
        "test: enterprise run",
        "[Enterprise] running test runner",
    );
    let run_started = Instant::now();
    let enterprise_runner = crate::platform::process::ProcessExecutor;
    let platform_launch = build_platform_launch(&args.execution.launch, &prepared_run, &artifacts);
    let enterprise = match build_enterprise_dsl(
        context,
        config,
        &artifacts,
        &prepared_run,
        &platform_launch,
        &enterprise_runner,
        client_mode,
        client_address,
        args.execution.timeouts.total_ms,
    ) {
        Ok(dsl) => dsl,
        Err(error) => {
            steps.push(
                failed_step(
                    "run",
                    ExecutionStepKind::PlatformCommand,
                    run_started.elapsed().as_millis() as u64,
                    error.to_string(),
                )
                .with_target(artifacts.platform_log.display().to_string())
                .with_errors(vec![test_execution_error(
                    TestErrorKind::TestSetupFailed,
                    error.to_string(),
                )]),
            );
            let retained_paths = retain_run_artifacts(config, &artifacts).ok();
            let outcome = with_retained_artifacts(
                ExecutionOutcome::new(ExecutionStatus::Failed)
                    .with_diagnostics(vec![error.to_string()])
                    .with_errors(vec![test_execution_error(
                        TestErrorKind::TestSetupFailed,
                        error.to_string(),
                    )]),
                retained_paths,
            );
            let result = make_test_result(
                target,
                mode,
                outcome,
                warnings,
                steps,
                started.elapsed().as_millis() as u64,
            );
            return Err(TestExecutionFailure::with_payload(error, result));
        }
    };

    if let Some(failure) =
        interrupted_test_failure(context, &target, &mode, &warnings, &steps, started)
    {
        return Err(failure);
    }
    let platform_result = match enterprise.run_launch(&platform_launch) {
        Ok(result) => {
            steps.push(
                if result.process.outcome().is_ok() {
                    succeeded_step(
                        "run",
                        ExecutionStepKind::PlatformCommand,
                        run_started.elapsed().as_millis() as u64,
                        format!("enterprise exit code {}", result.process.exit_code),
                    )
                } else {
                    failed_step(
                        "run",
                        ExecutionStepKind::PlatformCommand,
                        run_started.elapsed().as_millis() as u64,
                        format!("enterprise exit code {}", result.process.exit_code),
                    )
                }
                .with_target(artifacts.platform_log.display().to_string()),
            );
            result
        }
        Err(error) => {
            let failure = enterprise_failure(error);
            let step_errors = failure.step_errors();
            let EnterpriseFailure {
                error: app_error,
                outcome,
            } = failure;
            steps.push(
                failed_step(
                    "run",
                    ExecutionStepKind::PlatformCommand,
                    run_started.elapsed().as_millis() as u64,
                    app_error.to_string(),
                )
                .with_target(artifacts.platform_log.display().to_string())
                .with_errors(step_errors),
            );
            let retained_paths = retain_run_artifacts(config, &artifacts).ok();
            let outcome = with_retained_artifacts(outcome, retained_paths);
            let result = make_test_result(
                target,
                mode,
                outcome,
                warnings,
                steps,
                started.elapsed().as_millis() as u64,
            );
            return Err(TestExecutionFailure::with_payload(app_error, result));
        }
    };

    if matches!(prepared_run, PreparedRun::Vanessa { .. }) {
        resolve_vanessa_junit_path(&mut artifacts);
        if let Err(warning) = materialize_vanessa_runner_log(&artifacts) {
            warnings.push(warning);
        }
    }

    debug!(path = %artifacts.junit_xml.display(), "parsing JUnit report");
    let parse_junit_started = Instant::now();
    let mut junit_parse = parse_junit_report(&artifacts);
    if !yaxunit
        && junit_parse.payload.as_ref().is_some_and(|report| {
            report.summary.total == 0 && report.suites.iter().all(|suite| suite.problems.is_empty())
        })
    {
        junit_parse.payload = None;
        junit_parse.errors.push(test_execution_error(
            TestErrorKind::JunitEmpty,
            "JUnit report is empty",
        ));
    }
    let mut report = match junit_parse.payload {
        Some(report) => {
            steps.push(
                succeeded_step(
                    "parse_junit",
                    ExecutionStepKind::ParseOutput,
                    parse_junit_started.elapsed().as_millis() as u64,
                    format!("parsed {} test cases", report.summary.total),
                )
                .with_target(artifacts.junit_xml.display().to_string()),
            );
            report
        }
        None => {
            let mut error = junit_parse
                .errors
                .first()
                .cloned()
                .expect("junit parse error");
            error.message = sanitize_text_full(&error.message, config);
            error.details.extend(junit_parse.diagnostics);
            for detail in &mut error.details {
                *detail = sanitize_text_full(detail, config);
            }
            let kind =
                TestErrorKind::from_code(&error.code).unwrap_or(TestErrorKind::JunitMalformed);
            let message = error.message.clone();
            steps.push(
                failed_step(
                    "parse_junit",
                    ExecutionStepKind::ParseOutput,
                    parse_junit_started.elapsed().as_millis() as u64,
                    message.clone(),
                )
                .with_target(artifacts.junit_xml.display().to_string())
                .with_errors(vec![error.clone()]),
            );
            let retained_paths = retain_run_artifacts(config, &artifacts).ok();
            let diagnostics = collect_diagnostics(&platform_result, vec![message.clone()], config);
            let outcome = with_retained_artifacts(
                ExecutionOutcome::new(test_execution_status(Some(kind.clone()), false))
                    .with_diagnostics(diagnostics)
                    .with_errors(vec![error]),
                retained_paths,
            );
            let result = make_test_result(
                target,
                mode,
                outcome,
                warnings,
                steps,
                started.elapsed().as_millis() as u64,
            );
            return Err(TestExecutionFailure::with_payload(
                AppError::Runtime(message),
                result,
            ));
        }
    };

    parse_runner_log(
        &prepared_run,
        &artifacts.runner_log,
        &mut report,
        &mut warnings,
        &mut steps,
    );
    mask_report(&mut report, config);

    let rendered_report = match mode {
        TestOutputMode::Full => report.clone(),
        TestOutputMode::Compact => compact_report(&report),
    };

    let has_test_failures = report.summary.failed > 0
        || report.summary.errors > 0
        || report.suites.iter().any(|suite| !suite.problems.is_empty());
    let process_failed = platform_result.process.outcome().is_err();
    let diagnostics = collect_diagnostics(&platform_result, Vec::new(), config);

    let failed = if has_test_failures && (yaxunit || !process_failed) {
        Some((
            TestErrorKind::TestFailures,
            "test run reported failures".to_owned(),
        ))
    } else if process_failed {
        Some((
            TestErrorKind::EnterpriseExitedNonZero,
            format!(
                "enterprise test run exited with code {}",
                platform_result.process.exit_code
            ),
        ))
    } else if report.summary.total == 0 && yaxunit {
        Some((
            TestErrorKind::NoTestsSelected,
            "JUnit reported no selected tests".to_owned(),
        ))
    } else {
        None
    };
    if let Some((kind, message)) = failed {
        debug!(
            process_failed,
            has_test_failures, "retaining failed test artifacts"
        );
        let retained_paths = retain_run_artifacts(config, &artifacts).ok();
        let outcome = with_retained_artifacts(
            ExecutionOutcome::new(test_execution_status(Some(kind.clone()), false))
                .with_diagnostics(diagnostics)
                .with_errors(vec![test_execution_error(kind, message.clone())])
                .with_metrics(ExecutionMetrics::from(&report.summary))
                .with_payload(rendered_report),
            retained_paths,
        );
        let result = make_test_result(
            target,
            mode,
            outcome,
            warnings,
            steps,
            started.elapsed().as_millis() as u64,
        );
        return Err(TestExecutionFailure::with_payload(
            AppError::Runtime(message),
            result,
        ));
    }

    debug!(path = %artifacts.run_dir.display(), "cleaning successful test run directory");
    cleanup_run_dir(&artifacts);
    Ok(make_test_result(
        target,
        mode,
        ExecutionOutcome::new(ExecutionStatus::Succeeded)
            .with_diagnostics(diagnostics)
            .with_metrics(ExecutionMetrics::from(&report.summary))
            .with_payload(rendered_report),
        warnings,
        steps,
        started.elapsed().as_millis() as u64,
    ))
}

/// Что можно доказать о готовой базе, не запуская платформу.
///
/// Проверка строгая только у файловой базы: каталог обязан нести `1Cv8.1CD`.
/// У серверной и автономной такой проверки нет, и это принятая уступка по переносимости —
/// публичный контракт подключения не несёт учётных данных администрирования кластера, поэтому
/// доказать существование именованной серверной базы заранее нечем, кроме
/// ложноположительной проверки TCP или новой внешней зависимости. Её доступность
/// устанавливает само подключение движка тестов и его типизированные ошибки процесса.
fn validate_prepared_infobase(config: &AppConfig) -> Result<(), AppError> {
    let connection = config.v8_connection();
    let Some(file_path) = connection.file_path() else {
        return Ok(());
    };
    let marker = Path::new(file_path).join("1Cv8.1CD");
    if marker.is_file() {
        Ok(())
    } else {
        Err(AppError::Runtime(format!(
            "prepared file infobase is unavailable: expected '{}'",
            marker.display()
        )))
    }
}
