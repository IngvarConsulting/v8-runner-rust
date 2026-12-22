//! Vendor distributions are produced from the selected infobase by Designer.
use std::time::Instant;

use crate::config::model::AppConfig;
use crate::domain::execution::{ExecutionOutcome, ExecutionStatus};
use crate::domain::infobase_export::{DistRequest, DistResult, InfobaseTransferPhase as Phase};
use crate::platform::designer::DesignerDsl;
use crate::platform::process::ProcessExecutor;
use crate::support::error::AppError;
use crate::support::path::resolve_from;
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::result::{stamp_dispatch, UseCaseFailure, UseCaseResult};

use super::{
    acquire_target_lock, cleanup_export_orphans, designer_transfer_connection, executable_of,
    export_warnings, infobase_use_case_error, interruption_before_publish, observe_locked_output,
    provider_log_path, record_execution_failure, resolve_output, revalidate_before_publish,
    select_provider, validate_input_file, validate_platform_artifact, validate_platform_success,
    InfobaseTransferIntent, StagedPublication, TARGET_LOCK_WAIT,
};

#[allow(clippy::result_large_err)] // Keep the command receipt on failures after dispatch.
pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &DistRequest,
) -> UseCaseResult<DistResult> {
    let started = Instant::now();
    let mut result = DistResult {
        output: resolve_from(&config.base_path, &request.output),
        from: request
            .from
            .iter()
            .map(|path| resolve_from(&config.base_path, path))
            .collect(),
        provider: None,
        provider_dispatched: false,
        published: false,
        duration_ms: 0,
        execution: ExecutionOutcome::new(ExecutionStatus::Succeeded),
        warnings: Vec::new(),
    };
    let outcome = create(context, config, request.dry_run, &mut result);
    result.duration_ms = started.elapsed().as_millis() as u64;
    let response = match outcome {
        Ok(()) => Ok(result),
        Err((phase, error)) => {
            record_execution_failure(context, &error, phase, &mut result.execution);
            Err(UseCaseFailure::with_payload(
                infobase_use_case_error(error),
                result,
            ))
        }
    };
    stamp_dispatch(response, context.work())
}

fn validate(result: &DistResult) -> Result<&'static str, AppError> {
    let suffix = result
        .output
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if suffix.eq_ignore_ascii_case("cf") {
        if !result.from.is_empty() {
            return Err(AppError::Validation(
                "--from is only valid for a .cfu update".to_owned(),
            ));
        }
        return Ok("cf");
    }
    if !suffix.eq_ignore_ascii_case("cfu") {
        return Err(AppError::Validation(
            "--output must have a .cf or .cfu suffix".to_owned(),
        ));
    }
    if result.from.is_empty() {
        return Err(AppError::Validation(
            "a .cfu update requires at least one --from <FILE.cf>".to_owned(),
        ));
    }
    for path in &result.from {
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cf"))
        {
            return Err(AppError::Validation(format!(
                "--from '{}' must have a .cf suffix",
                path.display()
            )));
        }
        validate_input_file(path, "--from")?;
    }
    Ok("cfu")
}

fn create(
    context: &ExecutionContext,
    config: &AppConfig,
    dry_run: bool,
    result: &mut DistResult,
) -> Result<(), (Phase, AppError)> {
    let suffix = validate(result).map_err(|err| (Phase::Validation, err))?;
    let output =
        resolve_output(config, &result.output).map_err(|err| (Phase::ResolveTarget, err))?;
    // A .cfu symlink may point back to one of the input .cf files.
    for source in &result.from {
        let input = std::fs::canonicalize(source).map_err(|error| {
            (
                Phase::Validation,
                AppError::Validation(format!(
                    "cannot resolve --from '{}': {error}",
                    source.display()
                )),
            )
        })?;
        if input == output.target {
            return Err((
                Phase::Validation,
                AppError::Validation("--output must not refer to a --from distribution".to_owned()),
            ));
        }
    }
    let intent = InfobaseTransferIntent::Distribution { dry_run };
    let prepared = select_provider(context, config, intent).map_err(|(error, receipt)| {
        result.provider = Some(receipt);
        (Phase::ProviderSelection, error)
    })?;
    result.provider = Some(prepared.receipt);
    if dry_run {
        return Ok(());
    }

    let _lock = acquire_target_lock(context, &output.lock_path, "dist", TARGET_LOCK_WAIT)
        .map_err(|err| (Phase::TargetLock, err))?;
    let observation = observe_locked_output(&output).map_err(|err| (Phase::ResolveTarget, err))?;
    cleanup_export_orphans(&output, &[".infobase-dist-stage-"])
        .map_err(|err| (Phase::OrphanCleanup, err))?;
    let executable = executable_of(prepared.executable.as_deref())
        .map_err(|err| (Phase::ProviderSelection, err))?;
    let log =
        provider_log_path(config, "dist").map_err(|err| (Phase::WorkspacePreparation, err))?;
    let (connection, _window) = designer_transfer_connection(context, config)
        .map_err(|err| (Phase::ProviderCommand, err))?;
    let dsl = DesignerDsl::new(
        executable.to_path_buf(),
        connection,
        &ProcessExecutor,
        Some(log),
        context.process_policy(InterruptionSafetyClass::GracefulThenKill, None),
    );
    let publication = StagedPublication::prepare_file(
        &output.target,
        &output.identity,
        ".infobase-dist-stage",
        suffix,
    )
    .map_err(|err| (Phase::PrepareStaging, err))?;

    let stage = publication.staging_path();
    let platform = dsl
        .create_distribution_files(stage, &result.from)
        .map_err(|err| {
            (
                Phase::ProviderCommand,
                publication.cleanup_failure(err.into()),
            )
        })?;
    validate_platform_success(
        &platform,
        "dist",
        config.infobase.password.as_deref().as_slice(),
    )
    .map_err(|err| (Phase::ProviderCommand, publication.cleanup_failure(err)))?;
    validate_platform_artifact(stage).map_err(|err| {
        (
            Phase::ValidateProviderOutput,
            publication.cleanup_failure(err),
        )
    })?;
    if let Some(error) = interruption_before_publish(context, "distribution publication") {
        return Err((Phase::BeforePublication, publication.cleanup_failure(error)));
    }
    revalidate_before_publish(&output, &observation, &publication)
        .map_err(|err| (Phase::PublishTargetRevalidation, err))?;
    let published = publication
        .publish_file(context, "failed to publish distribution")
        .map_err(|err| (Phase::Publication, publication.cleanup_failure(err)))?;
    result.published = true;
    result.warnings.extend(export_warnings(
        published,
        &mut result.execution,
        "interruption was deferred until distribution publication completed",
    ));
    Ok(())
}
