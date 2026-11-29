use std::path::Path;

use super::super::dt_publication;
use super::super::{
    failed_create, infobase_marker_path, infobase_secrets, missing_infobase_marker_error,
};
use crate::config::model::AppConfig;
use crate::domain::infobase_export::RestoreTargetMode;
use crate::domain::init::CreatePlatformCause;
use crate::platform::connection::V8Connection;
use crate::platform::designer::restore_creation_platform_cause;
use crate::support::error::AppError;
use crate::support::temp::windows_private_temp_dir;
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::infobase_export::run_designer_restore;
use crate::use_cases::interruption::{deferred_interruption_warning_for_command, Deferrals};
use crate::use_cases::provider_selection::SelectedProvider;
use crate::use_cases::staged_publication::interruption_before_publish;

pub(super) fn validate_address(config: &AppConfig) -> Result<(), AppError> {
    if !config.v8_connection().is_plain_file_address() {
        return Err(AppError::Validation(
            "staged DT creation requires a plain File= address or one /F path".into(),
        ));
    }
    Ok(())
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
    let observed = dt_publication::observe(target)?;
    let stage_path = windows_private_temp_dir(parent, ".v8-runner-dt-")
        .map_err(|error| AppError::Runtime(format!("cannot prepare the DT stage: {error}")))?
        .leave();
    let stage = dt_publication::pin_stage(&stage_path).map_err(|error| {
        error.with_context(format!("DT stage retained at '{}'", stage_path.display()))
    })?;
    let staged_base = stage_path.join("ib");
    let connection = V8Connection::for_file(&staged_base);
    stage.verify()?;
    let platform = run_designer_restore(
        context,
        config,
        connection.clone(),
        binary,
        source,
        RestoreTargetMode::Create,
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
    let answer = platform
        .map_err(|failure| failure.into_error("infobase create"))
        .and_then(|result| {
            deferrals.note_result("staged DT restore", &result);
            if result.process.outcome().is_err() {
                *cause = restore_creation_platform_cause(&result, &connection);
                return Err(failed_create(&result, &infobase_secrets(config)));
            }
            let marker = infobase_marker_path(&staged_base);
            if !marker.is_file() {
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
                stage.verify()?;
                dt_publication::publish(&staged_base, target, &observed)
            });
            let warning = |action, interruption| {
                deferred_interruption_warning_for_command(action, context.command(), interruption)
            };
            match published {
                Ok(result) => Ok(result
                    .deferred_interruption
                    .map(|interruption| warning("staged DT publication completed", interruption))
                    .into_iter()
                    .collect::<Vec<_>>()),
                Err(error) => Err(match context.interruption() {
                    Some(interruption) => error.with_context(warning(
                        "staged DT publication ended after failure",
                        interruption,
                    )),
                    None => error,
                }),
            }
        });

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
