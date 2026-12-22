//! Explicit repository reads never need an infobase, workspace or installed platform.
use std::time::Instant;

use super::context::ExecutionContext;
use super::result::{UseCaseError, UseCaseErrorKind as Kind};
use crate::platform::repository::{Lock, Repository};

pub struct Request<'a> {
    pub address: &'a str,
    pub login: &'a str,
    pub platform_version: &'a str,
    pub filter_owner: Option<&'a str>,
    pub dry_run: bool,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct LocksResult {
    pub dry_run: bool,
    pub duration_ms: u64,
    #[schemars(required, extend("type" = ["array", "null"]))]
    pub locks: Option<Vec<Lock>>,
}

pub fn execute(
    context: &ExecutionContext,
    request: Request<'_>,
) -> Result<LocksResult, UseCaseError> {
    let start = Instant::now();
    let invalid_name = |s: &str| s.trim().is_empty() || s.contains(char::is_control);
    if invalid_name(request.login) || request.filter_owner.is_some_and(invalid_name) {
        return Err(UseCaseError::new(
            Kind::Validation,
            "repo locks requires non-empty login and owner names",
        ));
    }
    let client = Repository::new(request.address, request.platform_version)
        .map_err(|msg| UseCaseError::new(Kind::Validation, msg))?;
    let locks = if request.dry_run {
        None
    } else {
        let mut rows = client.locks(request.login, context.cancellation())?;
        if let Some(owner) = request.filter_owner {
            let wanted = owner.to_lowercase();
            rows.retain(|row| row.owner.to_lowercase() == wanted);
        }
        rows.sort_unstable_by(|a, b| (&a.name, &a.object_id).cmp(&(&b.name, &b.object_id)));
        Some(rows)
    };
    if let Some(error) =
        super::interruption::pending_interruption_error(context, "while reading repository locks")
    {
        return Err(error.into());
    }
    Ok(LocksResult {
        dry_run: request.dry_run,
        duration_ms: start.elapsed().as_millis() as u64,
        locks,
    })
}
