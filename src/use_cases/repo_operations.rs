//! Project-backed repository actions. Only Designer mutates the selected infobase.
use std::time::Instant;

use super::context::{ExecutionContext, InterruptionSafetyClass};
use super::result::{
    stamp_dispatch, UseCaseError, UseCaseErrorKind as Kind, UseCaseFailure, UseCaseResult,
};
use crate::config::model::AppConfig;
use crate::domain::repository::Action;
use crate::platform::designer::DesignerDsl;
use crate::platform::locator::{UtilityType, UtilityVersion};
use crate::platform::repository::{Lock, Repository};
use crate::platform::secrets::REPOSITORY_PASSWORD_ENV;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::support::temp::private_temp_dir;

#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct Receipt {
    pub dry_run: bool,
    pub provider_dispatched: bool,
    pub duration_ms: u64,
    pub objects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub replace: bool,
    pub rebind: bool,
    pub force: bool,
    #[schemars(required, extend("type" = ["integer", "null"]))]
    pub exit_code: Option<i32>,
    #[schemars(required, extend("type" = ["array", "null"]))]
    pub locks: Option<Vec<Lock>>,
}

fn validate(login: &str, action: &Action<'_>) -> Result<(), UseCaseError> {
    if login.trim().is_empty() || login.contains(char::is_control) {
        return Err(UseCaseError::new(
            Kind::Validation,
            "Expected a repository --login",
        ));
    }
    if let Some(names) = action.objects() {
        if names.is_empty()
            || names.iter().any(|name| {
                !name.contains('.')
                    || name.split('.').any(|part| {
                        !part.starts_with(|c: char| c == '_' || c.is_alphabetic())
                            || !part.chars().all(|c| c == '_' || c.is_alphanumeric())
                    })
            })
        {
            return Err(UseCaseError::new(
                Kind::Validation,
                "Specify each --object by its full 1C name, e.g. Справочник.Товары",
            ));
        }
    }
    if let Action::Commit { comment, .. } = action {
        if comment.trim().is_empty() || comment.contains('\0') {
            return Err(UseCaseError::new(
                Kind::Validation,
                "Expected a nonempty --comment",
            ));
        }
    }
    Ok(())
}

#[allow(clippy::result_large_err)] // Keep the original platform outcome and any observed locks.
pub(crate) fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    address: &str,
    login: &str,
    action: Action<'_>,
    dry_run: bool,
) -> UseCaseResult<Receipt> {
    let start = Instant::now();
    let mut data = Receipt {
        dry_run,
        provider_dispatched: false,
        duration_ms: 0,
        objects: action.objects().unwrap_or_default().to_vec(),
        replace: matches!(action, Action::Bind { replace: true, .. }),
        rebind: matches!(action, Action::Bind { rebind: true, .. }),
        force: matches!(action, Action::Unbind { force: true }),
        warnings: Vec::new(),
        exit_code: None,
        locks: None,
    };
    let outcome = run(context, config, address, login, action, &mut data);
    data.duration_ms = start.elapsed().as_millis() as u64;
    stamp_dispatch(
        match outcome {
            Ok(()) => Ok(data),
            Err(error) => Err(UseCaseFailure::with_payload(error, data)),
        },
        context.work(),
    )
}

fn run(
    context: &ExecutionContext,
    config: &AppConfig,
    address: &str,
    login: &str,
    action: Action<'_>,
    data: &mut Receipt,
) -> Result<(), UseCaseError> {
    validate(login, &action)?;
    let mut connection = config.v8_connection();
    if !config.connection_declared() || !connection.has_single_address() {
        return Err(UseCaseError::new(
            Kind::Validation,
            "Expected a single infobase address",
        ));
    }
    connection.use_file_arg_for_spaced_path();
    let mut utilities = PlatformUtilities::from_config(config);
    let location = utilities.locate(UtilityType::V8).map_err(AppError::from)?;
    let version = match location.version {
        Some(UtilityVersion::Platform(value)) => Some(value.to_string()),
        _ => None,
    };
    let repository = Repository::from_address(address, version.as_deref())
        .map_err(|message| UseCaseError::new(Kind::Validation, message))?;
    if data.dry_run {
        return Ok(());
    }

    let password = std::env::var(REPOSITORY_PASSWORD_ENV)
        .map_err(|_| crate::platform::repository::Failure::MissingPassword)?;
    if let Some(error) =
        super::interruption::pending_interruption_error(context, "before the repository operation")
    {
        return Err(error.into());
    }
    let scratch = private_temp_dir(&config.work_path, "repo-")
        .map_err(|err| AppError::Runtime(format!("prepare the repository command: {err}")))?;
    super::agent_session::release_live_connections(config, context.command().as_str());
    let designer = DesignerDsl::new(
        location.path,
        connection,
        utilities.runner_for(UtilityType::V8),
        Some(scratch.path().join("gate.log")),
        context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None),
    );
    let (outcome, warnings) = super::interruption::collecting_deferrals(|deferrals| {
        let result = designer.repository(&action, address, login, &password, scratch.path())?;
        deferrals.note_result(context.command().as_str(), &result);
        Ok(result.process.outcome())
    })?;
    data.warnings = warnings;
    let code = match outcome {
        Ok(()) => {
            data.exit_code = Some(0);
            return Ok(());
        }
        Err(code) => code,
    };
    data.exit_code = Some(code.get());
    // Even a failure may have taken a subset. Never retry or infer transitions
    // from the localized log. A failed observation cannot replace the refusal.
    if action.objects().is_some()
        && data.warnings.is_empty()
        && super::interruption::pending_interruption_error(
            context,
            "before reading repository locks",
        )
        .is_none()
    {
        data.locks = repository.locks(login, context.cancellation()).ok();
    }
    let hint = match action {
        Action::Bind { .. } => {
            "A partial binding may remain. Check the infobase and repository before retrying."
        }
        Action::Unbind { .. } => {
            "Disconnection is not confirmed. Check the binding and repository locks."
        }
        _ if data.locks.is_none() => {
            "Current locks are unknown. Check with repo locks before retrying."
        }
        _ => "Current locks are shown separately. The operation may have partially succeeded.",
    };
    Err(UseCaseError::new(
        Kind::Platform,
        format!("Designer exited with code {code}. {hint}"),
    ))
}
