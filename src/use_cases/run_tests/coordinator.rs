use super::helpers::EnterpriseFailure;
use super::*;
use crate::domain::progress::ProgressPhase;
use crate::use_cases::progress::log_live_stage;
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
    if args.execution.profile.kind != crate::domain::runner::RunnerKind::YaXUnit {
        return Err(invalid(
            "a selected test source-set requires YaXUnit".to_owned(),
        ));
    }
    super::helpers::validate_prepared_debug(config, &args.execution.launch, client_mode)?;
    super::helpers::validate_scoped_launch_keys(config, &args.execution.launch)?;
    SourceSetInventory::new(config)
        .test_extension_name(name)
        .map(Some)
}

pub(super) fn run_tests(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &TestArgs,
    state: &mut session::Session,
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

    let client_mode = args
        .execution
        .client_mode
        .unwrap_or(LaunchClientModeRequest::Thin);
    let retain_junit = yaxunit && args.execution.policy.retain_artifacts_on_success;
    let ordered = !yaxunit
        && config
            .tests
            .va
            .profiles
            .get(&args.execution.profile.id)
            .is_some_and(|p| p.session.is_some());
    let preflight = (|| -> Result<_, AppError> {
        if retain_junit {
            validate_retained_run_root(config, runner_id)?;
        }
        let extension = selected_test_extension(config, args, client_mode)?;
        let manager = if yaxunit {
            None
        } else {
            vanessa::manager::resolve(
                config,
                &args.execution.profile.id,
                &args.execution.launch,
                client_mode == LaunchClientModeRequest::Thin,
            )?
        };
        if ordered {
            session::validate_session_client(config)?;
        }
        if let Some(m) = manager.as_ref() {
            validate_prepared_infobase(m)?;
        }
        let address = super::helpers::test_client_address(
            manager.as_ref().unwrap_or(config),
            client_mode.into(),
        )?;
        let path = if manager.is_some() || (ordered && cfg!(windows)) {
            vanessa::manager::child_path()?
        } else {
            None
        };
        Ok((extension, address, manager, path))
    })();
    let (extension, client_address, manager, child_path) = match preflight {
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

    let private = manager.is_some() || ordered;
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

    debug!("preparing test run artifacts");
    let prepare_artifacts_started = Instant::now();
    let artifacts = (|| {
        if retain_junit {
            validate_retained_run_root(config, runner_id).map_err(std::io::Error::other)?;
        }
        create_artifacts(config, runner_id, private)
    })();
    let mut artifacts = match artifacts {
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
            .and_then(|prepared| {
                if let PreparedRun::Vanessa { params_path, .. } = &prepared {
                    state.prepare(context, config, args, params_path, started)?;
                }
                Ok(prepared)
            }) {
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
                let retained_paths = Some(retain_run_artifacts(&artifacts));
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
    if let Some(cancel) = crate::use_cases::interruption::SafePointCancel::during_selection(context)
    {
        let outcome =
            with_retained_artifacts(cancel.outcome(), Some(retain_run_artifacts(&artifacts)));
        let result = make_test_result(
            target,
            mode,
            outcome,
            warnings,
            steps,
            started.elapsed().as_millis() as u64,
        );
        return Err(TestExecutionFailure::with_payload(
            cancel.into_error(),
            result,
        ));
    }
    let (mut enterprise, platform_version) = match build_enterprise_dsl(
        &state.launch_context(context),
        manager.as_ref().unwrap_or(config),
        &artifacts,
        &prepared_run,
        &platform_launch,
        &enterprise_runner,
        client_mode,
        client_address,
        state.remaining_ms(args.execution.timeouts.total_ms),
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
            let retained_paths = Some(retain_run_artifacts(&artifacts));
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
    enterprise.set_child_environment(child_path, artifacts.privacy.temp_path());
    let execution = state.run(|| enterprise.run_launch(&platform_launch));
    if execution.is_err() {
        state.interrupted(&artifacts.runner_log);
    } else {
        state.check_port(&artifacts.runner_log);
    }
    let client_cleanup_error =
        (!state.cleanup(context)).then(|| "Could not confirm TestClient termination".to_owned());
    if let Some(message) = &client_cleanup_error {
        warnings.push(message.clone());
    }
    let mut cleanup_failed = state.remove_stage().is_err();
    if cleanup_failed {
        warnings.push("VA staged feature cleanup failed".into());
    }
    if private {
        if let Some(p) = manager.as_ref().and_then(|m| m.infobase.password.as_ref()) {
            artifacts.privacy.remember(p);
        }
        if let Err(e) = va_privacy::finish(&mut artifacts) {
            cleanup_failed = true;
            warnings.push(format!("VA sensitive artifact cleanup failed: {e}"));
            artifacts.sensitive_report = true;
        }
        if execution.is_err() && va_privacy::discard_sensitive(&mut artifacts).is_err() {
            warnings.push("VA partial report cleanup failed".into())
        }
    }
    let platform_result = match execution {
        Ok(mut result) => {
            if private {
                artifacts.privacy.filter(&mut result.process.stderr);
                artifacts.privacy.filter(&mut result.process.stdout);
                if let Some(t) = result.platform_log.as_mut() {
                    artifacts.privacy.filter(t);
                }
            }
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
            // A local observer may end the launch before Vanessa emits JUnit.
            if !crate::use_cases::interruption::interruption_pending(context) {
                let cause = state
                    .technical
                    .as_ref()
                    .map(|s| (TestErrorKind::TestSetupFailed, s))
                    .or_else(|| {
                        state
                            .error
                            .as_ref()
                            .filter(|_| {
                                matches!(
                                    state.first_run.as_ref().map(|r| &r.status),
                                    Some(
                                        crate::domain::test::FirstRunStatus::InitializationFailed
                                            | crate::domain::test::FirstRunStatus::Unknown
                                    )
                                )
                            })
                            .map(|s| (TestErrorKind::TestFailures, s))
                    });
                if let Some((kind, message)) = cause {
                    steps.push(
                        failed_step(
                            "run",
                            ExecutionStepKind::PlatformCommand,
                            run_started.elapsed().as_millis() as u64,
                            message.clone(),
                        )
                        .with_errors(failure.step_errors()),
                    );
                    let outcome = ExecutionOutcome::new(ExecutionStatus::Failed)
                        .with_diagnostics(vec![message.clone()])
                        .with_errors(vec![test_execution_error(kind, message.clone())]);
                    let result = make_test_result(
                        target,
                        mode,
                        with_retained_artifacts(outcome, Some(retain_run_artifacts(&artifacts))),
                        warnings,
                        steps,
                        started.elapsed().as_millis() as u64,
                    );
                    return Err(TestExecutionFailure::with_payload(
                        AppError::Runtime(message.clone()),
                        result,
                    ));
                }
            }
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
            let retained_paths = Some(retain_run_artifacts(&artifacts));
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

    if !cleanup_failed && matches!(prepared_run, PreparedRun::Vanessa { .. }) {
        if let Err(warning) = materialize_vanessa_runner_log(&artifacts) {
            warnings.push(warning);
        }
    }

    let report_path = if yaxunit {
        Ok(())
    } else {
        resolve_vanessa_junit_path(&mut artifacts)
    };

    let parse_junit_started = Instant::now();
    let mut xml = (args.junit_dir.is_some() || private).then(Vec::new);
    let mut junit_parse = match report_path {
        Ok(()) => parse_junit_report(&mut artifacts, xml.as_mut()),
        Err(error) => {
            crate::parsers::NormalizedParse::default().with_errors(vec![test_execution_error(
                TestErrorKind::JunitMalformed,
                error.to_string(),
            )])
        }
    };
    let suite_failure = junit_parse
        .payload
        .as_ref()
        .is_some_and(|report| report.suites.iter().any(|suite| !suite.problems.is_empty()));
    if let Some(report) = junit_parse.payload.as_ref() {
        state.collect(report);
    }
    if private {
        if let Some(bytes) = xml.as_ref() {
            if artifacts.privacy.unsafe_xml(bytes) {
                artifacts.sensitive_report = true;
            }
        }
        if artifacts.sensitive_report {
            if let Some(report) = junit_parse.payload.as_mut() {
                report.suites.clear();
                report.extracted_errors.clear();
            }
            junit_parse.diagnostics.clear();
            for error in &mut junit_parse.errors {
                error.message = "sensitive JUnit content omitted".into();
                error.details.clear();
            }
            if va_privacy::discard_sensitive(&mut artifacts).is_err() {
                cleanup_failed = true;
                warnings.push("VA report cleanup failed".into());
            }
        }
    }
    let parse_target = if artifacts.parsed_report.is_some() {
        &artifacts.junit_xml
    } else {
        &artifacts.run_dir
    };
    let mut report = match junit_parse.payload {
        Some(report) => {
            steps.push(
                succeeded_step(
                    "parse_junit",
                    ExecutionStepKind::ParseOutput,
                    parse_junit_started.elapsed().as_millis() as u64,
                    format!("parsed {} test cases", report.summary.total),
                )
                .with_target(parse_target.display().to_string()),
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
            let message = error.message.clone();
            steps.push(
                failed_step(
                    "parse_junit",
                    ExecutionStepKind::ParseOutput,
                    parse_junit_started.elapsed().as_millis() as u64,
                    message.clone(),
                )
                .with_target(parse_target.display().to_string())
                .with_errors(vec![error.clone()]),
            );
            if private && va_privacy::discard_allure(&artifacts).is_err() {
                warnings.push("VA partial Allure cleanup failed".into());
            }
            state.reconcile_first_run();
            if state.handler_failed() {
                error = test_execution_error(
                    TestErrorKind::TestFailures,
                    "VA first-run: InitializationFailed".to_owned(),
                );
            }
            let kind =
                TestErrorKind::from_code(&error.code).unwrap_or(TestErrorKind::JunitMalformed);
            let message = error.message.clone();
            artifacts.parsed_report = None;
            let retained_paths = Some(retain_run_artifacts(&artifacts));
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

    if !artifacts.sensitive_report && check_run_dir(&artifacts).is_ok() {
        parse_runner_log(
            &prepared_run,
            &artifacts.runner_log,
            &mut report,
            &mut warnings,
            &mut steps,
        );
    }
    mask_report(&mut report, config);

    let mut exported = ArtifactSet::default();
    let mut export_warnings = Vec::new();
    let publication = if cleanup_failed {
        Err(std::io::Error::other(
            "sensitive Vanessa artifact cleanup failed",
        ))
    } else if artifacts.sensitive_report
        && (args.junit_dir.is_some()
            || args.allure_dir.is_some()
            || args.execution.policy.retain_artifacts_on_success)
    {
        Err(std::io::Error::other("sensitive Vanessa report withheld"))
    } else {
        export::publish(
            args,
            &artifacts,
            &report,
            xml.as_deref(),
            platform_version.as_deref(),
            &mut exported,
            &mut export_warnings,
        )
    };
    let allure_source = publication.as_ref().ok().cloned().flatten();
    let export_error = publication.err().map(|error| {
        format!(
            "cannot export test reports: {}",
            sanitize_text_full(&error.to_string(), config)
        )
    });

    if private && export_error.is_some() && va_privacy::discard_allure(&artifacts).is_err() {
        warnings.push("VA Allure cleanup failed".into());
    }
    let rendered_report = match mode {
        TestOutputMode::Full => report.clone(),
        TestOutputMode::Compact => compact_report(&report),
    };

    let has_test_failures = report.summary.failed > 0 || report.summary.errors > 0 || suite_failure;
    let process_failed = platform_result.process.outcome().is_err();
    let mut diagnostics = collect_diagnostics(&platform_result, Vec::new(), config);
    if process_failed && has_test_failures {
        diagnostics.push(format!(
            "enterprise test run exited with code {}",
            platform_result.process.exit_code
        ));
    }
    diagnostics.extend(export_error.iter().cloned());
    diagnostics.extend(export_warnings.iter().cloned());
    warnings.extend(export_warnings);

    let failed = if let Some(error) = &state.technical {
        diagnostics.push(error.clone());
        Some((TestErrorKind::TestSetupFailed, error.clone()))
    } else if let Some(error) = &state.error {
        diagnostics.push(error.clone());
        Some((TestErrorKind::TestFailures, error.clone()))
    } else if has_test_failures {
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
    } else if report.summary.total == 0 {
        Some((
            TestErrorKind::NoTestsSelected,
            "JUnit reported no selected tests".to_owned(),
        ))
    } else {
        export_error
            .or(client_cleanup_error)
            .map(|message| (TestErrorKind::TestSetupFailed, message))
    };
    if let Some((kind, message)) = failed {
        debug!(
            process_failed,
            has_test_failures, "retaining failed test artifacts"
        );
        let retained_paths = Some(export::combine(
            args,
            retain_run_artifacts(&artifacts),
            exported,
        ));
        let outcome = with_retained_artifacts(
            ExecutionOutcome::new(test_execution_status(Some(kind.clone()), false))
                .with_diagnostics(diagnostics)
                .with_errors(vec![test_execution_error(kind, message.clone())])
                .with_metrics(ExecutionMetrics::from(&report.summary))
                .with_payload(rendered_report),
            retained_paths,
        );
        let mut result = make_test_result(
            target,
            mode,
            outcome,
            warnings,
            steps,
            started.elapsed().as_millis() as u64,
        );
        result.allure_source = allure_source;
        return Err(TestExecutionFailure::with_payload(
            AppError::Runtime(message),
            result,
        ));
    }

    let retained = if retain_junit {
        match validate_retained_junit(config, runner_id, &artifacts) {
            Ok(paths) => Some(paths),
            Err(error) => {
                let result = make_test_result(
                    target,
                    mode,
                    ExecutionOutcome::new(ExecutionStatus::Failed)
                        .with_diagnostics(diagnostics)
                        .with_errors(vec![test_execution_error(
                            TestErrorKind::TestSetupFailed,
                            error.to_string(),
                        )])
                        .with_metrics(ExecutionMetrics::from(&report.summary))
                        .with_payload(rendered_report),
                    warnings,
                    steps,
                    started.elapsed().as_millis() as u64,
                );
                return Err(TestExecutionFailure::with_payload(error, result));
            }
        }
    } else {
        None
    };

    let outcome = ExecutionOutcome::new(ExecutionStatus::Succeeded)
        .with_diagnostics(diagnostics)
        .with_metrics(ExecutionMetrics::from(&report.summary))
        .with_payload(rendered_report);
    let paths = if let Some(paths) = retained {
        export::combine(args, paths, exported)
    } else {
        debug!(path = %artifacts.run_dir.display(), "cleaning successful test run directory");
        cleanup_run_dir(&artifacts);
        exported
    };
    let outcome = with_retained_artifacts(outcome, (!paths.items.is_empty()).then_some(paths));
    let mut result = make_test_result(
        target,
        mode,
        outcome,
        warnings,
        steps,
        started.elapsed().as_millis() as u64,
    );
    result.allure_source = allure_source;
    Ok(result)
}

fn validate_retained_run_root(config: &AppConfig, runner_id: &str) -> Result<PathBuf, AppError> {
    use crate::support::path::nearest_existing_canonical_path;

    let inspect = |path: &Path| {
        nearest_existing_canonical_path(path).map_err(|error| {
            AppError::Validation(format!("cannot resolve the test directory: {error}"))
        })
    };
    let root = inspect(&config.base_path)?;
    let runs = inspect(&test_runs_root(config, runner_id))?;
    if !runs.starts_with(&root) || runs == root {
        return Err(AppError::Validation(
            "--retain-junit requires the test runs directory inside the project".to_owned(),
        ));
    }
    Ok(runs)
}

fn validate_retained_junit(
    config: &AppConfig,
    runner_id: &str,
    artifacts: &RunArtifacts,
) -> Result<ArtifactSet, AppError> {
    let runs = validate_retained_run_root(config, runner_id)?;
    let run_name = artifacts.run_dir.file_name().expect("the unique run ID");
    let expected = runs.join(run_name);
    let paths = retain_run_artifacts(artifacts);
    let report = paths.get_by_role(crate::domain::artifact::ARTIFACT_ROLE_REPORT);
    if artifacts.canonical_run_dir != expected
        || artifacts.parsed_report.is_none()
        || report != Some(artifacts.run_dir.join("report.xml").as_path())
        || check_run_dir(artifacts).is_err()
    {
        return Err(AppError::Runtime(
            "cannot retain the JUnit report in its own project run directory".to_owned(),
        ));
    }
    let _ = fs::remove_file(&artifacts.sentinel);
    Ok(paths)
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
