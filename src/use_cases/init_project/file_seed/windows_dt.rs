use std::path::Path;

use super::super::dt_publication::{self, Publication};
use super::super::{
    failed_create, infobase_marker_path, infobase_secrets, missing_infobase_marker_error,
};
use super::record_created_metadata;
use crate::config::model::AppConfig;
use crate::domain::infobase_export::RestoreTargetMode;
use crate::domain::init::CreatePlatformCause;
use crate::platform::designer::restore_creation_platform_cause;
use crate::platform::secrets::mask_text;
use crate::support::error::AppError;
use crate::support::temp::windows_private_temp_dir;
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::infobase_export::run_designer_restore;
use crate::use_cases::interruption::{
    deferred_interruption_warning_after, deferred_interruption_warning_for_command, Deferrals,
};
use crate::use_cases::provider_selection::SelectedProvider;
use crate::use_cases::staged_publication::interruption_before_publish;

pub(super) fn validate_address(config: &AppConfig) -> Result<(), AppError> {
    config
        .v8_connection()
        .dt_restore_address()
        .map(|_| ())
        .ok_or_else(invalid_address)
}

fn invalid_address() -> AppError {
    AppError::Validation(
        "staged DT creation requires exactly one File= or /F address, with supported platform options and without another operation or output path".into(),
    )
}

pub(super) fn restore(
    context: &ExecutionContext,
    config: &AppConfig,
    selected: &SelectedProvider,
    target: &Path,
    source: &Path,
    deferrals: &mut Deferrals,
    cause: &mut Option<CreatePlatformCause>,
) -> Result<Vec<String>, AppError> {
    let binary = selected
        .location
        .as_ref()
        .map(|location| location.path.as_path())
        .ok_or_else(|| AppError::Runtime("no Designer executable for DT creation".into()))?;
    let parent = target
        .parent()
        .ok_or_else(|| AppError::Validation("the file infobase has no parent directory".into()))?;
    let original = config.v8_connection();
    let address = original.dt_restore_address().ok_or_else(invalid_address)?;
    let mut secrets = infobase_secrets(config);
    secrets.extend(address.sensitive_values());
    let observed = dt_publication::observe(target)?;
    let stage = windows_private_temp_dir(parent, ".v8-runner-dt-")
        .map_err(|error| AppError::Runtime(format!("cannot prepare the DT stage: {error}")))?;
    let staged_base = stage.path().join("ib");
    let connection = address.at(&staged_base).ok_or_else(|| {
        AppError::Validation(
            "the DT stage path cannot be represented in this connection form".into(),
        )
    })?;
    let stage_path = stage.leave();
    let stage = dt_publication::pin_stage(&stage_path).map_err(|error| {
        error.with_context(format!("DT stage retained at '{}'", stage_path.display()))
    })?;
    stage.verify()?;
    let platform = run_designer_restore(
        config,
        connection.clone(),
        binary,
        source,
        RestoreTargetMode::Create,
        context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None),
    );
    let platform = match platform {
        // With no result after dispatch the platform has not proved its stage is safe to remove.
        Err(error) if context.work().given() => {
            return Err(error.into_error("infobase create").with_context(format!(
                "the end of Designer was not established; DT stage retained at '{}'",
                stage_path.display()
            )));
        }
        outcome => outcome,
    };
    let mut uncertain_publication = false;
    let answer = platform
        .map_err(|failure| failure.into_error("infobase create"))
        .and_then(|mut result| {
            deferrals.note_result("staged DT restore", &result);
            if result.process.outcome().is_err() {
                *cause = restore_creation_platform_cause(&result, &connection);
                return Err(failed_create(&result, &secrets));
            }
            let marker = infobase_marker_path(&staged_base);
            if !marker.is_file() {
                result.process.stdout = mask_text(&result.process.stdout, &secrets);
                result.process.stderr = mask_text(&result.process.stderr, &secrets);
                return Err(missing_infobase_marker_error(
                    "DT restoration did not produce its staged marker file",
                    &marker,
                    &result,
                ));
            }
            if let Some(error) = interruption_before_publish(context, "staged DT publication") {
                return Err(error);
            }
            let published = context.run_no_process_critical_phase(|| {
                require_selected_target(config, target)?;
                stage.verify()?;
                dt_publication::publish(&staged_base, target, observed)
            });
            let warning = |action, interruption| {
                deferred_interruption_warning_for_command(action, context.command(), interruption)
            };
            match published {
                Ok(result) => {
                    let mut warnings: Vec<_> = result
                        .deferred_interruption
                        .map(|interruption| {
                            warning("staged DT publication completed", interruption)
                        })
                        .into_iter()
                        .collect();
                    match result.value {
                        Publication::Bound(guard) => {
                            let bound = guard
                                .verify()
                                .and_then(|()| require_selected_target(config, target))
                                .and_then(|()| bind_metadata_config(config, target));
                            match bound {
                                Ok(bound) => warnings.extend(record_created_metadata(&bound, false)),
                                Err(error) => warnings.push(metadata_not_recorded(&error)),
                            }
                        }
                        Publication::Unbound(error) => warnings.push(metadata_not_recorded(&error)),
                        Publication::InstalledWithError(error) => return Err(error),
                        Publication::Uncertain(error) => {
                            uncertain_publication = true;
                            let failure = error.with_context(format!(
                                "DT publication outcome was not established; inspect target '{}' and retained stage '{}'",
                                target.display(),
                                stage_path.display()
                            ));
                            return Err(match warnings.pop() {
                                Some(warning) => failure.with_context(warning),
                                None => failure,
                            });
                        }
                    }
                    Ok(warnings)
                }
                Err(error) => Err(match deferred_interruption_warning_after(
                    context,
                    "staged DT publication ended after failure",
                ) {
                    Some(warning) => error.with_context(warning),
                    None => error,
                }),
            }
        });

    if uncertain_publication {
        return answer;
    }

    let cleanup = stage.cleanup().map_err(|error| {
        format!(
            "could not clean the DT stage '{}': {error}",
            stage_path.display()
        )
    });
    match (answer, cleanup) {
        (Ok(mut warnings), cleanup) => {
            warnings.extend(cleanup.err());
            Ok(warnings)
        }
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup)) => Err(error.with_context(cleanup)),
    }
}

fn require_selected_target(config: &AppConfig, target: &Path) -> Result<(), AppError> {
    let current = config.v8_connection().file_infobase_dir(&config.base_path);
    if current.as_deref() == Some(target) {
        return Ok(());
    }
    Err(AppError::Runtime(
        "the configured file address changed during DT publication".into(),
    ))
}

fn bind_metadata_config(config: &AppConfig, target: &Path) -> Result<AppConfig, AppError> {
    let path = target.to_str().ok_or_else(|| {
        AppError::Runtime("the published file address cannot be represented as /F".into())
    })?;
    // Keep the logical origin/settings and use the proved physical address for updates.
    let mut bound = config.clone();
    bound.infobase.connection = format!("/F \"{path}\"");
    require_selected_target(&bound, target)?;
    Ok(bound)
}

fn metadata_not_recorded(error: &AppError) -> String {
    format!("the DT was published but ownership and exchange memory were left unchanged: {error}")
}
